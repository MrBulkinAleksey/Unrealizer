# Unrealizer findings (hard-won facts)

Facts that cost a debugging session or a real-sample check to learn. Each entry
says how it was verified. Newest first inside each section. Stage evidence
lives in `stages/*/output/`; this file is the short form for the Unreal canon
(`unreal_canon`, corpus `formats`), synced with `scripts/sync_project_canon.py`.

## UE4 / UE5 packages

- **The summary layout is fully gated by three versions** (`LegacyFileVersion`,
  `FileVersionUE4`, `FileVersionUE5`) plus the editor bit
  (`PackageFlags & 0x8000_0000 == 0`). Guessing table strides breaks on real
  files; read every field in order. Exact layout and gate table:
  `stages/01-foundation/references/ue4-ue5-package-layout.md`. Verified
  2026-10-20: a decoder built from it parsed all 886 `.uasset` files in the NAS
  `UC2004_UE5` and `Tron2_UE5` projects, with the summary ending exactly at
  `NameOffset` and the export table ending exactly at `DependsOffset`.
- **UE 5.4+ (`LegacyFileVersion` -9, `ue5` >= 1016) moved fields.** `SavedHash`
  (20 bytes) and `TotalHeaderSize` come *before* the custom-version list, and
  the package `Guid` is gone. Older readers that assume the UE4 order shift
  every later field. Real UE 5.7 editor saves carry ue4 522 / ue5 1018.
- **UE5 packages still carry `FileVersionUE4` = 522.** A UE5 fixture with
  ue4 = 0 takes the oldest layout for every ue4-gated field and does not
  match real files. Fixtures now use 522.
- **Entry sizes are a quick sanity check.** `FObjectImport`: 40 bytes in a UE
  5.7 editor save, 36 in UE 4.27 editor, 28 in UE 4.27 cooked. `FObjectExport`:
  112 bytes in UE 5.7, 104 in UE 4.27.
- **Unversioned packages (ue4 = ue5 = 0, from `-unversioned` cooks, common in
  shipped games) carry no layout version.** They need the game's engine
  version from outside the file (CUE4Parse takes it as a setting). With 0
  every gate reads false and a reader silently takes the pre-4.0 layout, so
  ours now refuses them with a clear "unversioned" error (2026-11-29).
- **`PKG_UnversionedProperties` (0x2000) also changes the export table.** The
  16-byte ScriptSerialization start/end offsets (ue5 >= 1010) are present only
  when that flag is clear. The name-table hash pair exists only at
  ue4 >= 504 (NAME_HASHES_SERIALIZED).
- **CUE4Parse reads an older-UE4 `NumTextureAllocations` field** when
  `LegacyFileVersion` > -7. Our reader skips it the same way; unverified on a
  real pre-4.27 file.
- **No `AnimSequence` exists in either NAS UE5 project** (census 2026-10-20: 114
  Skeleton, 114 SkeletalMesh, 0 AnimSequence). An AnimSequence reference must
  come from a fresh UE 5.x editor save.
- **Cooked writer layout (2026-10-20):** we write -7 / ue4 522 / licensee 0,
  flags `0x8000_0200`, in UE's own file order: summary, names, imports (28 B
  each), exports (104 B each), depends map, then payloads. `TotalHeaderSize` =
  first payload offset; `BulkDataStartOffset` = file length;
  `FirstExportDependency` = -1 with four zero dependency counts. An earlier
  writer patched i32 summary offsets with 8-byte `usize` writes, which smashed
  the next field. Summary offsets are i32 patches; export SerialSize /
  SerialOffset are i64 at ue4 >= 511 and are patched as 8 bytes.
- **Our cooked writer is layout-valid but not yet UE-loadable** (review
  2026-11-29): exports use ObjectFlags 0x40 (RF_Transient; UE wants
  RF_Public|RF_Standalone 0x3), class imports name `CoreUObject` / the class
  itself with Outer 0 (UE wants ClassPackage `/Script/CoreUObject`, ClassName
  `Class`, Outer = a `/Script/Engine` Package import), non-struct exports set
  a SuperIndex (should be 0), and the custom-version list is empty. Fix these
  before claiming a package loads in UE.
- **A cooked `.uasset` is not editor source.** UnrealEd will not open our
  cooked texture as an editable asset; import the companion PNG instead.

- **UE 5.4+ property tags are a different format** (ue5 >= 1012,
  PROPERTY_TAG_COMPLETE_TYPE_NAME). The type is a tree of FName + child
  count nodes (`ArrayProperty(StructProperty(BoneNode(/Script/Engine)))`),
  followed by i32 Size and a u8 flag byte; ArrayIndex and PropertyGuid
  appear only when their flag bit is set. Our classic UE4 tag reader misreads
  every UE 5.4+ asset. Exports also start with a 1-byte class
  serialization-control field from ue5 >= 1011. Verified on the UE 5.7
  Skeleton sample (2026-11-29).
- **UE5 Skeleton payloads round-trip byte for byte** with
  `assets::ue5::skeleton` (UE 5.7 sample, 54 bones). Bind poses are f64
  FTransforms (rotation, translation, scale) from ue5 >= 1004; editor
  packages add an FString ExportName per bone. Exact layout in the layout
  doc's USkeleton section.

## UE3 packages

- UE3 tables need `HeadersSize`, an i32 `PackageGroup`, i32 FNames, and an
  export tail (ComponentMap, ExportFlags, NetObjectCount + Guid, one unknown
  i32). Validated on UT3 `CH_Krall_Cine.upk` (v512: 261 names, 59 exports,
  27 imports).
- Every UE3 export starts with an i32 `NetIndex` (ArVer >= 322) before the
  property list.
- UE3 `FPropertyTag`: `Size` is the whole payload (an `ArrayProperty`'s
  count included), every tag with `Size > 0` has a payload (static-array
  elements too), `BoolProperty` stores its value after `ArrayIndex` (i32
  below ArVer 673, byte after), `ByteProperty` adds an `EnumName` FName from
  ArVer 633. Struct elements of dynamic arrays are tagged lists.
- `TArray::BulkSerialize` (index buffers, GPU skin vertices) has an i32
  `ElementSize` before the count from ArVer 453. `VJointPos` is just
  orientation + position from ArVer 224.
- UT3 skeletal meshes (v512): LOD = Sections, index bulk array, `f68`
  (u16), UsedBones, `f74` (bytes), Chunks, Size, NumVertices, Edges (16 B),
  RequiredBones, FWordBulkData (header + inline), GPU skin (bUseFull
  PrecisionUVs i32, bulk array of `FGPUVert3Half/Float`; position first below
  ArVer 592; PC never uses packed positions). GPU vertex bone indices go
  through the owning chunk's bone map. Only LOD 0 is read.
- UE3 non-root bind rotations are inverted relative to UE1/2 and to UE3
  animation keys: flip W for every bone but the root (UEViewer ConvertMesh).
- UT3 animations: no native RawAnimData before ArVer 577. Single-key rotation
  tracks have no Mins/Ranges; multi-key ones always do before ArVer 761.
  Rotation and translation channels have independent key counts.
- UT3 cooked textures: top mips may be `.tfc`-stored or unused; decode the
  inline chain. Compressed bulk holds one (compressed, uncompressed) size
  pair per block after the summary.
- Material diffuse: follow `DiffuseColor.Expression` through expression
  inputs to the first `MaterialExpressionTextureSample*`; fall back to
  `ReferencedTextures` with a `_D` name. MICs: diffuse-named texture
  parameter, else `Parent`.
- Batch 2026-12-01: all 27 skeletal meshes in UT3 `CookedPC/Weapons/WP_*.upk`
  convert (`convert --asset <mesh> --to gltf`) with 0 glTF validator errors;
  25 resolve every slot texture. Sockets become bone child nodes.
- Streamed `.tfc` texture data is reported as unsupported, not guessed.
- UT3 `UStaticMesh` (ArVer 472..685, UEViewer `UStaticMesh3::Serialize`):
  props, `Bounds` (28 B), `BodySetup` (object ref), bulk `kDOPNodes`, bulk
  `kDOPTriangles` (4 x u16: three vertex indices + material = the collision
  triangles, indexing the LOD 0 vertices), `InternalVersion`, a name array
  when InternalVersion >= 17 below ArVer 593, then the LODs. LOD:
  `FUntypedBulkData` (skip), sections (9 i32 at v512: Material, f10, f14,
  bEnableShadowCasting, FirstIndex, NumFaces, MinVertex, MaxVertex, Index;
  ArVer >= 514 adds an int-pair array), position stream (VertexSize,
  NumVerts, bulk FVector), UV stream (NumTexCoords, ItemSize, NumVerts,
  bUseFullPrecisionUVs, bulk items: packed tangent + normal, a 4 B colour for
  ArVer 434..614, then float or half UVs), colour stream (ArVer >= 615),
  shadow-volume stream (below 686), NumVerts, bulk u16 indices. Sections with
  NumFaces 0 exist and must not become empty glTF primitives.
- **UT3 whole-package compression & console packages (`2026-12-01`)**:
  - Cooked UE3 packages with `PKG_StoreCompressed` (`0x02000000`, `*_SF.upk`,
    `.ut3` maps, `*_LOC_*.upk`, `Core.u`/`Engine.u`, plus PS3 `.XXX` and Xbox
    360 `.xxx`) store an uncompressed summary up to `NameOffset` (`105`) and
    `CompressedChunks` holding `FCompressedChunkHeader` streams (LZO `0x2` on PC,
    Zlib `0x1` on PS3 with 64 KB blocks, LZX `0x4` on Xbox 360 with 128 KB
    blocks). `Package::read_bytes` decompresses them and clears
    `PKG_StoreCompressed`, making 953/953 Steam UT3 PC packages readable.
  - Console big-endian UE3 headers pack `(licensee << 16) | version` as a single
    32-bit `u32` (not two `u16`s): PS3 `0x00000200` (`v512`) and Xbox 360
    `0x00000202` (`v514`).
  - Xbox 360 `XMemCompress` LZX framing uses big-endian chunk headers (2-byte
    `u16` compressed length for 32 KB blocks, or `0xFF` + big-endian `u16`
    uncompressed + `u16` compressed lengths). Big-endian Xbox 360 v514 `FObjectExport`
    omits `ComponentMap` (68 bytes vs PS3/PC v512 72 bytes); UE3 `.ut3` maps
    can hold 65–280 `ComponentMap` entries (`implausible` cap raised to `65_536`).
  - Verified (`2026-12-01`): PS3 `CH_IRONGUARD_MALE_SF.XXX` / `MALE2_SF.XXX`,
    `CORE.XXX`, `DM-DECK.XXX` and Xbox 360 `CH_IRNM_Blaine_SF.xxx`, `Core.xxx`,
    `DM-Sanctuary.xxx` open and convert skeletal characters (`1134`/`4453` verts).
    PS3 inline `Texture2D` mips decode linearly as RSX DXT (`155` PNGs from
    `CH_IRONGUARD_MALE_SF.XXX`), and Xbox 360 inline `Texture2D` mips untile
    cleanly via `XGAddress2DTiledOffset` with 16/32-bit byte swaps (`18/18` PNGs
    in `CH_IRNM_Blaine_SF.xxx` + `2/2` character textures resolved). Both consoles
    also ship `Textures.tfc` / `CharTextures.tfc` for full-res streamed mips.
  - UT3 audio (`2026-12-01`): all 17 `Sounds/INT/*.upk` wave packs export
    2,036 `.ogg` files (`0` failed); PS3 exports raw Sony `.msf` (`4D 53 46 02`,
    `28`/`98` files on `DM-DECK_LOC_INT`/`DM-DECK`), Xbox 360 exports raw `.xma`
    (`18`/`67` files on `DM-Diesel_LOC_int`/`DM-Sanctuary`).
  - UT3 static meshes (`2026-12-01`): PC `Environments/*.upk` and PS3 v512
    `DM-DECK.XXX --asset S_EV_FogSheet_01` convert cleanly; Xbox 360 v514
    `DM-Sanctuary.xxx` hits `implausible array count -1023410176` (`StaticMesh`
    LOD layout at v514 needs investigation).
- **UT2004 `.utx` edge cases (`2026-12-01`)**: trailing tiny mips (`1x1`/`2x1`)
  in DXT textures can be 0 bytes (`Albatross_architecture.utx`,
  `InterfaceContent.utx`, `MapThumbnails.utx`, `PC_UrbanTex.utx`), and some
  `Texture` exports (`X_jm-prefabs.utx`) have empty mip chains; skipping empty
  tail mips and placeholder textures allows all 5 packages to export cleanly.
- UT3 simple collision lives in the mesh's `RB_BodySetup`:
  `AggGeom` (`KAggregateGeom`) holds `ConvexElems` (tagged structs:
  `VertexData` = FVector array, `FaceTriData` = int triangles, plus cooked
  plane/edge data) and `BoxElems` (`TM` FMatrix rows X/Y/Z/origin, full
  extents `X`/`Y`/`Z`). Unrealizer exports these as `UCX_<mesh>_NN` glTF
  nodes (UE4/5 collision prefix) and `MCDCX_<mesh>_NN` ASE objects (UT2004).
  Sphere/capsule elements are not converted yet.
- UT3 normal maps: the material's `Normal` input (or a `normal`-named MIC
  parameter, or an `_N` referenced texture). Unreal normal maps are
  DirectX (Y down): glTF `normalTexture` gets green flipped, and Z rebuilt
  when the map has only X/Y (blue all 0).
- Cooked UT3 materials and textures often live in another package
  (`HU_Deco` meshes use `HU_Deco_Materials`, ...): follow the import's
  outermost package to `<Name>.upk` anywhere under `CookedPC/`.
- Batch 2026-12-01: all 1,967 static meshes in UT3
  `CookedPC/Environments/*.upk` (138 packages) convert with 0 glTF validator
  errors; 1,872 have every slot textured (2,179 of 2,278 slots; 72 slots
  have no material), 1,630 carry 3,711 collision hulls.

## Static mesh write-back

- UT2004 (`convert --asset <mesh> --to ut2004 -o <UT2004 folder>`): writes
  `<Mesh>Pkg/Models/<Mesh>.ase`, `<Mesh>Pkg/Textures/*.tga` and
  `<Mesh>Pkg/Classes/<Mesh>Pkg.uc` (`#exec TEXTURE IMPORT`, then
  `#exec STATICMESH IMPORT NAME=<Mesh> FILE=Models\<Mesh>.ase COLLISION=0`);
  `ucc make` builds `System/<Mesh>Pkg.u`. The package is not named after the
  mesh because a class and a mesh cannot share a name in one package.
- ASE axes: Max is right-handed Z-up, Unreal left-handed Z-up, so the writer
  negates Y (the importer flips it back) and keeps index order, as the glTF
  writer does for its Y/Z swap. UVs are written V-up (`1 - v`). Not yet
  checked in UnrealEd/`ucc`: verify orientation and facing on the first
  in-game import.
- UE5: the glTF folder from `--to gltf` is the hand-off. Unreal's importers
  treat `UCX_`-prefixed meshes as convex collision; not yet checked with
  UE 5.x glTF (Interchange) import.

## Telling the games apart (`unrealizer scan`, 2026-12-01)

- **UC2 packages (version 145-151, licensee 0/1) have no compact index.**
  Table FName indices, FString lengths and array counts are int32; from 150
  the import/export `PackageIndex` is int16, and export class/super values
  are int32 that fit in int16 (UE Viewer `Serialize2X`). With this, `info`
  and `list` read `K_Female.ukx`, `T_CharacterSkins.utx`, `DM-Praxis.unr`.
  Object data: see "UC2, Unreal II and UC1 object data" below.
- **UC1 names are `u16 len + chars + NUL + u32 flags`** (version 119,
  licensee 28/30). Verified on `test-assets/uc1/AdriftML.utx` and all 139
  packages in UC1's `System/XBoxGame.umd`. Textures and animation keys:
  see "UC2, Unreal II and UC1 object data" below.
- **UMOD (`.umod`, `.ut4mod`, console `.umd`)**: 20-byte trailer `magic
  0x9FE3C5A3, dir_offset, file_size, version, crc`; compact count, then per
  file compact name length + name + NUL, `u32 offset, size, flags`. The first
  stored file is often a package, so test for the trailer before the package
  tag. Bonus Pack 4 stores both `System\` and `system\`; unpack keeps the
  first spelling. Checked on `UTBonusPack4.umod` (19 files) and UC1
  `XBoxGame.umd` (139 files).
- **UT2004 is not only version 118-128**: its Steam install has 30 `.utx`
  at version 99 (UT2003 development saves, which our header code calls UE1)
  and `Sounds/Announcer.uax` at 68. Identify by install folder first. No UE1
  game wrote 70-99, so 70-99 is reported as UT2003/UT2004.
- **Unreal II (110/2481, 2609)**: tables and object data convert (maps,
  static meshes, textures, sounds). Characters are Golem `.gem` (`LGEM` magic).
- **UT99 Bonus Pack 4 `SkeletalChars.u` holds UE1 `SkeletalMesh` exports**
  (NewXan, WarMachineBoss); our UE1 path reads only LodMesh/Mesh.

## UC2, Unreal II and UC1 object data (2026-12-01)

- **UC2 property tags** start with a `UseObject` byte (version >= 148). A
  tag of `01 00000000` (UseObject set, object 0) is "None": that is how every
  struct property's inner tag list ends (`Region` = `PointRegion` holding
  `Zone`, `iLeaf`, `ZoneNumber`). Level URL strings use int32 lengths.
- **UC2 actors in a state** (`RF_HasStack`) store the `FStateFrame` code
  offset as 16 bits, not a compact index. Before this, every
  `StaticMeshActor` in `DM-Praxis.unr` failed (399 of 1215 actors read).
- **UC2 textures** read with the int32 indices; `T_CharacterSkins.utx` has a
  `Format` property (8 = DXT5) and all 225 textures export. The alpha
  channel is a mask, so diffuse PNGs look sparse in viewers that show alpha.
- **UC2 skeletal meshes**: from version 136 one int precedes the LOD models,
  and each `FStaticLODModel` ends with three vectors (>= 136), sections,
  shorts, an int, an `FUC2Unk1` vertex block (licensee 0: 64-byte items, 3+3+1+1+8
  ints) and `FUC2Unk2` groups (>= 128). The base `Points`/`Wedges`/
  `Triangles`/`VertInfluences` are present, so geometry comes from them. All
  22 meshes in `K_Female.ukx` convert. Mesh texture refs are null; the skin
  is the skin package's `<Mesh>_Diffuse` (5 of 22 match by name).
- **UC2 animation (>= 147)**: `FNamedBone` adds a vector (>= 130) and byte
  (>= 132). Moves are a byte buffer (`DataSize`, plus a flag on licensee 1
  meaning "in an .xpr"), then the motion chunk headers (analog tracks carry
  only `Flags`, flex tracks only their type), then per array its byte size;
  keys come from the buffer in the same order. Type 4 maps to 3 from
  version 130. 197 sequences read from `K_Female.ukx`; frame 0 quaternions
  sit within 0.01 (median 1 - |dot|) of the bind pose.
- **UC2 static meshes** add `f120, VectorScale, 4 ints` (>= 135) and
  `VectorBase` (>= 137) after the second bounding box. On licensee 0 the
  streams are the plain UT2004 ones (UE Viewer's int-packed reading is for
  licensee 1, and it then loads geometry from `.xpr`). Index buffers are
  triangle strips; `NumFaces` counts indices. Read as lists they leave half
  the faces missing; as strips the `DM-Praxis.unr` tube closes.
- **Unreal II** textures carry one extra byte (equal to `TextureType`)
  between the properties and the mip array. BSP nodes have 16 more bytes
  after `ExclusiveSphereBound` (zero in `PD_Hell.un2`). Version-110 static
  meshes already use the version-112 layout (`AsteroidA` reads 479 verts,
  800 tris).
- **UC1 textures** ship the 64x64 top mip with zero bytes; start at the first
  mip with data (as UE Viewer does for `DemoPlayerSkins.utx`).
- **UC1 animation keys** are shorts: quaternions / 16383, positions / 100
  (UE Viewer `AnalogTrack::SerializeUC1`). Not yet checked on the
  `XBoxGame.umd` packages.
- **Golem `.gem`** (`Aida.gem`): `LGEM` skeletal container — now natively decoded (see "Unreal II Golem (`.gem` / `LGEM`), 2026-12-01" below).

## UE2 (UT2004 / UC2) characters

- **Load characters by name.** In `HumanFemaleA.ukx` the first SkeletalMesh
  export is `MercFemaleB` (31 bones); the tracer `MercFemaleA` has 39 bones,
  89 anims (`BipedFemaleA`), 2490 verts, 2 slots. Unnamed loads give the wrong
  mesh.
- **Skins live in another package.** `MercFemaleA` slot textures
  (`MercFemaleABodyA`, `MercFemaleAHeadA`) are imports resolved from the live
  UT2004 `Textures/PlayerSkins.utx`. `DemoPlayerSkins.utx` uses different
  names (`MercFem1_Body`) and does not resolve them.
- `IrMeshMaterial.texture_ref` on real UE2 meshes is a package `ObjectRef`
  (usually a negative import), not a slot index. `validate_closure` still
  assumes a slot index; do not run it on real UE2 closures.
- **UC2 textures omit the `Format` property.** Infer it from the base mip's
  byte count (4 Bpp RGBA8, 3 Bpp RGB8, 1 Bpp P8, 0.5 Bpp block-aligned DXT1).
  Palette-less P8 gets the engine's grayscale ramp (`UTexture::PostLoad`).
  Verified on 419 textures from `UC2PlayerPictures.utx` and
  `UC2PlayerSkins.utx`.
- UE1 and UE2 disagree on texture format codes: UE1 6/7 = DXT3/DXT5, UE2 7/8
  (per UEViewer `GetTexturePixelFormat`).
- Legacy `EPolyFlags` used for blend mode: Masked 0x02, Translucent 0x04,
  Modulated 0x40, AlphaBlend 0x20000. PBR defaults when the source has no
  maps: roughness 0.8, metallic 0.0, reported on `FidelityReport.defaulted`.
- `PD_Hell.un2` is Unreal II v110 (pre-112 StaticMesh layout); UT2004 `.usx`
  samples are v126.
- **Unreal II Steam (v110, licensee `2481` and `2609`)**: both licensee
  versions use the same 1-byte `UTexture` tail and 16-byte BSP node extra.
  `GraysonT.utx`, `JungleT.utx`, and `SulferonT.utx` use `Format = 10`
  (`TEXF_G16`, 16-bit LE grayscale -> high-byte grayscale RGBA8). `GrantT.utx`
  contains only `FinalBlend` wrappers and 0 `Texture` exports; `M09a.usx`
  is an empty 0-export stub. Verified on Steam Unreal II (2026-12-01): 47/47
  `.un2` maps, 34/35 `.usx` static meshes (`M09a.usx` empty), 55/57 `.utx`
  bitmap packages (other 2 FX/material-only), and 77/77 `.uax` sounds convert.
- **UC1 (`XBoxGame.umd`) and UC2 (2026-12-01)**: unpacking `XBoxGame.umd` yields
  139 readable v119 (`lic=28/30`) packages; all 7/7 `.ukx` characters and 88/91
  `.utx` texture packages export (`CheckerFXUC.utx` is `TexPanner`-only,
  `DefaultFluid.utx`/`gooseFX.utx` have 0 exports), while 3/3 Xbox `.usx` and
  16/16 stub `.uax` (audio is in XACT `.xwb/.xsb`) remain unsupported. UC2 PC
  spot-checks (`K_Female.ukx`, `K_Male.ukx`, `K_Liandri.ukx`,
  `S_LI_Architecture.usx`, `CTF-Judgment.unr`, `CIN_Stadium_Tex.utx`) convert
  cleanly; `XboxStaticMeshes/*.usx` (`lic=1`) fail cleanly because geometry
  lives in `.xpr`.
- Known gap: UT2004 `WarfareFonts.utx` fails on an FString property holding a
  lone-surrogate UTF-16 code unit.
- **UE1-3 IR bone rotations are Unreal's legacy quaternions**, inverted for
  every non-root bone; `IrSkeleton::global_bind_matrices` on a UE2 skeleton
  puts MercFemaleB's head bone at x=62 while its head vertices are at z=200.
  Conjugate non-root rotations first (`mixer::retarget::bind_positions` with
  `BindConvention::LegacyUnreal`). The UE5 reader stores standard rotations,
  so the glTF exporter (which assumes legacy) gives wrong joints for a UE5
  skeleton: checked 2026-12-01, `nf_b_foot_R` lands at glTF y=2.8 m instead
  of 0.18 m.

- **UT2004 player meshes are placed by `ULodMesh` fields, not the skeleton.**
  HumanFemaleA meshes: `MeshOrigin` (0, 0, 105), `RotOrigin` yaw -16384,
  `MeshScale` 0.44. Now kept as `IrSkeletalMesh::legacy_placement`; the
  UT2004 `#exec MESH ORIGIN` takes yaw/pitch/roll as `RotOrigin >> 8`.
- **No hand-written UE2 skeletal meshes.** `FStaticLODModel::SkinningData`
  (UEViewer `UnMesh2.h`: "floating stream format") is undocumented, so a
  playable UT2004 mesh comes from `ucc make` importing a PSK, not from a
  package writer.

## UE1 (UT99 / Unreal) vertex meshes

- **`LodMesh` and `Mesh` exports convert to glTF morph targets.** Every frame
  is a full set of packed `FMeshVert` words (X:11, Y:11, Z:10 signed, raw
  integers, no /8 scaling unlike the `.3d` files). The in-game pose is
  `RotOrigin * ((v - MeshOrigin) * MeshScale)`. Wedge indices skip the
  `SpecialVerts` block at the start of each frame. Verified 2026-11-30: all
  542 `LodMesh`/`Mesh` exports in UT99 `BotPack.u` (198), `UnrealShare.u`
  (232) and `UnrealI.u` (112) convert; all 50 in `UPak.u` parse in tests.
- **UE1 vertex-mesh triangles must be re-wound for glTF.** With the exporter's
  Y/Z swap, raw winding gives negative signed volume on 50 of 50 `UPak.u`
  meshes; swapping corners 0 and 1 fixes it.
- **UT99 player models carry no mesh textures.** The player class whose
  `Mesh` default is the model (`TMale2` for `Soldier`) names the skin in
  `DefaultSkinName` ("SoldierSkins.blkt"), and the game script assigns
  `<skin><n>` per slot, with face variants like `blkt4Malcom`. The converter
  does the same: slot texture index *i* draws `Blkt<i+k>` (k = 0 or 1,
  whichever resolves more), loading the skin package from the `Textures`
  folder. Soldier, Commando, FCommando, SGirl and Boss come out fully
  textured. Classes that set `MultiSkins`/`Skin` instead are honoured too.

- **UT99 Dreamcast (`BOTPACK.U`, `DCEXTRA.U`, `DCTEX.UTX`, `DCMINITEX.UTX`,
  `*.UNR`, `*.PVR`, `*.ADX`)**:
  - `.UNR` maps (`DM_BARRICADE_DC`, `DOM_HOOD_DC`) are standard UE1 v69 packages
    and convert directly; `*.DAT` (`ENTRY.DAT`, `DM_DECK16_DC.DAT`) are
    interleaved linear-load streams (`UMOD` magic at offset 0 for `ENTRY.DAT`,
    dependency headers injected mid-stream in `*_DC.DAT`).
  - `.UTX` mipmaps store Sega PowerVR `PVRT` payloads (`VQ`, `VQ+Mipmaps`,
    `Twiddled`, `Twiddled+Mipmaps`, `Rectangle` in `ARGB1555`, `RGB565`,
    `ARGB4444`) with no `Format` property on the `UTexture` (`DCTEX.UTX`: 233,
    `DCMINITEX.UTX`: 23, plus standalone `DCGAME.PVR`).
  - Secret Level's `ULodMesh` leaves PC `Verts` and `Faces` empty and appends
    five arrays: `TArray` strips (`mat, flags, first, count`), strip indices
    (`u16`), compressed frame vertices (`u16` stream: bit 15 = 15-bit signed
    5-bit delta `(dx, dy, dz)` from previous vertex in the same frame; bit 15
    = 0 = 31-bit `(w0<<16)|w1` with `X = 10b*2, Y = 11b, Z = 10b`), `u32`
    frame offsets, and strip `(u8 u, u8 v)` coordinates. Strip indices already
    address `0..FrameVerts` directly (do not re-add `SpecialVerts`). Verified
    all 257 meshes in `BOTPACK.U` convert cleanly, and closed-shell signed
    volumes (`AutoML`, `Trans3loc`, `Flag1M`, `MedBox`) match positive PC
    volumes.
  - `DCEXTRA.U` `USound` prepends four zero bytes before a `RIFF/WAVE` header
    using `wFormatTag = 0x0020` (Yamaha AICA 4-bit ADPCM); voice directories
    (`VOICE*/`) contain standard CRI `.ADX` streams.
- **UT99 PlayStation 2 (`PSX2SHIP.UMD`, `PSX2LINS.UMD`)**:
  - `PSX2SHIP.UMD` is a standard UMOD container with 5 character `.utx` packages
    (388 textures, row-major P8, no GS swizzle). `PSX2LINS.UMD` holds 57
    `.lin` linear-load streams (`e0 fc 11 16` prefix).

## Weapons (UT99 / UT2004), 2026-12-01

- UT2004 1st/3rd-person weapon meshes (`Animations/Weapons.ukx`) reference
  Shaders/FinalBlends in `Textures/WeaponSkins.utx`; `convert` follows them
  with the map loader's slot resolution through the game folders, so no
  `--skins` is needed. 28/28 meshes validate, 47/48 slots textured (one
  ShockRifle_1st effect slot left).
- UT2004 pickups and props are `StaticMesh` exports (`StaticMeshes/
  WeaponStaticMesh.usx` etc.); `convert --asset <StaticMesh>` writes a
  textured, unskinned glTF. 38/38 validate, 35 fully textured.
- UT99 weapon ammo counters (`FlakAmmoLED`, `AmmoLed`, `miniammoled`) are
  `ScriptedTexture`s drawn at run time; their `SourceTexture` is exported as
  the background.

## UE1 maps (`.unr`)

- **UE1 v60–61 `UModel` (Unreal Gold campaign maps: 54 of 55 `.unr`)**:
  `FSphere` omits its `f32` radius at `version <= 61` (12 bytes; radius is
  `version > 61`), and `UModel` stores 5 compact object refs (`Vectors`,
  `Points`, `BspNodes`, `BspSurfs`, `Verts`) instead of inline arrays. Each
  referenced `UDatabase` export starts with `skip_state_frame` + property list +
  `i32 count, i32 max`: `Vectors`/`Points` store `FVector`s, `BspNodes` stores
  nodes with `Zone0`/`Zone1` as compact indices (identical to bytes for 0..63),
  `BspSurfs` stores UE1 surfs, and `Verts` stores `(pVertex, iSide)` compact
  pairs. Verified on all 54 v60–61 maps in Steam Unreal Gold (2026-11-30).
- **`ULevel` layout (v60+)**: state frame if `RF_HasStack`, property list,
  `Actors` as a TTransArray (i32 count, i32 max, compact refs), then URL
  (4 FStrings, options array, port i32, valid i32), then the `Model` ref.
- **`UModel` reading order** after UPrimitive props + bounds: Vectors,
  Points, Nodes, Surfs, Verts. Node: 25 bytes of plane/zone mask/flags,
  then iVertPool, iSurf and 7 more compacts, NumVertices u8, then 8 bytes.
  Surf: Texture, PolyFlags u32, pBase, vNormal, vTextureU, vTextureV,
  iLightMap, iBrushPoly, PanU i16, PanV i16, Actor.
- **BSP UVs**: `u = (dot(p - Points[pBase], Vectors[vTexU]) + PanU) / USize`.
- **BSP polygon winding is not reliable from the first triangle**: node
  polygons often start with collinear corners. Orient each polygon with
  Newell's normal against `Vectors[vNormal]` and drop zero-area fan slivers.
  UT-Logo-Map: 37/37 triangles agree with the surface normal after that.
- **Skip surfaces** flagged Invisible (0x1), FakeBackdrop (0x80) and Portal
  (0x04000000).
- **UE1 class defaults are at the end of the class export.** UE1 class
  exports have a Null class ref. The defaults property list is found by
  scanning back from the end for a start offset whose list parses to exactly
  the end *and* where the UClass tail (ClassFlags, Guid, Dependencies,
  PackageImports, ClassWithin, ClassConfigName) ends exactly there. A plain
  back-scan gives many false hits. Finds all 166 real classes in `UPak.u`
  (the other 112 Null-class exports are named `None`, not classes) and 358
  of 360 in UT99 `UnrealShare.u`.
- **Actor visuals come from the class chain.** Pickups and decorations set
  `Mesh`/`DrawType` only in class defaults, so the converter walks
  class -> `super_field` across packages (`Botpack` -> `Engine`), applies
  defaults root class first, then the instance's own properties. Object refs
  in defaults index the class's package, not the map. DM-Deck16: 69 pickup
  and weapon actors placed this way. Instances can override to a sprite
  (`Barrel0` in DM-Deck16 sets `DrawType=1`), which stays an empty node.
- **Movers draw their own brush model** (`DrawType` 3, `Brush` property): the
  brush `Model` has its own built BSP, read with the same node/surf reader,
  in coordinates relative to `PrePivot`. CSG `Brush` actors are skipped.
- **Procedural textures have no pixels to export.** `FireTexture`,
  `WaveTexture` and friends (e.g. `BotPack.top3`) are generated at runtime;
  they stay unresolved in `map.json`.

## UE2 maps (`.ut2`)

- **`ULevel` header is the same as UE1** up to the `Model` ref (actors
  TTransArray, URL, port 7777, valid, model). Checked on CTF-Magma (v127).
- **UE2 `FBspNode`**: Plane, ZoneMask, NodeFlags, then 7 compacts (iVertPool,
  iSurf, iBack, iFront, iPlane, iCollisionBound, iRenderBound), then
  ExclusiveSphereBound (FSphere, 16 bytes), iZone[2] (bytes), NumVertices
  (byte), iLeaf[2] (i32), then iSection, iFirstVertex, iLightMap (i32).
- **UE2 `FBspSurf`**: Material, PolyFlags u32, pBase, vNormal, vTextureU,
  vTextureV, iBrushPoly, Actor (compacts), Plane (16), LightMapScale (f32).
  No iLightMap and no PanU/PanV (panning is baked into pBase).
- **UE2 `FVert`** is still two compacts (pVertex, iSide). CTF-Magma: 296
  vectors, 1288 points, 979 nodes, 343 surfs, 18961 verts.
- **Map imports carry the class name**, so an import is matched to the
  export with the same name *and* class (BotPack has a `Palette` and a
  `FireTexture` both named `bluestuff`).
- **UE2 terrain** (`TerrainInfo`): `TerrainMap` is a G16 texture (format
  10, 16-bit heights); vertex `(x, y)` is at `Location + ((x - W/2) *
  Scale.X, (y - H/2) * Scale.Y, (h - 32768) * Scale.Z / 256)`. Checked on
  ONS-Torlan: all PlayerStarts sit 0.3-0.5 m above the terrain under them
  (their collision half-height). `Layers[i]` are tagged TerrainLayer structs
  (`Texture`, `AlphaMap`, `UScale`, `VScale`); `QuadVisibilityBitmap` is a
  DWORD array, one bit per sample, 1 = drawn. `TerrainScale.Z` can be
  negative.
- **Terrain layers in glTF** (2026-12-01): baked into one texture per
  terrain, 8 texels per heightmap quad (max 4096 px): layer 0 everywhere,
  each later layer blended over by its alpha map (one alpha sample per
  heightmap vertex, bilinear) and tiled every `UScale * width` world units.
  ONS-Torlan's 6 alpha maps are 128x128 RGBA with the weight in alpha and
  RGB a constant 127; greyscale maps (constant alpha) use red.
- **Actor skins**: UE2 `Skins` is a dynamic array (type 9: compact count,
  compact refs); `Skins[i]` replaces static-mesh material *i*. UE1 follows
  `UMesh::GetTexture`: `MultiSkins[texture index]`, else the mesh texture
  unless it is slot 0 or empty, else `Skin`.
- **Animated textures**: a texture's `AnimNext` chains frames (loop back to
  the first); `MaxFrameRate` is the speed, 0 = one frame per rendered
  frame. Exported as extra PNGs listed in `map.json` and in the glTF
  material's `extras.unrealizer_animation`. DM-Morpheus: `jptrimA`, 2
  frames at 2 fps.
- **UE2 class defaults** use the UE1 tail plus up to two trailing FName
  arrays after ClassConfigName (HideCategories, ...). With that, the same
  back-scan finds 10/10 classes in `XPickups.u` and 279/281 in `Engine.u`.
- **UE2 `StaticMesh.Materials`** is a tagged array: compact count, then each
  FStaticMeshMaterial element is its own tagged property list
  (`EnableCollision` bool, `Material` object, `None`). Section *i* draws
  material *i*.
- **Negative `DrawScale3D`** is used to mirror static meshes (CTF-Magma);
  it goes to the glTF node scale as is, and glTF flips winding for a
  negative-determinant transform just as the engine does.

## UE3 PC, PS3 & Xbox 360 (`*.upk`, `*.ut3`, `*.xxx`, `*.tfc`), 2026-12-01

- **UT3 Xbox 360 (`v514`, `licensee=0`, big-endian) differs from standard `v514+`**:
  - `FObjectExport` still omits `ComponentMap` (68-byte exports instead of PC v512 72-byte).
  - `FStaticMeshSection3` omits the `v514` `TArrayOfArray<int, 2>` (`f30`) field; reading `f30` consumes `VertexSize = 12` and skips straight into float vertex positions. After skipping `f30` for big-endian `v514` `licensee=0`, Xbox 360 static meshes (`S_ASC_Floor_SM_StairsSid01`, `S_EV_FogSheet_01`, `S_Necris_Nano_Gas_Cone01` in `DM-Sanctuary.xxx`) and `RB_BodySetup` collision convert cleanly.
- **UE3 `.tfc` texture streaming (`TextureFileCacheName`)**:
  - Cooked console packages (`CHARTEXTURES.TFC` / `TEXTURES.TFC` on PS3; `CharTextures.tfc` / `Textures.tfc` on Xbox 360) keep lower mips inline and mark high-res top mips with `BULKDATA_STORE_IN_SEPARATE_FILE` (`0x1`) + Zlib (`0x2`) or LZX (`0x80`) + `BulkDataOffsetInFile` into `<TextureFileCacheName>.tfc`. Seeking directly to `BulkDataOffsetInFile` and reading `BulkDataSizeOnDisk` bytes streams top mips up to `1024x1024` (`CH_IRONGUARD_MALE_SF.XXX` 155 PNGs, `CH_IRNM_Blaine_SF.xxx` 18 PNGs) without loading the 225–660 MB `.tfc` into memory.
  - Xbox 360 textures (including streamed `.tfc` mips) untile cleanly with `XGAddress2DTiledOffset` (32x32 macrotiles, 2-byte/4-byte block swap, and packed 16 px mip-tail skip).
- **UE3 maps (`StaticMeshActor`, `InterpActor`, `KActor`, `StaticMeshComponent`)**:
  - Map actors carry `RF_HasStack` (`0x0200_0000_0000_0000` in 64-bit `ExportEntry::flags`), so serialization starts with a 28-byte+ `FStateFrame` (`Node`, `StateNode`, `ProbeMask` u64, `LatentAction` i32, `StateStack` count * 12, and `Offset` i32 when `Node != 0`) before `NetIndex` and `FPropertyTag`s.
  - `StaticMeshComponent` starts with `TemplateOwnerClass` (`i32`), an 8-byte `TemplateName` (`FName`) when template flag `0x0000_0004_0000_0000` is set, then `NetIndex` and `FPropertyTag`s (`StaticMesh`, `Materials`, `Scale`/`Scale3D`/`Translation`/`Rotation`, `HiddenGame`). Verified on UT3 PC (`DM-Deck.ut3` 4772/4772 actors, `DM-Sanctuary.ut3` 4310/4310 actors), PS3 (`DM-DECK.XXX` 4666 actors), and Xbox 360 (`DM-Sanctuary.xxx` 4415 actors).
- **UE3 World BSP (`Level` -> `UModel`), Terrain (`UTerrain`), Lights, and Console Collection Actors (2026-12-01)**:
  - **World `UModel`**: `Level` serializes `NetIndex` + properties + `TTransArray<AActor*>` + `FURL` (4 `FString`s + `Op` array + `Port` + `Valid`) + `Model` `ObjectRef`. After properties + 28-byte `FBoxSphereBounds`, `UModel` stores `Vectors` (`TBulkArray<FVector>`, elem 12), `Points` (`TBulkArray<FVector>`, elem 12), `Nodes` (`TBulkArray<FBspNode>`, elem 64 with `NumVertices u8` at offset 54 on both LE PC and BE PS3/Xbox 360), `Surfs` (`TTransArray<FBspSurf>`, 56 bytes/surf starting with `Material`, `PolyFlags`, `pBase`, `vNormal`, `vTextureU`, `vTextureV`), and `Verts` (`TBulkArray<FVert>`, elem 24 starting with `pVertex`). UE3 BSP UVs divide by a canonical `128.0` (`u = dot(d, u_vec) / 128.0`), not by texture dimensions. Verified `DM-Deck.ut3` / `DM-DECK.XXX` = 7,233 BSP triangles, `WAR-Torlan` PC/PS3/Xbox360 = 2,991 BSP triangles.
  - **UE3 `Terrain`**: `Terrain` omits `DrawScale3D` when equal to the UT3 class default **`[256.0, 256.0, 256.0]`** (observed on `WAR-Torlan` `Terrain` #2); `TERRAIN_ZSCALE = 1.0 / 128.0` around mid-height `32768`. Immediately after `None`, `Terrain` serializes `Heights` (`i32` count + `u16` grid), `InfoData` (`i32` count + `u8` flags where bit `0x01` is `TID_OrientationFlip` diagonal flip and bit `0x02` is `TID_Visibility_Off`), and `AlphaMaps` (`i32` count + `i32 len` + raw `u8` arrays). Layer textures resolve `Layers[i].Setup` -> `TerrainLayerSetup.Materials[0].Material` -> `TerrainMaterial.(Material, MappingScale)` (default `4.0`). Verified `WAR-Torlan` (PC/PS3/Xbox360) = 106,390 terrain triangles, `Xbox360 DM-Sanctuary.xxx` = 524,288 terrain triangles.
  - **UE3 Lights & `KHR_lights_punctual`**: Light components (`PointLightComponent`, `SpotLightComponent`, `DirectionalLightComponent`, `SkyLightComponent`) store `LightColor` as `FColor::DWColor()` (`u32`, endian-safe `(dw >> 16) & 0xff` R / `(dw >> 8) & 0xff` G / `dw & 0xff` B) converted from sRGB to linear RGB. Since Unreal lights aim along `+X` and glTF `KHR_lights_punctual` shines along `-Z`, compose `-90°` around `+Y` (`[0, -FRAC_1_SQRT_2, 0, FRAC_1_SQRT_2]`) after `rotator_to_gltf_quat`.
  - **Console `StaticMeshCollectionActor` & `StaticLightCollectionActor` (PS3 & Xbox 360)**: UT3's console cooker merges static components into collection actors holding `StaticMeshComponents` / `LightComponents` (`ArrayProperty<ObjectRef>`) followed immediately after `None` by `refs.len()` raw 64-byte row-major `FMatrix` actor transforms (no extra count prefix). Note: `StaticMeshComponent` `Scale3D`/`Translation` stay on the component and are NOT baked into the `FMatrix`. Expanding collections brings PS3 `DM-DECK.XXX` to 4,666 actors / 659 lights and Xbox 360 `WAR-Torlan.xxx` to 3,031 actors / 311 lights.
- **UT99 Bonus Pack 4 UE1 `SkeletalMesh` & `Animation` (`SkeletalChars.u`, 2026-12-01)**:
  - `SkeletalChars.u` stores animations in an export of class `Animation` (not `MeshAnimation` — `SoldierAnim`, 48 `RefBones`, 68 `Moves`/`AnimSeqs`), with `KeyTime` stored in seconds (`<= track_time`) and occasional empty `key_time` vectors across multi-key tracks (synthesized uniformly as `k / rate`).
  - `VBoneInfIndex` / `VBoneInfluence1` assigns multiple bone weights to individual vertices, so per-vertex influences must be accumulated as `Vec<(usize, f32)>` rather than overwriting with an `Option`. Verified `SkeletalChars.u`: `NewXan` (915 verts, 47 bones, 68 anims, `SteveXan.png`), `WarMachineBoss` (933 verts, 47 bones, 68 anims).
- **UT3 Console Audio (`SoundNodeWave` PS3 `.msf` & Xbox 360 `.xma`, 2026-12-01)**:
  - PS3 `SoundNodeWave` stores Sony MSF (`MSF\x02...`), decoded directly to 16-bit PCM WAV via `ffmpeg`.
  - Xbox 360 `SoundNodeWave` stores a 12-byte big-endian `(fmt_sz, seek_sz, data_sz)` header, big-endian `XMA2WAVEFORMAT` (`fmt_sz >= 44`: version 3 or 4, `num_streams`, `loop_count`, `sample_rate`, `avg_bps`, `block_size`, `samples_encoded`, `block_count`, `channels`), seek table, and raw XMA2 payload. Repacking into a 52-byte little-endian `WAVE_FORMAT_XMA2` (`0x0166`) `RIFF/WAVE` lets `ffmpeg` decode directly to 16-bit PCM WAV. Verified 28/28 voice lines on both PS3 `DM-DECK_LOC_INT.XXX` and Xbox 360 `DM-Deck_LOC_int.xxx`.
- **Console Linear-Load Maps (UT99 PS2 `.lin`, UT99 Dreamcast `*_DC.DAT`, UC1 Xbox `.lin`, 2026-12-01)**:
  - Package 0 inside linear-load streams stores its Name, Import, and Export tables sequentially right after the summary header (`Package::parse_sequential`), while export `serial_offset` values remain PC-side offsets unusable inside the stream.
  - World `UModel` BSP starts with `None` + 41 zero bytes (`FBox` + `FSphere`) followed by `Vectors`, `Points`, `Nodes`, `Surfs`, and `Verts`.
  - In UT99 PS2 `.lin`, lazy dependency preloads (e.g. `Fire.WetTexture` / `hubeffects`) inject dependency package/class data mid-`FBspSurf` immediately after `Texture` (`ObjectRef`), occasionally on the very last surface (`dom-osiris.lin` surf 209/210). Resyncing requires checking either subsequent surfaces (`min(6, remaining)`) or, when `< 6` remain, matching the immediately following `Verts` header with `nvt >= max_vp` computed from `Nodes`. Verified **54/54** UT99 PS2 `.lin` maps (`dm-deck16.lin` = 4,531 tris / 28/28 textures, `dm-hood.lin` = 2,343 tris / 20/20 textures).
  - **UC1 `.lin` files** frame chunks as `[u32 raw_size][u32 comp_size][zlib 0x78 ...]`, store `u16`-length names (`uses_uc1_names()`), and follow UE2 `FBspNode`/`FBspSurf` layouts (`TexPanner`/`Cubemap` material refs included). Verified **32/32** playable UC1 `.lin` maps (`BR-*`, `CTF-*`, `DM-*`, `DOM-*`).
- **Unreal II Golem (`.gem` / `LGEM`), 2026-12-01**:
  - **Container**: 128-byte LE `u32[32]` header (`hdr[0]="LGEM"`, `hdr[1]=1`, `hdr[2]=file_size`), Latin-1 NUL-separated string table (`hdr[3..6]`), 64-byte objects (`hdr[6..8]`), 16-byte imports (`hdr[8..10]`), `u32` value pool (`hdr[10..12]`), and 16-byte typed properties (`hdr[12..14]`: `val_type` 1=int, 2=f32, 3=string, 4=signed 1-based object/import ref; `array_index = type_and_idx >> 16`). All 226 shipped `.gem` files use skeletal `GemBlueprint` → `GemModel` (0 `GemPointFrames` files exist).
  - **Geometry & Skeleton**: `GemBoneHierarchy` = `BoneCount * 88` bytes (`name_idx`, `parent_idx`, `t[3]`, RH `q[4]`, `s[3]`); `GemBonePoints` = `BoneCount*4` + `PointCount*16` (`pos[3]`, `u16 wc`, `u16 ws`) + `WeightCount*8` (`u32 bone`, `f32 w`) + `NormalCount*16`; `GemVertices` = `VertexCount*10` bytes (`u16 pt, norm, uv, col` at offset 0); `GemTexUVFrames` = `TexUVCount*8` bytes (`f32 u, v`); `GemTriangles` = `80`-byte header (`tri_count = u[0]`) + `tri_count*8` (`u16 mat, v0, v1, v2`, CCW outward in Golem Y-up RH).
  - **Materials**: `GemMaterials` stores `MaterialCount * 32 + LevelCount * 320` bytes (`mat[i]` `u[0]=slot_name`, `u[2]` `lvl_start=(u[2]>>16)`/`lvl_count=((u[2]>>8)&0xff)`; `lvl[lvl_start]` `u[17]` = texture name string index). Variants also specify `GemBlueprint.Material` (`MattT.<Group>.<Mat>`) and `CommonBlueprint`.
  - **5-byte Animation Keys (`GemBoneFrames`)**: Payload holds `UsedBoneCount` `u32` string-table indices naming the animated bones (`file.str_at(idx)`), `t_mask`/`r_mask`/`s_mask` (`FrameCount * ceil(ub/8)` bytes), `FrameCount * 16`-byte frame info, `tc*12`-byte translations, `rc*5`-byte rotations, `sc*12`-byte scales. Each 5-byte rotation encodes `[axis_oct_24 | angle_16]` with sign bits `23(X), 22(Y), 21(Z)` and 21-bit octahedral L1 projection (`M=2047`, `a=(v24>>11)&0x3ff`, `b=v24&0x7ff`; fold `(2048-a, 2047-b)` when `a+b>2047`; `iz=2047-ix-iy`) plus angle `ang16 / 65536 * 2*pi` applied as `q_bind * q_delta` (`min |qdot| = 0.9999998` across 913/913 keys vs `ArmorAnimsAimDn_Fr01.FT.psa`), while translation keys add `q_bind`-rotated delta (`max err = 1e-6`).
  - **Modular `AttachStaticMesh` & Cross-Category Imports**: Shipped Unreal II weapons (`AssaultRifle.gem`, `RocketLauncher.gem`, `SniperRifle.gem`, etc.) and modular characters (`Neban.gem`, `Troopship.gem`) store a 3-vertex dummy skeleton rig inside `.gem` and attach `.usx` `StaticMesh` parts via indexed `GemBlueprint` properties `AttachStaticMesh[i]` (`MalekythM.Weapons.AR_Gun`) + `AttachStaticMeshNode[i]` (bone name). StaticMesh Unreal coordinates `(x, y, z)` (`+X` forward, `+Y` right, `+Z` up) map by `+90°` around Z (`(-y, x, z)`, `det = +1` keeping winding and normals) added to the target bone's Unreal IR bind-pose world position and rigid-weighted (`1.0`) to that bone. Cross-category imports such as `KaiTransformation.gem` (`Meshes/Characters/Kai/`) importing `Tosc` (`Meshes/Creatures/Tosc/`) resolve via sibling category scan under `Meshes/`.

## glTF hand-off

- **The Khronos glTF validator must report 0 errors** before calling an
  export UE-ready. Fixed 2026-11-30: morph-target POSITION accessors need
  exact min/max, animation sampler inputs need min/max, animation outputs
  must not use an ARRAY_BUFFER buffer view, and UE2 skin influences must be
  merged per bone, cut to the 4 heaviest and renormalized (MercFemaleA had
  282 errors from that).
- **Shipped UT2004 static meshes carry zero normals and NaN UVs** (e.g.
  `vegemitekid` in AS-BP2-Outback). glTF forbids both, so the exporter
  normalizes normals (zero -> +Y) and writes non-finite UVs as 0. After that
  fix, 213 of the 214 converted UT99 + UT2004 stock maps were validated and
  all report 0 errors (2026-12-01).

- Blender 5.2 merges split glTF vertices on import (MercFemaleA 2490 -> 2421)
  but keeps all 39 bones and 89 actions; `Idle_Rest` deforms the mesh. That is
  the interim Phase C proof; UE 5.8 Interchange import is still open.
- Image URIs are not percent-encoded; fine for UE texture names, which have no
  spaces.

> **Canon review note (2026-11-30):** (1) Unversioned UE4/UE5 packages: since PR #56 the reader takes the engine version from `--ue X.Y` or `UNREALIZER_UE_VERSION` (with `--usmap` for unversioned properties) and refuses with the "unversioned" error only when neither is given. (2) UC2 static meshes: since PR #55 each `FStaticMeshSection` starts with an `i32` `IsStrip` flag. Only strip sections are triangle strips whose `NumFaces` counts indices; non-strip sections are plain triangle lists whose `NumFaces` counts triangles. (3) "The UE5 reader stores standard rotations" refers to the editor-save `assets::ue5::skeleton` reader only. The cooked `assets::ue45::skeletal_mesh` reader (PR #56) conjugates child rotations into the legacy UE1-3 convention, so its glTF joints are correct. (4) Dates written 2026-12-01 are UTC (evening of 2026-11-30 Pacific).

## UE4 cooked assets & UT4 (2026-12-01)

- **UT4 (`++UT+Release-Next`, CL 3525360) is a hybrid UE4.16 / UE4.15 layout**:
  - UT4 cooks are version-less (`FileVersionUE4 = 0`) with classic tagged properties (not `PKG_UnversionedProperties`). Passing `--ue ut4` (auto-detected under `--game` via `UnrealTournament/Content/` in `GameFiles::detect_ut4`) substitutes `file_version_ue4 = 513` and enables UT4-only branches (skeletal mesh v5, `bLODsShareStaticLighting` kept, no 4.16 weighted samplers). Passing `--ue 4.15` gives `file_version_ue4 = 510`, which misreads 64-bit export `SerialSize`/`SerialOffset` (i64 starts at 511) and skips UT4-only mesh branches.
  - `GameFiles` VFS sorts patch archives (`_P.pak`) numerically by patch index (`natural_key`: `_1_P < _2_P < _10_P`) after base archives, and `/Game/`, `/Engine/`, and plugin mount points resolve case-insensitively with virtual-mount candidates.
- **Cooked `UStaticMesh` material tables live after LOD render data (UE4.14–4.22)**:
  - Serialization order: tags, `ObjectGuid`, `FStripDataFlags`, `bCooked`, `BodySetup`, `NavCollision`, `LightingGuid`, `Sockets` (`i32` count + refs), then `RenderData` LODs. When tagged `StaticMaterials`/`Materials` properties are absent on UE4.14–4.22, `read_static_mesh` reads the post-LOD tail after `DistanceFieldData`, `Bounds`, `bLODsShareStaticLighting`, `ScreenSize[8]`, 4.20+ occluder data, and the SpeedTree flag (`FStaticMaterial`: `MaterialInterface` `i32`, `MaterialSlotName` `FName`, optional `ImportedMaterialSlotName` if uncooked, and 24-byte `FMeshUVChannelInfo` gated on UE4.14).
  - `Material` and nested `MaterialInstanceConstant` chains resolve `TextureSampleParameter2D` / `Parent` / `TextureParameterValues` / `ScalarParameterValues` / `VectorParameterValues` / `BlendMode` / `TwoSided` cleanly, caching decoded materials in `MaterialCache` keyed on lowercase `(package_path_or_mesh_path, object_name)` so shared embedded exports never collide across meshes.
- **Cooked `USoundWave` audio (`ue45::sound`)**:
  - `bStreaming` is read from tagged properties. The body reads `bCooked` (`bool32`), optional `DummyCompressionName` (`FName`, fallback retry), then if `!bStreaming` reads `FFormatContainer` (cooked) or `RawData` bulk + `CompressedDataGuid` (16B); for streaming (or fallback when no format payload exists), reads `i32 NumChunks`, `FName` format, and chunks `{bCooked bool32, FByteBulkData, DataSize (>= 4.4), AudioDataSize (>= 4.19)}`.
  - Format preference is `OGG > WAV > PCM > ADPCM > OPUS > RAW`; uncompressed PCM chunks without a `RIFF` header wrap as a 44-byte canonical PCM `RIFF/WAVE` using `SampleRate` and `NumChannels`.
- **Cooked `USkeleton` & `UAnimSequence` (`ue45::skeleton`, `ue45::anim`)**:
  - `USkeleton` (requiring `file_version_ue4 >= 310` / `VER_UE4_REFERENCE_SKELETON_REFACTOR`): reads tagged properties, `ObjectGuid`, and `FReferenceSkeleton` via shared `read_ref_skeleton_into` with `USkeletalMesh` (`AnimRetargetSources`, `Guid`, `SmartNames`, and `SlotGroups` are not read).
  - `UAnimSequence` checks `Skeleton` property + optional `SkeletonGuid` (`>= 338`) and chooses its decoder by engine version: pre-4.12 property-backed, 4.12–4.22 `SerializeCompressedData` (`TransferPerTrackData` layout), 4.23–4.24 `SerializeCompressedData2`, 4.25+ `SerializeCompressedData3`, plus raw-track fallback. Decodes `ACF_None`, `ACF_Float96NoW`, `ACF_Fixed48NoW`, `ACF_IntervalFixed32NoW`, `ACF_Fixed32NoW`, `ACF_Float32NoW`, and `ACF_Identity`, mapping frame intervals as `t = k * SequenceLength / (NumFrames - 1).max(1)`. Verified end-to-end with UT4 `Bio_Rifle_1p` + `Idle_BIO` / `Shoot_BIO` in headless Blender 5.3 (`action_count = 2`, non-zero animated displacement).
- **Cooked UE4 `.umap` maps (`ue45::level`)**:
  - Supports `StaticMeshComponent`, `InstancedStaticMeshComponent`, `HierarchicalInstancedStaticMeshComponent`, `FoliageInstancedStaticMeshComponent` (`PerInstanceSMData` property array or binary `FInstancedStaticMeshInstanceData` tail accepting element sizes `64/72/80/128`, where `128` is `f64` LWC matrix and `72/80` skip trailing bytes after the 64-byte `f32` matrix, optionally preceded by `i32 bCooked`), `SkeletalMeshComponent` (`SkeletalMesh`/`SkinnedAsset`), and `LandscapeComponent` tiles (`HeightmapTexture` internal export or external package with R8G8 16-bit packed height `((r << 8) | g - 32768) / 128`).
  - Punctual/sky light components (`PointLightComponent`, `SpotLightComponent`, `DirectionalLightComponent`, `SkyLightComponent`) convert sRGB `LightColor` via IEC sRGB-to-linear transfer, apply UE4 `IntensityUnits` (dividing non-`Candelas` Point/Spot `Intensity` by `4*pi` for glTF `KHR_lights_punctual`), and default Directional intensity to `10.0`. Checked on UT4 `Example_Map` (59/60 placements, 14 punctual lights), `CTF-Face` (2,229/2,334 placements, 147 lights), and Bloodstained `m01SIP_000_BG.umap` (211 placements, 30 lights, 0 skipped).

## Full-corpus E2E audit fixes (2026-12-01)

- **Early UC2 `v140` `.usx` static meshes (`PackageHeader::is_uc2`)**: Six UC2 `.usx` packages (`S_Cin_TV.usx`, `S_LI_David.usx`, `S_Liandri_Converted.usx`, `S_NK_ArchitectureED.usx`, `S_Racing.usx`, `UI_Backdrop.usx`) are `version 140, licensee_version 0` — before UC2 switched package tables from compact indices to `int32` at `version 145` (`uses_int32_indices()`). However, their `UStaticMesh` body already writes the 52-byte UE2X quantization header (`>= 135`/`>= 137`) after `_bounds2` and uses triangle-strip sections (`strips_to_lists`). Gating StaticMesh quantization/strips on `PackageHeader::is_uc2()` (`EngineGeneration::Ue2 && (135..=151).contains(&version) && licensee_version <= 1`) keeps compact-index package tables intact while decoding all 45/45 UC2 `.usx` packages.
- **UC2 `ETextureFormat` codes 12–16 (`codecs/texture/mod.rs`)**: Per UC2 `Engine/Inc/UnRenderResource.h:320-341`, UC2 defines `12 = TEXF_V8U8` (2B/px), `13 = TEXF_L6V5U5` (2B/px: signed 5-bit `U` [0..5], signed 5-bit `V` [5..10], 6-bit luminance `L` [10..16]), `14 = TEXF_V16U16` (4B/px), `15 = TEXF_A8` (1B/px), and `16 = TEXF_R5G6B5` (2B/px) — diverging from generic UE2/Tribes codes `12..=14` (`CxV8U8`, `DXT5N`, `3DC`). Gating these behind `resolve_format_for_package(&pkg.header, raw)` (`header.is_uc2()`) fixes `T_NK_TechSkins.utx` (`NK_Tech_Arch_Sup04Em`, format `15`) and `T_Terrain.utx` (`Ter_Rock_RiverBasin05_Bump`, format `13`), bringing full-tier textures to 416/416 packages (17,088 validated PNGs, 0 failures).
- **UT3 StaticMesh print/render & UE4/UE5 `export-texture --all`**: Added `EngineGeneration::Ue3` `StaticMesh` support to `unrealizer print` (`crates/unrealizer-print/src/stage.rs` via `ue3::static_mesh::parse_static_mesh`) and `unrealizer render` / desktop viewer (`crates/unrealizer-viewer/src/loaders.rs` via `load_ue3_static_mesh`), unified `find_static_mesh_export`, and added `export_all_ue45` + unique-stem collision deduplication to `crates/unrealizer-cli/src/commands/export_texture.rs`.
- **Blender 5.3 & Linux Steam filesystem notes**: Unrealizer's `export-mesh` emits ASCII FBX 7.4 (`; FBX 7.4.0 project file`), which Blender 5.3's FBX importer rejects (`ASCII FBX files are not supported`; geometry is verified in Blender via glTF). Steam Linux installs use mixed-case subdirectories (`UT2004/maps`, `Unreal II/textures`), so discovery scripts resolve subdirectories case-insensitively.

> **Canon review note (2026-12-02):** (1) "Streamed `.tfc` texture data is reported as unsupported" in older notes is superseded: UE3 `.tfc` top mips now stream via `TextureFileCacheName` (PC, PS3, and Xbox 360). (2) "Xbox 360 v514 `DM-Sanctuary.xxx` hits implausible array count" is fixed: Xbox 360 v514 `FStaticMeshSection3` omits `f30`. (3) "`SkeletalChars.u` ... our UE1 path reads only `LodMesh`/`Mesh`" is superseded: UE1 `SkeletalMesh` + `Animation` now convert (`NewXan`, `WarMachineBoss`). (4) "UC2 textures omit the `Format` property" applies to `UC2PlayerPictures`/`PlayerSkins` only; `T_CharacterSkins.utx` and the UC2 format 12–16 packages carry `Format`.

## UT2004 Shaders, Alpha Maps & DXT3/DXT5 Decoding (2026-12-02)

- **DXT3 / DXT5 decoder fixes (`crates/unrealizer-core/src/codecs/texture/dxt.rs`)**:
  - `bc3_alpha` 8-value mode (`a0 > a1`) uses truncating integer division `((7 - k)*a0 + k*a1) / 7` (`k = index - 1` for indices `2..=7`); 6-value mode (`a0 <= a1`) uses divisor `5` for indices `2..=5` and constants `0` (`index 6`) / `255` (`index 7`). Applying those 6-value constants during 8-value mode previously caused black (`0`) / white (`255`) alpha holes on index 6/7 texels in DXT5 opacity maps.
  - DXT3 and DXT5 color blocks always use the **4-color opaque BC1 palette** regardless of `c0 <= c1`; sharing `bc1_palette` (transparent black on `c0 <= c1`) previously zeroed alpha or darkened interpolated colors inside DXT3/DXT5 surfaces.
- **`UTexture` surface flags & `TEXF_P8` alpha (`crates/unrealizer-core/src/assets/texture.rs`)**:
  - Captures UE1/UE2 `bMasked`, `bAlphaTexture`, and `bTwoSided`, exposing them on `IrTexture` for UE2 so `translate_legacy_to_pbr()` sets `BlendMode::Masked` / `BlendMode::Translucent` / `two_sided` without guessing transparency from raw pixel alpha (essential because UT2004/UC2 skins such as `MercFemaleABodyA` pack specular gloss masks in DXT5 alpha while leaving `bAlphaTexture = false`, whereas hair/eyelash cards such as `MercFemaleAHeadA` set `bAlphaTexture = true`).
  - `TEXF_P8`: for UE2 packages with `bMasked`, palette index `0` is transparent (`a = 0`; UE1 uses `PolyFlags`); when every entry of a non-empty palette has `alpha == 0` (common legacy opaque P8 authoring), palette alpha normalizes to `255` (keeping index `0` transparent when UE2 `bMasked` is true).
- **UE2 Material Graph Evaluator (`crates/unrealizer-core/src/assets/ue2/material.rs`)**:
  - Evaluates `Shader`, `FinalBlend`, `Combiner`, `ColorModifier`, `ConstantColor`, `FadeColor`, `TexModifier` subclasses (`TexCoordSource`, `TexEnvMap`, `TexMatrix`, `TexOscillator`, `TexPanner`, `TexRotator`, `TexScaler`, `VariableTexPanner`), `MaterialSwitch`, `MaterialSequence`, `ScriptedTexture`, `Cubemap`, and `Texture` across cross-package imports (following the `FallbackMaterial` property as a fallback child, with cycle/depth guard `MAX_DEPTH = 12`).
  - `Shader` composites `Opacity` (via alpha if present, else luminance, bilinearly resampled to `Diffuse` size under a unique `<diffuse>__<shader>__opacity` name) and masked `SelfIllumination` (`SelfIlluminationMask`), honors `OutputBlending` (`0..=6`), `AlphaTest`/`AlphaRef`, `TwoSided`, `Specular` roughness, and `SelfIllumination`-only unlit emission (`unlit = true`).
  - `Combiner` applies child tints, resamples to `max(w1, w2) x max(h1, h2)`, and implements `CombineOperation` (`0..=7`: notably `CO_AlphaBlend_With_Mask = 5` blends `Material1` at black `0.0` and `Material2` at white `1.0`, inverted when `InvertMask = true`) and `AlphaOperation` (`0..=4`), plus `Modulate2X`/`Modulate4X`.
  - Wired into `convert/map.rs`, `convert/character.rs`, `export/gltf.rs` (`alphaMode`, `alphaCutoff` only on `MASK`, `doubleSided`, `emissiveFactor`/`emissiveTexture` when unlit), `unrealizer-cli` `export-texture` for named shader exports, and `unrealizer-viewer` (2D Shader inspector, textured `.usx` `StaticMesh` loading via `load_static_mesh`, and multi-pass wgpu rendering for Opaque/Masked depth-write + Translucent/Additive/Modulate depth-test-no-write + Unlit shading). Verified against real UT2004 assets (`AW-2004Shaders.utx` `AmethystLargeFallback`, `ArboreaHardwareBrush.utx` `LeafTexB_AlphaTwoSided`, `ArboreaHardware.usx` `AbTreeALeaves` & `Reactor2WithFuelRodOutAR`, `HumanFemaleA.ukx` `MercFemaleA`).

## Cross-Engine Shaders & Materials: UE1, Unreal II, UE3 & UE4/UE5 (2026-12-02)

- **UE1 BSP `PF_UNLIT` & `ScriptedTexture` (`ir/material.rs`, `convert/map.rs`, `loaders.rs`)**:
  - `PF_UNLIT` (`0x0040_0000`) is preserved in BSP `material_flags` and mapped by `translate_legacy_to_pbr()` onto `IrMaterial::unlit`. Verified on UT99 `DM-Deck16][.unr` (58 materials: 53 Opaque, 2 Mask, 3 Blend, 4 Unlit, 5 TwoSided).
  - UE1 `ScriptedTexture` exports resolve their `SourceTexture` reference when opened directly in the desktop viewer.
- **Unreal II (`.gem` + `.utx`)**:
  - `resolve_golem_slots` now retains full `ResolvedUe2Material` flags (`blend_mode`, `two_sided`, `alpha_cutoff`, `unlit`, `base_color_tint`) via `resolve_package_object_material`, and the viewer applies `apply_ir_materials` on `.gem` loads (`Aida.gem`: 6/6 slots resolved, 0 unresolved).
- **UE3 `Material` & `MaterialInstanceConstant` (`assets/ue3/material.rs`, `convert/map.rs`, `convert/character.rs`, `export_texture.rs`, `loaders.rs`)**:
  - Reads `BlendMode` (`EBlendMode`: `0=Opaque, 1=Masked, 2=Translucent, 3=Additive, 4=Modulate, 5=ModulateAndAdd->Modulate, 6=SoftMasked->Masked, 7/8=AlphaComposite/DitheredTranslucent->Translucent`, plus string enum names), `TwoSided`, `OpacityMaskClipValue` (default `0.3333`), `LightingModel` (`0=MLM_Phong, 1=MLM_NonDirectional, 2=MLM_Unlit`), `EmissiveColor`, and `Opacity`/`OpacityMask` inputs (plus `BasePropertyOverrides` on instances).
  - Note on lit master materials: cooked UT3 character master materials (such as `M_CH_All_Base_02` in `CH_All.upk`) often omit `LightingModel` (default `MLM_Phong`) while connecting `DiffuseColor` and `EmissiveColor` to default parameter expressions. Unlit inference must only fall back when `LightingModel` is `MLM_Unlit` OR `DiffuseColor` is genuinely absent (`!has_diffuse_input && emissive_ref.is_some()`), never merely when diffuse/emissive resolve to the same placeholder ref.
  - Parent chains merge root-first across packages (`resolve_ue3_material_in`, capped at 8 hops), resolve diffuse hops before emissive fallbacks, implicitly exclude non-alpha masks (such as `TeamMask`/`DamageMask`) by matching only `opacity`, `alphamask`, `alpha`, `alpha_mask`, `_a`, or `_alpha`, and composite separate `Opacity`/`OpacityMask` maps only for `Masked`/`Translucent`. Verified on UT3 `CH_IronGuard_Male.upk` (`MI_CH_IronG_Mbody01_V01`, `MI_CH_IronG_Male_Helmet01_V01`, textured viewer load `SK_CH_IronG_Male_Arms01`) and `DM-CarbonFire.ut3` (126 materials: 115 Opaque, 4 Mask, 7 Blend, 18 Unlit, 15 TwoSided).
- **UE4/UE5 `Material` & `MaterialInstanceConstant` (`assets/ue45/material.rs`, `loaders.rs`)**:
  - Captures `OpacityMaskClipValue` and `ShadingModel` (`MSM_Unlit = 0` or string containing `"UNLIT"`), including `BasePropertyOverrides` (`bOverride_OpacityMaskClipValue`, `bOverride_ShadingModel`). Base-color vector tint parameters (`basecolor`, `base_color`, `base color`, `diffuse`, `albedo`, `tint`, `color`) force `base_color_tint[3] = 1.0` so `A=0` vector tints cannot zero out masked alpha tests (emissive vector parameters keep their alpha).

## Cross-Engine Mixing, Smooth Normals & glTF Animations (2026-12-02)

- **Unreal CW winding vs glTF `[x, z, y]` outward normals (`ir/mesh.rs`, `export/gltf.rs`)**:
  - Unreal stores left-handed Z-up triangles wound clockwise from the outside, so `ac x ab` (not `ab x ac`) produces outward normals in Unreal space and maps cleanly to right-handed `(pb' - pa') x (pc' - pa')` under `[x, z, y]` glTF coordinate reflection (`determinant = -1`). Verified empirically on a mixed `MercMaleC` + UT3 IronGuard glTF (`MercMaleCBodyA` jumped from `0.6%` to `98.7%` outward, matching UT3's `99.5%`). Accumulating by quantized finite vertex position (`(p * 1000.0).round()`) welds smooth normals across UV seams.
- **Cross-engine mixer sibling textures & UT99 weapon pickup views (`mixer/mod.rs`, `mixer/weapon/load.rs`)**:
  - `mixer::load_source` resolves UE2/UC2 sibling `.utx` textures via `default_search_dirs` + `resolve_ue2_slots_from_search` and routes UE3 sources through `load_ue3_closure` + `resolve_ue3_slots_from_search`, honoring `source.asset` and calling `ensure_smooth_normals()`.
  - Loading UT99 weapon classes without `"view": "pickup"` (or `"third_person"`) defaults to `WeaponView::FirstPerson` (`PlayerViewMesh`), which uses tilted 1st-person view transforms that misalign as 3rd-person stocks in cross-engine weapon mixes. Setting `"view": "pickup"` on UT99 donor weapon classes (`ShockRifle`, `UT_Eightball`) aligns stock attachments cleanly.
- **glTF 2.0 animation channels (`viewer/src/loaders.rs`, `viewer/src/anim.rs`)**:
  - `CUBICSPLINE` glTF samplers store 3 entries per keyframe (`[in_tangent, value, out_tangent]`); extracting index `1` of each 3-element chunk prevents tangents from corrupting joint poses, and `STEP` samplers hold key `a` without linear/slerp blending. `safe_quat` returns `Quat::IDENTITY` for non-finite or zero-length quaternions.

## v0.3 Refinements: Viewer Mixing, Richer UT2004 Maps, Playable Installs & Newer UE5 (2026-12-03)

- **Portable recipes & part nudging (`recipe_file.rs`, `mixer/`, `viewer/src/builder.rs`, `viewer/src/weapon_builder.rs`)**:
  - `RecipeFile` rewrites paths under detected `GameInstall.root` entries into `<game>:<rel>` portable references (`relativize_paths`), rejecting `..` traversal or drive prefixes on `resolve_paths`.
  - Character (`PartNudge`: `offset`, `rotation`, `scale`) and Weapon (`WeaponPartPick` + `Body` mount propagation) nudges apply live with a 150ms debounce while preserving the 3D viewer camera orbit.
- **Richer UT2004 maps (`assets/level.rs`, `convert/map.rs`, `ir/math.rs`)**:
  - Terrain layers honour `Rotation`, `Inverted`, `EdgeTurnBitmap`, `bHidden`, `UPan`/`VPan`/`TextureRotation`/`TextureMapAxis` in local terrain space, and corner-aligned `AlphaMap` (using `ue_light_hsv_to_rgb` for legacy UE1/UE2 `Light` HSV `Brightness/Hue/Saturation` extraction and `ELightEffect` `8/12/19/21`).
  - `SkeletalMeshActor` and placed meshes apply `Scale * RotOrigin * (pos - Origin)`, and Mover brushes preserve external `Skins`/`MultiSkins` & `SlotTable::poly_flags`.
- **UT2004 `.psa` export, playable installs & `ucc make` safety (`export/psa.rs`, `games/ut2004.rs`, `script/compile.rs`, `assets/ue2/mesh.rs`)**:
  - ActorX `.psa` export writes `ANIMHEAD`, 120B `BONENAMES` (bone 0 `ParentIndex = 0`), 168B `ANIMINFO`, and 32B Y-mirrored `ANIMKEYS` (`last_time * rate` frame count lower bound). UT2004 import scripts require `#exec ANIM DIGEST ANIM=... USERAWINFO VERBOSE` alongside `#exec ANIM IMPORT`.
  - When `#exec MESHMAP SETTEXTURE` is emitted for each slot, `ucc make` sets `FMeshMaterial.TextureIndex` sequentially (`0..N-1`); `patch_compiled_skeletal_mesh_material_indices` remains an idempotent safety net using `export.serial_offset + reader_pos` (export-relative positions must be offset by `serial_offset`) for cases where all indices compile as zero.
  - Verified in isolated sandbox `wine UCC.exe make` builds (`NightMerc.u`, `RocketCAR.u`, `TwinCAR.u`). `compile::plan` / `compile_package` block reserved stock UT2004/UE2 package names and non-Unrealizer `.u` overwrites, and `compile::run` backs up any existing `.u` before invoking `ucc make`.
- **Newer UE5 readers (`assets/ue45/texture.rs`, `archive/iostore.rs`, `package/zen.rs`, `archive/vfs.rs`, `assets/ue45/level.rs`, `assets/ue45/acl.rs`)**:
  - UE5.4+ `FTexturePlatformData` bit `1 << 29` (`bHasCpuCopy`) reads `FSharedImage` (`SizeX/Y/Z` `i32`, `EPixelFormat` `u8`, `GammaSpace` `u8`, `i64` byte length) before `FirstMipToSerialize` and falls back to decoding `FSharedImage` if 0 inline GPU mips are present (tested with synthetic UE5.4 buffers; real UE5.4+ sample assets are not yet in `test-assets/`).
  - IoStore `FIoContainerHeader` parses `PackageIds` + `FFilePackageStoreEntry.ImportedPackages` (skipping the 4-byte `PackageCount` present in `version < 2` and `ExportCount`/`ExportBundleCount` 8 bytes in `version < 3`) and pairs with Zen `ImportedPublicExportHashes` + `GraphData` (`5.0-5.2`) in `ZenImportResolver` to turn `IndexKind::Package` into `(Package -> Object)` imports; CLI/Viewer map loading also traverses `__ExternalActors__/` and `_Generated_` World Partition cells.
  - Pure-Rust inline ACL decoder (`ue45::acl`, ACL v2.0 `version == 7` `k_bit_rate_num_bits_v0` & v2.1 `version == 8..=10` `k_bit_rate_num_bits`, `track_type8::qvvf`) decodes default, constant (`quatf_full`, `quatf_drop_w_full`), and big-endian bit-packed single/multi-segment variable-rate tracks (`num_segments > 1` range-reduced + `bit_rate == 0` u48 constant-in-segment; validated on synthetic binary fixtures).

## Viewer UI pitfalls found in the feature-freeze click-through (2026-12-03)

- **egui side panels grow to fit their content (`viewer/src/app.rs`, `builder.rs`)**:
  - A row sized as `available_width() - N` followed by widgets wider than `N` overflows the panel, the panel grows to fit, `available_width()` grows with it, and the panel runs away across the window. Lay such rows out right-to-left (`allocate_ui_with_layout` with a one-row height) so fixed widgets are placed first and the field takes the rest, and scroll panel content both ways so nothing can resize the panel.
  - A plain `ui.horizontal` never wraps, so a toolbar wider than its panel pushes its last buttons out of sight; use `horizontal_wrapped`.
- **Bundled egui fonts lack some symbols**: `🎛` (U+1F39B), `●` (U+25CF) and `→` (U+2192) draw as empty boxes; `⚙`, `•` and `›` exist. `crates/unrealizer-viewer/tests/ui_glyphs.rs` checks every non-ASCII character in the viewer source with `Fonts::has_glyph`.
- **Restoring a stashed `Scene` keeps its pose**: the animation player resets on any scene revision change, so a scene put back after a preview must have its pose cleared (`set_pose(0, None)`) or the asset is frozen mid-animation under a bar that reads "Bind pose".
- **Rust ignores SIGPIPE**: `unrealizer list pkg | head` panicked with "failed printing to stdout". The CLI restores `SIG_DFL` at the top of `main` (Unix only).
- **UT2004 `FinalBlend` (`FB_AlphaBlend` / `FB_AlphaModulate_MightNotFogCorrectly` + `AlphaTest` + `ZWrite`) (`assets/ue2/material.rs`)**: `UFinalBlend.ZWrite` defaults to `true` in UE2; when `FrameBufferBlending` is `2` or `3` with `AlphaTest = true` and `ZWrite != false`, `eval_final_blend` maps to `BlendMode::Masked` (preserving `0.5` cutoff when `AlphaRef` is omitted/`0` so DXT5 `alpha == 1` padding is discarded) instead of `BlendMode::Translucent`, fixing depth-sorting bleed-through on cutout hair/clothing (e.g., KOF XIV Model Pack). When `ZWrite = false` or `AlphaTest = false`, it stays `BlendMode::Translucent`.
- **UT2004 bare `UTexture.bAlphaTexture = true` depth-writing cutout classification (`ir/material.rs`, `viewer/src/scene.rs`)**: In UE2 (`D3DDrv`/`OpenGLDrv`/`UEViewer`), bare `UTexture` exports with `bAlphaTexture = true` keep `ZWrite = true` and alpha-test transparent holes. Mapping every `bAlphaTexture = true` skin unconditionally to `BlendMode::Translucent` (`ZWrite = false`) caused inside-out depth-sorting shredding across mods like *Dead or Alive Dimensions* (all 426 skins use `bAlphaTexture = true`) as well as stock UT2004 skins (`MercMaleBHeadA`, `AlienFemaleBBodyA`, `Hellion_Garrett_head`). `classify_alpha_texture` inspects the base mip's alpha distribution when `bAlphaTexture` is set: all-opaque (`min >= 250`, e.g., `BSQ_Alpha152_Color1_Body`) -> `Opaque`; `>= 50%` of visible texels (`a >= 16`) opaque (`a >= 240`, e.g., cutout hair/fishnets/solid bodies) -> `Masked`; genuine partial-alpha ghosts/decals (`max = 56`, e.g., `BSQ_FameDouglas_Ghost_Costume`) -> `Translucent`.
- **UT2004 `Combiner` opacity and `CO_Add_With_Mask_Modulation` (`assets/ue2/material.rs`)**: `UCombiner::IsTranslucent()` is unconditionally `false` in UE2 (only a parent `Shader` or `FinalBlend` grants translucency); `eval_combiner` now resets `blend_mode` to `Opaque`, `two_sided` to `false`, and clears `masked`/`alpha_texture`/`two_sided` on the output `IrTexture` so unresolved siblings or env-map specular masks (`BSQ_Zack_Head_Comb`, `BSQ_Zack_Costume4_Comb`) do not turn the mesh invisible or ghost-translucent. `CO_Add_With_Mask_Modulation` (`CombineOperation = 6`, `D3DTOP_MODULATEALPHA_ADDCOLOR`) computes `c1 * mask + c2` (modulating `Material1` env map by `Mask` and adding onto `Material2` diffuse), matching stock UT2004 (`AS_Vehicles_TX.utx`, `AS_FX_TX.utx`) and DOAD (`BSQ_Zack_Costume3_Comb`, `BSQ_Zack_Costume4_Comb`).

## UE2 skeletal meshes with stripped base mesh: LOD 0 render data (2026-12-03)

- Many shipped UT2004 mod meshes (Ballistic, ChaosUT2, Domain, HaloUT, U4E, UnWheel, Jailbreak, FHI, DPM: 44 in the top-50 sweep) have empty base `Wedges`/`Triangles`/`VertInfluences` TLazyArrays and empty LOD `Influences`/`Wedges`/`Faces` (only `Points` survive). UEViewer fails on them too ("bad LOD#0 mesh, switching to base" then "bad base mesh"). The geometry only exists as LOD render data, so Unrealizer now decodes LOD 0's render data when the base mesh has no wedges.
- `FSkelMeshSection` real field order (UC2004 engine source, `UnSkeletalMesh.h`): MaterialIndex, FirstIndex, MinIndex, MaxIndex, TotalVerts, MaxInfluences, ShaderIndex, FirstFace, TotalFaces. Rigid sections reuse `MaxInfluences` as the bone index (UEViewer calls it `BoneIndex`).
- `SkinningData` (engine `SkinningStream`, built by `CreateSkinningStream` in `UnSkeletalTools.cpp`), one entry per wedge in order, ended by `0xFFFFFFFF`: either `0xFnnnnnnn` = copy the (n/6)-th stored vertex, then U, V floats; or `count` influence dwords then U, V. First influence dword: bit 31 = store this vertex for later copies, bits 28-30 = count-1; every influence dword holds `weight*65535` in bits 12-27 and `bone*6` in bits 0-11. Each non-copy wedge consumes the next `SkinPoints` entry (reference-pose, mesh-space position + packed normal). `SoftIndices` (section `FirstFace*3`, `TotalFaces*3`) index the wedges the stream produces.
- Rigid sections: `RigidIndices[FirstIndex .. FirstIndex + TotalFaces*3]` index `VertexStream.Verts` (`FAnimMeshVertex`: pos, normal, U, V; reference-pose mesh space, not bone-local). The engine fills that stream with every wedge, so only referenced vertices are kept.
- Checked against stock meshes with an intact base mesh: HumanFemaleA.ukx meshes and the stock 1st-person weapons (Weapons.ukx) and ONS vehicles rebuild the same positions, UVs, materials and main bones. Expected differences: stream weights are 16-bit and the LOD build drops tiny influences; some 3rd-person weapons (Minigun_3rd, ShieldGun_3rd, AssaultRifle_3rd) are one rigid section on bone 0 (frozen single piece), and a few faces of some materials are dropped from the LOD (AVRiL_3rd, PowerNode), so the LOD path is only used when the base mesh is empty.

## Viewer render guards: empty meshes, huge maps, RotOrigin tilt (2026-12-03)

- **wgpu cannot bind an empty buffer slice** (`viewer/src/render.rs`): `Buffer::slice(..)` on a 0-byte buffer panics ("buffer slice can not be empty"), so a mesh with 0 triangles (e.g. 45 mod skeletal meshes whose geometry lives only in LODs) crashed `render` and the viewer. `split_parts` now gives no GPU parts for an empty mesh and line overlays are a list of chunks (empty list = nothing to draw). `unrealizer render` refuses a 0-triangle subject with a clear "has no geometry" error.
- **Default wgpu `max_buffer_size` is 256 MiB** (`downlevel_defaults` and eframe's default): the wireframe line list of `VCTF-{UEM}GridlockHP` (2.16M triangles) needed 362 MB. Line buffers are chunked by whole line pairs and mesh vertex/index buffers split into re-indexed parts, both sized from `device.limits().max_buffer_size`. A forced 16 MiB split renders the same map pixel-identical.
- **UE2 `RotOrigin` pitch/roll stands non-Z-up meshes up** (UEViewer `CSkelMeshInstance::SetMesh` puts `RotOrigin`/`MeshScale`/`MeshOrigin` in `BaseTransformScaled`): UnWheel `FormulaCar` has `RotOrigin (0, -16384, 16384)`; without the roll it stands on its nose. Stand-alone views and the glTF export now apply only the tilt (`LegacyMeshPlacement::upright_rotator`: pitch and roll, yaw 0), since yaw only turns the model about Z and stock UT2004 characters (`(0, -16384, 0)`) stay byte-identical. The glTF puts it on the mesh node, which is the parent of the root bones (skinned vertices follow the joints); the viewer's glTF loader now places the bind pose by the joints' non-joint ancestor so it matches Blender.
- **Domain 2049 `RebelC00` lies down in bind pose by design**: its placement equals stock `MercMaleD` (`origin (0,0,116)`, `RotOrigin (0,-16384,0)`, scale 0.39); the 3ds Max biped reference pose is horizontal and every animation (`Idle_Rest`, `RunF`) stands it up. Not a placement bug.

## UE2 map-embedded StaticMeshes, early BSP nodes and P8 terrain (2026-12-03)

- **UE2 writes container `DataSize` too small (`assets/common.rs`)**: `FPropertyTag` sizes a struct or array-of-structs value with `FArchiveCountSize`, whose nested tags map every object/name through the base `FArchive::MapObject` (index 0). An inner object ref that is really a 3-byte compact index is written as `0x55 03 xx xx xx` but counted as 1 byte with no size byte, so the outer `DataSize` is one byte short per such ref. Only packages with more than 8191 exports/imports hit it, so it shows up in big maps (UCMP4 `DM-UCMP4-Elucidation`, Rocketeer, HaloUT): StaticMesh `Materials` (array of `FStaticMeshMaterial`) and TerrainInfo `Layers` (struct `TerrainLayer`). The engine never reads `DataSize` for a known property, so we walk tagged-list structs (v118+, all structs except Vector/Rotator/Color; UnProp.cpp `UStructProperty::SerializeItem`) and the named struct arrays, keeping the walk when it is at least `DataSize`. Before v118 structs are binary (DanielsMeshes.usx v115 `Materials` is 3 bytes).
- **Map StaticMeshes with no vertices are real**: ~200-byte exports (CarBall `rf_hat`, UWBA `tower5`, XMPM `MCDBX_force_col`) have sections but empty vertex/index streams and an empty `RawTriangles` lazy array. They now say "empty static mesh". A mesh with vertices but no triangles, or indices past the vertex stream, is reported as a misread instead of exported.
- **Early UE2 `FBspNode` has a dead 16-byte `InclusiveSphereBound`** after `ExclusiveSphereBound` (UC2 source `UnModel.cpp`, removed there at v134). Unreal II (v110) and ChaosUT2/DPM v121/29 maps have it; UT2004 v126-128 do not. We skip it for UE2 below v122 (not UC1).
- **P8 terrain heightmaps (UT2003-era maps)**: `ATerrainInfo::GetHeightmap` returns `256 * byte` for `TEXF_P8` (the palette is ignored; `ConvertHeightmapFormat` does the same when converting to G16). DesertGrave, JunglePass, Orena and Tyhra use them.

## Batch and package search (mod sweep fix, 2026-12-03)

- **A UE1/UE2 class export has a null class reference** (`ClassIndex == 0`
  means the object is a `UClass`), so its class name reads `<none>`; counting
  by class name gave `classes: 0` for Alien Swarm `System/AoAI.u` (21 classes,
  as `script extract` lists). Verified on the real package.
- **A UE2 `Cubemap` export has no mips of its own**: its `Faces[6]` property
  points at six ordinary `Texture` exports, which convert by themselves.
  Reading it as a texture fails with "texture has no mip levels"; this was
  every `partial` package in the 50-mod sweep (CarBall `CB_GameTex.utx` CB1,
  `CB_VehicleSkins2.utx` cellcube).
- **The package version picks the install to borrow stock packages from**:
  the first 8 bytes are the tag `0x9E2A83C1` and the version word (low 16 bits
  version, high 16 licensee); 61-69 UT99, 100-129 UT2004 (UT2004 is 128/29),
  512 UT3. A `.uz2` file has no tag until decompressed.
- **UT2004 Linux installs use lowercase `maps`** next to capitalised
  `Textures`/`System`; search-folder matching must ignore case.

## UT2004 top-50 community mod sweep (2026-12-03, v0.3.2)

Full report: `report/SUMMARY.md` in that sweep's output folder
(2,453 packages, 15,030 viewer renders, 34/50 mods pass).

- **LOD-only UE2 skeletal meshes (`assets/ue2/mesh.rs`)**: 44 community meshes have an empty base `Points`
  array and keep geometry only in `LODModels` (UEViewer converts from `LODModels[0]`). We skip LOD geometry,
  so they load with 0 vertices, and the viewer's renderer then panics on an empty wgpu buffer.
- **UE2 StaticMesh parse failures (`assets/ue2/static_mesh.rs`, `convert/map.rs`)**: 48 meshes (mostly map
  `myLevel` meshes, v128/29) fail with "implausible vertex stream array count" or an over-long compact index.
  `load_static_mesh` drops the real error (`.ok()?`) and reports "could not read StaticMesh".
- **wgpu limits**: a 2.1 M-triangle map needs a 362 MB `lines` buffer; `max_buffer_size` is 256 MB and the
  viewer panics. Terrain with a non-G16 heightmap is skipped (17 maps).
- **Batch (`batch`)**: static-mesh glTFs carry no materials; `--search` is not recursive (a game root finds
  nothing); `Cubemap` exports count as failed textures ("no mip levels"); "partial" has no reason in the JSON.
- **Viewer package search**: `default_search_dirs` only looks beside the package, so a mod outside the game
  folder renders untextured. Stand-alone viewer meshes with pitch/roll `RotOrigin` (Domain 2049 players,
  UnWheel cars) show lying down or on end.

**Re-run after the fixes (v0.3.3, `scripts/sweep.py`, output in `sweep-v2/` beside `report/`):** 43/50 pass
(17 clean, 26 with warnings), 0 failed packages out of 2,713, 15,910 renders. The 7 remaining FAILs are 25
render units: meshes saved empty in the mod itself ("saved empty, nothing to convert", e.g. CarBall `rf_hat`,
UnWheel `hipRoofWall`), which the sweep should score as notes, and 5 "cannot identify image file" hits where
the PNG was valid on re-read (checked while still being written to NFS). Only two of the 25 were re-checked
by hand. GitHub note: a `pull_request` CI run can start minutes late; `gh workflow run ci.yml --ref <branch>`
gives a run on the same commit right away.

## Full asset sweep tooling, 2026-12-03

- A redump Dreamcast GD-ROM (`.cue` with one `.bin` per track) can be read without
  a disc tool: the high-density area starts at sector 45000, each track file
  follows the one before it, a MODE1/2352 sector holds 2048 data bytes after a
  16-byte header, and the ISO 9660 volume descriptor is at sector 45016. File
  extents in the directory records are absolute sector numbers. UT99 Dreamcast
  extracted this way gives 864 files (`BOTPACK.U`, 86 `.DAT`, 88 `.PVR`, 325 `.ADX`).
- `unrealizer batch` does not pick up linear-load streams or loose console files.
  `scan` says "linear-load map stream" for the ones that hold a map;
  `convert <file> --to gltf` converts those, and `render` takes the written glTF
  (`render` on the `.lin` / `.DAT` itself fails on the package tag).
- `render --anim` plays bone animation only. A UE1 vertex mesh loads with
  "0 animations", from the package and from its converted glTF alike, though the
  glTF carries one morph-weight animation per sequence.
- `batch` exits 1 with "no Unreal packages found" on a folder that holds only
  loose files (the PS2 disc root, an unpacked `PSX2LINS.UMD`).
- A full UT99 install takes about 3 minutes through the sweep (batch 131 s, 719
  renders in under a minute, 8 jobs).

## Full asset sweep, first full run (2026-12-03, v0.3.3)

`sweep.py all` over 12 sources: 8.67 million exports listed, 441,028 of them
asset rows (262,432 pass, 7,720 warn, 2,403 fail, 168,473 skipped), the rest
actors and other objects. About 1.5 hours for the 11 UE1-UE3 sources and 25
minutes for UT4, 8 jobs, 63 GB of output. Not tested: UT2003 and UDK (no
files), UE5 (owner's call).

Tool facts:

- **UT4: point `--game` at the client's `Content/Paks`, not the install root.**
  The root also holds a `WindowsServer` pak. Its assets are stripped and win
  over the client's, so every texture fails with "no cooked platform data"
  (0 of 13,354 packages converted on the first pass).
- `batch` on a Paks folder writes one file per package and reports no
  `contents`. It does not convert `.umap` (34 of 38 are "nothing to convert";
  `convert --game <Paks> <map>.umap --to gltf` does, in 8-17 s a map). A font
  package with several `Texture2D` pages gets one PNG (16 pages unwritten).
- `list --game <Paks> <in-archive path>` takes 0.03 s and `render --game` 0.15 s,
  textured. The glTF that `batch` writes for a pak mesh carries no textures,
  so a render of that file is white.
- Over NFS, `unlink` followed by another process writing the same path can
  still read as "no such file" for a moment: 11 of 47,000 renders were
  recorded as failed with their PNG on disk. The sweep now retries.
- Five large UT4 maps timed out at 300 s when eight converted at once onto
  NFS. Alone they take 8-16 s.

What failed, by game (class-default `Default__*` objects left out):

| Game | Count | What |
|---|---|---|
| UC1 | 1,968 | sounds: audio is in XACT banks (catalog: not yet) |
| UC1 | 116 | static meshes: "failed to load StaticMesh" (catalog: open and list only) |
| UC1 | 1 | `MenuLevel.lin`: "failed to load linear-load map" |
| UC2 | 66 | static meshes that fail to load: flat planes and billboards (cloud layers, glass planes, puddles, banners, sky planes) |
| UC2 | 37 | maps: "compact index ... exceeds maximum encoded length", mostly `MapsOnHold` and `TestMaps` |
| Unreal II | 89 | textures in `U2.u`: "no mip levels" |
| Unreal II | 60 | `.u` packages under `System/ParticleRes` that hold a `Level` with no geometry: not playable maps |
| Unreal II | 5 | BSP index out of range, same `ParticleRes` packages |
| UT3 Xbox 360 | 7 | textures: "mip smaller than aligned tile" |
| UT3 Xbox 360 | 2 | `VCTF-Suspense_Necris.xxx` unreadable |
| UT4 | 16 | extra font pages that `batch` does not write |
| UT4 | 4 | 741-byte `SoundWave` stubs with no payload |
| UT4 | 3 | `Vista_01`, `Vista_02` and the map that uses them (`DM-Outpost23`): bounds over 100 km |
| UT4 | 1 | `Landmass_M` texture does not decode |
| UT2004, UC2, Dreamcast | 1 each | one texture with no mips each; `HIFU.PVR` |

UT99 PC, Unreal Gold and UT99 PS2 have no failures. Unreal II has no
skeletal column: its characters are Golem `.gem` files, not package exports.

Largest warning groups: static meshes that render mostly white (UT3 1,005,
Unreal II 961, UT4 650 of 2,221, UT3 Xbox 360 806, PS3 625, UT2004 163), maps
with unresolved textures (most UE1 and UT3 maps, all console maps run without
a stock install), UT2004 skeletal meshes with unresolved textures (303) and
UC2 characters whose skins live in `T_CharacterSkins.utx` (109).

A map that sits inside a sky sphere renders as the sphere from the outside
(UT4 `DM-Backspace`, `CTF-Pistola`): the shot is not blank, so it passes.

## UDK 2015-02 through the asset sweep (2026-12-03, v0.3.3)

- Epic's UDK download is gone. The Internet Archive item `udkbeta-2015` holds
  the last release as `UDKBeta2015.iso` (2.0 GB, SHA-1
  `81abdcbb9d144fd76a9416081a5ea9a0b5d4a7e2`) with `UDKInstall-2015-02.exe`
  inside. `7z x` opens the ISO and then the installer itself, so nothing has to
  be run: 5,636 files, 283 packages, 279 of them UE3 version 868.
- Sweep as a standalone source with the `ut3` profile, 2 minutes:

  | Class | Result |
  |---|---|
  | Textures | 2,268 pass, 402 warn (368 fully transparent editor textures), 20 fail (HDR float, render-target and V8U8 formats) |
  | Sounds | 701 pass |
  | Scripts | 2,368 classes extracted from 18 `.u` packages |
  | Skeletal meshes | 0 of 31: "UE3 multi-size skeletal index buffer (package version 868 >= 806)" |
  | Static meshes | 0 of 671: "UE3 StaticMesh for package version 868 (only 472..685 is implemented)" |
  | Maps | 0 of 20: they load with 0 triangles |
  | Packages | 3 `RefShaderCache` / `LocalShaderCache` files unreadable |

- Every mesh and map failure is a clean "unsupported" error, not a crash. The
  support catalog says the same for UDK meshes and maps. It lists UDK sounds as
  "not yet", but all 701 `SoundNodeWave` exports convert.

## Fixes from the first full sweep (2026-12-04, branch `fix/sweep-bugs`)

Each fix was checked on the failing assets themselves, then by re-running the
sweep on UC2, Unreal II, UT2004, UT3 Xbox 360, UT99 Dreamcast and UT4.

- **UC2 strip sections hold `NumFaces + 2` indices.** `NumFaces` counts the
  strip's triangles, not its indices: on 96 sections in `S_LI_Station` and
  `S_NK_Tech` every strip runs exactly to the next section's `FirstIndex`.
  Reading only `NumFaces` indices dropped two triangles from every UC2 static
  mesh and left 2-triangle planes (sky planes, puddles, glass) with none. All
  66 failing meshes render; the `DM-Praxis` tube goes from 118 to 120 triangles.
- **UC2 development maps (licensee 0, versions 123-132) keep the dead 16-byte
  `InclusiveSphereBound` in each BSP node**, which UT2004 (also v128) dropped.
  The version cannot pick the layout, so the reader retries with the sphere
  when the usual node layout fails. All 37 `MapsOnHold`/`TestMaps` failures
  load; UC2 maps from v134 up never needed it.
- **Textures saved with no pixel bytes** (all 89 `U2.u` sprite frames: a
  32x32 mip chain whose lazy arrays are all length 0; UT2004
  `X_jm-prefabs.jm_wall_brick2` and UC2 `TPU_Powerups_Armor` with no mips)
  now say "texture saved empty", and the sweep counts them as skipped.
- **Xbox 360 G8 tiles are 32 texels, and thin mips start the packed tail.**
  `UTGame.xxx` stores a 4x256 G8 ramp as 32x256 bytes and a 256x2 one as
  256x32, with the texels 16 in along the short side (a full untile shows the
  smaller mips at 8, 4 and 0). Small square G8 surfaces are padded to 4 KB, so
  tiled offsets are checked against the stored bytes. 7 failures fixed; 4 thin
  DXT/G8 gradients that came out striped or blank (`LowContrast_Gradient`,
  `T_CH_Necris_Gradient`, `T_VH_All_Burnout_*`) are now smooth; all other
  textures in `UTGame.xxx` and `Engine.xxx` are byte-identical. Square DXT
  mips under 16 texels keep the old placement (a 64-texel tail offset made
  `Engine.Gray` 8x8 black).
- **UE4 font packages hold several `Texture2D` pages**; `batch` now writes
  each (`<Package>_<Page>.png` after the first). UT4 `fntAmbex36/72`: 16 more pages.
- **Dreamcast PVRT data formats 0x10/0x11 are small VQ**: VQ with a codebook
  sized by width (16/32/128/256 entries; 16/64/256 with mipmaps, PuyoTools).
  `DPWWW/MODEL/HIFU.PVR` (32x32, mips, 64 entries) decodes.
- **Unreal II `System/ParticleRes/*.u` hold the editor's `MyLevel`**, empty or
  half-built (licensees 1331/1585/2481). They are not maps; the sweep now skips
  a failing level inside a `.u`. Adding 1331/1585 to `is_unreal2` did not make
  their BSP or `ImpactFX.StaticMesh1` read, so it was left out.
- Left open: `WAR-ColdHarbor.xxx` and `VCTF-Suspense_Necris.xxx` (UT3 Xbox
  360) fail LZX at the first block ("invalid path lengths"; other window sizes
  fail earlier), possibly a damaged rip. Four UT4 announcer `SoundWave`s are
  741-byte stubs with no inline or `.ubulk` payload; the error now says so.

## UE1 short palettes (UT99 build 222 menus, 2026-12-03)

- **A `UPalette` can hold fewer than 256 colors.** UT99 prototype build 222
  ships 61 menu textures (43 in `UMenu.u`, e.g. `ChkChecked`; 18 in
  `UWindow.u`, e.g. `MenuBar`) whose palettes store 4-5 `FColor`s. The game
  loads them. Unrealizer 0.3.3 and umodel both rejected them; the reader now
  accepts 1-256 colors and pads the rest with zeroed `FColor`s (black,
  alpha 0) before the usual P8 alpha rules run, so an all-alpha-0 short
  palette still comes out opaque. 0 or more than 256 colors is still an error.
- Checked with `unrealizer batch` on the build 222 `System` folder: both
  packages convert fully, and all 95 of their textures match the reference
  PNGs RGB-for-RGB (a standalone decoder that pads with black and matched
  umodel on every normal texture). The same research found no short palettes
  in build 221 or retail UT99 (about 17,000 textures).
