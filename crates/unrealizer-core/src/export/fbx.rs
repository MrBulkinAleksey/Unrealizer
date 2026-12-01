//! FBX 7.4 ASCII export for meshes.
//!
//! Produces a single self-contained `.fbx` text document (no external buffer).
//! Supports both static and skinned meshes from a single IR type: a mesh with
//! no skinning influences is emitted as one `Mesh` model; a skinned mesh
//! additionally emits a `LimbNode` per bone, a `Skin` deformer and a `Cluster`
//! per bone carrying the per-vertex index/weight data.
//!
//! Coordinate conversion matches the glTF exporter: positions become
//! `(x, z, y) * 0.01` (Unreal cm, Z-up -> FBX m, Y-up). FBX is left-handed
//! like Unreal, so no mirroring is applied. The scene uses the conventional
//! Y-up / Z-front / X-right axis configuration declared in `GlobalSettings`.

use std::fmt::Write as _;

use crate::error::{ParseError, Result};
use crate::ir::{IrBone, IrSkeletalMesh};

/// Export a mesh (static or skinned) as FBX 7.4 ASCII text.
pub fn export_mesh(mesh: &IrSkeletalMesh) -> Result<String> {
    let skinned = is_skinned(mesh);
    let bone_count = if skinned {
        mesh.skeleton.bone_count()
    } else {
        0
    };

    // Object ids: sequential, deterministic.
    let mut next = IdAlloc::new();
    let mesh_model = next.alloc();
    let bone_models: Vec<u64> = (0..bone_count).map(|_| next.alloc()).collect();
    let geometry = next.alloc();
    let skin = next.alloc();
    let clusters: Vec<u64> = (0..bone_count).map(|_| next.alloc()).collect();
    let materials: Vec<u64> = (0..mesh.materials.len()).map(|_| next.alloc()).collect();

    let mut out = String::new();
    write_header(&mut out);
    write_global_settings(&mut out);
    write_definitions(
        &mut out,
        1 + bone_count,
        mesh.materials.len(),
        skinned,
        bone_count,
    );

    out.push_str("Objects:  {\n");
    write_geometry(&mut out, geometry, mesh)?;
    write_mesh_model(&mut out, mesh_model);
    if skinned {
        for (i, bone) in mesh.skeleton.bones.iter().enumerate() {
            write_bone_model(&mut out, bone_models[i], i, bone);
        }
        write_skin(&mut out, skin);
        write_clusters(&mut out, &clusters, bone_models.as_slice(), mesh)?;
    }
    // Materials are emitted for both static and skinned meshes; material-slot
    // connections must point at real Material objects.
    write_materials(&mut out, &materials, mesh.materials.len());
    out.push_str("}\n");

    out.push_str("Connections:  {\n");
    write_connections(
        &mut out,
        mesh,
        skinned,
        mesh_model,
        geometry,
        skin,
        &bone_models,
        &clusters,
        &materials,
    );
    out.push_str("}\n");

    Ok(out)
}

/// An FBX mesh is treated as skinned when it has a skeleton and at least one
/// vertex influence with positive weight.
fn is_skinned(mesh: &IrSkeletalMesh) -> bool {
    mesh.skeleton.bone_count() > 0
        && mesh
            .vertices
            .iter()
            .flat_map(|v| v.influences.iter())
            .any(|i| i.weight > 0.0)
}

// ---------------------------------------------------------------------------
// Object id allocator
// ---------------------------------------------------------------------------

struct IdAlloc {
    next: u64,
}

impl IdAlloc {
    fn new() -> Self {
        IdAlloc { next: 1 }
    }
    fn alloc(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }
}

// ---------------------------------------------------------------------------
// Header / settings / definitions
// ---------------------------------------------------------------------------

fn write_header(out: &mut String) {
    out.push_str("; FBX 7.4.0 project file\n");
    out.push_str("FBXHeaderExtension:  {\n");
    out.push_str("\tFBXHeaderVersion: 1003\n");
    out.push_str("\tFBXVersion: 7400\n");
    out.push_str("\tCreator: \"unrealizer\"\n");
    out.push_str("\tCreationTimeStamp:  {\n");
    out.push_str("\t\tVersion: 1000\n");
    out.push_str("\t\tYear: 2026\n\t\tMonth: 1\n\t\tDay: 1\n");
    out.push_str("\t\tHour: 0\n\t\tMinute: 0\n\t\tSecond: 0\n\t\tMillisecond: 0\n");
    out.push_str("\t}\n");
    out.push_str("\tSceneInfo: \"SceneInfo::GlobalInfo\", \"UserData\" {\n");
    out.push_str("\t\tType: \"UserData\"\n");
    out.push_str("\t\tVersion: 100\n");
    out.push_str("\t\tProperties70:  {\n\t\t}\n");
    out.push_str("\t}\n");
    out.push_str("}\n");
    out.push_str("Documents:  {\n");
    out.push_str("\tCount: 1\n");
    out.push_str("\tDocument: 1000, \"f\", \"Scene\" {\n");
    out.push_str("\t\tProperties70:  {\n\t\t}\n");
    out.push_str("\t\tRootNode: 0\n");
    out.push_str("\t}\n");
    out.push_str("}\n");
    out.push_str("References:  {\n}\n");
}

fn write_global_settings(out: &mut String) {
    out.push_str("GlobalSettings:  {\n");
    out.push_str("\tVersion: 1000\n");
    out.push_str("\tProperties70:  {\n");
    out.push_str("\t\tP: \"UpAxis\", \"int\", \"Integer\", \"\",1\n");
    out.push_str("\t\tP: \"UpAxisSign\", \"int\", \"Integer\", \"\",1\n");
    out.push_str("\t\tP: \"FrontAxis\", \"int\", \"Integer\", \"\",2\n");
    out.push_str("\t\tP: \"FrontAxisSign\", \"int\", \"Integer\", \"\",1\n");
    out.push_str("\t\tP: \"CoordAxis\", \"int\", \"Integer\", \"\",0\n");
    out.push_str("\t\tP: \"CoordAxisSign\", \"int\", \"Integer\", \"\",1\n");
    out.push_str("\t\tP: \"UnitScaleFactor\", \"double\", \"Number\", \"\",1\n");
    out.push_str("\t}\n");
    out.push_str("}\n");
}

fn write_definitions(
    out: &mut String,
    model_count: usize,
    material_count: usize,
    skinned: bool,
    bone_count: usize,
) {
    out.push_str("Definitions:  {\n");
    out.push_str("\tVersion: 100\n");
    let total = model_count + material_count + 1 + if skinned { 1 + bone_count } else { 0 };
    out.push_str(&format!("\tCount: {total}\n"));
    if skinned {
        out.push_str(&format!(
            "\tObjectType: \"LimbNode\" {{\n\t\tCount: {bone_count}\n\t}}\n"
        ));
    }
    out.push_str(&format!(
        "\tObjectType: \"Model\" {{\n\t\tCount: {model_count}\n\t}}\n"
    ));
    out.push_str("\tObjectType: \"Geometry\" {\n\t\tCount: 1\n\t}\n");
    if material_count > 0 {
        out.push_str(&format!(
            "\tObjectType: \"Material\" {{\n\t\tCount: {material_count}\n\t}}\n"
        ));
    }
    if skinned {
        out.push_str(&format!(
            "\tObjectType: \"Deformer\" {{\n\t\tCount: {}\n\t}}\n",
            1 + bone_count
        ));
    }
    out.push_str("}\n");
}

// ---------------------------------------------------------------------------
// Objects
// ---------------------------------------------------------------------------

fn write_geometry(out: &mut String, id: u64, mesh: &IrSkeletalMesh) -> Result<()> {
    out.push_str(&format!(
        "\tGeometry: {id}, \"Geometry::Mesh\", \"Mesh\" {{\n"
    ));

    let mut verts = Vec::with_capacity(mesh.vertices.len() * 3);
    for v in &mesh.vertices {
        verts.extend_from_slice(&transform_position(&v.position));
    }
    write_f32_array(out, "Vertices", &verts);

    let mut poly = Vec::with_capacity(mesh.indices.len());
    for (i, idx) in mesh.indices.iter().enumerate() {
        if i % 3 == 2 {
            poly.push(-((*idx as i64) + 1));
        } else {
            poly.push(*idx as i64);
        }
    }
    write_i64_array(out, "PolygonVertexIndex", &poly);
    out.push_str("\t\tGeometryVersion: 124\n");

    write_layer_element_normal(out, mesh)?;
    write_layer_element_uv(out, mesh)?;
    write_layer_element_material(out, mesh)?;

    out.push_str("\t\tLayer: 0 {\n");
    out.push_str("\t\t\tVersion: 100\n");
    out.push_str("\t\t\tLayerElement:  { Type: \"LayerElementNormal\", TypedIndex: 0 }\n");
    out.push_str("\t\t\tLayerElement:  { Type: \"LayerElementMaterial\", TypedIndex: 0 }\n");
    out.push_str("\t\t\tLayerElement:  { Type: \"LayerElementUV\", TypedIndex: 0 }\n");
    out.push_str("\t\t}\n");
    out.push_str("\t}\n");
    Ok(())
}

fn write_layer_element_normal(out: &mut String, mesh: &IrSkeletalMesh) -> Result<()> {
    let mut normals = Vec::with_capacity(mesh.indices.len() * 3);
    for idx in &mesh.indices {
        let v = vert(mesh, *idx)?;
        normals.extend_from_slice(&transform_normal(&v.normal));
    }
    out.push_str("\t\tLayerElementNormal: 0 {\n");
    out.push_str("\t\t\tVersion: 101\n");
    out.push_str("\t\t\tName: \"\"\n");
    out.push_str("\t\t\tMappingInformationType: \"ByPolygonVertex\"\n");
    out.push_str("\t\t\tReferenceInformationType: \"Direct\"\n");
    write_f32_array(out, "Normals", &normals);
    out.push_str("\t\t}\n");
    Ok(())
}

fn write_layer_element_uv(out: &mut String, mesh: &IrSkeletalMesh) -> Result<()> {
    let mut uvs = Vec::with_capacity(mesh.indices.len() * 2);
    for idx in &mesh.indices {
        let v = vert(mesh, *idx)?;
        uvs.extend_from_slice(&[v.uv[0], v.uv[1]]);
    }
    out.push_str("\t\tLayerElementUV: 0 {\n");
    out.push_str("\t\t\tVersion: 101\n");
    out.push_str("\t\t\tName: \"UVMap\"\n");
    out.push_str("\t\t\tMappingInformationType: \"ByPolygonVertex\"\n");
    out.push_str("\t\t\tReferenceInformationType: \"Direct\"\n");
    write_f32_array(out, "UV", &uvs);
    out.push_str("\t\t}\n");
    Ok(())
}

fn write_layer_element_material(out: &mut String, mesh: &IrSkeletalMesh) -> Result<()> {
    let triangles = mesh.indices.len() / 3;
    let mut mats = Vec::with_capacity(triangles);
    for tri in 0..triangles {
        let start = tri * 3;
        let mat = mesh
            .sections
            .iter()
            .find(|s| {
                (s.first_index as usize) <= start
                    && start < (s.first_index as usize + s.index_count as usize)
            })
            .map(|s| s.material_index)
            .unwrap_or(0);
        mats.push(mat);
    }
    out.push_str("\t\tLayerElementMaterial: 0 {\n");
    out.push_str("\t\t\tVersion: 101\n");
    out.push_str("\t\t\tName: \"\"\n");
    out.push_str("\t\t\tMappingInformationType: \"ByPolygon\"\n");
    out.push_str("\t\t\tReferenceInformationType: \"IndexToDirect\"\n");
    write_i32_array(out, "Materials", &mats);
    out.push_str("\t\t}\n");
    Ok(())
}

fn write_mesh_model(out: &mut String, id: u64) {
    out.push_str(&format!("\tModel: {id}, \"Model::Mesh\", \"Mesh\" {{\n"));
    out.push_str("\t\tVersion: 232\n");
    out.push_str("\t\tProperties70:  {\n");
    out.push_str("\t\t\tP: \"Lcl Translation\", \"Lcl Translation\", \"\", \"A\",0,0,0\n");
    out.push_str("\t\t\tP: \"Lcl Rotation\", \"Lcl Rotation\", \"\", \"A\",0,0,0\n");
    out.push_str("\t\t\tP: \"Lcl Scaling\", \"Lcl Scaling\", \"\", \"A\",1,1,1\n");
    out.push_str("\t\t}\n");
    out.push_str("\t\tShading: T\n");
    out.push_str("\t\tCulling: \"CullingOff\"\n");
    out.push_str("\t}\n");
}

fn write_bone_model(out: &mut String, id: u64, index: usize, bone: &IrBone) {
    out.push_str(&format!(
        "\tModel: {id}, \"Model::Bone{}\", \"LimbNode\" {{\n",
        index
    ));
    out.push_str("\t\tProperties70:  {\n");
    let t = transform_position(&bone.bind_translation);
    writeln!(
        out,
        "\t\t\tP: \"Lcl Translation\", \"Lcl Translation\", \"\", \"A\",{},{},{}",
        fnum(t[0]),
        fnum(t[1]),
        fnum(t[2])
    )
    .ok();
    out.push_str("\t\t\tP: \"Lcl Rotation\", \"Lcl Rotation\", \"\", \"A\",0,0,0\n");
    out.push_str("\t\t\tP: \"Lcl Scaling\", \"Lcl Scaling\", \"\", \"A\",1,1,1\n");
    out.push_str("\t\t}\n");
    out.push_str("\t\tShading: T\n");
    out.push_str("\t\tCulling: \"CullingOff\"\n");
    out.push_str("\t}\n");
}

fn write_materials(out: &mut String, ids: &[u64], count: usize) {
    for (i, id) in ids.iter().enumerate().take(count) {
        out.push_str(&format!(
            "\tMaterial: {id}, \"Material::Mat{i}\", \"\" {{\n"
        ));
        out.push_str("\t\tVersion: 102\n");
        out.push_str("\t\tShadingModel: \"phong\"\n");
        out.push_str("\t\tMultiLayer: 0\n");
        out.push_str("\t\tProperties70:  {\n");
        out.push_str("\t\t\tP: \"DiffuseColor\", \"Color\", \"\", \"A\",0.8,0.8,0.8\n");
        out.push_str("\t\t\tP: \"DiffuseFactor\", \"double\", \"Number\", \"\",1\n");
        out.push_str("\t\t}\n");
        out.push_str("\t}\n");
    }
}

fn write_skin(out: &mut String, id: u64) {
    out.push_str(&format!(
        "\tDeformer: {id}, \"Deformer::Skin\", \"Skin\" {{\n"
    ));
    out.push_str("\t\tVersion: 101\n");
    out.push_str("\t\tLink_DeformAcuracy: 50\n");
    out.push_str("\t\tSkinningType: \"Linear\"\n");
    out.push_str("\t}\n");
}

fn write_clusters(
    out: &mut String,
    cluster_ids: &[u64],
    _bone_models: &[u64],
    mesh: &IrSkeletalMesh,
) -> Result<()> {
    let mut per_bone: Vec<(Vec<i32>, Vec<f32>)> =
        vec![(Vec::new(), Vec::new()); mesh.skeleton.bone_count()];
    for (vi, v) in mesh.vertices.iter().enumerate() {
        for inf in &v.influences {
            if let Some((idxs, ws)) = per_bone.get_mut(inf.bone as usize) {
                idxs.push(vi as i32);
                ws.push(inf.weight);
            }
        }
    }
    for bone in 0..per_bone.len() {
        let (idxs, ws) = &per_bone[bone];
        out.push_str(&format!(
            "\tDeformer: {}, \"Deformer::Cluster{}\", \"Cluster\" {{\n",
            cluster_ids[bone], bone
        ));
        out.push_str("\t\tVersion: 100\n");
        out.push_str("\t\tUserData: \"\"\n");
        write_i32_array(out, "Indexes", idxs);
        write_f32_array(out, "Weights", ws);
        let identity = [
            1.0f64, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        write_double_array(out, "Transform", &identity);
        write_double_array(out, "TransformLink", &identity);
        out.push_str("\t}\n");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Connections
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn write_connections(
    out: &mut String,
    mesh: &IrSkeletalMesh,
    skinned: bool,
    mesh_model: u64,
    geometry: u64,
    skin: u64,
    bone_models: &[u64],
    cluster_ids: &[u64],
    materials: &[u64],
) {
    // Global scene root (0) -> mesh model.
    out.push_str(&format!("\tC: \"OO\",{mesh_model},0\n"));
    // Geometry -> model.
    out.push_str(&format!("\tC: \"OO\",{geometry},{mesh_model}\n"));
    if skinned {
        // Mesh model -> skin deformer.
        out.push_str(&format!("\tC: \"OO\",{mesh_model},{skin}\n"));
        // Skin -> geometry.
        out.push_str(&format!("\tC: \"OO\",{skin},{geometry}\n"));
        for (i, bone) in mesh.skeleton.bones.iter().enumerate() {
            // Bone model parent chain.
            if bone.parent >= 0 && (bone.parent as usize) < bone_models.len() {
                out.push_str(&format!(
                    "\tC: \"OO\",{},{}\n",
                    bone_models[i], bone_models[bone.parent as usize]
                ));
            } else {
                out.push_str(&format!("\tC: \"OO\",{},{mesh_model}\n", bone_models[i]));
            }
            // Cluster -> bone model, and cluster -> skin.
            out.push_str(&format!(
                "\tC: \"OO\",{},{}\n",
                cluster_ids[i], bone_models[i]
            ));
            out.push_str(&format!(
                "\tC: \"OO\",{cluster}, {skin}\n",
                cluster = cluster_ids[i]
            ));
        }
    }
    // Materials -> mesh model.
    for m_id in materials {
        out.push_str(&format!("\tC: \"OO\",{m_id},{mesh_model}\n"));
    }
}

// ---------------------------------------------------------------------------
// Arrays & helpers
// ---------------------------------------------------------------------------

fn write_f32_array(out: &mut String, name: &str, data: &[f32]) {
    out.push_str(&format!("\t\t{name}: *{} {{\n", data.len()));
    out.push_str("\t\t\ta: ");
    let mut buf = String::new();
    for (i, v) in data.iter().enumerate() {
        if i > 0 {
            buf.push(',');
        }
        buf.push_str(&fnum(*v));
    }
    out.push_str(&buf);
    out.push_str("\n\t\t}\n");
}

fn write_i32_array(out: &mut String, name: &str, data: &[i32]) {
    out.push_str(&format!("\t\t{name}: *{} {{\n", data.len()));
    out.push_str("\t\t\ta: ");
    let mut buf = String::new();
    for (i, v) in data.iter().enumerate() {
        if i > 0 {
            buf.push(',');
        }
        buf.push_str(&v.to_string());
    }
    out.push_str(&buf);
    out.push_str("\n\t\t}\n");
}

fn write_i64_array(out: &mut String, name: &str, data: &[i64]) {
    out.push_str(&format!("\t\t{name}: *{} {{\n", data.len()));
    out.push_str("\t\t\ta: ");
    let mut buf = String::new();
    for (i, v) in data.iter().enumerate() {
        if i > 0 {
            buf.push(',');
        }
        buf.push_str(&v.to_string());
    }
    out.push_str(&buf);
    out.push_str("\n\t\t}\n");
}

fn write_double_array(out: &mut String, name: &str, data: &[f64]) {
    out.push_str(&format!("\t\t{name}: *{} {{\n", data.len()));
    out.push_str("\t\t\ta: ");
    let mut buf = String::new();
    for (i, v) in data.iter().enumerate() {
        if i > 0 {
            buf.push(',');
        }
        buf.push_str(&v.to_string());
    }
    out.push_str(&buf);
    out.push_str("\n\t\t}\n");
}

fn vert(mesh: &IrSkeletalMesh, idx: u32) -> Result<&crate::ir::IrVertex> {
    mesh.vertices
        .get(idx as usize)
        .ok_or_else(|| ParseError::InvalidData {
            offset: 0,
            message: format!(
                "mesh index {idx} out of range ({} vertices)",
                mesh.vertices.len()
            ),
        })
}

fn transform_position(p: &[f32; 3]) -> [f32; 3] {
    [p[0], p[2], p[1]].map(|v| v * 0.01)
}

fn transform_normal(n: &[f32; 3]) -> [f32; 3] {
    [n[0], n[2], n[1]]
}

fn fnum(v: f32) -> String {
    format!("{v}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{IrBone, IrInfluence, IrMeshSection, IrSkeleton, IrVertex};

    fn static_mesh() -> IrSkeletalMesh {
        let mut mesh = IrSkeletalMesh::new("Quad");
        // A unit quad: 4 vertices, 6 indices, one section.
        for (p, uv) in [
            ([0.0, 0.0, 0.0], [0.0, 0.0]),
            ([100.0, 0.0, 0.0], [1.0, 0.0]),
            ([100.0, 100.0, 0.0], [1.0, 1.0]),
            ([0.0, 100.0, 0.0], [0.0, 1.0]),
        ] {
            let mut v = IrVertex::new(p, uv);
            v.normal = [0.0, 0.0, 1.0];
            mesh.add_vertex(v);
        }
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        mesh.sections.push(IrMeshSection {
            material_index: 0,
            first_index: 0,
            index_count: 6,
        });
        mesh.materials.push(crate::ir::IrMeshMaterial {
            poly_flags: 0,
            texture_ref: 0,
            skin_index: 0,
        });
        mesh
    }

    fn skinned_mesh() -> IrSkeletalMesh {
        let mut mesh = static_mesh();
        let mut skeleton = IrSkeleton::new();
        skeleton.add_bone(IrBone::new("root", -1));
        skeleton.add_bone(IrBone::new("child", 0));
        mesh.skeleton = skeleton;
        mesh.vertices[0].influences = vec![IrInfluence {
            bone: 0,
            weight: 1.0,
        }];
        mesh.vertices[1].influences = vec![IrInfluence {
            bone: 1,
            weight: 1.0,
        }];
        mesh
    }

    #[test]
    fn exports_static_mesh_fbx() {
        let mesh = static_mesh();
        let fbx = export_mesh(&mesh).expect("export");
        assert!(fbx.starts_with("; FBX 7.4.0 project file"));
        assert!(fbx.contains("\"Mesh\""));
        assert!(fbx.contains("PolygonVertexIndex"));
        assert!(fbx.contains("LayerElementNormal"));
        assert!(fbx.contains("LayerElementUV"));
        // Static mesh: no skin defined.
        assert!(!fbx.contains("\"Skin\""));
        assert!(fbx.contains("Geometry::Mesh"));
    }

    #[test]
    fn exports_skinned_mesh_fbx() {
        let mesh = skinned_mesh();
        let fbx = export_mesh(&mesh).expect("export");
        assert!(fbx.contains("\"Skin\""));
        assert!(fbx.contains("\"LimbNode\""));
        assert!(fbx.contains("\"Cluster\""));
        assert!(fbx.contains("Weights"));
        assert!(fbx.contains("Indexes"));
    }

    #[test]
    fn polygon_indices_negate_last_vertex() {
        let mesh = static_mesh();
        let fbx = export_mesh(&mesh).expect("export");
        // Triangle 0: last index 2 -> -(2+1) = -3; triangle 1: 3 -> -4.
        assert!(fbx.contains("a: 0,1,-3,0,2,-4"));
    }
}
