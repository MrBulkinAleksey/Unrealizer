//! Audio codecs: RIFF WAVE parsing/writing and Ogg Vorbis → PCM decoding.

use crate::error::{ParseError, Result};
use crate::ir::sound::{AudioFormat, IrSound};

/// The `fmt ` and `data` chunks of a RIFF WAVE file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WavInfo {
    /// `WAVE_FORMAT_*` tag (1 = PCM).
    pub format_tag: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    /// Byte range of the sample data inside the file.
    pub data: std::ops::Range<usize>,
}

impl WavInfo {
    pub fn duration_secs(&self) -> f64 {
        let bits = self.data.len().saturating_mul(8);
        let sample_bits = (self.channels as usize)
            .saturating_mul(self.bits_per_sample as usize)
            .max(1);
        (bits / sample_bits) as f64 / self.sample_rate.max(1) as f64
    }
}

fn bad(message: impl Into<String>) -> ParseError {
    ParseError::InvalidData {
        offset: 0,
        message: message.into(),
    }
}

/// Parse a RIFF WAVE header (walking chunks to find `fmt ` and `data`).
pub fn parse_wav(bytes: &[u8]) -> Result<WavInfo> {
    if AudioFormat::detect(bytes) != AudioFormat::Wav {
        return Err(bad("not a RIFF WAVE file"));
    }
    let u16_at = |o: usize| u16::from_le_bytes([bytes[o], bytes[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    let mut fmt = None;
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32_at(pos + 4) as usize;
        let body = pos + 8;
        if id == b"fmt " && size >= 16 && body + 16 <= bytes.len() {
            fmt = Some((
                u16_at(body),
                u16_at(body + 2),
                u32_at(body + 4),
                u16_at(body + 14),
            ));
        } else if id == b"data" {
            let (format_tag, channels, sample_rate, bits_per_sample) =
                fmt.ok_or_else(|| bad("WAV data chunk before fmt chunk"))?;
            // Some engine-written WAVs overstate the final chunk; clamp it.
            let end = body.saturating_add(size).min(bytes.len());
            return Ok(WavInfo {
                format_tag,
                channels,
                sample_rate,
                bits_per_sample,
                data: body..end,
            });
        }
        let Some(next) = body.checked_add(size).and_then(|p| p.checked_add(size & 1)) else {
            break;
        };
        pos = next;
    }
    Err(bad("WAV has no data chunk"))
}

/// A canonical 44-byte-header PCM WAV.
pub fn write_pcm_wav(channels: u16, sample_rate: u32, bits: u16, samples: &[u8]) -> Vec<u8> {
    let block_align = channels.saturating_mul(bits / 8);
    let byte_rate = sample_rate.saturating_mul(block_align as u32);
    let riff_len = 36u32
        .saturating_add(samples.len().min(u32::MAX as usize) as u32)
        .saturating_add((samples.len() as u32) & 1);
    let mut out = Vec::with_capacity(44 + samples.len() + 1);
    out.extend(b"RIFF");
    out.extend(riff_len.to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(channels.to_le_bytes());
    out.extend(sample_rate.to_le_bytes());
    out.extend(byte_rate.to_le_bytes());
    out.extend(block_align.to_le_bytes());
    out.extend(bits.to_le_bytes());
    out.extend(b"data");
    out.extend((samples.len().min(u32::MAX as usize) as u32).to_le_bytes());
    out.extend_from_slice(samples);
    if samples.len() & 1 == 1 {
        out.push(0);
    }
    out
}

/// Decode an Ogg Vorbis stream to a 16-bit PCM WAV.
pub fn ogg_vorbis_to_wav(bytes: &[u8]) -> Result<Vec<u8>> {
    let err = |e: lewton::VorbisError| bad(format!("Ogg Vorbis decode failed: {e}"));
    let mut reader =
        lewton::inside_ogg::OggStreamReader::new(std::io::Cursor::new(bytes)).map_err(err)?;
    let channels = reader.ident_hdr.audio_channels as u16;
    let sample_rate = reader.ident_hdr.audio_sample_rate;
    let mut pcm = Vec::new();
    while let Some(packet) = reader.read_dec_packet_itl().map_err(err)? {
        pcm.extend(packet.iter().flat_map(|s| s.to_le_bytes()));
    }
    Ok(write_pcm_wav(channels, sample_rate, 16, &pcm))
}

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_AICA_ADPCM: u16 = 0x0020;

/// Returns `true` if `bytes` is a RIFF WAVE carrying Yamaha AICA ADPCM (`0x0020`).
pub fn is_aica_wav(bytes: &[u8]) -> bool {
    parse_wav(bytes).is_ok_and(|i| i.format_tag == WAVE_FORMAT_AICA_ADPCM)
}

/// Decode Yamaha AICA 4-bit ADPCM (`wFormatTag == 0x0020`) RIFF WAVE to 16-bit PCM WAV.
pub fn decode_aica_wav(bytes: &[u8]) -> Result<Vec<u8>> {
    let info = parse_wav(bytes)?;
    if info.format_tag == WAVE_FORMAT_PCM {
        return Ok(bytes.to_vec());
    }
    if info.format_tag != WAVE_FORMAT_AICA_ADPCM {
        return Err(bad(format!(
            "unsupported WAV format tag 0x{:04X} (expected PCM or Yamaha AICA ADPCM)",
            info.format_tag
        )));
    }
    if info.channels != 1 {
        return Err(bad(format!(
            "only 1-channel AICA ADPCM WAV is supported (got {} channels)",
            info.channels
        )));
    }
    const STEP_SCALE: [i32; 8] = [230, 230, 230, 230, 307, 409, 512, 614];
    let decode_nibble = |nibble: u8, sample: &mut i32, step: &mut i32| -> i16 {
        let mag = (nibble & 7) as usize;
        let mut delta = ((2 * mag as i32 + 1) * *step) >> 3;
        if nibble & 8 != 0 {
            delta = -delta;
        }
        *sample = (*sample + delta).clamp(-32768, 32767);
        *step = ((*step * STEP_SCALE[mag]) >> 8).clamp(127, 24576);
        *sample as i16
    };

    const MAX_AICA_PCM_BYTES: usize = 256 << 20;
    let data = &bytes[info.data];
    let out_bytes = data.len().saturating_mul(4);
    if out_bytes > MAX_AICA_PCM_BYTES {
        return Err(bad(format!(
            "AICA ADPCM decoded size {out_bytes} exceeds limit ({MAX_AICA_PCM_BYTES})"
        )));
    }
    let mut pcm = Vec::with_capacity(out_bytes.min(64 << 20));
    let (mut sample, mut step) = (0i32, 127i32);
    for &b in data {
        let s0 = decode_nibble(b & 0xF, &mut sample, &mut step);
        let s1 = decode_nibble(b >> 4, &mut sample, &mut step);
        pcm.extend_from_slice(&s0.to_le_bytes());
        pcm.extend_from_slice(&s1.to_le_bytes());
    }
    Ok(write_pcm_wav(info.channels, info.sample_rate, 16, &pcm))
}

/// Returns `true` if `bytes` has a CRI `.adx` audio header.
pub fn is_adx(bytes: &[u8]) -> bool {
    if bytes.len() < 24 || bytes[0] != 0x80 || bytes[1] != 0x00 {
        return false;
    }
    let data_off = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
    let copyright_start = data_off.checked_sub(2);
    copyright_start.is_some_and(|s| bytes.get(s..s + 6) == Some(b"(c)CRI"))
}

/// Decode a CRI `.adx` stream (standard 4-bit type 3) to 16-bit PCM WAV.
pub fn adx_to_wav(bytes: &[u8]) -> Result<Vec<u8>> {
    if !is_adx(bytes) {
        return Err(bad("not a CRI ADX stream"));
    }
    let data_off = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
    let stream_start = data_off + 4;
    if stream_start > bytes.len() {
        return Err(bad("CRI ADX data offset lies past end of file"));
    }
    let encoding = bytes[4];
    let block_size = bytes[5] as usize;
    let sample_bits = bytes[6];
    let channels = bytes[7] as usize;
    let sample_rate = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    let total_samples = u32::from_be_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let highpass_freq = u16::from_be_bytes([bytes[16], bytes[17]]) as f64;
    if encoding != 3 || block_size != 18 || sample_bits != 4 || !matches!(channels, 1 | 2) {
        return Err(bad(format!(
            "unsupported CRI ADX variant (enc={encoding}, blk={block_size}, bps={sample_bits}, ch={channels})"
        )));
    }
    if sample_rate == 0 || sample_rate > 192_000 {
        return Err(bad(format!(
            "implausible CRI ADX sample rate {sample_rate}"
        )));
    }

    let z = (2.0 * std::f64::consts::PI * highpass_freq / sample_rate as f64).cos();
    let a = std::f64::consts::SQRT_2 - z;
    let b = std::f64::consts::SQRT_2 - 1.0;
    let c = (a - ((a + b) * (a - b)).max(0.0).sqrt()) / b;
    let coef1 = (c * 8192.0).floor() as i32;
    let coef2 = (-(c * c) * 4096.0).floor() as i32;

    let mut hist = [(0i32, 0i32); 2];
    let max_samples_in_file =
        ((bytes.len() - stream_start) / (block_size * channels)).saturating_mul(32);
    let cap_samples = total_samples.min(max_samples_in_file);
    let mut pcm = Vec::with_capacity(cap_samples.saturating_mul(channels).saturating_mul(2));
    let mut pos = stream_start;
    let mut decoded_frames = 0usize;

    while decoded_frames < total_samples && pos + block_size * channels <= bytes.len() {
        let mut ch_samples = [[0i16; 32]; 2];
        for c_idx in 0..channels {
            let blk = &bytes[pos..pos + block_size];
            pos += block_size;
            let raw_scale = u16::from_be_bytes([blk[0], blk[1]]);
            if raw_scale == 0x8001 {
                decoded_frames = total_samples;
                break;
            }
            let scale = ((raw_scale & 0x1FFF) as i32) + 1;
            let mut idx = 0usize;
            for &byte in &blk[2..18] {
                for nibble in [byte >> 4, byte & 0xF] {
                    let delta = if nibble & 8 != 0 {
                        (nibble as i32) - 16
                    } else {
                        nibble as i32
                    };
                    let pred = (coef1 * hist[c_idx].0 + coef2 * hist[c_idx].1) >> 12;
                    let s = (delta * scale + pred).clamp(-32768, 32767);
                    hist[c_idx].1 = hist[c_idx].0;
                    hist[c_idx].0 = s;
                    ch_samples[c_idx][idx] = s as i16;
                    idx += 1;
                }
            }
        }
        let take = 32.min(total_samples.saturating_sub(decoded_frames));
        for s_idx in 0..take {
            for ch in ch_samples.iter().take(channels) {
                pcm.extend_from_slice(&ch[s_idx].to_le_bytes());
            }
        }
        decoded_frames += take;
    }

    Ok(write_pcm_wav(channels as u16, sample_rate, 16, &pcm))
}

const WAVE_FORMAT_XMA2: u16 = 0x0166;

/// Wrap a UE3 Xbox 360 `FXMAInfo` payload (`fmt_sz`, `seek_sz`, `data_sz`,
/// big-endian `XMA2WAVEFORMAT`, seek table, XMA2 frames) into a standard
/// little-endian RIFF WAVE container (`wFormatTag = 0x0166`) so `ffmpeg` or
/// `vgmstream` can decode it.
pub fn wrap_ue3_xma2_to_riff(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() < 56 {
        return Err(bad("truncated UE3 XMA2 payload"));
    }
    let u32_be = |slice: &[u8], o: usize| {
        u32::from_be_bytes([slice[o], slice[o + 1], slice[o + 2], slice[o + 3]])
    };
    let fmt_sz = u32_be(bytes, 0) as usize;
    let seek_sz = u32_be(bytes, 4) as usize;
    let data_sz = u32_be(bytes, 8) as usize;
    if fmt_sz < 44 || data_sz == 0 {
        return Err(bad("invalid UE3 XMA2 fmt/data size"));
    }
    let data_start = 12usize
        .checked_add(fmt_sz)
        .and_then(|n| n.checked_add(seek_sz))
        .ok_or_else(|| bad("UE3 XMA2 header size overflow"))?;
    let total = data_start
        .checked_add(data_sz)
        .ok_or_else(|| bad("UE3 XMA2 total size overflow"))?;
    if total != bytes.len() {
        return Err(bad(format!(
            "UE3 XMA2 section sizes ({total}) do not match payload length ({})",
            bytes.len()
        )));
    }
    let fmt_raw = &bytes[12..12 + fmt_sz];
    let xma_data = &bytes[data_start..total];

    let ver = fmt_raw[0];
    let num_streams = fmt_raw[1].max(1);
    let loop_count = fmt_raw[3];
    let sample_rate = u32_be(fmt_raw, 12);
    let avg_bps = u32_be(fmt_raw, 20);
    let block_size = u32_be(fmt_raw, 24);
    let samples_encoded = u32_be(fmt_raw, 28);
    let block_count = u32_be(fmt_raw, 36);
    if sample_rate == 0 || block_size == 0 {
        return Err(bad("UE3 XMA2 zero sample rate or block size"));
    }
    let channels: u16 = if num_streams == 1 {
        fmt_raw[40].max(1) as u16
    } else {
        // Infer XMA2STREAMFORMAT stride from trailing fmt bytes (20 for XMA1-compat, 4 for compact).
        let stride = ((fmt_raw.len() - 40) / num_streams as usize).max(4);
        let mut sum = 0u16;
        for s in 0..num_streams as usize {
            if let Some(&c) = fmt_raw.get(40 + s * stride) {
                sum = sum
                    .checked_add(c as u16)
                    .ok_or_else(|| bad("UE3 XMA2 channel count overflow"))?;
            }
        }
        sum.max(1)
    };
    if channels == 0 || channels > 16 {
        return Err(bad(format!("UE3 XMA2 invalid channel count {channels}")));
    }
    let block_align = channels
        .checked_mul(2)
        .ok_or_else(|| bad("UE3 XMA2 block align overflow"))?;
    let ch_mask: u32 = match channels {
        1 => 4,
        2 => 3,
        4 => 0x33,
        6 => 0x3f,
        _ => 0,
    };

    let mut fmt_chunk = Vec::with_capacity(52);
    fmt_chunk.extend_from_slice(&WAVE_FORMAT_XMA2.to_le_bytes());
    fmt_chunk.extend_from_slice(&channels.to_le_bytes());
    fmt_chunk.extend_from_slice(&sample_rate.to_le_bytes());
    fmt_chunk.extend_from_slice(&avg_bps.to_le_bytes());
    fmt_chunk.extend_from_slice(&block_align.to_le_bytes());
    fmt_chunk.extend_from_slice(&16u16.to_le_bytes());
    fmt_chunk.extend_from_slice(&34u16.to_le_bytes()); // cbSize
    fmt_chunk.extend_from_slice(&(num_streams as u16).to_le_bytes());
    fmt_chunk.extend_from_slice(&ch_mask.to_le_bytes());
    fmt_chunk.extend_from_slice(&samples_encoded.to_le_bytes());
    fmt_chunk.extend_from_slice(&block_size.to_le_bytes());
    fmt_chunk.extend_from_slice(&0u32.to_le_bytes()); // PlayBegin
    fmt_chunk.extend_from_slice(&samples_encoded.to_le_bytes()); // PlayLength
    fmt_chunk.extend_from_slice(&0u32.to_le_bytes()); // LoopBegin
    fmt_chunk.extend_from_slice(&0u32.to_le_bytes()); // LoopLength
    fmt_chunk.push(loop_count);
    fmt_chunk.push(ver);
    fmt_chunk.extend_from_slice(&(block_count.min(u16::MAX as u32) as u16).to_le_bytes());

    let fmt_len = u32::try_from(fmt_chunk.len()).map_err(|_| bad("UE3 XMA2 fmt size overflow"))?;
    let data_len = u32::try_from(xma_data.len()).map_err(|_| bad("UE3 XMA2 data size overflow"))?;
    let riff_len = 4u32
        .checked_add(8 + fmt_len)
        .and_then(|n| n.checked_add(8))
        .and_then(|n| n.checked_add(data_len))
        .ok_or_else(|| bad("UE3 XMA2 RIFF chunk size exceeds 4 GiB"))?;
    let mut out = Vec::with_capacity(8 + riff_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&fmt_len.to_le_bytes());
    out.extend_from_slice(&fmt_chunk);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(xma_data);
    Ok(out)
}

/// The sound as a WAV file: WAV passes through (with AICA ADPCM decoded to
/// PCM), Ogg Vorbis is decoded. Tracker modules and unknown payloads need an
/// external renderer.
pub fn to_wav(sound: &IrSound) -> Result<Vec<u8>> {
    match sound.format {
        AudioFormat::Wav => {
            if is_aica_wav(&sound.data) {
                decode_aica_wav(&sound.data)
            } else {
                Ok(sound.data.clone())
            }
        }
        AudioFormat::Ogg => ogg_vorbis_to_wav(&sound.data),
        other => Err(ParseError::Unsupported(format!(
            "{}: {} payload cannot be decoded to WAV here",
            sound.name,
            other.extension()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_wav_round_trips_through_parser() {
        let wav = write_pcm_wav(2, 22050, 16, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let info = parse_wav(&wav).unwrap();
        assert_eq!(
            (
                info.format_tag,
                info.channels,
                info.sample_rate,
                info.bits_per_sample
            ),
            (1, 2, 22050, 16)
        );
        assert_eq!(&wav[info.data.clone()], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert!((info.duration_secs() - 2.0 / 22050.0).abs() < 1e-9);
    }

    #[test]
    fn decodes_aica_adpcm_wav_and_cri_adx() {
        // Minimal AICA ADPCM WAV (format_tag = 0x0020, 1 ch, 11025 Hz, 4 bits, 2 nibbles)
        let mut aica = Vec::new();
        aica.extend_from_slice(b"RIFF");
        aica.extend_from_slice(&(36 + 2u32).to_le_bytes());
        aica.extend_from_slice(b"WAVEfmt ");
        aica.extend_from_slice(&16u32.to_le_bytes());
        aica.extend_from_slice(&WAVE_FORMAT_AICA_ADPCM.to_le_bytes());
        aica.extend_from_slice(&1u16.to_le_bytes());
        aica.extend_from_slice(&11025u32.to_le_bytes());
        aica.extend_from_slice(&5512u32.to_le_bytes());
        aica.extend_from_slice(&1u16.to_le_bytes());
        aica.extend_from_slice(&4u16.to_le_bytes());
        aica.extend_from_slice(b"data");
        aica.extend_from_slice(&2u32.to_le_bytes());
        aica.extend_from_slice(&[0x91, 0x00]); // low +1, high -1, then 0, 0
        let pcm_wav = decode_aica_wav(&aica).unwrap();
        let info = parse_wav(&pcm_wav).unwrap();
        assert_eq!(
            (
                info.format_tag,
                info.channels,
                info.sample_rate,
                info.bits_per_sample
            ),
            (1, 1, 11025, 16)
        );
        assert_eq!(info.data.len(), 8);

        // Minimal CRI ADX (type 3, 1 ch, 7400 Hz, 4 samples, 1 block)
        let mut adx = vec![0u8; 36 + 18];
        adx[0] = 0x80;
        adx[1] = 0x00;
        adx[2..4].copy_from_slice(&32u16.to_be_bytes());
        adx[4] = 3; // encoding
        adx[5] = 18; // block_size
        adx[6] = 4; // bps
        adx[7] = 1; // channels
        adx[8..12].copy_from_slice(&7400u32.to_be_bytes());
        adx[12..16].copy_from_slice(&4u32.to_be_bytes());
        adx[16..18].copy_from_slice(&500u16.to_be_bytes());
        adx[30..36].copy_from_slice(b"(c)CRI");
        adx[36..38].copy_from_slice(&0x0010u16.to_be_bytes());
        adx[38] = 0x1F; // +1, -1
        assert!(is_adx(&adx));
        let adx_wav = adx_to_wav(&adx).unwrap();
        let adx_info = parse_wav(&adx_wav).unwrap();
        assert_eq!(
            (adx_info.format_tag, adx_info.channels, adx_info.sample_rate),
            (1, 1, 7400)
        );
        assert_eq!(adx_info.data.len(), 8);
    }

    #[test]
    fn wraps_ue3_xma2_into_standard_riff_wave() {
        let mut xma = vec![0u8; 12 + 44 + 4 + 2048];
        xma[0..4].copy_from_slice(&44u32.to_be_bytes());
        xma[4..8].copy_from_slice(&4u32.to_be_bytes());
        xma[8..12].copy_from_slice(&2048u32.to_be_bytes());
        xma[12] = 4; // ver
        xma[13] = 1; // num_streams
        xma[12 + 12..12 + 16].copy_from_slice(&44100u32.to_be_bytes());
        xma[12 + 20..12 + 24].copy_from_slice(&48000u32.to_be_bytes());
        xma[12 + 24..12 + 28].copy_from_slice(&2048u32.to_be_bytes());
        xma[12 + 28..12 + 32].copy_from_slice(&65536u32.to_be_bytes());
        xma[12 + 36..12 + 40].copy_from_slice(&1u32.to_be_bytes());
        xma[12 + 40] = 2; // 2 channels

        let riff = wrap_ue3_xma2_to_riff(&xma).unwrap();
        let info = parse_wav(&riff).unwrap();
        assert_eq!(
            (
                info.format_tag,
                info.channels,
                info.sample_rate,
                info.bits_per_sample
            ),
            (WAVE_FORMAT_XMA2, 2, 44100, 16)
        );
        assert_eq!(info.data.len(), 2048);

        // Two-stream compact format (40 + 2 * 4 = 48 bytes) sums channel counts cleanly.
        let mut xma_ms = vec![0u8; 12 + 48 + 4 + 2048];
        xma_ms[0..4].copy_from_slice(&48u32.to_be_bytes());
        xma_ms[4..8].copy_from_slice(&4u32.to_be_bytes());
        xma_ms[8..12].copy_from_slice(&2048u32.to_be_bytes());
        xma_ms[12] = 4;
        xma_ms[13] = 2; // num_streams
        xma_ms[12 + 12..12 + 16].copy_from_slice(&48000u32.to_be_bytes());
        xma_ms[12 + 24..12 + 28].copy_from_slice(&2048u32.to_be_bytes());
        xma_ms[12 + 40] = 2;
        xma_ms[12 + 44] = 2;
        let ms_info = parse_wav(&wrap_ue3_xma2_to_riff(&xma_ms).unwrap()).unwrap();
        assert_eq!(
            (ms_info.format_tag, ms_info.channels),
            (WAVE_FORMAT_XMA2, 4)
        );
        assert!(wrap_ue3_xma2_to_riff(&xma[..20]).is_err());
    }
}
