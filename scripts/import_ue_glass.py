"""Restore source-masked translucent window materials on their imported mesh slots."""

import math

import unreal


def import_glass(folder, destination, layers, components, place, import_texture):
    glasses = {slot: layer for slot, layer in layers.items() if layer['kind'] == 'glass'}

    def build(tools, folder, destination, slot, source):
        channel = source['channel']
        if (type(channel) is not int or not 0 <= channel < 4
                or not all(math.isfinite(x) for x in (source['gain'], source['bias'], source['damage_gain']))):
            raise ValueError(f'Invalid UE3 glass layer {slot}')
        name = f'M_UE3_Glass_{slot}'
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

        def sample(role, x, y):
            desc = source[role]
            expected = f'layer_{slot}_{role}.png'
            if desc['file'] != expected or type(desc['srgb']) is not bool:
                raise ValueError(f'Invalid UE3 glass texture for {slot}')
            tex = import_texture(tools, folder / 'surface_layers' / expected, destination, desc['srgb'])
            expr = node(unreal.MaterialExpressionTextureSample, x, y)
            expr.set_editor_property('texture', tex)
            if role == 'normal':
                tex.set_editor_property('compression_settings', unreal.TextureCompressionSettings.TC_NORMALMAP)
                tex.set_editor_property('flip_green_channel', False)
                sampler = unreal.MaterialSamplerType.SAMPLERTYPE_NORMAL
            else:
                tex.set_editor_property('compression_settings', unreal.TextureCompressionSettings.TC_DEFAULT)
                sampler = (unreal.MaterialSamplerType.SAMPLERTYPE_COLOR if desc['srgb']
                           else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR)
            expr.set_editor_property('sampler_type', sampler)
            return expr

        def custom(label, exprs, code, output, x, y):
            result = node(unreal.MaterialExpressionCustom, x, y)
            result.set_editor_property('description', label)
            result.set_editor_property('code', code)
            result.set_editor_property('output_type', output)
            pins = []
            for name, _, _ in exprs:
                param = unreal.CustomInput()
                param.set_editor_property('input_name', name)
                pins.append(param)
            result.set_editor_property('inputs', pins)
            for name, expr, pin in exprs:
                if not library.connect_material_expressions(expr, pin, result, name):
                    raise RuntimeError(f'Could not connect glass input {name}')
            return result

        mask = sample('mask', -850, -280)
        dirty = custom(
            'UE3 stained-glass ramp', [('SourceMask', mask, 'RGBA')],
            f'float m = SourceMask[{channel}]; return saturate(lerp(m, {source["gain"]:.9g}, m));',
            unreal.CustomMaterialOutputType.CMOT_FLOAT1, -580, -280,
        )
        damage = sample('damage', -850, 0) if source.get('damage') else None
        camera = node(unreal.MaterialExpressionCameraVectorWS, -850, 260)
        tangent = node(unreal.MaterialExpressionTransform, -640, 260)
        tangent.set_editor_property('transform_source_type',
                                    unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_WORLD)
        tangent.set_editor_property('transform_type', unreal.MaterialVectorCoordTransform.TRANSFORM_TANGENT)
        if not library.connect_material_expressions(camera, '', tangent, 'Input'):
            raise RuntimeError('Could not connect the glass camera vector')
        inputs = [('Dirt', dirty, ''), ('ViewTS', tangent, '')]
        if damage is not None:
            inputs.append(('Damage', damage, 'RGB'))
        damage_term = f'+ 0.6 * {source["damage_gain"]:.9g} * Damage.r' if damage is not None else ''
        opacity = custom(
            'Dirt coverage and grazing angle', inputs,
            f'''
float grazing = 1.0 - abs(normalize(ViewTS).z);
return min(0.94, saturate(0.015 + Dirt * (0.67 + 0.18 * grazing)
    + {source["bias"]:.9g} * 0.25 {damage_term}));
'''.strip(),
            unreal.CustomMaterialOutputType.CMOT_FLOAT1, -300, -230,
        )
        damage_color = f'+ {source["damage_gain"]:.9g} * Damage' if damage is not None else ''
        color = custom(
            'Glass and dirt colors', inputs,
            f'''
return lerp(float3(0.016, 0.019, 0.025), float3(0.065, 0.061, 0.055), Dirt) {damage_color};
'''.strip(),
            unreal.CustomMaterialOutputType.CMOT_FLOAT3, -300, -10,
        )
        outputs = [(opacity, unreal.MaterialProperty.MP_OPACITY),
                   (color, unreal.MaterialProperty.MP_EMISSIVE_COLOR)]
        if source.get('normal'):
            normal = sample('normal', -850, 565)
            material.set_editor_property('refraction_method', unreal.RefractionMode.RM_2D_OFFSET)
            guard = node(unreal.MaterialExpressionDepthFade, -590, 565)
            guard.set_editor_property('fade_distance_default', 8.0)
            offset = custom(
                'Dirt-scaled glass distortion',
                [('Wave', normal, 'RGB'), ('Dirt', dirty, ''), ('DepthGuard', guard, '')],
                'return Wave.xy * (0.0016 * Dirt * Dirt * DepthGuard);',
                unreal.CustomMaterialOutputType.CMOT_FLOAT2, -300, 240,
            )
            outputs.append((offset, unreal.MaterialProperty.MP_REFRACTION))
        for output, target in outputs:
            if not library.connect_material_property(output, '', target):
                raise RuntimeError(f'Could not connect glass output {target}')
        if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
            library.recompile_material(material)
        return material

    return place(folder, destination + '/SurfaceLayers', glasses, components, build)
