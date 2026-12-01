//! Adversarial security, robustness, bounds, path-safety, and privacy tests.

use unrealizer_core::archive::sanitize_archive_path;
use unrealizer_core::archive::umod::{read_umod, safe_relative_path};
use unrealizer_core::assets::common::{skip_fixed, PkgReader};
use unrealizer_core::assets::golem::{GolemFile, GolemRef};
use unrealizer_core::assets::linear::{decompress_linear, inspect_linear};
use unrealizer_core::codecs::audio::{
    adx_to_wav, decode_aica_wav, parse_wav, wrap_ue3_xma2_to_riff,
};
use unrealizer_core::codecs::texture::pvr::decode_pvr;
use unrealizer_core::compression::{decompress, named, uz2, CompressionCodec};
use unrealizer_core::export::gltf::{safe_texture_file_stem, TextureFileAllocator};
use unrealizer_core::ir::closure::redact_home_path;
use unrealizer_core::package::Package;

#[test]
fn package_and_container_parsers_reject_adversarial_inputs_without_panic() {
    for tiny in [&[][..], b"short", &[0xffu8; 64], &[0u8; 64]] {
        assert!(Package::parse(tiny).is_err());
        assert!(read_umod(tiny).is_err());
        assert!(GolemFile::parse(tiny).is_err());
        assert!(inspect_linear(tiny).is_err());
        assert!(decode_pvr(tiny).is_err());
    }

    // Crafted UMOD trailer with OOB dir_offset must error cleanly.
    let mut bad_umod = vec![0u8; 40];
    let t = bad_umod.len() - 20;
    let umod_len = bad_umod.len() as u32;
    bad_umod[t..t + 4].copy_from_slice(&0x9FE3_C5A3u32.to_le_bytes());
    bad_umod[t + 4..t + 8].copy_from_slice(&9999u32.to_le_bytes());
    bad_umod[t + 8..t + 12].copy_from_slice(&umod_len.to_le_bytes());
    assert!(read_umod(&bad_umod).is_err());
}

#[test]
fn path_sanitizers_block_traversal_and_control_chars() {
    assert_eq!(safe_relative_path("../etc/passwd"), None);
    assert_eq!(safe_relative_path("a\\..\\b"), None);
    assert_eq!(safe_relative_path("/abs/path"), None);
    assert_eq!(safe_relative_path("C:\\evil.txt"), None);
    assert!(safe_relative_path("System\\Sub\\File.u").is_some());

    assert_eq!(sanitize_archive_path("../evil.uasset"), None);
    assert_eq!(sanitize_archive_path("C:/evil.uasset"), None);
    assert!(sanitize_archive_path("/Game/Chars/Hero.uasset").is_some());

    for hostile in [
        "../../escape",
        "dir/sub\\file:bad\0",
        "bad#tex?name%20 with spaces",
        "..",
        ".",
        "...",
        "",
    ] {
        let safe = safe_texture_file_stem(hostile);
        assert!(!safe.is_empty());
        assert!(!safe.contains('/'));
        assert!(!safe.contains('\\'));
        assert!(!safe.contains('\0'));
        assert!(!safe.contains('#'));
        assert!(!safe.contains('?'));
        assert!(!safe.contains('%'));
        assert!(!safe.chars().any(char::is_whitespace));
        assert!(!safe.contains(".."));
        assert_ne!(safe, ".");
    }
    assert_eq!(
        safe_texture_file_stem("MarineHeavyBody_Default"),
        "MarineHeavyBody_Default"
    );

    let mut alloc = TextureFileAllocator::new();
    assert_eq!(alloc.file_name_for("Skin"), ("Skin.png".to_string(), true));
    assert_eq!(
        alloc.file_name_for("skin"),
        ("skin_1.png".to_string(), true)
    );
    assert_eq!(
        alloc.file_name_for("skin"),
        ("skin_1.png".to_string(), false)
    );
}

#[test]
fn home_path_redaction_strips_user_home_prefix() {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            let joined = format!("{home}/Steam/Unreal II/Meshes/Aida.gem");
            assert_eq!(
                redact_home_path(&joined),
                "~/Steam/Unreal II/Meshes/Aida.gem"
            );
            assert_eq!(redact_home_path(&home), "~");
        }
    }
    assert_eq!(redact_home_path("relative/Aida.gem"), "relative/Aida.gem");
}

#[test]
fn decompression_bombs_and_integer_overflows_are_rejected() {
    // LZO >256 MiB rejected before allocating.
    assert!(decompress(CompressionCodec::Lzo, &[0u8; 8], 512 << 20).is_err());
    // Named block >64 MiB rejected before allocating.
    assert!(named::decompress_named("Zlib", &[0u8; 8], 128 << 20).is_err());

    // UZ2 cumulative output >512 MiB rejected across chunks.
    let single_block = vec![0x41u8; 32 * 1024];
    let packed_one = uz2::compress(&single_block);
    assert_eq!(
        uz2::decompress(&packed_one).unwrap().len(),
        single_block.len()
    );
    let mut bomb = Vec::with_capacity(packed_one.len() * 16_500);
    for _ in 0..16_500 {
        bomb.extend_from_slice(&packed_one);
    }
    assert!(uz2::decompress(&bomb).is_err());
    // Bad uz2 header claiming negative or huge chunk size.
    let mut bad_uz2 = Vec::new();
    bad_uz2.extend_from_slice(&(-1i32).to_le_bytes());
    bad_uz2.extend_from_slice(&(1024i32).to_le_bytes());
    assert!(uz2::decompress(&bad_uz2).is_err());

    // WAV chunk with u32::MAX size must not overflow/panic.
    let mut bad_wav = Vec::new();
    bad_wav.extend_from_slice(b"RIFF");
    bad_wav.extend_from_slice(&36u32.to_le_bytes());
    bad_wav.extend_from_slice(b"WAVEJUNK");
    bad_wav.extend_from_slice(&u32::MAX.to_le_bytes());
    bad_wav.extend_from_slice(&[0u8; 16]);
    assert!(parse_wav(&bad_wav).is_err());

    // Truncated/invalid AICA, ADX, XMA2, UC1 linear stream.
    assert!(decode_aica_wav(b"RIFF").is_err());
    assert!(adx_to_wav(b"not-adx").is_err());
    assert!(wrap_ue3_xma2_to_riff(&[0u8; 64]).is_err());
    let mut bad_lin = Vec::new();
    bad_lin.extend_from_slice(&0x20_000u32.to_le_bytes());
    bad_lin.extend_from_slice(&4u32.to_le_bytes());
    bad_lin.extend_from_slice(&[0x78, 0x9c, 0x00, 0x00]);
    assert!(decompress_linear(&bad_lin).is_err());
}

#[test]
fn skip_fixed_rejects_negative_counts_and_golem_handles_i32_min() {
    let empty_pkg = Package::parse(&vec![0u8; 64]);
    assert!(empty_pkg.is_err());

    // Valid UT2004 package to verify PkgReader::skip_fixed(-1) errors cleanly.
    if let Some(path) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "K_Female.ukx")
    {
        let bytes = std::fs::read(&path).expect("read test-assets/K_Female.ukx");
        let pkg = Package::parse(&bytes).expect("parse K_Female.ukx");
        let mut r = PkgReader::new(&bytes, &pkg);
        assert!(skip_fixed(&mut r, -1, 4).is_err());
    }

    // Minimal empty valid LGEM resolves i32::MIN safely as Null.
    let mut lgem = vec![0u8; 128];
    lgem[0..4].copy_from_slice(b"LGEM");
    lgem[4..8].copy_from_slice(&1u32.to_le_bytes());
    lgem[8..12].copy_from_slice(&128u32.to_le_bytes());
    lgem[20..24].copy_from_slice(&128u32.to_le_bytes());
    lgem[28..32].copy_from_slice(&128u32.to_le_bytes());
    lgem[36..40].copy_from_slice(&128u32.to_le_bytes());
    lgem[44..48].copy_from_slice(&128u32.to_le_bytes());
    lgem[52..56].copy_from_slice(&128u32.to_le_bytes());
    let gf = GolemFile::parse(&lgem).unwrap();
    assert_eq!(gf.resolve_ref(i32::MIN), GolemRef::Null);
}
