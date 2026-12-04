//! UE1/UE2 level (map) reading: the `Level` export's actor list, its world
//! `Model` (BSP) and each actor's transform properties.
//!
//! Layout: SurrealEngine `ULevelBase::Load`, `ULevel::Load`, `UModel::Load`
//! (both UE1 <= 61 separate `Vectors`/`BspNodes`/`BspSurfs`/`Verts` objects
//! and UE1 > 61 / UE2 inline arrays). The BSP is drawn the way the engine
//! draws it: one convex polygon per BSP node,
//! `Points[Verts[iVertPool + i].pVertex]`, mapped by its surface (`FBspSurf`).

use crate::assets::common::{
    ensure_count, export_class_name, export_reader, read_fbox, read_fsphere,
    read_property_list_ue12, skip_state_frame, PkgReader, Ue12Property,
};
use crate::error::{ParseError, Result};
use crate::ir::{IrActor, IrBspPoly, IrLevel, IrLight, IrLightKind};
use crate::package::{EngineGeneration, ExportEntry, ObjectRef, Package};

/// Default properties of an actor class, root class first, each tagged with
/// the package whose tables its object references index (`None` for the
/// level's own package).
pub type ClassDefaults = Vec<(Option<String>, Ue12Property)>;

/// Read the package's `Level` export (UE1 or UE2), ignoring class
/// defaults: actors carry only the properties set on the instance.
pub fn read_level(pkg: &Package, data: &[u8]) -> Result<IrLevel> {
    read_level_with_defaults(pkg, data, &mut |_| Vec::new())
}

/// Like [`read_level`], with each actor's class defaults (from
/// `defaults(class ref)`) applied before its instance properties.
pub fn read_level_with_defaults(
    pkg: &Package,
    data: &[u8],
    defaults: &mut dyn FnMut(ObjectRef) -> ClassDefaults,
) -> Result<IrLevel> {
    if !matches!(
        pkg.header.generation,
        EngineGeneration::Ue1 | EngineGeneration::Ue2
    ) {
        return Err(ParseError::NotImplemented {
            offset: 0,
            message: format!(
                "map conversion is implemented for UE1/UE2 levels; this package is {}",
                pkg.header.generation
            ),
        });
    }
    let level_export = pkg
        .exports
        .iter()
        .find(|e| export_class_name(pkg, e).eq_ignore_ascii_case("Level"))
        .ok_or_else(|| ParseError::InvalidData {
            offset: 0,
            message: "no Level export in package".into(),
        })?;

    let mut r = export_reader(pkg, level_export, data)?;
    skip_state_frame(&mut r, level_export)?;
    let _props = read_property_list_ue12(&mut r, pkg)?;

    // ULevelBase: TTransArray<AActor*> (i32 count, i32 max), URL, then ULevel.
    let count = ensure_count(r.read_i32()?, "actors")?;
    let _max = r.read_i32()?;
    let mut actor_refs = Vec::with_capacity(count.min(65_536));
    for _ in 0..count {
        actor_refs.push(ObjectRef::from_raw(r.read_compact_index()?));
    }
    for _ in 0..4 {
        r.read_fstring()?; // Protocol, Host, Map, Portal
    }
    let options = ensure_count(r.read_compact_index()?, "url options")?;
    for _ in 0..options {
        r.read_fstring()?;
    }
    let _port = r.read_i32()?;
    let _valid = r.read_i32()?;
    let model = ObjectRef::from_raw(r.read_compact_index()?);

    let mut level = IrLevel {
        name: level_export.object_name.clone(),
        ..Default::default()
    };
    if let ObjectRef::Export(i) = model {
        let export = pkg
            .exports
            .get(i as usize)
            .ok_or(ParseError::IndexOutOfRange {
                offset: 0,
                index: i as i64,
                len: pkg.exports.len(),
            })?;
        level.bsp = read_model_polys(pkg, export, data)?;
    }
    for actor in actor_refs {
        if let ObjectRef::Export(i) = actor {
            let Some(export) = pkg.exports.get(i as usize) else {
                continue;
            };
            // An actor that fails to parse is skipped rather than failing the
            // whole map; callers see it missing from `actors`.
            let defs = defaults(export.class);
            if let Ok((a, light)) = read_actor_with_light(pkg, export, data, defs) {
                if let Some(l) = light {
                    level.lights.push(l);
                }
                level.actors.push(a);
            }
        }
    }
    Ok(level)
}

/// Read one actor's class, name and transform/visual properties: its class
/// `defaults` (root class first) and then the instance's own properties.
pub fn read_actor(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    defaults: ClassDefaults,
) -> Result<IrActor> {
    read_actor_with_light(pkg, export, data, defaults).map(|(a, _)| a)
}

fn read_actor_with_light(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    defaults: ClassDefaults,
) -> Result<(IrActor, Option<IrLight>)> {
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame(&mut r, export)?;
    let props = read_property_list_ue12(&mut r, pkg)?;
    let class = export_class_name(pkg, export);
    let mut a = IrActor::new(export.object_name.clone(), class.clone());

    for (package, p) in &defaults {
        apply_actor_prop(&mut a, package.as_deref(), p);
    }
    for p in &props {
        apply_actor_prop(&mut a, None, p);
    }
    let light = extract_light(&class, &a, &defaults, &props);
    Ok((a, light))
}

fn prop_float_or_byte(p: &Ue12Property) -> Option<f32> {
    const PROP_FLOAT: u8 = 4;
    if p.type_id == PROP_FLOAT || p.value.len() >= 4 {
        p.as_f32()
    } else {
        p.as_u8().map(f32::from)
    }
}

fn is_light_class(class: &str) -> bool {
    matches!(
        class.to_ascii_lowercase().as_str(),
        "light"
            | "sunlight"
            | "spotlight"
            | "triggerlight"
            | "dynamiclight"
            | "coronalight"
            | "effect_dynamiclight"
    )
}

fn extract_light(
    class: &str,
    actor: &IrActor,
    defaults: &[(Option<String>, Ue12Property)],
    props: &[Ue12Property],
) -> Option<IrLight> {
    let mut light_type: Option<u8> = None;
    let mut light_effect: u8 = if class.eq_ignore_ascii_case("Sunlight") {
        19 // ELightEffect.LE_Sunlight
    } else if class.eq_ignore_ascii_case("Spotlight") {
        12 // ELightEffect.LE_Spotlight
    } else {
        0
    };
    let mut hue: u8 = 0;
    let mut saturation: u8 = 255;
    let mut brightness: f32 = 64.0;
    let mut radius: f32 = 64.0;
    let mut cone: u8 = 128;

    for (_, p) in defaults.iter() {
        apply_light_prop(
            p,
            &mut light_type,
            &mut light_effect,
            &mut hue,
            &mut saturation,
            &mut brightness,
            &mut radius,
            &mut cone,
        );
    }
    for p in props {
        apply_light_prop(
            p,
            &mut light_type,
            &mut light_effect,
            &mut hue,
            &mut saturation,
            &mut brightness,
            &mut radius,
            &mut cone,
        );
    }
    let is_light = match light_type {
        Some(0) => false,
        Some(_) => true,
        None => is_light_class(class),
    };
    if !is_light || brightness <= 0.0 {
        return None;
    }
    let kind = match light_effect {
        19 | 21 => IrLightKind::Directional, // LE_Sunlight / UC2 LE_Directional
        8 | 12 => IrLightKind::Spot,         // LE_StaticSpot / LE_Spotlight
        _ => IrLightKind::Point,
    };
    let (world_radius, inner_cone_deg, outer_cone_deg) = match kind {
        IrLightKind::Point => (radius * 25.0, 0.0, 0.0),
        IrLightKind::Spot => {
            let outer = (cone as f32 / 255.0 * 90.0).clamp(5.0, 89.0);
            (radius * 25.0, outer * 0.6, outer)
        }
        IrLightKind::Directional | IrLightKind::Sky => (0.0, 0.0, 0.0),
    };
    Some(IrLight {
        rendering: Default::default(),
        attachment: None,
        name: actor.name.clone(),
        class: class.to_string(),
        kind,
        location: actor.location,
        rotation: actor.rotation,
        color: crate::ir::math::ue_light_hsv_to_rgb(hue, saturation),
        intensity: (brightness / 64.0).max(0.0),
        radius: world_radius,
        inner_cone_deg,
        outer_cone_deg,
        lower_color: None,
        lower_brightness: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_light_prop(
    p: &Ue12Property,
    light_type: &mut Option<u8>,
    light_effect: &mut u8,
    hue: &mut u8,
    saturation: &mut u8,
    brightness: &mut f32,
    radius: &mut f32,
    cone: &mut u8,
) {
    match p.name.as_str() {
        "LightType" => *light_type = p.as_u8().or(*light_type),
        "LightEffect" => *light_effect = p.as_u8().unwrap_or(*light_effect),
        "LightHue" => *hue = p.as_u8().unwrap_or(*hue),
        "LightSaturation" => *saturation = p.as_u8().unwrap_or(*saturation),
        "LightBrightness" => *brightness = prop_float_or_byte(p).unwrap_or(*brightness),
        "LightRadius" => *radius = prop_float_or_byte(p).unwrap_or(*radius),
        "LightCone" => *cone = p.as_u8().unwrap_or(*cone),
        _ => {}
    }
}

/// Apply one actor property; external-package references keep their package tag.
fn apply_actor_prop(a: &mut IrActor, package: Option<&str>, p: &Ue12Property) {
    let local = package.is_none();
    match p.name.as_str() {
        "Location" => a.location = p.as_vec3().unwrap_or(a.location),
        "Rotation" => a.rotation = p.as_rotator().unwrap_or(a.rotation),
        "DrawScale" => a.draw_scale = p.as_f32().unwrap_or(a.draw_scale),
        "DrawScale3D" => a.draw_scale3d = p.as_vec3().unwrap_or(a.draw_scale3d),
        "Mesh" => {
            a.mesh = p.as_object().filter(|o| !o.is_null());
            a.mesh_package = package.map(str::to_string);
        }
        "Brush" if local => a.brush = p.as_object().filter(|o| !o.is_null()),
        "PrePivot" => a.pre_pivot = p.as_vec3().unwrap_or(a.pre_pivot),
        "StaticMesh" => {
            a.static_mesh = p.as_object().filter(|o| !o.is_null());
            a.static_mesh_package = package.map(str::to_string);
        }
        "Skin" => {
            a.skin = p.as_object().filter(|o| !o.is_null());
            a.skin_package = a.skin.and(package).map(str::to_string);
        }
        "Skins" => {
            const PROP_ARRAY: u8 = 9;
            let items = object_array(p);
            if p.type_id == PROP_ARRAY {
                a.skins = items;
                a.skin_packages.clear();
                if let Some(pkg_name) = package {
                    for &(slot, _) in &a.skins {
                        a.skin_packages.insert(slot, pkg_name.to_string());
                    }
                }
                if let Some((_, o)) = a.skins.iter().find(|(i, _)| *i == 0) {
                    a.skin = Some(*o);
                    a.skin_package = a.skin_packages.get(&0).cloned();
                } else {
                    a.skin = None;
                    a.skin_package = None;
                }
            } else {
                a.skins.retain(|(i, _)| *i != p.array_index);
                if let Some(&(_, o)) = items.first() {
                    a.skins.push((p.array_index, o));
                    if let Some(pkg_name) = package {
                        a.skin_packages.insert(p.array_index, pkg_name.to_string());
                    } else {
                        a.skin_packages.remove(&p.array_index);
                    }
                } else {
                    a.skin_packages.remove(&p.array_index);
                }
                if p.array_index == 0 {
                    a.skin = a.skins.iter().find(|(i, _)| *i == 0).map(|(_, o)| *o);
                    a.skin_package = a.skin_packages.get(&0).cloned();
                }
            }
        }
        "MultiSkins" => {
            a.skins.retain(|(i, _)| *i != p.array_index);
            if let Some(o) = p.as_object().filter(|o| !o.is_null()) {
                a.skins.push((p.array_index, o));
                if let Some(pkg_name) = package {
                    a.skin_packages.insert(p.array_index, pkg_name.to_string());
                } else {
                    a.skin_packages.remove(&p.array_index);
                }
            } else {
                a.skin_packages.remove(&p.array_index);
            }
        }
        "DrawType" => a.draw_type = p.as_u8(),
        "bHidden" => a.hidden = p.bool_value,
        _ => {}
    }
}

/// The non-null entries of an object property as `(slot, object)`: a UE2
/// dynamic array (type 9: count, then object references) or one
/// static-array element.
fn object_array(p: &Ue12Property) -> Vec<(u32, ObjectRef)> {
    const PROP_ARRAY: u8 = 9;
    if p.type_id != PROP_ARRAY {
        return p
            .as_object()
            .filter(|o| !o.is_null())
            .map(|o| vec![(p.array_index, o)])
            .unwrap_or_default();
    }
    let mut r = crate::binary::BinaryReader::new(&p.value);
    let read = |r: &mut crate::binary::BinaryReader| {
        if p.int32_indices {
            r.read_i32().ok()
        } else {
            crate::package::compact_index::read_compact_index(r).ok()
        }
    };
    let Some(count) = read(&mut r) else {
        return Vec::new();
    };
    (0..count.clamp(0, 64) as u32)
        .map_while(|i| read(&mut r).map(|raw| (i, ObjectRef::from_raw(raw))))
        .filter(|(_, o)| !o.is_null())
        .collect()
}

/// Read a UE1 `Class` export's default properties.
///
/// `UClass::Serialize` ends with the class defaults as a tagged property
/// list, but reaching it from the front means walking compiled bytecode.
/// Instead this searches from the back: a start offset `x` is accepted when
/// a property list parses from `x` to exactly the end of the export *and*
/// the bytes before `x` parse as the fixed UClass tail that precedes the
/// defaults (UE1 `UClass::Serialize`, SurrealEngine `UClass::Load`):
///
/// ```text
/// ClassFlags u32, ClassGuid 16 bytes,
/// Dependencies: count, { Class (object), Deep u32 (0 or 1), ScriptTextCRC u32 },
/// PackageImports: count, { FName },
/// ClassWithin (object, version >= 62), ClassConfigName (FName)
/// ```
pub fn read_class_defaults(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Option<Vec<Ue12Property>> {
    // The tail check below is the UE1/UE2 `UClass` layout.
    if !matches!(
        pkg.header.generation,
        EngineGeneration::Ue1 | EngineGeneration::Ue2
    ) {
        return None;
    }
    let start = export.serial_offset.max(0) as usize;
    let end = start.checked_add(export.serial_size.max(0) as usize)?;
    let bytes = data.get(start..end)?;
    let lowest = bytes.len().saturating_sub(64 * 1024);
    for x in (lowest..bytes.len()).rev() {
        let mut r = PkgReader::new(&bytes[x..], pkg);
        let Ok(props) = read_property_list_ue12(&mut r, pkg) else {
            continue;
        };
        if r.pos() as usize + x != bytes.len() {
            continue;
        }
        if class_tail_ends_at(pkg, bytes, x) {
            return Some(props);
        }
    }
    None
}

/// Whether some offset before `x` parses as the UClass fields that precede
/// the defaults and ends exactly at `x`.
fn class_tail_ends_at(pkg: &Package, bytes: &[u8], x: usize) -> bool {
    let valid_object = |v: i32| match ObjectRef::from_raw(v) {
        ObjectRef::Null => true,
        ObjectRef::Import(i) => (i as usize) < pkg.imports.len(),
        ObjectRef::Export(i) => (i as usize) < pkg.exports.len(),
    };
    let valid_name = |v: i32| v >= 0 && (v as usize) < pkg.names.len();
    let lowest = x.saturating_sub(4096);
    'candidate: for y in (lowest..x.saturating_sub(20)).rev() {
        let mut r = PkgReader::new(&bytes[y..x], pkg);
        if r.skip(4 + 16).is_err() {
            continue;
        }
        let Ok(deps) = r.read_compact_index() else {
            continue;
        };
        if !(1..=512).contains(&deps) {
            continue;
        }
        for _ in 0..deps {
            let Ok(class) = r.read_compact_index() else {
                continue 'candidate;
            };
            let Ok(deep) = r.read_u32() else {
                continue 'candidate;
            };
            if r.read_u32().is_err() || !valid_object(class) || class == 0 || deep > 1 {
                continue 'candidate;
            }
        }
        let Ok(imports) = r.read_compact_index() else {
            continue;
        };
        if !(0..=512).contains(&imports) {
            continue;
        }
        for _ in 0..imports {
            match r.read_compact_index() {
                Ok(n) if valid_name(n) => {}
                _ => continue 'candidate,
            }
        }
        if r.version >= 62 {
            match r.read_compact_index() {
                Ok(w) if valid_object(w) => {}
                _ => continue,
            }
        }
        match r.read_compact_index() {
            Ok(n) if valid_name(n) => {}
            _ => continue,
        }
        if y + r.pos() as usize == x {
            return true;
        }
        // UE2 appends FName arrays (HideCategories, ...) after the config
        // name; accept up to two of them.
        if pkg.header.generation == EngineGeneration::Ue2 {
            for _ in 0..2 {
                let Ok(count) = r.read_compact_index() else {
                    continue 'candidate;
                };
                if !(0..=256).contains(&count) {
                    continue 'candidate;
                }
                for _ in 0..count {
                    match r.read_compact_index() {
                        Ok(n) if valid_name(n) => {}
                        _ => continue 'candidate,
                    }
                }
                if y + r.pos() as usize == x {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) struct BspNode {
    pub(crate) i_vert_pool: i32,
    pub(crate) i_surf: i32,
    pub(crate) num_vertices: u8,
}

pub(crate) struct BspSurf {
    pub(crate) texture: ObjectRef,
    pub(crate) poly_flags: u32,
    pub(crate) p_base: i32,
    pub(crate) v_normal: i32,
    pub(crate) v_texture_u: i32,
    pub(crate) v_texture_v: i32,
    pub(crate) pan_u: i16,
    pub(crate) pan_v: i16,
}

/// Read a UE1 (all versions) or UE2 `UModel` and return its node polygons.
pub fn read_model_polys(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<Vec<IrBspPoly>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame(&mut r, export)?;
    let _props = read_property_list_ue12(&mut r, pkg)?;
    // UPrimitive
    let _bbox = read_fbox(&mut r)?;
    let _sphere = read_fsphere(&mut r)?;

    if pkg.header.generation == EngineGeneration::Ue1 && pkg.header.version <= 61 {
        return read_legacy_model_polys(pkg, &mut r, data);
    }

    let vectors = read_vector_array(&mut r)?;
    let points = read_vector_array(&mut r)?;

    let ue2 = pkg.header.generation == EngineGeneration::Ue2;
    // Early UE2 nodes keep a dead 16-byte InclusiveSphereBound after
    // ExclusiveSphereBound: Unreal II (v110) and UT2003-era saves (ChaosUT2
    // v121/29 maps), gone by v126 (UT2004). UC1 (v119) is left as before.
    let dead_sphere = pkg.header.is_unreal2()
        || (ue2 && pkg.header.version < 122 && !pkg.header.uses_uc1_names());
    let body_start = r.pos();
    match read_model_body(&mut r, ue2, dead_sphere) {
        // UC2 development maps (versions 123-132, licensee 0) still carry the
        // dead sphere that UT2004 (v128) dropped; the version alone cannot
        // tell them apart, so retry with it when the usual layout fails.
        Err(e) if ue2 && !dead_sphere => {
            r.seek(body_start)?;
            read_model_body(&mut r, ue2, true).map_err(|_| e)
        }
        other => other,
    }
    .and_then(|(nodes, surfs, vert_points)| {
        assemble_bsp_polys(&vectors, &points, &nodes, &surfs, &vert_points)
    })
}

type ModelBody = (Vec<BspNode>, Vec<BspSurf>, Vec<i32>);

/// BSP nodes, surfaces and vertices of a UE1/UE2 `UModel`.
fn read_model_body(r: &mut PkgReader<'_>, ue2: bool, dead_sphere: bool) -> Result<ModelBody> {
    let node_count = ensure_count(r.read_compact_index()?, "bsp nodes")?;
    let mut nodes = Vec::with_capacity(node_count.min(65_536));
    for _ in 0..node_count {
        r.skip(16 + 8 + 1)?; // FPlane, ZoneMask (QWORD), NodeFlags
        let i_vert_pool = r.read_compact_index()?;
        let i_surf = r.read_compact_index()?;
        for _ in 0..5 {
            r.read_compact_index()?; // iBack, iFront, iPlane, iCollisionBound, iRenderBound
        }
        if ue2 {
            r.skip(16)?; // ExclusiveSphereBound
        }
        if dead_sphere {
            r.skip(16)?; // InclusiveSphereBound (zero in the samples)
        }
        r.skip(2)?; // iZone[2] (bytes)
        let num_vertices = r.read_u8()?;
        r.skip(8)?; // iLeaf[2]
        if ue2 {
            r.skip(12)?; // iSection, iFirstVertex, iLightMap
        }
        nodes.push(BspNode {
            i_vert_pool,
            i_surf,
            num_vertices,
        });
    }

    let surf_count = ensure_count(r.read_compact_index()?, "bsp surfs")?;
    let mut surfs = Vec::with_capacity(surf_count.min(65_536));
    for _ in 0..surf_count {
        surfs.push(read_bsp_surf(r, ue2)?);
    }

    let vert_count = ensure_count(r.read_compact_index()?, "bsp verts")?;
    let mut vert_points = Vec::with_capacity(vert_count.min(65_536));
    for _ in 0..vert_count {
        vert_points.push(r.read_compact_index()?);
        let _side = r.read_compact_index()?;
    }
    Ok((nodes, surfs, vert_points))
}

fn read_bsp_surf(r: &mut PkgReader<'_>, ue2: bool) -> Result<BspSurf> {
    let texture = ObjectRef::from_raw(r.read_compact_index()?);
    let poly_flags = r.read_u32()?;
    let p_base = r.read_compact_index()?;
    let v_normal = r.read_compact_index()?;
    let v_texture_u = r.read_compact_index()?;
    let v_texture_v = r.read_compact_index()?;
    let (pan_u, pan_v);
    if ue2 {
        // UE2: no iLightMap or panning; Plane and LightMapScale follow.
        let _i_brush_poly = r.read_compact_index()?;
        let _actor = r.read_compact_index()?;
        r.skip(16 + 4)?;
        (pan_u, pan_v) = (0, 0);
    } else {
        let _i_light_map = r.read_compact_index()?;
        let _i_brush_poly = r.read_compact_index()?;
        pan_u = r.read_i16()?;
        pan_v = r.read_i16()?;
        let _actor = r.read_compact_index()?;
    }
    Ok(BspSurf {
        texture,
        poly_flags,
        p_base,
        v_normal,
        v_texture_u,
        v_texture_v,
        pan_u,
        pan_v,
    })
}

/// Read a UE1 (version <= 61) `UModel`, where BSP arrays live in five
/// separate `UDatabase` exports: `Vectors`, `Points`, `BspNodes`, `BspSurfs`,
/// and `Verts`.
fn read_legacy_model_polys(
    pkg: &Package,
    r: &mut PkgReader<'_>,
    data: &[u8],
) -> Result<Vec<IrBspPoly>> {
    let mut refs = [ObjectRef::Null; 5];
    for slot in &mut refs {
        *slot = ObjectRef::from_raw(r.read_compact_index()?);
    }
    let resolve = |obj: ObjectRef| -> Result<Option<&ExportEntry>> {
        match obj {
            ObjectRef::Null => Ok(None),
            ObjectRef::Export(i) => {
                pkg.exports
                    .get(i as usize)
                    .map(Some)
                    .ok_or(ParseError::IndexOutOfRange {
                        offset: 0,
                        index: i as i64,
                        len: pkg.exports.len(),
                    })
            }
            ObjectRef::Import(_) => Ok(None),
        }
    };
    let [Some(vec_exp), Some(pts_exp), Some(nod_exp), Some(srf_exp), Some(vrt_exp)] = [
        resolve(refs[0])?,
        resolve(refs[1])?,
        resolve(refs[2])?,
        resolve(refs[3])?,
        resolve(refs[4])?,
    ] else {
        return Ok(Vec::new());
    };

    let open_db = |exp: &ExportEntry, what: &str| -> Result<(PkgReader<'_>, usize)> {
        let mut dr = export_reader(pkg, exp, data)?;
        skip_state_frame(&mut dr, exp)?;
        let _props = read_property_list_ue12(&mut dr, pkg)?;
        let count = ensure_count(dr.read_i32()?, what)?;
        let _max = dr.read_i32()?;
        Ok((dr, count))
    };

    let read_vecs = |exp: &ExportEntry, what: &str| -> Result<Vec<[f32; 3]>> {
        let (mut dr, count) = open_db(exp, what)?;
        let mut out = Vec::with_capacity(count.min(65_536));
        for _ in 0..count {
            let v = dr.read_fvector()?;
            out.push([v.x, v.y, v.z]);
        }
        Ok(out)
    };
    let vectors = read_vecs(vec_exp, "legacy vectors")?;
    let points = read_vecs(pts_exp, "legacy points")?;

    let (mut nr, node_count) = open_db(nod_exp, "legacy bsp nodes")?;
    let mut nodes = Vec::with_capacity(node_count.min(65_536));
    for _ in 0..node_count {
        nr.skip(16 + 8 + 1)?; // FPlane, ZoneMask (QWORD), NodeFlags
        let i_vert_pool = nr.read_compact_index()?;
        let i_surf = nr.read_compact_index()?;
        for _ in 0..5 {
            nr.read_compact_index()?; // iBack, iFront, iPlane, iCollisionBound, iRenderBound
        }
        let _zone0 = nr.read_compact_index()?;
        let _zone1 = nr.read_compact_index()?;
        let num_vertices = nr.read_u8()?;
        nr.skip(8)?; // iLeaf[2]
        nodes.push(BspNode {
            i_vert_pool,
            i_surf,
            num_vertices,
        });
    }

    let (mut sr, surf_count) = open_db(srf_exp, "legacy bsp surfs")?;
    let mut surfs = Vec::with_capacity(surf_count.min(65_536));
    for _ in 0..surf_count {
        surfs.push(read_bsp_surf(&mut sr, false)?);
    }

    let (mut vr, vert_count) = open_db(vrt_exp, "legacy bsp verts")?;
    let mut vert_points = Vec::with_capacity(vert_count.min(65_536));
    for _ in 0..vert_count {
        vert_points.push(vr.read_compact_index()?);
        let _side = vr.read_compact_index()?;
    }

    assemble_bsp_polys(&vectors, &points, &nodes, &surfs, &vert_points)
}

pub(crate) fn assemble_bsp_polys(
    vectors: &[[f32; 3]],
    points: &[[f32; 3]],
    nodes: &[BspNode],
    surfs: &[BspSurf],
    vert_points: &[i32],
) -> Result<Vec<IrBspPoly>> {
    let at = |list: &[[f32; 3]], i: i32, what: &str| -> Result<[f32; 3]> {
        usize::try_from(i)
            .ok()
            .and_then(|i| list.get(i).copied())
            .ok_or_else(|| ParseError::InvalidData {
                offset: 0,
                message: format!("BSP {what} index {i} out of range ({})", list.len()),
            })
    };

    let mut polys = Vec::with_capacity(nodes.len());
    for node in nodes {
        if node.num_vertices < 3 {
            continue;
        }
        let surf = usize::try_from(node.i_surf)
            .ok()
            .and_then(|i| surfs.get(i))
            .ok_or_else(|| ParseError::InvalidData {
                offset: 0,
                message: format!("BSP surf index {} out of range", node.i_surf),
            })?;
        let mut vertices = Vec::with_capacity(node.num_vertices as usize);
        for k in 0..node.num_vertices as i32 {
            let vp = node
                .i_vert_pool
                .checked_add(k)
                .ok_or_else(|| ParseError::InvalidData {
                    offset: 0,
                    message: format!("BSP vert pool index {} + {k} overflows", node.i_vert_pool),
                })?;
            let point = usize::try_from(vp)
                .ok()
                .and_then(|i| vert_points.get(i).copied())
                .ok_or_else(|| ParseError::InvalidData {
                    offset: 0,
                    message: format!("BSP vert pool index {vp} out of range"),
                })?;
            vertices.push(at(points, point, "point")?);
        }
        polys.push(IrBspPoly {
            vertices,
            normal: at(vectors, surf.v_normal, "normal")?,
            texture: surf.texture,
            poly_flags: surf.poly_flags,
            base: at(points, surf.p_base, "base")?,
            u_vec: at(vectors, surf.v_texture_u, "texture U")?,
            v_vec: at(vectors, surf.v_texture_v, "texture V")?,
            pan_u: surf.pan_u as f32,
            pan_v: surf.pan_v as f32,
            lightmap: None,
        });
    }
    Ok(polys)
}

fn read_vector_array(r: &mut PkgReader<'_>) -> Result<Vec<[f32; 3]>> {
    let n = ensure_count(r.read_compact_index()?, "vectors")?;
    let mut out = Vec::with_capacity(n.min(65_536));
    for _ in 0..n {
        let v = r.read_fvector()?;
        out.push([v.x, v.y, v.z]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_array_decodes_compact_and_int32_dynamic_arrays() {
        let compact = Ue12Property {
            name: "Skins".into(),
            type_id: 9,
            struct_name: None,
            array_index: 0,
            // count=2, refs=[0 (null), -5 (0x85)]
            value: vec![0x02, 0x00, 0x85],
            bool_value: false,
            int32_indices: false,
        };
        assert_eq!(object_array(&compact), vec![(1, ObjectRef::from_raw(-5))]);

        let mut i32_bytes = Vec::new();
        i32_bytes.extend_from_slice(&2i32.to_le_bytes());
        i32_bytes.extend_from_slice(&(-12i32).to_le_bytes());
        i32_bytes.extend_from_slice(&300i32.to_le_bytes());
        let uc2 = Ue12Property {
            value: i32_bytes,
            int32_indices: true,
            ..compact
        };
        assert_eq!(
            object_array(&uc2),
            vec![(0, ObjectRef::from_raw(-12)), (1, ObjectRef::from_raw(300)),]
        );
    }

    fn prop_byte(name: &str, v: u8, array_index: u32) -> Ue12Property {
        Ue12Property {
            name: name.into(),
            type_id: 1,
            struct_name: None,
            array_index,
            value: vec![v],
            bool_value: false,
            int32_indices: false,
        }
    }

    fn prop_f32(name: &str, v: f32) -> Ue12Property {
        Ue12Property {
            name: name.into(),
            type_id: 4,
            struct_name: None,
            array_index: 0,
            value: v.to_le_bytes().to_vec(),
            bool_value: false,
            int32_indices: false,
        }
    }

    fn prop_obj(name: &str, raw: i32, array_index: u32) -> Ue12Property {
        Ue12Property {
            name: name.into(),
            type_id: 5,
            struct_name: None,
            array_index,
            value: raw.to_le_bytes().to_vec(),
            bool_value: false,
            int32_indices: true,
        }
    }

    #[test]
    fn skins_merge_external_defaults_and_indexed_elements() {
        let mut a = IrActor::new("Banner", "StaticMeshActor");
        apply_actor_prop(&mut a, Some("ExtPkg"), &prop_obj("Skins", 10, 0));
        apply_actor_prop(&mut a, Some("ExtPkg"), &prop_obj("Skins", 11, 1));
        apply_actor_prop(&mut a, None, &prop_obj("Skins", 99, 1));
        assert_eq!(
            a.skins,
            vec![(0, ObjectRef::from_raw(10)), (1, ObjectRef::from_raw(99))]
        );
        assert_eq!(a.skin_packages.get(&0).map(String::as_str), Some("ExtPkg"));
        assert!(!a.skin_packages.contains_key(&1));
    }

    #[test]
    fn extract_light_handles_ue1_ue2_lights_and_lt_none() {
        let mut actor = IrActor::new("Sun", "Sunlight");
        actor.hidden = true; // engine lights normally carry bHidden=true
        let sun = extract_light(
            "Sunlight",
            &actor,
            &[],
            &[
                prop_byte("LightHue", 0, 0),
                prop_f32("LightBrightness", 128.0),
            ],
        )
        .unwrap();
        assert_eq!(sun.kind, IrLightKind::Directional);
        assert!((sun.intensity - 2.0).abs() < 1e-5);
        assert_eq!(sun.color, [1.0, 1.0, 1.0]);

        let spot = extract_light(
            "Spot",
            &IrActor::new("S", "Light"),
            &[],
            &[
                prop_byte("LightType", 1, 0),
                prop_byte("LightEffect", 12, 0), // LE_Spotlight
                prop_byte("LightHue", 0, 0),
                prop_byte("LightSaturation", 0, 0),
                prop_byte("LightRadius", 10, 0),
                prop_byte("LightCone", 128, 0),
            ],
        )
        .unwrap();
        assert_eq!(spot.kind, IrLightKind::Spot);
        assert_eq!(spot.color, [1.0, 0.0, 0.0]);
        assert!((spot.radius - 250.0).abs() < 1e-3);

        let dir_effect = extract_light(
            "SunFx",
            &IrActor::new("D", "Light"),
            &[],
            &[
                prop_byte("LightType", 1, 0),
                prop_byte("LightEffect", 19, 0),
            ],
        )
        .unwrap();
        assert_eq!(dir_effect.kind, IrLightKind::Directional);

        let none = extract_light(
            "Light",
            &IrActor::new("L", "Light"),
            &[],
            &[prop_byte("LightType", 0, 0)],
        );
        assert!(none.is_none());
    }

    #[test]
    fn reads_ue1_v61_legacy_model_from_separate_objects() {
        use crate::package::{ImportEntry, NameTableEntry, PackageHeader};

        let names: Vec<NameTableEntry> = [
            "None", "Model", "Vectors", "BspNodes", "BspSurfs", "Verts", "M0", "V0", "P0", "N0",
            "S0", "Vt0",
        ]
        .into_iter()
        .map(|s| NameTableEntry {
            name: s.into(),
            ..Default::default()
        })
        .collect();

        let mut data = Vec::new();
        let push_ci = |buf: &mut Vec<u8>, v: i32| {
            // Single-byte compact index for 0..63.
            buf.push(v as u8);
        };
        let push_vec = |buf: &mut Vec<u8>, v: [f32; 3]| {
            for f in v {
                buf.extend_from_slice(&f.to_le_bytes());
            }
        };
        let push_db_head = |buf: &mut Vec<u8>, count: i32| -> i64 {
            let off = buf.len() as i64;
            push_ci(buf, 0); // None property terminator
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            off
        };

        // Export 0: Model (FBox 25B + FSphere 12B (no radius at v61) + 5 refs -> exports 1..5).
        let off_model = data.len() as i64;
        push_ci(&mut data, 0);
        data.extend_from_slice(&[0u8; 25 + 12]);
        for r in [2, 3, 4, 5, 6] {
            push_ci(&mut data, r);
        }
        let end_model = data.len() as i64;

        // Export 1: Vectors (normal, u, v).
        let off_vecs = push_db_head(&mut data, 3);
        push_vec(&mut data, [0.0, 0.0, 1.0]);
        push_vec(&mut data, [1.0, 0.0, 0.0]);
        push_vec(&mut data, [0.0, 1.0, 0.0]);
        let end_vecs = data.len() as i64;

        // Export 2: Points (3 triangle corners).
        let off_pts = push_db_head(&mut data, 3);
        push_vec(&mut data, [0.0, 0.0, 0.0]);
        push_vec(&mut data, [64.0, 0.0, 0.0]);
        push_vec(&mut data, [0.0, 64.0, 0.0]);
        let end_pts = data.len() as i64;

        // Export 3: BspNodes (1 triangle node).
        let off_nodes = push_db_head(&mut data, 1);
        data.extend_from_slice(&[0u8; 16 + 8 + 1]); // Plane, ZoneMask, NodeFlags
        for ci in [0, 0, -1, -1, -1, -1, -1, 0, 0] {
            // iVertPool, iSurf, 5 bounds/links, Zone0, Zone1
            let byte = if ci < 0 {
                0x80 | ((-ci) as u8)
            } else {
                ci as u8
            };
            data.push(byte);
        }
        data.push(3); // NumVertices
        data.extend_from_slice(&[0u8; 8]); // Leaf[2]
        let end_nodes = data.len() as i64;

        // Export 4: BspSurfs (1 surf).
        let off_surfs = push_db_head(&mut data, 1);
        push_ci(&mut data, 0); // Texture
        data.extend_from_slice(&0u32.to_le_bytes()); // PolyFlags
        for ci in [0, 0, 1, 2, 0, 0] {
            push_ci(&mut data, ci);
        }
        data.extend_from_slice(&0i16.to_le_bytes());
        data.extend_from_slice(&0i16.to_le_bytes());
        push_ci(&mut data, 0); // Actor
        let end_surfs = data.len() as i64;

        // Export 5: Verts (3 entries pointing to points 0, 1, 2).
        let off_verts = push_db_head(&mut data, 3);
        for p in [0, 1, 2] {
            push_ci(&mut data, p);
            push_ci(&mut data, 0);
        }
        let end_verts = data.len() as i64;

        let mk_exp = |class_imp: u32, name: &str, off: i64, end: i64| ExportEntry {
            class: ObjectRef::Import(class_imp),
            super_field: ObjectRef::Null,
            archetype: ObjectRef::Null,
            outer: ObjectRef::Null,
            object_name: name.into(),
            flags: 0,
            serial_size: end - off,
            serial_offset: off,
        };
        let pkg = Package {
            header: PackageHeader {
                tag: crate::package::PACKAGE_FILE_TAG,
                generation: EngineGeneration::Ue1,
                version: 61,
                licensee_version: 0,
                legacy_file_version: 0,
                file_version_ue4: 0,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: String::new(),
                package_flags: 0,
                name_count: names.len() as i32,
                name_offset: 0,
                export_count: 6,
                export_offset: 0,
                import_count: 5,
                import_offset: 0,
                depends_offset: None,
                guid: None,
                generations: Vec::new(),
                engine_version: None,
                cooker_version: None,
                compression_flags: None,
                compressed_chunks: Vec::new(),
                bulk_data_start_offset: 0,
                unversioned: false,
                soft_object_path_count: 0,
            },
            names,
            imports: ["Model", "Vectors", "BspNodes", "BspSurfs", "Verts"]
                .into_iter()
                .map(|c| ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: c.into(),
                })
                .collect(),
            exports: vec![
                mk_exp(0, "M0", off_model, end_model),
                mk_exp(1, "V0", off_vecs, end_vecs),
                mk_exp(1, "P0", off_pts, end_pts),
                mk_exp(2, "N0", off_nodes, end_nodes),
                mk_exp(3, "S0", off_surfs, end_surfs),
                mk_exp(4, "Vt0", off_verts, end_verts),
            ],
            reverse_bytes: false,
            source_dir: None,
        };
        let polys = read_model_polys(&pkg, &pkg.exports[0], &data).unwrap();
        assert_eq!(polys.len(), 1);
        assert_eq!(
            polys[0].vertices,
            vec![[0.0, 0.0, 0.0], [64.0, 0.0, 0.0], [0.0, 64.0, 0.0]]
        );
    }
}
