"""Import the authored height fog layers and post-process brush volumes of a UE3 map."""

import math

import unreal


def _post_process_material(destination, name, location):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    library = unreal.MaterialEditingLibrary
    path = f'{destination}/{name}'
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        material = unreal.load_asset(path)
        library.delete_all_material_expressions(material)
    else:
        material = tools.create_asset(name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if material is None:
        raise RuntimeError(f'Could not create {path}')
    material.set_editor_property('material_domain', unreal.MaterialDomain.MD_POST_PROCESS)
    material.set_editor_property('blendable_location', location)
    return material


def _scene_curve(destination, name, source, blendable_priority):
    library = unreal.MaterialEditingLibrary
    material = _post_process_material(destination, name, unreal.BlendableLocation.BL_REPLACING_TONEMAPPER)
    material.set_editor_property('blendable_priority', blendable_priority)
    material.set_editor_property('is_blendable', False)

    def scene_input(texture_id, y, filtered=False):
        expr = library.create_material_expression(material, unreal.MaterialExpressionSceneTexture, -620, y)
        expr.set_editor_property('scene_texture_id', texture_id)
        expr.set_editor_property('filtered', filtered)
        return expr

    scene = scene_input(unreal.SceneTextureId.PPI_POST_PROCESS_INPUT0, -180)
    bloom = scene_input(unreal.SceneTextureId.PPI_POST_PROCESS_INPUT2, -40, filtered=True)
    exposure = library.create_material_expression(material, unreal.MaterialExpressionEyeAdaptation, -620, 100)
    curve = library.create_material_expression(material, unreal.MaterialExpressionCustom, -250, -90)
    curve.set_editor_property('description', 'UE3 scene color curve')
    curve.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT3)

    def rgb(key, fallback):
        values = source.get(key)
        values = fallback if values is None else values
        return 'float3(' + ', '.join(_literal(value) for value in values) + ')'

    shadows = rgb('shadows', [0.0] * 3)
    highlights = rgb('highlights', [1.0] * 3)
    midtones = rgb('midtones', [1.0] * 3)
    desaturation = _literal(source.get('desaturation') or 0.0)
    curve.set_editor_property('code', f"""
// Both inputs are pre-exposed. Apply the current view exposure once, as in UE's tonemapper.
float3 color = (Scene.rgb + Bloom.rgb) * ResolvedView.OneOverPreExposure * Exposure;
// UE3 applies the black point before the white point, then the per-channel response.
float3 corrected = pow(saturate(color - {shadows}) / max({highlights}, 1e-4), max({midtones}, 1e-4));
float gray = dot(corrected, float3(0.30, 0.59, 0.11));
return pow(saturate(lerp(corrected, gray, saturate({desaturation}))), 1.0 / 2.2);
""".strip())
    inputs = []
    expressions = [('Scene', scene, 'Color'), ('Bloom', bloom, 'Color'), ('Exposure', exposure, '')]
    for name, _, _ in expressions:
        parameter = unreal.CustomInput()
        parameter.set_editor_property('input_name', name)
        inputs.append(parameter)
    curve.set_editor_property('inputs', inputs)
    for name, expression, pin in expressions:
        if not library.connect_material_expressions(expression, pin, curve, name):
            raise RuntimeError(f'Could not connect UE3 color curve input {name}')
    if not library.connect_material_property(curve, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
        raise RuntimeError('Could not connect UE3 scene color curve')
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        library.recompile_material(material)
    return material


# Defaults serialized in the UT3 PostProcessVolume class. Units are Unreal
# units for focus, a screen-space kernel for blur, and linear color for tint.
_DOF_DEFAULTS = {
    'distance': 0.0, 'inner_radius': 2000.0, 'falloff_exponent': 4.0,
    'blur_kernel_size': 16.0, 'max_near_blur': 1.0, 'max_far_blur': 1.0,
    'position': [0.0, 0.0, 0.0], 'blur_color': [1.0, 1.0, 1.0, 1.0],
}

_DOF_PARAMETERS = {
    'distance': 'FocusDistance', 'inner_radius': 'FocusInnerRadius',
    'falloff_exponent': 'FalloffExponent', 'blur_kernel_size': 'BlurKernelSize',
    'max_near_blur': 'MaxNearBlur', 'max_far_blur': 'MaxFarBlur',
    'position': 'FocusPosition', 'blur_color': 'BlurColor',
}


def _depth_of_field_material(destination):
    library = unreal.MaterialEditingLibrary
    material = _post_process_material(destination, 'M_UE3_DepthOfField',
                                      unreal.BlendableLocation.BL_SCENE_COLOR_BEFORE_BLOOM)
    # One shared parent lets UE resolve nested volume overrides once per view.
    material.set_editor_property('is_blendable', True)
    material.set_editor_property('blendable_priority', 1)

    def expr(cls, x, y):
        return library.create_material_expression(material, cls, x, y)

    inputs = []
    for pin, texture_id in [('Scene', unreal.SceneTextureId.PPI_POST_PROCESS_INPUT0),
                            ('Depth', unreal.SceneTextureId.PPI_SCENE_DEPTH)]:
        scene = expr(unreal.MaterialExpressionSceneTexture, -620, -280 + 125 * len(inputs))
        scene.set_editor_property('scene_texture_id', texture_id)
        inputs.append((pin, scene, 'Color'))

    def scalar(name, value, row):
        param = expr(unreal.MaterialExpressionScalarParameter, -620, row)
        param.set_editor_property('parameter_name', name)
        param.set_editor_property('default_value', value)
        return param

    for key, name in _DOF_PARAMETERS.items():
        value = _DOF_DEFAULTS[key]
        row = 120 * len(inputs) - 280
        if isinstance(value, list):
            param = expr(unreal.MaterialExpressionVectorParameter, -620, row)
            param.set_editor_property('parameter_name', name)
            param.set_editor_property('default_value', unreal.LinearColor(*(value + [1.0])[:4]))
            inputs.append((name, param, 'RGB'))
        else:
            inputs.append((name, scalar(name, value, row), ''))
    inputs.append(('Enabled', scalar('Enabled', 0.0, 940), ''))
    inputs.append(('UseFocusPosition', scalar('UseFocusPosition', 0.0, 1060), ''))
    inputs.append(('CameraWS', expr(unreal.MaterialExpressionCameraPositionWS, -620, 1180), ''))

    blur = expr(unreal.MaterialExpressionCustom, -250, -90)
    blur.set_editor_property('description', 'UE3 depth-based blur')
    blur.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT3)
    blur.set_editor_property('code', """
if (Enabled < 0.5 || BlurKernelSize <= 0.0)
    return Scene.rgb;

float focus = UseFocusPosition >= 0.5
    ? dot(FocusPosition - CameraWS, ResolvedView.ViewForward) : FocusDistance;
float inverseRadius = rcp(max(FocusInnerRadius, 1e-3));
float exponent = max(FalloffExponent, 1e-3);
float delta = Depth.r - focus;
float limit = delta < 0.0 ? MaxNearBlur : MaxFarBlur;
float amount = min(saturate(limit), pow(saturate(abs(delta) * inverseRadius), exponent));
if (amount < 1e-4)
    return Scene.rgb;

// Gather a compact Gaussian at two radii. Weight samples by their own
// defocus, so foreground details do not leak into distant glass or sky.
static const float2 taps[12] = {
    float2(0.45,0), float2(-0.45,0), float2(0,0.45), float2(0,-0.45),
    float2(0.67,0.67), float2(-0.67,0.67), float2(0.67,-0.67), float2(-0.67,-0.67),
    float2(1,0), float2(-1,0), float2(0,1), float2(0,-1)
};
float2 center = GetViewportUV(Parameters);
float2 radius = BlurKernelSize * GetSceneTextureViewSize(PPI_PostProcessInput0).zw;
float3 color = Scene.rgb * amount;
float total = amount;
[unroll] for (int i = 0; i < 12; ++i)
{
    float2 uv = saturate(center + radius * taps[i]);
    float2 depthUV = ClampSceneTextureUV(ViewportUVToSceneTextureUV(uv, PPI_SceneDepth), PPI_SceneDepth);
    float d = SceneTextureLookup(depthUV, PPI_SceneDepth, false).r - focus;
    float sampleAmount = min(saturate(d < 0.0 ? MaxNearBlur : MaxFarBlur),
                             pow(saturate(abs(d) * inverseRadius), exponent));
    float weight = sampleAmount * exp2(-3.0 * dot(taps[i], taps[i]));
    float2 sceneUV = ClampSceneTextureUV(ViewportUVToSceneTextureUV(uv, PPI_PostProcessInput0),
                                         PPI_PostProcessInput0);
    color += weight * SceneTextureLookup(sceneUV, PPI_PostProcessInput0, true).rgb;
    total += weight;
}
return lerp(Scene.rgb, BlurColor * color / total, amount);
""".strip())
    pins = []
    for name, _, _ in inputs:
        pin = unreal.CustomInput()
        pin.set_editor_property('input_name', name)
        pins.append(pin)
    blur.set_editor_property('inputs', pins)
    for pin, expression, output in inputs:
        if not library.connect_material_expressions(expression, output, blur, pin):
            raise RuntimeError(f'Could not connect UE3 depth of field input {pin}')
    if not library.connect_material_property(blur, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
        raise RuntimeError('Could not connect UE3 depth of field output')
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        library.recompile_material(material)
    return material


def _apply_depth_of_field(volume, source, destination, name, parent, world_scale):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    library = unreal.MaterialEditingLibrary
    path = f'{destination}/{name}'
    instance = (unreal.load_asset(path) if unreal.EditorAssetLibrary.does_asset_exist(path)
                else tools.create_asset(name, destination, unreal.MaterialInstanceConstant,
                                        unreal.MaterialInstanceConstantFactoryNew()))
    if instance is None:
        raise RuntimeError(f'Could not create {path}')
    library.set_material_instance_parent(instance, parent)
    for key, parameter in _DOF_PARAMETERS.items():
        value = source.get(key)
        value = _DOF_DEFAULTS[key] if value is None else value
        if key in ('distance', 'inner_radius'):
            value *= world_scale
        elif key == 'position':
            value = [coordinate * world_scale for coordinate in value]
        if isinstance(value, list):
            ok = library.set_material_instance_vector_parameter_value(
                instance, parameter, unreal.LinearColor(*(value + [1.0])[:4]))
        else:
            ok = library.set_material_instance_scalar_parameter_value(instance, parameter, value)
        if not ok:
            raise RuntimeError(f'Could not set {parameter} on {path}')
    if not all((
        library.set_material_instance_scalar_parameter_value(instance, 'Enabled', float(source.get('enabled') is True)),
        library.set_material_instance_scalar_parameter_value(
            instance, 'UseFocusPosition', float(source.get('focus') == 'position')),
    )):
        raise RuntimeError(f'Could not set depth of field switches on {path}')
    library.update_material_instance(instance)
    volume.add_or_update_blendable(instance, 1.0)


def _grade(volume, source, destination, name, blendable_priority):
    settings = volume.get_editor_property('settings')

    def apply(name, value):
        settings.set_editor_property('override_' + name, True)
        settings.set_editor_property(name, value)

    if source.get('bloom_enabled') is False:
        apply('bloom_intensity', 0.0)
    elif source.get('bloom') is not None:
        apply('bloom_intensity', max(0.0, source['bloom']))
        # UE3 gathers bloom from scene color values outside the displayable range.
        apply('bloom_threshold', 1.0)
    volume.set_editor_property('settings', settings)
    volume.set_editor_property('priority', source['priority'])
    volume.set_editor_property('blend_radius', 0.0)
    volume.set_editor_property('enabled', source.get('enabled', True))
    has_curve = any(source.get(key) is not None for key in ('shadows', 'highlights', 'midtones', 'desaturation'))
    if source.get('scene_enabled') is not False and has_curve:
        material = _scene_curve(destination, name, source, blendable_priority)
        volume.add_or_update_blendable(material, 1.0)


def _brush_volume(world, source, destination, blendable_priority):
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
    options.volume_type = unreal.PostProcessVolume
    options.auto_simplify = False
    label = f'UT3 Post Process {source["id"]}'
    volume, *_ = unreal.GeometryScript_NewAssetUtils.create_new_volume_from_mesh(
        mesh, world, unreal.Transform(), label, options)
    if volume is None:
        raise RuntimeError(f'Could not rebuild UE3 post-process brush {source["id"]}')
    volume.set_actor_label(label)
    volume.set_editor_property('unbound', False)
    _grade(volume, source['post_process'], destination, f'M_UE3_SceneCurve_{source["id"]}', blendable_priority)
    return volume


def _literal(value):
    if not math.isfinite(value):
        raise ValueError('Non-finite UE3 height fog value')
    return format(value, '.9g')


def _height_material(destination, layers):
    library = unreal.MaterialEditingLibrary
    material = _post_process_material(destination, 'M_UE3_HeightFog',
                                      unreal.BlendableLocation.BL_SCENE_COLOR_BEFORE_BLOOM)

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


def import_atmosphere(editor, world, destination, height_fog, actors, *, world_scale=1.0):
    volumes = 0
    destination += '/Atmosphere'
    brushes = [actor for actor in actors if actor.get('post_process') and actor.get('brush_faces')]
    priorities = sorted({actor['post_process']['priority'] for actor in brushes}, reverse=True)
    # Replacement tonemapping takes the first material in ascending blendable order.
    ranks = {priority: rank for rank, priority in enumerate(priorities)}
    dof = None
    if any((brush['post_process'].get('depth_of_field') or {}).get('enabled') is True
           for brush in brushes if brush['post_process'].get('enabled') is not False):
        dof = _depth_of_field_material(destination)
    for brush in brushes:
        source = brush['post_process']
        volume = _brush_volume(world, brush, destination, ranks[source['priority']])
        if volume is None:
            continue
        volumes += 1
        if dof is not None:
            _apply_depth_of_field(volume, source.get('depth_of_field') or {}, destination,
                                  f'MI_UE3_DepthOfField_{brush["id"]}', dof, world_scale)
    if height_fog:
        actor = editor.spawn_actor_from_class(unreal.PostProcessVolume, unreal.Vector())
        if actor is None:
            raise RuntimeError('Could not place UE3 height fog volume')
        actor.set_actor_label('UT3 Height Fog')
        actor.set_editor_property('unbound', True)
        actor.add_or_update_blendable(_height_material(destination, height_fog), 1.0)
    return len(height_fog), volumes
