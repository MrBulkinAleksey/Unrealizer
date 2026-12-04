use super::{
    distribution_keys, fields, flag, floats, inherited_distribution, payload, props, Tagged,
};
use crate::assets::common::{export_class_name, PkgReader};
use crate::ir::level::{
    IrBeamDistribution, IrParticleBeam, IrParticleBeamEndpoint, IrParticleBeamNoise,
    IrVectorUniformCurve,
};
use crate::package::Package;

struct BeamReader<'a, 'b> {
    pkg: &'a Package,
    data: &'b [u8],
    values: &'a Tagged<'b>,
    archetype: &'static str,
}

impl BeamReader<'_, '_> {
    fn integer(&self, name: &str, default: i32) -> Option<i32> {
        payload(self.values, name).map_or(Some(default), |bytes| {
            PkgReader::new(bytes, self.pkg).read_i32().ok()
        })
    }

    fn float(&self, name: &str, default: f32) -> Option<f32> {
        payload(self.values, name).map_or(Some(default), |bytes| {
            floats::<1>(self.pkg, bytes).map(|[value]| value)
        })
    }

    fn flag(&self, name: &str, default: bool) -> bool {
        flag(self.values, name, default)
    }

    fn mode(&self, name: &str, default: u8, modes: &[&str]) -> Option<u8> {
        self.values.iter().find(|(tag, _)| tag.name == name).map_or(
            Some(default),
            |(tag, bytes)| {
                let mut reader = PkgReader::new(bytes, self.pkg);
                let value = props::read_enum_value(&mut reader, self.pkg, tag).ok()?;
                modes
                    .iter()
                    .position(|&mode| mode == value)
                    .map(|i| i as u8)
                    .or_else(|| {
                        value
                            .parse::<u8>()
                            .ok()
                            .filter(|&i| (i as usize) < modes.len())
                    })
            },
        )
    }

    fn dist<const N: usize>(&self, name: &str, default: [f32; N]) -> Option<IrBeamDistribution> {
        if let Some(raw) = payload(self.values, name)
            .filter(|_| N == 3)
            .and_then(|bytes| super::tagged(self.pkg, bytes))
            .and_then(|tags| {
                PkgReader::new(payload(&tags, "Distribution")?, self.pkg)
                    .read_i32()
                    .ok()
            })
            .filter(|raw| {
                usize::try_from(*raw)
                    .ok()
                    .and_then(|index| index.checked_sub(1))
                    .and_then(|index| self.pkg.exports.get(index))
                    .is_some_and(|entry| {
                        export_class_name(self.pkg, entry) == "DistributionVectorUniformCurve"
                    })
            })
        {
            return vector_uniform_curve(self.pkg, self.data, raw)
                .map(IrBeamDistribution::VectorUniformCurve);
        }
        if let Some(range) = inherited_distribution(
            self.pkg,
            self.data,
            self.values,
            name,
            self.archetype,
            &format!("Distribution{name}"),
            default,
        ) {
            return Some(IrBeamDistribution::Range(
                range.map(|value| std::array::from_fn(|axis| value[axis.min(N - 1)])),
            ));
        }
        let bytes = payload(self.values, name)?;
        distribution_keys(self.pkg, self.data, bytes, N)
            .map(IrBeamDistribution::Curve)
            .or_else(|| {
                (N == 3)
                    .then(|| self.direct_vector_parameter(bytes))
                    .flatten()
            })
    }

    fn direct_vector_parameter(&self, bytes: &[u8]) -> Option<IrBeamDistribution> {
        let (values, name) = super::particle_parameter_fields(
            self.pkg,
            self.data,
            bytes,
            "DistributionVectorParticleParameter",
        )?;
        let mut direct_modes = [false; 3];
        for (tag, bytes) in values.iter().filter(|(tag, _)| tag.name == "ParamModes") {
            let mode =
                props::read_enum_value(&mut PkgReader::new(bytes, self.pkg), self.pkg, tag).ok()?;
            *direct_modes.get_mut(usize::try_from(tag.array_index).ok()?)? =
                matches!(mode.as_str(), "DPM_Direct" | "2");
        }
        if !direct_modes.into_iter().all(|mode| mode) {
            return None;
        }
        let constant =
            payload(&values, "Constant").map_or(Some([0.0; 3]), |bytes| floats(self.pkg, bytes))?;
        Some(IrBeamDistribution::VectorParameter { name, constant })
    }
}

fn vector_uniform_curve(pkg: &Package, data: &[u8], raw: i32) -> Option<IrVectorUniformCurve> {
    const LOCK_MODES: &[&str] = &[
        "EDVLF_None",
        "EDVLF_XY",
        "EDVLF_XZ",
        "EDVLF_YZ",
        "EDVLF_XYZ",
    ];
    const MIRROR_MODES: &[&str] = &["EDVMF_Same", "EDVMF_Different", "EDVMF_Mirror"];
    let values = super::curve_fields(pkg, data, raw)?;
    let modes = |name, names: &[&str], defaults: &mut [u8]| {
        for (tag, bytes) in values.iter().filter(|(tag, _)| tag.name == name) {
            let value = props::read_enum_value(&mut PkgReader::new(bytes, pkg), pkg, tag).ok()?;
            let index = usize::try_from(tag.array_index).ok()?;
            let number = names.iter().position(|&mode| mode == value).or_else(|| {
                value
                    .parse::<usize>()
                    .ok()
                    .filter(|&value| value < names.len())
            })?;
            *defaults.get_mut(index)? = number as u8;
        }
        Some(())
    };
    let mut locked_axes =
        ["bLockAxes1", "bLockAxes2"].map(|name| if flag(&values, name, false) { 4 } else { 0 });
    let mut mirror_flags = [1; 3];
    modes("LockedAxes", LOCK_MODES, &mut locked_axes)?;
    modes("MirrorFlags", MIRROR_MODES, &mut mirror_flags)?;
    Some(IrVectorUniformCurve {
        keys: super::curve_keys(pkg, payload(&values, "ConstantCurve")?, |bytes| {
            let [ax, ay, az, bx, by, bz] = floats(pkg, bytes)?;
            Some([[ax, ay, az], [bx, by, bz]])
        })?,
        locked_axes,
        mirror_flags,
        use_extremes: flag(&values, "bUseExtremes", false),
    })
}

pub(crate) fn type_data(pkg: &Package, data: &[u8], index: usize) -> Option<IrParticleBeam> {
    if export_class_name(pkg, pkg.exports.get(index)?) != "ParticleModuleTypeDataBeam2" {
        return None;
    }
    let values = fields(pkg, data, index)?;
    let reader = BeamReader {
        pkg,
        data,
        values: &values,
        archetype: "Default__ParticleModuleTypeDataBeam2",
    };
    Some(IrParticleBeam {
        method: reader.mode("BeamMethod", 1, &["PEB2M_Distance", "PEB2M_Target"])?,
        texture_tile: reader.integer("TextureTile", 1)?,
        texture_tile_distance: reader.float("TextureTileDistance", 0.0)?,
        sheets: reader.integer("Sheets", 1)?,
        max_beam_count: reader.integer("MaxBeamCount", 0)?,
        speed: reader.float("Speed", 10.0)?,
        interpolation_points: reader.integer("InterpolationPoints", 0)?,
        always_on: reader.flag("bAlwaysOn", false),
        up_vector_step_size: reader.integer("UpVectorStepSize", 0)?,
        distance: reader.dist("Distance", [25.0])?,
        taper_method: reader.mode(
            "TaperMethod",
            0,
            &["PEBTM_None", "PEBTM_Full", "PEBTM_Partial"],
        )?,
        taper_factor: reader.dist("TaperFactor", [1.0])?,
        taper_scale: reader.dist("TaperScale", [1.0])?,
        render_geometry: reader.flag("RenderGeometry", true),
        render_direct_line: reader.flag("RenderDirectLine", false),
        render_lines: reader.flag("RenderLines", false),
        render_tessellation: reader.flag("RenderTessellation", false),
    })
}

pub(super) fn endpoint(
    pkg: &Package,
    data: &[u8],
    values: &Tagged<'_>,
    source: bool,
) -> Option<IrParticleBeamEndpoint> {
    let (end, archetype) = if source {
        ("Source", "Default__ParticleModuleBeamSource")
    } else {
        ("Target", "Default__ParticleModuleBeamTarget")
    };
    let reader = BeamReader {
        pkg,
        data,
        values,
        archetype,
    };
    Some(IrParticleBeamEndpoint {
        method: reader.mode(
            &format!("{end}Method"),
            0,
            &["PEB2STM_Default", "PEB2STM_UserSet", "PEB2STM_Emitter"],
        )?,
        tangent_method: reader.mode(
            &format!("{end}TangentMethod"),
            0,
            &[
                "PEB2STTM_Direct",
                "PEB2STTM_UserSet",
                "PEB2STTM_Distribution",
                "PEB2STTM_Emitter",
            ],
        )?,
        absolute: reader.flag(&format!("b{end}Absolute"), false),
        lock_position: reader.flag(&format!("bLock{end}"), false),
        lock_tangent: reader.flag(&format!("bLock{end}Tangent"), false),
        lock_strength: reader.flag(&format!("bLock{end}Stength"), false)
            || reader.flag(&format!("bLock{end}Strength"), false),
        position: reader.dist(end, [50.0; 3])?,
        tangent: reader.dist(&format!("{end}Tangent"), [1.0, 0.0, 0.0])?,
        strength: reader.dist(&format!("{end}Strength"), [25.0])?,
        lock_radius: reader.float("LockRadius", 10.0)?,
    })
}

pub(super) fn noise(
    pkg: &Package,
    data: &[u8],
    values: &Tagged<'_>,
) -> Option<IrParticleBeamNoise> {
    let reader = BeamReader {
        pkg,
        data,
        values,
        archetype: "Default__ParticleModuleBeamNoise",
    };
    Some(IrParticleBeamNoise {
        low_freq_enabled: reader.flag("bLowFreq_Enabled", false),
        frequency: reader.integer("Frequency", 0)?,
        frequency_low_range: reader.integer("Frequency_LowRange", 0)?,
        range: reader.dist("NoiseRange", [50.0; 3])?,
        range_scale: reader.dist("NoiseRangeScale", [1.0])?,
        range_scale_emitter_time: reader.flag("bNRScaleEmitterTime", false),
        speed: reader.dist("NoiseSpeed", [50.0; 3])?,
        smooth: reader.flag("bSmooth", false),
        lock_radius: reader.float("NoiseLockRadius", 1.0)?,
        lock: reader.flag("bNoiseLock", false),
        oscillate: reader.flag("bOscillate", false),
        lock_time: reader.float("NoiseLockTime", 0.0)?,
        tension: reader.float("NoiseTension", 0.5)?,
        use_noise_tangents: reader.flag("bUseNoiseTangents", false),
        tangent_strength: reader.dist("NoiseTangentStrength", [250.0])?,
        tessellation: reader.integer("NoiseTessellation", 1)?,
        target_noise: reader.flag("bTargetNoise", false),
        frequency_distance: reader.float("FrequencyDistance", 0.0)?,
        scale: if reader.flag("bApplyNoiseScale", false) {
            Some(reader.dist("NoiseScale", [0.0])?)
        } else {
            None
        },
    })
}
