//! Extract actor and material tracks from tagged UT3 PC Matinee data.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::assets::common::{export_class_name, read_fname_text, PkgReader};
use crate::binary::BinaryReader;
use crate::ir::level::IrMapActor;
use crate::package::primitives::read_fstring_fixed;
use crate::package::{ExportEntry, Package};

use super::lifts::{
    interpolation, outputs, positive_ref, property, reader, scalar_keys, value, ScalarKey,
};
use super::props;

#[derive(Serialize)]
pub struct Clip {
    pub(crate) id: u32,
    title: String,
    pub(crate) duration: f32,
    pub(crate) play_rate: f32,
    pub(crate) looping: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) events: Vec<Event>,
    pub(crate) start_on_load: bool,
    pub(crate) preview_delays: Option<[f32; 2]>,
    pub(crate) moves: Vec<Motion>,
    pub(crate) scales: Vec<Scale>,
    pub(crate) scalars: Vec<MaterialTrack<ScalarKey>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) vectors: Vec<MaterialTrack<VectorKey>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    particle_toggles: Vec<ParticleToggle>,
    pub(crate) unsupported_tracks: usize,
}

#[derive(Serialize)]
pub(crate) struct Motion {
    actor: u32,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    world: bool,
    position: Vec<VectorKey>,
    rotation: Vec<VectorKey>,
}

#[derive(Serialize)]
pub(crate) struct Scale {
    pub(crate) actor: u32,
    pub(crate) draw_scale: f32,
    keys: Vec<VectorKey>,
}

#[derive(Serialize)]
pub(crate) struct MaterialTrack<Key> {
    #[serde(skip)]
    pub instance: u32,
    pub material_slot: usize,
    pub parameter: String,
    keys: Vec<Key>,
}

#[derive(Serialize)]
pub(crate) struct Event {
    name: String,
    time: f32,
    forwards: bool,
    backwards: bool,
}

#[derive(Serialize)]
struct ParticleToggle {
    actor: u32,
    keys: Vec<ParticleKey>,
}

#[derive(Clone, Serialize)]
struct ParticleKey {
    time: f32,
    action: &'static str,
}

#[derive(Clone, Serialize)]
pub(crate) struct VectorKey {
    time: f32,
    value: [f32; 3],
    arrive: [f32; 3],
    leave: [f32; 3],
    mode: &'static str,
}

fn vector_keys(mut r: PkgReader<'_>) -> Option<Vec<VectorKey>> {
    let pkg = r.pkg();
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count == 0 || count > r.remaining() / 8 {
        return None;
    }
    let mut keys = Vec::with_capacity(count);
    for _ in 0..count {
        let mut key = VectorKey {
            time: 0.0,
            value: [0.0; 3],
            arrive: [0.0; 3],
            leave: [0.0; 3],
            mode: "linear",
        };
        while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            match tag.name.as_str() {
                "InVal" if tag.is_type("FloatProperty") => key.time = field.read_f32().ok()?,
                "InterpMode" if tag.is_type("ByteProperty") => {
                    key.mode = interpolation(&mut field)?
                }
                name if tag.is_type("StructProperty") && tag.size == 12 => {
                    let output = match name {
                        "OutVal" => &mut key.value,
                        "ArriveTangent" => &mut key.arrive,
                        "LeaveTangent" => &mut key.leave,
                        _ => continue,
                    };
                    for coordinate in output {
                        *coordinate = field.read_f32().ok()?;
                    }
                }
                _ => {}
            }
        }
        if !key.time.is_finite()
            || !key
                .value
                .iter()
                .chain(&key.arrive)
                .chain(&key.leave)
                .all(|x| x.is_finite())
            || keys
                .last()
                .is_some_and(|last: &VectorKey| last.time >= key.time)
        {
            return None;
        }
        keys.push(key);
    }
    Some(keys)
}

pub(super) fn fstring(mut r: PkgReader<'_>) -> Option<String> {
    let len = r.remaining();
    read_fstring_fixed(&mut BinaryReader::new(r.read_bytes(len).ok()?)).ok()
}

fn object_array(mut r: PkgReader<'_>) -> Option<Vec<u32>> {
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count != r.remaining() / 4 {
        return None;
    }
    (0..count).map(|_| positive_ref(&mut r)).collect()
}

pub(super) fn bindings(mut r: PkgReader<'_>) -> Option<HashMap<String, Vec<u32>>> {
    let pkg = r.pkg();
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    let mut result = HashMap::new();
    for _ in 0..count {
        let mut name = None;
        let mut target = None;
        while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
            let field = value(&mut r, &tag)?;
            if tag.name == "LinkDesc" && tag.is_type("StrProperty") {
                name = fstring(field);
            } else if tag.name == "LinkedVariables" && tag.is_type("ArrayProperty") {
                target = object_array(field).filter(|ids| !ids.is_empty());
            }
        }
        if let (Some(name), Some(target)) = (name, target) {
            if result.insert(name, target).is_some() {
                return None;
            }
        }
    }
    Some(result)
}

pub(super) struct Source<'a> {
    pub(super) pkg: &'a Package,
    pub(super) data: &'a [u8],
}

impl<'a> Source<'a> {
    pub(super) fn field(&self, id: u32, name: &str, ty: &str) -> Option<PkgReader<'a>> {
        property(reader(self.pkg, self.data, self.entry(id)?)?, name, ty)
    }

    pub(super) fn entry(&self, id: u32) -> Option<&'a ExportEntry> {
        self.pkg.exports.get(id.checked_sub(1)? as usize)
    }

    pub(super) fn class(&self, id: u32, name: &str) -> bool {
        self.entry(id)
            .is_some_and(|entry| export_class_name(self.pkg, entry) == name)
    }

    pub(super) fn name(&self, id: u32, name: &str, ty: &str) -> Option<String> {
        read_fname_text(&mut self.field(id, name, ty)?, self.pkg).ok()
    }

    pub(super) fn flag(&self, id: u32, name: &str) -> Option<bool> {
        reader(self.pkg, self.data, self.entry(id)?).and_then(|mut r| {
            while let Some(tag) = props::read_tag(&mut r, self.pkg).ok()? {
                if tag.name == name && tag.is_type("BoolProperty") {
                    return props::read_bool_value(&tag).ok();
                }
                value(&mut r, &tag)?;
            }
            None
        })
    }

    fn boolean(&self, id: u32, name: &str) -> bool {
        self.flag(id, name).unwrap_or_default()
    }

    fn target(&self, id: u32, name: &str) -> Option<u32> {
        positive_ref(&mut self.field(id, name, "ObjectProperty")?)
    }

    fn motion(&self, id: u32, actor: u32) -> Option<Motion> {
        let world = match self.name(id, "MoveFrame", "ByteProperty").as_deref() {
            None | Some("IMF_World") => true, // Value zero, omitted on cooked world-space tracks.
            Some("IMF_RelativeToInitial") => false,
            _ => return None,
        };
        if self.boolean(id, "bUseQuatInterpolation")
            || self
                .field(id, "SubTracks", "ArrayProperty")
                .is_some_and(|mut r| r.read_i32().ok() != Some(0))
        {
            return None;
        }
        let keys = |field| {
            let r = self.field(id, field, "StructProperty")?;
            vector_keys(property(r, "Points", "ArrayProperty")?)
        };
        Some(Motion {
            actor,
            world,
            position: keys("PosTrack")?,
            rotation: keys("EulerTrack")?,
        })
    }

    fn material_track<Key>(&self, id: u32, target: u32, keys: Vec<Key>) -> Option<MaterialTrack<Key>> {
        if !self.class(target, "MaterialInstanceActor") {
            return None;
        }
        Some(MaterialTrack {
            instance: self.target(target, "MatInst")?,
            material_slot: 0, // Resolved after the map material slots are assigned.
            parameter: self.name(id, "ParamName", "NameProperty")?,
            keys,
        })
    }

    fn events(&self, track: u32, duration: f32) -> Option<Vec<Event>> {
        let mut r = self.field(track, "EventTrack", "ArrayProperty")?;
        let count = usize::try_from(r.read_i32().ok()?).ok()?;
        if count > r.remaining() / 8 {
            return None;
        }
        let forwards = self.flag(track, "bFireEventsWhenForwards").unwrap_or(true);
        let backwards = self.flag(track, "bFireEventsWhenBackwards").unwrap_or(true);
        let mut events = Vec::with_capacity(count);
        for _ in 0..count {
            let mut time = 0.0;
            let mut name = None;
            while let Some(tag) = props::read_tag(&mut r, self.pkg).ok()? {
                let mut field = value(&mut r, &tag)?;
                if tag.name == "Time" && tag.is_type("FloatProperty") {
                    time = field.read_f32().ok()?;
                } else if tag.name == "EventName" && tag.is_type("NameProperty") {
                    name = Some(read_fname_text(&mut field, self.pkg).ok()?);
                }
            }
            if time.is_finite() && time >= 0.0 && time <= duration {
                events.push(Event {
                    name: name?,
                    time,
                    forwards,
                    backwards,
                });
            }
        }
        Some(events)
    }

    fn particle_keys(&self, track: u32, duration: f32) -> Option<Vec<ParticleKey>> {
        let mut r = self.field(track, "ToggleTrack", "ArrayProperty")?;
        let count = usize::try_from(r.read_i32().ok()?).ok()?;
        if count == 0 || count > r.remaining() / 8 {
            return None;
        }
        let mut keys = Vec::with_capacity(count);
        for _ in 0..count {
            let mut time = 0.0;
            let mut action = "deactivate";
            while let Some(tag) = props::read_tag(&mut r, self.pkg).ok()? {
                let mut field = value(&mut r, &tag)?;
                match tag.name.as_str() {
                    "Time" if tag.is_type("FloatProperty") => time = field.read_f32().ok()?,
                    "ToggleAction" if tag.is_type("ByteProperty") => {
                        action = match props::read_enum_value(&mut field, self.pkg, &tag).ok()?.as_str() {
                            "ETTA_Off" => "deactivate",
                            "ETTA_On" => "activate",
                            "ETTA_Trigger" => "trigger",
                            _ => return None,
                        };
                    }
                    _ => {}
                }
            }
            if !time.is_finite() || !(0.0..=duration).contains(&time) {
                return None;
            }
            keys.push(ParticleKey { time, action });
        }
        Some(keys)
    }

    fn clip(
        &self,
        id: u32,
        mesh_actors: &HashSet<u32>,
        emitters: &HashSet<u32>,
    ) -> Option<Clip> {
        let vars = bindings(self.field(id, "VariableLinks", "ArrayProperty")?)?;
        let [data] = vars.get("Data")?.as_slice() else {
            return None;
        };
        let data = *data;
        if !self.class(data, "InterpData") {
            return None;
        }
        // Cooked UT3 packages omit the class default of five seconds.
        let duration = self
            .field(data, "InterpLength", "FloatProperty")
            .map_or(Some(5.0), |mut value| value.read_f32().ok())?;
        let play_rate = self
            .field(id, "PlayRate", "FloatProperty")
            .map_or(Some(1.0), |mut rate| rate.read_f32().ok())?;
        if !duration.is_finite() || duration <= 0.0 || !play_rate.is_finite() || play_rate <= 0.0 {
            return None;
        }
        let mut clip = Clip {
            id,
            title: self
                .field(id, "ObjComment", "StrProperty")
                .and_then(fstring)
                .unwrap_or_else(|| "Matinee".to_string()),
            duration,
            play_rate,
            looping: self.boolean(id, "bLooping"),
            events: Vec::new(),
            start_on_load: false,
            preview_delays: None,
            moves: Vec::new(),
            scales: Vec::new(),
            scalars: Vec::new(),
            vectors: Vec::new(),
            particle_toggles: Vec::new(),
            unsupported_tracks: 0,
        };
        for group in object_array(self.field(data, "InterpGroups", "ArrayProperty")?)? {
            let targets = self
                .name(group, "GroupName", "NameProperty")
                .and_then(|name| vars.get(&name))
                .into_iter()
                .flatten()
                .filter(|&&id| self.class(id, "SeqVar_Object"))
                .filter_map(|&id| self.target(id, "ObjValue"))
                .collect::<Vec<_>>();
            let Some(tracks) = self
                .field(group, "InterpTracks", "ArrayProperty")
                .and_then(object_array)
            else {
                clip.unsupported_tracks += 1;
                continue;
            };
            for track in tracks {
                if self.boolean(track, "bDisableTrack") {
                    continue;
                }
                if self.class(track, "InterpTrackEvent") {
                    if let Some(events) = self.events(track, duration) {
                        clip.events.extend(events);
                        continue;
                    }
                }
                let mesh_targets = targets
                    .iter()
                    .copied()
                    .filter(|id| mesh_actors.contains(id));
                let supported = match export_class_name(self.pkg, self.entry(track)?).as_str() {
                    "InterpTrackMove" => {
                        let decoded: Vec<_> = mesh_targets
                            .filter_map(|actor| self.motion(track, actor))
                            .collect();
                        let count = decoded.len();
                        clip.moves.extend(decoded);
                        count
                    }
                    "InterpTrackFloatMaterialParam" => {
                        let decoded: Vec<_> = targets
                            .iter()
                            .filter_map(|&actor| {
                                let keys = scalar_keys(self.field(track, "FloatTrack", "StructProperty")?)?;
                                self.material_track(track, actor, keys)
                            })
                            .collect();
                        let count = decoded.len();
                        clip.scalars.extend(decoded);
                        count
                    }
                    "InterpTrackVectorMaterialParam" => {
                        let decoded: Vec<_> = targets
                            .iter()
                            .filter_map(|&actor| {
                                let vector = self.field(track, "VectorTrack", "StructProperty")?;
                                let keys = vector_keys(property(vector, "Points", "ArrayProperty")?)?;
                                self.material_track(track, actor, keys)
                            })
                            .collect();
                        let count = decoded.len();
                        clip.vectors.extend(decoded);
                        count
                    }
                    "InterpTrackToggle" => {
                        if let Some(keys) = self.particle_keys(track, duration) {
                            let decoded: Vec<_> = targets
                                .iter()
                                .filter(|id| emitters.contains(id))
                                .map(|&actor| ParticleToggle {
                                    actor,
                                    keys: keys.clone(),
                                })
                                .collect();
                            let count = decoded.len();
                            clip.particle_toggles.extend(decoded);
                            count
                        } else {
                            0
                        }
                    }
                    "InterpTrackVectorProp"
                        if self.name(track, "PropertyName", "NameProperty").as_deref()
                            == Some("DrawScale3D") =>
                    {
                        let vector = self
                            .field(track, "VectorTrack", "StructProperty")
                            .and_then(|field| property(field, "Points", "ArrayProperty"));
                        if let Some(keys) = vector.and_then(vector_keys) {
                            let decoded: Vec<_> = mesh_targets
                                .map(|actor| Scale {
                                    actor,
                                    draw_scale: 1.0,
                                    keys: keys.clone(),
                                })
                                .collect();
                            let count = decoded.len();
                            clip.scales.extend(decoded);
                            count
                        } else {
                            0
                        }
                    }
                    _ => 0,
                };
                if supported > 0 && supported == targets.len() {
                    continue;
                }
                clip.unsupported_tracks += 1;
            }
        }
        clip.has_tracks()
            .then_some(clip)
    }
}

impl Clip {
    pub(crate) fn has_tracks(&self) -> bool {
        !self.moves.is_empty()
            || !self.scales.is_empty()
            || !self.scalars.is_empty()
            || !self.vectors.is_empty()
            || !self.events.is_empty()
            || !self.particle_toggles.is_empty()
    }
}

pub(crate) fn clips(
    pkg: &Package,
    data: &[u8],
    actors: &[IrMapActor],
    mesh_actors: HashSet<u32>,
) -> Vec<Clip> {
    if pkg.reverse_bytes || pkg.header.version != 512 || pkg.header.licensee_version != 0 {
        return Vec::new();
    }
    // A gameplay lift already has its own runtime controller.
    let mut mesh_actors = mesh_actors;
    for actor in actors.iter().filter(|actor| actor.lift_motion.is_some()) {
        mesh_actors.remove(&actor.id);
    }
    let source = Source { pkg, data };
    let emitters = actors
        .iter()
        .filter(|actor| actor.particle_system.is_some())
        .map(|actor| actor.id)
        .collect();
    let mut inbound = HashMap::<u32, Vec<(u32, i32)>>::new();
    let mut delays = HashMap::new();
    let mut clips = Vec::new();
    for (i, export) in pkg.exports.iter().enumerate() {
        let id = i as u32 + 1;
        if export.object_name.starts_with("Default__") {
            continue;
        }
        let class = export_class_name(pkg, export);
        if !class.starts_with("Seq") {
            continue;
        }
        if let Some(edges) = source
            .field(id, "OutputLinks", "ArrayProperty")
            .and_then(outputs)
        {
            for (target, pin) in edges {
                inbound.entry(target).or_default().push((id, pin));
            }
        }
        if class == "SeqAct_Delay" {
            if let Some(delay) = source
                .field(id, "Duration", "FloatProperty")
                .and_then(|mut field| field.read_f32().ok())
                .filter(|delay| delay.is_finite() && *delay > 0.0)
            {
                delays.insert(id, delay);
            }
        } else if class == "SeqAct_Interp" {
            clips.extend(source.clip(id, &mesh_actors, &emitters));
        }
    }
    for clip in &mut clips {
        if clip.unsupported_tracks != 0 {
            continue;
        }
        let Some(inputs) = inbound.get(&clip.id) else {
            continue;
        };
        match inputs.as_slice() {
            [(event, 0)] if source.class(*event, "SeqEvent_LevelStartup") => {
                clip.start_on_load = true;
            }
            [(a, 0), (b, 1)] | [(b, 1), (a, 0)] if !clip.looping => {
                if let (Some(&forward), Some(&reverse)) = (delays.get(a), delays.get(b)) {
                    if reverse >= clip.duration / clip.play_rate
                        && inbound
                            .get(b)
                            .is_some_and(|inputs| inputs.as_slice() == [(*a, 0)])
                    {
                        clip.preview_delays = Some([forward, reverse]);
                    }
                }
            }
            _ => {}
        }
    }
    clips
}
