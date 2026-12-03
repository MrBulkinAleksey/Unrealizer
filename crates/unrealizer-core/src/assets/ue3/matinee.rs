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
    id: u32,
    title: String,
    duration: f32,
    play_rate: f32,
    looping: bool,
    pub(crate) start_on_load: bool,
    pub(crate) preview_delays: Option<[f32; 2]>,
    pub(crate) moves: Vec<Motion>,
    pub(crate) scalars: Vec<Scalar>,
    pub(crate) unsupported_tracks: usize,
}

#[derive(Serialize)]
pub(crate) struct Motion {
    actor: u32,
    position: Vec<VectorKey>,
    rotation: Vec<VectorKey>,
}

#[derive(Serialize)]
pub(crate) struct Scalar {
    #[serde(skip)]
    pub instance: u32,
    pub material_slot: usize,
    pub parameter: String,
    keys: Vec<ScalarKey>,
}

#[derive(Serialize)]
struct VectorKey {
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

fn fstring(mut r: PkgReader<'_>) -> Option<String> {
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

fn bindings(mut r: PkgReader<'_>) -> Option<HashMap<String, u32>> {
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
                if let Some([id]) = object_array(field).as_deref() {
                    target = Some(*id);
                }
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

struct Source<'a> {
    pkg: &'a Package,
    data: &'a [u8],
}

impl<'a> Source<'a> {
    fn field(&self, id: u32, name: &str, ty: &str) -> Option<PkgReader<'a>> {
        property(reader(self.pkg, self.data, self.entry(id)?)?, name, ty)
    }

    fn entry(&self, id: u32) -> Option<&'a ExportEntry> {
        self.pkg.exports.get(id.checked_sub(1)? as usize)
    }

    fn class(&self, id: u32, name: &str) -> bool {
        self.entry(id)
            .is_some_and(|entry| export_class_name(self.pkg, entry) == name)
    }

    fn name(&self, id: u32, name: &str, ty: &str) -> Option<String> {
        read_fname_text(&mut self.field(id, name, ty)?, self.pkg).ok()
    }

    fn boolean(&self, id: u32, name: &str) -> bool {
        reader(self.pkg, self.data, self.entry(id).unwrap())
            .and_then(|mut r| {
                while let Some(tag) = props::read_tag(&mut r, self.pkg).ok()? {
                    if tag.name == name && tag.is_type("BoolProperty") {
                        return props::read_bool_value(&tag).ok();
                    }
                    value(&mut r, &tag)?;
                }
                None
            })
            .unwrap_or(false)
    }

    fn target(&self, id: u32, name: &str) -> Option<u32> {
        positive_ref(&mut self.field(id, name, "ObjectProperty")?)
    }

    fn motion(&self, id: u32, actor: u32) -> Option<Motion> {
        if self.name(id, "MoveFrame", "ByteProperty")?.as_str() != "IMF_RelativeToInitial"
            || self.boolean(id, "bUseQuatInterpolation")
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
            position: keys("PosTrack")?,
            rotation: keys("EulerTrack")?,
        })
    }

    fn scalar(&self, id: u32, target: u32) -> Option<Scalar> {
        if !self.class(target, "MaterialInstanceActor") {
            return None;
        }
        Some(Scalar {
            instance: self.target(target, "MatInst")?,
            material_slot: 0, // Resolved after the map material slots are assigned.
            parameter: self.name(id, "ParamName", "NameProperty")?,
            keys: scalar_keys(self.field(id, "FloatTrack", "StructProperty")?)?,
        })
    }

    fn clip(&self, id: u32, mesh_actors: &HashSet<u32>) -> Option<Clip> {
        let vars = bindings(self.field(id, "VariableLinks", "ArrayProperty")?)?;
        let data = *vars.get("Data")?;
        if !self.class(data, "InterpData") {
            return None;
        }
        let duration = self
            .field(data, "InterpLength", "FloatProperty")?
            .read_f32()
            .ok()?;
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
            start_on_load: false,
            preview_delays: None,
            moves: Vec::new(),
            scalars: Vec::new(),
            unsupported_tracks: 0,
        };
        for group in object_array(self.field(data, "InterpGroups", "ArrayProperty")?)? {
            let target = self
                .name(group, "GroupName", "NameProperty")
                .and_then(|name| vars.get(&name))
                .filter(|&&id| self.class(id, "SeqVar_Object"))
                .and_then(|&id| self.target(id, "ObjValue"));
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
                if let Some(actor) = target.filter(|id| mesh_actors.contains(id)) {
                    if self.class(track, "InterpTrackMove") {
                        if let Some(motion) = self.motion(track, actor) {
                            clip.moves.push(motion);
                            continue;
                        }
                    }
                }
                if self.class(track, "InterpTrackFloatMaterialParam") {
                    if let Some(scalar) = target.and_then(|id| self.scalar(track, id)) {
                        clip.scalars.push(scalar);
                        continue;
                    }
                }
                clip.unsupported_tracks += 1;
            }
        }
        (!clip.moves.is_empty() || !clip.scalars.is_empty()).then_some(clip)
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
            clips.extend(source.clip(id, &mesh_actors));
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
