//! The messages, their bytes and the framing for stream transports.
//!
//! Every length read is checked against what is left and against a limit
//! before anything is allocated.

use anyhow::{bail, ensure, Result};

use super::version::{Record, ReplicaId, VersionVector};
use crate::sync_plan::Hash;

pub const PROTOCOL: u16 = 1;
/// The largest encoded message; [`FrameReader`] refuses longer ones.
pub const MAX_MESSAGE: usize = 256 * 1024;
/// The largest block of file content in one message.
pub const MAX_BLOCK: usize = 64 * 1024;
/// Entries of one directory listing message.
pub const MAX_ITEMS: usize = 256;
/// Chunks of one list message.
pub const MAX_CHUNKS_PER_MESSAGE: usize = 4096;
/// Small files asked for or sent in one message.
pub const MAX_BATCH: usize = 256;
/// A batch message is closed once it holds this much.
pub const BATCH_FILL: usize = MAX_MESSAGE - MAX_BLOCK - 8 * 1024;
const MAX_REPLICAS: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirItem {
    File { name: String, record: Record },
    Dir { name: String, digest: Hash },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Hello {
        protocol: u16,
        replica: ReplicaId,
        project: u64,
        authority: bool,
        now_ms: u64,
    },
    DirRequest {
        path: String,
        from: u32,
    },
    DirListing {
        path: String,
        from: u32,
        total: u32,
        items: Vec<DirItem>,
    },
    /// A new version; small contents travel with it.
    Announce {
        path: String,
        record: Record,
        inline: Option<Vec<u8>>,
    },
    /// The sender of an [`Self::Announce`] may stop repeating it.
    Ack {
        path: String,
        version: VersionVector,
    },
    /// A concurrent change that could not be merged: `current` is kept.
    Reject {
        path: String,
        current: Record,
    },
    ListRequest {
        path: String,
        hash: Hash,
        first: u32,
    },
    ChunkList {
        path: String,
        hash: Hash,
        first: u32,
        total: u32,
        chunks: Vec<(u32, Hash)>,
    },
    Get {
        path: String,
        hash: Hash,
        offset: u64,
        len: u32,
    },
    Data {
        path: String,
        hash: Hash,
        offset: u64,
        bytes: Vec<u8>,
    },
    /// The requested content is no longer there.
    Gone {
        path: String,
        hash: Hash,
    },
    /// Whole files of at most one block, many at a time.
    GetFiles {
        files: Vec<(String, Hash)>,
    },
    Files {
        files: Vec<(String, Hash, Vec<u8>)>,
    },
}

#[derive(Default)]
pub(crate) struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v)
    }
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    pub fn hash(&mut self, h: &Hash) {
        self.0.extend_from_slice(h)
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
    }
    pub fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes())
    }
    pub fn version(&mut self, v: &VersionVector) {
        self.u16(v.0.len() as u16);
        for (id, n) in &v.0 {
            self.u64(*id);
            self.u64(*n);
        }
    }
    pub fn record(&mut self, r: &Record) {
        match &r.hash {
            Some(h) => {
                self.u8(1);
                self.hash(h);
            }
            None => self.u8(0),
        }
        self.u64(r.size);
        self.u64(r.modified);
        self.version(&r.version);
    }
}

pub(crate) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(n <= self.0.len(), "message cut short");
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    pub fn hash(&mut self) -> Result<Hash> {
        Ok(self.take(32)?.try_into()?)
    }
    pub fn bytes(&mut self, limit: usize) -> Result<&'a [u8]> {
        let len = self.u32()? as usize;
        ensure!(len <= limit, "a field of {len} bytes, over {limit}");
        self.take(len)
    }
    pub fn str(&mut self) -> Result<String> {
        Ok(std::str::from_utf8(self.bytes(4096)?)?.to_owned())
    }
    pub fn count(&mut self, limit: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        ensure!(n <= limit, "{n} items, over {limit}");
        Ok(n)
    }
    pub fn version(&mut self) -> Result<VersionVector> {
        let n = self.u16()? as usize;
        ensure!(n <= MAX_REPLICAS, "version vector too large");
        let mut v = VersionVector::default();
        for _ in 0..n {
            let id = self.u64()?;
            v.0.insert(id, self.u64()?);
        }
        Ok(v)
    }
    pub fn record(&mut self) -> Result<Record> {
        let hash = match self.u8()? {
            0 => None,
            1 => Some(self.hash()?),
            _ => bail!("bad record"),
        };
        Ok(Record {
            hash,
            size: self.u64()?,
            modified: self.u64()?,
            version: self.version()?,
        })
    }
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        match self {
            Self::Hello {
                protocol,
                replica,
                project,
                authority,
                now_ms,
            } => {
                w.u8(0);
                w.u16(*protocol);
                w.u64(*replica);
                w.u64(*project);
                w.u8(u8::from(*authority));
                w.u64(*now_ms);
            }
            Self::DirRequest { path, from } => {
                w.u8(1);
                w.str(path);
                w.u32(*from);
            }
            Self::DirListing {
                path,
                from,
                total,
                items,
            } => {
                w.u8(2);
                w.str(path);
                w.u32(*from);
                w.u32(*total);
                w.u32(items.len() as u32);
                for item in items {
                    match item {
                        DirItem::File { name, record } => {
                            w.u8(0);
                            w.str(name);
                            w.record(record);
                        }
                        DirItem::Dir { name, digest } => {
                            w.u8(1);
                            w.str(name);
                            w.hash(digest);
                        }
                    }
                }
            }
            Self::Announce {
                path,
                record,
                inline,
            } => {
                w.u8(3);
                w.str(path);
                w.record(record);
                match inline {
                    Some(bytes) => {
                        w.u8(1);
                        w.bytes(bytes);
                    }
                    None => w.u8(0),
                }
            }
            Self::Ack { path, version } => {
                w.u8(4);
                w.str(path);
                w.version(version);
            }
            Self::Reject { path, current } => {
                w.u8(5);
                w.str(path);
                w.record(current);
            }
            Self::ListRequest { path, hash, first } => {
                w.u8(6);
                w.str(path);
                w.hash(hash);
                w.u32(*first);
            }
            Self::ChunkList {
                path,
                hash,
                first,
                total,
                chunks,
            } => {
                w.u8(7);
                w.str(path);
                w.hash(hash);
                w.u32(*first);
                w.u32(*total);
                w.u32(chunks.len() as u32);
                for (len, hash) in chunks {
                    w.u32(*len);
                    w.hash(hash);
                }
            }
            Self::Get {
                path,
                hash,
                offset,
                len,
            } => {
                w.u8(8);
                w.str(path);
                w.hash(hash);
                w.u64(*offset);
                w.u32(*len);
            }
            Self::Data {
                path,
                hash,
                offset,
                bytes,
            } => {
                w.u8(9);
                w.str(path);
                w.hash(hash);
                w.u64(*offset);
                w.bytes(bytes);
            }
            Self::Gone { path, hash } => {
                w.u8(10);
                w.str(path);
                w.hash(hash);
            }
            Self::GetFiles { files } => {
                w.u8(11);
                w.u32(files.len() as u32);
                for (path, hash) in files {
                    w.str(path);
                    w.hash(hash);
                }
            }
            Self::Files { files } => {
                w.u8(12);
                w.u32(files.len() as u32);
                for (path, hash, bytes) in files {
                    w.str(path);
                    w.hash(hash);
                    w.bytes(bytes);
                }
            }
        }
        w.0
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() <= MAX_MESSAGE,
            "message over {MAX_MESSAGE} bytes"
        );
        let mut r = Reader(bytes);
        let message = match r.u8()? {
            0 => Self::Hello {
                protocol: r.u16()?,
                replica: r.u64()?,
                project: r.u64()?,
                authority: r.u8()? != 0,
                now_ms: r.u64()?,
            },
            1 => Self::DirRequest {
                path: r.str()?,
                from: r.u32()?,
            },
            2 => {
                let (path, from, total) = (r.str()?, r.u32()?, r.u32()?);
                let mut items = Vec::new();
                for _ in 0..r.count(MAX_ITEMS)? {
                    items.push(match r.u8()? {
                        0 => DirItem::File {
                            name: r.str()?,
                            record: r.record()?,
                        },
                        1 => DirItem::Dir {
                            name: r.str()?,
                            digest: r.hash()?,
                        },
                        _ => bail!("bad directory item"),
                    });
                }
                Self::DirListing {
                    path,
                    from,
                    total,
                    items,
                }
            }
            3 => {
                let (path, record) = (r.str()?, r.record()?);
                let inline = match r.u8()? {
                    0 => None,
                    _ => Some(r.bytes(MAX_BLOCK)?.to_vec()),
                };
                Self::Announce {
                    path,
                    record,
                    inline,
                }
            }
            4 => Self::Ack {
                path: r.str()?,
                version: r.version()?,
            },
            5 => Self::Reject {
                path: r.str()?,
                current: r.record()?,
            },
            6 => Self::ListRequest {
                path: r.str()?,
                hash: r.hash()?,
                first: r.u32()?,
            },
            7 => {
                let (path, hash, first, total) = (r.str()?, r.hash()?, r.u32()?, r.u32()?);
                let mut chunks = Vec::new();
                for _ in 0..r.count(MAX_CHUNKS_PER_MESSAGE)? {
                    chunks.push((r.u32()?, r.hash()?));
                }
                Self::ChunkList {
                    path,
                    hash,
                    first,
                    total,
                    chunks,
                }
            }
            8 => Self::Get {
                path: r.str()?,
                hash: r.hash()?,
                offset: r.u64()?,
                len: r.u32()?,
            },
            9 => Self::Data {
                path: r.str()?,
                hash: r.hash()?,
                offset: r.u64()?,
                bytes: r.bytes(MAX_BLOCK)?.to_vec(),
            },
            10 => Self::Gone {
                path: r.str()?,
                hash: r.hash()?,
            },
            11 => {
                let mut files = Vec::new();
                for _ in 0..r.count(MAX_BATCH)? {
                    files.push((r.str()?, r.hash()?));
                }
                Self::GetFiles { files }
            }
            12 => {
                let mut files = Vec::new();
                for _ in 0..r.count(MAX_BATCH)? {
                    files.push((r.str()?, r.hash()?, r.bytes(MAX_BLOCK)?.to_vec()));
                }
                Self::Files { files }
            }
            other => bail!("unknown message {other}"),
        };
        ensure!(r.0.is_empty(), "bytes left over after a message");
        Ok(message)
    }
}

/// Put a message on a stream: a four byte length, then the message.
pub fn frame(message: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(message.len() as u32).to_le_bytes());
    out.extend_from_slice(message);
}

/// Takes messages back out of a stream, however it was cut.
#[derive(Default)]
pub struct FrameReader {
    buffer: Vec<u8>,
}

impl FrameReader {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next whole message. An error means the stream is beyond repair.
    pub fn next_message(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(head) = self.buffer.get(..4) else {
            return Ok(None);
        };
        let len = u32::from_le_bytes(head.try_into()?) as usize;
        ensure!(
            len <= MAX_MESSAGE,
            "frame of {len} bytes, over {MAX_MESSAGE}"
        );
        if self.buffer.len() < 4 + len {
            return Ok(None);
        }
        let message = self.buffer[4..4 + len].to_vec();
        self.buffer.drain(..4 + len);
        Ok(Some(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<Message> {
        let mut version = VersionVector::default();
        version.bump(3, 9);
        let record = Record {
            hash: Some([5; 32]),
            size: 7,
            modified: 8,
            version: version.clone(),
        };
        let items = vec![
            DirItem::File {
                name: "f".into(),
                record: record.clone(),
            },
            DirItem::Dir {
                name: "d".into(),
                digest: [1; 32],
            },
        ];
        vec![
            Message::Hello {
                protocol: 1,
                replica: 2,
                project: 3,
                authority: true,
                now_ms: 4,
            },
            Message::DirRequest {
                path: "a".into(),
                from: 1,
            },
            Message::DirListing {
                path: String::new(),
                from: 0,
                total: 2,
                items,
            },
            Message::Announce {
                path: "p".into(),
                record: record.clone(),
                inline: Some(vec![1, 2, 3]),
            },
            Message::Ack {
                path: "p".into(),
                version,
            },
            Message::Reject {
                path: "p".into(),
                current: record,
            },
            Message::ListRequest {
                path: "p".into(),
                hash: [2; 32],
                first: 0,
            },
            Message::ChunkList {
                path: "p".into(),
                hash: [2; 32],
                first: 0,
                total: 1,
                chunks: vec![(4, [3; 32])],
            },
            Message::Get {
                path: "p".into(),
                hash: [2; 32],
                offset: 1,
                len: 2,
            },
            Message::Data {
                path: "p".into(),
                hash: [2; 32],
                offset: 1,
                bytes: vec![9; 100],
            },
            Message::Gone {
                path: "p".into(),
                hash: [2; 32],
            },
            Message::GetFiles {
                files: vec![("a".into(), [1; 32]), ("b".into(), [2; 32])],
            },
            Message::Files {
                files: vec![
                    ("a".into(), [1; 32], vec![1; 9]),
                    ("b".into(), [2; 32], Vec::new()),
                ],
            },
        ]
    }

    #[test]
    fn messages_survive_the_round_trip_and_damage_never_panics() {
        for message in samples() {
            let bytes = message.encode();
            assert_eq!(Message::decode(&bytes).unwrap(), message);
            for cut in 0..bytes.len() {
                assert!(Message::decode(&bytes[..cut]).is_err());
            }
            for at in 0..bytes.len() {
                for flip in [1u8, 0x80, 0xff] {
                    let mut bad = bytes.clone();
                    bad[at] ^= flip;
                    let _ = Message::decode(&bad);
                }
            }
        }
    }

    #[test]
    fn frames_reassemble_and_oversized_ones_are_refused() {
        let mut stream = Vec::new();
        frame(b"one", &mut stream);
        frame(b"two", &mut stream);
        let mut reader = FrameReader::default();
        let mut got = Vec::new();
        for byte in stream {
            reader.push(&[byte]);
            while let Some(m) = reader.next_message().unwrap() {
                got.push(m);
            }
        }
        assert_eq!(got, [b"one".to_vec(), b"two".to_vec()]);
        reader.push(&u32::MAX.to_le_bytes());
        assert!(reader.next_message().is_err());
    }
}
