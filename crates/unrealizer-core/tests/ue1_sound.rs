use unrealizer_core::assets::sound;
use unrealizer_core::codecs::audio::parse_wav;
use unrealizer_core::convert::write::uax::{write_uax, UaxSound, UaxTarget};
use unrealizer_core::ir::AudioFormat;
use unrealizer_core::package::Package;

fn open(rel: &str) -> Option<(Package, Vec<u8>)> {
    let path = unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel)?;
    let bytes = std::fs::read(&path).unwrap();
    Some((Package::parse(&bytes).unwrap(), bytes))
}

/// Every sound in a package parses structurally and ends exactly at the
/// lazy array's recorded end (checked inside the reader).
fn all_sounds(rel: &str) -> Option<Vec<unrealizer_core::ir::IrSound>> {
    let (pkg, bytes) = open(rel)?;
    Some(
        sound::sound_exports(&pkg)
            .into_iter()
            .map(|i| sound::read_sound_export(&pkg, i, &bytes, None).unwrap())
            .collect(),
    )
}

#[test]
fn extracts_every_wav_from_real_ue1_uax() {
    let Some(sounds) = all_sounds("ue1/AmbOutside.uax") else {
        return;
    };
    assert!(sounds.len() > 80);
    for s in &sounds {
        assert_eq!(s.format, AudioFormat::Wav, "{}", s.name);
        let info = parse_wav(&s.data).unwrap();
        assert_eq!(info.format_tag, 1);
        assert!(info.duration_secs() > 0.0);
    }
}

#[test]
fn extracts_every_wav_from_real_ue2_uax() {
    let Some(sounds) = all_sounds("ue2/PlayerFootSteps.uax") else {
        return;
    };
    let names: Vec<_> = sounds.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["MetalStep2", "MetalStep1", "MetalStep4", "MetalStep3"]
    );
    assert!(sounds
        .iter()
        .all(|s| s.format == AudioFormat::Wav && s.class == "Sound"));
}

#[test]
fn extracts_s3m_module_from_real_ue1_umx() {
    let Some(sounds) = all_sounds("ue1/Chizra1.umx") else {
        return;
    };
    assert_eq!(sounds.len(), 1);
    assert_eq!(sounds[0].class, "Music");
    assert_eq!(sounds[0].format, AudioFormat::S3m);
    assert_eq!(&sounds[0].data[..6], b"Chizra");
}

#[test]
fn real_ue2_sounds_repack_into_ut99_and_ut2004_packages() {
    let Some(sounds) = all_sounds("ue2/PlayerFootSteps.uax") else {
        return;
    };
    let input: Vec<_> = sounds
        .iter()
        .map(|s| UaxSound {
            name: &s.name,
            wav: &s.data,
        })
        .collect();
    for target in [UaxTarget::Ut99, UaxTarget::Ut2004] {
        let bytes = write_uax(target, Some("Metal"), &input).unwrap();
        let pkg = Package::parse(&bytes).unwrap();
        for s in &sounds {
            let back = sound::read_sound_by_name(&pkg, &s.name, &bytes, None).unwrap();
            assert_eq!(back.data, s.data);
        }
    }
}

#[test]
fn decodes_ogg_vorbis_to_pcm_wav() {
    let Some(path) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "audio/sine440.ogg")
    else {
        return;
    };
    let ogg = std::fs::read(path).unwrap();
    let wav = unrealizer_core::codecs::audio::ogg_vorbis_to_wav(&ogg).unwrap();
    let info = parse_wav(&wav).unwrap();
    assert_eq!(
        (info.channels, info.sample_rate, info.bits_per_sample),
        (1, 22050, 16)
    );
    assert!(
        (info.duration_secs() - 0.5).abs() < 0.02,
        "{}",
        info.duration_secs()
    );
}
