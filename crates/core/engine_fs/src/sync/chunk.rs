//! Content-defined chunking: boundaries follow the bytes, so an insertion
//! changes the chunks around it and no others.

use std::io::Read;

use anyhow::Result;
use sha2::{Digest, Sha256};

use super::wire::MAX_BLOCK;
use crate::sync_plan::Hash;

pub const MIN_CHUNK: usize = 16 * 1024;
pub const MAX_CHUNK: usize = MAX_BLOCK;
/// Boundary bits: chunks average about 48 KiB.
const MASK: u64 = 0x7fff << 49;

const fn gear() -> [u64; 256] {
    // SplitMix64, so both ends have the same table.
    let mut table = [0u64; 256];
    let mut seed = 0u64;
    let mut i = 0;
    while i < 256 {
        seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        table[i] = z ^ (z >> 31);
        i += 1;
    }
    table
}
const GEAR: [u64; 256] = gear();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub offset: u64,
    pub len: u32,
    pub hash: Hash,
}

fn boundary(data: &[u8]) -> usize {
    if data.len() <= MIN_CHUNK {
        return data.len();
    }
    let mut h = 0u64;
    let end = data.len().min(MAX_CHUNK);
    for (i, byte) in data[..end].iter().enumerate().skip(MIN_CHUNK - 64) {
        h = (h << 1).wrapping_add(GEAR[*byte as usize]);
        if i >= MIN_CHUNK && h & MASK == 0 {
            return i + 1;
        }
    }
    end
}

/// The chunks of everything `source` holds, in bounded memory.
pub fn chunks(source: &mut dyn Read) -> Result<Vec<Chunk>> {
    let mut out = Vec::new();
    let mut buffer = vec![0u8; 8 * MAX_CHUNK];
    let (mut start, mut filled, mut offset, mut done) = (0, 0, 0u64, false);
    loop {
        if !done && filled - start < MAX_CHUNK {
            buffer.copy_within(start..filled, 0);
            filled -= start;
            start = 0;
            while filled < buffer.len() {
                let n = source.read(&mut buffer[filled..])?;
                if n == 0 {
                    done = true;
                    break;
                }
                filled += n;
            }
        }
        if start == filled {
            return Ok(out);
        }
        let len = boundary(&buffer[start..filled]);
        out.push(Chunk {
            offset,
            len: len as u32,
            hash: Sha256::digest(&buffer[start..start + len]).into(),
        });
        start += len;
        offset += len as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize, mut seed: u64) -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect()
    }

    #[test]
    fn chunks_cover_the_file_and_an_insertion_keeps_most_of_them() {
        let data = noise(4 << 20, 7);
        let before = chunks(&mut &data[..]).unwrap();
        assert_eq!(
            before.iter().map(|c| u64::from(c.len)).sum::<u64>(),
            data.len() as u64
        );
        assert!(before.iter().all(|c| c.len as usize <= MAX_CHUNK));
        let mut edited = data.clone();
        edited.splice(1_000_000..1_000_000, *b"inserted bytes");
        let after = chunks(&mut &edited[..]).unwrap();
        let old: std::collections::HashSet<Hash> = before.iter().map(|c| c.hash).collect();
        let new = after.iter().filter(|c| !old.contains(&c.hash)).count();
        assert!(new <= 4, "{new} of {} chunks changed", after.len());
    }
}
