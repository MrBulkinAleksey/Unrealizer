//! Resolve the supported two-stop vertical movers referenced by UE3 LiftCenters.

use std::collections::{HashMap, HashSet};

use crate::assets::common::{export_class_name, export_reader, read_fname_text, PkgReader};
use crate::ir::level::{IrLiftMotion, IrMapActor};
use crate::package::{ExportEntry, ObjectRef, Package};

use super::props;

fn reader<'a>(pkg: &'a Package, data: &'a [u8], export: &ExportEntry) -> Option<PkgReader<'a>> {
    let mut r = export_reader(pkg, export, data).ok()?;
    props::skip_net_index(&mut r).ok()?;
    Some(r)
}

fn value<'a>(r: &mut PkgReader<'a>, tag: &props::PropTag) -> Option<PkgReader<'a>> {
    let size = if tag.is_type("BoolProperty") {
        0
    } else {
        usize::try_from(tag.size).ok()?
    };
    Some(PkgReader::new(r.read_bytes(size).ok()?, r.pkg()))
}

fn property<'a>(mut r: PkgReader<'a>, name: &str, ty: &str) -> Option<PkgReader<'a>> {
    let pkg = r.pkg();
    while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
        let field = value(&mut r, &tag)?;
        if tag.name == name && tag.is_type(ty) {
            return Some(field);
        }
    }
    None
}

fn positive_ref(r: &mut PkgReader<'_>) -> Option<u32> {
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
