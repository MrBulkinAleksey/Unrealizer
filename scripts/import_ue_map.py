"""Import an Unrealizer UE3 map with its collision, materials, and lights.

Run inside Unreal Editor with Python, Interchange, and Geometry Script enabled.
"""

import json
import math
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


def _apply_light_rendering(component, settings, source):
    shadows = {name: settings[name] for name in ('cast_shadows', 'cast_static_shadows', 'cast_dynamic_shadows')
               if name in settings}
    falloff = settings.get('falloff_exponent')
    local = isinstance(component, unreal.PointLightComponent)
    legacy_falloff = falloff is not None and local
    if shadows:
        component.set_editor_properties(shadows)
    if legacy_falloff:
        component.set_editor_properties({
            'use_inverse_squared_falloff': False,
            'intensity_units': unreal.LightUnits.UNITLESS,
            'light_falloff_exponent': falloff,
            'intensity': source['intensity'],
        })
    return bool(shadows), legacy_falloff


def _attach_imported_lights(gltf, by_node, lights, lifts, world_scale):
    parents = {export: component.get_owner() for index, component in by_node.items()
               if (export := gltf['nodes'][index].get('extras', {}).get('unrealizer_source_export'))
               is not None and export not in lifts}
    parents.update(lifts)
    for index, light in lights.items():
        parents[gltf['nodes'][index]['extras']['unrealizer_source_export']] = light

    applied = 0
    source_lights = gltf.get('extensions', {}).get('KHR_lights_punctual', {}).get('lights', [])
    for index, node in enumerate(gltf['nodes']):
        extras = node.get('extras', {})
        if 'unrealizer_base_export' not in extras:
            continue
        actor = lights.get(index)
        base = parents.get(extras['unrealizer_base_export'])
        if actor is None or base is None or base == actor:
            unreal.log_warning(f'Could not resolve UE3 light attachment on node {index}')
            continue

        component = actor.get_component_by_class(unreal.LightComponent)
        component.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
        light = source_lights[node['extensions']['KHR_lights_punctual']['light']]
        if 'range' in light:
            component.set_editor_property('attenuation_radius', light['range'] * 100.0 * world_scale)
        keep_world = unreal.AttachmentRule.KEEP_WORLD
        if not actor.attach_to_actor(base, '', keep_world, keep_world, keep_world, False):
            unreal.log_warning(f'Could not attach UE3 light on node {index} to {base.get_name()}')
            continue
        applied += 1
    return applied


def _transparent_meshes(gltf):
    materials = gltf.get('materials', [])
    blended = {i for i, mat in enumerate(materials)
               if mat.get('alphaMode') == 'BLEND'
               or mat.get('extras', {}).get('unrealizer_ue3_blend') == 'additive'}
    return {i for i, mesh in enumerate(gltf['meshes'])
            if any(primitive.get('material') in blended for primitive in mesh['primitives'])}


def _create_brush_volume(world, polygons, label, volume_type):
    positions, triangles, indices = [], [], {}
    for polygon in polygons:
        face = []
        for point in polygon:
            key = tuple(point)
            if key not in indices:
                indices[key] = len(positions)
                positions.append(unreal.Vector(*point))
            face.append(indices[key])
        triangles.extend(unreal.IntVector(face[0], face[i], face[i + 1])
                         for i in range(1, len(face) - 1)
                         if len({face[0], face[i], face[i + 1]}) == 3)
    if not triangles:
        return None
    # UE3 BSP polygons use the conventional cross-product winding.
    # Geometry Script's DynamicMesh uses the reversed cross product. Check
    # the signed volume after actor transforms, which can mirror the brush.
    origin = positions[0]
    relative = [point - origin for point in positions]
    dot, cross = unreal.MathLibrary.dot_vector_vector, unreal.MathLibrary.cross_vector_vector
    signed_volume = math.fsum(dot(relative[t.x], cross(relative[t.y], relative[t.z])) for t in triangles)
    if signed_volume > 0.0:
        triangles = [unreal.IntVector(t.x, t.z, t.y) for t in triangles]
    buffers = unreal.GeometryScriptSimpleMeshBuffers()
    buffers.vertices = positions
    buffers.triangles = triangles
    mesh = unreal.DynamicMesh()
    mesh.append_buffers_to_mesh(buffers)
    options = unreal.GeometryScriptCreateNewVolumeFromMeshOptions()
    options.volume_type = volume_type
    options.auto_simplify = False
    volume, *_ = unreal.GeometryScript_NewAssetUtils.create_new_volume_from_mesh(
        mesh, world, unreal.Transform(), label, options)
    if volume is None:
        raise RuntimeError(f'Could not create UE3 brush volume {label}')
    volume.set_actor_label(label)
    return volume


def _scale_world_settings(sidecar, scale):
    """Convert source distances, keeping time, angles, UVs and colors intact."""
    for actor in sidecar.get('map_actors', []):
        actor['location'] = [value * scale for value in actor['location']]
        if 'brush_faces' in actor:
            actor['brush_faces'] = [[[value * scale for value in point] for point in face]
                                    for face in actor['brush_faces']]
        if motion := actor.get('lift_motion'):
            motion['displacement'] = [value * scale for value in motion['displacement']]
        if decal := actor.get('decal'):
            decal['location'] = [value * scale for value in decal['location']]
            for key in ('width', 'height', 'near_plane', 'far_plane'):
                decal[key] *= scale
        if actor.get('particle_system'):
            actor['particle_scale'] = actor.get('particle_scale', 1.0) * scale

    for layer in sidecar.get('height_fog', []):
        for key in ('height', 'start_distance', 'extinction_distance'):
            layer[key] *= scale
        layer['density'] /= scale
    for key in ('fog_sheets', 'light_beams'):
        for profile in sidecar.get(key, {}).values():
            profile['distance'] *= scale
            profile['world_scale'] = scale
    if slime := sidecar.get('liquids', {}).get('slime'):
        slime['terminal_velocity'] *= scale


def _scale_scene_actor(actor, scale, is_mesh):
    transform = actor.get_actor_transform()
    transform.translation = transform.translation * scale
    if is_mesh:
        # Leave the mesh and its hulls in local space. The transform applies to both.
        transform.scale3d = transform.scale3d * scale
    actor.set_actor_transform(transform, False, True)

    component = actor.get_component_by_class(unreal.PointLightComponent)
    if component is not None:
        component.set_editor_property('attenuation_radius', component.get_editor_property('attenuation_radius') * scale)
        if component.get_editor_property('use_inverse_squared_falloff'):
            component.set_editor_property('intensity', component.get_editor_property('intensity') * scale ** 2)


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


def _build_navigation(editor, world, actors, world_scale, layers_per_tile):
    volumes = unreal.GameplayStatics.get_all_actors_of_class(world, unreal.NavMeshBoundsVolume)
    walkable = {'pathnode', 'playerstart', 'utteamplayerstart', 'liftcenter',
                'liftexit', 'utjumpliftexit', 'utteleporter', 'teleporter', 'utjumppad'}
    anchors = [actor['location'] for actor in actors if actor['class'].lower() in walkable]
    created = False
    if not volumes:
        if not anchors:
            return created, 0, 0
        bounds = [(min(axis), max(axis)) for axis in zip(*anchors)]
        center = unreal.Vector(*[(low + high) / 2 for low, high in bounds])
        volume = editor.spawn_actor_from_class(unreal.NavMeshBoundsVolume, center)
        if volume is None:
            raise RuntimeError('Could not create navigation bounds for the imported level')
        _, extent = volume.get_actor_bounds(False)
        if min(extent.x, extent.y, extent.z) <= 0:
            editor.destroy_actor(volume)
            raise RuntimeError('The navigation bounds volume has no brush geometry')
        volume.set_actor_scale3d(unreal.Vector(*[
            ((high - low) / 2 + margin * world_scale) / original
            for (low, high), margin, original in zip(bounds, (250, 250, 220), (extent.x, extent.y, extent.z))]))
        volume.set_actor_label('Unrealizer Navigation Bounds')
        created = True

    unreal.SystemLibrary.execute_console_command(world, 'BUILDPATHS')
    if layers_per_tile is not None:
        # The first build registers the actual nav data for the current agent.
        meshes = unreal.GameplayStatics.get_all_actors_of_class(world, unreal.RecastNavMesh)
        for mesh in meshes:
            if not mesh.get_editor_property('fixed_tile_pool_size'):
                mesh.set_editor_property('average_layers_per_tile', layers_per_tile)
        unreal.SystemLibrary.execute_console_command(world, 'BUILDPATHS')
    search_extent = unreal.Vector(80, 80, 150) * world_scale
    projected = sum(unreal.NavigationSystemV1.project_point_to_navigation(
        world, unreal.Vector(*point), None, None, search_extent) is not None
                    for point in anchors)
    if anchors and not projected:
        unreal.log_warning('Navigation build could not project any source gameplay anchors')
    return created, projected, len(anchors)


def _create_decal_material(tools, root, destination, slot, source, emission=None):
    name = re.sub(r'[^a-zA-Z0-9_]', '_', source['name'])
    mat_name = f'M_Decal_{name}_{slot}'
    if unreal.EditorAssetLibrary.does_asset_exist(f'{destination}/{mat_name}'):
        return unreal.load_asset(f'{destination}/{mat_name}')

    mat = tools.create_asset(mat_name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if mat is None:
        raise RuntimeError(f'Could not create decal material {mat_name}')
    mat.set_editor_property('material_domain', unreal.MaterialDomain.MD_DEFERRED_DECAL)
    mat.set_editor_property('blend_mode', unreal.BlendMode.BLEND_TRANSLUCENT)
    materials = unreal.MaterialEditingLibrary
    expr = materials.create_material_expression
    connect = materials.connect_material_expressions

    uv = expr(mat, unreal.MaterialExpressionTextureCoordinate, -920, -120)
    oriented_uv = expr(mat, unreal.MaterialExpressionCustom, -720, -120)
    oriented_uv.set_editor_property('description', 'UE3 decal tangent and binormal')
    oriented_uv.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT2)
    oriented_uv.set_editor_property('code', 'return float2(1.0 - UV.y, UV.x);')
    uv_input = unreal.CustomInput()
    uv_input.set_editor_property('input_name', 'UV')
    oriented_uv.set_editor_property('inputs', [uv_input])
    connect(uv, '', oriented_uv, 'UV')

    if emission is not None:
        glow, coverage = emission(slot, mat, destination, uv=oriented_uv, cutoff=source.get('alpha_cutoff'))
        if not (materials.connect_material_property(glow, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR)
                and coverage is not None
                and materials.connect_material_property(coverage, '', unreal.MaterialProperty.MP_OPACITY)):
            raise RuntimeError(f'Could not connect source emissive decal {mat_name}')
        if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
            materials.recompile_material(mat)
        return mat

    texture_file = root / source['texture']
    task = unreal.AssetImportTask()
    task.filename = str(texture_file)
    task.destination_path = destination
    task.automated = True
    tools.import_asset_tasks([task])
    if len(task.imported_object_paths) != 1:
        raise RuntimeError(f'Could not import decal texture {texture_file}')
    texture = unreal.load_asset(task.imported_object_paths[0])
    texture.set_editor_property('srgb', source['srgb'])
    texture.set_editor_property('address_x', unreal.TextureAddress.TA_CLAMP)
    texture.set_editor_property('address_y', unreal.TextureAddress.TA_CLAMP)

    sample = expr(mat, unreal.MaterialExpressionTextureSample, -480, -120)
    sample.set_editor_property('texture', texture)
    sample.set_editor_property('sampler_type', unreal.MaterialSamplerType.SAMPLERTYPE_COLOR
                               if source['srgb'] else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR)
    connect(oriented_uv, '', sample, 'Coordinates')

    tint = source['tint']
    color = expr(mat, unreal.MaterialExpressionConstant3Vector, -480, 170)
    color.set_editor_property('constant', unreal.LinearColor(r=tint[0], g=tint[1], b=tint[2], a=1.0))
    multiply = expr(mat, unreal.MaterialExpressionMultiply, -210, -120)
    connect(sample, 'RGB', multiply, 'A')
    connect(color, '', multiply, 'B')
    materials.connect_material_property(multiply, '', unreal.MaterialProperty.MP_BASE_COLOR)

    opacity = expr(mat, unreal.MaterialExpressionMultiply, -210, 170)
    opacity.set_editor_property('const_b', tint[3])
    connect(sample, 'A', opacity, 'A')
    cutoff = source.get('alpha_cutoff')
    if cutoff is not None:
        masked = expr(mat, unreal.MaterialExpressionStep, 0, 170)
        masked.set_editor_property('const_y', cutoff)
        connect(opacity, '', masked, 'X')
        opacity = masked
    materials.connect_material_property(opacity, '', unreal.MaterialProperty.MP_OPACITY)
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        materials.recompile_material(mat)
    return mat


def _import_decals(editor, root, destination, actors, material_sources, surface_layers, emission):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    materials = {}
    installed = unresolved = 0
    for actor in actors:
        projection = actor.get('decal')
        if not projection:
            unresolved += int(actor['class'].lower() == 'decalactor')
            continue
        slot = str(projection.get('material_slot'))
        source = material_sources.get(slot)
        graph = emission if surface_layers.get(slot, {}).get('kind') == 'emissive' else None
        if source is None or (graph is None and not source.get('texture')):
            unreal.log_warning(f'Could not resolve UE3 decal {actor["id"]} material {projection["material"]}')
            unresolved += 1
            continue
        if slot not in materials:
            materials[slot] = _create_decal_material(tools, root, f'{destination}/Decals', slot, source, graph)

        pitch, yaw, roll = (value * (360.0 / 65536.0) for value in projection['rotation'])
        rotation = unreal.Rotator(pitch=pitch, yaw=yaw, roll=roll)
        near, far = projection['near_plane'], projection['far_plane']
        # UE5 fades at the projector box edges, so a mark on the UE3 near plane
        # needs some room before the start of the original projection volume.
        near -= (far - near) / 7.0
        center = unreal.Vector(*projection['location']) + unreal.MathLibrary.get_forward_vector(rotation) * (
            (near + far) * 0.5)
        decal = editor.spawn_actor_from_class(unreal.DecalActor, center, rotation)
        if decal is None:
            raise RuntimeError(f'Could not spawn UE3 decal {actor["id"]}')
        decal.set_actor_label(f'{actor["name"]}_{actor["id"]}')
        component = decal.get_component_by_class(unreal.DecalComponent)
        component.set_editor_property('decal_size', unreal.Vector(
            (far - near) * 0.5, projection['width'] * 0.5, projection['height'] * 0.5))
        component.set_editor_property('sort_order', projection['sort_order'])
        component.set_decal_material(materials[slot])
        installed += 1
    return installed, unresolved, len(materials)


def _import_lifts(editor, actors, gltf, components, modes):
    motions = [actor for actor in actors if actor.get('lift_motion')]
    if not motions:
        return 0, 0, {}
    lift_class = getattr(unreal, 'UTImportedLift', None)
    exit_class = getattr(unreal, 'UTLiftExit', None)
    if lift_class is None or exit_class is None:
        unreal.log_warning('Install the UTImportedLift and UTLiftExit classes to activate imported lifts')
        return 0, 0, {}

    by_export = {}
    for node, component in components.items():
        export = gltf['nodes'][node].get('extras', {}).get('unrealizer_source_export')
        if export is not None:
            if export in by_export:
                raise ValueError(f'Multiple glTF placements match UE3 mover export {export}')
            by_export[export] = (node, component)

    lifts = {}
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
        lifts[export] = lift
    return len(lifts), exit_count, lifts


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
               directional_mesh_lighting=True, player_start_class=None, build_navigation=True,
               world_scale=1.0, preview_delayed_matinee=False, gameplay_classes=None,
               navigation_layers_per_tile=None):
    """Import into the open level and restore the map's UE3 settings."""
    if not math.isfinite(world_scale) or world_scale <= 0.0:
        raise ValueError('world_scale must be a finite positive factor')
    if navigation_layers_per_tile is not None and (
            not math.isfinite(navigation_layers_per_tile) or navigation_layers_per_tile < 1.0):
        raise ValueError('navigation_layers_per_tile must be a finite value of at least 1')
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
    if world_scale != 1.0:
        _scale_world_settings(sidecar, world_scale)

    spot_ranges = _spotlight_ranges(gltf)
    attached_light_nodes = {index for index, node in enumerate(gltf['nodes'])
                            if 'unrealizer_base_export' in node.get('extras', {})}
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
    attached_lights = {}
    light_shadow_overrides = light_falloff_overrides = 0
    source_lights = gltf.get('extensions', {}).get('KHR_lights_punctual', {}).get('lights', [])
    assets = {}
    source_by_asset = {}
    for actor in editor.get_all_level_actors():
        if actor.get_path_name() in before:
            continue
        is_mesh = isinstance(actor, unreal.StaticMeshActor)
        if world_scale != 1.0 and (is_mesh or isinstance(actor, unreal.Light)):
            _scale_scene_actor(actor, world_scale, is_mesh)
        is_light = isinstance(actor, unreal.Light)
        if not (is_mesh or is_light):
            continue
        # Interchange's glTF scene actors keep the source node index in their object names.
        match = re.search(r'_node_(\d+)(?:_\d+)?$', actor.get_name())
        index = int(match.group(1)) if match else None
        if is_light:
            if index is not None and 0 <= index < len(gltf['nodes']):
                node = gltf['nodes'][index]
                if settings := node.get('extras', {}).get('unrealizer_ue3_light'):
                    source_index = node['extensions']['KHR_lights_punctual']['light']
                    shadows, falloff = _apply_light_rendering(
                        actor.get_component_by_class(unreal.LightComponent), settings, source_lights[source_index])
                    light_shadow_overrides += int(shadows)
                    light_falloff_overrides += int(falloff)
            if index in attached_light_nodes:
                if index in attached_lights:
                    raise RuntimeError(f'Cannot match attached light {actor.get_name()} to a unique glTF node')
                attached_lights[index] = actor
            if index in spot_ranges and isinstance(actor, unreal.SpotLight):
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
        component.set_editor_property('attenuation_radius', spot_ranges[index] * world_scale)

    baked_count = 0
    bsp_count = 0
    surface_layers = sidecar.get('surface_layers', {})
    decal_sources = sidecar.get('decal_materials', {})
    emissive_surfaces = 0
    build_emission = None
    if any(layer['kind'] == 'emissive' for layer in surface_layers.values()):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_light_beams.py')))
        emissive = runpy.run_path(str(gltf_path.with_name('import_ue_emissive.py')))
        emissive_surfaces = emissive['import_emissive'](
            gltf_path.parent, destination, surface_layers, by_node,
            helper['_place_materials'], helper['_texture'], decals=decal_sources)
        tools = unreal.AssetToolsHelpers.get_asset_tools()
        import_emissive_texture = helper['_texture']

        def build_emission(slot, material, folder, **kwargs):
            slot = str(slot)
            return emissive['graph_outputs'](
                tools, gltf_path.parent, folder, slot, surface_layers[slot], material, import_emissive_texture, **kwargs)

    baked = sidecar.get('baked_lighting')
    if baked_lighting and baked:
        helper = runpy.run_path(str(gltf_path.with_name('apply_ue_lightmaps.py')))
        atlas_assets = {}
        decal_options = {'receive_decals': True} if any(
            source.get('texture') for source in decal_sources.values()) else {}
        baked_count = helper['apply_baked_lighting'](
            gltf_path.parent, destination, gltf, baked, by_node, atlas_assets=atlas_assets,
            directional=directional_mesh_lighting, surface_layers=surface_layers,
            build_emission=build_emission, **decal_options)
        if 'bsp' in baked:
            bsp_count = helper['apply_bsp_lighting'](
                gltf_path, destination, gltf, baked['bsp'], by_node, atlas_assets,
                specular_manifest=baked.get('specular'), surface_layers=surface_layers,
                build_emission=build_emission, **decal_options)
    if build_emission is not None:
        emissive_surfaces += emissive['import_lit_emissive'](destination, surface_layers, by_node, build_emission)

    beam_surfaces = 0
    if beams := sidecar.get('light_beams'):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_light_beams.py')))
        beam_surfaces = helper['import_light_beams'](gltf_path.parent, destination, beams, by_node)

    glass_surfaces = 0
    if any(layer['kind'] == 'glass' for layer in surface_layers.values()):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_light_beams.py')))
        glass = runpy.run_path(str(gltf_path.with_name('import_ue_glass.py')))
        glass_surfaces = glass['import_glass'](
            gltf_path.parent, destination, surface_layers, by_node,
            helper['_place_materials'], helper['_texture'])

    map_actors = sidecar.get('map_actors', [])
    start_count = sum(1 for _ in _player_starts(
        editor, map_actors, player_start_class or unreal.PlayerStart))
    volume_count = import_blocking_volumes(editor, map_actors, destination)
    lift_count, lift_exit_count, lifts = _import_lifts(editor, map_actors, gltf, by_node, modes)
    attached_light_count = (_attach_imported_lights(gltf, by_node, attached_lights, lifts, world_scale)
                            if attached_light_nodes else 0)
    decal_count, unresolved_decals, decal_materials = _import_decals(
        editor, gltf_path.parent, destination, map_actors, decal_sources, surface_layers, build_emission)
    liquids = sidecar.get('liquids')
    liquid_counts = {}
    if liquids:
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_liquids.py')))
        liquid_counts = helper['import_liquids'](
            editor, gltf_path.parent, destination, liquids, map_actors, gltf, by_node)
    fog_sheets = 0
    if sheets := sidecar.get('fog_sheets'):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_light_beams.py')))
        fog_sheets = helper['import_fog_sheets'](gltf_path.parent, destination, sheets, by_node)

    height_fog = sidecar.get('height_fog', [])
    height_layers = post_process_volumes = 0
    if height_fog or any(actor.get('post_process') for actor in map_actors):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_atmosphere.py')))
        world = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()
        options = {} if world_scale == 1.0 else {'world_scale': world_scale}
        height_layers, post_process_volumes = helper['import_atmosphere'](
            editor, world, destination, height_fog, map_actors, _create_brush_volume, **options)

    matinee_clips = matinee_autoplay = kismet_nodes = 0
    if clips := sidecar.get('matinee'):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_matinee.py')))
        lift_exports = {actor['id'] for actor in map_actors if actor.get('lift_motion')}
        placements = {export: component for node, component in by_node.items()
                      if (export := gltf['nodes'][node].get('extras', {}).get('unrealizer_source_export'))
                      is not None and export not in lift_exports}
        matinee_clips, matinee_autoplay, kismet_nodes = helper['import_matinee'](
            editor, destination, clips, placements, world_scale, preview_delayed_matinee,
            graph=sidecar.get('kismet'), actors=map_actors)

    audio_counts = {}
    if ambient := sidecar.get('ambient'):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_ambient.py')))
        audio_counts = helper['import_ambient'](editor, gltf_path.parent, destination, ambient, world_scale, lifts)

    reverb_counts = {}
    reverbs = [actor for actor in map_actors if actor.get('reverb')]
    default_reverb = sidecar.get('default_reverb')
    if reverbs or default_reverb:
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_ambient.py')))
        world = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()
        reverb_counts = helper['import_reverb'](world, reverbs, default_reverb, _create_brush_volume)

    gameplay_counts = {}
    if hasattr(unreal, 'UTPickup') and map_actors:
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_gameplay.py')))
        gameplay_counts = helper['import_gameplay'](editor, map_actors, gameplay_classes, world_scale)

    nav_bounds_created, nav_projected, nav_anchors = False, 0, 0
    if build_navigation:
        world = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()
        nav_bounds_created, nav_projected, nav_anchors = _build_navigation(
            editor, world, map_actors, world_scale, navigation_layers_per_tile)

    if save:
        levels = unreal.get_editor_subsystem(unreal.LevelEditorSubsystem)
        if not unreal.EditorAssetLibrary.save_directory(destination, only_if_is_dirty=False, recursive=True):
            raise RuntimeError(f'Could not save assets in {destination}')
        if not levels.save_current_level():
            raise RuntimeError('Could not save the level')
    return {**audio_counts, **reverb_counts, **liquid_counts, **gameplay_counts, 'light_beam_surfaces': beam_surfaces, 'fog_sheet_surfaces': fog_sheets, 'glass_layer_surfaces': glass_surfaces,
            'emissive_graph_surfaces': emissive_surfaces, 'height_fog_layers': height_layers, 'post_process_volumes': post_process_volumes, 'mesh_assets': len(assets), 'mesh_actors': len(by_node),
            'convex_meshes': len(shapes), 'triangle_meshes': len(bodies) - len(shapes),
            'convex_hulls': sum(shape.get_simple_collision_shape_count() for shape in shapes.values()),
            'disabled_actors': disabled_count, 'additive_materials': len(additive_materials),
            'transparent_actors_using_fallback': fallback_count,
            'player_starts': start_count,
            'blocking_volumes': volume_count,
            'lifts': lift_count,
            'lift_exits': lift_exit_count,
            'decals': decal_count,
            'unresolved_decals': unresolved_decals,
            'decal_materials': decal_materials,
            'navigation_bounds_created': nav_bounds_created,
            'navigation_anchors': nav_anchors,
            'navigation_anchors_projected': nav_projected,
            'matinee_clips': matinee_clips,
            'matinee_autoplay': matinee_autoplay,
            'kismet_nodes': kismet_nodes,
            'spotlight_ranges': len(spots_by_node),
            'attached_lights': attached_light_count,
            'light_shadow_overrides': light_shadow_overrides,
            'light_falloff_overrides': light_falloff_overrides,
            'baked_lightmaps': baked_count,
            'bsp_lightmap_sections': bsp_count,
            'unavailable_meshes': sum(modes[index]['mode'] == 'unavailable' for index in assets)}


if __name__ == '__main__':
    folder = Path(__file__).resolve().parent
    manifest = json.loads((folder / 'map.json').read_text(encoding='utf-8'))
    gltf = folder / manifest['collision']['gltf']
    destination = '/Game/Unrealizer/' + re.sub(r'[^a-zA-Z0-9_]', '_', gltf.stem)
    unreal.log(f'Unrealizer map import: {import_map(gltf, destination)}')
