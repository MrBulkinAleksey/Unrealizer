//! Resolve the supported two-stop vertical movers referenced by UE3 LiftCenters.

use std::collections::{HashMap, HashSet};

use crate::assets::common::{export_class_name, export_reader, read_fname_text, PkgReader};
use crate::ir::level::{IrLiftMotion, IrMapActor};
use crate::package::{ExportEntry, ObjectRef, Package};

use super::props;

pub(super) fn reader<'a>(
    pkg: &'a Package,
    data: &'a [u8],
    export: &ExportEntry,
) -> Option<PkgReader<'a>> {
    let mut r = export_reader(pkg, export, data).ok()?;
    super::level::skip_state_frame_ue3(&mut r, export).ok()?;
    Some(r)
}

pub(super) fn value<'a>(r: &mut PkgReader<'a>, tag: &props::PropTag) -> Option<PkgReader<'a>> {
    let size = if tag.is_type("BoolProperty") {
        0
    } else {
        usize::try_from(tag.size).ok()?
    };
    Some(PkgReader::new(r.read_bytes(size).ok()?, r.pkg()))
}

pub(super) fn property<'a>(mut r: PkgReader<'a>, name: &str, ty: &str) -> Option<PkgReader<'a>> {
    let pkg = r.pkg();
    while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
        let field = value(&mut r, &tag)?;
        if tag.name == name && tag.is_type(ty) {
            return Some(field);
        }
    }
    None
}

pub(super) fn positive_ref(r: &mut PkgReader<'_>) -> Option<u32> {
    let id = u32::try_from(r.read_i32().ok()?).ok()?;
    (id != 0 && id as usize <= r.pkg().exports.len()).then_some(id)
}

fn links(mut r: PkgReader<'_>) -> Option<Vec<u32>> {
    let pkg = r.pkg();
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    let mut refs = Vec::new();
    for _ in 0..count {
        while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            if tag.name == "LinkedVariables" && tag.is_type("ArrayProperty") {
                let count = usize::try_from(field.read_i32().ok()?).ok()?;
                if count != field.remaining() / 4 {
                    return None;
                }
                for _ in 0..count {
                    refs.push(positive_ref(&mut field)?);
                }
            }
        }
    }
    Some(refs)
}

#[derive(serde::Serialize)]
pub(crate) struct MaterialCurve {
    keys: Vec<ScalarKey>,
    duration: f32,
    start_delay: f32,
    reverse_delay: f32,
    play_rate: f32,
}

#[derive(serde::Serialize)]
pub(crate) struct ScalarKey {
    time: f32,
    value: f32,
    arrive: f32,
    leave: f32,
    mode: &'static str,
}

pub(super) fn interpolation(r: &mut PkgReader<'_>) -> Option<&'static str> {
    match read_fname_text(r, r.pkg()).ok()?.as_str() {
        "CIM_Linear" => Some("linear"),
        "CIM_Constant" => Some("constant"),
        "CIM_CurveAuto" | "CIM_CurveUser" | "CIM_CurveBreak" | "CIM_CurveAutoClamped" => {
            Some("cubic")
        }
        _ => None,
    }
}

pub(super) fn scalar_keys(r: PkgReader<'_>) -> Option<Vec<ScalarKey>> {
    let mut r = property(r, "Points", "ArrayProperty")?;
    let pkg = r.pkg();
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if !(2..=64).contains(&count) || count > r.remaining() / 8 {
        return None;
    }
    let mut keys = Vec::with_capacity(count);
    for _ in 0..count {
        let mut key = ScalarKey {
            time: 0.0,
            value: 0.0,
            arrive: 0.0,
            leave: 0.0,
            mode: "linear",
        };
        while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            match tag.name.as_str() {
                "InVal" if tag.is_type("FloatProperty") => key.time = field.read_f32().ok()?,
                "OutVal" if tag.is_type("FloatProperty") => key.value = field.read_f32().ok()?,
                "ArriveTangent" if tag.is_type("FloatProperty") => {
                    key.arrive = field.read_f32().ok()?
                }
                "LeaveTangent" if tag.is_type("FloatProperty") => {
                    key.leave = field.read_f32().ok()?
                }
                "InterpMode" if tag.is_type("ByteProperty") => {
                    key.mode = interpolation(&mut field)?;
                }
                _ => {}
            }
        }
        if ![key.time, key.value, key.arrive, key.leave]
            .iter()
            .all(|v| v.is_finite())
            || key.time < 0.0
            || keys
                .last()
                .is_some_and(|last: &ScalarKey| last.time >= key.time)
        {
            return None;
        }
        keys.push(key);
    }
    Some(keys)
}

pub(super) fn outputs(mut r: PkgReader<'_>) -> Option<Vec<(u32, i32)>> {
    let pkg = r.pkg();
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    let mut edges = Vec::new();
    for _ in 0..count {
        while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            if tag.name != "Links" || !tag.is_type("ArrayProperty") {
                continue;
            }
            let count = usize::try_from(field.read_i32().ok()?).ok()?;
            if count > field.remaining() / 8 {
                return None;
            }
            for _ in 0..count {
                let mut target = None;
                let mut input = 0;
                while let Some(tag) = props::read_tag(&mut field, pkg).ok()? {
                    let mut link = value(&mut field, &tag)?;
                    if tag.name == "LinkedOp" && tag.is_type("ObjectProperty") {
                        target = positive_ref(&mut link);
                    } else if tag.name == "InputLinkIdx" && tag.is_type("IntProperty") {
                        input = link.read_i32().ok()?;
                    }
                }
                if let Some(target) = target {
                    edges.push((target, input));
                }
            }
        }
    }
    Some(edges)
}

/// Read a scalar Matinee track bound to a concrete material instance. Retain the
/// delays around a directly linked Play and Reverse pair for preview playback.
pub(crate) fn material_curve(
    pkg: &Package,
    data: &[u8],
    instance: u32,
    parameter: &str,
) -> Option<MaterialCurve> {
    if pkg.reverse_bytes || pkg.header.version != 512 || pkg.header.licensee_version != 0 {
        return None;
    }
    tracing::trace!(instance, parameter, "Reading scalar material tracks");
    let field_ref = |export, name| {
        positive_ref(&mut property(
            reader(pkg, data, export)?,
            name,
            "ObjectProperty",
        )?)
    };
    let entry = |id: u32| pkg.exports.get(id.checked_sub(1)? as usize);
    let outer = |export: &ExportEntry| match export.outer {
        ObjectRef::Export(index) => Some(index + 1),
        _ => None,
    };
    let by_class = |class| {
        pkg.exports
            .iter()
            .enumerate()
            .filter(move |(_, export)| export_class_name(pkg, export) == class)
            .map(|(i, export)| (i as u32 + 1, export))
    };
    let mut matches = Vec::new();
    for (_, track) in by_class("InterpTrackFloatMaterialParam") {
        let mut name = property(reader(pkg, data, track)?, "ParamName", "NameProperty")?;
        if read_fname_text(&mut name, pkg).ok()? != parameter {
            continue;
        }
        let group = entry(outer(track)?)?;
        let data_id = outer(group)?;
        let mut group_name = property(reader(pkg, data, group)?, "GroupName", "NameProperty")?;
        let group_name = read_fname_text(&mut group_name, pkg).ok()?;
        for (action_id, action) in by_class("SeqAct_Interp") {
            let Some(mut links) = reader(pkg, data, action)
                .and_then(|r| property(r, "VariableLinks", "ArrayProperty"))
            else {
                continue;
            };
            let count = usize::try_from(links.read_i32().ok()?).ok()?;
            if count > links.remaining() / 8 {
                return None;
            }
            let mut action_data = false;
            let mut target_instance = false;
            for _ in 0..count {
                let mut description = None;
                let mut target = None;
                while let Some(tag) = props::read_tag(&mut links, pkg).ok()? {
                    let mut field = value(&mut links, &tag)?;
                    if tag.name == "LinkDesc" && tag.is_type("StrProperty") {
                        let size = field.remaining();
                        let bytes = field.read_bytes(size).ok()?;
                        description = crate::package::primitives::read_fstring_fixed(
                            &mut crate::binary::BinaryReader::new(bytes),
                        )
                        .ok();
                    } else if tag.name == "LinkedVariables"
                        && tag.is_type("ArrayProperty")
                        && field.read_i32().ok()? == 1
                    {
                        target = positive_ref(&mut field);
                    }
                }
                if let Some(target) = target {
                    action_data |= target == data_id;
                    if description.as_deref() == Some(group_name.as_str()) {
                        target_instance |= entry(target)
                            .and_then(|var| field_ref(var, "ObjValue"))
                            .and_then(entry)
                            .and_then(|actor| field_ref(actor, "MatInst"))
                            == Some(instance);
                    }
                }
            }
            tracing::trace!(
                instance,
                action_id,
                action_data,
                target_instance,
                "Matinee binding"
            );
            if !action_data || !target_instance {
                continue;
            }
            let duration = property(
                reader(pkg, data, entry(data_id)?)?,
                "InterpLength",
                "FloatProperty",
            )?
            .read_f32()
            .ok()?;
            let play_rate = property(reader(pkg, data, action)?, "PlayRate", "FloatProperty")
                .map_or(Some(1.0), |mut rate| rate.read_f32().ok())?;
            let keys = scalar_keys(property(
                reader(pkg, data, track)?,
                "FloatTrack",
                "StructProperty",
            )?)?;
            if !duration.is_finite()
                || duration <= 0.0
                || !play_rate.is_finite()
                || play_rate <= 0.0
            {
                return None;
            }
            tracing::trace!(instance, action_id, duration, "Read scalar keys");
            let action_delays: Vec<_> = by_class("SeqAct_Delay")
                .filter_map(|(id, export)| {
                    let fields = reader(pkg, data, export)?;
                    let delay = property(reader(pkg, data, export)?, "Duration", "FloatProperty")?
                        .read_f32()
                        .ok()?;
                    let edges = outputs(property(fields, "OutputLinks", "ArrayProperty")?)?;
                    (delay.is_finite() && delay > 0.0).then_some((id, delay, edges))
                })
                .collect();
            tracing::trace!(?action_delays, "Matinee delay links");
            let mut forward = action_delays
                .iter()
                .filter(|(_, _, targets)| targets.contains(&(action_id, 0)));
            let Some((_, start_delay, targets)) = forward.next() else {
                continue;
            };
            if forward.next().is_some() {
                continue;
            }
            let mut reverse = action_delays.iter().filter(|(id, _, edges)| {
                targets.contains(&(*id, 0)) && edges.contains(&(action_id, 1))
            });
            let Some((_, reverse_delay, _)) = reverse.next() else {
                continue;
            };
            if reverse.next().is_none() {
                matches.push(MaterialCurve {
                    keys,
                    duration,
                    start_delay: *start_delay,
                    reverse_delay: *reverse_delay,
                    play_rate,
                });
            }
        }
    }
    (matches.len() == 1).then(|| matches.remove(0))
}

fn points(r: PkgReader<'_>) -> Option<Vec<(f32, [f32; 3])>> {
    let mut r = property(r, "Points", "ArrayProperty")?;
    let pkg = r.pkg();
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    let mut points = Vec::new();
    for _ in 0..count {
        let mut time = 0.0;
        let mut point = [0.0; 3];
        while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            match (tag.name.as_str(), tag.size) {
                ("InVal", 4) if tag.is_type("FloatProperty") => time = field.read_f32().ok()?,
                ("OutVal", 12) if tag.is_type("StructProperty") => {
                    for component in &mut point {
                        *component = field.read_f32().ok()?;
                    }
                }
                _ => {}
            }
        }
        if !time.is_finite() || point.iter().any(|v| !v.is_finite()) {
            return None;
        }
        if time >= 0.0 {
            points.push((time, point));
        }
    }
    Some(points)
}

fn read_motion(pkg: &Package, data: &[u8], track: &ExportEntry) -> Option<IrLiftMotion> {
    let mut frame = property(reader(pkg, data, track)?, "MoveFrame", "ByteProperty")?;
    if read_fname_text(&mut frame, pkg).ok()? != "IMF_RelativeToInitial" {
        return None;
    }
    let position = points(property(
        reader(pkg, data, track)?,
        "PosTrack",
        "StructProperty",
    )?)?;
    let rotation = points(property(
        reader(pkg, data, track)?,
        "EulerTrack",
        "StructProperty",
    )?)?;
    let [(start, a), (end, b)] = position.as_slice() else {
        return None;
    };
    let height = b[2] - a[2];
    if *start != 0.0
        || *end <= 0.0
        || (a[0] - b[0]).abs() > 0.01
        || (a[1] - b[1]).abs() > 0.01
        || height <= 0.0
        || !height.is_finite()
        || rotation.iter().any(|(_, angles)| *angles != [0.0; 3])
    {
        return None;
    }
    Some(IrLiftMotion {
        displacement: [0.0, 0.0, height],
        duration: *end,
    })
}

pub(super) fn resolve(pkg: &Package, data: &[u8], actors: &mut [IrMapActor]) {
    // The tagged Kismet link and curve structures are verified on UT3 PC.
    if pkg.reverse_bytes || pkg.header.version != 512 || pkg.header.licensee_version != 0 {
        return;
    }
    let movers: HashSet<_> = actors
        .iter()
        .filter(|actor| actor.class.eq_ignore_ascii_case("LiftCenter"))
        .filter_map(|actor| actor.lift)
        .collect();
    if movers.is_empty() {
        return;
    }

    let mut objects = HashMap::new();
    let mut moves = HashMap::new();
    let mut actions = Vec::new();
    for (i, export) in pkg.exports.iter().enumerate() {
        if export.object_name.starts_with("Default__") {
            continue;
        }
        match export_class_name(pkg, export).as_str() {
            "SeqVar_Object" => {
                let id = reader(pkg, data, export)
                    .and_then(|r| property(r, "ObjValue", "ObjectProperty"))
                    .and_then(|mut r| positive_ref(&mut r));
                if let Some(id) = id.filter(|id| movers.contains(id)) {
                    objects.insert(i as u32 + 1, id);
                }
            }
            "SeqAct_Interp" => actions.push(export),
            "InterpTrackMove" => {
                let ObjectRef::Export(group_id) = export.outer else {
                    continue;
                };
                let Some(group) = pkg.exports.get(group_id as usize) else {
                    continue;
                };
                let ObjectRef::Export(parent) = group.outer else {
                    continue;
                };
                if export_class_name(pkg, group) == "InterpGroup" {
                    moves
                        .entry(parent + 1)
                        .or_insert_with(Vec::new)
                        .push(export);
                }
            }
            _ => {}
        }
    }

    let mut candidates = HashMap::<u32, Vec<Option<IrLiftMotion>>>::new();
    for action in actions {
        let Some(refs) = reader(pkg, data, action)
            .and_then(|r| property(r, "VariableLinks", "ArrayProperty"))
            .and_then(links)
        else {
            continue;
        };
        for mover in refs.iter().filter_map(|id| objects.get(id)) {
            let motion = match refs.as_slice() {
                [a, b] if objects.contains_key(a) != objects.contains_key(b) => {
                    let data_id = if objects.contains_key(a) { b } else { a };
                    let tracks = moves.get(data_id).map(Vec::as_slice);
                    match tracks {
                        Some([track])
                            if export_class_name(pkg, &pkg.exports[*data_id as usize - 1])
                                == "InterpData" =>
                        {
                            read_motion(pkg, data, track)
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            candidates.entry(*mover).or_default().push(motion);
        }
    }
    for actor in actors {
        if actor.class.eq_ignore_ascii_case("InterpActor")
            && actor.rotation[0] % 65536 == 0
            && actor.rotation[2] % 65536 == 0
        {
            if let Some([motion]) = candidates.get(&actor.id).map(Vec::as_slice) {
                actor.lift_motion = *motion;
            }
        }
    }
}
