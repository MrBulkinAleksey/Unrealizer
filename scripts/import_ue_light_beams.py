"""Restore UT3's two-mask lightbeam material after Interchange import."""

import math
from pathlib import Path
import re

import unreal


def _texture(tools, path, destination, srgb):
    task = unreal.AssetImportTask()
    task.filename = str(path)
    task.destination_path = destination
    task.automated = True
    task.replace_existing = True
    tools.import_asset_tasks([task])
    if len(task.imported_object_paths) != 1:
        raise RuntimeError(f'Could not import lightbeam falloff {path}')
    texture = unreal.load_asset(task.imported_object_paths[0])
    texture.set_editor_property('srgb', srgb)
    return texture


def _material(tools, folder, destination, slot, source):
    color = source['color']
    opacity, distance = source['opacity'], source['distance']
    projection = source.get('projection', (0.8, 8.0, 0.5))
    depth_scale, depth_max = source.get('depth_scale', 0.0025), source.get('depth_max', 1.0)
    if (len(color) != 4 or len(source['falloffs']) != 2 or opacity < 0 or distance <= 0
            or len(projection) != 3 or projection[0] <= 0 or projection[1] < 1
            or depth_scale <= 0 or depth_max <= 0
            or not all(math.isfinite(x) for x in (*color, opacity, distance, *projection, depth_scale, depth_max))):
        raise ValueError(f'Invalid UE3 lightbeam material at slot {slot}')

    name = f'M_UE3_LightBeam_{slot}'
    path = f'{destination}/{name}'
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        material = unreal.load_asset(path)
        unreal.MaterialEditingLibrary.delete_all_material_expressions(material)
    else:
        material = tools.create_asset(name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if material is None:
        raise RuntimeError(f'Could not create {path}')
    material.set_editor_property('shading_model', unreal.MaterialShadingModel.MSM_UNLIT)
    material.set_editor_property('blend_mode', unreal.BlendMode.BLEND_TRANSLUCENT)
    material.set_editor_property('two_sided', source.get('two_sided', True))

    library = unreal.MaterialEditingLibrary

    def node(cls, x, y):
        return library.create_material_expression(material, cls, x, y)

    def wire(src, dest, pin):
        if not library.connect_material_expressions(src, '', dest, pin):
            raise RuntimeError(f'Could not connect lightbeam input {pin}')

    camera = node(unreal.MaterialExpressionCameraVectorWS, -1000, -180)
    tangent = node(unreal.MaterialExpressionTransform, -760, -180)
    tangent.set_editor_property('transform_source_type',
                                unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_WORLD)
    tangent.set_editor_property('transform_type', unreal.MaterialVectorCoordTransform.TRANSFORM_TANGENT)
    wire(camera, tangent, 'Input')
    uv = node(unreal.MaterialExpressionTextureCoordinate, -760, -20)
    depth = node(unreal.MaterialExpressionPixelDepth, -760, 150)

    def value(number, x, y):
        expr = node(unreal.MaterialExpressionConstant, x, y)
        expr.set_editor_property('r', number)
        return expr

    opacity_parameter = node(unreal.MaterialExpressionScalarParameter, -750, 300)
    opacity_parameter.set_editor_property('parameter_name', 'BeamOpacity')
    opacity_parameter.set_editor_property('default_value', opacity)
    inputs = [('ViewTS', tangent), ('UV', uv), ('Depth', depth),
              ('BeamOpacity', opacity_parameter), ('BeamDistance', value(distance, -750, 440))]
    address_modes = {'wrap': unreal.TextureAddress.TA_WRAP, 'clamp': unreal.TextureAddress.TA_CLAMP,
                     'mirror': unreal.TextureAddress.TA_MIRROR}
    for i, texture in enumerate(source['falloffs']):
        filename = texture['file']
        if filename != f'beam_{slot}_{i}.png' or type(texture['srgb']) is not bool:
            raise ValueError(f'Invalid UE3 lightbeam falloff for slot {slot}')
        sampled = node(unreal.MaterialExpressionTextureObject, -760, 590 + i * 120)
        mask = _texture(tools, folder / 'light_beams' / filename, destination, texture['srgb'])
        if 'address' in texture:
            address = texture['address']
            if len(address) != 2 or any(mode not in address_modes for mode in address):
                raise ValueError(f'Invalid UE3 lightbeam addressing for slot {slot}')
            mask.set_editor_property('address_x', address_modes[address[0]])
            mask.set_editor_property('address_y', address_modes[address[1]])
        sampled.set_editor_property('texture', mask)
        inputs.append((f'Falloff{i}', sampled))

    coverage = node(unreal.MaterialExpressionCustom, -400, -140)
    coverage.set_editor_property('description', 'UE3 light beam angular and axial falloff')
    coverage.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT1)
    gain, bias, center = projection
    coverage.set_editor_property('code', f"""
float3 reflection = reflect(-normalize(ViewTS), float3(0, 0, 1));
float divisor = sqrt(max({gain:.9g} * ({bias:.9g} + reflection.z), 1e-8));
float2 sweep = {center:.9g} + reflection.xy / divisor;
float along = Texture2DSample(Falloff0, Falloff0Sampler, float2(sweep.x, UV.y)).r;
float across = Texture2DSample(Falloff1, Falloff1Sampler, sweep).r;
float distanceFade = clamp({depth_scale:.9g} * Depth / BeamDistance, 0.0, {depth_max:.9g});
return along * across * distanceFade * BeamOpacity;
""".strip())
    pins = []
    for pin, _ in inputs:
        item = unreal.CustomInput()
        item.set_editor_property('input_name', pin)
        pins.append(item)
    coverage.set_editor_property('inputs', pins)
    for pin, src in inputs:
        wire(src, coverage, pin)

    if 'depth_scale' not in source:
        # Legacy manifests had no source graph, so keep their original edge treatment.
        fade = node(unreal.MaterialExpressionDepthFade, -120, -100)
        fade.set_editor_property('fade_distance_default', 28.0 * source.get('world_scale', 1.0))
        wire(coverage, fade, 'Opacity')
        coverage = fade
    emission = node(unreal.MaterialExpressionConstant3Vector, -120, 120)
    emission.set_editor_property('constant', unreal.LinearColor(
        r=color[0] * color[3], g=color[1] * color[3], b=color[2] * color[3], a=1.0))
    if not (library.connect_material_property(coverage, '', unreal.MaterialProperty.MP_OPACITY)
            and library.connect_material_property(emission, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR)):
        raise RuntimeError(f'Could not connect UE3 lightbeam outputs for {slot}')
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        library.recompile_material(material)
    return material


def _fog_material(tools, folder, destination, slot, source):
    filename = source['file']
    color = source['color']
    if (filename != f'fog_{slot}.png' or type(source['srgb']) is not bool
            or len(color) != 4 or not all(math.isfinite(x) for x in (*color, source['opacity'],
                source['distance'], source['density'], source['falloff_exponent']))):
        raise ValueError(f'Invalid UE3 fog sheet material at slot {slot}')

    name = f'M_UE3_FogSheet_{slot}'
    path = f'{destination}/{name}'
    library = unreal.MaterialEditingLibrary
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        material = unreal.load_asset(path)
        library.delete_all_material_expressions(material)
    else:
        material = tools.create_asset(name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if material is None:
        raise RuntimeError(f'Could not create {path}')
    material.set_editor_property('shading_model', unreal.MaterialShadingModel.MSM_UNLIT)
    material.set_editor_property('blend_mode', unreal.BlendMode.BLEND_TRANSLUCENT)
    material.set_editor_property('two_sided', True)

    def node(cls, x, y):
        return library.create_material_expression(material, cls, x, y)

    def constant(value, x, y):
        expression = node(unreal.MaterialExpressionConstant, x, y)
        expression.set_editor_property('r', value)
        return expression

    camera = node(unreal.MaterialExpressionCameraVectorWS, -1000, -230)
    tangent = node(unreal.MaterialExpressionTransform, -760, -230)
    tangent.set_editor_property('transform_source_type',
                                unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_WORLD)
    tangent.set_editor_property('transform_type', unreal.MaterialVectorCoordTransform.TRANSFORM_TANGENT)
    library.connect_material_expressions(camera, '', tangent, 'Input')
    depth = node(unreal.MaterialExpressionPixelDepth, -760, -75)
    texture = node(unreal.MaterialExpressionTextureSample, -760, 80)
    texture.set_editor_property('texture', _texture(
        tools, folder / 'fog_sheets' / filename, destination, source['srgb']))
    texture.set_editor_property('sampler_type', unreal.MaterialSamplerType.SAMPLERTYPE_COLOR
                                if source['srgb'] else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR)

    inputs = [
        ('ViewTS', tangent), ('Depth', depth), ('Falloff', texture),
        ('OpacityScale', constant(source['opacity'], -760, 280)),
        ('DistanceScale', constant(source['distance'], -760, 420)),
        ('Exponent', constant(source['falloff_exponent'], -760, 560)),
    ]
    opacity = node(unreal.MaterialExpressionCustom, -470, -140)
    opacity.set_editor_property('description', 'UE3 textured fog sheet incidence and distance')
    opacity.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT1)
    opacity.set_editor_property('code', """
float distanceFade = saturate(0.0005 * Depth / DistanceScale);
float incidence = pow(max(abs(normalize(ViewTS).z), 1e-6), Exponent);
return saturate(Falloff.r * incidence * distanceFade * OpacityScale);
""".strip())
    pins = []
    for pin, _ in inputs:
        item = unreal.CustomInput()
        item.set_editor_property('input_name', pin)
        pins.append(item)
    opacity.set_editor_property('inputs', pins)
    for pin, expr in inputs:
        if not library.connect_material_expressions(expr, '', opacity, pin):
            raise RuntimeError(f'Could not connect UE3 fog sheet input {pin}')

    # UE3 DepthBiasedAlpha uses (1 - Density) times its 5000 uu bias scale.
    fade = node(unreal.MaterialExpressionDepthFade, -190, -100)
    fade.set_editor_property('fade_distance_default',
                             5000.0 * (1.0 - source['density']) * source.get('world_scale', 1.0))
    library.connect_material_expressions(opacity, '', fade, 'Opacity')
    emission = node(unreal.MaterialExpressionConstant3Vector, -190, 130)
    emission.set_editor_property('constant', unreal.LinearColor(
        r=color[0] * color[3], g=color[1] * color[3], b=color[2] * color[3], a=1.0))
    if not (library.connect_material_property(fade, '', unreal.MaterialProperty.MP_OPACITY)
            and library.connect_material_property(emission, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR)):
        raise RuntimeError(f'Could not connect UE3 fog sheet outputs for {slot}')
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        library.recompile_material(material)
    return material


def _place_materials(folder, destination, sources, components, build_material):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    placed = 0
    materials = {}
    indices = {}
    for component in components.values():
        for slot in range(component.get_num_materials()):
            original = component.get_material(slot)
            if not isinstance(original, unreal.MaterialInstanceConstant):
                continue
            if original not in indices:
                data = original.get_editor_property('asset_import_data')
                uid = (data.get_editor_property('node_unique_id')
                       if isinstance(data, unreal.InterchangeAssetImportData) else '')
                match = re.search(r'_material_(\d+)$', uid or '')
                indices[original] = match.group(1) if match else None
            index = indices[original]
            if index not in sources:
                continue
            if index not in materials:
                materials[index] = build_material(tools, Path(folder), destination, index, sources[index])
            component.set_material(slot, materials[index])
            placed += 1
    return placed


def import_light_beams(folder, destination, sources, components):
    return _place_materials(folder, destination + '/LightBeams', sources, components, _material)


def import_fog_sheets(folder, destination, sources, components):
    return _place_materials(folder, destination + '/Atmosphere', sources, components, _fog_material)
