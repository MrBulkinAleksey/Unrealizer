//! `FCompactIndex`: the variable-length signed integer encoding used
//! throughout UE1-3 packages (name/object references, array counts, string
//! lengths). Encodes as 1-5 bytes:
//!
//! - Byte 0: bit 7 = sign, bit 6 = "more bytes follow", bits 5-0 = value bits 0-5
//! - Bytes 1-3 (if present): bit 7 = "more bytes follow", bits 6-0 = next 7 value bits
//! - Byte 4 (if present): all 8 bits = final value bits, no continuation flag
//!
//! This gives up to 35 magnitude bits, comfortably covering the full `i32`
//! range, so a well-formed compact index never needs more than 5 bytes.

use crate::binary::{BinaryReader, BinaryWriter};
use crate::error::{ParseError, Result};

const SIGN_BIT: u8 = 0x80;
const CONTINUE_BIT: u8 = 0x80;
const FIRST_CONTINUE_BIT: u8 = 0x40;
const FIRST_VALUE_MASK: u8 = 0x3F;
const VALUE_MASK: u8 = 0x7F;

pub fn read_compact_index(r: &mut BinaryReader) -> Result<i32> {
    let start = r.position();

    let b0 = r.read_u8()?;
    let sign = b0 & SIGN_BIT != 0;
    let mut value: u32 = (b0 & FIRST_VALUE_MASK) as u32;

    if b0 & FIRST_CONTINUE_BIT != 0 {
        let b1 = r.read_u8()?;
        value |= ((b1 & VALUE_MASK) as u32) << 6;

        if b1 & CONTINUE_BIT != 0 {
            let b2 = r.read_u8()?;
            value |= ((b2 & VALUE_MASK) as u32) << 13;

            if b2 & CONTINUE_BIT != 0 {
                let b3 = r.read_u8()?;
                value |= ((b3 & VALUE_MASK) as u32) << 20;

                if b3 & CONTINUE_BIT != 0 {
                    let b4 = r.read_u8()?;
                    value |= (b4 as u32) << 27;
                }
            }
        }
    }

    if value > i32::MAX as u32 && !(sign && value == 1u32 << 31) {
        return Err(ParseError::CompactIndexTooLong { offset: start });
    }

    let magnitude = value as i32;
    Ok(if sign {
        magnitude.wrapping_neg()
    } else {
        magnitude
    })
}

pub fn write_compact_index(w: &mut BinaryWriter, value: i32) {
    let sign = value < 0;
    let mut magnitude: u32 = value.unsigned_abs();

    let mut b0 = (magnitude & FIRST_VALUE_MASK as u32) as u8;
    magnitude >>= 6;
    if sign {
        b0 |= SIGN_BIT;
    }

    if magnitude == 0 {
        w.write_u8(b0);
        return;
    }
    b0 |= FIRST_CONTINUE_BIT;
    w.write_u8(b0);

    let mut b1 = (magnitude & VALUE_MASK as u32) as u8;
    magnitude >>= 7;
    if magnitude == 0 {
        w.write_u8(b1);
        return;
    }
    b1 |= CONTINUE_BIT;
    w.write_u8(b1);

    let mut b2 = (magnitude & VALUE_MASK as u32) as u8;
    magnitude >>= 7;
    if magnitude == 0 {
        w.write_u8(b2);
        return;
    }
    b2 |= CONTINUE_BIT;
    w.write_u8(b2);

    let mut b3 = (magnitude & VALUE_MASK as u32) as u8;
    magnitude >>= 7;
    if magnitude == 0 {
        w.write_u8(b3);
        return;
    }
    b3 |= CONTINUE_BIT;
    w.write_u8(b3);

    let b4 = (magnitude & 0xFF) as u8;
    w.write_u8(b4);
}

/// Number of bytes `value` would encode to, without writing anything.
pub fn compact_index_len(value: i32) -> usize {
    let mut magnitude: u32 = value.unsigned_abs();
    magnitude >>= 6;
    if magnitude == 0 {
        return 1;
    }
    magnitude >>= 7;
    if magnitude == 0 {
        return 2;
    }
    magnitude >>= 7;
    if magnitude == 0 {
        return 3;
    }
    magnitude >>= 7;
    if magnitude == 0 {
        return 4;
    }
    5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(value: i32) {
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, value);
        let bytes = w.into_bytes();
        assert_eq!(bytes.len(), compact_index_len(value));
        let mut r = BinaryReader::new(&bytes);
        let decoded = read_compact_index(&mut r).unwrap();
        assert_eq!(decoded, value, "round trip failed for {value}");
        assert_eq!(
            r.remaining(),
            0,
            "encoding for {value} left trailing bytes unread"
        );
    }

    #[test]
    fn round_trips_required_values() {
        for value in [0, 1, -1, 127, 128, 16383, 16384, i32::MAX, i32::MIN] {
            round_trip(value);
        }
    }

    #[test]
    fn round_trips_boundary_and_negative_values() {
        for value in [
            -127,
            -128,
            -16383,
            -16384,
            63,
            -63,
            64,
            -64,
            8191,
            -8191,
            8192,
            -8192,
            i32::MAX - 1,
            i32::MIN + 1,
        ] {
            round_trip(value);
        }
    }

    #[test]
    fn single_byte_encoding_has_no_continuation_bit() {
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, 5);
        assert_eq!(w.into_bytes(), vec![5]);
    }

    #[test]
    fn negative_zero_magnitude_encodes_sign_bit_only_on_nonzero() {
        // -0 isn't representable as a distinct i32 value; 0 must never carry
        // the sign bit regardless of how it's produced.
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, 0);
        assert_eq!(w.into_bytes(), vec![0]);
    }

    #[test]
    fn truncated_multi_byte_index_reports_eof() {
        // First byte signals continuation, but no second byte follows.
        let data = [0x40u8];
        let mut r = BinaryReader::new(&data);
        assert!(read_compact_index(&mut r).is_err());
    }
}
