//! UT2004 character install: the files `ucc make` turns into a playable
//! player model.
//!
//! A hand-written `.ukx` would need the engine's `FStaticLODModel` render
//! data, whose skinning stream format is undocumented (UEViewer does not
//! decode it either). So instead of writing the package, Unrealizer writes
//! the sources UT2004's own compiler imports, exactly as a modder would:
//!
//! ```text
//! <Name>/Classes/<Name>.uc      #exec MESH MODELIMPORT / ORIGIN / SCALE /
//!                               DEFAULTANIM, TEXTURE IMPORT, MESHMAP SETTEXTURE
//! <Name>/Models/<Name>.psk      the mesh (ActorX)
//! <Name>/Textures/<Tex>.tga     skins that are not already in the game
//! System/<Name>.upl             player record (character menu entry)
//! ```
//!
//! After `ucc make` builds `System/<Name>.u`, the character is in the menu.
//! Animations are not copied: the mesh links the base character's
//! `MeshAnimation` (e.g. `HumanFemaleA.BipedFemaleA`), which works because a
//! mixed character keeps its base's skeleton.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::export::psk::export_psk;
use crate::ir::closure::CharacterClosure;
use crate::ir::IrTexture;
use crate::package::Package;

/// Where the mesh's animations come from: `package` is loaded from
/// `Animations/<package>.ukx` and `animation` is its `MeshAnimation` export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimationLink {
    pub package: String,
    pub animation: String,
}

/// Steps after the files are in place. The ini step is left out when
/// `root`'s `System/UT2004.ini` already lists the package.
pub fn build_steps(root: &Path, name: &str) -> Vec<String> {
    let ini = std::fs::read(root.join("System").join("UT2004.ini")).unwrap_or_default();
    let listed = String::from_utf8_lossy(&ini).lines().any(|l| {
        l.trim()
            .split_once('=')
            .is_some_and(|(k, v)| k.trim() == "EditPackages" && v.trim().eq_ignore_ascii_case(name))
    });
    let mut steps = Vec::new();
    if !listed {
        steps.push(format!(
            "In System/UT2004.ini, under [Editor.EditorEngine], add EditPackages={name} after the last EditPackages= line"
        ));
    }
    steps.push(format!(
        "From the System folder run `ucc make` (Windows) or `./ucc-bin make` (Linux); it builds System/{name}.u"
    ));
    steps.push(format!("Pick \"{name}\" in the character menu"));
    steps
}

/// Uncompressed 32-bit TGA, bottom-up rows (the layout every UE2 importer reads).
fn encode_tga(texture: &IrTexture) -> Option<Vec<u8>> {
    let mip = texture.base()?;
    let (w, h) = (mip.width as usize, mip.height as usize);
    if mip.pixels.len() != w * h * 4 || w > u16::MAX as usize || h > u16::MAX as usize {
        return None;
    }
    let mut out = vec![0u8; 18];
    out[2] = 2; // uncompressed true-colour
    out[12..14].copy_from_slice(&(w as u16).to_le_bytes());
    out[14..16].copy_from_slice(&(h as u16).to_le_bytes());
    out[16] = 32;
    out[17] = 8; // 8 alpha bits, bottom-left origin
    for row in (0..h).rev() {
        for px in mip.pixels[row * w * 4..(row + 1) * w * 4].chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    Some(out)
}

/// What the game already ships, so an install references it instead of
/// copying it. [`stock_content`] reads it from a UT2004 folder.
#[derive(Debug, Clone, Default)]
pub struct StockContent {
    /// Texture names in `Textures/PlayerSkins.utx`.
    pub player_skins: HashSet<String>,
    /// `Portrait=` of the stock record the mix's face comes from.
    pub portrait: Option<String>,
    /// `species=` of the stock record the mix's body comes from
    /// (`xGame.SPECIES_Merc`); it picks voices and team skins.
    pub species: Option<String>,
}

/// Stock skins in `root`, plus the species of the stock player record whose
/// `Mesh=` is `base_mesh` and the portrait of the one whose `Mesh=` is
/// `face_mesh` (both like `HumanFemaleA.EgyptFemaleA`). Missing or
/// unreadable files give an empty result.
pub fn stock_content(
    root: &Path,
    base_mesh: Option<&str>,
    face_mesh: Option<&str>,
) -> StockContent {
    let mut out = StockContent::default();
    if let Ok(data) = std::fs::read(root.join("Textures").join("PlayerSkins.utx")) {
        if let Ok(pkg) = Package::parse(&data) {
            out.player_skins = pkg.exports.iter().map(|e| e.object_name.clone()).collect();
        }
    }
    let Ok(dir) = std::fs::read_dir(root.join("System")) else {
        return out;
    };
    let mut upls: Vec<PathBuf> = dir
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("upl")))
        .collect();
    upls.sort();
    let records: Vec<String> = upls
        .iter()
        .filter_map(|p| std::fs::read(p).ok())
        .flat_map(|b| {
            String::from_utf8_lossy(&b)
                .lines()
                .filter(|l| l.trim_start().starts_with("Player="))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    let field = |mesh: Option<&str>, key: &str| {
        let mesh = mesh?;
        records
            .iter()
            .find(|l| upl_field(l, "Mesh").is_some_and(|m| m.eq_ignore_ascii_case(mesh)))
            .and_then(|l| upl_field(l, key))
            .map(str::to_string)
    };
    out.portrait = field(face_mesh, "Portrait");
    out.species = field(base_mesh, "Species");
    out
}

/// The value of `key=` in a `Player=(...)` record line.
fn upl_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let body = line.split_once('(')?.1;
    body.split(',').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case(key)
            .then(|| v.trim().trim_end_matches(')').trim_matches('"'))
    })
}

/// One mesh slot's texture as the import script names it.
enum SlotTexture {
    /// Written as `<Name>/Textures/<tex>.tga` and imported into the package.
    Imported(String, Vec<u8>),
    /// A stock skin the game already has (`PlayerSkins.<tex>`).
    Stock(String),
    None,
}

impl SlotTexture {
    fn is_face(&self) -> bool {
        match self {
            SlotTexture::Imported(n, _) | SlotTexture::Stock(n) => {
                let n = n.to_ascii_lowercase();
                n.contains("head") || n.contains("face")
            }
            SlotTexture::None => false,
        }
    }
}

/// All install files for `closure` as UT2004 character `name` (already
/// sanitized), keyed by path relative to the UT2004 folder. Skins found in
/// `stock` are referenced; the rest are imported from TGAs.
pub fn character_files(
    closure: &CharacterClosure,
    name: &str,
    animation: Option<&AnimationLink>,
    stock: &StockContent,
) -> Result<HashMap<PathBuf, Vec<u8>>> {
    let source_mesh = &closure.character.mesh;
    let mesh_name = format!("{name}Mesh");
    let mut files = HashMap::new();

    let slot_count = source_mesh.materials.len().max(closure.materials.len());
    let mut all_slots = Vec::with_capacity(slot_count);
    for i in 0..slot_count {
        let tex = closure.textures.get(i).and_then(Option::as_ref);
        let named = closure
            .materials
            .get(i)
            .and_then(Option::as_ref)
            .and_then(|m| m.base_color_map.clone())
            .or_else(|| tex.map(|t| t.name.clone()));
        all_slots.push(match (named, tex) {
            (Some(n), _) if stock.player_skins.contains(&n) => SlotTexture::Stock(n),
            (_, Some(t)) => match encode_tga(t) {
                Some(tga) => SlotTexture::Imported(t.name.clone(), tga),
                None => SlotTexture::None,
            },
            (Some(n), None) if !n.starts_with('<') => SlotTexture::Stock(n),
            _ => SlotTexture::None,
        });
    }

    // Keep only the slots a triangle uses, with the face texture second:
    // xPawn overwrites Skins[0] and Skins[1] with BodySkin and FaceSkin.
    let mut used = vec![0u32; slot_count];
    for s in &source_mesh.sections {
        if let Some(u) = used.get_mut(s.material_index.max(0) as usize) {
            *u += s.index_count / 3;
        }
    }
    let mut order: Vec<usize> = (0..slot_count).filter(|&i| used[i] > 0).collect();
    if let Some(face) = order
        .iter()
        .skip(1)
        .copied()
        .filter(|&i| all_slots[i].is_face())
        .max_by_key(|&i| used[i])
    {
        if !all_slots[order[0]].is_face() {
            order.retain(|&i| i != face);
            order.insert(1, face);
        }
    }
    let mut mesh = source_mesh.clone();
    for s in &mut mesh.sections {
        s.material_index = order
            .iter()
            .position(|&o| o as i32 == s.material_index)
            .unwrap_or(0) as i32;
    }
    mesh.materials = order
        .iter()
        .map(|&o| source_mesh.materials.get(o).cloned().unwrap_or_default())
        .collect();
    let mut taken: Vec<Option<SlotTexture>> = all_slots.into_iter().map(Some).collect();
    let slots: Vec<SlotTexture> = order.iter().map(|&o| taken[o].take().unwrap()).collect();

    for s in &slots {
        if let SlotTexture::Imported(t, tga) = s {
            files.insert(
                PathBuf::from(format!("{name}/Textures/{t}.tga")),
                tga.clone(),
            );
        }
    }
    let material_names: Vec<String> = slots
        .iter()
        .enumerate()
        .map(|(i, s)| match s {
            SlotTexture::Imported(n, _) | SlotTexture::Stock(n) => n.clone(),
            SlotTexture::None => format!("material_{i}"),
        })
        .collect();
    files.insert(
        PathBuf::from(format!("{name}/Models/{name}.psk")),
        export_psk(&mesh, &material_names)?,
    );

    // Import script.
    let mut uc = String::new();
    let _ = writeln!(
        uc,
        "// Generated by Unrealizer. Built by `ucc make` into System/{name}.u."
    );
    let _ = writeln!(uc, "class {name} extends Object;\n");
    if let Some(a) = animation {
        let _ = writeln!(uc, "#exec OBJ LOAD FILE=..\\Animations\\{}.ukx", a.package);
    }
    if slots.iter().any(|s| matches!(s, SlotTexture::Stock(_))) {
        let _ = writeln!(uc, "#exec OBJ LOAD FILE=..\\Textures\\PlayerSkins.utx");
    }
    let _ = writeln!(
        uc,
        "#exec MESH MODELIMPORT MESH={mesh_name} MODELFILE=Models\\{name}.psk LODSTYLE=10"
    );
    let placement = mesh
        .legacy_placement
        .unwrap_or(crate::ir::mesh::LegacyMeshPlacement {
            origin: [0.0; 3],
            rotation: [0; 3],
            scale: [1.0; 3],
        });
    let [ox, oy, oz] = placement.origin;
    let [pitch, yaw, roll] = placement.rotation;
    let _ = writeln!(
        uc,
        "#exec MESH ORIGIN MESH={mesh_name} X={ox} Y={oy} Z={oz} YAW={} PITCH={} ROLL={}",
        yaw >> 8,
        pitch >> 8,
        roll >> 8
    );
    let [sx, sy, sz] = placement.scale;
    let _ = writeln!(uc, "#exec MESH SCALE MESH={mesh_name} X={sx} Y={sy} Z={sz}");
    if let Some(a) = animation {
        let _ = writeln!(
            uc,
            "#exec MESH DEFAULTANIM MESH={mesh_name} ANIM={}.{}",
            a.package, a.animation
        );
    }
    for (i, s) in slots.iter().enumerate() {
        let texture = match s {
            SlotTexture::Imported(t, tga) => {
                // DXT-compress like the stock skins: DXT1 when the alpha
                // channel is unused, else DXT5.
                let opaque = tga[18..].chunks_exact(4).all(|px| px[3] == 255);
                let dxt = if opaque { "DXT=1 ALPHA=0" } else { "DXT=5" };
                let _ = writeln!(
                    uc,
                    "#exec TEXTURE IMPORT NAME={t} FILE=Textures\\{t}.tga GROUP=Skins MIPS=ON {dxt}"
                );
                t.clone()
            }
            SlotTexture::Stock(t) => format!("PlayerSkins.{t}"),
            SlotTexture::None => continue,
        };
        let _ = writeln!(
            uc,
            "#exec MESHMAP SETTEXTURE MESHMAP={mesh_name} NUM={i} TEXTURE={texture}"
        );
    }
    files.insert(
        PathBuf::from(format!("{name}/Classes/{name}.uc")),
        uc.into_bytes(),
    );

    // Player record. Skins[0]/[1] come from BodySkin/FaceSkin; the other
    // slots keep the defaults the import script set.
    let skin_ref = |i: usize| match slots.get(i) {
        Some(SlotTexture::Imported(t, _)) => Some(format!("{name}.{t}")),
        Some(SlotTexture::Stock(t)) => Some(format!("PlayerSkins.{t}")),
        _ => None,
    };
    let female = [&closure.character.name, &mesh.name]
        .into_iter()
        .chain(material_names.first())
        .any(|n| n.contains("Female"));
    let sex = if female { "Female" } else { "Male" };
    let mut player = format!(
        "Player=(DefaultName=\"{name}\",Mesh={name}.{mesh_name},Species={},Sex={sex}",
        stock.species.as_deref().unwrap_or("xGame.SPECIES_Human")
    );
    if let Some(b) = skin_ref(0) {
        let _ = write!(player, ",BodySkin={b}");
    }
    if let Some(f) = skin_ref(1) {
        let _ = write!(player, ",FaceSkin={f}");
    }
    if let Some(p) = &stock.portrait {
        let _ = write!(player, ",Portrait={p}");
    }
    player.push_str(",Menu=\"\")");
    files.insert(
        PathBuf::from(format!("System/{name}.upl")),
        format!("[Public]\r\n{player}\r\n").into_bytes(),
    );
    Ok(files)
}

/// Steps after the static mesh files are in place.
pub fn static_mesh_build_steps(name: &str, mesh: &str) -> Vec<String> {
    vec![
        format!(
            "In System/UT2004.ini, under [Editor.EditorEngine], add EditPackages={name} after the last EditPackages= line"
        ),
        format!("From the System folder run `ucc make` (Windows) or `./ucc-bin make` (Linux); it builds System/{name}.u"),
        format!("In UnrealEd, open {name}.u in the Static Mesh browser and place {name}.{mesh}"),
    ]
}

/// All install files for static mesh `closure` in UT2004 package `name`
/// (already sanitized), keyed by path relative to the UT2004 folder: the
/// mesh as ASE, its textures as TGA, and the `#exec` script `ucc make`
/// imports them with. Simple collision shapes become `MCDCX_` convex hull
/// objects in the ASE; without them UT2004 collides with the render
/// triangles.
pub fn static_mesh_files(
    closure: &crate::convert::map::StaticMeshClosure,
    name: &str,
) -> HashMap<PathBuf, Vec<u8>> {
    let mesh = &closure.mesh;
    let mesh_name = super::sanitize_name(&mesh.name);
    let mut files = HashMap::new();
    let mut uc = String::new();
    let _ = writeln!(
        uc,
        "// Generated by Unrealizer. Built by `ucc make` into System/{name}.u."
    );
    let _ = writeln!(
        uc,
        "class {name} extends Object;
"
    );
    let mut material_names = Vec::new();
    let mut imported = std::collections::HashSet::new();
    for i in 0..mesh.materials.len().max(1) {
        match closure.textures.get(i).and_then(Option::as_ref) {
            Some(t) => {
                let tex = super::sanitize_name(&t.name);
                if imported.insert(tex.clone()) {
                    if let Some(tga) = encode_tga(t) {
                        files.insert(PathBuf::from(format!("{name}/Textures/{tex}.tga")), tga);
                        let _ = writeln!(
                            uc,
                            "#exec TEXTURE IMPORT NAME={tex} FILE=Textures\\{tex}.tga GROUP=Skins MIPS=ON"
                        );
                    }
                }
                material_names.push(tex);
            }
            None => material_names.push(format!("material_{i}")),
        }
    }
    files.insert(
        PathBuf::from(format!("{name}/Models/{mesh_name}.ase")),
        crate::export::ase::export_ase(
            mesh,
            &material_names,
            &crate::convert::map::collision_meshes(closure, &format!("MCDCX_{mesh_name}")),
        )
        .into_bytes(),
    );
    let _ = writeln!(
        uc,
        "#exec STATICMESH IMPORT NAME={mesh_name} FILE=Models\\{mesh_name}.ase COLLISION=0"
    );
    files.insert(
        PathBuf::from(format!("{name}/Classes/{name}.uc")),
        uc.into_bytes(),
    );
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::closure::CharacterSource;
    use crate::ir::material::IrMaterial;
    use crate::ir::mesh::LegacyMeshPlacement;
    use crate::ir::{
        IrBone, IrCharacter, IrInfluence, IrMeshMaterial, IrMeshSection, IrTextureMip, IrVertex,
    };

    fn closure() -> CharacterClosure {
        let mut ch = IrCharacter::new("MercFemaleB");
        ch.skeleton.add_bone(IrBone::new("Bip01", -1));
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            let mut v = IrVertex::new(p, [0.0, 0.0]);
            v.influences.push(IrInfluence {
                bone: 0,
                weight: 1.0,
            });
            ch.mesh.add_vertex(v);
        }
        // Slot 0 (Merc body) and slot 2 (Egypt head) are used; slot 1
        // (Merc's replaced head) is not.
        ch.mesh.indices = vec![0, 1, 2, 2, 1, 0];
        ch.mesh.sections = vec![
            IrMeshSection {
                material_index: 0,
                first_index: 0,
                index_count: 3,
            },
            IrMeshSection {
                material_index: 2,
                first_index: 3,
                index_count: 3,
            },
        ];
        ch.mesh.materials = vec![IrMeshMaterial::default(); 3];
        ch.mesh.legacy_placement = Some(LegacyMeshPlacement {
            origin: [0.0, 0.0, 105.0],
            rotation: [0, -16384, 0],
            scale: [0.44; 3],
        });
        ch.sync_mesh_skeleton();
        let mut c = CharacterClosure::new(
            CharacterSource::Mixed {
                name: "NightMerc".into(),
                sources: vec![],
            },
            ch,
        );
        let mut body = IrMaterial::new("slot_0");
        body.base_color_map = Some("MercFemaleBBodyA".into());
        let mut merc_head = IrMaterial::new("slot_1");
        merc_head.base_color_map = Some("MercFemaleBHeadA".into());
        c.materials = vec![Some(body), Some(merc_head), Some(IrMaterial::new("slot_2"))];
        let mut face = IrTexture::new("EgyptFemaleAHeadA");
        face.push_mip(IrTextureMip::new(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]).unwrap())
            .unwrap();
        c.textures = vec![None, None, Some(face)];
        c
    }

    #[test]
    fn writes_script_psk_skins_and_player_record() {
        let anim = AnimationLink {
            package: "HumanFemaleA".into(),
            animation: "BipedFemaleA".into(),
        };
        let stock = StockContent {
            player_skins: HashSet::new(),
            portrait: Some("PlayerPictures.cEgyptFemaleA".into()),
            species: Some("xGame.SPECIES_Merc".into()),
        };
        let files = character_files(&closure(), "NightMerc", Some(&anim), &stock).unwrap();
        let mut paths: Vec<String> = files.keys().map(|p| p.display().to_string()).collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "NightMerc/Classes/NightMerc.uc",
                "NightMerc/Models/NightMerc.psk",
                "NightMerc/Textures/EgyptFemaleAHeadA.tga",
                "System/NightMerc.upl",
            ]
        );
        let uc = String::from_utf8(files[&PathBuf::from("NightMerc/Classes/NightMerc.uc")].clone())
            .unwrap();
        for line in [
            "class NightMerc extends Object;",
            "#exec OBJ LOAD FILE=..\\Animations\\HumanFemaleA.ukx",
            "#exec OBJ LOAD FILE=..\\Textures\\PlayerSkins.utx",
            "#exec MESH MODELIMPORT MESH=NightMercMesh MODELFILE=Models\\NightMerc.psk LODSTYLE=10",
            "#exec MESH ORIGIN MESH=NightMercMesh X=0 Y=0 Z=105 YAW=-64 PITCH=0 ROLL=0",
            "#exec MESH SCALE MESH=NightMercMesh X=0.44 Y=0.44 Z=0.44",
            "#exec MESH DEFAULTANIM MESH=NightMercMesh ANIM=HumanFemaleA.BipedFemaleA",
            "#exec MESHMAP SETTEXTURE MESHMAP=NightMercMesh NUM=0 TEXTURE=PlayerSkins.MercFemaleBBodyA",
            "#exec TEXTURE IMPORT NAME=EgyptFemaleAHeadA FILE=Textures\\EgyptFemaleAHeadA.tga GROUP=Skins MIPS=ON DXT=5",
            "#exec MESHMAP SETTEXTURE MESHMAP=NightMercMesh NUM=1 TEXTURE=EgyptFemaleAHeadA",
        ] {
            assert!(uc.contains(line), "missing `{line}` in\n{uc}");
        }
        let upl = String::from_utf8(files[&PathBuf::from("System/NightMerc.upl")].clone()).unwrap();
        assert!(upl.starts_with(
            "[Public]\r\nPlayer=(DefaultName=\"NightMerc\",Mesh=NightMerc.NightMercMesh,"
        ));
        assert!(upl.contains(
            "BodySkin=PlayerSkins.MercFemaleBBodyA,FaceSkin=NightMerc.EgyptFemaleAHeadA"
        ));
        assert!(upl.contains("Sex=Female"));
        assert!(upl.contains(",Portrait=PlayerPictures.cEgyptFemaleA,"));
        assert!(upl.contains(",Species=xGame.SPECIES_Merc,"));
        assert!(
            !uc.contains("MercFemaleBHeadA"),
            "unused slot dropped:\n{uc}"
        );
        // TGA: 2x1, BGRA, bottom-up.
        let tga = &files[&PathBuf::from("NightMerc/Textures/EgyptFemaleAHeadA.tga")];
        assert_eq!(tga.len(), 18 + 8);
        assert_eq!(&tga[18..22], &[3, 2, 1, 4]);
    }

    #[test]
    fn static_mesh_files_import_textures_then_the_ase() {
        use crate::convert::map::StaticMeshClosure;
        let c = closure();
        let mut mesh = c.character.mesh.clone();
        mesh.name = "S_Crate".into();
        for v in &mut mesh.vertices {
            v.influences.clear();
        }
        let sm = StaticMeshClosure {
            mesh,
            materials: c.materials.clone(),
            textures: c.textures.clone(),
            texture_status: Vec::new(),
            collision: Vec::new(),
            normal_textures: Vec::new(),
            hulls: vec![crate::assets::ue3::static_mesh::ConvexHull {
                vertices: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                triangles: vec![[0, 1, 2], [0, 3, 1], [0, 2, 3], [1, 3, 2]],
            }],
        };
        let files = static_mesh_files(&sm, "S_CratePkg");
        let uc =
            String::from_utf8(files[&PathBuf::from("S_CratePkg/Classes/S_CratePkg.uc")].clone())
                .unwrap();
        let tex = uc
            .find(
                "#exec TEXTURE IMPORT NAME=EgyptFemaleAHeadA FILE=Textures\\EgyptFemaleAHeadA.tga",
            )
            .unwrap();
        let mesh = uc
            .find("#exec STATICMESH IMPORT NAME=S_Crate FILE=Models\\S_Crate.ase")
            .unwrap();
        assert!(tex < mesh, "textures must exist before the mesh import");
        let ase = String::from_utf8(files[&PathBuf::from("S_CratePkg/Models/S_Crate.ase")].clone())
            .unwrap();
        assert!(ase.contains("*SUBMATERIAL 0 {\n\t\t\t*MATERIAL_NAME \"material_0\""));
        assert!(ase.contains("*MATERIAL_NAME \"EgyptFemaleAHeadA\""));
        assert!(ase.contains("*MESH_MTLID 2"));
        assert!(ase.contains("*NODE_NAME \"MCDCX_S_Crate_00\""));
        assert_eq!(ase.matches("*GEOMOBJECT").count(), 2);
        assert!(files.contains_key(&PathBuf::from("S_CratePkg/Textures/EgyptFemaleAHeadA.tga")));
    }

    #[test]
    fn stock_skins_are_referenced_not_imported() {
        let mut c = closure();
        // The Egypt head now comes with pixels but is also a stock skin.
        let stock = StockContent {
            player_skins: HashSet::from(["EgyptFemaleAHeadA".to_string()]),
            portrait: None,
            species: None,
        };
        c.materials[2].as_mut().unwrap().base_color_map = Some("EgyptFemaleAHeadA".into());
        let files = character_files(&c, "NightMerc", None, &stock).unwrap();
        assert!(!files
            .keys()
            .any(|p| p.extension().is_some_and(|x| x == "tga")));
        let uc = String::from_utf8(files[&PathBuf::from("NightMerc/Classes/NightMerc.uc")].clone())
            .unwrap();
        assert!(
            uc.contains("NUM=1 TEXTURE=PlayerSkins.EgyptFemaleAHeadA"),
            "{uc}"
        );
        assert!(!uc.contains("TEXTURE IMPORT"));
        let upl = String::from_utf8(files[&PathBuf::from("System/NightMerc.upl")].clone()).unwrap();
        assert!(upl.contains("FaceSkin=PlayerSkins.EgyptFemaleAHeadA"));
        assert!(!upl.contains("Portrait="));
        assert!(upl.contains("Species=xGame.SPECIES_Human"));
    }

    #[test]
    fn reads_portrait_and_species_from_stock_player_records() {
        let root = std::env::temp_dir().join(format!("unrealizer-upl-{}", std::process::id()));
        std::fs::create_dir_all(root.join("System")).unwrap();
        // Shaped like the stock xplayersL1.upl records.
        std::fs::write(
            root.join("System/xplayersL1.upl"),
            "[Public]\r\n\
             Player=(DefaultName=\"Diva\",Mesh=HumanFemaleA.EgyptFemaleA,species=xGame.SPECIES_Egypt,Portrait=PlayerPictures.cEgyptFemaleAA,Sex=Female,Menu=\"\")\r\n\
             Player=(DefaultName=\"Sapphire\",Mesh=HumanFemaleA.MercFemaleB,species=xGame.SPECIES_Merc,Portrait=PlayerPictures.cMercFemaleBA,Sex=Female,Menu=\"SP\")\r\n",
        )
        .unwrap();
        let s = stock_content(
            &root,
            Some("HumanFemaleA.MercFemaleB"),
            Some("humanfemalea.egyptfemalea"),
        );
        assert_eq!(s.portrait.as_deref(), Some("PlayerPictures.cEgyptFemaleAA"));
        assert_eq!(s.species.as_deref(), Some("xGame.SPECIES_Merc"));
        assert!(s.player_skins.is_empty());
        let s = stock_content(&root, None, Some("HumanFemaleA.Nobody"));
        assert_eq!((s.portrait, s.species), (None, None));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ini_step_is_skipped_once_the_package_is_listed() {
        let root = std::env::temp_dir().join(format!("unrealizer-ini-{}", std::process::id()));
        std::fs::create_dir_all(root.join("System")).unwrap();
        assert_eq!(build_steps(&root, "NightMerc").len(), 3);
        std::fs::write(
            root.join("System/UT2004.ini"),
            "[Editor.EditorEngine]\r\nEditPackages=AssaultBP\r\nEditPackages=NightMerc\r\n",
        )
        .unwrap();
        let steps = build_steps(&root, "NightMerc");
        assert_eq!(steps.len(), 2);
        assert!(steps[0].contains("ucc make"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
