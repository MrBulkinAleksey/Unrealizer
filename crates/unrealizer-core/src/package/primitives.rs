//! Primitive value types shared across every package format: strings, GUIDs,
//! and the small math structs (`FVector`, `FRotator`, `FColor`) that appear
//! throughout property data.

use crate::binary::{BinaryReader, BinaryWriter, Endianness};
use crate::error::{ParseError, Result};
use crate::package::compact_index::{read_compact_index, write_compact_index};

/// Reads a length-prefixed string whose length is an `FCompactIndex`
/// (UE1/UE2/UE3). A positive count is ASCII bytes including a trailing NUL;
/// a negative count (UE3 only) is UTF-16 code units including a trailing
/// NUL. UE1/UE2 never emit a negative count.
pub fn read_fstring_compact(r: &mut BinaryReader) -> Result<String> {
    let offset = r.position();
    let count = read_compact_index(r)?;
    read_fstring_body(r, offset, count)
}

pub fn write_fstring_compact(w: &mut BinaryWriter, value: &str) {
    if value.is_empty() {
        write_compact_index(w, 0);
        return;
    }
    write_compact_index(w, (value.len() + 1) as i32);
    w.write_bytes(value.as_bytes());
    w.write_u8(0);
}

/// Reads a length-prefixed string whose length is a plain `i32` (UE4/UE5).
/// Same sign convention as the compact-index form.
pub fn read_fstring_fixed(r: &mut BinaryReader) -> Result<String> {
    let offset = r.position();
    let count = r.read_i32()?;
    read_fstring_body(r, offset, count)
}

pub fn write_fstring_fixed(w: &mut BinaryWriter, value: &str) {
    if value.is_empty() {
        w.write_i32(0);
        return;
    }
    w.write_i32((value.len() + 1) as i32);
    w.write_bytes(value.as_bytes());
    w.write_u8(0);
}

fn read_fstring_body(r: &mut BinaryReader, offset: u64, count: i32) -> Result<String> {
    if count == 0 {
        return Ok(String::new());
    }

    if count > 0 {
        let bytes = r.read_bytes(count as usize)?;
        let text = &bytes[..bytes.len().saturating_sub(1)];
        Ok(String::from_utf8_lossy(text).into_owned())
    } else {
        let units = count.checked_neg().ok_or(ParseError::InvalidStringLength {
            offset,
            length: count as i64,
        })? as usize;
        let byte_len = units
            .checked_mul(2)
            .ok_or(ParseError::InvalidStringLength {
                offset,
                length: count as i64,
            })?;
        let bytes = r.read_bytes(byte_len)?;
        let mut units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| match r.endianness() {
                Endianness::Little => u16::from_le_bytes([pair[0], pair[1]]),
                Endianness::Big => u16::from_be_bytes([pair[0], pair[1]]),
            })
            .collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        // Some shipped UE2/UC2 packages (e.g. WarfareFonts.utx) contain
        // lone surrogates in their FString UTF-16 streams. The engine
        // tolerates those, so we decode lossily instead of rejecting the
        // package outright.
        Ok(from_utf16_lossy_with_detailed_surrogates(&units))
    }
}

/// 128-bit globally unique identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct FGuid {
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
}

impl FGuid {
    pub fn read(r: &mut BinaryReader) -> Result<Self> {
        Ok(Self {
            a: r.read_u32()?,
            b: r.read_u32()?,
            c: r.read_u32()?,
            d: r.read_u32()?,
        })
    }

    pub fn write(&self, w: &mut BinaryWriter) {
        w.write_u32(self.a);
        w.write_u32(self.b);
        w.write_u32(self.c);
        w.write_u32(self.d);
    }
}

impl std::fmt::Display for FGuid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:08X}{:08X}{:08X}{:08X}",
            self.a, self.b, self.c, self.d
        )
    }
}

/// 3D vector with 32-bit float components.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FVector {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl FVector {
    pub fn read(r: &mut BinaryReader) -> Result<Self> {
        Ok(Self {
            x: r.read_f32()?,
            y: r.read_f32()?,
            z: r.read_f32()?,
        })
    }

    pub fn write(&self, w: &mut BinaryWriter) {
        w.write_f32(self.x);
        w.write_f32(self.y);
        w.write_f32(self.z);
    }
}

/// Rotation as three 32-bit integers, 65536 units per full turn on each
/// axis. This is the UE1-3 on-disk representation; UE4/5 property data
/// stores rotators as floats instead, handled in the property-serialization
/// stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FRotator {
    pub pitch: i32,
    pub yaw: i32,
    pub roll: i32,
}

impl FRotator {
    pub fn read(r: &mut BinaryReader) -> Result<Self> {
        Ok(Self {
            pitch: r.read_i32()?,
            yaw: r.read_i32()?,
            roll: r.read_i32()?,
        })
    }

    pub fn write(&self, w: &mut BinaryWriter) {
        w.write_i32(self.pitch);
        w.write_i32(self.yaw);
        w.write_i32(self.roll);
    }
}

/// 8-bit-per-channel color. Serialized on disk in B,G,R,A byte order (the
/// historical `FColor` layout), exposed here as named RGBA fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl FColor {
    pub fn read(r: &mut BinaryReader) -> Result<Self> {
        let b = r.read_u8()?;
        let g = r.read_u8()?;
        let red = r.read_u8()?;
        let a = r.read_u8()?;
        Ok(Self { r: red, g, b, a })
    }

    pub fn write(&self, w: &mut BinaryWriter) {
        w.write_u8(self.b);
        w.write_u8(self.g);
        w.write_u8(self.r);
        w.write_u8(self.a);
    }
}

/// Decode a UTF-16LE code-unit slice into a `String`, accepting lone
/// surrogates lossily so that malformed game packages can still be read.
///
/// The standard library's `String::from_utf16` returns `Err` on any lone
/// surrogate. Here we do the same correct surrogate-pair stitching, but
/// replace lone surrogates with the standard lossy replacement character
/// (U+FFFD) instead of failing.
fn from_utf16_lossy_with_detailed_surrogates(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len());
    let len = units.len();
    let mut i = 0;
    while i < len {
        let unit = units[i];
        if unit < 0xD800 || unit > 0xDFFF {
            // Normal BMP code point.
            if let Some(Ok(c)) = char::decode_utf16([unit]).next() {
                out.push(c);
            }
            i += 1;
            continue;
        }
        if unit >= 0xD800 && unit <= 0xDBFF {
            // High surrogate: expect a following low surrogate.
            if i + 1 < len {
                let low = units[i + 1];
                if low >= 0xDC00 && low <= 0xDFFF {
                    let cp = 0x10000 + (((unit as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                    if let Some(c) = char::from_u32(cp) {
                        out.push(c);
                    }
                    i += 2;
                    continue;
                }
            }
            // Lone high surrogate -> replacement character.
            out.push(std::char::REPLACEMENT_CHARACTER);
            i += 1;
            continue;
        }
        // Lone low surrogate.
        out.push(std::char::REPLACEMENT_CHARACTER);
        i += 1;
    }
    out
}

#[cfg(test)]

mod tests {
    use super::*;

    #[test]
    fn ascii_fstring_round_trips_through_compact_length() {
        let mut w = BinaryWriter::new();
        write_fstring_compact(&mut w, "Texture2D");
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(read_fstring_compact(&mut r).unwrap(), "Texture2D");
    }

    #[test]
    fn empty_fstring_round_trips() {
        let mut w = BinaryWriter::new();
        write_fstring_compact(&mut w, "");
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(read_fstring_compact(&mut r).unwrap(), "");
    }

    #[test]
    fn utf16_fstring_decodes_negative_count() {
        // Manually build a UE3-style unicode FString: count = -(len+1), then
        // UTF-16LE code units plus a trailing NUL.
        let text = "héllo";
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, -((units.len() as i32) + 1));
        for u in &units {
            w.write_u16(*u);
        }
        w.write_u16(0);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(read_fstring_compact(&mut r).unwrap(), text);
    }

    #[test]
    fn utf16_fstring_accepts_lone_surrogates_lossily() {
        // Some UE2/UC2 packages ship FString properties with lone surrogates
        // mixed with valid BMP characters and a valid surrogate pair.
        //
        // Build a synthetic stream:
        //   - U+0041 'A'  -> valid BMP
        //   - U+D800       -> lone high surrogate (must not panic)
        //   - U+0042 'B'  -> valid BMP
        //   - U+D7FF       -> last non-surrogate BMP code point, still valid
        //   - U+DC00       -> lone low surrogate (must not panic)
        //   - U+0043 'C'  -> valid BMP
        //   - high (0xD900) + low (0xDF00) -> valid surrogate pair for U+10300
        //     (if that codepoint is valid, which it isn't in Unicode 15; still
        //     we just need the code path exercised, and we treat the resulting
        //     code point lossily via char::from_u32)
        let units = vec![
            0x0041, // 'A'
            0xD800, // lone high surrogate
            0x0042, // 'B'
            0xD7FF, // max non-surrogate BMP
            0xDC00, // lone low surrogate
            0x0043, // 'C'
            0xD900, // high surrogate
            0xDF00, // low surrogate
        ];
        // Negative count form: -(units.len() + 1) for the trailing NUL.
        let mut w = BinaryWriter::new();
        let count: i32 = -(units.len() as i32 + 1);
        write_compact_index(&mut w, count);
        for u in &units {
            w.write_u16(*u);
        }
        w.write_u16(0);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let s = read_fstring_compact(&mut r).unwrap();
        // We don't assert the exact replacement-character count here because
        // that's an implementation detail; the important guarantee is that the
        // call does not panic and returns a String containing the valid BMP
        // characters that were present.
        assert!(s.contains('A') && s.contains('B') && s.contains('C'));
    }

    #[test]
    fn from_utf16_lossy_replaces_lone_surrogates() {
        // Lone high surrogate -> one replacement character.
        let s = from_utf16_lossy_with_detailed_surrogates(&[0xD800]);
        assert_eq!(s, std::char::REPLACEMENT_CHARACTER.to_string());

        // Lone low surrogate -> one replacement character.
        let s = from_utf16_lossy_with_detailed_surrogates(&[0xDC00]);
        assert_eq!(s, std::char::REPLACEMENT_CHARACTER.to_string());

        // Valid surrogate pair -> one extended-plane character.
        let s = from_utf16_lossy_with_detailed_surrogates(&[0xD83D, 0xDE00]);
        assert_eq!(s, "\u{1F600}");

        // Mixed stream: 'A', lone high, valid pair, lone low, 'C'.
        let s = from_utf16_lossy_with_detailed_surrogates(&[
            0x0041, 0xD800, 0xD83D, 0xDE00, 0xDC00, 0x0043,
        ]);
        assert!(s.contains('A') && s.contains('C') && s.contains('\u{1F600}'));
    }

    #[test]
    fn fixed_length_fstring_round_trips() {
        let mut w = BinaryWriter::new();
        write_fstring_fixed(&mut w, "StaticMesh");
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(read_fstring_fixed(&mut r).unwrap(), "StaticMesh");
    }

    #[test]
    fn guid_round_trips_and_formats_as_hex() {
        let guid = FGuid {
            a: 1,
            b: 2,
            c: 3,
            d: 0xDEAD_BEEF,
        };
        let mut w = BinaryWriter::new();
        guid.write(&mut w);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(FGuid::read(&mut r).unwrap(), guid);
        assert_eq!(format!("{guid}"), "000000010000000200000003DEADBEEF");
    }

    #[test]
    fn color_serializes_in_bgra_byte_order() {
        let color = FColor {
            r: 10,
            g: 20,
            b: 30,
            a: 40,
        };
        let mut w = BinaryWriter::new();
        color.write(&mut w);
        let bytes = w.into_bytes();
        assert_eq!(bytes, vec![30, 20, 10, 40]);
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(FColor::read(&mut r).unwrap(), color);
    }

    #[test]
    fn vector_and_rotator_round_trip() {
        let v = FVector {
            x: 1.5,
            y: -2.25,
            z: 3.0,
        };
        let mut w = BinaryWriter::new();
        v.write(&mut w);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(FVector::read(&mut r).unwrap(), v);

        let rot = FRotator {
            pitch: 100,
            yaw: -200,
            roll: 300,
        };
        let mut w = BinaryWriter::new();
        rot.write(&mut w);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert_eq!(FRotator::read(&mut r).unwrap(), rot);
    }
}
