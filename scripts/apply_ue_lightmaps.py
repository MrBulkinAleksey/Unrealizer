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

    coordinates = texcoords(channel, -970, 250)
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
    raw = sample('SourceAtlas', atlas, unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR, -350, 240)
    connect(coordinates, raw, 'Coordinates')
    decode = expression(unreal.MaterialExpressionPower, -110, 270)
    decode.set_editor_property('const_exponent', 2.2)
    connect(raw, decode, 'Base')
    irradiance = binary(unreal.MaterialExpressionMultiply, decode, gain, 100, 235)
    if kind == 'bsp_directional':
        linear_color = unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR
        # Instance overrides supply the authored normal and the three coefficient atlases.
        normal = sample('BspSourceNormal', atlas, linear_color, -770, -720)
        coefficients = []
        for i in range(3):
            entry = sample(f'DirectionalAtlas{i}', atlas, linear_color, -770, -520 + i * 120)
            connect(coordinates, entry, 'Coordinates')
            coefficients.append(entry)

        def scalar(name, value, x, y):
            param = expression(unreal.MaterialExpressionScalarParameter, x, y)
            param.set_editor_property('parameter_name', name)
            param.set_editor_property('default_value', value)
            return param

        inputs = [
            ('Simple', irradiance),
            ('NormalRGB', normal),
            ('HasNormal', scalar('BspHasNormal', 0.0, -690, -840)),
            ('DirectionalAmount', scalar('BspDirectionalAmount', 1.0, -440, -840)),
            *[(f'Coefficient{i}', entry) for i, entry in enumerate(coefficients)],
            *[(f'UV{i}', texcoords(i, -390, -545 + (i - 3) * 100)) for i in range(3, 8)],
        ]
        directional = expression(unreal.MaterialExpressionCustom, 210, -480)
        directional.set_editor_property('description', 'UT3 directional diffuse')
        directional.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT3)
        # Basis columns match UT3's tangent-space base pass. Each coefficient
        # is RGB radiance, weighted by the squared positive normal projection.
        directional.set_editor_property('code', """
float3 tangentNormal = normalize(lerp(float3(0, 0, 1), NormalRGB * 2 - 1, HasNormal));
float3 projected = saturate(float3(
    0.816496581 * tangentNormal.y + 0.577350269 * tangentNormal.z,
   -0.707106781 * tangentNormal.x - 0.408248290 * tangentNormal.y + 0.577350269 * tangentNormal.z,
    0.707106781 * tangentNormal.x - 0.408248290 * tangentNormal.y + 0.577350269 * tangentNormal.z));
float3 weights = projected * projected;
float3 light0 = pow(Coefficient0, 2.2) * float3(UV3.y, UV4);
float3 light1 = pow(Coefficient1, 2.2) * float3(UV5, UV6.x);
float3 light2 = pow(Coefficient2, 2.2) * float3(UV6.y, UV7);
return lerp(Simple, weights.x * light0 + weights.y * light1 + weights.z * light2, DirectionalAmount);
""".strip())
        custom_inputs = []
        for name, _ in inputs:
            custom_input = unreal.CustomInput()
            custom_input.set_editor_property('input_name', name)
            custom_inputs.append(custom_input)
        directional.set_editor_property('inputs', custom_inputs)
        for name, value in inputs:
            connect(value, directional, name)
        irradiance = directional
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


def _opaque_lit(source):
    return (source.get('alphaMode', 'OPAQUE') == 'OPAQUE'
            and 'KHR_materials_unlit' not in source.get('extensions', {}))


def _instance(tools, destination, name, master_key, original, source, atlas, *,
              directional_atlases=(), normal=None):
    materials = unreal.MaterialEditingLibrary
    diffuse = materials.get_material_instance_texture_parameter_value(original, 'BaseColorTexture')
    if diffuse is None:
        diffuse = unreal.load_asset('/Engine/EngineResources/WhiteSquareTexture.WhiteSquareTexture')
    if diffuse is None:
        raise RuntimeError(f'Could not resolve base color for {original.get_name()}')
    parent = _preview_material(tools, destination, *master_key, diffuse, atlas)
    path = f'{destination}/{name}'
    instance = (unreal.load_asset(path) if unreal.EditorAssetLibrary.does_asset_exist(path)
                else tools.create_asset(name, destination, unreal.MaterialInstanceConstant,
                                        unreal.MaterialInstanceConstantFactoryNew()))
    if instance is None:
        raise RuntimeError(f'Could not create {path}')
    materials.set_material_instance_parent(instance, parent)
    pbr = source.get('pbrMetallicRoughness', {})
    tint = _vector(*pbr.get('baseColorFactor', [1.0, 1.0, 1.0, 1.0]))
    if not all((materials.set_material_instance_texture_parameter_value(instance, 'DiffuseTexture', diffuse),
                materials.set_material_instance_texture_parameter_value(instance, 'SourceAtlas', atlas),
                materials.set_material_instance_vector_parameter_value(instance, 'DiffuseTint', tint))):
        raise RuntimeError(f'Could not configure {path}')
    for i, coefficient in enumerate(directional_atlases):
        if not materials.set_material_instance_texture_parameter_value(instance, f'DirectionalAtlas{i}', coefficient):
            raise RuntimeError(f'Could not configure directional coefficient {i} on {path}')
    if normal is not None and not materials.set_material_instance_texture_parameter_value(
            instance, 'BspSourceNormal', normal):
        raise RuntimeError(f'Could not configure the normal map on {path}')
    if directional_atlases and not materials.set_material_instance_scalar_parameter_value(
            instance, 'BspHasNormal', float(normal is not None)):
        raise RuntimeError(f'Could not configure the normal source on {path}')
    materials.update_material_instance(instance)
    return instance


def apply_baked_lighting(folder, destination, gltf, manifest, components, *, atlas_assets=None):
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
            master_key = (kind, channel, source.get('doubleSided', False))
            key = (*master_key, filename, source_index)
            if key not in instances:
                if filename not in atlas_assets:
                    atlas_assets[filename] = _atlas(tools, Path(folder) / 'lightmaps' / filename,
                                                    destination, kind)
                name = f'MI_{kind}_{channel}_{int(master_key[2])}_{Path(filename).stem}_{source_index}'
                instances[key] = _instance(tools, destination, name, master_key, original, source,
                                           atlas_assets[filename])
            overrides.append((slot, instances[key]))
        if overrides:
            component.modify()
            for slot, instance in overrides:
                component.set_material(slot, instance)
            component.set_default_custom_primitive_data_float_array(0, data)
            applied += 1
    return applied


def apply_bsp_lighting(gltf_path, destination, gltf, bsp, components, atlas_assets):
    """Render the BSP atlas sections while retaining the original collision body."""
    original = components.get(bsp['source_node'])
    filename = bsp['gltf']
    if original is None or filename != f'{gltf_path.stem}-bsp-light.gltf':
        raise ValueError('Invalid BSP lightmap scene in map.json')
    original_slots = {}
    for slot in range(original.get_num_materials()):
        material = original.get_material(slot)
        original_slots[_material_index(material)] = material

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
            material = _instance(tools, lighting_path, f'MI_bsp_{index}',
                                 (kind, 1, source.get('doubleSided', False)), material, source,
                                 atlas_assets[atlas_name], directional_atlases=coefficients, normal=normal)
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
