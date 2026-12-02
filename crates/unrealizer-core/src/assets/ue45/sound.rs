//! Cooked UE4/UE5 `USoundWave` reader (CUE4Parse / UEViewer `UnSound.h`):
//! supports cooked `FFormatContainer` (`OGG`, `PCM`, `WAV`, `ADPCM`, `OPUS`),
//! raw uncooked `RawData` bulk payloads, and `FStreamedAudioChunk` reassembly
//! across inline and `.ubulk` chunks.

use super::bulk::{read_bulk, BulkFiles};
use super::props::{skip_object_guid, Ctx, Prop};
use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::ir::sound::IrSound;
use crate::package::{ExportEntry, Package};

const VER_UE4_SOUND_COMPRESSION_TYPE_ADDED: i32 = 392;
const REMOVE_COMPRESSION_NAME: i32 = 12;
const MAX_FORMATS: i32 = 16;
const MAX_CHUNKS: i32 = 4096;

/// Reads a cooked or uncooked UE4/UE5 `SoundWave` export into [`IrSound`].
pub fn read_sound_wave(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    ubulk: Option<&[u8]>,
) -> Result<IrSound> {
    let ctx = Ctx::new(pkg)?;
    let off = u64::try_from(export.serial_offset).map_err(|_| ParseError::InvalidData {
        offset: 0,
        message: format!("SoundWave {}: negative serial offset", export.object_name),
    })?;
    let export_end = if export.serial_size > 0 {
        off.saturating_add(export.serial_size as u64)
            .min(data.len() as u64)
    } else {
        data.len() as u64
    };
    let mut r = BinaryReader::new(&data[..export_end as usize]);
    r.seek(off);

    let props = ctx.read_object_props(&mut r, "SoundWave")?;
    skip_object_guid(&mut r)?;

    let b_streaming = props.get("bStreaming").and_then(Prop::as_i64).unwrap_or(0) != 0;
    let raw_rate = props.get("SampleRate").and_then(Prop::as_i64);
    let raw_channels = props.get("NumChannels").and_then(Prop::as_i64);
    let sample_rate = raw_rate.unwrap_or(44_100).clamp(1_000, 384_000) as u32;
    let num_channels = raw_channels.unwrap_or(1).clamp(1, 16) as u16;

    let b_cooked = r.read_bool32()?;
    let after_cooked = r.position();
    let files = BulkFiles {
        data,
        ubulk,
        start: pkg.header.bulk_data_start_offset,
        ue4: ctx.ue4,
    };

    let fw_ver = ctx.custom_version(0xCFFC743F, 0x43B04480, 0x939114DF, 0x171D2073);
    let default_dummy = ctx.ue4 >= VER_UE4_SOUND_COMPRESSION_TYPE_ADDED
        && match fw_ver {
            Some(v) => v < REMOVE_COMPRESSION_NAME,
            None => !ctx.at_least(4, 13),
        };

    // Try primary DummyCompressionName guess; fall back once on unversioned/hybrid edge cases.
    let (format_name, payload) = match try_read_sound_body(
        &mut r,
        &ctx,
        &files,
        b_cooked,
        b_streaming,
        default_dummy,
        export_end,
    ) {
        Ok(res) => res,
        Err(first_err) => {
            r.seek(after_cooked);
            try_read_sound_body(
                &mut r,
                &ctx,
                &files,
                b_cooked,
                b_streaming,
                !default_dummy,
                export_end,
            )
            .map_err(|_| first_err)?
        }
    };

    let final_payload = if format_name.eq_ignore_ascii_case("PCM") && !payload.starts_with(b"RIFF")
    {
        if raw_rate.is_none() || raw_channels.is_none() {
            return Err(ParseError::InvalidData {
                offset: off,
                message: format!(
                    "SoundWave {}: raw PCM payload is missing SampleRate/NumChannels properties",
                    export.object_name
                ),
            });
        }
        wrap_pcm_as_wav(&payload, num_channels, sample_rate)?
    } else {
        payload
    };

    Ok(IrSound::new(
        export.object_name.clone(),
        "SoundWave",
        final_payload,
    ))
}

fn try_read_sound_body<'a>(
    r: &mut BinaryReader<'a>,
    ctx: &Ctx<'_>,
    files: &BulkFiles<'a>,
    b_cooked: bool,
    b_streaming: bool,
    has_dummy_name: bool,
    export_end: u64,
) -> Result<(String, Vec<u8>)> {
    if has_dummy_name {
        ctx.name(r)?;
    }

    let mut formats: Vec<(String, Vec<u8>)> = Vec::new();
    if !b_streaming {
        if b_cooked {
            let count = r.read_i32()?;
            if !(0..=MAX_FORMATS).contains(&count) {
                return Err(ParseError::InvalidData {
                    offset: r.position(),
                    message: format!("SoundWave format count {count} out of range"),
                });
            }
            for _ in 0..count {
                let fmt = ctx.name(r)?;
                if let Some(bytes) = read_bulk(r, files)? {
                    if !bytes.is_empty() {
                        formats.push((fmt, bytes.to_vec()));
                    }
                }
            }
        } else if let Some(bytes) = read_bulk(r, files)? {
            if !bytes.is_empty() {
                formats.push(("RAW".into(), bytes.to_vec()));
            }
        }
    }

    r.skip(16)?; // CompressedDataGuid

    let export_remaining = export_end.saturating_sub(r.position());
    if b_streaming || (formats.is_empty() && export_remaining >= 12) {
        let num_chunks = r.read_i32()?;
        if !(0..=MAX_CHUNKS).contains(&num_chunks) {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!("SoundWave chunk count {num_chunks} out of range"),
            });
        }
        let streamed_fmt = ctx.name(r)?;
        let mut combined = Vec::new();
        for _ in 0..num_chunks {
            let _chunk_cooked = r.read_bool32()?;
            let bytes = read_bulk(r, files)?;
            let data_size = if ctx.at_least(4, 4) {
                r.read_i32()?
            } else {
                bytes.and_then(|b| i32::try_from(b.len()).ok()).unwrap_or(0)
            };
            let audio_size = if ctx.at_least(4, 19) {
                r.read_i32()?
            } else {
                data_size
            };
            if let Some(chunk) = bytes {
                let take = if audio_size > 0 && (audio_size as usize) <= chunk.len() {
                    audio_size as usize
                } else {
                    chunk.len()
                };
                combined.extend_from_slice(&chunk[..take]);
            }
        }
        if !combined.is_empty() {
            return Ok((streamed_fmt, combined));
        }
    }

    let err_pos = r.position();
    pick_best_format(formats).ok_or_else(|| ParseError::InvalidData {
        offset: err_pos,
        message: "SoundWave contains no inline or .ubulk audio payload".into(),
    })
}

fn pick_best_format(mut formats: Vec<(String, Vec<u8>)>) -> Option<(String, Vec<u8>)> {
    const PREFERENCE: [&str; 6] = ["OGG", "WAV", "PCM", "ADPCM", "OPUS", "RAW"];
    for wanted in PREFERENCE {
        if let Some(idx) = formats
            .iter()
            .position(|(name, _)| name.to_ascii_uppercase().starts_with(wanted))
        {
            return Some(formats.swap_remove(idx));
        }
    }
    formats.into_iter().next()
}

fn wrap_pcm_as_wav(pcm: &[u8], channels: u16, sample_rate: u32) -> Result<Vec<u8>> {
    let bits_per_sample: u16 = 16;
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * block_align as u32;
    let data_len = u32::try_from(pcm.len()).map_err(|_| ParseError::InvalidData {
        offset: 0,
        message: "PCM audio exceeds 4 GiB WAV limit".into(),
    })?;
    let riff_len = 36u32.checked_add(data_len).ok_or(ParseError::InvalidData {
        offset: 0,
        message: "PCM audio exceeds 4 GiB WAV RIFF limit".into(),
    })?;

    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::sound::AudioFormat;
    use crate::package::{
        EngineGeneration, ImportEntry, NameTableEntry, ObjectRef, PackageHeader, PACKAGE_FILE_TAG,
    };

    fn dummy_sound_pkg(names: &[&str], file_ver: i32) -> Package {
        let entries = names
            .iter()
            .map(|&s| NameTableEntry {
                name: s.into(),
                ..Default::default()
            })
            .collect();
        Package {
            header: PackageHeader {
                tag: PACKAGE_FILE_TAG,
                generation: EngineGeneration::Ue4,
                version: file_ver,
                licensee_version: 0,
                legacy_file_version: -7,
                file_version_ue4: file_ver,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: String::new(),
                package_flags: 0,
                name_count: names.len() as i32,
                name_offset: 0,
                export_count: 1,
                export_offset: 0,
                import_count: 2,
                import_offset: 0,
                depends_offset: None,
                guid: None,
                generations: Vec::new(),
                engine_version: None,
                cooker_version: None,
                compression_flags: None,
                compressed_chunks: Vec::new(),
                bulk_data_start_offset: 0,
                unversioned: false,
                soft_object_path_count: 0,
            },
            names: entries,
            imports: vec![
                ImportEntry {
                    class_package: "CoreUObject".into(),
                    class_name: "Package".into(),
                    outer: ObjectRef::Null,
                    object_name: "/Script/Engine".into(),
                },
                ImportEntry {
                    class_package: "CoreUObject".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Import(0),
                    object_name: "SoundWave".into(),
                },
            ],
            exports: vec![ExportEntry {
                class: ObjectRef::Import(1),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                object_name: "TestSound".into(),
                flags: 0,
                serial_size: 0,
                serial_offset: 0,
            }],
            reverse_bytes: false,
            source_dir: None,
        }
    }

    fn write_fname(buf: &mut Vec<u8>, idx: i32) {
        buf.extend_from_slice(&idx.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
    }

    fn write_inline_bulk(buf: &mut Vec<u8>, payload: &[u8]) {
        buf.extend_from_slice(&0u32.to_le_bytes()); // flags = inline (0)
        buf.extend_from_slice(&(payload.len() as i32).to_le_bytes()); // ElementCount
        buf.extend_from_slice(&(payload.len() as i32).to_le_bytes()); // SizeOnDisk
        buf.extend_from_slice(&0i64.to_le_bytes()); // OffsetInFile
        buf.extend_from_slice(payload);
    }

    fn write_ubulk_ref(buf: &mut Vec<u8>, offset: i64, size: i32) {
        let flags: u32 = 0x0100; // BULKDATA_PayloadInSeperateFile
        buf.extend_from_slice(&flags.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&offset.to_le_bytes());
    }

    #[test]
    fn reads_cooked_format_container_ogg() {
        let pkg = dummy_sound_pkg(&["None", "OGG"], 514); // UE4.18
        let mut data = Vec::new();
        write_fname(&mut data, 0); // empty properties -> None
        data.extend_from_slice(&0i32.to_le_bytes()); // ObjectGuid absent
        data.extend_from_slice(&1u32.to_le_bytes()); // bCooked = true
        data.extend_from_slice(&1i32.to_le_bytes()); // FormatCount = 1
        write_fname(&mut data, 1); // Format = "OGG"
        let ogg_bytes = b"OggS\x00\x02dummy_vorbis_frame".to_vec();
        write_inline_bulk(&mut data, &ogg_bytes);
        data.extend_from_slice(&[0u8; 16]); // CompressedDataGuid

        let sound = read_sound_wave(&pkg, &pkg.exports[0], &data, None).unwrap();
        assert_eq!(sound.format, AudioFormat::Ogg);
        assert_eq!(sound.data, ogg_bytes);
    }

    #[test]
    fn reassembles_streamed_chunks_across_inline_and_ubulk() {
        let pkg = dummy_sound_pkg(&["None", "bStreaming", "BoolProperty", "OGG"], 518); // UE4.24
        let mut data = Vec::new();
        // Tagged property `bStreaming = true`
        write_fname(&mut data, 1);
        write_fname(&mut data, 2);
        data.extend_from_slice(&0i32.to_le_bytes()); // Size
        data.extend_from_slice(&0i32.to_le_bytes()); // ArrayIndex
        data.push(1u8); // bool value = true
        data.push(0u8); // HasPropertyGuid = 0
        write_fname(&mut data, 0); // None
        data.extend_from_slice(&0i32.to_le_bytes()); // ObjectGuid absent
        data.extend_from_slice(&1u32.to_le_bytes()); // bCooked = true
        data.extend_from_slice(&[0u8; 16]); // CompressedDataGuid
        data.extend_from_slice(&2i32.to_le_bytes()); // NumChunks = 2
        write_fname(&mut data, 3); // StreamedFormat = "OGG"

        // Chunk 0: inline
        data.extend_from_slice(&1u32.to_le_bytes());
        write_inline_bulk(&mut data, b"OggS_part1_");
        data.extend_from_slice(&11i32.to_le_bytes()); // DataSize
        data.extend_from_slice(&11i32.to_le_bytes()); // AudioDataSize (UE4.19+)

        // Chunk 1: in .ubulk with trailing padding trimmed via AudioDataSize
        let ubulk = b"part2_tailZZZZ";
        data.extend_from_slice(&1u32.to_le_bytes());
        write_ubulk_ref(&mut data, 0, ubulk.len() as i32);
        data.extend_from_slice(&(ubulk.len() as i32).to_le_bytes());
        data.extend_from_slice(&10i32.to_le_bytes()); // AudioDataSize = 10 ("part2_tail")

        let sound = read_sound_wave(&pkg, &pkg.exports[0], &data, Some(ubulk)).unwrap();
        assert_eq!(sound.format, AudioFormat::Ogg);
        assert_eq!(sound.data, b"OggS_part1_part2_tail");
    }

    #[test]
    fn wraps_raw_pcm_payload_as_wav() {
        let pkg = dummy_sound_pkg(
            &["None", "SampleRate", "IntProperty", "NumChannels", "PCM"],
            516,
        );
        let mut data = Vec::new();
        // SampleRate = 22050
        write_fname(&mut data, 1);
        write_fname(&mut data, 2);
        data.extend_from_slice(&4i32.to_le_bytes());
        data.extend_from_slice(&0i32.to_le_bytes());
        data.push(0u8);
        data.extend_from_slice(&22_050i32.to_le_bytes());
        // NumChannels = 2
        write_fname(&mut data, 3);
        write_fname(&mut data, 2);
        data.extend_from_slice(&4i32.to_le_bytes());
        data.extend_from_slice(&0i32.to_le_bytes());
        data.push(0u8);
        data.extend_from_slice(&2i32.to_le_bytes());
        write_fname(&mut data, 0);
        data.extend_from_slice(&0i32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes()); // bCooked
        data.extend_from_slice(&1i32.to_le_bytes()); // FormatCount = 1
        write_fname(&mut data, 4); // "PCM"
        write_inline_bulk(&mut data, &[1, 0, 2, 0, 3, 0, 4, 0]);
        data.extend_from_slice(&[0u8; 16]);

        let sound = read_sound_wave(&pkg, &pkg.exports[0], &data, None).unwrap();
        assert_eq!(sound.format, AudioFormat::Wav);
        assert_eq!(&sound.data[0..4], b"RIFF");
        assert_eq!(&sound.data[8..12], b"WAVE");
        assert_eq!(sound.data.len(), 52);
    }

    #[test]
    fn reads_pre_ue413_dummy_compression_name_and_never_panics_when_truncated() {
        let pkg = dummy_sound_pkg(&["None", "Dummy", "OGG"], 504); // UE4.12
        let mut data = Vec::new();
        write_fname(&mut data, 0); // None
        data.extend_from_slice(&0i32.to_le_bytes()); // ObjectGuid absent
        data.extend_from_slice(&1u32.to_le_bytes()); // bCooked = true
        write_fname(&mut data, 1); // DummyCompressionName
        data.extend_from_slice(&1i32.to_le_bytes()); // FormatCount = 1
        write_fname(&mut data, 2); // OGG
        write_inline_bulk(&mut data, b"OggS_pre413");
        data.extend_from_slice(&[0u8; 16]);

        let sound = read_sound_wave(&pkg, &pkg.exports[0], &data, None).unwrap();
        assert_eq!(sound.format, AudioFormat::Ogg);
        assert_eq!(sound.data, b"OggS_pre413");

        for len in 0..data.len() {
            let _ = read_sound_wave(&pkg, &pkg.exports[0], &data[..len], None);
        }
    }
}
