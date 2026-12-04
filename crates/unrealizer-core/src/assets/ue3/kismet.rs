//! Preserve supported UT3 Kismet graphs triggered by level lifecycle events.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::Serialize;

use crate::assets::common::{export_class_name, PkgReader};
use crate::package::Package;

use super::lifts::{positive_ref, value};
use super::matinee::{bindings, fstring, Clip, Source};
use super::props;

#[derive(Serialize)]
pub struct Graph {
    startup: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    level_reset: Vec<u32>,
    nodes: Vec<Node>,
}

#[derive(Clone, Serialize)]
struct Node {
    id: u32,
    kind: &'static str,
    duration: f32,
    initially_open: bool,
    auto_close_count: i32,
    rewind_on_play: bool,
    rewind_while_playing: bool,
    restart_delay: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    float_input: Option<FloatInput>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    float_targets: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    switch: Option<Switch>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    flare_targets: Vec<u32>,
    inputs: Vec<Port>,
    outputs: Vec<Port>,
}

#[derive(Clone, Serialize)]
struct FloatInput {
    variable: u32,
    min: f32,
    max: f32,
}

#[derive(Clone, Serialize)]
struct Switch {
    indices: Vec<i32>,
    increment: i32,
    looping: bool,
    disable_after_use: bool,
}

fn switch(source: &Source<'_>, id: u32) -> Option<Switch> {
    if has_linked_variables(source, id)? {
        return None;
    }
    let indices = if let Some(mut array) = source.field(id, "Indices", "ArrayProperty") {
        let count = usize::try_from(array.read_i32().ok()?).ok()?;
        if array.remaining() != count.checked_mul(4)? {
            return None;
        }
        (0..count).map(|_| array.read_i32().ok()).collect::<Option<_>>()?
    } else {
        vec![1]
    };
    Some(Switch {
        indices,
        increment: source.field(id, "IncrementAmount", "IntProperty")
            .map_or(Some(1), |mut field| field.read_i32().ok())?,
        looping: source.flag(id, "bLooping").unwrap_or(false),
        disable_after_use: source.flag(id, "bAutoDisableLinks").unwrap_or(false),
    })
}

fn float_property(source: &Source<'_>, id: u32, name: &str, default: f32) -> Option<f32> {
    let value = source.field(id, name, "FloatProperty")
        .map_or(Some(default), |mut field| field.read_f32().ok())?;
    value.is_finite().then_some(value)
}

fn float_input(source: &Source<'_>, id: u32) -> Option<FloatInput> {
    if source.class(id, "SeqVar_Float") {
        let value = float_property(source, id, "FloatValue", 0.0)?;
        return Some(FloatInput { variable: id, min: value, max: value });
    }
    if source.class(id, "SeqVar_RandomFloat") {
        let min = float_property(source, id, "Min", 0.0)?;
        let max = float_property(source, id, "Max", 1.0)?;
        return (min <= max).then_some(FloatInput { variable: 0, min, max });
    }
    None
}

#[derive(Clone, Default, Serialize)]
struct Port {
    name: String,
    disabled: bool,
    delay: f32,
    links: Vec<Link>,
}

#[derive(Clone, Serialize)]
struct Link {
    target: u32,
    input: usize,
}

fn links(mut r: PkgReader<'_>) -> Option<Vec<Link>> {
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    let pkg = r.pkg();
    let mut links = Vec::with_capacity(count);
    for _ in 0..count {
        let mut target = None;
        let mut input = 0;
        while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            if tag.name == "LinkedOp" && tag.is_type("ObjectProperty") {
                target = positive_ref(&mut field);
            } else if tag.name == "InputLinkIdx" && tag.is_type("IntProperty") {
                input = usize::try_from(field.read_i32().ok()?).ok()?;
            }
        }
        links.push(Link {
            target: target?,
            input,
        });
    }
    Some(links)
}

fn ports(mut r: PkgReader<'_>) -> Option<Vec<Port>> {
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    let pkg = r.pkg();
    let mut ports = Vec::with_capacity(count);
    for _ in 0..count {
        let mut port = Port::default();
        while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            match tag.name.as_str() {
                "LinkDesc" if tag.is_type("StrProperty") => port.name = fstring(field)?,
                "Links" if tag.is_type("ArrayProperty") => port.links = links(field)?,
                "bDisabled" if tag.is_type("BoolProperty") => {
                    port.disabled = props::read_bool_value(&tag).ok()?
                }
                "ActivateDelay" if tag.is_type("FloatProperty") => {
                    port.delay = field.read_f32().ok()?;
                }
                _ => {}
            }
        }
        if port.name.is_empty() || !port.delay.is_finite() || port.delay < 0.0 {
            return None;
        }
        ports.push(port);
    }
    Some(ports)
}

fn has_linked_variables(source: &Source<'_>, id: u32) -> Option<bool> {
    let Some(mut r) = source.field(id, "VariableLinks", "ArrayProperty") else {
        return Some(false);
    };
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    for _ in 0..count {
        while let Some(tag) = props::read_tag(&mut r, source.pkg).ok()? {
            let mut field = value(&mut r, &tag)?;
            if tag.name == "LinkedVariables"
                && tag.is_type("ArrayProperty")
                && field.read_i32().ok()? > 0
            {
                return Some(true);
            }
        }
    }
    Some(false)
}

fn object_array(mut r: PkgReader<'_>) -> Option<Vec<u32>> {
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if r.remaining() != count.checked_mul(4)? {
        return None;
    }
    (0..count).map(|_| positive_ref(&mut r)).collect()
}

fn flare_targets(source: &Source<'_>, id: u32, available: &HashSet<u32>) -> Option<Vec<u32>> {
    if available.is_empty() {
        return None;
    }
    if let Some(mut events) = source.field(id, "EventLinks", "ArrayProperty") {
        let count = usize::try_from(events.read_i32().ok()?).ok()?;
        if count > events.remaining() / 8 {
            return None;
        }
        for _ in 0..count {
            while let Some(tag) = props::read_tag(&mut events, source.pkg).ok()? {
                let field = value(&mut events, &tag)?;
                if tag.name == "LinkedEvents" && !object_array(field)?.is_empty() {
                    return None;
                }
            }
        }
    }

    let mut r = source.field(id, "VariableLinks", "ArrayProperty")?;
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 8 {
        return None;
    }
    let mut targets = BTreeSet::new();
    for _ in 0..count {
        let mut name = None;
        let mut variables = Vec::new();
        while let Some(tag) = props::read_tag(&mut r, source.pkg).ok()? {
            let field = value(&mut r, &tag)?;
            match tag.name.as_str() {
                "LinkDesc" if tag.is_type("StrProperty") => name = fstring(field),
                "LinkedVariables" if tag.is_type("ArrayProperty") => {
                    variables = object_array(field)?
                }
                _ => {}
            }
        }
        if variables.is_empty() {
            continue;
        }
        if name.as_deref() != Some("Target") {
            return None;
        }
        for var in variables {
            if source.class(var, "SeqVar_Object") {
                targets.insert(positive_ref(&mut source.field(
                    var,
                    "ObjValue",
                    "ObjectProperty",
                )?)?);
            } else if source.class(var, "SeqVar_ObjectList") {
                targets.extend(object_array(source.field(
                    var,
                    "ObjList",
                    "ArrayProperty",
                )?)?);
            } else {
                return None;
            }
        }
    }
    (!targets.is_empty() && targets.iter().all(|target| available.contains(target)))
        .then(|| targets.into_iter().collect())
}

fn node(
    source: &Source<'_>,
    id: u32,
    class: &str,
    clips: &HashSet<u32>,
    flares: &HashSet<u32>,
) -> Option<Node> {
    let flag = |name| source.flag(id, name).unwrap_or_default();
    let kind = match class {
        "SeqEvent_LevelStartup" | "SeqEvent_LevelLoaded"
            if source.flag(id, "bEnabled").unwrap_or(true) =>
        {
            "startup"
        }
        "SeqEvent_LevelReset" if source.flag(id, "bEnabled").unwrap_or(true) => "level_reset",
        "SeqAct_Interp"
            if clips.contains(&id) && !flag("bForceStartPos") && !flag("bNoResetOnRewind") =>
        {
            "matinee"
        }
        "SeqAct_Delay" => "delay",
        "SeqAct_SetFloat" => "set_float",
        "SeqAct_Switch" => "switch",
        "SeqAct_Gate" => "gate",
        "SeqAct_Toggle" => "toggle_flare",
        "SeqAct_ToggleHidden" => "hide_flare",
        "SeqAct_RandomSwitch"
            if !flag("bAutoDisableLinks") && !has_linked_variables(source, id)? =>
        {
            "random_switch"
        }
        _ => return None,
    };
    let mut float_read = None;
    let mut float_targets = Vec::new();
    let mut duration = 0.0;
    if matches!(kind, "delay" | "set_float") {
        let mut variables = source
            .field(id, "VariableLinks", "ArrayProperty")
            .map_or_else(|| Some(HashMap::new()), bindings)?;
        if kind == "delay" {
            duration = float_property(source, id, "Duration", 1.0)?;
            if let Some(ids) = variables.remove("Duration") {
                let [variable] = ids[..] else { return None };
                float_read = Some(float_input(source, variable)?);
            }
        } else {
            float_targets = variables.remove("Target")?;
            if !float_targets.iter().all(|id| source.class(*id, "SeqVar_Float")) {
                return None;
            }
            let ids = variables.remove("Value")?;
            let [variable] = ids[..] else { return None };
            float_read = Some(float_input(source, variable)?);
        }
        if !variables.is_empty() {
            return None;
        }
    }
    if !duration.is_finite() || duration < 0.0 {
        return None;
    }
    Some(Node {
        id,
        kind,
        duration,
        initially_open: source.flag(id, "bOpen").unwrap_or(true),
        auto_close_count: source
            .field(id, "AutoCloseCount", "IntProperty")
            .map_or(Some(0), |mut v| v.read_i32().ok())?,
        rewind_on_play: flag("bRewindOnPlay"),
        rewind_while_playing: flag("bRewindIfAlreadyPlaying"),
        restart_delay: flag("bStartWillRestart"),
        float_input: float_read,
        float_targets,
        switch: if kind == "switch" { Some(switch(source, id)?) } else { None },
        flare_targets: if matches!(kind, "toggle_flare" | "hide_flare") {
            flare_targets(source, id, flares)?
        } else {
            Vec::new()
        },
        inputs: if matches!(kind, "startup" | "level_reset") {
            Vec::new()
        } else {
            ports(source.field(id, "InputLinks", "ArrayProperty")?)?
        },
        outputs: ports(source.field(id, "OutputLinks", "ArrayProperty")?)?,
    })
}

fn reachable(nodes: &HashMap<u32, Node>, root: u32) -> Option<BTreeSet<u32>> {
    let mut seen = BTreeSet::new();
    let mut queue = vec![root];
    while let Some(id) = queue.pop() {
        if !seen.insert(id) {
            continue;
        }
        let node = nodes.get(&id)?;
        for port in node.outputs.iter().filter(|port| !port.disabled) {
            for link in &port.links {
                let target = nodes.get(&link.target)?;
                let input = target.inputs.get(link.input)?;
                if input.disabled {
                    continue;
                }
                if (target.kind == "delay" && input.name != "Start")
                    || (matches!(target.kind, "random_switch" | "switch" | "set_float") && input.name != "In")
                    || (target.kind == "toggle_flare"
                        && !matches!(input.name.as_str(), "Turn On" | "Turn Off" | "Toggle"))
                    || (target.kind == "hide_flare"
                        && !matches!(input.name.as_str(), "Hide" | "UnHide" | "Toggle"))
                {
                    return None;
                }
                queue.push(link.target);
            }
        }
    }
    seen.iter()
        .any(|id| matches!(nodes[id].kind, "matinee" | "toggle_flare" | "hide_flare"))
        .then_some(seen)
}

pub(crate) fn graph(
    pkg: &Package,
    data: &[u8],
    clips: &[Clip],
    flares: &HashSet<u32>,
) -> Option<Graph> {
    if (clips.is_empty() && flares.is_empty())
        || pkg.reverse_bytes
        || pkg.header.version != 512
        || pkg.header.licensee_version != 0
    {
        return None;
    }
    let source = Source { pkg, data };
    let clip_ids = clips.iter().map(|clip| clip.id).collect();
    let mut nodes = HashMap::new();
    let mut startup = Vec::new();
    let mut level_reset = Vec::new();
    for (i, export) in pkg.exports.iter().enumerate() {
        if export.object_name.starts_with("Default__") {
            continue;
        }
        let id = (i + 1) as u32;
        let class = export_class_name(pkg, export);
        if let Some(node) = node(&source, id, &class, &clip_ids, flares) {
            match node.kind {
                "startup" => startup.push(id),
                "level_reset" => level_reset.push(id),
                _ => {}
            }
            nodes.insert(id, node);
        }
    }
    let mut used = BTreeSet::new();
    for roots in [&mut startup, &mut level_reset] {
        roots.retain(|id| {
            reachable(&nodes, *id).is_some_and(|reachable| {
                used.extend(reachable);
                true
            })
        });
    }
    (!used.is_empty()).then(|| Graph {
        startup,
        level_reset,
        nodes: used
            .into_iter()
            .filter_map(|id| nodes.remove(&id))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::{fixtures::minimal_ue3_package, NameTableEntry, ObjectRef};

    #[test]
    fn imports_startup_flare_toggle_and_resolves_object_lists_without_matinee() {
        let mut pkg = Package::parse(&minimal_ue3_package(
            512,
            "SeqEvent_LevelStartup",
            "Fixture",
        ))
        .unwrap();
        let names = [
            "None",
            "OutputLinks",
            "ArrayProperty",
            "Links",
            "LinkedOp",
            "ObjectProperty",
            "LinkDesc",
            "StrProperty",
            "InputLinks",
            "VariableLinks",
            "LinkedVariables",
            "ObjValue",
            "ObjList",
        ];
        pkg.names = names
            .iter()
            .map(|name| NameTableEntry {
                name: (*name).into(),
                ..Default::default()
            })
            .collect();

        let word = |n: i32| n.to_le_bytes().to_vec();
        let fname = |name| {
            [
                word(names.iter().position(|v| *v == name).unwrap() as i32),
                word(0),
            ]
            .concat()
        };
        let tag = |name, ty, bytes: Vec<u8>| {
            [
                fname(name),
                fname(ty),
                word(bytes.len() as i32),
                word(0),
                bytes,
            ]
            .concat()
        };
        let string = |v: &str| [word(v.len() as i32 + 1), v.as_bytes().to_vec(), vec![0]].concat();
        let array = |values: Vec<Vec<u8>>| [word(values.len() as i32), values.concat()].concat();
        let port = |name, body| {
            [
                tag("LinkDesc", "StrProperty", string(name)),
                body,
                fname("None"),
            ]
            .concat()
        };
        let object = |fields: Vec<Vec<u8>>| [word(0), fields.concat(), fname("None")].concat();

        let links = array(vec![[
            tag("LinkedOp", "ObjectProperty", word(2)),
            fname("None"),
        ]
        .concat()]);
        let startup = object(vec![tag(
            "OutputLinks",
            "ArrayProperty",
            array(vec![port("Out", tag("Links", "ArrayProperty", links))]),
        )]);
        let toggle = object(vec![
            tag(
                "InputLinks",
                "ArrayProperty",
                array(vec![port("Turn Off", Vec::new())]),
            ),
            tag(
                "OutputLinks",
                "ArrayProperty",
                array(vec![port("Out", Vec::new())]),
            ),
            tag(
                "VariableLinks",
                "ArrayProperty",
                array(vec![port(
                    "Target",
                    tag(
                        "LinkedVariables",
                        "ArrayProperty",
                        array(vec![word(3), word(4)]),
                    ),
                )]),
            ),
        ]);
        let one = object(vec![tag("ObjValue", "ObjectProperty", word(5))]);
        let list = object(vec![tag(
            "ObjList",
            "ArrayProperty",
            array(vec![word(5), word(6)]),
        )]);
        let contents = [
            ("SeqEvent_LevelStartup", startup),
            ("SeqAct_Toggle", toggle),
            ("SeqVar_Object", one),
            ("SeqVar_ObjectList", list),
            ("LensFlareSource", object(Vec::new())),
            ("LensFlareSource", object(Vec::new())),
        ];
        let base = pkg.exports[0].clone();
        let import = pkg.imports[0].clone();
        pkg.exports.clear();
        pkg.imports.clear();
        let mut data = Vec::new();
        for (index, (class, bytes)) in contents.into_iter().enumerate() {
            let mut reference = import.clone();
            reference.object_name = class.into();
            pkg.imports.push(reference);
            let mut export = base.clone();
            export.class = ObjectRef::Import(index as u32);
            export.serial_offset = data.len() as i64;
            export.serial_size = bytes.len() as i64;
            pkg.exports.push(export);
            data.extend(bytes);
        }

        let graph = graph(&pkg, &data, &[], &HashSet::from([5, 6])).unwrap();
        assert_eq!(graph.startup, [1]);
        assert_eq!(graph.nodes[1].kind, "toggle_flare");
        assert_eq!(graph.nodes[1].flare_targets, [5, 6]);
        assert!(super::graph(&pkg, &data, &[], &HashSet::from([5])).is_none());
    }
}
