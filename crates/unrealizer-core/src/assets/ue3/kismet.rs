//! Preserve the startup-driven subset of the UT3 Kismet execution graph.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::Serialize;

use crate::assets::common::{export_class_name, PkgReader};
use crate::package::Package;

use super::lifts::{positive_ref, value};
use super::matinee::{fstring, Clip, Source};
use super::props;

#[derive(Serialize)]
pub struct Graph {
    startup: Vec<u32>,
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
    inputs: Vec<Port>,
    outputs: Vec<Port>,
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

fn node(source: &Source<'_>, id: u32, class: &str, clips: &HashSet<u32>) -> Option<Node> {
    let flag = |name| source.flag(id, name).unwrap_or_default();
    let kind = match class {
        "SeqEvent_LevelStartup" if source.flag(id, "bEnabled").unwrap_or(true) => "startup",
        "SeqAct_Interp"
            if clips.contains(&id) && !flag("bForceStartPos") && !flag("bNoResetOnRewind") =>
        {
            "matinee"
        }
        "SeqAct_Delay" if !has_linked_variables(source, id)? => "delay",
        "SeqAct_Gate" => "gate",
        "SeqAct_RandomSwitch"
            if !flag("bAutoDisableLinks") && !has_linked_variables(source, id)? =>
        {
            "random_switch"
        }
        _ => return None,
    };
    let duration = if kind == "delay" {
        source
            .field(id, "Duration", "FloatProperty")?
            .read_f32()
            .ok()?
    } else {
        0.0
    };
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
        inputs: if kind == "startup" {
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
                    || (target.kind == "random_switch" && input.name != "In")
                {
                    return None;
                }
                queue.push(link.target);
            }
        }
    }
    seen.iter()
        .any(|id| nodes[id].kind == "matinee")
        .then_some(seen)
}

pub(crate) fn graph(pkg: &Package, data: &[u8], clips: &[Clip]) -> Option<Graph> {
    if clips.is_empty()
        || pkg.reverse_bytes
        || pkg.header.version != 512
        || pkg.header.licensee_version != 0
    {
        return None;
    }
    let source = Source { pkg, data };
    let clip_ids = clips.iter().map(|clip| clip.id).collect();
    let mut nodes = HashMap::new();
    let mut roots = Vec::new();
    for (i, export) in pkg.exports.iter().enumerate() {
        if export.object_name.starts_with("Default__") {
            continue;
        }
        let id = (i + 1) as u32;
        let class = export_class_name(pkg, export);
        if let Some(node) = node(&source, id, &class, &clip_ids) {
            if node.kind == "startup" {
                roots.push(id);
            }
            nodes.insert(id, node);
        }
    }
    let mut used = BTreeSet::new();
    roots.retain(|id| {
        reachable(&nodes, *id).is_some_and(|reachable| {
            used.extend(reachable);
            true
        })
    });
    (!roots.is_empty()).then(|| Graph {
        startup: roots,
        nodes: used
            .into_iter()
            .filter_map(|id| nodes.remove(&id))
            .collect(),
    })
}
