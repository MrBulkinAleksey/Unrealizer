//! Sound and music exports, every engine generation → [`IrSound`].
//!
//! | Engine | Class | On-disk layout after the script properties |
//! |---|---|---|
//! | UE1/UE2 | `Sound` | `FName FileType`, [UE2: `f32`], `TLazyArray<u8>` (WAV) |
//! | UE1/UE2 | `Music` | `FName FileType`, [version-specific extras], `TLazyArray<u8>` (module) |
//! | UE3 | `SoundNodeWave` | `FByteBulkData` RawData (WAV), CompressedPCData (Ogg), Xbox360, PS3, ... |
//! | UE4/5 | `SoundWave` | cooked format container / raw bulk data |
//!
//! UE1/UE2 layouts were mapped from real samples (`AmbOutside.uax` v61,
//! `PlayerFootSteps.uax` v120: one `f32` precedes the lazy array). Rather
//! than hard-code every version's extras, the reader tries the lazy array at
//! small offsets after `FileType` and accepts the one whose skip position (or
//! the export end, for v61) matches exactly.
//!
//! UE3 follows UEViewer's `USoundNodeWave::Serialize` (four bulk payloads
//! after the properties). UE4/5 uses [`crate::assets::ue45::sound::read_sound_wave`]
//! (cooked `FFormatContainer`, raw bulk data, and `FStreamedAudioChunk`
//! reassembly), falling back to signature scan when structured read fails.

use crate::assets::common::{
    export_class_name, export_reader, read_fname_text, skip_property_list, skip_state_frame,
    PkgReader,
};
use crate::assets::ue3::props::{read_tag, skip_net_index, skip_value};
use crate::assets::ue3::texture::read_bulk_payload;
use crate::error::{ParseError, Result};
use crate::ir::sound::{AudioFormat, IrSound};
use crate::package::{EngineGeneration, ExportEntry, Package};

/// Export classes that hold sound or music payloads.
pub const SOUND_CLASSES: [&str; 4] = ["Sound", "Music", "SoundNodeWave", "SoundWave"];

/// Is `export` a sound or music object?
pub fn is_sound_export(pkg: &Package, export: &ExportEntry) -> bool {
    let class = export_class_name(pkg, export);
    SOUND_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(&class))
}

/// Indices of every sound/music export in the package.
pub fn sound_exports(pkg: &Package) -> Vec<usize> {
    (0..pkg.exports.len())
        .filter(|&i| is_sound_export(pkg, &pkg.exports[i]))
        .collect()
}

/// Read one sound/music export. `ubulk` is the UE4/5 sibling `.ubulk` file,
/// searched when the payload is not inline.
pub fn read_sound_export(
    pkg: &Package,
    index: usize,
    data: &[u8],
    ubulk: Option<&[u8]>,
) -> Result<IrSound> {
    let export = pkg.exports.get(index).ok_or(ParseError::IndexOutOfRange {
        offset: 0,
        index: index as i64,
        len: pkg.exports.len(),
    })?;
    let class = export_class_name(pkg, export);
    let bytes = export_bytes(export, data)?;
    let structured = match pkg.header.generation {
        EngineGeneration::Ue1 | EngineGeneration::Ue2 => read_ue12(pkg, export, data),
        EngineGeneration::Ue3 => read_ue3(pkg, export, data),
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => {
            return match crate::assets::ue45::sound::read_sound_wave(pkg, export, data, ubulk) {
                Ok(s) => Ok(s),
                Err(err) => {
                    let payload = find_payload(bytes)
                        .or_else(|| ubulk.and_then(find_payload))
                        .map(<[u8]>::to_vec)
                        .ok_or_else(|| ParseError::InvalidData {
                            offset: export.serial_offset.max(0) as u64,
                            message: format!(
                                "{class} {}: {err}; no signature fallback found",
                                export.object_name
                            ),
                        })?;
                    Ok(IrSound::new(export.object_name.clone(), class, payload))
                }
            };
        }
    };
    let payload = match structured {
        Ok(p) => p,
        Err(err) => find_payload(bytes)
            .or_else(|| ubulk.and_then(find_payload))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| ParseError::InvalidData {
                offset: export.serial_offset.max(0) as u64,
                message: format!(
                    "{class} {}: no audio payload found ({err}); streamed or console-only data is not supported",
                    export.object_name
                ),
            })?,
    };
    Ok(IrSound::new(export.object_name.clone(), class, payload))
}

/// Read the sound/music export named `name` (case-insensitive).
pub fn read_sound_by_name(
    pkg: &Package,
    name: &str,
    data: &[u8],
    ubulk: Option<&[u8]>,
) -> Result<IrSound> {
    let index = sound_exports(pkg)
        .into_iter()
        .find(|&i| pkg.exports[i].object_name.eq_ignore_ascii_case(name))
        .ok_or_else(|| ParseError::MissingExport { name: name.into() })?;
    read_sound_export(pkg, index, data, ubulk)
}

/// The first sound/music export that yields a payload (with optional `.ubulk`).
pub fn read_first_sound_with_bulk(
    pkg: &Package,
    data: &[u8],
    ubulk: Option<&[u8]>,
) -> Result<IrSound> {
    let mut first_err = None;
    for i in sound_exports(pkg) {
        match read_sound_export(pkg, i, data, ubulk) {
            Ok(sound) => return Ok(sound),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    // Pass on why the first sound failed rather than a generic message.
    Err(first_err.unwrap_or(ParseError::InvalidData {
        offset: 0,
        message: "no Sound/Music export with a readable payload".into(),
    }))
}

/// The first sound/music export that yields a payload.
pub fn read_first_sound(pkg: &Package, data: &[u8]) -> Result<IrSound> {
    read_first_sound_with_bulk(pkg, data, None)
}

fn export_bytes<'a>(export: &ExportEntry, data: &'a [u8]) -> Result<&'a [u8]> {
    let start = export.serial_offset.max(0) as usize;
    let end = start.saturating_add(export.serial_size.max(0) as usize);
    data.get(start..end).ok_or(ParseError::UnexpectedEof {
        offset: start as u64,
        needed: export.serial_size.max(0) as usize,
        available: data.len().saturating_sub(start),
    })
}

/// UE1/UE2 `USound` / `UMusic`: properties, `FileType`, then the lazy array.
fn read_ue12(pkg: &Package, export: &ExportEntry, data: &[u8]) -> Result<Vec<u8>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame(&mut r, export)?;
    skip_property_list(&mut r, pkg)?;
    let _file_type = read_fname_text(&mut r, pkg)?;
    let after_type = r.pos();
    // Version-specific fields between FileType and the data (UE2 `Sound`
    // adds one f32; some `Music` versions add more): try a few offsets and
    // keep the only one whose lazy-array bookkeeping matches.
    for extra in [0u64, 2, 4, 6, 8] {
        if let Some(mut payload) = try_lazy_array(&mut r, after_type + extra, export) {
            // Dreamcast USound prepends four zero bytes before the embedded RIFF WAVE.
            if payload.len() >= 16
                && payload[..4] == [0, 0, 0, 0]
                && &payload[4..8] == b"RIFF"
                && &payload[12..16] == b"WAVE"
            {
                payload.drain(..4);
            }
            return Ok(payload);
        }
    }
    Err(ParseError::InvalidData {
        offset: export.serial_offset.max(0) as u64 + after_type,
        message: "no TLazyArray payload after FileType".into(),
    })
}

/// A `TLazyArray<u8>` at `pos`: versions > 61 store the absolute file offset
/// of its end first, which must match; v61 arrays must end the export.
fn try_lazy_array(r: &mut PkgReader<'_>, pos: u64, export: &ExportEntry) -> Option<Vec<u8>> {
    r.seek(pos).ok()?;
    let skip_pos = if r.version > 61 {
        Some(r.read_i32().ok()? as i64)
    } else {
        None
    };
    let count = r.read_compact_index().ok()?;
    if count <= 0 {
        return None;
    }
    let payload = r.read_bytes(count as usize).ok()?.to_vec();
    let end = r.pos();
    let ok = match skip_pos {
        Some(skip) => skip == export.serial_offset + end as i64,
        None => end == export.serial_size as u64,
    };
    ok.then_some(payload)
}

/// UE3 `USoundNodeWave`: properties then RawData, CompressedPCData,
/// CompressedXbox360Data, CompressedPS3Data bulk payloads. Prefer source
/// WAV, then the PC Ogg stream, then whatever console payload is present.
fn read_ue3(pkg: &Package, export: &ExportEntry, data: &[u8]) -> Result<Vec<u8>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_net_index(&mut r)?;
    while let Some(tag) = read_tag(&mut r, pkg)? {
        skip_value(&mut r, &tag)?;
    }
    let mut payloads = Vec::new();
    for _ in 0..4 {
        match read_bulk_payload(r.reader_mut()) {
            Ok(Some(p)) if !p.is_empty() => payloads.push(p),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let rank = |p: &Vec<u8>| match AudioFormat::detect(p) {
        AudioFormat::Wav => 0,
        AudioFormat::Ogg => 1,
        _ => 2,
    };
    payloads
        .into_iter()
        .min_by_key(rank)
        .ok_or_else(|| ParseError::InvalidData {
            offset: export.serial_offset.max(0) as u64,
            message: "SoundNodeWave has no inline bulk payload".into(),
        })
}

/// Locate a complete audio payload inside `bytes` by signature: a RIFF WAVE
/// whose size fits, a whole Ogg page chain, or a tracker module header.
pub fn find_payload(bytes: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    while i + 12 <= bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(b"RIFF") && &rest[8..12] == b"WAVE" {
            let size = u32::from_le_bytes(rest[4..8].try_into().ok()?) as usize;
            if let Some(end) = size.checked_add(8).filter(|&e| e <= rest.len()) {
                return Some(&rest[..end]);
            }
        } else if rest.starts_with(b"OggS") {
            if let Some(len) = ogg_chain_len(rest) {
                return Some(&rest[..len]);
            }
        } else if rest.starts_with(b"IMPM")
            || rest.starts_with(b"Extended Module: ")
            || (rest.len() >= 48 && &rest[44..48] == b"SCRM")
        {
            return Some(rest);
        }
        i += 1;
    }
    None
}

/// Byte length of the Ogg page chain starting at `bytes[0]`, through the
/// end-of-stream page (or the last whole page).
fn ogg_chain_len(bytes: &[u8]) -> Option<usize> {
    let mut pos = 0;
    while bytes.get(pos..pos + 4) == Some(b"OggS") {
        let header_type = *bytes.get(pos + 5)?;
        let segments = *bytes.get(pos + 26)? as usize;
        let table = bytes.get(pos + 27..pos + 27 + segments)?;
        let body: usize = table.iter().map(|&b| b as usize).sum();
        let next = pos + 27 + segments + body;
        if next > bytes.len() {
            break;
        }
        pos = next;
        if header_type & 0x04 != 0 {
            break;
        }
    }
    (pos > 0).then_some(pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::{ImportEntry, NameTableEntry, ObjectRef, PackageHeader, PACKAGE_FILE_TAG};

    fn ue3_package(data_len: usize) -> Package {
        let header = PackageHeader {
            tag: PACKAGE_FILE_TAG,
            generation: EngineGeneration::Ue3,
            version: 512,
            licensee_version: 0,
            legacy_file_version: 0,
            file_version_ue4: 0,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name: "None".into(),
            package_flags: 0,
            name_count: 0,
            name_offset: 0,
            export_count: 1,
            export_offset: 0,
            import_count: 1,
            import_offset: 0,
            depends_offset: None,
            guid: None,
            generations: Vec::new(),
            engine_version: None,
            cooker_version: None,
            compression_flags: None,
            compressed_chunks: Vec::new(),
            bulk_data_start_offset: 0,
            soft_object_path_count: 0,
            unversioned: false,
        };
        let names = ["None", "Duration", "FloatProperty"]
            .iter()
            .map(|n| NameTableEntry {
                name: (*n).into(),
                ..Default::default()
            })
            .collect();
        Package {
            header,
            names,
            imports: vec![ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "SoundNodeWave".into(),
            }],
            exports: vec![ExportEntry {
                class: ObjectRef::Import(0),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                object_name: "Shot".into(),
                flags: 0,
                serial_size: data_len as i64,
                serial_offset: 0,
            }],
            reverse_bytes: false,
            source_dir: None,
        }
    }

    fn bulk(w: &mut BinaryWriter, payload: &[u8]) {
        w.write_u32(0); // inline, uncompressed
        w.write_i32(payload.len() as i32);
        w.write_i32(payload.len() as i32);
        w.write_i32(-1);
        w.write_bytes(payload);
    }

    #[test]
    fn ue3_sound_node_wave_prefers_pc_ogg_over_console_data() {
        let ogg = [b"OggS".as_slice(), &[0u8; 24]].concat();
        let mut w = BinaryWriter::new();
        w.write_i32(0); // NetIndex
        for v in [1, 0, 2, 0] {
            w.write_i32(v); // Duration FloatProperty
        }
        w.write_i32(4);
        w.write_i32(0);
        w.write_f32(1.5);
        w.write_i32(0); // None
        w.write_i32(0);
        bulk(&mut w, &[]); // RawData: stripped by the cooker
        bulk(&mut w, &ogg); // CompressedPCData
        bulk(&mut w, b"XMA2 console bytes"); // CompressedXbox360Data
        bulk(&mut w, &[]); // CompressedPS3Data
        let data = w.into_bytes();
        let pkg = ue3_package(data.len());
        let s = read_sound_export(&pkg, 0, &data, None).unwrap();
        assert_eq!(
            (s.class.as_str(), s.format),
            ("SoundNodeWave", AudioFormat::Ogg)
        );
        assert_eq!(s.data, ogg);
    }

    fn ogg_page(header_type: u8, body: &[u8]) -> Vec<u8> {
        let mut p = b"OggS".to_vec();
        p.extend([0, header_type]);
        p.extend([0u8; 20]); // granule, serial, sequence, crc
        p.push(1);
        p.push(body.len() as u8);
        p.extend_from_slice(body);
        p
    }

    #[test]
    fn finds_ogg_chain_through_end_of_stream() {
        let mut bytes = b"junk".to_vec();
        let mut stream = ogg_page(2, b"head");
        stream.extend(ogg_page(4, b"tail"));
        bytes.extend(&stream);
        bytes.extend(b"trailing bulk header");
        assert_eq!(find_payload(&bytes), Some(&stream[..]));
    }

    #[test]
    fn finds_riff_only_when_size_fits() {
        let mut wav = b"RIFF".to_vec();
        wav.extend(8u32.to_le_bytes());
        wav.extend(b"WAVEdata");
        let mut bytes = vec![1, 2, 3];
        bytes.extend(&wav);
        assert_eq!(find_payload(&bytes), Some(&wav[..]));
        assert_eq!(find_payload(&wav[..12]), None);
    }
}
