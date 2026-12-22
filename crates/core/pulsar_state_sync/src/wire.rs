//! Bounded reading and varint writing.

/// A key of replicated state: a `u64` handle, a string id.
pub trait StateKey: Clone + Eq + std::hash::Hash + Ord + Send + Sync + 'static {
    fn write(&self, out: &mut Vec<u8>);
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

impl StateKey for u64 {
    fn write(&self, out: &mut Vec<u8>) {
        put_varint(out, *self);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.varint()
    }
}

/// Longest key a string key may have on the wire.
pub const MAX_KEY_BYTES: usize = 256;

impl StateKey for String {
    fn write(&self, out: &mut Vec<u8>) {
        let b = self.as_bytes();
        put_varint(out, b.len() as u64);
        out.extend_from_slice(b);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let n = r.varint()? as usize;
        if n > MAX_KEY_BYTES {
            return Err(DecodeError::TooLong);
        }
        String::from_utf8(r.take(n)?.to_vec()).map_err(|_| DecodeError::Invalid)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Short,
    TooLong,
    Invalid,
    BadKind,
}

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn put_zigzag(out: &mut Vec<u8>, v: i64) {
    put_varint(out, ((v << 1) ^ (v >> 63)) as u64);
}

pub struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, at: 0 }
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.at.checked_add(n).ok_or(DecodeError::Short)?;
        let s = self.buf.get(self.at..end).ok_or(DecodeError::Short)?;
        self.at = end;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    pub fn varint(&mut self) -> Result<u64, DecodeError> {
        let mut v = 0u64;
        for shift in (0..70).step_by(7) {
            let b = self.u8()?;
            if shift == 63 && b > 1 {
                return Err(DecodeError::Invalid);
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(DecodeError::Invalid)
    }
    pub fn zigzag(&mut self) -> Result<i64, DecodeError> {
        let v = self.varint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }
    /// What was not read yet.
    pub fn rest(&self) -> &'a [u8] {
        &self.buf[self.at..]
    }
    pub fn is_done(&self) -> bool {
        self.at == self.buf.len()
    }
}

/// Frame kind byte.
pub const KIND_STATE: u8 = 0xA1;
/// Most entries and definitions one frame may declare.
pub const MAX_ENTRIES: usize = 4096;
/// Frames of acknowledgement history (a `u32` bitfield).
pub const ACK_WINDOW: u32 = 32;
/// Per-entity versions the receiver keeps as delta baselines.
pub const HISTORY: usize = 8;
/// A baseline is used only while fewer than this many frames carrying the
/// entity were sent after it (the receiver keeps [`HISTORY`] versions).
pub const MAX_SINCE_BASE: u32 = 6;

/// Bytes `put_varint` writes for `v`.
pub fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}
