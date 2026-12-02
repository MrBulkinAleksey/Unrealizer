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


def _transparent_meshes(gltf):
    materials = gltf.get('materials', [])
    blended = {i for i, mat in enumerate(materials)
               if mat.get('alphaMode') == 'BLEND'
               or mat.get('extras', {}).get('unrealizer_ue3_blend') == 'additive'}
    return {i for i, mesh in enumerate(gltf['meshes'])
            if any(primitive.get('material') in blended for primitive in mesh['primitives'])}


def _player_starts(editor, actors, start_class):
    for source in actors:
        if source['class'].lower() not in ('playerstart', 'utteamplayerstart'):
            continue
        pitch, yaw, roll = (value * (360.0 / 65536.0) for value in source['rotation'])
        actor = editor.spawn_actor_from_class(
            start_class, unreal.Vector(*source['location']),
            unreal.Rotator(pitch=pitch, yaw=yaw, roll=roll))
        if actor is None:
            raise RuntimeError(f'Could not spawn player start {source["id"]}')
        actor.set_actor_label(f'{source["name"]}_{source["id"]}')
        yield actor


def _import_lifts(editor, actors, gltf, components, modes):
    motions = [actor for actor in actors if actor.get('lift_motion')]
    if not motions:
        return 0, 0
    lift_class = getattr(unreal, 'UTImportedLift', None)
    exit_class = getattr(unreal, 'UTLiftExit', None)
    if lift_class is None or exit_class is None:
        unreal.log_warning('Install the UTImportedLift and UTLiftExit classes to activate imported lifts')
        return 0, 0

    by_export = {}
    for node, component in components.items():
        export = gltf['nodes'][node].get('extras', {}).get('unrealizer_source_export')
        if export is not None:
            if export in by_export:
                raise ValueError(f'Multiple glTF placements match UE3 mover export {export}')
            by_export[export] = (node, component)

    lift_count = 0
    exit_count = 0
    for source in motions:
        export = source['id']
        node, original = by_export.get(export, (None, None))
        if (original is None or modes[gltf['nodes'][node]['mesh']]['mode'] != 'convex'
                or original.get_collision_enabled() == unreal.CollisionEnabled.NO_COLLISION):
            unreal.log_warning(f'UE3 lift {export} has no imported convex platform collision')
            continue
        owner = original.get_owner()
        lift = editor.spawn_actor_from_class(lift_class, owner.get_actor_location(), owner.get_actor_rotation())
        if lift is None:
            raise RuntimeError(f'Could not spawn UE3 lift {export}')
        lift.set_actor_label(f'UT3 Lift {export}')
        lift.set_actor_scale3d(owner.get_actor_scale3d())
        motion = source['lift_motion']
        lift.set_editor_property('travel_offset', unreal.Vector(*motion['displacement']))
        lift.set_editor_property('travel_seconds', motion['duration'])
        platform = lift.get_editor_property('platform')
        platform.set_static_mesh(original.get_editor_property('static_mesh'))
        for slot in range(original.get_num_materials()):
            platform.set_material(slot, original.get_material(slot))
        primitive_data = original.get_editor_property('custom_primitive_data').get_editor_property('data')
        if primitive_data:
            platform.set_default_custom_primitive_data_float_array(0, primitive_data)
        if original.get_editor_property('disallow_nanite'):
            platform.set_editor_property('disallow_nanite', True)

        centers = {actor['id'] for actor in actors
                   if actor['class'].lower() == 'liftcenter' and actor.get('lift') == export}
        for actor in actors:
            cls = actor['class'].lower()
            if actor.get('base') == export and actor['id'] in by_export:
                _, attachment = by_export[actor['id']]
                attachment.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
                attachment.set_editor_property('can_ever_affect_navigation', False)
                attachment.set_collision_profile_name('NoCollision')
                rule = unreal.AttachmentRule.KEEP_WORLD
                if not attachment.get_owner().attach_to_actor(lift, '', rule, rule, rule, False):
                    raise RuntimeError(f'Could not attach UE3 mover export {actor["id"]} to lift {export}')
            if cls in ('liftexit', 'utjumpliftexit') and actor.get('lift') in centers:
                endpoint = editor.spawn_actor_from_class(exit_class, unreal.Vector(*actor['location']))
                if endpoint is None:
                    raise RuntimeError(f'Could not spawn UE3 lift exit {actor["id"]}')
                endpoint.set_actor_label(f'UT3 Lift Exit {actor["id"]}')
                jump = cls == 'utjumpliftexit'
                endpoint.set_editor_properties({'my_lift': lift, 'lift_jump': jump, 'only_exit': jump})
                exit_count += 1
        if not editor.destroy_actor(owner):
            raise RuntimeError(f'Could not remove the static placement for UE3 lift {export}')
        lift_count += 1
    return lift_count, exit_count


def import_blocking_volumes(editor, actors, destination):
    """Build hidden collision from the authored BlockingVolume faces."""
    brushes = [actor for actor in actors
               if actor['class'].lower() == 'blockingvolume' and actor.get('brush_faces')]
    if not brushes:
        return 0
    path = destination + '/SM_UT3BlockingVolumes'
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        raise RuntimeError(f'Blocking-volume mesh already exists: {path}')
    vertices = []
    triangles = []
    for brush in brushes:
        for points in brush['brush_faces']:
            first = len(vertices)
            vertices.extend(unreal.Vector(*point) for point in points)
            # Keep disconnected brush faces separate so intersecting volumes do not
            # invalidate the mesh as non-manifold.
            triangles.extend(unreal.IntVector(first, first + i, first + i + 1)
                             for i in range(1, len(points) - 1))
    data = unreal.GeometryScriptSimpleMeshBuffers()
    data.vertices = vertices
    data.uv0 = [unreal.Vector2D()] * len(vertices)  # StaticMesh build requires a UV channel.
    data.triangles = triangles
    dynamic_mesh = unreal.DynamicMesh()
    dynamic_mesh.append_buffers_to_mesh(data)
    options = unreal.GeometryScriptCreateNewStaticMeshAssetOptions()
    options.collision_mode = unreal.CollisionTraceFlag.CTF_USE_COMPLEX_AS_SIMPLE
    mesh, _ = unreal.GeometryScript_NewAssetUtils.create_new_static_mesh_asset_from_mesh(
        dynamic_mesh, path, options)
    if mesh is None:
        raise RuntimeError('Could not create blocking-volume collision')
    mesh.get_editor_property('body_setup').set_editor_property('double_sided_geometry', True)
    actor = editor.spawn_actor_from_class(unreal.StaticMeshActor, unreal.Vector())
    actor.set_actor_label('UT3 Blocking Volumes')
    component = actor.get_component_by_class(unreal.StaticMeshComponent)
    component.set_static_mesh(mesh)
    component.set_collision_profile_name('BlockAll')
    component.set_visibility(False)
    actor.set_actor_hidden_in_game(True)
    return len(brushes)


def import_map(gltf_path, destination, *, save=False, baked_lighting=True,
               directional_mesh_lighting=True, player_start_class=None):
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
    transparent = _transparent_meshes(gltf)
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
            mesh = assets[index]
            if mesh.get_editor_property('has_navigation_data'):
                # Interchange can cache navigation before the authored collision mode is set.
                mesh.set_editor_property('has_navigation_data', False)
                mesh.set_editor_property('has_navigation_data', True)

    disabled_count = 0
    fallback_count = 0
    for index, component in by_node.items():
        mode = modes[nodes[index]]['mode']
        if nodes[index] in transparent:
            component.set_editor_property('disallow_nanite', True)
            fallback_count += 1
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
            gltf_path.parent, destination, gltf, baked, by_node, atlas_assets=atlas_assets,
            directional=directional_mesh_lighting)
        if 'bsp' in baked:
            bsp_count = helper['apply_bsp_lighting'](
                gltf_path, destination, gltf, baked['bsp'], by_node, atlas_assets)

    map_actors = sidecar.get('map_actors', [])
    start_count = sum(1 for _ in _player_starts(
        editor, map_actors, player_start_class or unreal.PlayerStart))
    volume_count = import_blocking_volumes(editor, map_actors, destination)
    lift_count, lift_exit_count = _import_lifts(editor, map_actors, gltf, by_node, modes)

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
            'transparent_actors_using_fallback': fallback_count,
            'player_starts': start_count,
            'blocking_volumes': volume_count,
            'lifts': lift_count,
            'lift_exits': lift_exit_count,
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
