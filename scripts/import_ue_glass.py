"""Restore source-masked translucent window materials on their imported mesh slots."""

import math

import unreal


def import_glass(folder, destination, layers, components, place, import_texture):
    glasses = {slot: layer for slot, layer in layers.items() if layer['kind'] == 'glass'}

    def build(tools, folder, destination, slot, source):
        channel = source['channel']
        gain = source['gain']
        bias = source['bias']
        stain_gain = source.get('stain_gain')
        if (type(channel) is not int or not 0 <= channel < 4
                or not math.isfinite(bias) or not math.isfinite(source['damage_gain'])
                or (gain is not None and not math.isfinite(gain))
                or (stain_gain is not None and not math.isfinite(stain_gain))):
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

        def ramp(value):
            return f'lerp(SourceMask[{channel}], {value:.9g}, SourceMask[{channel}])'

        mask = sample('mask', -850, -280)
        mask_input = ('SourceMask', mask, 'RGBA')
        curve = ramp(gain) if gain is not None else '0.0'
        opacity = custom(
            'UE3 stained-glass opacity', [mask_input],
            f'return saturate({curve} + {bias:.9g});',
            unreal.CustomMaterialOutputType.CMOT_FLOAT1, -320, -240,
        )
        color_inputs = [mask_input]
        stain = (f'SourceMask.rgb * {stain_gain:.9g}' if stain_gain is not None
                 else 'lerp(float3(0.016, 0.019, 0.025), float3(0.065, 0.061, 0.055), '
                      f'saturate({curve}))')
        if source.get('damage'):
            damage = sample('damage', -850, 0)
            color_inputs.append(('Damage', damage, 'RGB'))
            stain += f' + {source["damage_gain"]:.9g} * Damage'
        color = custom(
            'UE3 emissive dirt and damage', color_inputs, f'return {stain};',
            unreal.CustomMaterialOutputType.CMOT_FLOAT3, -320, -10,
        )

        distortion = source.get('distortion', {'kind': 'dirt_ramp', 'gain': gain})
        if distortion['kind'] == 'dirt_ramp' and math.isfinite(distortion['gain']):
            offset_inputs = [mask_input]
            offset_value = ramp(distortion['gain'])
        elif (distortion['kind'] == 'normal_channel' and type(distortion['channel']) is int
              and 0 <= distortion['channel'] < 3):
            normal = sample('normal', -850, 380)
            offset_inputs = [('NormalMap', normal, 'RGB')]
            offset_value = f'NormalMap[{distortion["channel"]}]'
        else:
            raise ValueError(f'Invalid UE3 glass distortion for {slot}')
        material.set_editor_property('refraction_method', unreal.RefractionMode.RM_2D_OFFSET)
        offset = custom(
            'UE3 screen-space distortion', offset_inputs,
            f"""
float sourceOffset = clamp({offset_value}, -63.75, 63.75) / 255.0;
// Undo the 2D refraction pass's resolution and horizontal FOV scaling.
// Both UE3 and UE5 flip Y as they apply their signed offsets.
float projectionScale = 0.00023 * ResolvedView.ViewSizeAndInvSize.x * abs(ResolvedView.ViewToClip[0][0]);
return sourceOffset.xx / max(projectionScale, 0.001);
""".strip(),
            unreal.CustomMaterialOutputType.CMOT_FLOAT2, -320, 240,
        )
        outputs = [(opacity, unreal.MaterialProperty.MP_OPACITY),
                   (color, unreal.MaterialProperty.MP_EMISSIVE_COLOR),
                   (offset, unreal.MaterialProperty.MP_REFRACTION)]
        for output, target in outputs:
            if not library.connect_material_property(output, '', target):
                raise RuntimeError(f'Could not connect glass output {target}')
        if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
            library.recompile_material(material)
        return material

    return place(folder, destination + '/SurfaceLayers', glasses, components, build)
