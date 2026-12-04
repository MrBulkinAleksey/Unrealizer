use super::{fields, floats, inherited_distribution, payload, props, tagged};
use crate::assets::common::{export_class_name, object_name, read_fname_text, PkgReader};
use crate::assets::ue3::material::{export_bytes, Tagged};
use crate::ir::level::{IrParticleTrail, IrParticleTrailSource, IrParticleTrailSpawn};
use crate::package::{ObjectRef, Package};

pub(crate) fn type_data(pkg: &Package, data: &[u8], index: usize) -> Option<IrParticleTrail> {
    let export = pkg.exports.get(index)?;
    if export_class_name(pkg, export) != "ParticleModuleTypeDataTrail2" {
        return None;
    }
    let values = fields(pkg, data, index)?;
    let integer = |name, default| integer_property(pkg, &values, name, default);
    let scalar = |name, default| scalar_property(pkg, &values, name, default);
    let flag = |name, default| flag_property(&values, name, default);
    // Ribbon renders one camera-facing sheet with one UV repeat. Keep other
    // configurations on their template.
    if integer("Sheets", 1)? != 1 || integer("TextureTile", 1)? != 1 {
        return None;
    }
    Some(IrParticleTrail {
        max_trail_count: integer("MaxTrailCount", 1)?,
        max_particles: integer("MaxParticleInTrailCount", 0)?,
        tessellation_factor: integer("TessellationFactor", 1)?,
        tessellation_distance: scalar("TessellationFactorDistance", 0.0)?,
        tessellation_strength: scalar("TessellationStrength", 25.0)?,
        clip_source_segment: flag("bClipSourceSegement", false),
        render_geometry: flag("RenderGeometry", true),
    })
}

pub(super) fn spawn(
    pkg: &Package,
    data: &[u8],
    values: &Tagged<'_>,
) -> Option<IrParticleTrailSpawn> {
    let defaults = [10.0, 100.0, 1.0, 5.0];
    let map = if let Some(bytes) = payload(values, "SpawnDistanceMap") {
        let reference = PkgReader::new(bytes, pkg).read_i32().ok()?;
        let ObjectRef::Export(index) = ObjectRef::from_raw(reference) else {
            return None;
        };
        let export = pkg.exports.get(index as usize)?;
        if export_class_name(pkg, export) != "DistributionFloatParticleParameter" {
            return None;
        }
        let ObjectRef::Import(index) = export.archetype else {
            return None;
        };
        let archetype = pkg.imports.get(index as usize)?;
        if archetype.object_name != "DistributionSpawnDistanceMap"
            || object_name(pkg, archetype.outer) != "Default__ParticleModuleTrailSpawn"
        {
            return None;
        }
        let bytes = export_bytes(pkg, data, reference)?;
        [8, 4]
            .into_iter()
            .find_map(|offset| tagged(pkg, bytes.get(offset..)?))?
    } else {
        Vec::new()
    };
    if let Some(bytes) = payload(&map, "ParameterName") {
        let name = read_fname_text(&mut PkgReader::new(bytes, pkg), pkg).ok()?;
        if name != "None" {
            return None;
        }
    }
    if !matches!(
        enum_property(pkg, &map, "ParamMode", "DPM_Normal")?.as_str(),
        "DPM_Normal" | "0" | "DPM_Abs" | "1"
    ) {
        return None;
    }
    let scalar = |name, default| scalar_property(pkg, &map, name, default);
    let distance = [
        scalar("MinInput", defaults[0])?,
        scalar("MaxInput", defaults[1])?,
    ];
    let count = [
        scalar("MinOutput", defaults[2])?,
        scalar("MaxOutput", defaults[3])?,
    ];
    Some(IrParticleTrailSpawn {
        distance,
        count,
        min_velocity: scalar_property(pkg, values, "MinSpawnVelocity", 0.0)?,
    })
}

pub(super) fn source(
    pkg: &Package,
    data: &[u8],
    values: &Tagged<'_>,
) -> Option<IrParticleTrailSource> {
    let method = match enum_property(pkg, values, "SourceMethod", "PET2SRCM_Default")?.as_str() {
        "0" | "PET2SRCM_Default" => 0,
        "1" | "PET2SRCM_Particle" => 1,
        "2" | "PET2SRCM_Actor" => 2,
        _ => return None,
    };
    let name = payload(values, "SourceName").map_or_else(
        || Some(String::new()),
        |bytes| read_fname_text(&mut PkgReader::new(bytes, pkg), pkg).ok(),
    )?;
    if (method != 0 && matches!(name.as_str(), "" | "None"))
        || flag_property(values, "bLockSourceStength", false)
        || (method == 1 && flag_property(values, "bInheritRotation", false))
    {
        return None;
    }
    let selection =
        match enum_property(pkg, values, "SelectionMethod", "EPSSM_Sequential")?.as_str() {
            "0" | "EPSSM_Random" => 0,
            "1" | "EPSSM_Sequential" => 1,
            _ => return None,
        };
    let [[lo], [hi]] = inherited_distribution(
        pkg,
        data,
        values,
        "SourceStrength",
        "Default__ParticleModuleTrailSource",
        "DistributionSourceStrength",
        [100.0],
    )?;
    let offset_count =
        usize::try_from(integer_property(pkg, values, "SourceOffsetCount", 0)?).ok()?;
    let offset_defaults = payload(values, "SourceOffsetDefaults").map_or_else(
        || Some(Vec::new()),
        |bytes| {
            let count = usize::try_from(PkgReader::new(bytes, pkg).read_i32().ok()?).ok()?;
            let vectors = bytes.get(4..)?;
            if vectors.len() != count.checked_mul(12)? {
                return None;
            }
            vectors
                .chunks_exact(12)
                .map(|vector| floats(pkg, vector))
                .collect()
        },
    )?;
    Some(IrParticleTrailSource {
        method,
        name,
        selection,
        strength: [lo, hi],
        offset_count,
        offset_defaults,
    })
}

fn integer_property(pkg: &Package, values: &Tagged<'_>, name: &str, default: i32) -> Option<i32> {
    payload(values, name).map_or(Some(default), |bytes| {
        PkgReader::new(bytes, pkg).read_i32().ok()
    })
}

fn scalar_property(pkg: &Package, values: &Tagged<'_>, name: &str, default: f32) -> Option<f32> {
    payload(values, name).map_or(Some(default), |bytes| floats::<1>(pkg, bytes).map(|[v]| v))
}

fn flag_property(values: &Tagged<'_>, name: &str, default: bool) -> bool {
    values
        .iter()
        .find(|(tag, _)| tag.name == name)
        .map_or(default, |(tag, _)| tag.bool_value)
}

fn enum_property(pkg: &Package, values: &Tagged<'_>, name: &str, default: &str) -> Option<String> {
    values.iter().find(|(tag, _)| tag.name == name).map_or_else(
        || Some(default.into()),
        |(tag, bytes)| props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok(),
    )
}
