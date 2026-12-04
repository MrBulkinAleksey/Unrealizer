//! Cooked UE3 lens flare components and their authored reflection elements.
use super::material::{export_bytes, tagged, tagged_len, Tagged};
use super::particle::{distribution, distribution_keys, floats, payload};
use crate::assets::common::{export_class_name, PkgReader};
use crate::ir::level::{IrDistributionKey, IrLensFlare, IrLensFlareElement};
use crate::package::{ObjectRef, Package};

pub(crate) struct Component {
    pub template: ObjectRef,
    pub color: [f32; 4],
    pub sort_priority: i32,
    pub initially_active: bool,
}

pub(crate) fn component(pkg: &Package, data: &[u8], index: usize) -> Option<Component> {
    let export = pkg.exports.get(index)?;
    if export_class_name(pkg, export) != "LensFlareComponent" {
        return None;
    }
    let bytes = export_bytes(pkg, data, i32::try_from(index).ok()?.checked_add(1)?)?;
    let fields = tagged(pkg, bytes.get(8..)?)?;
    let template = read_reference(pkg, payload(&fields, "Template")?)?;
    Some(Component {
        template,
        initially_active: flag(&fields, "bAutoActivate", true),
        color: payload(&fields, "SourceColor")
            .and_then(|bytes| floats(pkg, bytes))
            .unwrap_or([1.0; 4]),
        sort_priority: payload(&fields, "TranslucencySortPriority")
            .and_then(|bytes| PkgReader::new(bytes, pkg).read_i32().ok())
            .unwrap_or(0),
    })
}

pub(crate) fn template(
    pkg: &Package,
    data: &[u8],
    index: usize,
    component: Component,
) -> Option<(IrLensFlare, Vec<Vec<ObjectRef>>)> {
    let fields = super::particle::fields(pkg, data, index)?;
    let float = |name| {
        payload(&fields, name)
            .and_then(|bytes| floats::<1>(pkg, bytes))
            .map(|[v]| v)
    };
    let mut elements = Vec::new();
    if let Some(fields) = payload(&fields, "SourceElement").and_then(|bytes| tagged(pkg, bytes)) {
        elements.extend(element(pkg, data, &fields, false));
    }
    if let Some(array) = payload(&fields, "Reflections") {
        let count = usize::try_from(PkgReader::new(array, pkg).read_i32().ok()?).ok()?;
        let mut bytes = array.get(4..)?;
        if count > bytes.len() / 8 {
            return None;
        }
        for _ in 0..count {
            let (fields, len) = tagged_len(pkg, bytes)?;
            elements.extend(element(pkg, data, &fields, true));
            bytes = bytes.get(len..)?;
        }
        if !bytes.is_empty() {
            return None;
        }
    }
    if elements.is_empty() {
        return None;
    }
    let (elements, materials) = elements.into_iter().unzip();
    let occlusion = scalar_curve(pkg, data, &fields, "ScreenPercentageMap", None);
    Some((
        IrLensFlare {
            initially_active: component.initially_active,
            initially_hidden: false,
            color: component.color,
            sort_priority: component.sort_priority,
            radius: float("Radius").unwrap_or(0.0),
            cone: [
                float("InnerCone").unwrap_or(0.0),
                float("OuterCone").unwrap_or(0.0),
            ],
            occlusion,
            occlusion_half_extent: payload(&fields, "FixedRelativeBoundingBox")
                .and_then(|bytes| floats::<6>(pkg, bytes))
                .map_or(16.0, |v| v.into_iter().map(f32::abs).fold(0.0, f32::max)),
            elements,
        },
        materials,
    ))
}

fn element(
    pkg: &Package,
    data: &[u8],
    fields: &Tagged<'_>,
    screen_space: bool,
) -> Option<(IrLensFlareElement, Vec<ObjectRef>)> {
    if !flag(fields, "bIsEnabled", true) {
        return None;
    }
    let [x, y, _] = floats::<3>(pkg, payload(fields, "Size")?)?;
    if x <= 0.0 || y <= 0.0 {
        return None;
    }
    let mut refs = PkgReader::new(payload(fields, "LFMaterials")?, pkg);
    let count = usize::try_from(refs.read_i32().ok()?).ok()?;
    if count == 0 || count.checked_mul(4)? != refs.remaining() {
        return None;
    }
    let materials = (0..count)
        .map(|_| refs.read_i32().ok().map(ObjectRef::from_raw))
        .collect::<Option<Vec<_>>>()?;
    let scalar = |name, default| scalar_curve(pkg, data, fields, name, default);
    let vector = |name, default| vector_curve(pkg, data, fields, name, default);
    Some((
        IrLensFlareElement {
            ray_distance: payload(fields, "RayDistance")
                .and_then(|bytes| floats::<1>(pkg, bytes))
                .map_or(0.0, |[v]| v),
            size: [x, y],
            screen_space,
            modulate_source_color: flag(fields, "bModulateColorBySource", false),
            normalize_radius: flag(fields, "bNormalizeRadialDistance", true),
            source_distance: flag(fields, "bUseSourceDistance", false),
            material_slots: Vec::new(),
            material_index: scalar("LFMaterialIndex", Some(0.0)),
            scale: scalar("Scaling", Some(1.0)),
            axis_scale: vector("AxisScaling", [1.0, 1.0, 0.0]),
            rotation: scalar("Rotation", Some(0.0)),
            offset: vector("Offset", [0.0; 3]),
            color: vector("Color", [1.0; 3]),
            alpha: scalar("Alpha", Some(1.0)),
            distance_scale: vector("DistMap_Scale", [1.0; 3]),
            distance_color: vector("DistMap_Color", [1.0; 3]),
            distance_alpha: scalar("DistMap_Alpha", Some(1.0)),
        },
        materials,
    ))
}

fn flag(fields: &Tagged<'_>, name: &str, default: bool) -> bool {
    fields
        .iter()
        .find(|(tag, _)| tag.name == name)
        .map_or(default, |(tag, _)| tag.bool_value)
}

fn read_reference(pkg: &Package, bytes: &[u8]) -> Option<ObjectRef> {
    let reference = ObjectRef::from_raw(PkgReader::new(bytes, pkg).read_i32().ok()?);
    (!reference.is_null()).then_some(reference)
}

fn scalar_curve(
    pkg: &Package,
    data: &[u8],
    fields: &Tagged<'_>,
    name: &str,
    default: Option<f32>,
) -> Vec<IrDistributionKey> {
    if let Some(bytes) = payload(fields, name) {
        if let Some(keys) = distribution_keys(pkg, data, bytes, 1) {
            return keys;
        }
        if let Some([[lo], [hi]]) = distribution::<1>(pkg, data, bytes) {
            return constant([(lo + hi) * 0.5; 3]);
        }
    }
    default.map_or_else(Vec::new, |value| constant([value; 3]))
}

fn vector_curve(
    pkg: &Package,
    data: &[u8],
    fields: &Tagged<'_>,
    name: &str,
    default: [f32; 3],
) -> Vec<IrDistributionKey> {
    if let Some(bytes) = payload(fields, name) {
        if let Some(keys) = distribution_keys(pkg, data, bytes, 3) {
            return keys;
        }
        if let Some([lo, hi]) = distribution::<3>(pkg, data, bytes) {
            return constant(std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5));
        }
    }
    constant(default)
}

fn constant(value: [f32; 3]) -> Vec<IrDistributionKey> {
    vec![IrDistributionKey {
        time: 0.0,
        value,
        arrive: [0.0; 3],
        leave: [0.0; 3],
        mode: "constant",
    }]
}
