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
