//! Writing and reading single bits, low bit first.

use crate::wire::DecodeError;

/// Appends bits to a byte buffer; [`BitWriter::finish`] pads the last byte.
pub(crate) struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    held: u64,
    count: u32,
}

impl<'a> BitWriter<'a> {
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            held: 0,
            count: 0,
        }
    }

    /// Write the low `bits` (at most 32) of `value`, which has no others.
    pub fn put(&mut self, value: u32, bits: u32) {
        debug_assert!(bits == 32 || value >> bits == 0);
        self.held |= u64::from(value) << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.out.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }

    pub fn finish(self) {
        if self.count > 0 {
            self.out.push(self.held as u8);
        }
    }
}

/// Reads what [`BitWriter`] wrote.
pub(crate) struct BitReader<'a> {
    bytes: &'a [u8],
    used: usize,
    held: u64,
    count: u32,
}

impl<'a> BitReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            used: 0,
            held: 0,
            count: 0,
        }
    }

    pub fn get(&mut self, bits: u32) -> Result<u32, DecodeError> {
        while self.count < bits {
            let byte = *self.bytes.get(self.used).ok_or(DecodeError::Short)?;
            self.held |= u64::from(byte) << self.count;
            self.used += 1;
            self.count += 8;
        }
        let value = (self.held & ((1u64 << bits) - 1)) as u32;
        self.held >>= bits;
        self.count -= bits;
        Ok(value)
    }

    /// Bytes read, the padded last one included.
    pub fn used(&self) -> usize {
        self.used
    }
}
