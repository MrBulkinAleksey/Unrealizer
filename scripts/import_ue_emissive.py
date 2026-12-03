"""Rebuild source HDR emission and, where authored, its blend coverage."""

import math
import re

import unreal


def _numbers(values, count):
    if len(values) != count or not all(type(v) in (float, int) and math.isfinite(v) for v in values):
        raise ValueError(f'Expected {count} finite material values')
    return ', '.join(format(v, '.9g') for v in values)


class _Shader:
    def __init__(self, samples, parameters):
        self.samples = samples
        self.parameters = parameters
        self.statements = []
        self.inputs = set()

    def emit(self, node):
        if node == 'vertex_color':
            self.inputs.update(('SourceVertexRGB', 'SourceVertexAlpha'))
            return 'float4(SourceVertexRGB, SourceVertexAlpha)'
        if node == 'time':
            self.inputs.add('SourceTime')
            return 'SourceTime.xxxx'
        kind, value = next(iter(node.items()))
        if kind == 'constant':
            return f'float4({_numbers(value, 4)})'
        if kind in ('sample', 'parameter'):
            limit = self.samples if kind == 'sample' else self.parameters
            if type(value) is not int or not 0 <= value < limit:
                raise ValueError(f'Invalid emissive {kind} index')
            pin = f'{kind.title()}{value}'
            self.inputs.add(pin)
            return pin
        if kind == 'swizzle':
            operand, channels = value
            if len(channels) != 4 or any(type(c) is not int or not 0 <= c < 4 for c in channels):
                raise ValueError('Invalid emissive channel mask')
            return f'({self.emit(operand)}).{"".join("rgba"[c] for c in channels)}'
        if kind == 'one_minus':
            return f'(1.0 - {self.emit(value)})'
        if kind == 'fresnel':
            self.inputs.update(('SourceNormal', 'SourceView'))
            exponent = _numbers([value], 1)
            return f'pow(1.0 - saturate(dot(normalize(SourceNormal), normalize(SourceView))), {exponent}).xxxx'
        if kind in ('add', 'subtract', 'multiply'):
            op = {'add': '+', 'subtract': '-', 'multiply': '*'}[kind]
            a, b = map(self.emit, value)
            return f'({a} {op} {b})'
        if kind == 'power':
            base, exponent = map(self.emit, value)
            return f'pow(max(abs({base}), 1.0e-8), {exponent})'
        if kind in ('mix', 'clamp'):
            a, b, c = map(self.emit, value)
            return f'{"lerp" if kind == "mix" else "clamp"}({a}, {b}, {c})'
        if kind == 'desaturate':
            operand, amount, luminance = value
            color = self.emit(operand)
            percent = self.emit(amount)
            name = f'Color{len(self.statements)}'
            self.statements.append(f'float4 {name} = {color};')
            return f'lerp({name}, dot({name}.rgb, float3({_numbers(luminance, 3)})).xxxx, ({percent}).x)'
        raise ValueError(f'Unsupported emissive operation {kind}')

    def coordinates(self, node):
        kind, value = next(iter(node.items()))
        if kind == 'affine':
            tiling, offset = value
            self.inputs.add('SourceUV')
            return f'(SourceUV * float2({_numbers(tiling, 2)}) + float2({_numbers(offset, 2)}))'
        parent = self.coordinates(value[0])
        time = self.emit('time' if value[-1] is None else value[-1])
        if kind == 'pan':
            return f'({parent} + ({time}).x * float2({_numbers(value[1], 2)}))'
        if kind == 'rotate':
            center = f'float2({_numbers(value[1], 2)})'
            speed = _numbers([value[2]], 1)
            index = len(self.statements)
            xy = f'Offset{index}'
            s, c = f'Sin{index}', f'Cos{index}'
            self.statements.extend([f'float2 {xy} = {parent} - {center};',
                                    f'float {s}, {c};',
                                    f'sincos(({time}).x * {speed}, {s}, {c});'])
            return f'(float2({c} * {xy}.x - {s} * {xy}.y, {s} * {xy}.x + {c} * {xy}.y) + {center})'
        raise ValueError(f'Unsupported emissive coordinates {kind}')

    def code(self, result):
        return '\n'.join([*self.statements, f'return {result};'])


def _animate_scalar(shader, curve):
    duration, delay, reverse, rate = _numbers(
        [curve['duration'], curve['start_delay'], curve['reverse_delay'], curve['play_rate']], 4).split(', ')
    keys = curve['keys']
    shader.inputs.update(('SourceTime', 'CurveDefault', 'CurveWeight'))
    shader.statements.extend([
        f'float Cycle = fmod(max(SourceTime, 0), {delay} + {reverse} + {duration} / {rate});',
        f'float Elapsed = Cycle - {delay};',
        f'float Forward = Elapsed < {reverse} ? Elapsed * {rate} : {duration} - (Elapsed - {reverse}) * {rate};',
        f'float TrackTime = clamp(Forward, 0.0, {duration});',
        f'float Value = {_numbers([keys[0]["value"]], 1)};',
    ])
    for left, right in zip(keys, keys[1:]):
        a, b, va, vb, ta, tb = _numbers(
            [left['time'], right['time'], left['value'], right['value'], left['leave'], right['arrive']], 6).split(', ')
        mode = left['mode']
        if mode not in ('linear', 'constant', 'cubic'):
            raise ValueError(f'Unsupported material curve interpolation {mode}')
        result = va if mode == 'constant' else f'lerp({va}, {vb}, U)'
        shader.statements.extend([
            f'if (TrackTime >= {a} && TrackTime < {b}) {{',
            f'  float U = (TrackTime - {a}) / ({b} - {a});',
        ])
        if mode == 'cubic':
            shader.statements.append('  float U2 = U * U, U3 = U2 * U;')
            result = (f'(2 * U3 - 3 * U2 + 1) * {va} + (U3 - 2 * U2 + U) * {ta} * ({b} - {a})'
                      f' + (-2 * U3 + 3 * U2) * {vb} + (U3 - U2) * {tb} * ({b} - {a})')
        shader.statements.append(f'  Value = {result}; }}')
    end, last = _numbers([keys[-1]['time'], keys[-1]['value']], 2).split(', ')
    shader.statements.append(f'if (TrackTime >= {end}) Value = {last};')
    return 'lerp(CurveDefault, Value, saturate(CurveWeight))'


def graph_outputs(tools, folder, destination, slot, source, material, import_texture, *,
                  uv=None, cutoff=None, offset_y=0):
    library = unreal.MaterialEditingLibrary

    def node(cls, x, y):
        return library.create_material_expression(material, cls, x, y + offset_y)

    def connect(origin, output, target, pin):
        if not library.connect_material_expressions(origin, output, target, pin):
            raise RuntimeError(f'Could not connect emissive input {pin} in {material.get_name()}')

    bindings = {}
    parameters = source['parameters']
    for i, parameter in enumerate(parameters):
        value = parameter['value']
        _numbers(value, 4)
        vector = parameter['vector']
        cls = unreal.MaterialExpressionVectorParameter if vector else unreal.MaterialExpressionScalarParameter
        expr = node(cls, -580, 230 * len(source['samples']) + 130 * i)
        expr.set_editor_property('parameter_name', parameter['name'])
        expr.set_editor_property('default_value', unreal.LinearColor(*value) if vector else value[0])
        bindings[f'Parameter{i}'] = (expr, 'RGBA' if vector else '')

    def custom(shader, result, components, desc, x, y):
        if 'SourceUV' in shader.inputs and 'SourceUV' not in bindings:
            bindings['SourceUV'] = (uv if uv is not None else
                                    node(unreal.MaterialExpressionTextureCoordinate, -1420, 0), '')
        factories = (('SourceTime', unreal.MaterialExpressionTime),
                     ('SourceView', unreal.MaterialExpressionCameraVectorWS),
                     ('SourceNormal', unreal.MaterialExpressionPixelNormalWS))
        for pin, cls in factories:
            if pin in shader.inputs and pin not in bindings:
                bindings[pin] = (node(cls, -1420, -180 * len(bindings)), '')
        if 'SourceVertexRGB' in shader.inputs and 'SourceVertexRGB' not in bindings:
            vtx = node(unreal.MaterialExpressionVertexColor, -1420, -150)
            bindings.update(SourceVertexRGB=(vtx, ''), SourceVertexAlpha=(vtx, 'A'))
        program = node(unreal.MaterialExpressionCustom, x, y)
        program.set_editor_properties({
            'description': desc,
            'output_type': getattr(unreal.CustomMaterialOutputType, f'CMOT_FLOAT{components}'),
            'code': shader.code(result),
        })
        names = sorted(shader.inputs)
        pins = []
        for name in names:
            pin = unreal.CustomInput()
            pin.set_editor_property('input_name', name)
            pins.append(pin)
        program.set_editor_property('inputs', pins)
        for name in names:
            expr, output = bindings[name]
            connect(expr, output, program, name)
        return program

    addresses = {'wrap': unreal.TextureAddress.TA_WRAP, 'clamp': unreal.TextureAddress.TA_CLAMP,
                 'mirror': unreal.TextureAddress.TA_MIRROR}
    samples = source['samples']
    for i, parameter in enumerate(parameters):
        if curve := parameter.get('curve'):
            key = f'Parameter{i}'
            y = 230 * len(samples) + 130 * i
            weight = node(unreal.MaterialExpressionScalarParameter, -580, y + 90)
            weight.set_editor_properties({'parameter_name': 'Animate ' + parameter['name'], 'default_value': 1.0})
            bindings['CurveDefault'] = bindings[key]
            bindings['CurveWeight'] = (weight, '')
            shader = _Shader(0, 0)
            node_value = custom(shader, _animate_scalar(shader, curve), 1, 'Source UE3 scalar track', -320, y)
            bindings[key] = (node_value, '')
    for i, sample in enumerate(samples):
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
        cls = unreal.MaterialExpressionTextureSampleParameter2D if parameter else unreal.MaterialExpressionTextureSample
        image = node(cls, -480, y)
        image.set_editor_properties({
            'texture': texture,
            'sampler_type': unreal.MaterialSamplerType.SAMPLERTYPE_COLOR if sample['srgb']
                            else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR,
        })
        if parameter:
            image.set_editor_property('parameter_name', parameter)
        coordinates = sample.get('coordinates')
        tiling, offset = sample['tiling'], sample['offset']
        if coordinates is not None or uv is not None or tiling != [1, 1] or offset != [0, 0]:
            shader = _Shader(0, len(parameters))
            coord = shader.coordinates(coordinates or {'affine': [tiling, offset]})
            xy = custom(shader, coord, 2, 'Source UE3 texture coordinates', -1030, y)
            connect(xy, '', image, 'Coordinates')
        bindings[f'Sample{i}'] = (image, 'RGBA')

    shader = _Shader(len(samples), len(parameters))
    color = f'({shader.emit(source["expression"])}).rgb'
    opacity = source.get('opacity')
    if opacity is None:
        return custom(shader, color, 3, 'Source UE3 HDR emissive color', -90, 0), None
    alpha = f'saturate(({shader.emit(opacity)}).x)'
    if cutoff is not None:
        alpha = f'step({_numbers([cutoff], 1)}, {alpha})'
    program = custom(shader, f'float4({color}, {alpha})', 4, 'Source UE3 HDR emissive color and coverage', -90, 0)
    emissive = node(unreal.MaterialExpressionComponentMask, 140, 0)
    coverage = node(unreal.MaterialExpressionComponentMask, 140, 150)
    emissive.set_editor_properties({'r': True, 'g': True, 'b': True, 'a': False})
    coverage.set_editor_properties({'r': False, 'g': False, 'b': False, 'a': True})
    connect(program, '', emissive, 'Input')
    connect(program, '', coverage, 'Input')
    return emissive, coverage


def import_emissive(folder, destination, layers, components, place, import_texture, *, decals=()):
    profiles = {slot: layer for slot, layer in layers.items()
                if layer['kind'] == 'emissive' and layer.get('unlit', True) and slot not in decals}

    def build(tools, folder, destination, slot, source):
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
        material.set_editor_properties({
            'shading_model': unreal.MaterialShadingModel.MSM_UNLIT,
            'blend_mode': unreal.BlendMode.BLEND_ADDITIVE if source.get('opacity') is not None
                          else unreal.BlendMode.BLEND_OPAQUE,
            'two_sided': source['two_sided'],
        })
        emission, coverage = graph_outputs(tools, folder, destination, slot, source, material, import_texture)
        if coverage is not None and not library.connect_material_property(coverage, '', unreal.MaterialProperty.MP_OPACITY):
            raise RuntimeError(f'Could not connect the additive coverage in {path}')
        if not library.connect_material_property(emission, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
            raise RuntimeError(f'Could not connect the emissive color in {path}')
        if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
            library.recompile_material(material)
        return material

    return place(folder, destination + '/SurfaceLayers', profiles, components, build)


def import_lit_emissive(destination, layers, components, build_emission):
    """Keep the original PBR parent and instance overrides on unbaked meshes."""
    profiles = {slot for slot, profile in layers.items()
                if profile['kind'] == 'emissive' and profile.get('unlit') is False}
    if not profiles:
        return 0
    library = unreal.MaterialEditingLibrary
    assets = unreal.EditorAssetLibrary
    destination += '/SurfaceLayers'
    replacements = {}
    placed = 0
    for component in components.values():
        for mesh_slot in range(component.get_num_materials()):
            original = component.get_material(mesh_slot)
            if not isinstance(original, unreal.MaterialInstanceConstant):
                continue
            data = original.get_editor_property('asset_import_data')
            uid = data.get_editor_property('node_unique_id') if isinstance(data, unreal.InterchangeAssetImportData) else ''
            match = re.search(r'_material_(\d+)$', uid or '')
            slot = match.group(1) if match else None
            if slot not in profiles:
                continue
            if original not in replacements:
                chain = [original]
                parent = original.get_editor_property('parent')
                while isinstance(parent, unreal.MaterialInstanceConstant):
                    chain.append(parent)
                    parent = parent.get_editor_property('parent')
                if not isinstance(parent, unreal.Material):
                    raise RuntimeError(f'Invalid imported material parent for {original.get_name()}')
                path = f'{destination}/M_UE3_LitEmissive_{slot}'
                material = unreal.load_asset(path) if assets.does_asset_exist(path) else assets.duplicate_loaded_asset(parent, path)
                if material is None:
                    raise RuntimeError(f'Could not copy the source surface for UE3 emission slot {slot}')
                glow, _ = build_emission(slot, material, destination, offset_y=1260)
                if not library.connect_material_property(glow, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
                    raise RuntimeError(f'Could not connect lit emission for {path}')
                if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
                    library.recompile_material(material)
                replacement = material
                for depth, original_instance in reversed(list(enumerate(chain))):
                    instance_path = f'{destination}/MI_UE3_LitEmissive_{slot}_{depth}'
                    instance = (unreal.load_asset(instance_path) if assets.does_asset_exist(instance_path)
                                else assets.duplicate_loaded_asset(original_instance, instance_path))
                    if instance is None:
                        raise RuntimeError(f'Could not copy the material instance for {path}')
                    library.set_material_instance_parent(instance, replacement)
                    library.update_material_instance(instance)
                    replacement = instance
                replacements[original] = replacement
            replacement = replacements[original]
            if replacement != original:
                component.set_material(mesh_slot, replacement)
                placed += 1
    return placed
