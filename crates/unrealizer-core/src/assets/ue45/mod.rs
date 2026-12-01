//! Cooked UE4/UE5 asset readers shared by both engine generations:
//! properties (tagged and unversioned), `.usmap` mappings, meshes.

pub mod bulk;
pub mod level;
pub mod props;
pub mod skeletal_mesh;
pub mod static_mesh;
pub mod texture;
pub mod usmap;
