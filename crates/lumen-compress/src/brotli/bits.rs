//! LSB-first bit reader over a byte slice (RFC 7932 section 2).
//!
//! Reading past the end yields zero bits and is recorded, so callers check
//! [`BitReader::overrun`] instead of every read failing separately.

pub(super) struct BitReader<'a> {
    data: &'a [u8],
    /// Next byte of `data` to load into `buf`.
    pos: usize,
    buf: u64,
    count: u32,
}

impl<'a> BitReader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            buf: 0,
            count: 0,
        }
    }

    fn refill(&mut self) {
        while self.count <= 56 {
            let byte = self.data.get(self.pos).copied().unwrap_or(0);
            self.buf |= u64::from(byte) << self.count;
            self.count += 8;
            self.pos += 1;
        }
    }

    /// Reads `n <= 32` bits.
    pub(super) fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if self.count < n {
            self.refill();
        }
        let value = (self.buf & ((1u64 << n) - 1)) as u32;
        self.buf >>= n;
        self.count -= n;
        value
    }

    /// The next `n <= 32` bits without consuming them.
    pub(super) fn peek(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.refill();
        }
        (self.buf & ((1u64 << n) - 1)) as u32
    }

    pub(super) fn skip(&mut self, n: u32) {
        if self.count < n {
            self.refill();
        }
        self.buf >>= n;
        self.count -= n;
    }

    /// Bits consumed so far.
    fn consumed_bits(&self) -> u64 {
        (self.pos as u64) * 8 - u64::from(self.count)
    }

    /// Whether more bits were consumed than the input holds.
    pub(super) fn overrun(&self) -> bool {
        self.consumed_bits() > (self.data.len() as u64) * 8
    }

    /// Skips to the next byte boundary, returning the skipped bits (which RFC 7932 requires
    /// to be zero).
    pub(super) fn align_to_byte(&mut self) -> u32 {
        let pad = ((8 - self.consumed_bits() % 8) % 8) as u32;
        self.read(pad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lsb_first_and_reports_overrun() {
        let mut r = BitReader::new(&[0b1010_1101, 0xff]);
        assert_eq!(r.read(1), 1);
        assert_eq!(r.read(3), 0b110);
        assert_eq!(r.peek(4), 0b1010);
        assert_eq!(r.align_to_byte(), 0b1010);
        assert_eq!(r.read(8), 0xff);
        assert!(!r.overrun());
        assert_eq!(r.read(1), 0);
        assert!(r.overrun());
    }
}
