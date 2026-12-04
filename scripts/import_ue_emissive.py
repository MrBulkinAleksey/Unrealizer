"""Rebuild source HDR emission and, where authored, its blend coverage."""

import math
from pathlib import Path
import re
import runpy

import unreal

_NATIVE_CHANNELS = ('diffuse', 'normal', 'specular', 'specular_power', 'opacity', 'opacity_mask')


def _numbers(values, count):
    if len(values) != count or not all(type(v) in (float, int) and math.isfinite(v) for v in values):
        raise ValueError(f'Expected {count} finite material values')
    return ', '.join(format(v, '.9g') for v in values)


def validate_emissive_scale(value):
    if type(value) not in (int, float) or not math.isfinite(value) or value < 0:
        raise ValueError(f'Expected a finite nonnegative emissive scale, got {value!r}')
    return value


def _scale_emission(material, emission, scale, output_name=''):
    scale = validate_emissive_scale(scale)
    if (isinstance(emission, unreal.MaterialExpressionMultiply)
            and emission.get_editor_property('desc') == 'Unrealizer Emissive Scale'):
        emission.set_editor_property('const_b', scale)
        return emission
    if scale == 1.0:
        return emission
    library = unreal.MaterialEditingLibrary
    multiplier = library.create_material_expression(material, unreal.MaterialExpressionMultiply, 350, 0)
    multiplier.set_editor_properties({'const_b': scale, 'desc': 'Unrealizer Emissive Scale'})
    if not library.connect_material_expressions(emission, output_name, multiplier, 'A'):
        raise RuntimeError(f'Could not scale emissive output in {material.get_name()}')
    return multiplier


def apply_emissive_scale(material, scale):
    """Update an imported material's emission without rebuilding its source graph."""
    library = unreal.MaterialEditingLibrary
    prop = unreal.MaterialProperty.MP_EMISSIVE_COLOR
    emission = library.get_material_property_input_node(material, prop)
    if emission is None:
        raise ValueError(f'{material.get_name()} has no connected emissive output')
    output_name = library.get_material_property_input_node_output_name(material, prop)
    output = _scale_emission(material, emission, scale, output_name)
    if output != emission and not library.connect_material_property(output, '', prop):
        raise RuntimeError(f'Could not reconnect emissive output in {material.get_name()}')


class _Shader:
    def __init__(self, samples, parameters, world_scale=1.0, native=None, signed_samples=()):
        self.samples = samples
        self.parameters = parameters
        self.statements = []
        self.inputs = set()
        self.world_scale = world_scale
        self.native = native
        self.signed_samples = signed_samples

    def bind_native(self, kind, value):
        pin = self.native(kind, value)
        self.inputs.add(pin)
        return pin

    def emit(self, node):
        if node == 'vertex_color':
            self.inputs.update(('SourceVertexRGB', 'SourceVertexAlpha'))
            return 'float4(SourceVertexRGB, SourceVertexAlpha)'
        if node == 'particle_color':
            self.inputs.update(('ParticleRGB', 'ParticleAlpha'))
            return 'float4(ParticleRGB, ParticleAlpha)'
        if node in ('time', 'real_time'):
            pin = 'SourceRealTime' if node == 'real_time' else 'SourceTime'
            self.inputs.add(pin)
            return f'{pin}.xxxx'
        if node == 'light_vector':
            return f'float4({self.bind_native(node, None)}, 0)'
        if node == 'tangent_view':
            self.inputs.add('SourceTangentView')
            return 'float4(SourceTangentView, 0)'
        if node == 'reflection':
            self.inputs.add('SourceReflection')
            return 'float4(SourceReflection, 0)'
        if node == 'screen_position':
            self.inputs.update(('SourceScreenUV', 'SourcePixelDepth'))
            return f'float4(SourceScreenUV, SourcePixelDepth / {_numbers([self.world_scale], 1)}, 1)'
        if node == 'pixel_depth':
            self.inputs.add('SourcePixelDepth')
            return f'(SourcePixelDepth / {_numbers([self.world_scale], 1)}).xxxx'
        kind, value = next(iter(node.items()))
        if kind == 'constant':
            return f'float4({_numbers(value, 4)})'
        if kind == 'vector':
            return f'float4({_numbers(value[0], 4)})'
        if kind == 'append':
            a, na, b, nb = value
            channels = 'xyzw'
            args = [f'({self.emit(a)}).{channels[:na]}', f'({self.emit(b)}).{channels[:nb]}']
            args += ['0.0'] * (4 - na - nb)
            return f'float4({", ".join(args)})'
        if kind in ('texture_coordinates', 'unmirrored_coordinates'):
            coordinate = 'channel' if kind == 'texture_coordinates' else 'unmirrored'
            return f'float4({self.coordinates({coordinate: value})}, 0, 0)'
        if kind == 'lens_flare':
            return f'{self.bind_native(kind, value)}.xxxx'
        if kind == 'scene_color':
            return f'float4({self.bind_native(kind, value)}, 1)'
        if kind == 'scene_depth':
            coords, normalized = value
            depth = self.bind_native(kind, coords)
            if normalized:
                # The destination may have an infinite far plane. Convert from
                # linear depth through the active projection for a 0..1 depth.
                return f'(1.0 - ConvertToDeviceZ({depth})).xxxx'
            return f'({depth} / {_numbers([self.world_scale], 1)}).xxxx'
        if kind == 'transform':
            return f'float4({self.bind_native(kind, value)}, 0)'
        if kind == 'unproject':
            clip = self.emit(value)
            name = f'WorldPosition{len(self.statements)}'
            self.statements.extend([
                f'float4 {name} = mul(float4(({clip}).xy, 1.0 - ({clip}).z, 1.0), ResolvedView.ClipToRelativeWorld);',
                f'{name}.xyz = {name}.xyz / {name}.w + ResolvedView.ViewOriginHigh;',
            ])
            return f'float4({name}.xyz / {_numbers([self.world_scale], 1)}, 1)'
        if kind in ('sample', 'parameter'):
            limit = self.samples if kind == 'sample' else self.parameters
            if type(value) is not int or not 0 <= value < limit:
                raise ValueError(f'Invalid emissive {kind} index')
            pin = f'{kind.title()}{value}'
            self.inputs.add(pin)
            if kind == 'sample' and value in self.signed_samples:
                return f'float4({pin}.rgb * 2.0 - 1.0, {pin}.a)'
            return pin
        if kind == 'swizzle':
            operand, channels = value
            if len(channels) != 4 or any(type(c) is not int or not 0 <= c < 4 for c in channels):
                raise ValueError('Invalid emissive channel mask')
            return f'({self.emit(operand)}).{"".join("rgba"[c] for c in channels)}'
        if kind == 'one_minus':
            return f'(1.0 - {self.emit(value)})'
        if kind in ('sine', 'cosine'):
            operand, period = value
            angle = self.emit(operand)
            if period > 0.0:
                angle = f'({angle} * {_numbers([math.tau / period], 1)})'
            function = 'sin' if kind == 'sine' else 'cos'
            return f'{function}({angle})'
        if kind == 'fresnel':
            exponent, normal = value if isinstance(value, list) else (value, None)
            exponent = _numbers([exponent], 1)
            if normal is None:
                self.inputs.update(('SourceNormal', 'SourceView'))
                return f'pow(1.0 - saturate(dot(normalize(SourceNormal), normalize(SourceView))), {exponent}).xxxx'
            self.inputs.add('SourceTangentView')
            vector = self.emit(normal)
            return f'pow(1.0 - saturate(dot(normalize(({vector}).xyz), normalize(SourceTangentView))), {exponent}).xxxx'
        if kind in ('abs', 'ceil', 'floor', 'sqrt'):
            return f'{kind}({self.emit(value)})'
        if kind == 'normalize':
            operand, width = value
            vector = self.emit(operand)
            channels = 'xyzw'[:width]
            padding = ''.join(', 0' for _ in range(4 - width))
            return f'float4(normalize(({vector}).{channels}){padding})'
        if kind in ('add', 'subtract', 'multiply', 'divide'):
            op = {'add': '+', 'subtract': '-', 'multiply': '*', 'divide': '/'}[kind]
            a, b = map(self.emit, value)
            return f'({a} {op} {b})'
        if kind == 'power':
            base, exponent = map(self.emit, value)
            return f'pow(max(abs({base}), 1.0e-8), {exponent})'
        if kind == 'dot':
            a, b = map(self.emit, value)
            return f'dot(({a}).xyz, ({b}).xyz).xxxx'
        if kind == 'depth_biased_alpha':
            alpha, bias, scale = value
            self.inputs.update(('SourceSceneDepth', 'SourcePixelDepth'))
            distance = _numbers([scale * self.world_scale], 1)
            return (f'({self.emit(alpha)} * saturate((SourceSceneDepth - SourcePixelDepth) / '
                    f'max((1.0 - ({self.emit(bias)}).x) * {distance}, 1.0e-4)))')
        if kind == 'depth_biased_blend':
            rgb, alpha, bias, scale, normalized = value
            self.inputs.update(('SourceSceneDepth', 'SourcePixelDepth'))
            background = self.bind_native('scene_color', None)
            source, opacity, amount = (self.emit(operand) for operand in (rgb, alpha, bias))
            delta = '(SourceSceneDepth - SourcePixelDepth)'
            if normalized:
                delta = '(ConvertToDeviceZ(SourcePixelDepth) - ConvertToDeviceZ(SourceSceneDepth))'
            distance = _numbers([scale * (1 if normalized else self.world_scale)], 1)
            weight = f'saturate({delta} / max((1.0 - ({amount}).x) * {distance}, 1.0e-4))'
            return f'lerp(float4({background}, 1), float4(({source}).rgb, ({opacity}).x), {weight})'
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
        if kind == 'channel':
            channel, tiling = value
            if type(channel) is not int or not 0 <= channel <= 7:
                raise ValueError(f'Unsupported texture coordinate channel {channel}')
            pin = f'SourceUV{channel}' if channel else 'SourceUV'
            self.inputs.add(pin)
            return f'({pin} * float2({_numbers(tiling, 2)}))'
        if kind == 'unmirrored':
            return self.bind_native(kind, value)
        if kind == 'vector':
            return self.emit(value)
        if kind == 'from_vector':
            return f'({self.emit(value)}).xy'
        if kind in ('add', 'subtract'):
            op = '+' if kind == 'add' else '-'
            return f'({self.coordinates(value[0])} {op} ({self.emit(value[1])}).xy)'
        if kind == 'scale':
            return f'({self.coordinates(value[0])} * ({self.emit(value[1])}).x)'
        if kind == 'bump_offset':
            parent, height, ratio, plane = value
            self.inputs.add('SourceTangentView')
            return (f'({self.coordinates(parent)} + SourceTangentView.xy * '
                    f'(({self.emit(height)}).x - ({_numbers([plane], 1)})) * {_numbers([ratio], 1)})')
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
                  texture_paths=(),
                  uv=None, cutoff=None, offset_y=0, world_scale=1.0, light_direction=None, flare_inputs=None):
    library = unreal.MaterialEditingLibrary

    def node(cls, x, y):
        return library.create_material_expression(material, cls, x, y + offset_y)

    def connect(origin, output, target, pin):
        if not library.connect_material_expressions(origin, output, target, pin):
            raise RuntimeError(f'Could not connect emissive input {pin} in {material.get_name()}')

    bindings = {}
    parameters = source['parameters']
    samples = source['samples']
    signed_samples = {i for i, sample in enumerate(samples) if sample.get('signed_rgb')}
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
        for pin in sorted(shader.inputs):
            if pin.startswith('SourceUV') and pin != 'SourceUV' and pin not in bindings:
                coord = node(unreal.MaterialExpressionTextureCoordinate, -1420, -180 * len(bindings))
                coord.set_editor_property('coordinate_index', int(pin.removeprefix('SourceUV')))
                bindings[pin] = (coord, '')
        if 'SourceRealTime' in shader.inputs and 'SourceRealTime' not in bindings:
            real_time = node(unreal.MaterialExpressionTime, -1420, -180 * len(bindings))
            real_time.set_editor_property('ignore_pause', True)
            bindings['SourceRealTime'] = (real_time, '')
        factories = (('SourceTime', unreal.MaterialExpressionTime),
                     ('SourceView', unreal.MaterialExpressionCameraVectorWS),
                     ('SourceNormal', unreal.MaterialExpressionPixelNormalWS),
                     ('SourceReflection', unreal.MaterialExpressionReflectionVectorWS),
                     ('SourceSceneDepth', unreal.MaterialExpressionSceneDepth),
                     ('SourcePixelDepth', unreal.MaterialExpressionPixelDepth),
                     ('SourceScreenUV', unreal.MaterialExpressionScreenPosition))
        for pin, cls in factories:
            if pin in shader.inputs and pin not in bindings:
                bindings[pin] = (node(cls, -1420, -180 * len(bindings)), '')
        if 'SourceScreenUV' in shader.inputs:
            bindings['SourceScreenUV'] = (bindings['SourceScreenUV'][0], 'ViewportUV')
        if 'SourceTangentView' in shader.inputs and 'SourceTangentView' not in bindings:
            view = node(unreal.MaterialExpressionCameraVectorWS, -1580, -180 * len(bindings))
            tangent = node(unreal.MaterialExpressionTransform, -1420, -180 * len(bindings))
            tangent.set_editor_properties({
                'transform_source_type': unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_WORLD,
                'transform_type': unreal.MaterialVectorCoordTransform.TRANSFORM_TANGENT,
            })
            connect(view, '', tangent, 'Input')
            bindings['SourceTangentView'] = (tangent, '')
        if 'SourceVertexRGB' in shader.inputs and 'SourceVertexRGB' not in bindings:
            vtx = node(unreal.MaterialExpressionVertexColor, -1420, -150)
            bindings.update(SourceVertexRGB=(vtx, ''), SourceVertexAlpha=(vtx, 'A'))
        if 'ParticleRGB' in shader.inputs and 'ParticleRGB' not in bindings:
            particle = node(unreal.MaterialExpressionParticleColor, -1420, -180 * len(bindings))
            bindings.update(ParticleRGB=(particle, ''), ParticleAlpha=(particle, 'A'))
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

    native_bindings = {}

    def make_shader():
        return _Shader(len(samples), len(parameters), world_scale, bind_native, signed_samples)

    def bind_native(kind, value):
        key = (kind, repr(value))
        if key in native_bindings:
            return native_bindings[key]
        if kind == 'transform':
            operand, space = value
            if space not in ('WORLD', 'VIEW', 'LOCAL'):
                raise ValueError(f'Unsupported UE3 vector transform destination {space}')
            xform = node(unreal.MaterialExpressionTransform, -1450, -170 * len(bindings))
            xform.set_editor_properties({
                'transform_source_type': unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_TANGENT,
                'transform_type': getattr(unreal.MaterialVectorCoordTransform, f'TRANSFORM_{space}'),
            })
            shader = make_shader()
            xyz = f'({shader.emit(operand)}).xyz'
            vector = custom(shader, xyz, 3, 'Source UE3 transform operand', -1720, -170 * len(bindings))
            connect(vector, '', xform, 'Input')
            expr, output = xform, ''
        elif kind == 'unmirrored':
            channel, tiling, unmirror = value
            expr = node(unreal.MaterialExpressionTextureCoordinate, -1400, -170 * len(bindings))
            expr.set_editor_properties({
                'coordinate_index': channel, 'u_tiling': tiling[0], 'v_tiling': tiling[1],
                'un_mirror_u': unmirror[0], 'un_mirror_v': unmirror[1],
            })
            output = ''
        elif kind == 'light_vector':
            direction = node(unreal.MaterialExpressionVectorParameter, -1600, -170 * len(bindings))
            direction.set_editor_properties({
                'parameter_name': 'UE3 Light Direction',
                'default_value': unreal.LinearColor(*(light_direction or (0.0, 0.0, 0.0)), 1.0),
            })
            expr = node(unreal.MaterialExpressionTransform, -1400, -170 * len(bindings))
            expr.set_editor_properties({
                'transform_source_type': unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_WORLD,
                'transform_type': unreal.MaterialVectorCoordTransform.TRANSFORM_TANGENT,
            })
            connect(direction, '', expr, 'Input')
            output = ''
        elif kind == 'lens_flare' and flare_inputs is not None:
            expr, output = flare_inputs[value], ''
        elif kind == 'lens_flare':
            label, default = {
                'intensity': ('Intensity', 1.0),
                'occlusion': ('Occlusion', 1.0),
                'radial_distance': ('Radial Distance', 0.0),
            }[value]
            expr = node(unreal.MaterialExpressionScalarParameter, -1400, -170 * len(bindings))
            expr.set_editor_properties({
                'parameter_name': 'UE3 Lens Flare ' + label, 'default_value': default,
            })
            output = ''
        elif kind in ('scene_color', 'scene_depth'):
            if (kind == 'scene_color'
                    and material.get_editor_property('material_domain') == unreal.MaterialDomain.MD_POST_PROCESS):
                expr = node(unreal.MaterialExpressionSceneTexture, -1400, -170 * len(bindings))
                expr.set_editor_property('scene_texture_id', unreal.SceneTextureId.PPI_POST_PROCESS_INPUT0)
                input_name, output = 'UVs', 'Color'
            else:
                cls = unreal.MaterialExpressionSceneDepth if kind == 'scene_depth' else unreal.MaterialExpressionSceneColor
                expr = node(cls, -1400, -170 * len(bindings))
                expr.set_editor_property('input_mode', unreal.MaterialSceneAttributeInputMode.COORDINATES)
                input_name, output = 'Coordinates', ''
            if value is not None:
                shader = make_shader()
                xy = f'({shader.emit(value)}).xy'
                coords = custom(shader, xy, 2, 'Source UE3 scene UV', -1720, -170 * len(bindings))
                connect(coords, '', expr, input_name)
        else:
            raise ValueError(f'Unknown native UE3 material node {kind}')
        pin = f'Native{len(native_bindings)}'
        bindings[pin] = (expr, output)
        native_bindings[key] = pin
        return pin

    addresses = {'wrap': unreal.TextureAddress.TA_WRAP, 'clamp': unreal.TextureAddress.TA_CLAMP,
                 'mirror': unreal.TextureAddress.TA_MIRROR}
    role = source['kind'] if source['kind'] in _NATIVE_CHANNELS else 'emissive'
    if any(sample.get('cube') for sample in samples):
        import_cube = runpy.run_path(str(Path(__file__).with_name('import_ue_glass.py')))['_import_cube']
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
        cube = sample.get('cube', False)
        path = texture_paths[i] if texture_paths else None
        filename = path.name if path else sample['file'] if cube else f'layer_{slot}_{role}_{i}.png'
        address = sample['address']
        if (sample['file'] != filename or type(sample['srgb']) is not bool
                or (cube and not re.fullmatch(r'layer_\d+_(?:reflection|(?:diffuse|normal|specular|specular_power|opacity|opacity_mask|emissive)_\d+)\.dds', filename))
                or len(address) != 2 or any(axis not in addresses for axis in address)):
            raise ValueError(f'Invalid emissive texture for {slot}')
        path = path or folder / 'surface_layers' / filename
        if cube:
            asset = f'{destination}/{path.stem}'
            texture = (unreal.load_asset(asset) if unreal.EditorAssetLibrary.does_asset_exist(asset)
                       else import_cube(tools, path, destination, sample['srgb']))
        else:
            asset = f'{destination}/{path.stem}'
            texture = (unreal.load_asset(asset) if unreal.EditorAssetLibrary.does_asset_exist(asset)
                       else import_texture(tools, path, destination, sample['srgb']))
            texture.set_editor_property('address_x', addresses[address[0]])
            texture.set_editor_property('address_y', addresses[address[1]])
            if i in signed_samples:
                texture.set_editor_property('compression_settings', unreal.TextureCompressionSettings.TC_VECTOR_DISPLACEMENTMAP)
                texture.set_editor_property('srgb', False)
                texture.set_editor_property('flip_green_channel', False)
        y = i * 230
        parameter = sample.get('parameter')
        particle = sample.get('particle_sub_uv', False)
        if particle:
            cls = unreal.MaterialExpressionParticleSubUV
        elif parameter:
            cls = (unreal.MaterialExpressionTextureSampleParameterCube if cube
                   else unreal.MaterialExpressionTextureSampleParameter2D)
        else:
            cls = unreal.MaterialExpressionTextureSample
        image = node(cls, -480, y)
        sampler = unreal.MaterialSamplerType.SAMPLERTYPE_COLOR if sample['srgb'] else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR
        if texture.get_editor_property('compression_settings') == unreal.TextureCompressionSettings.TC_NORMALMAP:
            sampler = unreal.MaterialSamplerType.SAMPLERTYPE_NORMAL
        image.set_editor_properties({
            'texture': texture,
            'sampler_type': sampler,
        })
        if particle:
            image.set_editor_property('blend', True)
        elif parameter:
            image.set_editor_property('parameter_name', parameter)
        coordinates = sample.get('coordinates')
        tiling, offset = sample['tiling'], sample['offset']
        if not particle and (coordinates is not None or uv is not None or tiling != [1, 1] or offset != [0, 0]):
            shader = make_shader()
            coord = shader.coordinates(coordinates or {'affine': [tiling, offset]})
            if cube:
                # The DDS writer preserves UE3's face orientation.
                coord = f'({coord}).xyz'
            elif coordinates and 'vector' in coordinates:
                coord = f'({coord}).xy'
            xy = custom(shader, coord, 3 if cube else 2, 'Source UE3 texture coordinates', -1030, y)
            connect(xy, '', image, 'Coordinates')
        bindings[f'Sample{i}'] = (image, 'RGBA')

    if distortion := source.get('distortion'):
        shader = make_shader()
        # UE3 authoring units for this pin are small screen offsets. UE5 uses viewport UVs.
        displacement = f'clamp(({shader.emit(distortion)}).xy / 1024.0, -0.02, 0.02)'
        refraction = custom(shader, displacement, 2, 'Source UE3 screen distortion', -90, 300)
        material.set_editor_property('refraction_method', unreal.RefractionMode.RM_2D_OFFSET)
        if not library.connect_material_property(refraction, '', unreal.MaterialProperty.MP_REFRACTION):
            raise RuntimeError(f'Could not connect source distortion for {slot}')
    shader = make_shader()
    value = shader.emit(source["expression"])
    color = f'({value}).rgb'
    if role != 'emissive':
        components = 1 if role in ('specular_power', 'opacity', 'opacity_mask') else 3
        result = f'({value}).x' if components == 1 else color
        if role in ('opacity', 'opacity_mask'):
            result = f'saturate({result})'
        return custom(shader, result, components, f'Source UE3 {role.replace("_", " ")}', -90, 0), None
    opacity = source.get('opacity')
    scale = source.get('emissive_scale', 1.0)
    if opacity is None:
        description = ('Source UE3 animated diffuse color' if source['kind'] == 'animated_diffuse'
                       else 'Source UE3 HDR emissive color')
        emissive = custom(shader, color, 3, description, -90, 0)
        return _scale_emission(material, emissive, scale), None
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
    return _scale_emission(material, emissive, scale), coverage


def build_effect_material(tools, folder, destination, slot, source, import_texture, *,
                          world_scale=1.0, particle=False, light_direction=None, texture_paths=()):
    name = f'M_UE3_{"Particle" if particle else "Emissive"}_{slot}'
    path = f'{destination}/{name}'
    library = unreal.MaterialEditingLibrary
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        material = unreal.load_asset(path)
        library.delete_all_material_expressions(material)
    else:
        material = tools.create_asset(name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if material is None:
        raise RuntimeError(f'Could not create {path}')
    blend_name = source.get('blend')
    if blend_name is None:
        blend_name = ('translucent' if source['kind'] == 'translucent_graph'
                      else 'additive' if source.get('opacity') is not None else 'opaque')
    blends = {'opaque': unreal.BlendMode.BLEND_OPAQUE, 'masked': unreal.BlendMode.BLEND_MASKED,
              'translucent': unreal.BlendMode.BLEND_TRANSLUCENT, 'additive': unreal.BlendMode.BLEND_ADDITIVE,
              'modulate': unreal.BlendMode.BLEND_MODULATE}
    blend = blends[blend_name]
    material.set_editor_properties({
        'shading_model': (unreal.MaterialShadingModel.MSM_UNLIT if source.get('unlit', True)
                          else unreal.MaterialShadingModel.MSM_DEFAULT_LIT),
        'blend_mode': blend,
        'two_sided': source['two_sided'],
    })
    if blend_name == 'masked':
        cutoff = source.get('alpha_cutoff')
        material.set_editor_property('opacity_mask_clip_value', 0.3333 if cutoff is None else cutoff)
    if particle:
        for usage in (unreal.MaterialUsage.MATUSAGE_PARTICLE_SPRITES,
                      unreal.MaterialUsage.MATUSAGE_MESH_PARTICLES):
            library.set_material_usage(material, usage)
    emission, coverage = graph_outputs(tools, folder, destination, slot, source, material, import_texture,
                                       world_scale=world_scale, light_direction=light_direction,
                                       texture_paths=texture_paths)
    property_type = unreal.MaterialProperty
    opacity = property_type.MP_OPACITY_MASK if blend_name == 'masked' else property_type.MP_OPACITY
    if coverage is not None and not library.connect_material_property(coverage, '', opacity):
        raise RuntimeError(f'Could not connect the source coverage in {path}')
    if not library.connect_material_property(emission, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR):
        raise RuntimeError(f'Could not connect the emissive color in {path}')
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        library.recompile_material(material)
    return material


def build_gltf_particle_material(tools, folder, destination, slot, gltf, import_texture):
    material = gltf['materials'][slot]
    pbr = material.get('pbrMetallicRoughness', {})
    texture_paths = ()
    samples = []
    base = {'vector': [pbr.get('baseColorFactor', [1.0] * 4), 4]}
    if binding := pbr.get('baseColorTexture'):
        info = gltf['textures'][binding['index']]
        uri = gltf['images'][info['source']].get('uri')
        if not uri:
            return None
        path = (folder / uri).resolve()
        if not path.is_relative_to(folder.resolve()) or not path.is_file():
            return None
        texture_paths = (path,)
        samples.append({'file': path.name, 'address': ['wrap', 'wrap'], 'srgb': True,
                        'tiling': [1.0, 1.0], 'offset': [0.0, 0.0]})
        base = {'multiply': [{'sample': 0}, base]}
    alpha_mode = material.get('alphaMode', 'OPAQUE')
    blend = {'OPAQUE': 'opaque', 'BLEND': 'translucent', 'MASK': 'masked'}[alpha_mode]
    blend = material.get('extras', {}).get('unrealizer_ue3_blend', blend)
    if blend not in ('opaque', 'translucent', 'masked', 'additive', 'modulate'):
        return None
    color = {'multiply': [base, 'particle_color']}
    profile = {
        'expression': color,
        'opacity': None if blend == 'opaque' else {'swizzle': [color, [3, 3, 3, 3]]},
        'samples': samples,
        'kind': 'emissive', 'parameters': [], 'blend': blend,
        'two_sided': material.get('doubleSided', False), 'alpha_cutoff': material.get('alphaCutoff'),
    }
    return build_effect_material(tools, folder, destination, str(slot), profile, import_texture,
                                 particle=True, texture_paths=texture_paths)


def import_emissive(folder, destination, layers, components, place, import_texture, *,
                    decals=(), liquids=(), world_scale=1.0, light_direction=None):
    profiles = {slot: layer for slot, layer in layers.items()
                if (layer['kind'] == 'emissive' and layer.get('unlit', True) and slot not in decals)
                or (layer['kind'] == 'translucent_graph' and slot not in liquids)}

    def build(tools, folder, destination, slot, source):
        return build_effect_material(tools, folder, destination, slot, source, import_texture,
                                     world_scale=world_scale, light_direction=light_direction)

    return place(folder, destination + '/SurfaceLayers', profiles, components, build)


def build_material_channels(tools, folder, destination, slot, sources, material, import_texture, *,
                            world_scale, light_direction=None):
    outputs = {}
    for i, (channel, source) in enumerate(sources.items()):
        if channel not in _NATIVE_CHANNELS or source['kind'] != channel:
            raise ValueError(f'Invalid UE3 output {channel} for {slot}')
        outputs[channel], _ = graph_outputs(
            tools, folder, destination, str(slot), source, material, import_texture,
            offset_y=2000 + i * 1800, world_scale=world_scale, light_direction=light_direction)
        if channel == 'opacity_mask':
            cutoff = source.get('alpha_cutoff')
            material.set_editor_property('opacity_mask_clip_value', 0.3333 if cutoff is None else cutoff)
    return outputs


def _wire_lit_channels(material, channels):
    library = unreal.MaterialEditingLibrary
    inputs = unreal.MaterialProperty
    for channel, prop in [
        ('diffuse', inputs.MP_BASE_COLOR), ('normal', inputs.MP_NORMAL),
        ('opacity', inputs.MP_OPACITY), ('opacity_mask', inputs.MP_OPACITY_MASK),
    ]:
        if channel in channels and not library.connect_material_property(channels[channel], '', prop):
            raise RuntimeError(f'Could not connect UE3 {channel} in {material.get_name()}')
    for channel, prop, code in [
        ('specular', inputs.MP_SPECULAR, 'return saturate(dot(Value, float3(0.2126, 0.7152, 0.0722)));'),
        ('specular_power', inputs.MP_ROUGHNESS, 'return saturate(sqrt(2.0 / (max(Value, 0.0) + 2.0)));'),
    ]:
        if channel not in channels:
            continue
        node = library.create_material_expression(material, unreal.MaterialExpressionCustom, -50, 1800)
        pin = unreal.CustomInput()
        pin.set_editor_property('input_name', 'Value')
        node.set_editor_properties({'inputs': [pin], 'code': code,
                                    'output_type': unreal.CustomMaterialOutputType.CMOT_FLOAT1})
        if not (library.connect_material_expressions(channels[channel], '', node, 'Value')
                and library.connect_material_property(node, '', prop)):
            raise RuntimeError(f'Could not translate UE3 {channel} in {material.get_name()}')


def import_lit_emissive(destination, layers, components, build_emission, *,
                        material_channels=None, build_channels=None):
    """Keep the original PBR parent and instance overrides on unbaked meshes."""
    profiles = {slot for slot, profile in layers.items()
                if profile['kind'] in ('emissive', 'animated_diffuse') and profile.get('unlit') is False}
    authored = material_channels or {}
    if not profiles and not authored:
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
            if slot not in profiles and slot not in authored:
                continue
            if original not in replacements:
                chain = [original]
                parent = original.get_editor_property('parent')
                while isinstance(parent, unreal.MaterialInstanceConstant):
                    chain.append(parent)
                    parent = parent.get_editor_property('parent')
                if not isinstance(parent, unreal.Material):
                    raise RuntimeError(f'Invalid imported material parent for {original.get_name()}')
                stem = 'LitMaterial' if slot in authored else 'LitEmissive'
                path = f'{destination}/M_UE3_{stem}_{slot}'
                material = unreal.load_asset(path) if assets.does_asset_exist(path) else assets.duplicate_loaded_asset(parent, path)
                if material is None:
                    raise RuntimeError(f'Could not copy the source surface for UE3 emission slot {slot}')
                if slot in profiles:
                    glow, _ = build_emission(slot, material, destination, offset_y=1260)
                    prop = (unreal.MaterialProperty.MP_BASE_COLOR if layers[slot]['kind'] == 'animated_diffuse'
                            else unreal.MaterialProperty.MP_EMISSIVE_COLOR)
                    if not library.connect_material_property(glow, '', prop):
                        raise RuntimeError(f'Could not connect lit emission for {path}')
                if slot in authored:
                    _wire_lit_channels(material, build_channels(slot, material, destination))
                if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
                    library.recompile_material(material)
                replacement = material
                for depth, original_instance in reversed(list(enumerate(chain))):
                    instance_path = f'{destination}/MI_UE3_{stem}_{slot}_{depth}'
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
