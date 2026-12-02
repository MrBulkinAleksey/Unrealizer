//! Character closure: the set of assets that must move together for a usable
//! character, plus a manifest mapping source objects to resolved/required targets.

use crate::ir::material::IrMaterial;
use crate::ir::{IrCharacter, IrTexture};

/// Source of a character closure.
#[derive(Debug, Clone, PartialEq)]
pub enum CharacterSource {
    /// A UE1 (UT99) package.
    Ue1Package {
        path: String,
        package_name: String,
        object_name: Option<String>,
    },
    /// A UE2 (UT2004) package.
    Ue2Package {
        path: String,
        package_name: String,
        object_name: Option<String>,
    },
    /// A UE3 (UT3 / UDK) package.
    Ue3Package {
        path: String,
        package_name: String,
        object_name: Option<String>,
    },
    /// A UE4 / UE5 package (loose `.uasset` or inside `--game` archives).
    Ue45Package {
        path: String,
        package_name: String,
        object_name: Option<String>,
    },
    /// A character assembled by the part mixer from several sources.
    Mixed {
        name: String,
        /// Source ids, base first.
        sources: Vec<String>,
    },
    /// A legacy UE1 vertex-mesh pair (*_d.3d + *_a.3d).
    Ue1VertexMesh {
        data_path: String,
        anim_path: String,
        object_name: Option<String>,
    },
    /// An Unreal II Golem `.gem` (`LGEM`) file.
    Unreal2Golem {
        path: String,
        blueprint: Option<String>,
    },
}

/// A fully-resolved character closure ready for conversion.
#[derive(Debug, Clone)]
pub struct CharacterClosure {
    pub source: CharacterSource,
    pub character: IrCharacter,
    /// Skin textures referenced by the mesh's material slots, in slot order.
    pub textures: Vec<Option<IrTexture>>,
    /// PBR materials derived from poly flags + diffuse, in slot order.
    pub materials: Vec<Option<IrMaterial>>,
    /// Normal maps (glTF convention, see `IrTexture::to_gltf_normal`), in
    /// slot order; empty when the source has none.
    pub normal_textures: Vec<Option<IrTexture>>,
    /// Optional audio assets selected explicitly; empty until audio is in scope.
    pub optional_audio: Vec<String>,
    pub manifest: ClosureManifest,
    pub report: crate::ir::fidelity::FidelityReport,
}

/// A manifest entry describing one source object's disposition in the target.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ClosureManifestEntry {
    pub source_name: String,
    pub source_class: String,
    pub required: bool,
    pub target_name: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ClosureManifest {
    pub entries: Vec<ClosureManifestEntry>,
}

impl CharacterClosure {
    pub fn new(source: CharacterSource, character: IrCharacter) -> Self {
        let report = crate::ir::fidelity::FidelityReport::new(source_description(&source), "ir");
        Self {
            source,
            character,
            textures: Vec::new(),
            materials: Vec::new(),
            normal_textures: Vec::new(),
            optional_audio: Vec::new(),
            manifest: ClosureManifest {
                entries: Vec::new(),
            },
            report,
        }
    }

    pub fn mesh_materials(&self) -> &[Option<IrMaterial>] {
        &self.materials
    }
}

/// Redact the local user's `$HOME` / `$USERPROFILE` prefix with `~` before
/// recording source paths in exported JSON metadata (`closure.json` / `map.json`).
pub fn redact_home_path(raw: &str) -> String {
    for var in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(var) {
            if let Some(redacted) = strip_home_prefix(raw, &home.to_string_lossy()) {
                return redacted;
            }
        }
    }
    raw.to_string()
}

fn strip_home_prefix(raw: &str, home: &str) -> Option<String> {
    let h = home.trim_end_matches(['/', '\\']);
    if !h.is_empty() && raw.starts_with(h) {
        let rest = &raw[h.len()..];
        if rest.is_empty() || rest.starts_with(['/', '\\']) {
            return Some(format!("~{rest}"));
        }
    }
    None
}

fn source_description(source: &CharacterSource) -> String {
    match source {
        CharacterSource::Ue1Package { path, .. } => format!("ue1: {}", redact_home_path(path)),
        CharacterSource::Ue2Package { path, .. } => format!("ue2: {}", redact_home_path(path)),
        CharacterSource::Ue3Package { path, .. } => format!("ue3: {}", redact_home_path(path)),
        CharacterSource::Ue45Package { path, .. } => format!("ue45: {}", redact_home_path(path)),
        CharacterSource::Mixed { name, sources } => {
            let redacted: Vec<String> = sources.iter().map(|s| redact_home_path(s)).collect();
            format!("mix {name}: {}", redacted.join(" + "))
        }
        CharacterSource::Ue1VertexMesh { data_path, .. } => {
            format!("ue1_vertex: {}", redact_home_path(data_path))
        }
        CharacterSource::Unreal2Golem { path, .. } => {
            format!("unreal2_golem: {}", redact_home_path(path))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::strip_home_prefix;

    #[test]
    fn strip_home_prefix_handles_trailing_slash() {
        assert_eq!(
            strip_home_prefix("/srv/user/Games/Aida.gem", "/srv/user/").as_deref(),
            Some("~/Games/Aida.gem")
        );
        assert_eq!(
            strip_home_prefix("D:\\Accounts\\alice\\A.utx", "D:\\Accounts\\alice\\").as_deref(),
            Some("~\\A.utx")
        );
        assert_eq!(strip_home_prefix("/srv/user2/A", "/srv/user/"), None);
    }
}
