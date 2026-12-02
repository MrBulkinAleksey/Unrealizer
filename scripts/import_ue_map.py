"""Import an Unrealizer UE3 map with its collision, materials, and lights.

Run inside Unreal Editor with Python, Interchange, and Geometry Script enabled.
"""

import json
from pathlib import Path
import re
import runpy

import unreal


def _convex_shapes(hulls):
    options = unreal.GeometryScriptCollisionFromMeshOptions()
    options.method = unreal.GeometryScriptCollisionGenerationMethod.CONVEX_HULLS
    options.auto_detect_spheres = False
    options.auto_detect_boxes = False
    options.auto_detect_capsules = False
    options.simplify_hulls = False
    options.remove_fully_contained_shapes = False
    options.emit_transaction = False

    shapes = unreal.GeometryScriptSimpleCollision()
    for hull in hulls:
        buffers = unreal.GeometryScriptSimpleMeshBuffers()
        buffers.vertices = [unreal.Vector(*v) for v in hull['vertices']]
        buffers.triangles = [unreal.IntVector(*t) for t in hull['triangles']]
        mesh = unreal.DynamicMesh()
        mesh.append_buffers_to_mesh(buffers)
        hull_shape = unreal.GeometryScript_Collision.generate_collision_from_mesh(mesh, options)
        if hull_shape.get_simple_collision_shape_count() != 1:
            raise ValueError('A source convex hull did not produce one simple collision shape')
        shapes.combine_simple_collision(hull_shape)
    return shapes


def _additive_materials(assets, gltf):
    native_key = 'unrealizer_ue3_blend'
    used = {primitive['material'] for index in assets for primitive in gltf['meshes'][index]['primitives']
            if 'material' in primitive}
    expected = {index for index in used
                if gltf['materials'][index].get('extras', {}).get(native_key) == 'additive'}
    if not expected:
        return []

    additive = {}
    inspected = set()
    for mesh in assets.values():
        for entry in mesh.get_editor_property('static_materials'):
            mat = entry.get_editor_property('material_interface')
            if not isinstance(mat, unreal.MaterialInstanceConstant) or mat.get_path_name() in inspected:
                continue
            inspected.add(mat.get_path_name())
            data = mat.get_editor_property('asset_import_data')
            if not isinstance(data, unreal.InterchangeAssetImportData):
                continue
            # The factory UID keeps the original glTF material index despite renamed assets.
            match = re.search(r'_material_(\d+)$', data.get_editor_property('node_unique_id'))
            if match and (index := int(match.group(1))) in expected:
                if additive.setdefault(index, mat) != mat:
                    raise RuntimeError(f'Interchange split glTF material {index} across imported assets')
    if additive.keys() != expected:
        raise RuntimeError(f'Could not locate imported additive material slots {sorted(expected - additive.keys())}')
    return list(additive.values())


def _spotlight_ranges(gltf):
    extension = 'KHR_lights_punctual'
    lights = gltf.get('extensions', {}).get(extension, {}).get('lights', [])
    ranges = {}
    for index, node in enumerate(gltf['nodes']):
        punctual = node.get('extensions', {}).get(extension)
        if punctual is None:
            continue
        light = lights[punctual['light']]
        if light['type'] == 'spot' and 'range' in light:
            ranges[index] = light['range'] * 100.0  # metres to centimetres
    return ranges


def import_map(gltf_path, destination, *, save=False, baked_lighting=True):
    """Import into the open level and restore the map's UE3 settings."""
    gltf_path = Path(gltf_path).resolve()
    gltf = json.loads(gltf_path.read_text(encoding='utf-8'))
    sidecar = json.loads(gltf_path.with_name('map.json').read_text(encoding='utf-8'))
    collision = sidecar.get('collision')
    if not collision or collision.get('version') != 1 or collision.get('gltf') != gltf_path.name:
        raise ValueError(f'No matching Unrealizer UE3 collision manifest for {gltf_path}')

    modes = collision['meshes']
    nodes = {index: node['mesh'] for index, node in enumerate(gltf['nodes']) if 'mesh' in node}
    disabled = set(collision['disabled_nodes'])
    if len(modes) != len(gltf['meshes']) or not disabled.issubset(nodes):
        raise ValueError('The collision manifest does not describe the glTF meshes and nodes')
    if any(entry['mode'] not in {'convex', 'triangles', 'none', 'unavailable'} for entry in modes):
        raise ValueError('Unrecognized collision mode in map.json')
    if any(entry['mode'] == 'convex' for entry in modes) and not hasattr(unreal, 'GeometryScript_Collision'):
        raise RuntimeError('Enable the Geometry Script plugin to import the source convex hulls')

    spot_ranges = _spotlight_ranges(gltf)
    shapes = {index: _convex_shapes(entry['hulls']) for index, entry in enumerate(modes)
              if entry['mode'] == 'convex'}
    editor = unreal.get_editor_subsystem(unreal.EditorActorSubsystem)
    before = {actor.get_path_name() for actor in editor.get_all_level_actors()}
    manager = unreal.InterchangeManager.get_interchange_manager_scripted()
    params = unreal.ImportAssetParameters()
    params.is_automated = True
    source = manager.create_source_data(str(gltf_path))
    if not manager.import_scene(destination, source, params):
        raise RuntimeError(f'Interchange could not import {gltf_path}')

    by_node = {}
    spots_by_node = {}
    assets = {}
    source_by_asset = {}
    for actor in editor.get_all_level_actors():
        is_mesh = isinstance(actor, unreal.StaticMeshActor)
        is_spot = bool(spot_ranges) and isinstance(actor, unreal.SpotLight)
        if not (is_mesh or is_spot) or actor.get_path_name() in before:
            continue
        # Interchange's glTF scene actors keep the source node index in their object names.
        match = re.search(r'_node_(\d+)(?:_\d+)?$', actor.get_name())
        index = int(match.group(1)) if match else None
        if is_spot:
            if index in spot_ranges:
                if index in spots_by_node:
                    raise RuntimeError(f'Cannot match spotlight {actor.get_name()} to a unique glTF node')
                spots_by_node[index] = actor.get_component_by_class(unreal.SpotLightComponent)
            continue
        if index not in nodes or index in by_node:
            raise RuntimeError(f'Cannot match imported actor {actor.get_name()} to a unique glTF node')
        component = actor.get_component_by_class(unreal.StaticMeshComponent)
        mesh = component.get_editor_property('static_mesh')
        mesh_index = nodes[index]
        if mesh is None or assets.setdefault(mesh_index, mesh) != mesh:
            raise RuntimeError(f'Interchange split glTF mesh {mesh_index} across imported assets')
        if source_by_asset.setdefault(mesh.get_path_name(), mesh_index) != mesh_index:
            raise RuntimeError(f'Interchange combined different glTF meshes into {mesh.get_name()}')
        by_node[index] = component
    if by_node.keys() != nodes.keys():
        raise RuntimeError('Interchange did not import every glTF mesh node as a Static Mesh Actor')
    if spots_by_node.keys() != spot_ranges.keys():
        raise RuntimeError('Interchange did not import every glTF spotlight with a finite range')

    additive_materials = _additive_materials(assets, gltf)

    bodies = {}
    for index, mesh in assets.items():
        if modes[index]['mode'] in {'convex', 'triangles'}:
            body = mesh.get_editor_property('body_setup')
            if body is None:
                raise RuntimeError(f'No BodySetup on {mesh.get_name()}')
            bodies[index] = body

    for index, body in bodies.items():
        if modes[index]['mode'] == 'convex':
            options = unreal.GeometryScriptSetSimpleCollisionOptions()
            options.emit_transaction = False
            unreal.GeometryScript_Collision.set_simple_collision_of_static_mesh(shapes[index], assets[index], options)
        else:
            body.set_editor_property('collision_trace_flag', unreal.CollisionTraceFlag.CTF_USE_COMPLEX_AS_SIMPLE)

    disabled_count = 0
    for index, component in by_node.items():
        mode = modes[nodes[index]]['mode']
        if index in disabled or mode == 'none':
            component.set_collision_profile_name('NoCollision')
            disabled_count += 1
        elif mode == 'triangles':
            state = component.get_collision_enabled()
            component.set_collision_enabled(unreal.CollisionEnabled.NO_COLLISION)
            component.set_collision_enabled(state)

    for mat in additive_materials:
        overrides = mat.get_editor_property('base_property_overrides')
        overrides.set_editor_property('override_blend_mode', True)
        overrides.set_editor_property('blend_mode', unreal.BlendMode.BLEND_ADDITIVE)
        mat.set_editor_property('base_property_overrides', overrides)
        unreal.MaterialEditingLibrary.update_material_instance(mat)

    # Interchange restores spotlight angles and intensity but can omit the glTF range.
    for index, component in spots_by_node.items():
        component.set_editor_property('attenuation_radius', spot_ranges[index])

    baked_count = 0
    bsp_count = 0
    baked = sidecar.get('baked_lighting')
    if baked_lighting and baked:
        helper = runpy.run_path(str(gltf_path.with_name('apply_ue_lightmaps.py')))
        atlas_assets = {}
        baked_count = helper['apply_baked_lighting'](
            gltf_path.parent, destination, gltf, baked, by_node, atlas_assets=atlas_assets)
        if 'bsp' in baked:
            bsp_count = helper['apply_bsp_lighting'](
                gltf_path, destination, gltf, baked['bsp'], by_node, atlas_assets)

    if save:
        levels = unreal.get_editor_subsystem(unreal.LevelEditorSubsystem)
        if not unreal.EditorAssetLibrary.save_directory(destination, only_if_is_dirty=False, recursive=True):
            raise RuntimeError(f'Could not save assets in {destination}')
        if not levels.save_current_level():
            raise RuntimeError('Could not save the level')
    return {'mesh_assets': len(assets), 'mesh_actors': len(by_node),
            'convex_meshes': len(shapes), 'triangle_meshes': len(bodies) - len(shapes),
            'convex_hulls': sum(shape.get_simple_collision_shape_count() for shape in shapes.values()),
            'disabled_actors': disabled_count, 'additive_materials': len(additive_materials),
            'spotlight_ranges': len(spots_by_node),
            'baked_lightmaps': baked_count,
            'bsp_lightmap_sections': bsp_count,
            'unavailable_meshes': sum(modes[index]['mode'] == 'unavailable' for index in assets)}


if __name__ == '__main__':
    folder = Path(__file__).resolve().parent
    manifest = json.loads((folder / 'map.json').read_text(encoding='utf-8'))
    gltf = folder / manifest['collision']['gltf']
    destination = '/Game/Unrealizer/' + re.sub(r'[^a-zA-Z0-9_]', '_', gltf.stem)
    unreal.log(f'Unrealizer map import: {import_map(gltf, destination)}')
