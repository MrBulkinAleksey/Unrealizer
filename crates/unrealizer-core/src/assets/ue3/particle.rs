//! Read portable settings from authored Cascade emitters. Curves and modules
//! without a direct mapping remain on the destination template.
use super::material::{export_bytes, tagged, tagged_len, Tagged};
use super::props;
use crate::assets::common::{export_class_name, object_name, read_fname_text, PkgReader};
use crate::ir::level::{
    IrCurveKey, IrDistributionKey, IrParticleBurst, IrParticleCollision, IrParticleColorParameter,
    IrParticleCylinder, IrParticleInstanceParameter, IrParticleLod, IrParticleParameterValue,
    IrParticlePointAttractor, IrParticleScalarParameter, IrParticleSettings, IrParticleSphere,
    IrParticleVectorParameter,
};
use crate::package::{ObjectRef, Package};

mod beam;
pub(crate) use beam::type_data as beam_type_data;
mod trail;
pub(crate) use trail::type_data as trail_type_data;

pub(super) fn instance_parameters(pkg: &Package, bytes: &[u8]) -> Option<Vec<IrParticleInstanceParameter>> {
    let count = usize::try_from(PkgReader::new(bytes, pkg).read_i32().ok()?).ok()?;
    let mut remaining = bytes.get(4..)?;
    if count > remaining.len() / 8 {
        return None;
    }
    let mut parameters = Vec::new();
    for _ in 0..count {
        let (values, size) = tagged_len(pkg, remaining)?;
        remaining = remaining.get(size..)?;
        let Some((tag, value)) = values.iter().find(|(tag, _)| tag.name == "ParamType") else { continue };
        let kind = props::read_enum_value(&mut PkgReader::new(value, pkg), pkg, tag).ok()?;
        let value = match kind.as_str() {
            "6" | "PSPT_Actor" => {
                let Some(ObjectRef::Export(index)) = payload(&values, "Actor")
                    .and_then(|bytes| PkgReader::new(bytes, pkg).read_i32().ok())
                    .map(ObjectRef::from_raw) else { continue };
                if pkg.exports.get(index as usize).is_none() {
                    continue;
                }
                IrParticleParameterValue::Actor(index + 1)
            }
            "1" | "PSPT_Scalar" => {
                let [value] = payload(&values, "Scalar").map_or(Some([0.0]), |bytes| floats(pkg, bytes))?;
                IrParticleParameterValue::Scalar(value)
            }
            "3" | "PSPT_Vector" => {
                let value = payload(&values, "Vector").map_or(Some([0.0; 3]), |bytes| floats(pkg, bytes))?;
                IrParticleParameterValue::Vector(value)
            }
            "5" | "PSPT_Color" => {
                let Some(color) = read_color(&values, "Color", [0; 4]) else { continue };
                IrParticleParameterValue::Color(color)
            }
            _ => continue,
        };
        let Some(name) = payload(&values, "Name")
            .and_then(|bytes| read_fname_text(&mut PkgReader::new(bytes, pkg), pkg).ok()) else { continue };
        if !matches!(name.as_str(), "" | "None") {
            parameters.push(IrParticleInstanceParameter { name, value });
        }
    }
    remaining.is_empty().then_some(parameters)
}

pub(crate) fn emitter_name(pkg: &Package, data: &[u8], index: usize) -> Option<String> {
    let values = fields(pkg, data, index)?;
    let bytes = payload(&values, "EmitterName")?;
    let name = read_fname_text(&mut PkgReader::new(bytes, pkg), pkg).ok()?;
    (!matches!(name.as_str(), "" | "None")).then_some(name)
}

pub(crate) fn fields<'a>(pkg: &Package, data: &'a [u8], index: usize) -> Option<Tagged<'a>> {
    let reference = i32::try_from(index).ok()?.checked_add(1)?;
    tagged(pkg, export_bytes(pkg, data, reference)?.get(4..)?)
}

pub(crate) fn system_settings(
    pkg: &Package,
    data: &[u8],
    index: usize,
) -> Option<IrParticleSettings> {
    let values = fields(pkg, data, index)?;
    let float = |name| floats::<1>(pkg, payload(&values, name)?).map(|[v]| v);
    let direct_lod = values
        .iter()
        .find(|(tag, _)| tag.name == "LODMethod")
        .and_then(|(tag, data)| {
            props::read_enum_value(&mut PkgReader::new(data, pkg), pkg, tag).ok()
        })
        .is_some_and(|mode| matches!(mode.as_str(), "1" | "PARTICLESYSTEMLODMETHOD_DirectSet"));
    let lod_distances = payload(&values, "LODDistances")
        .and_then(|bytes| {
            let count = usize::try_from(PkgReader::new(bytes, pkg).read_i32().ok()?).ok()?;
            let data = bytes.get(4..)?;
            if data.len() != count.checked_mul(4)? {
                return None;
            }
            data.chunks_exact(4)
                .map(|bytes| floats::<1>(pkg, bytes).map(|[d]| d))
                .collect()
        })
        .unwrap_or_default();
    Some(IrParticleSettings {
        warmup: float("WarmupTime").unwrap_or(0.0).max(0.0),
        lod_distances,
        lod_check_time: float("LODDistanceCheckTime"),
        direct_lod,
    })
}

pub(crate) fn required(
    pkg: &Package,
    data: &[u8],
    index: usize,
    enabled: bool,
) -> Option<IrParticleLod> {
    let values = fields(pkg, data, index)?;
    let float = |name| floats::<1>(pkg, payload(&values, name)?).map(|[v]| v);
    let integer = |name| PkgReader::new(payload(&values, name)?, pkg).read_i32().ok();
    let flag = |name| {
        values
            .iter()
            .any(|(tag, _)| tag.name == name && tag.bool_value)
    };
    let interpolation = values
        .iter()
        .find(|(tag, _)| tag.name == "InterpolationMethod")
        .and_then(|(tag, data)| {
            props::read_enum_value(&mut PkgReader::new(data, pkg), pkg, tag).ok()
        })
        .and_then(|value| match value.as_str() {
            "0" | "PSUVIM_None" => Some(0),
            "1" | "PSUVIM_Linear" => Some(1),
            "2" | "PSUVIM_Linear_Blend" => Some(2),
            "3" | "PSUVIM_Random" => Some(3),
            "4" | "PSUVIM_Random_Blend" => Some(4),
            _ => None,
        })
        .unwrap_or(0);
    let screen_alignment = values
        .iter()
        .find(|(tag, _)| tag.name == "ScreenAlignment")
        .map_or(Some(0), |(tag, data)| {
            match props::read_enum_value(&mut PkgReader::new(data, pkg), pkg, tag)
                .ok()?
                .as_str()
            {
                "0" | "PSA_Square" => Some(0),
                "1" | "PSA_Rectangle" => Some(1),
                "2" | "PSA_Velocity" => Some(2),
                "3" | "PSA_TypeSpecific" => Some(3),
                _ => None,
            }
        });
    let mut lod = IrParticleLod {
        enabled,
        local_space: flag("bUseLocalSpace"),
        duration: float("EmitterDuration").unwrap_or(1.0),
        duration_low: flag("bEmitterDurationUseRange")
            .then(|| float("EmitterDurationLow").unwrap_or(1.0)),
        loops: integer("EmitterLoops").unwrap_or(0),
        delay: float("EmitterDelay").unwrap_or(0.0),
        sub_uv: [
            integer("SubImages_Horizontal").unwrap_or(1),
            integer("SubImages_Vertical").unwrap_or(1),
            interpolation,
        ],
        random_image_time: float("RandomImageTime").unwrap_or(0.0),
        screen_alignment,
        requires_template: screen_alignment.is_none(),
        spawn_rate: inherited_distribution(
            pkg,
            data,
            &values,
            "SpawnRate",
            "Default__ParticleModuleRequired",
            "RequiredDistributionSpawnRate",
            [0.0],
        )
        .map(scalar_pair),
        ..Default::default()
    };
    if lod.spawn_rate.is_none() {
        lod.spawn_rate_parameter = payload(&values, "SpawnRate")
            .and_then(|bytes| scalar_parameter(pkg, data, bytes));
    }
    read_bursts(pkg, &values, &mut lod);
    Some(lod)
}

fn read_bursts(pkg: &Package, values: &Tagged<'_>, lod: &mut IrParticleLod) {
    if let Some(bytes) = payload(values, "BurstList") {
        let Some(bursts) = burst_keys(pkg, bytes) else {
            lod.requires_template = true;
            return;
        };
        lod.bursts = Some(bursts);
    }
    if let Some((tag, bytes)) = values.iter().find(|(tag, _)| tag.name == "ParticleBurstMethod") {
        match props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok().as_deref() {
            Some("0" | "EPBM_Instant") => lod.interpolated_bursts = false,
            Some("1" | "EPBM_Interpolated") => lod.interpolated_bursts = true,
            _ => lod.requires_template = true,
        }
    }
}

fn burst_keys(pkg: &Package, bytes: &[u8]) -> Option<Vec<IrParticleBurst>> {
    let count = usize::try_from(PkgReader::new(bytes, pkg).read_i32().ok()?).ok()?;
    let mut rest = bytes.get(4..)?;
    if count > rest.len() / 8 {
        return None;
    }
    let mut bursts = Vec::with_capacity(count);
    for _ in 0..count {
        let (fields, len) = tagged_len(pkg, rest)?;
        rest = rest.get(len..)?;
        let integer = |name| PkgReader::new(payload(&fields, name)?, pkg).read_i32().ok();
        let count = integer("Count").unwrap_or(0);
        let count_low = integer("CountLow").unwrap_or(-1);
        let time: [f32; 1] = payload(&fields, "Time").map_or(Some([0.0]), |bytes| floats(pkg, bytes))?;
        // Cascade compares the authored time with elapsed emitter seconds.
        if count < 0 || !(-1..=count).contains(&count_low) || time[0] < 0.0 {
            return None;
        }
        bursts.push(IrParticleBurst { count, count_low, time: time[0] });
    }
    rest.is_empty().then_some(bursts)
}

pub(crate) struct MeshEmitter {
    pub mesh: ObjectRef,
    pub override_material: bool,
    pub alignment: Option<u8>,
    pub requires_template: bool,
}

pub(crate) fn mesh_emitter(pkg: &Package, data: &[u8], index: usize) -> Option<MeshEmitter> {
    if export_class_name(pkg, pkg.exports.get(index)?) != "ParticleModuleTypeDataMesh" {
        return None;
    }
    let values = fields(pkg, data, index)?;
    let raw = PkgReader::new(payload(&values, "Mesh")?, pkg)
        .read_i32()
        .ok()?;
    let mesh = ObjectRef::from_raw(raw);
    if mesh.is_null() {
        return None;
    }
    let enabled = |name| {
        values
            .iter()
            .any(|(tag, _)| tag.name == name && tag.bool_value)
    };
    let alignment = values.iter().find(|(tag, _)| tag.name == "MeshAlignment");
    let alignment_mode = alignment.and_then(|(tag, bytes)| {
        match props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok()?.as_str() {
            "0" | "PSMA_MeshFaceCameraWithRoll" => Some(0),
            "1" | "PSMA_MeshFaceCameraWithSpin" => Some(1),
            "2" | "PSMA_MeshFaceCameraWithLockedAxis" => Some(2),
            _ => None,
        }
    });
    Some(MeshEmitter {
        mesh,
        override_material: enabled("bOverrideMaterial"),
        alignment: alignment_mode,
        requires_template: enabled("DoCollisions")
            || enabled("CastShadows")
            || enabled("bCameraFacing")
            || (alignment.is_some() && alignment_mode.is_none()),
    })
}

pub(crate) fn mesh_materials(pkg: &Package, values: &Tagged<'_>) -> Option<Vec<ObjectRef>> {
    let Some((tag, bytes)) = values.iter().find(|(tag, _)| tag.name == "MeshMaterials") else {
        return Some(Vec::new());
    };
    let count = usize::try_from(PkgReader::new(bytes, pkg).read_i32().ok()?).ok()?;
    if bytes.len().checked_sub(4)? != count.checked_mul(4)? {
        return None;
    }
    props::read_obj_array(&mut PkgReader::new(bytes, pkg), tag)
        .ok()
        .map(|objects| objects.into_iter().map(ObjectRef::from_raw).collect())
}

pub(crate) fn read_module(pkg: &Package, data: &[u8], index: usize, lod: &mut IrParticleLod) {
    let Some(values) = fields(pkg, data, index) else {
        return;
    };
    if values
        .iter()
        .any(|(tag, _)| tag.name == "bEnabled" && !tag.bool_value)
    {
        return;
    }
    let scalar =
        |name| distribution::<1>(pkg, data, payload(&values, name)?).map(|[[lo], [hi]]| [lo, hi]);
    let vector = |name| distribution::<3>(pkg, data, payload(&values, name)?);
    let class = export_class_name(pkg, &pkg.exports[index]);
    let flag = |name| {
        values
            .iter()
            .find(|(tag, _)| tag.name == name)
            .map(|(tag, _)| tag.bool_value)
    };
    let curve = |name, width| {
        payload(&values, name)
            .and_then(|bytes| distribution_keys(pkg, data, bytes, width))
            .unwrap_or_default()
    };
    let already_requires_template = std::mem::take(&mut lod.requires_template);
    match class.as_str() {
        "ParticleModuleSpawn" => {
            if let Some(rate) = scalar("Rate") {
                lod.spawn_rate = Some(rate);
                lod.spawn_rate_parameter = None;
            } else if let Some(parameter) = payload(&values, "Rate")
                .and_then(|bytes| scalar_parameter(pkg, data, bytes))
            {
                lod.spawn_rate = None;
                lod.spawn_rate_parameter = Some(parameter);
            }
            read_bursts(pkg, &values, lod);
        }
        "ParticleModuleLifetime" => {
            lod.lifetime = scalar("Lifetime").or_else(|| {
                // PC UT3 Engine.u gives the inherited lifetime a zero-width range at zero.
                untouched_cooked_default(
                    pkg, data, payload(&values, "Lifetime")?,
                    "Default__ParticleModuleLifetime", "DistributionLifetime",
                ).map(|()| [0.0; 2])
            });
        }
        "ParticleModuleLocation" => lod.location = vector("StartLocation"),
        "ParticleModuleLocationPrimitiveSphere" => {
            if lod.sphere.is_some() {
                lod.requires_template = true;
            } else {
                lod.sphere = spawn_volume(
                    pkg, data, &values, "Default__ParticleModuleLocationPrimitiveSphere",
                );
                lod.requires_template |= lod.sphere.is_none();
            }
        }
        "ParticleModuleLocationPrimitiveCylinder" => {
            if lod.cylinder.is_some() {
                lod.requires_template = true;
            } else {
                lod.cylinder = cylinder(pkg, data, &values);
                lod.requires_template |= lod.cylinder.is_none();
            }
        }
        "ParticleModuleAttractorPoint" => {
            if lod.point_attractor.is_some() {
                lod.requires_template = true;
            } else {
                lod.point_attractor = point_attractor(pkg, data, &values);
                lod.requires_template |= lod.point_attractor.is_none();
            }
        }
        "ParticleModuleCollision" => {
            if lod.collision.is_some() {
                lod.requires_template = true;
            } else {
                lod.collision = collision(pkg, data, &values);
                lod.requires_template |= lod.collision.is_none();
            }
        }
        "ParticleModuleVelocity" => lod.velocity = vector("StartVelocity"),
        "ParticleModuleAcceleration" => lod.acceleration = vector("Acceleration"),
        "ParticleModuleSize" => lod.size = vector("StartSize"),
        "ParticleModuleTypeDataMesh" => {
            // The caller handles the mesh reference in the type data module.
        }
        "ParticleModuleTypeDataTrail2" => {
            lod.requires_template = lod.trail.is_none();
        }
        "ParticleModuleTrailSpawn" => {
            lod.trail_spawn = trail::spawn(pkg, data, &values);
            lod.requires_template = lod.trail.is_none() || lod.trail_spawn.is_none();
        }
        "ParticleModuleTrailSource" => {
            lod.trail_source = trail::source(pkg, data, &values);
            lod.requires_template = lod.trail.is_none() || lod.trail_source.is_none();
        }
        "ParticleModuleTypeDataBeam2" => {
            lod.requires_template = lod.beam.is_none();
        }
        "ParticleModuleBeamSource" => {
            lod.beam_source = beam::endpoint(pkg, data, &values, true);
            lod.requires_template = lod.beam_source.is_none();
        }
        "ParticleModuleBeamTarget" => {
            lod.beam_target = beam::endpoint(pkg, data, &values, false);
            lod.requires_template = lod.beam_target.is_none();
        }
        "ParticleModuleBeamNoise" => {
            lod.beam_noise = beam::noise(pkg, data, &values);
            lod.requires_template = lod.beam_noise.is_none();
        }
        "ParticleModuleRotation" => {
            lod.rotation = scalar("StartRotation").or_else(|| {
                if let Some(bytes) = payload(&values, "StartRotation") {
                    imported_archetype(
                        pkg, bytes, "Default__ParticleModuleRotation", "DistributionStartRotation",
                    )?;
                }
                // The PC UT3 sprite-rotation archetype is uniform over one turn.
                Some([0.0, 1.0])
            });
            lod.requires_template |= lod.rotation.is_none();
        }
        "ParticleModuleRotationRate" => {
            lod.rotation_rate = scalar("StartRotationRate");
            lod.requires_template |= lod.rotation_rate.is_none();
        }
        "ParticleModuleOrientationAxisLock" => {
            const LOCK_AXES: [&str; 10] = [
                "EPAL_NONE", "EPAL_X", "EPAL_Y", "EPAL_Z", "EPAL_NEGATIVE_X",
                "EPAL_NEGATIVE_Y", "EPAL_NEGATIVE_Z", "EPAL_ROTATE_X", "EPAL_ROTATE_Y",
                "EPAL_ROTATE_Z",
            ];
            lod.axis_lock = values
                .iter()
                .find(|(tag, _)| tag.name == "LockAxisFlags")
                .map_or(Some(0), |(tag, bytes)| {
                    let value =
                        props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok()?;
                    LOCK_AXES
                        .iter()
                        .position(|name| *name == value)
                        .map(|index| index as u8)
                        .or_else(|| value.parse::<u8>().ok().filter(|n| *n < LOCK_AXES.len() as u8))
                });
            lod.requires_template |= lod.axis_lock.is_none();
        }
        "ParticleModuleMeshRotation" => {
            lod.mesh_rotation = vector("StartRotation").or_else(|| {
                inherited_mesh_rotation_default(pkg, payload(&values, "StartRotation")?)
            });
            lod.mesh_rotation_inherits_parent = flag("bInheritParent").unwrap_or(false);
            lod.requires_template |= lod.mesh_rotation.is_none();
        }
        "ParticleModuleMeshRotationRate" => {
            lod.mesh_rotation_rate = vector("StartRotationRate");
            lod.requires_template |= lod.mesh_rotation_rate.is_none();
        }
        "ParticleModuleColor" => {
            lod.color = vector("StartColor");
            lod.alpha = scalar("StartAlpha");
            lod.requires_template |= lod.color_parameter.is_some();
        }
        "ParticleModuleColorByParameter" => {
            if lod.color_parameter.is_some()
                || lod.color.is_some()
                || lod.alpha.is_some()
                || !lod.color_over_life.is_empty()
                || !lod.color_scale_over_life.is_empty()
                || flag("bSpawnModule") == Some(false)
                || flag("bUpdateModule") == Some(true)
            {
                lod.requires_template = true;
            } else {
                lod.color_parameter = color_parameter(pkg, &values);
                lod.requires_template = lod.color_parameter.is_none();
            }
        }
        "ParticleModuleSubUV" => {
            lod.sub_uv_index = payload(&values, "SubImageIndex")
                .and_then(|bytes| distribution_keys(pkg, data, bytes, 1))
                .unwrap_or_default();
            lod.sub_uv_real_time = flag("bUseRealTime").unwrap_or(false);
            lod.requires_template |= lod.sub_uv_index.is_empty();
        }
        "ParticleModuleColorOverLife" => {
            lod.color_over_life = payload(&values, "ColorOverLife")
                .and_then(|bytes| {
                    distribution_keys(pkg, data, bytes, 3)
                        .or_else(|| {
                            // Engine.u bakes the empty inherited RGB curve as black.
                            untouched_cooked_default(
                                pkg, data, bytes, "Default__ParticleModuleColorOverLife", "DistributionColorOverLife",
                            ).map(|()| constant_key(0.0))
                        })
                })
                .unwrap_or_default();
            lod.alpha_over_life = payload(&values, "AlphaOverLife")
                .and_then(|bytes| {
                    distribution_keys(pkg, data, bytes, 1).or_else(|| {
                        module_alpha_default(
                            pkg,
                            bytes,
                            "Default__ParticleModuleColorOverLife",
                            "DistributionAlphaOverLife",
                        )
                    })
                })
                .unwrap_or_default();
            lod.clamp_alpha_over_life = flag("bClampAlpha");
            lod.requires_template |=
                lod.color_over_life.is_empty() || lod.alpha_over_life.is_empty();
        }
        "ParticleModuleColorScaleOverLife" => {
            let module = "Default__ParticleModuleColorScaleOverLife";
            let defaults = |property, name, value| {
                if let Some(bytes) = payload(&values, property) {
                    imported_archetype(pkg, bytes, module, name)?;
                }
                Some(constant_key(value))
            };
            lod.color_scale_over_life = payload(&values, "ColorScaleOverLife")
                .and_then(|bytes| distribution_keys(pkg, data, bytes, 3))
                .or_else(|| defaults("ColorScaleOverLife", "DistributionColorScaleOverLife", 0.0))
                .unwrap_or_default();
            lod.alpha_scale_over_life = payload(&values, "AlphaScaleOverLife")
                .and_then(|bytes| distribution_keys(pkg, data, bytes, 1))
                .or_else(|| defaults("AlphaScaleOverLife", "DistributionAlphaScaleOverLife", 1.0))
                .unwrap_or_default();
            lod.alpha_scale_over_life_parameter = payload(&values, "AlphaScaleOverLife")
                .and_then(|bytes| scalar_parameter(pkg, data, bytes));
            lod.color_scale_emitter_time = flag("bEmitterTime").unwrap_or(false);
            lod.requires_template |=
                lod.color_scale_over_life.is_empty()
                || (lod.alpha_scale_over_life.is_empty() && lod.alpha_scale_over_life_parameter.is_none());
        }
        "ParticleModuleSizeMultiplyLife" => {
            lod.size_over_life = curve("LifeMultiplier", 3);
            lod.size_over_life_axes = ["MultiplyX", "MultiplyY", "MultiplyZ"].map(flag);
            lod.requires_template |= lod.size_over_life.is_empty();
        }
        "ParticleModuleSizeScale" => {
            lod.size_scale = curve("SizeScale", 3);
            lod.size_scale_parameter = payload(&values, "SizeScale")
                .and_then(|bytes| vector_parameter(pkg, data, bytes));
            lod.requires_template |= lod.size_scale.is_empty() && lod.size_scale_parameter.is_none();
        }
        _ => lod.requires_template = true,
    }
    if lod.requires_template {
        lod.unsupported_modules.push(class);
    }
    lod.requires_template |= already_requires_template;
}

fn flag(values: &Tagged<'_>, name: &str, default: bool) -> bool {
    values
        .iter()
        .find(|(tag, _)| tag.name == name)
        .map_or(default, |(tag, _)| tag.bool_value)
}

fn color_parameter(pkg: &Package, values: &Tagged<'_>) -> Option<IrParticleColorParameter> {
    let name = match payload(values, "ColorParam") {
        Some(bytes) => read_fname_text(&mut PkgReader::new(bytes, pkg), pkg).ok()?,
        None => "None".into(),
    };
    Some(IrParticleColorParameter {
        name,
        default_color: read_color(values, "DefaultColor", [255; 4])?,
    })
}

fn read_color(values: &Tagged<'_>, name: &str, default: [u8; 4]) -> Option<[u8; 4]> {
    let Some((tag, bytes)) = values.iter().find(|(tag, _)| tag.name == name) else {
        return Some(default);
    };
    if tag.struct_name.as_deref() != Some("Color") {
        return None;
    }
    let &[blue, green, red, alpha]: &[u8; 4] = (*bytes).try_into().ok()?;
    Some([red, green, blue, alpha])
}

#[test]
fn particle_color_reads_cooked_bgra_without_losing_alpha() {
    let tag = props::PropTag {
        name: "Color".into(),
        type_name: "StructProperty".into(),
        size: 4,
        array_index: 0,
        bool_value: false,
        struct_name: Some("Color".into()),
    };
    let valid = vec![(tag.clone(), &[17, 83, 246, 128][..])];
    let truncated = vec![(tag, &[17, 83, 246][..])];
    assert_eq!(read_color(&valid, "Color", [0; 4]), Some([246, 83, 17, 128]));
    assert_eq!(read_color(&truncated, "Color", [0; 4]), None);
    assert_eq!(read_color(&valid, "DefaultColor", [255; 4]), Some([255; 4]));
}

fn axes(values: &Tagged<'_>) -> ([bool; 3], [bool; 3]) {
    (
        ["Positive_X", "Positive_Y", "Positive_Z"].map(|name| flag(values, name, true)),
        ["Negative_X", "Negative_Y", "Negative_Z"].map(|name| flag(values, name, true)),
    )
}

fn scalar_pair(values: [[f32; 1]; 2]) -> [f32; 2] {
    let [[lo], [hi]] = values;
    [lo, hi]
}

fn spawn_volume(
    pkg: &Package,
    data: &[u8],
    values: &Tagged<'_>,
    module: &str,
) -> Option<IrParticleSphere> {
    let radius = inherited_distribution(
        pkg,
        data,
        values,
        "StartRadius",
        module,
        "DistributionStartRadius",
        [50.0],
    )?;
    let center = inherited_distribution(
        pkg,
        data,
        values,
        "StartLocation",
        module,
        "DistributionStartLocation",
        [0.0; 3],
    )?;
    let velocity_scale = if flag(values, "Velocity", false) {
        let [[lo], [hi]] = inherited_distribution(
            pkg,
            data,
            values,
            "VelocityScale",
            module,
            "DistributionVelocityScale",
            [1.0],
        )?;
        Some([lo, hi])
    } else {
        None
    };
    let (positive, negative) = axes(values);
    Some(IrParticleSphere {
        radius: scalar_pair(radius),
        center,
        positive,
        negative,
        surface_only: flag(values, "SurfaceOnly", false),
        velocity_scale,
    })
}

fn cylinder(pkg: &Package, data: &[u8], values: &Tagged<'_>) -> Option<IrParticleCylinder> {
    let module = "Default__ParticleModuleLocationPrimitiveCylinder";
    let volume = spawn_volume(pkg, data, values, module)?;
    let height = inherited_distribution(
        pkg,
        data,
        values,
        "StartHeight",
        module,
        "DistributionStartHeight",
        [50.0],
    )
    .map(scalar_pair)?;
    let height_axis = values
        .iter()
        .find(|(tag, _)| tag.name == "HeightAxis")
        .map_or(Some(2), |(tag, bytes)| {
            match props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag)
                .ok()?
                .as_str()
            {
                "0" | "PMLPC_HEIGHTAXIS_X" => Some(0),
                "1" | "PMLPC_HEIGHTAXIS_Y" => Some(1),
                "2" | "PMLPC_HEIGHTAXIS_Z" => Some(2),
                _ => None,
            }
        })?;
    Some(IrParticleCylinder {
        volume,
        height,
        height_axis,
        radial_velocity: flag(values, "RadialVelocity", true),
    })
}

fn point_attractor(
    pkg: &Package,
    data: &[u8],
    values: &Tagged<'_>,
) -> Option<IrParticlePointAttractor> {
    let module = "Default__ParticleModuleAttractorPoint";
    let position = inherited_distribution(
        pkg,
        data,
        values,
        "Position",
        module,
        "DistributionPosition",
        [0.0; 3],
    )?;
    let range = inherited_distribution(
        pkg,
        data,
        values,
        "Range",
        module,
        "DistributionRange",
        [0.0],
    )
    .map(scalar_pair)?;
    let strength = inherited_distribution(
        pkg,
        data,
        values,
        "Strength",
        module,
        "DistributionStrength",
        [0.0],
    )
    .map(scalar_pair)?;
    let (positive, negative) = axes(values);
    Some(IrParticlePointAttractor {
        position,
        range,
        strength,
        strength_by_distance: flag(values, "StrengthByDistance", true),
        affect_base_velocity: flag(values, "bAffectBaseVelocity", false),
        override_velocity: flag(values, "bOverrideVelocity", false),
        world_space_position: flag(values, "bUseWorldSpacePosition", false),
        positive,
        negative,
    })
}

fn collision(pkg: &Package, data: &[u8], values: &Tagged<'_>) -> Option<IrParticleCollision> {
    // Keep an explicit fallback for title-specific channel remapping.
    if payload(values, "CollisionTypes").is_some() {
        return None;
    }
    let module = "Default__ParticleModuleCollision";
    let scalar = |property, name, default| {
        inherited_distribution(pkg, data, values, property, module, name, [default])
            .map(scalar_pair)
    };
    let float = |property, default| {
        payload(values, property)
            .map_or(Some([default]), |bytes| floats::<1>(pkg, bytes))
            .map(|[value]| value)
    };
    let completion_types = [
        "EPCC_Kill",
        "EPCC_Freeze",
        "EPCC_HaltCollisions",
        "EPCC_FreezeTranslation",
        "EPCC_FreezeRotation",
        "EPCC_FreezeMovement",
    ];
    let completion = values
        .iter()
        .find(|(tag, _)| tag.name == "CollisionCompletionOption")
        .map_or(Some(0), |(tag, bytes)| {
            let value = props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok()?;
            completion_types
                .iter()
                .position(|name| *name == value)
                .map(|i| i as u8)
                .or_else(|| {
                    value
                        .parse::<u8>()
                        .ok()
                        .filter(|n| *n < completion_types.len() as u8)
                })
        })?;
    Some(IrParticleCollision {
        damping: inherited_distribution(
            pkg,
            data,
            values,
            "DampingFactor",
            module,
            "DistributionDampingFactor",
            [0.0; 3],
        )?,
        rotation_damping: inherited_distribution(
            pkg,
            data,
            values,
            "DampingFactorRotation",
            module,
            "DistributionDampingFactorRotation",
            [1.0; 3],
        )?,
        max_collisions: scalar("MaxCollisions", "DistributionMaxCollisions", 0.0)?,
        particle_mass: scalar("ParticleMass", "DistributionParticleMass", 0.1)?,
        delay: scalar("DelayAmount", "DistributionDelayAmount", 0.0)?,
        completion,
        direction_scale: float("DirScalar", 3.5)?,
        vertical_fudge: float("VerticalFudgeFactor", 0.1)?,
        apply_physics: flag(values, "bApplyPhysics", false),
        pawns_do_not_decrement: flag(values, "bPawnsDoNotDecrementCount", false),
        only_vertical_normals_decrement: flag(values, "bOnlyVerticalNormalsDecrementCount", false),
    })
}

fn particle_parameter_fields<'a>(
    pkg: &Package,
    data: &'a [u8],
    bytes: &[u8],
    class: &str,
) -> Option<(Tagged<'a>, String)> {
    let values = tagged(pkg, bytes)?;
    let reference = PkgReader::new(payload(&values, "Distribution")?, pkg).read_i32().ok()?;
    let ObjectRef::Export(index) = ObjectRef::from_raw(reference) else {
        return None;
    };
    if export_class_name(pkg, pkg.exports.get(index as usize)?) != class {
        return None;
    }
    let bytes = export_bytes(pkg, data, reference)?;
    [4, 8].into_iter().find_map(|offset| {
        let values = tagged(pkg, bytes.get(offset..)?)?;
        let name = read_fname_text(&mut PkgReader::new(payload(&values, "ParameterName")?, pkg), pkg).ok()?;
        (!matches!(name.as_str(), "" | "None")).then_some((values, name))
    })
}

fn scalar_parameter(pkg: &Package, data: &[u8], bytes: &[u8]) -> Option<IrParticleScalarParameter> {
    let (values, name) = particle_parameter_fields(pkg, data, bytes, "DistributionFloatParticleParameter")?;
    let float = |key, default| {
        payload(&values, key).map_or(Some([default]), |bytes| floats::<1>(pkg, bytes))
            .map(|[value]| value)
    };
    let mode = values.iter().find(|(tag, _)| tag.name == "ParamMode")
        .map_or(Some(0), |(tag, bytes)| {
            parameter_mode(&props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok()?)
        })?;
    Some(IrParticleScalarParameter {
        name,
        constant: float("Constant", 0.0)?,
        min_input: float("MinInput", 0.0)?,
        max_input: float("MaxInput", 1.0)?,
        min_output: float("MinOutput", 0.0)?,
        max_output: float("MaxOutput", 1.0)?,
        mode,
    })
}

fn parameter_mode(value: &str) -> Option<u8> {
    match value {
        "0" | "DPM_Normal" => Some(0),
        "1" | "DPM_Abs" => Some(1),
        "2" | "DPM_Direct" => Some(2),
        _ => None,
    }
}

fn vector_parameter(pkg: &Package, data: &[u8], bytes: &[u8]) -> Option<IrParticleVectorParameter> {
    let (values, name) = particle_parameter_fields(pkg, data, bytes, "DistributionVectorParticleParameter")?;
    let vector = |key, default| {
        payload(&values, key).map_or(Some([default; 3]), |bytes| floats::<3>(pkg, bytes))
    };
    let mut mode = [0; 3];
    for (tag, bytes) in values.iter().filter(|(tag, _)| tag.name == "ParamModes") {
        let value = props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok()?;
        *mode.get_mut(usize::try_from(tag.array_index).ok()?)? = parameter_mode(&value)?;
    }
    Some(IrParticleVectorParameter {
        name,
        constant: vector("Constant", 0.0)?,
        min_input: vector("MinInput", 0.0)?,
        max_input: vector("MaxInput", 1.0)?,
        min_output: vector("MinOutput", 0.0)?,
        max_output: vector("MaxOutput", 1.0)?,
        mode,
    })
}

fn inherited_distribution<const N: usize>(
    pkg: &Package,
    data: &[u8],
    values: &Tagged<'_>,
    property: &str,
    module: &str,
    name: &str,
    default: [f32; N],
) -> Option<[[f32; N]; 2]> {
    let Some(bytes) = payload(values, property) else {
        return Some([default; 2]);
    };
    distribution(pkg, data, bytes)
        .or_else(|| imported_archetype(pkg, bytes, module, name).map(|()| [default; 2]))
}

// UT3 Engine.u declares this imported archetype as DistributionFloatConstant(1).
fn module_alpha_default(
    pkg: &Package,
    bytes: &[u8],
    module: &str,
    name: &str,
) -> Option<Vec<IrDistributionKey>> {
    imported_archetype(pkg, bytes, module, name)?;
    Some(constant_key(1.0))
}

fn constant_key(value: f32) -> Vec<IrDistributionKey> {
    vec![IrDistributionKey {
        time: 0.0,
        value: [value; 3],
        arrive: [0.0; 3],
        leave: [0.0; 3],
        mode: "constant",
    }]
}

pub(super) fn payload<'a>(fields: &Tagged<'a>, name: &str) -> Option<&'a [u8]> {
    fields
        .iter()
        .find(|(tag, _)| tag.name == name)
        .map(|(_, data)| *data)
}

pub(super) fn floats<const N: usize>(pkg: &Package, data: &[u8]) -> Option<[f32; N]> {
    let mut reader = PkgReader::new(data, pkg);
    let mut values = [0.0; N];
    for value in &mut values {
        *value = reader.read_f32().ok()?;
        if !value.is_finite() {
            return None;
        }
    }
    Some(values)
}

pub(super) fn distribution<const N: usize>(
    pkg: &Package,
    data: &[u8],
    bytes: &[u8],
) -> Option<[[f32; N]; 2]> {
    let tags = tagged(pkg, bytes)?;
    if let Some(lookup) = payload(&tags, "LookupTable") {
        let count = usize::try_from(PkgReader::new(lookup, pkg).read_i32().ok()?).ok()?;
        if lookup.len().checked_sub(4)? != count.checked_mul(4)? {
            return None;
        }
        // The global min/max precede the value or the first pair of endpoints.
        if count == 2 + N || count == 2 + 2 * N {
            let first = floats(pkg, lookup.get(12..)?)?;
            let last = if count == 2 + N {
                first
            } else {
                floats(pkg, lookup.get(12 + 4 * N..)?)?
            };
            return (first == last).then_some([first; 2]);
        }
        if count == 2 + 4 * N {
            let first = floats(pkg, lookup.get(12..)?)?;
            let second = floats(pkg, lookup.get(12 + 4 * N..)?)?;
            let repeated_first = floats(pkg, lookup.get(12 + 8 * N..)?)?;
            let repeated_second = floats(pkg, lookup.get(12 + 12 * N..)?)?;
            return (first == repeated_first && second == repeated_second)
                .then_some([first, second]);
        }
    }
    let raw = PkgReader::new(payload(&tags, "Distribution")?, pkg)
        .read_i32()
        .ok()?;
    let index = usize::try_from(raw).ok()?.checked_sub(1)?;
    let export = pkg.exports.get(index)?;
    let class = export_class_name(pkg, export);
    let load_fields = |reference| {
        [4, 8].into_iter().find_map(|offset| {
            tagged(pkg, export_bytes(pkg, data, reference)?.get(offset..)?)
                .filter(|tags| !tags.is_empty())
        })
    };
    let values = load_fields(raw)?;
    if class.ends_with("Constant") {
        let mut current = raw;
        let mut fields = values;
        for _ in 0..16 {
            if let Some(constant) = payload(&fields, "Constant") {
                return Some([floats(pkg, constant)?; 2]);
            }
            match pkg.exports.get((current - 1) as usize)?.archetype {
                ObjectRef::Null => return Some([[0.0; N]; 2]),
                ObjectRef::Export(index) => {
                    let next = i32::try_from(index).ok()?.checked_add(1)?;
                    if next == current {
                        return None;
                    }
                    current = next;
                    fields = load_fields(next)?;
                }
                ObjectRef::Import(_) => return None,
            }
        }
        return None;
    }
    if class.ends_with("Uniform") {
        return Some([
            floats(pkg, payload(&values, "Min")?)?,
            floats(pkg, payload(&values, "Max")?)?,
        ]);
    }
    None
}

/// UE3 serializes curve keys as tagged structs, with zero defaults for omitted values.
pub(super) fn distribution_keys(
    pkg: &Package,
    data: &[u8],
    bytes: &[u8],
    components: usize,
) -> Option<Vec<IrDistributionKey>> {
    let tags = tagged(pkg, bytes)?;
    let raw = PkgReader::new(payload(&tags, "Distribution")?, pkg)
        .read_i32()
        .ok()?;
    let index = usize::try_from(raw).ok()?.checked_sub(1)?;
    let class = export_class_name(pkg, pkg.exports.get(index)?);
    let load_vector = |bytes: &[u8]| match components {
        1 => floats::<1>(pkg, bytes).map(|[value]| [value; 3]),
        3 => floats::<3>(pkg, bytes),
        _ => None,
    };
    if matches!(
        class.as_str(),
        "DistributionFloatConstant" | "DistributionVectorConstant"
    ) {
        let value = match components {
            1 => distribution::<1>(pkg, data, bytes).map(|[[lo], [hi]]| ([lo; 3], [hi; 3])),
            3 => distribution::<3>(pkg, data, bytes).map(|[lo, hi]| (lo, hi)),
            _ => None,
        };
        let (lo, hi) = value?;
        return (lo == hi).then(|| {
            vec![IrDistributionKey {
                time: 0.0,
                value: lo,
                arrive: [0.0; 3],
                leave: [0.0; 3],
                mode: "constant",
            }]
        });
    }
    if !matches!(
        class.as_str(),
        "DistributionFloatConstantCurve" | "DistributionVectorConstantCurve"
    ) {
        return None;
    }
    let distribution = curve_fields(pkg, data, raw)?;
    let locked_axes = distribution
        .iter()
        .find(|(tag, _)| tag.name == "LockedAxes")
        .and_then(|(tag, bytes)| {
            props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok()
        });
    let axes = match locked_axes.as_deref() {
        Some("EDVLF_XY" | "1") => [0, 0, 2],
        Some("EDVLF_XZ" | "2") => [0, 1, 0],
        Some("EDVLF_YZ" | "3") => [0, 1, 1],
        Some("EDVLF_XYZ" | "4") => [0, 0, 0],
        _ => [0, 1, 2],
    };
    curve_keys(pkg, payload(&distribution, "ConstantCurve")?, |bytes| {
        let value = load_vector(bytes)?;
        Some(axes.map(|axis| value[axis]))
    })
}

fn curve_fields<'a>(pkg: &Package, data: &'a [u8], raw: i32) -> Option<Tagged<'a>> {
    let bytes = export_bytes(pkg, data, raw)?;
    // Some cooked distribution objects carry a template-owner index before the net index.
    [4, 8].into_iter().find_map(|offset| {
        let fields = tagged(pkg, bytes.get(offset..)?)?;
        payload(&fields, "ConstantCurve").map(|_| fields)
    })
}

fn untouched_cooked_default(
    pkg: &Package,
    data: &[u8],
    bytes: &[u8],
    module: &str,
    name: &str,
) -> Option<()> {
    if pkg.header.version != 512 {
        return None;
    }
    let values = tagged(pkg, bytes)?;
    if payload(&values, "LookupTable").is_some() {
        return None;
    }
    imported_archetype(pkg, bytes, module, name)?;
    let raw = PkgReader::new(payload(&values, "Distribution")?, pkg).read_i32().ok()?;
    let bytes = export_bytes(pkg, data, raw)?;
    let properties = [8, 4].into_iter().find_map(|offset| {
        let fields = tagged(pkg, bytes.get(offset..)?)?;
        (!fields.is_empty()).then_some(fields)
    })?;
    properties.iter().all(|(tag, _)| tag.name == "bIsDirty").then_some(())
}

fn curve_keys<T: Default>(
    pkg: &Package,
    curve: &[u8],
    read_value: impl Fn(&[u8]) -> Option<T>,
) -> Option<Vec<IrCurveKey<T>>> {
    let curve = tagged(pkg, curve)?;
    let points = payload(&curve, "Points")?;
    let count = usize::try_from(PkgReader::new(points, pkg).read_i32().ok()?).ok()?;
    let mut data = points.get(4..)?;
    if count > data.len() / 8 {
        return None;
    }
    let mut keys = Vec::with_capacity(count);
    for _ in 0..count {
        let (fields, len) = tagged_len(pkg, data)?;
        data = data.get(len..)?;
        let value = |name| payload(&fields, name).map_or_else(
            || Some(T::default()), &read_value
        );
        let mode = fields
            .iter()
            .find(|(tag, _)| tag.name == "InterpMode")
            .and_then(|(tag, bytes)| {
                props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok()
            });
        let mode = match mode.as_deref() {
            None | Some("0" | "CIM_Linear") => "linear",
            Some("2" | "CIM_Constant") => "constant",
            Some(
                "1"
                | "3"
                | "4"
                | "5"
                | "CIM_CurveAuto"
                | "CIM_CurveUser"
                | "CIM_CurveBreak"
                | "CIM_CurveAutoClamped",
            ) => "cubic",
            _ => return None,
        };
        let time =
            payload(&fields, "InVal").map_or(Some([0.0]), |bytes| floats::<1>(pkg, bytes))?[0];
        let key = IrCurveKey {
            time,
            value: value("OutVal")?,
            arrive: value("ArriveTangent")?,
            leave: value("LeaveTangent")?,
            mode,
        };
        if keys
            .last()
            .is_some_and(|previous: &IrCurveKey<T>| previous.time >= time)
        {
            return None;
        }
        keys.push(key);
    }
    (data.is_empty() && !keys.is_empty()).then_some(keys)
}

fn inherited_mesh_rotation_default(pkg: &Package, bytes: &[u8]) -> Option<[[f32; 3]; 2]> {
    // The PC UT3 Engine.u mesh-rotation archetype is uniform from 0 to 360.
    imported_archetype(
        pkg,
        bytes,
        "Default__ParticleModuleMeshRotation",
        "DistributionStartRotation",
    )?;
    Some([[0.0; 3], [360.0; 3]])
}

fn imported_archetype(pkg: &Package, bytes: &[u8], module: &str, name: &str) -> Option<()> {
    let tags = tagged(pkg, bytes)?;
    let raw = PkgReader::new(payload(&tags, "Distribution")?, pkg)
        .read_i32()
        .ok()?;
    let ObjectRef::Export(index) = ObjectRef::from_raw(raw) else {
        return None;
    };
    let ObjectRef::Import(index) = pkg.exports.get(index as usize)?.archetype else {
        return None;
    };
    let import = pkg.imports.get(index as usize)?;
    if import.object_name != name || object_name(pkg, import.outer) != module {
        return None;
    }
    Some(())
}
