//! UE3 simple ambience and weighted, intermittent ambience.

use crate::assets::common::{export_class_name, export_reader, read_fname_text, PkgReader};
use crate::package::{ObjectRef, Package};

use super::lifts::{property, reader, value};
use super::props::{read_bool_value, read_tag};

#[derive(serde::Serialize)]
pub struct Slot {
    /// Index into the map's resolved wave table.
    pub wave: usize,
    pub volume: f32,
    pub pitch: f32,
    pub weight: f32,
}

#[derive(serde::Serialize)]
pub struct Emitter {
    pub id: usize,
    pub name: String,
    pub location: [f32; 3],
    pub autoplay: bool,
    pub looping: bool,
    pub slots: Vec<Slot>,
    pub delay: [f32; 2],
    pub volume: [f32; 2],
    pub pitch: [f32; 2],
    #[serde(flatten)]
    acoustics: Acoustics,
}

#[derive(serde::Serialize)]
struct Acoustics {
    pub attenuation: bool,
    pub spatialization: bool,
    pub distance_model: String,
    pub inner_radius: [f32; 2],
    pub outer_radius: [f32; 2],
    pub low_pass: bool,
    pub low_pass_inner: [f32; 2],
    pub low_pass_outer: [f32; 2],
}

impl Default for Acoustics {
    fn default() -> Self {
        Self {
            attenuation: true,
            spatialization: true,
            distance_model: "ATTENUATION_Linear".into(),
            inner_radius: [400.0; 2],
            outer_radius: [5000.0; 2],
            low_pass: false,
            low_pass_inner: [1500.0; 2],
            low_pass_outer: [2500.0; 2],
        }
    }
}

impl Acoustics {
    fn apply(&mut self, tag: &super::props::PropTag, mut field: PkgReader<'_>) -> Option<()> {
        match (tag.name.as_str(), tag.type_name.as_str()) {
            ("DistanceModel", "ByteProperty") => {
                let pkg = field.pkg();
                self.distance_model = read_fname_text(&mut field, pkg).ok()?;
            }
            ("bSpatialize", "BoolProperty") => self.spatialization = read_bool_value(tag).ok()?,
            ("bAttenuate", "BoolProperty") => self.attenuation = read_bool_value(tag).ok()?,
            ("bAttenuateWithLPF" | "bAttenuateWithLowPassFilter", "BoolProperty") => {
                self.low_pass = read_bool_value(tag).ok()?;
            }
            (name, "StructProperty")
                if tag.struct_name.as_deref() == Some("RawDistributionFloat") =>
            {
                let target = match name {
                    "MinRadius" => &mut self.inner_radius,
                    "MaxRadius" => &mut self.outer_radius,
                    "LPFMinRadius" => &mut self.low_pass_inner,
                    "LPFMaxRadius" => &mut self.low_pass_outer,
                    _ => return Some(()),
                };
                if let Some(range) = distribution(field)? {
                    *target = range;
                }
            }
            _ => {}
        }
        Some(())
    }
}

pub(crate) fn candidates(pkg: &Package) -> impl Iterator<Item = (usize, bool)> + '_ {
    pkg.exports.iter().enumerate().filter_map(|(i, e)| {
        let ObjectRef::Export(outer) = e.outer else {
            return None;
        };
        if !pkg
            .exports
            .get(outer as usize)
            .is_some_and(|parent| export_class_name(pkg, parent) == "Level")
            || e.object_name.starts_with("Default__")
        {
            return None;
        }
        let looping = match export_class_name(pkg, e).as_str() {
            "AmbientSoundSimple" => true,
            "AmbientSoundNonLoop" => false,
            _ => return None,
        };
        Some((i, looping))
    })
}

/// The baked lookup table in a RawDistributionFloat starts with its minimum
/// and maximum. Limit this reader to constant and uniform distributions.
fn distribution(field: PkgReader<'_>) -> Option<Option<[f32; 2]>> {
    let Some(mut lookup) = property(field, "LookupTable", "ArrayProperty") else {
        return Some(None);
    };
    let count = usize::try_from(lookup.read_i32().ok()?).ok()?;
    if count == 0 {
        return Some(None);
    }
    if count * 4 != lookup.remaining() || !matches!(count, 3 | 6) {
        return None;
    }
    let a = lookup.read_f32().ok()?;
    let b = lookup.read_f32().ok()?;
    (a.is_finite() && b.is_finite()).then_some(Some([a.min(b), a.max(b)]))
}

fn read_object(field: &mut PkgReader<'_>) -> Option<ObjectRef> {
    Some(ObjectRef::from_raw(field.read_i32().ok()?))
}

fn sound_slots(mut r: PkgReader<'_>) -> Option<Vec<(ObjectRef, Slot)>> {
    let pkg = r.pkg();
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    let mut slots = Vec::new();
    for _ in 0..count {
        let mut wave = ObjectRef::Null;
        let mut slot = Slot {
            wave: 0,
            volume: 1.0,
            pitch: 1.0,
            weight: 1.0,
        };
        while let Some(tag) = read_tag(&mut r, pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            match (tag.name.as_str(), tag.type_name.as_str()) {
                ("Wave", "ObjectProperty") => wave = read_object(&mut field)?,
                ("VolumeScale", "FloatProperty") => slot.volume = field.read_f32().ok()?,
                ("PitchScale", "FloatProperty") => slot.pitch = field.read_f32().ok()?,
                ("Weight", "FloatProperty") => slot.weight = field.read_f32().ok()?,
                _ => {}
            }
        }
        if ![slot.volume, slot.pitch, slot.weight]
            .iter()
            .all(|v| v.is_finite())
        {
            return None;
        }
        if !wave.is_null() && slot.weight > 0.0 {
            slots.push((wave, slot));
        }
    }
    Some(slots)
}

fn multipliers(mut r: PkgReader<'_>, defaults: [f32; 2]) -> Option<[f32; 2]> {
    let pkg = r.pkg();
    let mut result = defaults;
    while let Some(tag) = read_tag(&mut r, pkg).ok()? {
        let mut field = value(&mut r, &tag)?;
        if tag.is_type("FloatProperty") {
            match tag.name.as_str() {
                "VolumeMultiplier" => result[0] = field.read_f32().ok()?,
                "PitchMultiplier" => result[1] = field.read_f32().ok()?,
                _ => {}
            }
        }
    }
    result.iter().all(|v| v.is_finite()).then_some(result)
}

pub(crate) fn read(
    pkg: &Package,
    data: &[u8],
    index: usize,
    looping: bool,
) -> Option<(Emitter, Vec<ObjectRef>)> {
    let export = pkg.exports.get(index)?;
    // Defaults from UT3's SoundNodeAmbient, SoundNodeAmbientNonLoop and SoundCue CDOs.
    let mut emitter = Emitter {
        id: index + 1,
        name: export.object_name.clone(),
        location: [0.0; 3],
        autoplay: true,
        looping,
        slots: Vec::new(),
        delay: [1.0; 2],
        volume: [1.0; 2],
        pitch: [1.0; 2],
        acoustics: Acoustics::default(),
    };
    let mut actor = reader(pkg, data, export)?;
    let (mut node, mut node_instance, mut cue, mut component) = (
        ObjectRef::Null,
        ObjectRef::Null,
        ObjectRef::Null,
        ObjectRef::Null,
    );
    while let Some(tag) = read_tag(&mut actor, pkg).ok()? {
        let mut field = value(&mut actor, &tag)?;
        match (tag.name.as_str(), tag.type_name.as_str()) {
            ("AmbientProperties", "ObjectProperty") => node = read_object(&mut field)?,
            ("SoundNodeInstance", "ObjectProperty") => node_instance = read_object(&mut field)?,
            ("SoundCueInstance", "ObjectProperty") => cue = read_object(&mut field)?,
            ("AudioComponent", "ObjectProperty") => component = read_object(&mut field)?,
            ("Location", "StructProperty") => {
                for axis in &mut emitter.location {
                    *axis = field.read_f32().ok()?;
                }
            }
            ("bAutoPlay" | "bIsPlaying", "BoolProperty") => {
                emitter.autoplay &= read_bool_value(&tag).ok()?;
            }
            _ => {}
        }
    }
    if !emitter.location.iter().all(|v| v.is_finite()) {
        return None;
    }

    let ObjectRef::Export(node) = (if node.is_null() { node_instance } else { node }) else {
        return None;
    };
    let node = pkg.exports.get(node as usize)?;
    if export_class_name(pkg, node)
        != if looping {
            "SoundNodeAmbient"
        } else {
            "SoundNodeAmbientNonLoop"
        }
    {
        return None;
    }
    let mut r = reader(pkg, data, node)?;
    let mut slots = Vec::new();
    while let Some(tag) = read_tag(&mut r, pkg).ok()? {
        let mut field = value(&mut r, &tag)?;
        match (tag.name.as_str(), tag.type_name.as_str()) {
            ("Wave", "ObjectProperty") if looping => {
                let wave = read_object(&mut field)?;
                if !wave.is_null() {
                    slots.push((
                        wave,
                        Slot {
                            wave: 0,
                            volume: 1.0,
                            pitch: 1.0,
                            weight: 1.0,
                        },
                    ));
                }
            }
            ("SoundSlots", "ArrayProperty") if !looping => slots = sound_slots(field)?,
            (name, "StructProperty")
                if tag.struct_name.as_deref() == Some("RawDistributionFloat") =>
            {
                let target = match name {
                    "VolumeModulation" => &mut emitter.volume,
                    "PitchModulation" => &mut emitter.pitch,
                    "DelayTime" => &mut emitter.delay,
                    _ => {
                        emitter.acoustics.apply(&tag, field)?;
                        continue;
                    }
                };
                if let Some(range) = distribution(field)? {
                    *target = range;
                }
            }
            _ => emitter.acoustics.apply(&tag, field)?,
        }
    }
    if slots.is_empty() {
        return None;
    }

    let mut gain = [0.75, 1.0];
    if let ObjectRef::Export(i) = cue {
        gain = multipliers(reader(pkg, data, pkg.exports.get(i as usize)?)?, gain)?;
    }
    if let ObjectRef::Export(i) = component {
        let mut r = export_reader(pkg, pkg.exports.get(i as usize)?, data).ok()?;
        super::level::skip_component_prefix_ue3(&mut r).ok()?;
        let component_gain = multipliers(r, [1.0; 2])?;
        gain[0] *= component_gain[0];
        gain[1] *= component_gain[1];
    }
    emitter.volume = emitter.volume.map(|v| v * gain[0]);
    emitter.pitch = emitter.pitch.map(|v| v * gain[1]);
    let (waves, parsed_slots) = slots.into_iter().unzip();
    emitter.slots = parsed_slots;
    Some((emitter, waves))
}

#[derive(serde::Serialize)]
pub struct Cue {
    pub wave: usize,
    pub looping: bool,
    pub volume: [f32; 2],
    pub pitch: [f32; 2],
    #[serde(flatten)]
    acoustics: Acoustics,
}

/// The sound lifecycle authored on an InterpActor in either direction.
pub(crate) fn mover_sounds(
    pkg: &Package,
    data: &[u8],
    index: usize,
) -> Option<Vec<(&'static str, ObjectRef)>> {
    let mut r = reader(pkg, data, pkg.exports.get(index)?)?;
    let mut cues = Vec::new();
    while let Some(tag) = read_tag(&mut r, pkg).ok()? {
        let mut field = value(&mut r, &tag)?;
        let phase = match (tag.name.as_str(), tag.type_name.as_str()) {
            ("OpenSound", "ObjectProperty") => "out_start",
            ("OpeningAmbientSound", "ObjectProperty") => "out_travel",
            ("OpenedSound", "ObjectProperty") => "out_end",
            ("CloseSound", "ObjectProperty") => "back_start",
            ("ClosingAmbientSound", "ObjectProperty") => "back_travel",
            ("ClosedSound", "ObjectProperty") => "back_end",
            _ => continue,
        };
        let cue = read_object(&mut field)?;
        if !cue.is_null() {
            cues.push((phase, cue));
        }
    }
    Some(cues)
}

/// A linear SoundCue composed of attenuation, modulation, optional indefinite
/// looping and a single wave. Reject branched or time-dependent cue graphs.
pub(crate) fn read_cue(pkg: &Package, data: &[u8], index: usize) -> Option<(Cue, ObjectRef)> {
    let export = pkg.exports.get(index)?;
    if export_class_name(pkg, export) != "SoundCue" {
        return None;
    }
    let r = reader(pkg, data, export)?;
    let [volume, pitch] = multipliers(r, [0.75, 1.0])?;
    let mut node = read_object(&mut property(
        reader(pkg, data, export)?,
        "FirstNode",
        "ObjectProperty",
    )?)?;
    let mut cue = Cue {
        wave: 0,
        looping: false,
        volume: [volume; 2],
        pitch: [pitch; 2],
        acoustics: Acoustics {
            attenuation: false,
            ..Acoustics::default()
        },
    };
    for _ in 0..16 {
        let export = match node {
            ObjectRef::Export(i) => pkg.exports.get(i as usize)?,
            ObjectRef::Import(i) if pkg.imports.get(i as usize)?.class_name == "SoundNodeWave" => {
                return Some((cue, node));
            }
            _ => return None,
        };
        let class = export_class_name(pkg, export);
        if class == "SoundNodeWave" {
            return Some((cue, node));
        }
        let mut r = reader(pkg, data, export)?;
        match class.as_str() {
            "SoundNodeAttenuation" => {
                cue.acoustics = Acoustics {
                    low_pass: true,
                    ..Acoustics::default()
                };
                while let Some(tag) = read_tag(&mut r, pkg).ok()? {
                    cue.acoustics.apply(&tag, value(&mut r, &tag)?)?;
                }
            }
            "SoundNodeModulator" => {
                for (name, range) in [
                    ("VolumeModulation", &mut cue.volume),
                    ("PitchModulation", &mut cue.pitch),
                ] {
                    if let Some(f) = property(reader(pkg, data, export)?, name, "StructProperty") {
                        if let Some([low, high]) = distribution(f)? {
                            *range = [range[0] * low, range[1] * high];
                        }
                    }
                }
            }
            "SoundNodeLooping" => {
                let source = super::matinee::Source { pkg, data };
                let ObjectRef::Export(i) = node else {
                    return None;
                };
                if source.flag(i + 1, "bLoopIndefinitely") == Some(false) {
                    return None;
                }
                cue.looping = true;
            }
            _ => return None,
        }
        let mut children = property(reader(pkg, data, export)?, "ChildNodes", "ArrayProperty")?;
        if children.read_i32().ok()? != 1 || children.remaining() != 4 {
            return None;
        }
        node = read_object(&mut children)?;
    }
    None
}
