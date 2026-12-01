//! Write PCM WAV sounds into a UE1/UE2 sound package (`.uax`).
//!
//! The layout mirrors the stock packages the reader was mapped from
//! (`PlayerFootSteps.uax`): header, name table, export payloads, import
//! table, export table. Each `Sound` export is an empty property list,
//! `FileType = WAV`, the UE2-only `f32` (UEViewer reads it for UT2004
//! licensee >= 2; stock files hold 1.0), then a `TLazyArray<u8>` with the
//! RIFF bytes. The package's own name comes from the file name, so callers
//! save the result as `<Package>.uax`.

use std::collections::HashMap;

use crate::binary::BinaryWriter;
use crate::codecs::audio::parse_wav;
use crate::error::{ParseError, Result};
use crate::package::compact_index::write_compact_index;
use crate::package::PACKAGE_FILE_TAG;

/// Which game the package is written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UaxTarget {
    /// Unreal Tournament (1999): package version 69.
    Ut99,
    /// Unreal Tournament 2004: package version 128, licensee 29.
    Ut2004,
}

impl UaxTarget {
    fn versions(self) -> (u16, u16) {
        match self {
            UaxTarget::Ut99 => (69, 0),
            UaxTarget::Ut2004 => (128, 29),
        }
    }
}

/// One sound to pack: object name and RIFF WAVE bytes (PCM, 8 or 16 bit).
pub struct UaxSound<'a> {
    pub name: &'a str,
    pub wav: &'a [u8],
}

const NAME_FLAGS: u32 = 0x0407_0010;
/// RF_Public | RF_Standalone | RF_LoadForClient | RF_LoadForServer | RF_LoadForEdit.
const SOUND_FLAGS: u32 = 0x000F_0004;
const PACKAGE_FLAGS: u32 = 0x0007_0004;

#[derive(Default)]
struct Names {
    list: Vec<String>,
    index: HashMap<String, i32>,
}

impl Names {
    fn get(&mut self, name: &str) -> i32 {
        let key = name.to_ascii_lowercase();
        if let Some(&i) = self.index.get(&key) {
            return i;
        }
        let i = self.list.len() as i32;
        self.list.push(name.to_string());
        self.index.insert(key, i);
        i
    }
}

fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() < 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(ParseError::InvalidData {
            offset: 0,
            message: format!("'{name}' is not a valid object name (letters, digits, _)"),
        })
    }
}

/// Build a `.uax` holding `sounds`, optionally inside one group (referenced
/// in game as `Package.Group.Sound`).
pub fn write_uax(
    target: UaxTarget,
    group: Option<&str>,
    sounds: &[UaxSound<'_>],
) -> Result<Vec<u8>> {
    for s in sounds {
        check_name(s.name)?;
        let info = parse_wav(s.wav)?;
        if info.format_tag != 1 || !matches!(info.bits_per_sample, 8 | 16) {
            return Err(ParseError::Unsupported(format!(
                "{}: UE1/UE2 sounds must be 8- or 16-bit PCM WAV (format {}, {} bit)",
                s.name, info.format_tag, info.bits_per_sample
            )));
        }
    }
    if let Some(g) = group {
        check_name(g)?;
    }
    let (version, licensee) = target.versions();

    let mut names = Names::default();
    let none = names.get("None");
    let wav = names.get("WAV");
    let (core, engine) = (names.get("Core"), names.get("Engine"));
    let (class, package, sound) = (names.get("Class"), names.get("Package"), names.get("Sound"));
    let sound_names: Vec<i32> = sounds.iter().map(|s| names.get(s.name)).collect();
    let group_name = group.map(|g| names.get(g));

    let mut w = BinaryWriter::new();
    w.write_u32(PACKAGE_FILE_TAG);
    w.write_u16(version);
    w.write_u16(licensee);
    w.write_u32(0x1); // PKG_AllowDownload
    let table_fields = w.position();
    for _ in 0..6 {
        w.write_i32(0); // name/export/import counts and offsets, patched below
    }
    w.write_bytes(&guid_for(sounds));
    w.write_i32(1); // one generation
    let export_count = sounds.len() as i32 + group.is_some() as i32;
    w.write_i32(export_count);
    w.write_i32(names.list.len() as i32);

    let name_offset = w.position() as i32;
    for n in &names.list {
        write_compact_index(&mut w, n.len() as i32 + 1);
        w.write_bytes(n.as_bytes());
        w.write_u8(0);
        w.write_u32(NAME_FLAGS);
    }

    let mut serials = Vec::new();
    for s in sounds {
        let start = w.position() as i32;
        write_compact_index(&mut w, none);
        write_compact_index(&mut w, wav);
        if target == UaxTarget::Ut2004 {
            w.write_f32(1.0);
        }
        let skip_pos = w.position() as usize;
        w.write_i32(0);
        write_compact_index(&mut w, s.wav.len() as i32);
        w.write_bytes(s.wav);
        let end = w.position() as i32;
        w.patch_bytes(skip_pos as u64, &end.to_le_bytes());
        serials.push((start, end - start));
    }
    let group_serial = group.map(|_| {
        let start = w.position() as i32;
        write_compact_index(&mut w, none);
        (start, w.position() as i32 - start)
    });

    // Imports: 0 Engine.Sound (class), 1 Engine, 2 Core.Package (class), 3 Core.
    let import_offset = w.position() as i32;
    for (class_package, class_name, outer, object) in [
        (core, class, -2, sound),
        (core, package, 0, engine),
        (core, class, -4, package),
        (core, package, 0, core),
    ] {
        write_compact_index(&mut w, class_package);
        write_compact_index(&mut w, class_name);
        w.write_i32(outer);
        write_compact_index(&mut w, object);
    }

    let export_offset = w.position() as i32;
    let group_ref = if group.is_some() {
        sounds.len() as i32 + 1
    } else {
        0
    };
    for (i, &(offset, size)) in serials.iter().enumerate() {
        write_export(
            &mut w,
            -1,
            group_ref,
            sound_names[i],
            SOUND_FLAGS,
            size,
            offset,
        );
    }
    if let (Some(name), Some((offset, size))) = (group_name, group_serial) {
        write_export(&mut w, -3, 0, name, PACKAGE_FLAGS, size, offset);
    }

    let mut fields = Vec::new();
    for v in [
        names.list.len() as i32,
        name_offset,
        export_count,
        export_offset,
        4,
        import_offset,
    ] {
        fields.extend(v.to_le_bytes());
    }
    w.patch_bytes(table_fields, &fields);
    Ok(w.into_bytes())
}

fn write_export(
    w: &mut BinaryWriter,
    class: i32,
    outer: i32,
    name: i32,
    flags: u32,
    size: i32,
    offset: i32,
) {
    write_compact_index(w, class);
    write_compact_index(w, 0); // super
    w.write_i32(outer);
    write_compact_index(w, name);
    w.write_u32(flags);
    write_compact_index(w, size);
    write_compact_index(w, offset);
}

/// Deterministic package GUID (FNV-1a over the content), so identical input
/// gives identical bytes.
fn guid_for(sounds: &[UaxSound<'_>]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (lane, chunk) in out.chunks_mut(8).enumerate() {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ lane as u64;
        for s in sounds {
            for &b in s.name.as_bytes().iter().chain(s.wav) {
                h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
            }
        }
        chunk.copy_from_slice(&h.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::sound::{read_sound_by_name, sound_exports};
    use crate::codecs::audio::write_pcm_wav;
    use crate::package::Package;

    #[test]
    fn written_uax_reads_back_for_both_targets() {
        let a = write_pcm_wav(1, 22050, 16, &[1, 0, 2, 0, 3, 0]);
        let b = write_pcm_wav(2, 44100, 8, &[9, 8, 7, 6]);
        for target in [UaxTarget::Ut99, UaxTarget::Ut2004] {
            for group in [None, Some("Shots")] {
                let bytes = write_uax(
                    target,
                    group,
                    &[
                        UaxSound {
                            name: "Boom",
                            wav: &a,
                        },
                        UaxSound {
                            name: "Click",
                            wav: &b,
                        },
                    ],
                )
                .unwrap();
                let pkg = Package::parse(&bytes).unwrap();
                assert_eq!(pkg.header.version, target.versions().0 as i32);
                assert_eq!(sound_exports(&pkg).len(), 2);
                assert_eq!(
                    read_sound_by_name(&pkg, "Boom", &bytes, None).unwrap().data,
                    a
                );
                assert_eq!(
                    read_sound_by_name(&pkg, "click", &bytes, None)
                        .unwrap()
                        .data,
                    b
                );
            }
        }
    }

    #[test]
    fn rejects_non_pcm_and_bad_names() {
        let wav = write_pcm_wav(1, 22050, 16, &[0, 0]);
        assert!(write_uax(
            UaxTarget::Ut99,
            None,
            &[UaxSound {
                name: "bad name",
                wav: &wav
            }]
        )
        .is_err());
        let mut adpcm = wav.clone();
        adpcm[20] = 0x11; // IMA ADPCM format tag
        assert!(write_uax(
            UaxTarget::Ut99,
            None,
            &[UaxSound {
                name: "X",
                wav: &adpcm
            }]
        )
        .is_err());
    }
}
