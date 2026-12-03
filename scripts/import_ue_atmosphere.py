"""Import the authored height fog layers and post-process brush volumes of a UE3 map."""

import math

import unreal


def _grade(volume, source):
    settings = volume.get_editor_property('settings')

    def apply(name, value):
        settings.set_editor_property('override_' + name, True)
        settings.set_editor_property(name, value)

    def rgb(values):
        return unreal.Vector4(*values, 1.0)

    if source.get('bloom') is not None:
        apply('bloom_intensity', max(0.0, source['bloom']))
    if source.get('desaturation') is not None:
        saturation = min(1.0, max(0.0, 1.0 - source['desaturation']))
        apply('color_saturation', rgb([saturation] * 3))

    # Match the direction of the legacy tone controls in UE's native grading
    # without replacing the target project's tonemapper or exposure.
    mid = source.get('midtones') or [1.0] * 3
    if source.get('midtones') is not None:
        apply('color_gamma', rgb([1.0 / max(value, 0.05) for value in mid]))
    if (high := source.get('highlights')) is not None:
        apply('color_gain', rgb([max(h, 0.05) ** -m for h, m in zip(high, mid)]))
    if (shadows := source.get('shadows')) is not None:
        apply('color_offset', unreal.Vector4(*[-value for value in shadows], 0.0))

    volume.set_editor_property('settings', settings)
    volume.set_editor_property('priority', source['priority'])
    volume.set_editor_property('blend_radius', 0.0)


def _brush_volume(world, source):
    positions, triangles, indices = [], [], {}
    for polygon in source['brush_faces']:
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
    buffers = unreal.GeometryScriptSimpleMeshBuffers()
    buffers.vertices = positions
    buffers.triangles = triangles
    mesh = unreal.DynamicMesh()
    mesh.append_buffers_to_mesh(buffers)
    options = unreal.GeometryScriptCreateNewVolumeFromMeshOptions()
    options.volume_type = unreal.PostProcessVolume
    options.auto_simplify = False
    label = f'UT3 Post Process {source["id"]}'
    volume, *_ = unreal.GeometryScript_NewAssetUtils.create_new_volume_from_mesh(
        mesh, world, unreal.Transform(), label, options)
    if volume is None:
        raise RuntimeError(f'Could not rebuild UE3 post-process brush {source["id"]}')
    volume.set_actor_label(label)
    volume.set_editor_property('unbound', False)
    _grade(volume, source['post_process'])
    return volume


def _literal(value):
    if not math.isfinite(value):
        raise ValueError('Non-finite UE3 height fog value')
    return format(value, '.9g')


def _height_material(destination, layers):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    library = unreal.MaterialEditingLibrary
    name = 'M_UE3_HeightFog'
    asset_path = f'{destination}/{name}'
    if unreal.EditorAssetLibrary.does_asset_exist(asset_path):
        material = unreal.load_asset(asset_path)
        library.delete_all_material_expressions(material)
    else:
        material = tools.create_asset(name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if material is None:
        raise RuntimeError('Could not create UE3 height fog material')
    material.set_editor_property('material_domain', unreal.MaterialDomain.MD_POST_PROCESS)
    material.set_editor_property('blendable_location', unreal.BlendableLocation.BL_SCENE_COLOR_BEFORE_BLOOM)

    def expr(cls, x, y):
        return library.create_material_expression(material, cls, x, y)

    scene = expr(unreal.MaterialExpressionSceneTexture, -620, -130)
    scene.set_editor_property('scene_texture_id', unreal.SceneTextureId.PPI_POST_PROCESS_INPUT0)
    world = expr(unreal.MaterialExpressionWorldPosition, -620, 0)
    camera = expr(unreal.MaterialExpressionCameraPositionWS, -620, 170)
    compute = expr(unreal.MaterialExpressionCustom, -275, 0)
    compute.set_editor_property('description', 'UE3 height fog layers')
    compute.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT3)

    count = len(layers)
    code = [f"""
float3 ray = SurfaceWS - CameraWS;
float rayLength = length(ray);
float3 result = Scene.rgb;
float transmittance[{count}];
float3 fogColor[{count}];
"""]
    bottom = None
    for i, layer in enumerate(sorted(layers, key=lambda layer: layer['height'])):
        top = _literal(layer['height'])
        lower_bound = '-1e12' if bottom is None else _literal(bottom)
        bottom = layer['height']
        start = _literal(layer['start_distance'])
        density = _literal(layer['density'])
        extinction = _literal(layer['extinction_distance'])
        color = ', '.join(_literal(v * layer['brightness']) for v in layer['color'])
        code.append(f"""
{{
    float portion;
    if (abs(ray.z) < 0.001)
        portion = (CameraWS.z <= {top} && CameraWS.z > {lower_bound}) ? 1.0 : 0.0;
    else
        portion = abs(saturate(({top} - CameraWS.z) / ray.z) -
                      saturate(({lower_bound} - CameraWS.z) / ray.z));
    float pathLength = max(0.0, rayLength - {start}) * portion;
    transmittance[{i}] = pathLength < {extinction} ? exp2(-{density} * pathLength) : 0.0;
    fogColor[{i}] = float3({color}) * ResolvedView.PreExposure;
}}
""")
    # Composite the intersected bands from far to near in either view direction.
    code.append(f"""
[unroll] for (int i = 0; i < {count}; ++i)
{{
    int band = ray.z > 0 ? {count - 1} - i : i;
    result = lerp(fogColor[band], result, transmittance[band]);
}}
return result;
""")
    compute.set_editor_property('code', '\n'.join(code))
    inputs = []
    expressions = [('Scene', scene), ('SurfaceWS', world), ('CameraWS', camera)]
    for name, _ in expressions:
        parameter = unreal.CustomInput()
        parameter.set_editor_property('input_name', name)
        inputs.append(parameter)
    compute.set_editor_property('inputs', inputs)
    for name, source in expressions:
        if not library.connect_material_expressions(source, '', compute, name):
            raise RuntimeError(f'Could not connect UE3 height fog input {name}')
    if not library.connect_material_property(compute, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
        raise RuntimeError('Could not connect UE3 height fog')
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        library.recompile_material(material)
    return material


def import_atmosphere(editor, world, destination, height_fog, actors):
    volumes = 0
    for actor in actors:
        if actor.get('post_process') and actor.get('brush_faces'):
            volumes += _brush_volume(world, actor) is not None
    if height_fog:
        actor = editor.spawn_actor_from_class(unreal.PostProcessVolume, unreal.Vector())
        if actor is None:
            raise RuntimeError('Could not place UE3 height fog volume')
        actor.set_actor_label('UT3 Height Fog')
        actor.set_editor_property('unbound', True)
        actor.add_or_update_blendable(_height_material(destination + '/Atmosphere', height_fog), 1.0)
    return len(height_fog), volumes
