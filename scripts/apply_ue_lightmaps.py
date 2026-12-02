"""Apply Unrealizer's UE3 diffuse lightmap preview to an imported UE level."""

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
    texture.set_editor_property('mip_gen_settings', unreal.TextureMipGenSettings.TMGS_NO_MIPMAPS)
    texture.set_editor_property('address_x', unreal.TextureAddress.TA_CLAMP)
    texture.set_editor_property('address_y', unreal.TextureAddress.TA_CLAMP)
    texture.set_editor_property('filter', unreal.TextureFilter.TF_NEAREST if kind == 'vertex'
                                else unreal.TextureFilter.TF_BILINEAR)
    return texture


def _preview_material(tools, destination, kind, channel, two_sided, diffuse, atlas):
    materials = unreal.MaterialEditingLibrary
    name = f'M_Lightmap_{kind}_{channel}_{int(two_sided)}'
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

    def rg(param, x, y):
        node = expression(unreal.MaterialExpressionComponentMask, x, y)
        for name in ('r', 'g', 'b', 'a'):
            node.set_editor_property(name, name in ('r', 'g'))
        connect(param, node, 'Input')
        return node

    uv = expression(unreal.MaterialExpressionTextureCoordinate, -970, 250)
    uv.set_editor_property('coordinate_index', channel)
    scale = rg(vector_param('AtlasUVScale', _vector(1, 1, 0, 0), -1210, 350, 0), -970, 355)
    bias = rg(vector_param('AtlasUVBias', _vector(0, 0, 0, 0), -1210, 535, 4), -970, 540)
    scaled = binary(unreal.MaterialExpressionMultiply, uv, scale, -735, 260)
    coordinates = binary(unreal.MaterialExpressionAdd, scaled, bias, -525, 255)
    raw = sample('SourceAtlas', atlas, unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR, -350, 240)
    connect(coordinates, raw, 'Coordinates')
    decode = expression(unreal.MaterialExpressionPower, -110, 270)
    decode.set_editor_property('const_exponent', 2.2)
    connect(raw, decode, 'Base')
    gain = vector_param('AtlasRGBScale', _vector(1, 1, 1, 1), -105, 410, 8)
    irradiance = binary(unreal.MaterialExpressionMultiply, decode, gain, 100, 235)
    if kind == 'vertex':
        # Read one texel at each vertex, decode there, then interpolate light
        # over the triangle. Interpolating lookup UVs would mix unrelated texels.
        raw.set_editor_property('mip_value_mode', unreal.TextureMipValueMode.TMVM_MIP_LEVEL)
        raw.set_editor_property('const_mip_value', 0)
        raw.set_editor_property('automatic_view_mip_bias', False)
        interpolator = expression(unreal.MaterialExpressionVertexInterpolator, 295, 250)
        connect(irradiance, interpolator, 'VS')
        irradiance = interpolator

    color = sample('DiffuseTexture', diffuse, unreal.MaterialSamplerType.SAMPLERTYPE_COLOR, -420, -180)
    tint = vector_param('DiffuseTint', _vector(1, 1, 1, 1), -420, 20)
    base = binary(unreal.MaterialExpressionMultiply, color, tint, 80, -110)
    out = binary(unreal.MaterialExpressionMultiply, base, irradiance, 505, 50)
    if not materials.connect_material_property(out, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
        raise RuntimeError(f'Could not connect emissive color for {name}')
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


def apply_baked_lighting(folder, destination, gltf, manifest, components):
    """Apply per-instance lightmaps and return the number of updated placements."""
    if manifest.get('version') != 1:
        raise ValueError('Unsupported Unrealizer baked lighting manifest')

    tools = unreal.AssetToolsHelpers.get_asset_tools()
    materials = unreal.MaterialEditingLibrary
    destination += '/BakedLighting'
    document_materials = gltf.get('materials', [])
    atlas_assets = {}
    parent_assets = {}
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
        component = components[node]
        overrides = []
        for slot in range(component.get_num_materials()):
            original = component.get_material(slot)
            source_index = _material_index(original)
            if source_index is None:
                continue
            source = document_materials[source_index]
            if (source.get('alphaMode', 'OPAQUE') != 'OPAQUE'
                    or 'KHR_materials_unlit' in source.get('extensions', {})):
                continue
            texture = materials.get_material_instance_texture_parameter_value(original, 'BaseColorTexture')
            if texture is None:
                texture = unreal.load_asset('/Engine/EngineResources/WhiteSquareTexture.WhiteSquareTexture')
            if texture is None:
                raise RuntimeError(f'Could not resolve base color for {original.get_name()}')
            master_key = (kind, channel, source.get('doubleSided', False))
            key = (*master_key, filename, source_index)
            if key not in instances:
                if filename not in atlas_assets:
                    atlas_assets[filename] = _atlas(tools, Path(folder) / 'lightmaps' / filename,
                                                    destination, kind)
                atlas = atlas_assets[filename]
                if master_key not in parent_assets:
                    parent_assets[master_key] = _preview_material(tools, destination, *master_key,
                                                                  texture, atlas)
                name = f'MI_{kind}_{channel}_{int(master_key[2])}_{Path(filename).stem}_{source_index}'
                path = f'{destination}/{name}'
                instance = (unreal.load_asset(path) if unreal.EditorAssetLibrary.does_asset_exist(path)
                            else tools.create_asset(name, destination, unreal.MaterialInstanceConstant,
                                                    unreal.MaterialInstanceConstantFactoryNew()))
                if instance is None:
                    raise RuntimeError(f'Could not create {path}')
                materials.set_material_instance_parent(instance, parent_assets[master_key])
                pbr = source.get('pbrMetallicRoughness', {})
                tint = _vector(*pbr.get('baseColorFactor', [1.0, 1.0, 1.0, 1.0]))
                if not all((materials.set_material_instance_texture_parameter_value(instance, 'DiffuseTexture', texture),
                            materials.set_material_instance_texture_parameter_value(instance, 'SourceAtlas', atlas),
                            materials.set_material_instance_vector_parameter_value(instance, 'DiffuseTint', tint))):
                    raise RuntimeError(f'Could not configure {path}')
                materials.update_material_instance(instance)
                instances[key] = instance
            overrides.append((slot, instances[key]))
        if overrides:
            component.modify()
            for slot, instance in overrides:
                component.set_material(slot, instance)
            component.set_default_custom_primitive_data_float_array(0, data)
            applied += 1
    return applied
