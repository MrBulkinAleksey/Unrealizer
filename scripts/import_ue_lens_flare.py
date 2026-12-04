"""Rebuild UE3 flare quads in view space and test visibility at each source."""

import math
import unreal


def _number(value):
    value = float(value)
    if not math.isfinite(value):
        raise ValueError('Non-finite UE3 lens flare value')
    return f'({value:.9e})'


def _vec(values):
    return f'float{len(values)}({", ".join(map(_number, values))})'


def _curve(name, keys, argument):
    """Emit the source curve with Hermite slopes in source time units."""
    lines = [f'float3 {name} = {_vec(keys[0]["value"])};']
    for left, right in zip(keys, keys[1:]):
        x, y = left['time'], right['time']
        if y <= x:
            raise ValueError('UE3 lens flare curve keys must be increasing')
        a, b = _vec(left['value']), _vec(right['value'])
        mode = left['mode']
        lines.append(f'if ({argument} >= {_number(x)}) {{')
        u = f'saturate(({argument} - {_number(x)}) / {_number(y - x)})'
        if mode == 'constant':
            lines.append(f'    {name} = {argument} < {_number(y)} ? {a} : {b};')
        elif mode == 'linear':
            lines.append(f'    {name} = lerp({a}, {b}, {u});')
        elif mode == 'cubic':
            c = _vec([value * (y - x) for value in left['leave']])
            d = _vec([value * (y - x) for value in right['arrive']])
            lines.extend([
                f'    float U = {u};',
                '    float U2 = U * U, U3 = U2 * U;',
                f'    {name} = (2*U3 - 3*U2 + 1)*{a} + (U3 - 2*U2 + U)*{c}'
                f' + (-2*U3 + 3*U2)*{b} + (U3 - U2)*{d};',
            ])
        else:
            raise ValueError(f'Unsupported UE3 lens flare curve mode {mode}')
        lines.append('}')
    return '\n'.join(lines)


def _uses(value, operand):
    if isinstance(value, dict):
        return value.get('lens_flare') == operand or any(_uses(child, operand) for child in value.values())
    if isinstance(value, list):
        return any(_uses(child, operand) for child in value)
    return False


def _projection(element, world_scale):
    radial = ('max(abs(NDC.x), abs(NDC.y))' if element['normalize_radius'] else 'length(NDC)')
    if element['source_distance']:
        radial = _number(abs(element['ray_distance']))
    return f"""
float3 Anchor = GetActorTranslatedWorldPosition(Parameters);
float4 SourceClip = mul(float4(Anchor, 1.0), ResolvedView.TranslatedWorldToClip);
float2 NDC = SourceClip.xy / max(SourceClip.w, 1.0e-4);
float Radial = {radial};
float3 ViewDelta = ResolvedView.TranslatedWorldCameraOrigin - Anchor;
float Distance = length(ViewDelta) / {_number(world_scale)};
"""


def _build_material(tools, root, folder, name, slot, source, effect, element, index,
                    world_scale, graph_outputs, import_texture):
    library = unreal.MaterialEditingLibrary
    assets = unreal.EditorAssetLibrary
    path = f'{folder}/{name}'
    if assets.does_asset_exist(path):
        material = unreal.load_asset(path)
        library.delete_all_material_expressions(material)
    else:
        material = tools.create_asset(name, folder, unreal.Material, unreal.MaterialFactoryNew())
    if material is None:
        raise RuntimeError(f'Could not create {path}')
    additive = source.get('blend') != 'translucent'
    material.set_editor_properties({
        'blend_mode': unreal.BlendMode.BLEND_ADDITIVE if additive else unreal.BlendMode.BLEND_TRANSLUCENT,
        'shading_model': unreal.MaterialShadingModel.MSM_UNLIT,
        'disable_depth_test': True,
        'two_sided': True,
    })

    def custom(description, code, size, inputs=()):
        expr = library.create_material_expression(material, unreal.MaterialExpressionCustom, -440, 0)
        pins = []
        for label, _ in inputs:
            pin = unreal.CustomInput()
            pin.set_editor_property('input_name', label)
            pins.append(pin)
        expr.set_editor_properties({
            'description': description, 'code': code, 'inputs': pins,
            'output_type': getattr(unreal.CustomMaterialOutputType, f'CMOT_FLOAT{size}'),
        })
        for label, source_node in inputs:
            if not library.connect_material_expressions(source_node, '', expr, label):
                raise RuntimeError(f'Could not connect lens flare input {label} in {path}')
        return expr

    def wire(expr, prop):
        if not library.connect_material_property(expr, '', prop):
            raise RuntimeError(f'Could not connect lens flare output {prop} in {path}')

    curves = lambda definitions: '\n'.join(_curve(name, element[key], domain) for name, key, domain in definitions)
    projection = _projection(element, world_scale)
    facing_camera = curves([
        ('Scale', 'scale', 'Radial'), ('AxisScale', 'axis_scale', 'Radial'),
        ('Rotation', 'rotation', 'Radial'), ('Offset', 'offset', 'Radial'),
        ('DistanceScale', 'distance_scale', 'Distance'),
    ])
    is_screen = element.get('screen_space', False)
    unit_scale = 1.0 if is_screen else world_scale
    width = _vec([length * unit_scale for length in element['size']])
    clip_scale = ('SourceClip.w' if is_screen
                  else 'float2(ResolvedView.ViewToClip[0][0], ResolvedView.ViewToClip[1][1])')
    shift = _number(1.0 - 2.0 * element['ray_distance'])
    uv = library.create_material_expression(material, unreal.MaterialExpressionTextureCoordinate, -760, 0)
    wpo = custom('UE3 lens flare view-aligned quad', f"""
{projection}
if (SourceClip.w <= 1.0e-4) return float3(0, 0, 0);
{facing_camera}
float2 Corner = (UV - 0.5) * float2(1, -1) * {width};
Corner *= Scale.x * AxisScale.xy * DistanceScale.xy;
float S, C;
sincos(6.28318530718 * Rotation.x, S, C);
Corner = float2(C * Corner.x - S * Corner.y, S * Corner.x + C * Corner.y);
Corner += Offset.xy * {_number(unit_scale)};
float4 QuadClip = SourceClip;
QuadClip.xy = SourceClip.xy * {shift}
    + Corner * {clip_scale};
float4 World = mul(QuadClip, ResolvedView.ClipToTranslatedWorld);
return World.xyz / World.w - GetTranslatedWorldPosition(Parameters);
""", 3, [('UV', uv)])
    wire(wpo, unreal.MaterialProperty.MP_WORLD_POSITION_OFFSET)

    radial = custom('UE3 lens flare radial distance', projection + 'return Radial;', 1)
    inner, outer = effect['cone']
    cone = ''
    cone_inputs = []
    if outer > 0.0:
        minimum = math.cos(math.radians(outer))
        maximum = max(minimum + 1.0e-4, math.cos(math.radians(max(0.0, min(inner, outer)))))
        axis = library.create_material_expression(material, unreal.MaterialExpressionConstant3Vector, -900, -450)
        axis.set_editor_property('constant', unreal.LinearColor(1.0, 0.0, 0.0, 0.0))
        forward = library.create_material_expression(material, unreal.MaterialExpressionTransform, -640, -450)
        forward.set_editor_properties({
            'transform_source_type': unreal.MaterialVectorCoordTransformSource.TRANSFORMSOURCE_LOCAL,
            'transform_type': unreal.MaterialVectorCoordTransform.TRANSFORM_WORLD,
        })
        if not library.connect_material_expressions(axis, '', forward, 'Input'):
            raise RuntimeError(f'Could not connect lens flare cone in {path}')
        cone_inputs.append(('Forward', forward))
        cone = f'Gate *= smoothstep({_number(minimum)}, {_number(maximum)}, dot(normalize(ViewDelta), normalize(Forward)));'
    limit = f'Gate *= step(Distance, {_number(effect["radius"])});' if effect['radius'] > 0 else ''
    intensity = custom('UE3 lens flare view visibility', f"""
{projection}
float Gate = step(1.0e-4, SourceClip.w) * (1.0 - smoothstep(0.98, 1.1, max(abs(NDC.x), abs(NDC.y))));
{cone}
{limit}
return Gate;
""", 1, cone_inputs)
    depth_inputs = []
    for sample_index, offset in enumerate(((0, 0), (-3, 0), (3, 0), (0, -3), (0, 3))):
        coord = custom('UE3 flare source depth coordinate', f"""
{projection}
return saturate(NDC * float2(0.5, -0.5) + 0.5
    + {_vec(offset)} * ResolvedView.ViewSizeAndInvSize.zw);
""", 2)
        depth = library.create_material_expression(material, unreal.MaterialExpressionSceneDepth, -980, 0)
        depth.set_editor_property('input_mode', unreal.MaterialSceneAttributeInputMode.COORDINATES)
        if not library.connect_material_expressions(coord, '', depth, 'Coordinates'):
            raise RuntimeError(f'Could not connect lens flare depth UV in {path}')
        depth_inputs.append((f'Depth{sample_index}', depth))
    taps = ' + '.join(f'step(EmitterDepth - Bias, {pin})' for pin, _ in depth_inputs)
    occlusion_curve = (_curve('Occlusion', effect['occlusion'], 'ScreenPercentage')
                       if effect['occlusion'] else 'float3 Occlusion = Coverage.xxx;')
    occlusion = custom('UE3 lens flare source occlusion', f"""
{projection}
float EmitterDepth = ConvertFromDeviceZ(SourceClip.z / max(SourceClip.w, 1.0e-4));
float Bias = max({_number(4.0 * world_scale)}, EmitterDepth * 0.001);
float Coverage = ({taps}) * 0.2;
float2 HalfSize = {_number(effect.get('occlusion_half_extent', 16.0) * world_scale)}
    * float2(ResolvedView.ViewToClip[0][0], ResolvedView.ViewToClip[1][1]) / max(SourceClip.w, 1.0e-4);
float ScreenPercentage = Coverage * saturate(HalfSize.x * HalfSize.y);
{occlusion_curve}
return saturate(Occlusion.x);
""", 1, depth_inputs)

    glow, coverage = graph_outputs(
        tools, root, folder, str(slot), source, material, import_texture, world_scale=world_scale, uv=uv,
        flare_inputs={'radial_distance': radial, 'intensity': intensity, 'occlusion': occlusion})
    controls = curves([
        ('Color', 'color', 'Radial'), ('Alpha', 'alpha', 'Radial'),
        ('DistanceColor', 'distance_color', 'Distance'), ('DistanceAlpha', 'distance_alpha', 'Distance'),
        ('Selection', 'material_index', 'Radial'),
    ])
    tint = effect['color'] if element['modulate_source_color'] else [1.0] * 4
    graph = [source.get('expression'), source.get('opacity'), source.get('samples')]
    implicit_occ = '1.0' if _uses(graph, 'occlusion') else 'Visible'
    inputs = [('Visibility', intensity), ('Visible', occlusion)]
    if coverage is not None:
        inputs.append(('AuthoredAlpha', coverage))
    model = 'AuthoredAlpha' if coverage is not None else '1.0'
    opacity = custom('UE3 lens flare element coverage', f"""
{projection}
{controls}
float Selected = 1.0 - step(0.5, abs(floor(Selection.x + 1.0e-4) - {_number(index)}));
return saturate(Alpha.x * DistanceAlpha.x * {_number(tint[3])}) * Selected
    * Visibility * {implicit_occ} * {model};
""", 1, inputs)
    color = custom('UE3 lens flare element color', f"""
{projection}
{controls}
return Glow * Color * DistanceColor * {_vec(tint[:3])};
""", 3, [('Glow', glow)])
    wire(opacity, unreal.MaterialProperty.MP_OPACITY)
    wire(color, unreal.MaterialProperty.MP_EMISSIVE_COLOR)
    return material


def import_lens_flares(editor, root, destination, actors, parents, surface_layers,
                       world_scale, graph_outputs, import_texture):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    plane = unreal.load_asset('/Engine/BasicShapes/Plane')
    if plane is None:
        raise RuntimeError('The engine plane is required to import a UE3 lens flare')
    result = []
    folder = destination + '/LensFlares'
    for source in actors:
        effect = source['lens_flare']
        pitch, yaw, roll = (value * (360.0 / 65536.0) for value in source['rotation'])
        origin = unreal.Vector(*source['location'])
        rotation = unreal.Rotator(pitch=pitch, yaw=yaw, roll=roll)
        for element_index, element in enumerate(effect['elements']):
            for material_index, slot in enumerate(element['material_slots']):
                profile = surface_layers.get(str(slot))
                if profile is None or profile['kind'] not in ('emissive', 'translucent_graph'):
                    unreal.log_warning(f'UE3 lens flare {source["id"]} element {element_index} has no supported material')
                    continue
                name = f'Flare_{source["id"]}_{element_index}_{material_index}'
                material = _build_material(tools, root, folder, 'M_' + name, slot, profile, effect, element,
                                           material_index, world_scale,
                                           graph_outputs, import_texture)
                actor = editor.spawn_actor_from_class(unreal.StaticMeshActor, origin, rotation)
                if actor is None:
                    raise RuntimeError(f'Could not place lens flare {name}')
                actor.set_actor_label('UE3 ' + name)
                actor.set_actor_hidden_in_game(not effect.get('initially_active', True)
                                               or effect.get('initially_hidden', False))
                actor.tags = [*actor.tags, f'UnrealizerLensFlare_{source["id"]}']
                component = actor.static_mesh_component
                component.set_static_mesh(plane)
                component.set_collision_enabled(unreal.CollisionEnabled.NO_COLLISION)
                component.set_editor_properties({
                    'mobility': unreal.ComponentMobility.MOVABLE,
                    'cast_shadow': False, 'bounds_scale': 100.0,
                    'translucency_sort_priority': effect['sort_priority'],
                    'can_ever_affect_navigation': False,
                })
                component.set_material(0, material)
                if base := parents.get(source.get('base')):
                    keep_world = unreal.AttachmentRule.KEEP_WORLD
                    if not actor.attach_to_actor(base, '', keep_world, keep_world, keep_world, False):
                        unreal.log_warning(f'Could not attach lens flare {name} to the imported source base')
                result.append(actor)
    return result
