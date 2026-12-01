use super::Endianness;
use crate::error::{ParseError, Result};

/// A cursor over an in-memory byte slice with endianness-aware primitive reads.
///
/// `BinaryReader` never panics: every read that would run past the end of the
/// buffer returns `ParseError::UnexpectedEof` carrying the offset at which the
/// read was attempted, so callers can report exactly where a package is
/// truncated or corrupt.
pub struct BinaryReader<'a> {
    data: &'a [u8],
    pos: usize,
    endianness: Endianness,
}

impl<'a> BinaryReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            endianness: Endianness::Little,
        }
    }

    pub fn with_endianness(data: &'a [u8], endianness: Endianness) -> Self {
        Self {
            data,
            pos: 0,
            endianness,
        }
    }

    pub fn endianness(&self) -> Endianness {
        self.endianness
    }

    pub fn set_endianness(&mut self, endianness: Endianness) {
        self.endianness = endianness;
    }

    pub fn position(&self) -> u64 {
        self.pos as u64
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    /// Seeks to an absolute byte offset. Out-of-range offsets are clamped to
    /// the end of the buffer so a corrupt offset field cannot panic; the next
    /// read will then report `UnexpectedEof` naturally.
    pub fn seek(&mut self, offset: u64) {
        self.pos = (offset as usize).min(self.data.len());
    }

    pub fn skip(&mut self, count: usize) -> Result<()> {
        self.read_bytes(count).map(|_| ())
    }

    /// Reads `len` raw bytes and advances the cursor.
    pub fn read_bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let available = self.remaining();
        if len > available {
            return Err(ParseError::UnexpectedEof {
                offset: self.position(),
                needed: len,
                available,
            });
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    /// Returns a reader over the next `len` bytes without advancing this
    /// reader's own cursor. Used to hand a decompressed/embedded chunk to a
    /// nested parse without copying.
    pub fn peek_bytes(&self, len: usize) -> Result<&'a [u8]> {
        let available = self.remaining();
        if len > available {
            return Err(ParseError::UnexpectedEof {
                offset: self.position(),
                needed: len,
                available,
            });
        }
        Ok(&self.data[self.pos..self.pos + len])
    }

    pub fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    pub fn read_i8(&mut self) -> Result<i8> {
        Ok(self.read_u8()? as i8)
    }

    pub fn read_bool32(&mut self) -> Result<bool> {
        Ok(self.read_u32()? != 0)
    }

    pub fn read_bool8(&mut self) -> Result<bool> {
        Ok(self.read_u8()? != 0)
    }
}

macro_rules! read_int_method {
    ($name:ident, $ty:ty) => {
        impl<'a> BinaryReader<'a> {
            pub fn $name(&mut self) -> Result<$ty> {
                const N: usize = std::mem::size_of::<$ty>();
                let bytes = self.read_bytes(N)?;
                let mut buf = [0u8; N];
                buf.copy_from_slice(bytes);
                Ok(match self.endianness {
                    Endianness::Little => <$ty>::from_le_bytes(buf),
                    Endianness::Big => <$ty>::from_be_bytes(buf),
                })
            }
        }
    };
}

read_int_method!(read_u16, u16);
read_int_method!(read_i16, i16);
read_int_method!(read_u32, u32);
read_int_method!(read_i32, i32);
read_int_method!(read_u64, u64);
read_int_method!(read_i64, i64);
read_int_method!(read_f32, f32);
read_int_method!(read_f64, f64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_little_endian_by_default() {
        let data = [0x01, 0x02, 0x03, 0x04];
        let mut r = BinaryReader::new(&data);
        assert_eq!(r.read_u32().unwrap(), 0x0403_0201);
    }

    #[test]
    fn reads_big_endian_when_configured() {
        let data = [0x01, 0x02, 0x03, 0x04];
        let mut r = BinaryReader::with_endianness(&data, Endianness::Big);
        assert_eq!(r.read_u32().unwrap(), 0x0102_0304);
    }

    #[test]
    fn signed_and_unsigned_widths_round_trip() {
        let data = [0xFFu8, 0xFF, 0xFF, 0xFF];
        let mut r = BinaryReader::new(&data);
        assert_eq!(r.read_i32().unwrap(), -1);
        let mut r = BinaryReader::new(&data);
        assert_eq!(r.read_u32().unwrap(), u32::MAX);
    }

    #[test]
    fn truncated_read_reports_eof_with_offset() {
        let data = [0x00u8, 0x01];
        let mut r = BinaryReader::new(&data);
        let err = r.read_u32().unwrap_err();
        match err {
            ParseError::UnexpectedEof {
                offset,
                needed,
                available,
            } => {
                assert_eq!(offset, 0);
                assert_eq!(needed, 4);
                assert_eq!(available, 2);
            }
            other => panic!("expected UnexpectedEof, got {other:?}"),
        }
    }

    #[test]
    fn skip_advances_without_yielding_bytes() {
        let data = [1, 2, 3, 4, 5];
        let mut r = BinaryReader::new(&data);
        r.skip(2).unwrap();
        assert_eq!(r.read_u8().unwrap(), 3);
    }

    #[test]
    fn seek_clamps_to_buffer_end() {
        let data = [1, 2, 3];
        let mut r = BinaryReader::new(&data);
        r.seek(1000);
        assert_eq!(r.remaining(), 0);
        assert!(r.read_u8().is_err());
    }

    #[test]
    fn bool32_is_nonzero() {
        let data = [0u8, 0, 0, 0, 5, 0, 0, 0];
        let mut r = BinaryReader::new(&data);
        assert!(!r.read_bool32().unwrap());
        assert!(r.read_bool32().unwrap());
    }
}
