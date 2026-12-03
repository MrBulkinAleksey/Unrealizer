pub mod batch;
pub mod browse;
pub mod build_map;
pub mod convert;
pub mod convert_map;
pub mod export;
pub mod export_mesh;
pub mod export_mesh3d;
pub mod export_sound;
pub mod export_texture;
pub mod games;
pub mod info;
pub mod list;
pub mod mix;
pub mod mix_weapon;
pub mod pack_sound;
pub mod print;
pub mod recipe;
pub mod render;
pub mod scan;
pub mod script;
pub mod support;
pub mod ue45;
pub mod unpack;

/// Open a package for a command, explaining in plain words why it can't be
/// read (community packages fail in many ways; see `diagnose`). When `--game`
/// is set, reads the package from the mounted UE4/UE5 archives instead.
pub fn open_package(
    path: &std::path::Path,
) -> anyhow::Result<(unrealizer_core::package::Package, Vec<u8>)> {
    if ue45::using_game() {
        let loaded = ue45::load(path)?;
        return Ok((loaded.package, loaded.data));
    }
    unrealizer_core::diagnose::open_package(path)
        .map_err(|problem| anyhow::anyhow!("can't open {}: {problem}", path.display()))
}

/// Text of a recipe or map project. A package handed to `mix` or `build-map`
/// is not text at all: say what was expected in place of "stream did not
/// contain valid UTF-8".
pub fn read_json_text(path: &std::path::Path, what: &str, hint: &str) -> anyhow::Result<String> {
    use anyhow::Context;
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => anyhow::bail!(
            "{} is not a {what} (a .json text file).\n  What to do: {hint}",
            path.display()
        ),
        text => text.with_context(|| format!("failed to read {}", path.display())),
    }
}

/// A command found none of the asset it works on, which usually means it is
/// the wrong command for this file. Swap the parser's wording ("invalid data
/// at offset 0: no SkeletalMesh export...") for what the package does hold
/// and where to find the command that fits. Other errors pass through.
pub fn explain_missing_asset(err: anyhow::Error, source: &std::path::Path) -> anyhow::Error {
    use unrealizer_core::error::ParseError;
    let missing = err.chain().find_map(|cause| match cause.downcast_ref() {
        Some(ParseError::InvalidData { offset: 0, message }) if message.starts_with("no ") => {
            Some(message.clone())
        }
        Some(e @ ParseError::MissingExport { .. }) => Some(e.to_string()),
        _ => None,
    });
    let Some(missing) = missing else {
        return err;
    };
    let file = source
        .file_name()
        .unwrap_or(source.as_os_str())
        .to_string_lossy();
    let holds = match open_package(source) {
        Ok((pkg, _)) => format!(
            " (it holds {})",
            unrealizer_core::diagnose::PackageContents::of(&pkg).describe()
        ),
        Err(_) => String::new(),
    };
    anyhow::anyhow!(
        "{file}: {missing}{holds}.\n  What to do: Run `unrealizer scan {}` to see what it \
         holds and the command for each asset.",
        source.display()
    )
}
