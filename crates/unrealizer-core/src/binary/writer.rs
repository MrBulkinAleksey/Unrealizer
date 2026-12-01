use super::Endianness;

/// An append-only, endianness-aware byte buffer for package serialization.
pub struct BinaryWriter {
    data: Vec<u8>,
    endianness: Endianness,
}

impl BinaryWriter {
    pub fn new() -> Self {
        Self {
            data: Vec::new(),
            endianness: Endianness::Little,
        }
    }

    pub fn with_endianness(endianness: Endianness) -> Self {
        Self {
            data: Vec::new(),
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
        self.data.len() as u64
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.data
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    pub fn write_u8(&mut self, value: u8) {
        self.data.push(value);
    }

    pub fn write_i8(&mut self, value: i8) {
        self.write_u8(value as u8);
    }

    pub fn write_bool32(&mut self, value: bool) {
        self.write_u32(value as u32);
    }

    pub fn write_bool8(&mut self, value: bool) {
        self.write_u8(value as u8);
    }

    /// Overwrites `len(bytes)` bytes starting at `offset`, which must already
    /// be within the buffer. Used to backpatch size/offset fields once the
    /// final layout is known (e.g. export table offsets).
    pub fn patch_bytes(&mut self, offset: u64, bytes: &[u8]) {
        let offset = offset as usize;
        self.data[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
}

impl Default for BinaryWriter {
    fn default() -> Self {
        Self::new()
    }
}

macro_rules! write_int_method {
    ($name:ident, $ty:ty) => {
        impl BinaryWriter {
            pub fn $name(&mut self, value: $ty) {
                let bytes = match self.endianness {
                    Endianness::Little => value.to_le_bytes(),
                    Endianness::Big => value.to_be_bytes(),
                };
                self.data.extend_from_slice(&bytes);
            }
        }
    };
}

write_int_method!(write_u16, u16);
write_int_method!(write_i16, i16);
write_int_method!(write_u32, u32);
write_int_method!(write_i32, i32);
write_int_method!(write_u64, u64);
write_int_method!(write_i64, i64);
write_int_method!(write_f32, f32);
write_int_method!(write_f64, f64);

#[cfg(test)]
mod tests {
    use super::super::reader::BinaryReader;
    use super::*;

    #[test]
    fn little_endian_round_trips_through_reader() {
        let mut w = BinaryWriter::new();
        w.write_u32(0x1234_5678);
        w.write_i16(-42);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(r.read_u32().unwrap(), 0x1234_5678);
        assert_eq!(r.read_i16().unwrap(), -42);
    }

    #[test]
    fn big_endian_round_trips_through_reader() {
        let mut w = BinaryWriter::with_endianness(Endianness::Big);
        w.write_u32(0x1234_5678);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::with_endianness(&bytes, Endianness::Big);
        assert_eq!(r.read_u32().unwrap(), 0x1234_5678);
    }

    #[test]
    fn patch_bytes_overwrites_in_place() {
        let mut w = BinaryWriter::new();
        w.write_u32(0); // placeholder
        w.write_u32(0xDEAD_BEEF);
        w.patch_bytes(0, &42u32.to_le_bytes());
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(r.read_u32().unwrap(), 42);
        assert_eq!(r.read_u32().unwrap(), 0xDEAD_BEEF);
    }
}
