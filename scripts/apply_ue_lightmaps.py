"""Apply Unrealizer's UE3 baked lightmap preview to an imported UE level."""

import math
from pathlib import Path
import re

import unreal


def _vector(r, g, b, a):
    return unreal.LinearColor(r=r, g=g, b=b, a=a)


def _atlas(tools, path, destination, kind):
    task = unreal.AssetImportTask()
    task.filename = str(path)
    task.destination_path = destination
    task.automated = True
    task.replace_existing = True
    tools.import_asset_tasks([task])
    if len(task.imported_object_paths) != 1:
        raise RuntimeError(f'Could not import lightmap {path}')
    texture = unreal.load_asset(task.imported_object_paths[0])
    texture.set_editor_property('srgb', False)
    texture.set_editor_property('compression_settings', unreal.TextureCompressionSettings.TC_VECTOR_DISPLACEMENTMAP)
    if kind == 'normal':
        texture.set_editor_property('flip_green_channel', False)
        texture.set_editor_property('address_x', unreal.TextureAddress.TA_WRAP)
        texture.set_editor_property('address_y', unreal.TextureAddress.TA_WRAP)
        return texture
    texture.set_editor_property('mip_gen_settings', unreal.TextureMipGenSettings.TMGS_NO_MIPMAPS)
    texture.set_editor_property('address_x', unreal.TextureAddress.TA_CLAMP)
    texture.set_editor_property('address_y', unreal.TextureAddress.TA_CLAMP)
    texture.set_editor_property('filter', unreal.TextureFilter.TF_NEAREST if kind == 'vertex'
                                else unreal.TextureFilter.TF_BILINEAR)
    return texture


def _specular_input(tools, folder, destination, manifest, slot, cache):
    source = manifest.get(str(slot))
    if source is None:
        return None
    gain, power = source['gain'], source['power']
    if not all(math.isfinite(x) and x >= 0.0 for x in (gain, power)):
        raise ValueError(f'Invalid UE3 specular parameters for slot {slot}')
    asset = None
    if texture := source.get('texture'):
        name = texture['file']
        if not re.fullmatch(r'ue3_spec_\d+_[\w.-]+\.png', name):
            raise ValueError(f'Invalid UE3 specular texture for slot {slot}')
        if name not in cache:
            task = unreal.AssetImportTask()
            task.filename = str(Path(folder) / 'lightmaps' / name)
            task.destination_path = destination
            task.automated = True
            task.replace_existing = True
            tools.import_asset_tasks([task])
            if len(task.imported_object_paths) != 1:
                raise RuntimeError(f'Could not import specular texture {name}')
            asset = unreal.load_asset(task.imported_object_paths[0])
            asset.set_editor_property('compression_settings', unreal.TextureCompressionSettings.TC_DEFAULT)
            asset.set_editor_property('srgb', True)
            cache[name] = asset
        asset = cache[name]
    return (gain, power, asset)


def _reflection_input(tools, folder, destination, manifest, slot, cache):
    source = manifest.get(str(slot))
    if not source or source.get('kind') != 'reflection':
        return None
    gain, channel = source['strength'], source['channel']
    if type(channel) is not int or not 0 <= channel < 4 or not math.isfinite(gain) or gain < 0:
        raise ValueError(f'Invalid UE3 reflection layer for slot {slot}')

    def load(desc, role):
        name = f'layer_{slot}_{role}.png'
        if desc['file'] != name or type(desc['srgb']) is not bool:
            raise ValueError(f'Invalid UE3 reflection texture for slot {slot}')
        if name not in cache:
            task = unreal.AssetImportTask()
            task.filename = str(Path(folder) / 'surface_layers' / name)
            task.destination_path = destination
            task.automated = True
            task.replace_existing = True
            tools.import_asset_tasks([task])
            if len(task.imported_object_paths) != 1:
                raise RuntimeError(f'Could not import reflection layer {name}')
            asset = unreal.load_asset(task.imported_object_paths[0])
            asset.set_editor_property('compression_settings', unreal.TextureCompressionSettings.TC_DEFAULT)
            asset.set_editor_property('srgb', desc['srgb'])
            cache[name] = asset
        return cache[name]

    desc = source.get('mask')
    return gain, channel, load(source['texture'], 'reflection'), load(desc, 'mask') if desc else None


def _preview_material(tools, destination, kind, channel, two_sided, diffuse, atlas, *,
                      receive_decals, phong, color_uv, normal_uv, reflection, emission, authored=None):
    materials = unreal.MaterialEditingLibrary
    name = f'M_Lightmap_{kind}_{channel}_{int(two_sided)}'
    if (color_uv, normal_uv) != ((1.0, 1.0), (1.0, 1.0)):
        suffix = '_'.join(format(v, '.9g').replace('.', 'p') for v in (*color_uv, *normal_uv))
        name += '_UV_' + suffix
    if phong:
        name += '_Phong'
    if reflection is not None:
        _, texture_channel, texture, separate_mask = reflection
        name += f'_Reflection_{texture_channel}_{int(texture.get_editor_property("srgb"))}'
        if separate_mask is not None:
            name += f'_Mask_{int(separate_mask.get_editor_property("srgb"))}'
    if receive_decals:
        name += '_Decals'
    if emission is not None:
        name += f'_{"Diffuse" if emission[2] else "Emission"}_{emission[0]}'
    if authored is not None:
        name += f'_Material_{authored[0]}'
    existing = unreal.load_asset(f'{destination}/{name}') if unreal.EditorAssetLibrary.does_asset_exist(
        f'{destination}/{name}') else None
    if existing is not None:
        return existing
    mat = tools.create_asset(name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if mat is None:
        raise RuntimeError(f'Could not create {name}')
    mat.set_editor_property('shading_model', unreal.MaterialShadingModel.MSM_UNLIT)
    mat.set_editor_property('two_sided', two_sided)

    def expression(cls, x, y):
        return materials.create_material_expression(mat, cls, x, y)

    def connect(source, target, input_name):
        if not materials.connect_material_expressions(source, '', target, input_name):
            raise RuntimeError(f'Could not connect {target.get_class().get_name()}.{input_name}')

    def vector_param(name, value, x, y, primitive_index=None):
        param = expression(unreal.MaterialExpressionVectorParameter, x, y)
        param.set_editor_property('parameter_name', name)
        param.set_editor_property('default_value', value)
        if primitive_index is not None:
            param.set_editor_property('use_custom_primitive_data', True)
            param.set_editor_property('primitive_data_index', primitive_index)
        return param

    def binary(cls, a, b, x, y):
        node = expression(cls, x, y)
        connect(a, node, 'A')
        connect(b, node, 'B')
        return node

    def sample(name, texture, sampler, x, y):
        node = expression(unreal.MaterialExpressionTextureSampleParameter2D, x, y)
        node.set_editor_property('parameter_name', name)
        node.set_editor_property('texture', texture)
        node.set_editor_property('sampler_type', sampler)
        return node

    def mask(param, channels, x, y):
        node = expression(unreal.MaterialExpressionComponentMask, x, y)
        for name in ('r', 'g', 'b', 'a'):
            node.set_editor_property(name, name in channels)
        connect(param, node, 'Input')
        return node

    def texcoords(index, x, y):
        uv = expression(unreal.MaterialExpressionTextureCoordinate, x, y)
        uv.set_editor_property('coordinate_index', index)
        return uv

    def transformed_uv(scale, x, y):
        if scale == (1.0, 1.0):
            return None
        uv = texcoords(0, x, y)
        uv.set_editor_property('u_tiling', scale[0])
        uv.set_editor_property('v_tiling', scale[1])
        return uv

    diffuse_uv = transformed_uv(color_uv, -1090, -320)
    sample_normal_uv = (diffuse_uv if color_uv == normal_uv
                        else transformed_uv(normal_uv, -1090, -720))
    coordinates = texcoords(channel, -970, 250)
    lookup_uv = coordinates
    if kind in ('bsp', 'bsp_directional'):
        red_green = texcoords(2, -970, 425)
        blue = mask(texcoords(3, -1020, 575), 'r', -795, 570)
        gain = binary(unreal.MaterialExpressionAppendVector, red_green, blue, -625, 425)
    else:
        scale = mask(vector_param('AtlasUVScale', _vector(1, 1, 0, 0), -1210, 350, 0),
                     'rg', -970, 355)
        bias = mask(vector_param('AtlasUVBias', _vector(0, 0, 0, 0), -1210, 535, 4),
                    'rg', -970, 540)
        scaled = binary(unreal.MaterialExpressionMultiply, coordinates, scale, -735, 260)
        coordinates = binary(unreal.MaterialExpressionAdd, scaled, bias, -525, 255)
        gain = vector_param('AtlasRGBScale', _vector(1, 1, 1, 1), -105, 410, 8)
    is_vertex = kind.startswith('vertex')
    linear_color = unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR

    def decode_light(raw, gain, row):
        decode = expression(unreal.MaterialExpressionPower, -110, row)
        decode.set_editor_property('const_exponent', 2.2)
        connect(raw, decode, 'Base')
        light = binary(unreal.MaterialExpressionMultiply, decode, gain, 100, row)
        if not is_vertex:
            return light
        # Decode each vertex's texel before interpolation across the triangle.
        raw.set_editor_property('mip_value_mode', unreal.TextureMipValueMode.TMVM_MIP_LEVEL)
        raw.set_editor_property('const_mip_value', 0)
        raw.set_editor_property('automatic_view_mip_bias', False)
        interpolator = expression(unreal.MaterialExpressionVertexInterpolator, 295, row)
        connect(light, interpolator, 'VS')
        return interpolator

    def scalar(name, value, x, y):
        param = expression(unreal.MaterialExpressionScalarParameter, x, y)
        param.set_editor_property('parameter_name', name)
        param.set_editor_property('default_value', value)
        return param

    channels = authored[1](authored[0], mat, destination) if authored is not None else {}

    def prefer(fallback, source, x, y):
        blend = expression(unreal.MaterialExpressionLinearInterpolate, x, y)
        blend.set_editor_property('const_alpha', 1.0)
        connect(fallback, blend, 'A')
        connect(source, blend, 'B')
        return blend

    raw = sample('SourceAtlas', atlas, linear_color, -350, 240)
    connect(coordinates, raw, 'Coordinates')
    if kind not in ('bsp', 'bsp_directional'):
        gain = mask(gain, 'rgb', 10, 410)
    irradiance = decode_light(raw, gain, 270)
    # Basis columns match UT3's tangent-space base pass.
    direction_weights = """
const float3 L0 = float3(0, 0.816496581, 0.577350269);
const float3 L1 = float3(-0.707106781, -0.408248290, 0.577350269);
const float3 L2 = float3(0.707106781, -0.408248290, 0.577350269);
float3 projected = saturate(float3(dot(tangentNormal, L0), dot(tangentNormal, L1), dot(tangentNormal, L2)));
float3 weights = projected * projected;
"""
    inputs = []
    if kind == 'bsp_directional':
        # Instance overrides supply the authored normal and the three coefficient atlases.
        normal = sample('BspSourceNormal', atlas, linear_color, -770, -720)
        if sample_normal_uv is not None:
            connect(sample_normal_uv, normal, 'Coordinates')
        coefficients = []
        for i in range(3):
            entry = sample(f'DirectionalAtlas{i}', atlas, linear_color, -770, -520 + i * 120)
            connect(coordinates, entry, 'Coordinates')
            coefficients.append(entry)

        inputs = [
            ('Simple', irradiance),
            ('NormalRGB', prefer(normal, channels['normal'], -460, -700)
             if 'normal' in channels else normal),
            ('HasNormal', scalar('BspHasNormal', 0.0, -690, -840)),
            ('DirectionalAmount', scalar('BspDirectionalAmount', 1.0, -440, -840)),
            *[(f'Coefficient{i}', entry) for i, entry in enumerate(coefficients)],
            *[(f'UV{i}', texcoords(i, -390, -545 + (i - 3) * 100)) for i in range(3, 8)],
        ]
        tangent_normal = ('NormalRGB' if 'normal' in channels
                          else 'lerp(float3(0, 0, 1), NormalRGB * 2 - 1, HasNormal)')
        code = f'float3 tangentNormal = normalize({tangent_normal});\n' + direction_weights + """
float3 light0 = pow(Coefficient0, 2.2) * float3(UV3.y, UV4);
float3 light1 = pow(Coefficient1, 2.2) * float3(UV5, UV6.x);
float3 light2 = pow(Coefficient2, 2.2) * float3(UV6.y, UV7);

"""
    elif kind.endswith('_directional'):
        default_normal = unreal.load_asset('/Engine/EngineMaterials/DefaultNormal.DefaultNormal')
        normal = sample('MeshSourceNormal', default_normal, unreal.MaterialSamplerType.SAMPLERTYPE_NORMAL,
                        -770, -720)
        if sample_normal_uv is not None:
            connect(sample_normal_uv, normal, 'Coordinates')
        direction_bias = mask(
            vector_param('DirectionalUVBias', _vector(0, 0, 0, 0), -1200, -180, 24),
            'rg', -960, -180)
        direction_uv = binary(unreal.MaterialExpressionAdd, scaled, direction_bias, -720, -180)
        if is_vertex:
            direction_uv = binary(unreal.MaterialExpressionAdd, lookup_uv, direction_bias, -500, -180)
        inputs = [('Simple', irradiance),
                  ('SourceNormal', prefer(normal, channels['normal'], -460, -700)
                   if 'normal' in channels else normal),
                  ('DirectionalAmount', scalar('MeshDirectionalAmount', 1.0, -440, -840))]
        for i in range(3):
            row = -525 + i * 120
            entry = sample(f'DirectionalAtlas{i}', atlas, linear_color, -510, row)
            connect(direction_uv, entry, 'Coordinates')
            rgb_gain = mask(vector_param(f'DirectionalGain{i}', _vector(1, 1, 1, 1),
                                         -770, row, 12 + i * 4), 'rgb', -290, row)
            inputs.append((f'Light{i}', decode_light(entry, rgb_gain, row)))
        code = """
float3 tangentNormal = normalize(SourceNormal);
""" + direction_weights + """
float3 light0 = Light0;
float3 light1 = Light1;
float3 light2 = Light2;
"""
    color = sample('DiffuseTexture', diffuse, unreal.MaterialSamplerType.SAMPLERTYPE_COLOR, -420, -180)
    if diffuse_uv is not None:
        connect(diffuse_uv, color, 'Coordinates')
    if emission is not None and emission[2]:
        slot, builder, _ = emission
        authored, _ = builder(slot, mat, destination, offset_y=1260)
        # Retain the texture parameter used by baked material instances.
        color = prefer(color, authored, -150, -190)
    elif 'diffuse' in channels:
        color = prefer(color, channels['diffuse'], -150, -190)
    tint = vector_param('DiffuseTint', _vector(1, 1, 1, 1), -420, 20)
    base = binary(unreal.MaterialExpressionMultiply, color, tint, 80, -110)
    if reflection is not None:
        _, channel, texture, separate_mask = reflection
        camera = expression(unreal.MaterialExpressionCameraVectorWS, -1330, -1170)
        tangent = expression(unreal.MaterialExpressionTransform, -1090, -1170)
        tangent.set_editor_property('transform_source_type',
                                    unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_WORLD)
        tangent.set_editor_property('transform_type', unreal.MaterialVectorCoordTransform.TRANSFORM_TANGENT)
        connect(camera, tangent, 'Input')
        sampler = (unreal.MaterialSamplerType.SAMPLERTYPE_COLOR if texture.get_editor_property('srgb')
                   else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR)
        reflection_sample = sample('SourceReflection', texture, sampler, -700, -1170)
        connect(mask(tangent, 'rg', -920, -1170), reflection_sample, 'Coordinates')
        mask_texture = color
        if separate_mask is not None:
            sampler = (unreal.MaterialSamplerType.SAMPLERTYPE_COLOR if separate_mask.get_editor_property('srgb')
                       else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR)
            mask_texture = sample('SourceReflectionMask', separate_mask, sampler, -700, -1010)
        source_channel = expression(unreal.MaterialExpressionComponentMask, -450, -1100)
        for i, component in enumerate('rgba'):
            source_channel.set_editor_property(component, i == channel)
        if not materials.connect_material_expressions(mask_texture, 'RGBA', source_channel, 'Input'):
            raise RuntimeError('Could not connect the source reflection mask')
        gain = scalar('SourceReflectionStrength', 0.0, -450, -1230)
        scaled_mask = binary(unreal.MaterialExpressionMultiply, source_channel, gain, -190, -1080)
        highlight = binary(unreal.MaterialExpressionMultiply, reflection_sample, scaled_mask, 80, -1080)
        base = binary(unreal.MaterialExpressionAdd, base, highlight, 330, -1000)
    if receive_decals:
        # The preview writes emissive, so UE's standard Base Color decal response
        # cannot see it. Composite the premultiplied DBuffer color before lighting.
        mat.set_editor_property('material_decal_response', unreal.MaterialDecalResponse.MDR_NONE)
        dbuffer = expression(unreal.MaterialExpressionDBufferTexture, -140, -250)
        decal_rgb = mask(dbuffer, 'rgb', 80, -280)
        remaining = mask(dbuffer, 'a', 80, -200)
        under = binary(unreal.MaterialExpressionMultiply, base, remaining, 255, -130)
        base = binary(unreal.MaterialExpressionAdd, under, decal_rgb, 390, -155)
    if inputs:
        inputs.append(('BaseColor', base))
        code += """
float3 bakedDiffuse = weights.x * light0 + weights.y * light1 + weights.z * light2;
float3 result = BaseColor * lerp(Simple, bakedDiffuse, DirectionalAmount);
"""
        if phong:
            ws = expression(unreal.MaterialExpressionCameraVectorWS, -1040, -1040)
            ts = expression(unreal.MaterialExpressionTransform, -810, -1040)
            ts.set_editor_property('transform_source_type',
                                   unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_WORLD)
            ts.set_editor_property('transform_type', unreal.MaterialVectorCoordTransform.TRANSFORM_TANGENT)
            connect(ws, ts, 'Input')
            white = unreal.load_asset('/Engine/EngineResources/WhiteSquareTexture.WhiteSquareTexture')
            spec = sample('SourceSpecularTexture', white, unreal.MaterialSamplerType.SAMPLERTYPE_COLOR,
                          -810, -1210)
            spec_gain = scalar('SourceSpecularGain', 0.0, -570, -1210)
            spec_power = scalar('SourceSpecularPower', 1.0, -570, -1080)
            inputs.extend([
                ('ViewTS', ts),
                ('SpecColor', prefer(spec, channels['specular'], -350, -1210)
                 if 'specular' in channels else spec),
                ('SpecGain', spec_gain),
                ('SpecPower', prefer(spec_power, channels['specular_power'], -350, -1080)
                 if 'specular_power' in channels else spec_power),
            ])
            code += """
float3 reflection = reflect(-normalize(ViewTS), tangentNormal);
float3 specDots = saturate(float3(dot(reflection, L0), dot(reflection, L1), dot(reflection, L2)));
float3 specWeights = pow(specDots, SpecPower + 1.0);
float3 bakedSpecular = specWeights.x * light0 + specWeights.y * light1 + specWeights.z * light2;
"""
            gain = '1.0' if 'specular' in channels else 'SpecGain'
            code += f'result += bakedSpecular * SpecColor * {gain} * DirectionalAmount;\n'
        out = expression(unreal.MaterialExpressionCustom, 520, -480)
        out.set_editor_property('description', 'UT3 directional lightmap')
        out.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT3)
        out.set_editor_property('code', code.strip() + '\nreturn result;')
        custom_inputs = []
        for name, _ in inputs:
            custom_input = unreal.CustomInput()
            custom_input.set_editor_property('input_name', name)
            custom_inputs.append(custom_input)
        out.set_editor_property('inputs', custom_inputs)
        for name, value in inputs:
            connect(value, out, name)
    else:
        out = binary(unreal.MaterialExpressionMultiply, base, irradiance, 505, 50)
    if emission is not None and not emission[2]:
        slot, builder, _ = emission
        glow, _ = builder(slot, mat, destination, offset_y=1260)
        out = binary(unreal.MaterialExpressionAdd, out, glow, 880, 120)
    if not materials.connect_material_property(out, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
        raise RuntimeError(f'Could not connect emissive color for {name}')
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        materials.recompile_material(mat)
    return mat


def _material_index(material):
    if isinstance(material, unreal.MaterialInstanceConstant):
        data = material.get_editor_property('asset_import_data')
        if isinstance(data, unreal.InterchangeAssetImportData):
            uid = data.get_editor_property('node_unique_id')
            match = re.search(r'_material_(\d+)$', uid or '')
            if match:
                return int(match.group(1))
    return None


def _placement_data(binding):
    scale = binding['uv_scale']
    bias = binding['uv_bias']
    gain = binding['rgb_scale']
    if (len(scale) != 2 or len(bias) != 2 or len(gain) != 3
            or not all(math.isfinite(x) for x in (*scale, *bias, *gain))):
        raise ValueError(f'Invalid lightmap parameters on glTF node {binding["node"]}')
    return [*scale, 0.0, 0.0, *bias, 0.0, 0.0, *gain, 1.0]


def _opaque_lit(source):
    return (source.get('alphaMode', 'OPAQUE') == 'OPAQUE'
            and 'KHR_materials_unlit' not in source.get('extensions', {}))


def _instance(tools, destination, name, master_key, original, source, atlas, *,
              directional_atlases=(), normal=None, specular=None, reflection=None, receive_decals=False,
              emission=None, authored=None):
    materials = unreal.MaterialEditingLibrary
    diffuse = materials.get_material_instance_texture_parameter_value(original, 'BaseColorTexture')
    if diffuse is None:
        diffuse = unreal.load_asset('/Engine/EngineResources/WhiteSquareTexture.WhiteSquareTexture')
    if diffuse is None:
        raise RuntimeError(f'Could not resolve base color for {original.get_name()}')
    pbr = source.get('pbrMetallicRoughness', {})
    def uv_scale(texture):
        transform = texture.get('extensions', {}).get('KHR_texture_transform', {})
        return tuple(transform.get('scale', [1.0, 1.0]))

    channels = authored[2] if authored else ()
    parent = _preview_material(tools, destination, *master_key, diffuse, atlas,
                               receive_decals=receive_decals,
                               phong=specular is not None or (directional_atlases and 'specular' in channels),
                               color_uv=uv_scale(pbr.get('baseColorTexture', {})),
                               normal_uv=uv_scale(source.get('normalTexture', {})),
                               reflection=None if 'diffuse' in channels else reflection,
                               emission=emission, authored=authored)
    path = f'{destination}/{name}'
    instance = (unreal.load_asset(path) if unreal.EditorAssetLibrary.does_asset_exist(path)
                else tools.create_asset(name, destination, unreal.MaterialInstanceConstant,
                                        unreal.MaterialInstanceConstantFactoryNew()))
    if instance is None:
        raise RuntimeError(f'Could not create {path}')
    materials.set_material_instance_parent(instance, parent)
    tint = _vector(*pbr.get('baseColorFactor', [1.0, 1.0, 1.0, 1.0]))
    if not all((materials.set_material_instance_texture_parameter_value(instance, 'DiffuseTexture', diffuse),
                materials.set_material_instance_texture_parameter_value(instance, 'SourceAtlas', atlas),
                materials.set_material_instance_vector_parameter_value(instance, 'DiffuseTint', tint))):
        raise RuntimeError(f'Could not configure {path}')
    for i, coefficient in enumerate(directional_atlases):
        if not materials.set_material_instance_texture_parameter_value(instance, f'DirectionalAtlas{i}', coefficient):
            raise RuntimeError(f'Could not configure directional coefficient {i} on {path}')
    if directional_atlases:
        bsp = master_key[0] == 'bsp_directional'
        if not bsp:
            normal = materials.get_material_instance_texture_parameter_value(original, 'NormalTexture')
            if normal is not None and normal.get_editor_property(
                    'compression_settings') != unreal.TextureCompressionSettings.TC_NORMALMAP:
                normal = None
        parameter = 'BspSourceNormal' if bsp else 'MeshSourceNormal'
        if normal is not None and not materials.set_material_instance_texture_parameter_value(
                instance, parameter, normal):
            raise RuntimeError(f'Could not configure the normal map on {path}')
        if bsp and not materials.set_material_instance_scalar_parameter_value(
                instance, 'BspHasNormal', float(normal is not None)):
            raise RuntimeError(f'Could not configure the normal source on {path}')
    if specular is not None:
        gain, power, texture = specular
        if not all((
            materials.set_material_instance_scalar_parameter_value(instance, 'SourceSpecularGain', gain),
            materials.set_material_instance_scalar_parameter_value(instance, 'SourceSpecularPower', power),
        )):
            raise RuntimeError(f'Could not configure UE3 specular on {path}')
        if texture is not None and not materials.set_material_instance_texture_parameter_value(
                instance, 'SourceSpecularTexture', texture):
            raise RuntimeError(f'Could not configure UE3 specular texture on {path}')
    if reflection is not None and 'diffuse' not in channels:
        strength, _, texture, separate_mask = reflection
        if not (materials.set_material_instance_scalar_parameter_value(instance, 'SourceReflectionStrength', strength)
                and materials.set_material_instance_texture_parameter_value(instance, 'SourceReflection', texture)):
            raise RuntimeError(f'Could not configure UE3 reflection layer on {path}')
        if separate_mask is not None and not materials.set_material_instance_texture_parameter_value(
                instance, 'SourceReflectionMask', separate_mask):
            raise RuntimeError(f'Could not configure UE3 reflection mask on {path}')
    materials.update_material_instance(instance)
    return instance


def _authored_emission(surface_layers, index, build_emission):
    profile = (surface_layers or {}).get(str(index), {})
    kind = profile.get('kind')
    if build_emission is not None and kind in ('animated_diffuse', 'emissive') and profile.get('unlit') is False:
        return index, build_emission, kind == 'animated_diffuse'
    return None


def _authored_channels(material_channels, index, build_channels):
    channels = (material_channels or {}).get(str(index))
    return (index, build_channels, channels) if channels and build_channels is not None else None


def apply_baked_lighting(folder, destination, gltf, manifest, components, *, atlas_assets=None,
                         directional=True, receive_decals=False, surface_layers=None, build_emission=None,
                         material_channels=None, build_channels=None):
    """Apply per-instance lightmaps and return the number of updated placements."""
    if manifest.get('version') != 1:
        raise ValueError('Unsupported Unrealizer baked lighting manifest')

    tools = unreal.AssetToolsHelpers.get_asset_tools()
    destination += '/BakedLighting'
    document_materials = gltf.get('materials', [])
    if atlas_assets is None:
        atlas_assets = {}
    instances = {}
    seen = set()
    applied = 0
    for binding in manifest['placements']:
        node = binding['node']
        kind = binding['kind']
        channel = binding['uv_channel']
        filename = binding['texture']
        if (node not in components or node in seen or kind not in ('texture', 'vertex')
                or not isinstance(channel, int) or not 0 <= channel < 8
                or not re.fullmatch(r'ue3_(?:atlas|vertex)_\d+\.png', filename)):
            raise ValueError(f'Invalid lightmap binding for glTF node {node}')
        seen.add(node)
        data = _placement_data(binding)
        coefficient_files = ()
        if directional and (coefficients := binding.get('directional')):
            coefficient_files = tuple(coefficients['atlases'])
            gains = coefficients['rgb_scales']
            bias = coefficients['uv_bias']
            pattern = (r'ue3_vertex_direction_[012]_\d+\.png' if kind == 'vertex'
                       else r'ue3_atlas_\d+\.png')
            if (len(coefficient_files) != 3 or any(not re.fullmatch(pattern, file) for file in coefficient_files)
                    or len(gains) != 3 or any(len(gain) != 3 for gain in gains)
                    or len(bias) != 2 or not all(math.isfinite(x) for gain in gains for x in gain)
                    or not all(math.isfinite(x) for x in bias)):
                raise ValueError(f'Invalid directional lightmap binding for glTF node {node}')
            for gain in gains:
                data.extend((*gain, 1.0))
            data.extend((*bias, 0.0, 0.0))
        component = components[node]
        overrides = []
        for slot in range(component.get_num_materials()):
            original = component.get_material(slot)
            source_index = _material_index(original)
            if source_index is None:
                continue
            source = document_materials[source_index]
            if not _opaque_lit(source):
                continue
            mode = kind + '_directional' if coefficient_files else kind
            master_key = (mode, channel, source.get('doubleSided', False))
            key = (*master_key, filename, source_index, coefficient_files)
            if key not in instances:
                for file in (filename, *coefficient_files):
                    if file not in atlas_assets:
                        atlas_assets[file] = _atlas(tools, Path(folder) / 'lightmaps' / file,
                                                   destination, kind)
                name = f'MI_{mode}_{channel}_{int(master_key[2])}_{Path(filename).stem}_{source_index}'
                if coefficient_files:
                    name += '_' + '_'.join(Path(file).stem for file in coefficient_files)
                specular = (_specular_input(tools, folder, destination, manifest.get('specular', {}),
                                            source_index, atlas_assets)
                            if coefficient_files else None)
                reflection = _reflection_input(
                    tools, folder, destination, surface_layers or {}, source_index, atlas_assets)
                instances[key] = _instance(tools, destination, name, master_key, original, source,
                                           atlas_assets[filename],
                                           directional_atlases=[atlas_assets[file] for file in coefficient_files],
                                           specular=specular, reflection=reflection, receive_decals=receive_decals,
                                           emission=_authored_emission(surface_layers, source_index, build_emission),
                                           authored=_authored_channels(material_channels, source_index, build_channels))
            overrides.append((slot, instances[key]))
        if overrides:
            component.modify()
            for slot, instance in overrides:
                component.set_material(slot, instance)
            component.set_default_custom_primitive_data_float_array(0, data)
            applied += 1
    return applied


def apply_bsp_lighting(gltf_path, destination, gltf, bsp, components, atlas_assets, *,
                       specular_manifest=None, receive_decals=False, surface_layers=None, build_emission=None,
                       material_channels=None, build_channels=None):
    """Render the BSP atlas sections while retaining the original collision body."""
    original = components.get(bsp['source_node'])
    filename = bsp['gltf']
    if original is None or filename != f'{gltf_path.stem}-bsp-light.gltf':
        raise ValueError('Invalid BSP lightmap scene in map.json')
    original_slots = {}
    for slot in range(original.get_num_materials()):
        # A source graph can replace the component material before the BSP pass.
        index_material = original.static_mesh.get_material(slot)
        material = original.get_material(slot)
        original_slots[_material_index(index_material)] = material

    tools = unreal.AssetToolsHelpers.get_asset_tools()
    lighting_path = destination + '/BakedLighting'
    materials = gltf['materials']
    replacement = []
    count = 0
    for index, section in enumerate(bsp['sections']):
        source_id = section['source_material']
        if source_id not in original_slots or not 0 <= source_id < len(materials):
            raise ValueError(f'Unknown source material in BSP section {index}')
        material = original_slots[source_id]
        source = materials[source_id]
        if 'atlas' in section:
            atlas_name = section['atlas']
            if not _opaque_lit(source) or not re.fullmatch(r'ue3_atlas_\d+\.png', atlas_name):
                raise ValueError(f'Invalid diffuse lighting in BSP section {index}')
            if atlas_name not in atlas_assets:
                atlas_assets[atlas_name] = _atlas(
                    tools, gltf_path.parent / 'lightmaps' / atlas_name, lighting_path, 'bsp')
            directional = section.get('directional')
            kind = 'bsp'
            normal = None
            coefficients = []
            if directional is not None:
                kind = 'bsp_directional'
                names = directional['atlases']
                if len(names) != 3 or not all(re.fullmatch(r'ue3_atlas_\d+\.png', name) for name in names):
                    raise ValueError(f'Invalid directional lighting in BSP section {index}')
                for name in names:
                    if name not in atlas_assets:
                        atlas_assets[name] = _atlas(
                            tools, gltf_path.parent / 'lightmaps' / name, lighting_path, 'bsp')
                    coefficients.append(atlas_assets[name])
                normal_name = directional.get('normal')
                if normal_name is not None:
                    if not re.fullmatch(r'ue3_bsp_normal_\d+_[\w.-]+\.png', normal_name):
                        raise ValueError(f'Invalid normal map in BSP section {index}')
                    if normal_name not in atlas_assets:
                        atlas_assets[normal_name] = _atlas(
                            tools, gltf_path.parent / 'lightmaps' / normal_name, lighting_path, 'normal')
                    normal = atlas_assets[normal_name]
            specular = (_specular_input(tools, gltf_path.parent, lighting_path, specular_manifest or {},
                                        source_id, atlas_assets)
                        if coefficients else None)
            reflection = _reflection_input(
                tools, gltf_path.parent, lighting_path, surface_layers or {}, source_id, atlas_assets)
            material = _instance(tools, lighting_path, f'MI_bsp_{index}',
                                 (kind, 1, source.get('doubleSided', False)), material, source,
                                 atlas_assets[atlas_name], directional_atlases=coefficients, normal=normal,
                                 specular=specular, reflection=reflection, receive_decals=receive_decals,
                                 emission=_authored_emission(surface_layers, source_id, build_emission),
                                 authored=_authored_channels(material_channels, source_id, build_channels))
            count += 1
        replacement.append(material)

    path = gltf_path.with_name(filename)
    task = unreal.AssetImportTask()
    task.filename = str(path)
    task.destination_path = destination + '/BspRender'
    task.automated = True
    task.replace_existing = True
    tools.import_asset_tasks([task])
    meshes = [asset for asset in task.get_objects() if isinstance(asset, unreal.StaticMesh)]
    if len(meshes) != 1:
        raise RuntimeError(f'Expected one BSP render mesh from {path}')
    mesh = meshes[0]
    indices = [_material_index(slot.get_editor_property('material_interface'))
               for slot in mesh.get_editor_property('static_materials')]
    if None in indices or sorted(indices) != list(range(len(replacement))):
        raise RuntimeError('Interchange did not preserve the BSP lightmap section slots')
    mesh_editor = unreal.get_editor_subsystem(unreal.StaticMeshEditorSubsystem)
    settings = mesh_editor.get_nanite_settings(mesh)
    if settings.get_editor_property('enabled'):
        # Use the regular mesh for the original BSP triangles and atlas UVs.
        settings.set_editor_property('enabled', False)
        mesh_editor.set_nanite_settings(mesh, settings, True)

    editor = unreal.get_editor_subsystem(unreal.EditorActorSubsystem)
    source_actor = original.get_owner()
    actor = editor.spawn_actor_from_class(unreal.StaticMeshActor, source_actor.get_actor_location(),
                                          source_actor.get_actor_rotation())
    if actor is None:
        raise RuntimeError('Could not place the BSP render mesh')
    try:
        component = actor.get_component_by_class(unreal.StaticMeshComponent)
        component.modify()
        # Set the profile on the empty component so Chaos never registers a
        # collidable copy of the BSP in the editor world.
        component.set_collision_profile_name('NoCollision')
        actor.set_actor_label('BSP Baked Render')
        actor.set_actor_transform(source_actor.get_actor_transform(), False, True)
        if not component.set_static_mesh(mesh):
            raise RuntimeError('Could not assign the BSP render mesh')
        for slot, section_id in enumerate(indices):
            component.set_material(slot, replacement[section_id])
        original.modify()
        original.set_editor_property('visible', False)
    except Exception:
        editor.destroy_actor(actor)
        raise
    return count
