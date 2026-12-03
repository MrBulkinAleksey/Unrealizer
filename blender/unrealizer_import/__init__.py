"""Import Unreal Engine game packages into Blender through the Unrealizer CLI.

File > Import > Unreal Package (Unrealizer) runs `unrealizer` on the chosen
package(s), then imports the glTF it writes with Blender's own glTF importer,
so skeletons, skin weights, animations (as actions) and textured materials
come across as they are in the glTF.
"""

bl_info = {
    "name": "Unrealizer Importer",
    "author": "Unrealizer contributors",
    "version": (0, 3, 1),
    "blender": (4, 2, 0),
    "location": "File > Import > Unreal Package (Unrealizer)",
    "description": "Import UT99, UT2004, Unreal II, UT3, UE4 and UE5 characters, weapons, meshes and maps",
    "category": "Import-Export",
}

import os
import tempfile

import bpy
from bpy.props import BoolProperty, CollectionProperty, EnumProperty, FloatProperty, StringProperty
from bpy.types import AddonPreferences, Operator, OperatorFileListElement
from bpy_extras.io_utils import ImportHelper

from . import cli

ASSET_DEFAULT = "__DEFAULT__"
ASSET_ALL = "__ALL__"

# Enum items must stay referenced while Blender shows them, and listing a
# package runs the CLI, so both are cached per package path.
_exports_cache = {}
_enum_items_cache = {}


def _prefs(context):
    return context.preferences.addons[__package__].preferences


def _ue45_opts(op, context):
    prefs = _prefs(context)
    game = (getattr(op, "game_dir", "") or prefs.game_dir or "").strip()
    if game:
        game = bpy.path.abspath(game)
    ue_version = (getattr(op, "ue_version", "") or prefs.ue_version or "").strip()
    usmap = (getattr(op, "usmap", "") or prefs.usmap or "").strip()
    if usmap:
        usmap = bpy.path.abspath(usmap)
    aes_key = (getattr(op, "aes_key", "") or prefs.aes_key or "").strip()
    return {
        "game": game,
        "ue_version": ue_version,
        "usmap": usmap,
        "aes_key": aes_key,
    }


def _cached_assets(binary, package, game="", ue_version="", usmap="", aes_key=""):
    mtime = os.path.getmtime(package) if os.path.isfile(package) else None
    key = (package, mtime, game, ue_version, usmap, aes_key)
    if key not in _exports_cache:
        try:
            _exports_cache[key] = cli.importable_assets(
                cli.list_exports(
                    binary,
                    package,
                    game=game,
                    ue_version=ue_version,
                    usmap=usmap,
                    aes_key=aes_key,
                )
            )
        except (cli.UnrealizerError, OSError, ValueError, KeyError, TypeError):
            return (None, [])
    return _exports_cache[key]


def _selected_package(op, context):
    params = getattr(getattr(context, "space_data", None), "params", None)
    if params is not None and params.filename:
        directory = params.directory.decode() if isinstance(params.directory, bytes) else params.directory
        return os.path.join(directory, params.filename)
    return op.filepath


def _asset_items(self, context):
    items = [
        (ASSET_DEFAULT, "Package default", "The CLI's pick: the package's first mesh, or the whole map"),
        (ASSET_ALL, "All meshes", "Every skeletal / vertex mesh in the package, each in its own collection"),
    ]
    package = _selected_package(self, context)
    opts = _ue45_opts(self, context)
    if package and (os.path.isfile(package) or opts["game"]):
        try:
            binary = cli.find_binary(_prefs(context).binary)
            _, meshes = _cached_assets(binary, package, **opts)
        except (cli.UnrealizerError, OSError):
            meshes = []
        items += [(name, name, f"Import {name}") for name in meshes]
    _enum_items_cache[package] = items
    return items


class UnrealizerPreferences(AddonPreferences):
    bl_idname = __package__

    binary: StringProperty(
        name="Unrealizer CLI",
        description="Path to the unrealizer executable. Empty: use the add-on's bin/ folder, then PATH",
        subtype="FILE_PATH",
    )
    cache_dir: StringProperty(
        name="Conversion folder",
        description="Where converted glTF folders are written. Empty: the system temp folder",
        subtype="DIR_PATH",
    )
    search_dirs: StringProperty(
        name="Game folders",
        description="';'-separated game install folders searched for packages a map or mesh imports",
    )
    game_dir: StringProperty(
        name="UE4/UE5 game folder",
        description="Game install, Content/Paks folder, or .pak/.utoc archive for --game",
        subtype="DIR_PATH",
    )
    ue_version: StringProperty(
        name="UE version (--ue)",
        description="Default UE4/UE5 release for unversioned cooked assets (e.g. 4.18, 4.27, 5.1, ut4)",
    )
    usmap: StringProperty(
        name=".usmap mappings",
        description="Optional .usmap file for unversioned UE4/UE5 properties",
        subtype="FILE_PATH",
    )
    aes_key: StringProperty(
        name="AES-256 key",
        description="Optional AES-256 key (hex or base64) for encrypted .pak/.utoc archives",
    )

    def draw(self, context):
        layout = self.layout
        layout.prop(self, "binary")
        layout.prop(self, "cache_dir")
        layout.prop(self, "search_dirs")
        box = layout.box()
        box.label(text="UE4 / UE5 defaults")
        box.prop(self, "game_dir")
        box.prop(self, "ue_version")
        box.prop(self, "usmap")
        box.prop(self, "aes_key")
        try:
            layout.label(text=f"Using: {cli.find_binary(self.binary)}", icon="CHECKMARK")
        except cli.UnrealizerError as err:
            layout.label(text=str(err), icon="ERROR")


class IMPORT_SCENE_OT_unrealizer(Operator, ImportHelper):
    """Import an Unreal package (character, weapon, static mesh or map) via Unrealizer"""

    bl_idname = "import_scene.unrealizer"
    bl_label = "Import Unreal Package"
    bl_options = {"REGISTER", "UNDO", "PRESET"}

    filter_glob: StringProperty(
        default=";".join("*" + ext for ext in cli.PACKAGE_EXTENSIONS), options={"HIDDEN"}
    )
    files: CollectionProperty(type=OperatorFileListElement, options={"HIDDEN", "SKIP_SAVE"})
    directory: StringProperty(subtype="DIR_PATH", options={"HIDDEN", "SKIP_SAVE"})

    asset: EnumProperty(name="Mesh", description="Which mesh in the package to import", items=_asset_items)
    skins: StringProperty(
        name="Skin packages",
        description="';'-separated texture packages holding the mesh's skins (e.g. PlayerSkins.utx)",
    )
    search: StringProperty(
        name="Search folders",
        description="';'-separated folders searched for packages this one imports (added to the preferences' game folders)",
    )
    anims: StringProperty(
        name="UE4/5 Animations",
        description="';'-separated UE4/UE5 AnimSequence .uasset packages (or /Game/... paths with --game) to bake into the character",
    )
    game_dir: StringProperty(
        name="UE4/5 Game (--game)",
        description="Override add-on preference: game install, Content/Paks folder, or .pak/.utoc",
        subtype="DIR_PATH",
    )
    ue_version: StringProperty(
        name="UE Version (--ue)",
        description="Override add-on preference (e.g. 4.18, 4.27, 5.1, ut4)",
    )
    usmap: StringProperty(
        name=".usmap (--usmap)",
        description="Override add-on preference: path to .usmap type mappings",
        subtype="FILE_PATH",
    )
    aes_key: StringProperty(
        name="AES Key",
        description="Override add-on preference: AES-256 hex or base64 key",
    )
    scale: FloatProperty(
        name="Scale",
        description="Scale applied to imported objects. 1 keeps Unreal units; 0.02 is roughly meters",
        default=1.0, min=0.0001, soft_max=10.0,
    )
    bone_heuristic: EnumProperty(
        name="Bone Dir",
        description="How Blender's glTF importer orients bones",
        items=[
            ("BLENDER", "Blender (best for re-posing)", ""),
            ("TEMPERANCE", "Temperance (average)", ""),
            ("FORTUNE", "Fortune (may look better, less accurate)", ""),
        ],
        default="BLENDER",
    )
    pack_images: BoolProperty(
        name="Pack Images",
        description="Store textures inside the .blend so it does not depend on the conversion folder",
        default=True,
    )

    def draw(self, context):
        layout = self.layout
        layout.use_property_split = True
        layout.use_property_decorate = False
        package = _selected_package(self, context)
        opts = _ue45_opts(self, context)
        kind = None
        if package and (os.path.isfile(package) or opts["game"]) and not package.lower().endswith(".3d"):
            try:
                kind, _ = _cached_assets(cli.find_binary(_prefs(context).binary), package, **opts)
            except (cli.UnrealizerError, OSError):
                pass
        if kind:
            layout.label(text={"map": "Map", "mesh": "Character / weapon / mesh", "static": "Static mesh"}[kind])
        if kind == "mesh":
            layout.prop(self, "asset")
            layout.prop(self, "skins")
            layout.prop(self, "anims")
        layout.prop(self, "search")
        layout.prop(self, "scale")
        layout.prop(self, "bone_heuristic")
        layout.prop(self, "pack_images")
        box = layout.box()
        box.label(text="UE4 / UE5 options")
        box.prop(self, "game_dir")
        box.prop(self, "ue_version")
        box.prop(self, "usmap")
        box.prop(self, "aes_key")

    def execute(self, context):
        prefs = _prefs(context)
        try:
            binary = cli.find_binary(prefs.binary)
        except cli.UnrealizerError as err:
            self.report({"ERROR"}, str(err))
            return {"CANCELLED"}

        packages = [os.path.join(self.directory, f.name) for f in self.files if f.name] or [self.filepath]
        cache_root = bpy.path.abspath(prefs.cache_dir) or os.path.join(tempfile.gettempdir(), "unrealizer-blender")
        skins = cli.split_paths(self.skins)
        search = cli.split_paths(self.search) + cli.split_paths(prefs.search_dirs)
        anims = cli.split_paths(self.anims)
        ue45_opts = _ue45_opts(self, context)

        imported, failed = [], []
        wm = context.window_manager
        wm.progress_begin(0, len(packages))
        for i, package in enumerate(packages):
            try:
                for name in self._import_package(
                    context, binary, package, cache_root, skins, search, anims, ue45_opts
                ):
                    imported.append(name)
            except (cli.UnrealizerError, OSError, RuntimeError) as err:
                failed.append(os.path.basename(package))
                self.report({"WARNING"}, f"{os.path.basename(package)}: {err}")
            wm.progress_update(i + 1)
        wm.progress_end()

        if not imported:
            self.report({"ERROR"}, f"Nothing imported ({', '.join(failed)} failed; see the Info log)")
            return {"CANCELLED"}
        summary = f"Imported {', '.join(imported)}"
        if failed:
            summary += f"; failed: {', '.join(failed)}"
        self.report({"INFO"}, summary)
        return {"FINISHED"}

    def _import_package(self, context, binary, package, cache_root, skins, search, anims, ue45_opts):
        if package.lower().endswith(".3d"):
            kind, assets = None, [None]
        else:
            kind, meshes = _cached_assets(binary, package, **ue45_opts)
            if kind is None:
                raise cli.UnrealizerError("no map, skeletal, vertex or static mesh in this package")
            if kind == "mesh" and self.asset == ASSET_ALL:
                assets = meshes
            elif kind == "mesh" and self.asset in meshes:
                assets = [self.asset]
            else:
                assets = [None]

        names = []
        for asset in assets:
            out_dir = cli.output_dir_for(cache_root, package, asset)
            gltf = cli.convert(
                binary,
                package,
                out_dir,
                kind=kind,
                asset=asset,
                skins=skins,
                search=search,
                anims=anims,
                **ue45_opts,
            )
            names.append(self._import_gltf(context, gltf))
        return names

    def _import_gltf(self, context, gltf):
        name = os.path.splitext(os.path.basename(gltf))[0]
        collection = bpy.data.collections.new(name)
        context.scene.collection.children.link(collection)
        layer = context.view_layer.layer_collection.children[collection.name]
        context.view_layer.active_layer_collection = layer

        objects_before, images_before = set(bpy.data.objects), set(bpy.data.images)
        result = bpy.ops.import_scene.gltf(filepath=gltf, bone_heuristic=self.bone_heuristic)
        if "FINISHED" not in result:
            raise RuntimeError(f"Blender's glTF importer could not read {gltf}")

        for obj in set(bpy.data.objects) - objects_before:
            if obj.parent is None and collection in obj.users_collection:
                obj.scale = [s * self.scale for s in obj.scale]
                obj.location = [c * self.scale for c in obj.location]
        if self.pack_images:
            for image in set(bpy.data.images) - images_before:
                if image.source == "FILE" and not image.packed_file:
                    image.pack()
        return collection.name


def menu_func_import(self, context):
    self.layout.operator(IMPORT_SCENE_OT_unrealizer.bl_idname, text="Unreal Package (Unrealizer)")


classes = (UnrealizerPreferences, IMPORT_SCENE_OT_unrealizer)


def register():
    for cls in classes:
        bpy.utils.register_class(cls)
    bpy.types.TOPBAR_MT_file_import.append(menu_func_import)


def unregister():
    bpy.types.TOPBAR_MT_file_import.remove(menu_func_import)
    for cls in reversed(classes):
        bpy.utils.unregister_class(cls)
