"""Restore unlit UE3 graphs without clamping their emissive output."""

import math

import unreal


def _numbers(values, count):
    if len(values) != count or not all(type(v) in (float, int) and math.isfinite(v) for v in values):
        raise ValueError(f'Expected {count} finite material values')
    return ', '.join(format(v, '.9g') for v in values)


def _shader(expression, samples, parameters, opacity=None, uses_vertex_color=False):
    """Emit only operations and numeric operands from the exported graph."""
    statements = []

    def emit(node):
        if node == 'vertex_color' and uses_vertex_color:
            return 'float4(SourceVertexRGB, SourceVertexAlpha)'
        kind, value = next(iter(node.items()))
        if kind == 'constant':
            return f'float4({_numbers(value, 4)})'
        if kind in ('sample', 'parameter'):
            limit = samples if kind == 'sample' else parameters
            if type(value) is not int or not 0 <= value < limit:
                raise ValueError(f'Invalid emissive {kind} index')
            return f'{kind.title()}{value}'
        if kind == 'swizzle':
            operand, channels = value
            if len(channels) != 4 or any(type(c) is not int or not 0 <= c < 4 for c in channels):
                raise ValueError('Invalid emissive channel mask')
            return f'({emit(operand)}).{"".join("rgba"[c] for c in channels)}'
        if kind in ('add', 'subtract', 'multiply'):
            op = {'add': '+', 'subtract': '-', 'multiply': '*'}[kind]
            a, b = map(emit, value)
            return f'({a} {op} {b})'
        if kind in ('mix', 'clamp'):
            a, b, c = map(emit, value)
            return f'{"lerp" if kind == "mix" else "clamp"}({a}, {b}, {c})'
        if kind == 'desaturate':
            operand, amount, luminance = value
            color = emit(operand)
            percent = emit(amount)
            name = f'Color{len(statements)}'
            statements.append(f'float4 {name} = {color};')
            return f'lerp({name}, dot({name}.rgb, float3({_numbers(luminance, 3)})).xxxx, ({percent}).x)'
        raise ValueError(f'Unsupported emissive operation {kind}')

    result = emit(expression)
    color = f'({result}).rgb'
    if opacity is not None:
        color = f'float4({color}, ({emit(opacity)}).x)'
    return '\n'.join([*statements, f'return {color};'])


def import_emissive(folder, destination, layers, components, place, import_texture):
    profiles = {slot: layer for slot, layer in layers.items() if layer['kind'] == 'emissive'}

    def build(tools, folder, destination, slot, source):
        opacity = source.get('opacity')
        additive = opacity is not None
        uses_vertex_color = source.get('uses_vertex_color', False)
        code = _shader(source['expression'], len(source['samples']), len(source['parameters']),
                       opacity, uses_vertex_color)
        name = f'M_UE3_Emissive_{slot}'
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
        material.set_editor_property('blend_mode', unreal.BlendMode.BLEND_ADDITIVE if additive
                                     else unreal.BlendMode.BLEND_OPAQUE)
        material.set_editor_property('two_sided', source['two_sided'])

        def node(cls, x, y):
            return library.create_material_expression(material, cls, x, y)

        def connect(origin, output, target, pin):
            if not library.connect_material_expressions(origin, output, target, pin):
                raise RuntimeError(f'Could not connect emissive input {pin} in {path}')

        addresses = {'wrap': unreal.TextureAddress.TA_WRAP, 'clamp': unreal.TextureAddress.TA_CLAMP,
                     'mirror': unreal.TextureAddress.TA_MIRROR}
        inputs = []
        for i, sample in enumerate(source['samples']):
            filename = f'layer_{slot}_emissive_{i}.png'
            address = sample['address']
            if (sample['file'] != filename or type(sample['srgb']) is not bool
                    or len(address) != 2 or any(axis not in addresses for axis in address)):
                raise ValueError(f'Invalid emissive texture for {slot}')
            texture = import_texture(tools, folder / 'surface_layers' / filename, destination, sample['srgb'])
            texture.set_editor_property('address_x', addresses[address[0]])
            texture.set_editor_property('address_y', addresses[address[1]])
            y = i * 230
            parameter = sample.get('parameter')
            cls = (unreal.MaterialExpressionTextureSampleParameter2D if parameter
                   else unreal.MaterialExpressionTextureSample)
            image = node(cls, -480, y)
            image.set_editor_property('texture', texture)
            image.set_editor_property('sampler_type', unreal.MaterialSamplerType.SAMPLERTYPE_COLOR
                                      if sample['srgb'] else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR)
            if parameter:
                image.set_editor_property('parameter_name', parameter)
            tiling, offset = sample['tiling'], sample['offset']
            _numbers(tiling, 2)
            _numbers(offset, 2)
            if tiling != [1, 1] or offset != [0, 0]:
                coordinates = node(unreal.MaterialExpressionTextureCoordinate, -1120, y)
                coordinates.set_editor_property('u_tiling', tiling[0])
                coordinates.set_editor_property('v_tiling', tiling[1])
                if offset != [0, 0]:
                    bias = node(unreal.MaterialExpressionConstant2Vector, -1120, y + 100)
                    bias.set_editor_property('r', offset[0])
                    bias.set_editor_property('g', offset[1])
                    added = node(unreal.MaterialExpressionAdd, -820, y)
                    connect(coordinates, '', added, 'A')
                    connect(bias, '', added, 'B')
                    coordinates = added
                connect(coordinates, '', image, 'Coordinates')
            inputs.append((f'Sample{i}', image, 'RGBA'))

        for i, parameter in enumerate(source['parameters']):
            value = parameter['value']
            _numbers(value, 4)
            cls = (unreal.MaterialExpressionVectorParameter if parameter['vector']
                   else unreal.MaterialExpressionScalarParameter)
            expr = node(cls, -480, 230 * len(source['samples']) + 130 * i)
            expr.set_editor_property('parameter_name', parameter['name'])
            expr.set_editor_property('default_value', unreal.LinearColor(*value) if parameter['vector'] else value[0])
            inputs.append((f'Parameter{i}', expr, 'RGBA' if parameter['vector'] else ''))

        if uses_vertex_color:
            expr = node(unreal.MaterialExpressionVertexColor, -480, -150)
            inputs.extend([('SourceVertexRGB', expr, ''), ('SourceVertexAlpha', expr, 'A')])

        program = node(unreal.MaterialExpressionCustom, -90, 0)
        program.set_editor_property('description', 'Source UE3 HDR emissive color')
        program.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT4
                                     if additive else unreal.CustomMaterialOutputType.CMOT_FLOAT3)
        program.set_editor_property('code', code)
        pins = []
        for name, _, _ in inputs:
            pin = unreal.CustomInput()
            pin.set_editor_property('input_name', name)
            pins.append(pin)
        program.set_editor_property('inputs', pins)
        for name, expression, output in inputs:
            connect(expression, output, program, name)
        emissive = program
        if additive:
            emissive = node(unreal.MaterialExpressionComponentMask, 140, 0)
            coverage = node(unreal.MaterialExpressionComponentMask, 140, 150)
            emissive.set_editor_properties({'r': True, 'g': True, 'b': True, 'a': False})
            coverage.set_editor_properties({'r': False, 'g': False, 'b': False, 'a': True})
            connect(program, '', emissive, 'Input')
            connect(program, '', coverage, 'Input')
            if not library.connect_material_property(coverage, '', unreal.MaterialProperty.MP_OPACITY):
                raise RuntimeError(f'Could not connect the additive coverage in {path}')
        if not library.connect_material_property(emissive, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
            raise RuntimeError(f'Could not connect the emissive color in {path}')
        if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
            library.recompile_material(material)
        return material

    return place(folder, destination + '/SurfaceLayers', profiles, components, build)
