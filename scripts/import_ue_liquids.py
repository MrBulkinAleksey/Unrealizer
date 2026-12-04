"""Rebuild supported UT3 acid materials and goo mist in the Unreal Editor."""

from pathlib import Path
import re

import unreal


POOL_COLOR = """
float2 wave = Wave.xy * 0.76 + Detail.xy * 0.56;
float sheen = pow(saturate(1.0 - length(wave - float2(0.19, -0.18)) * 1.65), 8.0);
float ripples = smoothstep(0.10, 0.58, abs(Wave.x - Detail.y));
float3 base = lerp(float3(0.015, 0.036, 0.006), float3(0.075, 0.16, 0.024), Grain.r);
return base + float3(0.73, 0.90, 0.34) * sheen + float3(0.044, 0.074, 0.012) * ripples;
"""
FALL_COLOR = """
float ridges = smoothstep(0.12, 0.86, Flow.r);
float streak = pow(saturate(0.5 + Wave.x * 0.7 - Detail.y * 0.48), 3);
float source = smoothstep(0.12, 0.78, Coverage.b);
return float3(0.055, 0.085, 0.04)
     + lerp(float3(0.22, 0.28, 0.17), float3(0.40, 0.64, 0.14), source)
       * (ridges * 0.42 + streak * 0.55);
"""
FALL_ALPHA = """
float shape = pow(saturate(Coverage.r), 2.5);
float stream = smoothstep(0.18, 0.77, Flow.r);
return shape * (0.14 + 0.60 * stream) * (0.44 + 0.56 * Coverage.b);
"""
MIST_COLOR = """
float detail = saturate(Dust.r * (0.45 + Energy.r));
return lerp(float3(0.14, 0.20, 0.115), float3(0.28, 0.36, 0.25), detail);
"""
MIST_ALPHA = """
float radial = saturate(1 - length((UV - 0.5) * 2));
return radial * radial * Dust.r * 0.56;
"""


def _asset(tools, destination, name, cls, factory):
    path = f'{destination}/{name}'
    asset = (unreal.load_asset(path) if unreal.EditorAssetLibrary.does_asset_exist(path)
             else tools.create_asset(name, destination, cls, factory()))
    if asset is None:
        raise RuntimeError(f'Could not create {path}')
    return asset


def _texture(tools, root, destination, role, source):
    task = unreal.AssetImportTask()
    filename = Path(source['file'])
    if filename.name != str(filename):
        raise ValueError(f'Invalid liquid texture filename {filename}')
    existing = f'{destination}/{filename.stem}'
    if unreal.EditorAssetLibrary.does_asset_exist(existing):
        return unreal.load_asset(existing)
    task.filename = str(root / filename)
    task.destination_path = destination
    task.automated = True
    tools.import_asset_tasks([task])
    if len(task.imported_object_paths) != 1:
        raise RuntimeError(f'Could not import liquid texture {filename}')
    texture = unreal.load_asset(task.imported_object_paths[0])
    texture.set_editor_property('srgb', source['srgb'])
    if role.startswith('normal'):
        texture.set_editor_property('compression_settings', unreal.TextureCompressionSettings.TC_NORMALMAP)
        texture.set_editor_property('flip_green_channel', False)
    return texture


class _Material:
    def __init__(self, mat, textures):
        self.mat = mat
        self.textures = textures
        self.library = unreal.MaterialEditingLibrary
        self.library.delete_all_material_expressions(mat)
        self.x = -550
        self.y = 0

    def node(self, kind, **properties):
        expr = self.library.create_material_expression(self.mat, kind, self.x, self.y)
        self.y += 95
        expr.set_editor_properties(properties)
        return expr

    def connect(self, source, node, pin):
        if not self.library.connect_material_expressions(source, '', node, pin):
            raise RuntimeError(f'Could not connect liquid input {pin}')

    def output(self, source, name):
        prop = getattr(unreal.MaterialProperty, 'MP_' + name)
        if not self.library.connect_material_property(source, '', prop):
            raise RuntimeError(f'Could not connect liquid output {name}')

    def sample(self, role, rate, tiling=(1.0, 1.0), *, uv_index=0):
        tex = self.textures[role]
        sampler = unreal.MaterialSamplerType
        typ = (sampler.SAMPLERTYPE_NORMAL if role.startswith('normal')
               else sampler.SAMPLERTYPE_COLOR if tex.get_editor_property('srgb')
               else sampler.SAMPLERTYPE_LINEAR_COLOR)
        uv = self.node(unreal.MaterialExpressionTextureCoordinate, u_tiling=tiling[0], v_tiling=tiling[1],
                       coordinate_index=uv_index)
        pan = self.node(unreal.MaterialExpressionPanner, speed_x=rate[0], speed_y=rate[1])
        self.connect(uv, pan, 'Coordinate')
        sample = self.node(unreal.MaterialExpressionTextureSample, texture=tex, sampler_type=typ)
        self.connect(pan, sample, 'Coordinates')
        return sample

    def calculation(self, code, output, **inputs):
        pins = []
        for name in inputs:
            pin = unreal.CustomInput()
            pin.set_editor_property('input_name', name)
            pins.append(pin)
        expr = self.node(unreal.MaterialExpressionCustom, code=code.strip(), inputs=pins,
                         output_type=getattr(unreal.CustomMaterialOutputType, f'CMOT_FLOAT{output}'))
        for name, value in inputs.items():
            self.connect(value, expr, name)
        return expr

    def constant(self, value):
        return self.node(unreal.MaterialExpressionConstant, r=value)

    def finish(self):
        if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
            self.library.recompile_material(self.mat)


def _surface_material(tools, destination, root, profile, sources, *, mask_uv=0, world_scale=1.0,
                      source_graph=None, source_normal=None):
    pool = profile == 'acid_pool'
    name = {'acid_pool': 'M_AcidPool', 'acid_waterfall': 'M_AcidWaterfall', 'acid_fog': 'M_AcidFog'}[profile]
    if mask_uv:
        name += f'_UV{mask_uv}'
    if source_graph is not None:
        name += f'_Source_{source_graph[0]}'
    if source_normal is not None:
        name += f'_Normal_{source_normal[0]}'
    mat = _asset(tools, destination, name, unreal.Material, unreal.MaterialFactoryNew)
    textures = {role: _texture(tools, root, destination, role, row) for role, row in sources.items()}
    graph = _Material(mat, textures)
    if profile == 'acid_fog':
        mat.set_editor_properties({
            'blend_mode': unreal.BlendMode.BLEND_TRANSLUCENT,
            'shading_model': unreal.MaterialShadingModel.MSM_UNLIT,
            'two_sided': True,
        })
        fade = graph.sample('surface', (0.0, 0.0))
        graph.output(graph.calculation('return float3(0.24, 0.34, 0.12);', 3), 'EMISSIVE_COLOR')
        graph.output(graph.calculation('return Density.r * 0.18;', 1, Density=fade), 'OPACITY')
        graph.finish()
        return mat
    mat.set_editor_properties({
        'blend_mode': unreal.BlendMode.BLEND_TRANSLUCENT,
        'shading_model': unreal.MaterialShadingModel.MSM_DEFAULT_LIT,
        'translucency_lighting_mode': unreal.TranslucencyLightingMode.TLM_SURFACE_PER_PIXEL_LIGHTING,
        'refraction_method': unreal.RefractionMode.RM_PIXEL_NORMAL_OFFSET,
        'two_sided': True,
    })
    if pool:
        wave = graph.sample('normal', (0.025, -0.15), (2.4, 2.4))
        detail = graph.sample('normal_detail', (-0.25, -0.053), (4.7, 4.7))
        grain = graph.sample('surface', (0.0, 0.0125), (1.2, 1.2))
        color = graph.calculation(POOL_COLOR, 3, Wave=wave, Detail=detail, Grain=grain)
        opacity = graph.constant(0.83)
    else:
        wave = graph.sample('normal', (0.0, -0.5))
        detail = graph.sample('normal_detail', (0.25, -1.5), (2.0, 1.6))
        flow = graph.sample('surface', (0.0, -0.5))
        mask = graph.sample('mask', (0.0, 0.0), uv_index=mask_uv)
        color = graph.calculation(FALL_COLOR, 3, Wave=wave, Detail=detail, Flow=flow, Coverage=mask)
        opacity = graph.calculation(FALL_ALPHA, 1, Coverage=mask, Flow=flow)
        fade = graph.node(unreal.MaterialExpressionDepthFade, fade_distance_default=80.0 * world_scale)
        graph.connect(opacity, fade, 'Opacity')
        opacity = fade
        if source_graph is not None:
            slot, build = source_graph
            authored_color, authored_opacity = build(slot, mat, destination, offset_y=1260)
            # Composite the source layer over the UE5 flow layer. The source opacity
            # can be very low away from the specular highlights in the modern lighting.
            coverage = graph.calculation(
                'return Authored + Flow * (1.0 - Authored);', 1,
                Authored=authored_opacity, Flow=opacity)
            color = graph.calculation(
                'return (Source * Authored + FlowColor * Flow * (1.0 - Authored)) / max(Coverage, 1e-4);', 3,
                Source=authored_color, Authored=authored_opacity,
                FlowColor=color, Flow=opacity, Coverage=coverage)
            opacity = coverage
    normal = graph.calculation('return normalize(float3(Wave.xy + Detail.xy * 0.52, 1.0));',
                               3, Wave=wave, Detail=detail)
    if source_normal is not None:
        slot, build = source_normal
        authored_normal = build(slot, mat, destination)['normal']
        normal = graph.calculation('return normalize(SourceNormal);', 3, SourceNormal=authored_normal)
    graph.output(normal, 'NORMAL')
    graph.output(graph.calculation('return Surface * 0.35;', 3, Surface=color), 'BASE_COLOR')
    graph.output(color, 'EMISSIVE_COLOR')
    graph.output(opacity, 'OPACITY')
    graph.output(graph.constant(0.21 if pool else 0.29), 'ROUGHNESS')
    if source_graph is None:
        graph.output(graph.constant(1.07 if pool else 1.045), 'REFRACTION')
    graph.finish()
    return mat


def _source_slot(material):
    if not isinstance(material, unreal.MaterialInstanceConstant):
        return None
    data = material.get_editor_property('asset_import_data')
    if not isinstance(data, unreal.InterchangeAssetImportData):
        return None
    match = re.search(r'_material_(\d+)$', data.get_editor_property('node_unique_id') or '')
    return int(match.group(1)) if match else None


def _apply_surfaces(tools, destination, root, sources, gltf, components, *, world_scale=1.0,
                    surface_layers=None, build_emission=None, material_channels=None, build_channels=None):
    materials = {}
    replacements = {entry['slot']: entry for entry in sources}
    counts = {}
    for node, component in components.items():
        mesh = gltf['meshes'][gltf['nodes'][node]['mesh']]
        surfaces = {p['material']: p for p in mesh['primitives'] if p.get('material') in replacements}
        if not surfaces:
            continue
        slots = component.get_editor_property('static_mesh').get_editor_property('static_materials')
        for index, slot in enumerate(slots):
            source_id = _source_slot(slot.get_editor_property('material_interface'))
            if source_id not in surfaces:
                continue
            entry = replacements[source_id]
            profile = entry['profile']
            # The waterfall uses its tiled UVs for flow and unwrapped UVs for coverage.
            mask_uv = int(profile == 'acid_waterfall' and 'TEXCOORD_1' in surfaces[source_id]['attributes'])
            source_graph = None
            if (build_emission is not None and profile == 'acid_waterfall'
                    and (surface_layers or {}).get(str(source_id), {}).get('kind') == 'translucent_graph'):
                source_graph = source_id, build_emission
            source_normal = ((source_id, build_channels) if build_channels is not None
                             and 'normal' in (material_channels or {}).get(str(source_id), {}) else None)
            key = (profile, mask_uv, source_id if source_graph is not None else None,
                   source_id if source_normal is not None else None)
            if key not in materials:
                materials[key] = _surface_material(tools, destination, root, profile, entry['textures'],
                                                   mask_uv=mask_uv, world_scale=world_scale,
                    source_graph=source_graph, source_normal=source_normal)
            component.set_material(index, materials[key])
            counts[profile] = counts.get(profile, 0) + 1
    return counts


def _mist_material(tools, destination, root, sources):
    textures = {role: _texture(tools, root, destination, role, row) for role, row in sources.items()}
    material = _asset(tools, destination, 'M_AcidMist', unreal.Material, unreal.MaterialFactoryNew)
    graph = _Material(material, textures)
    material.set_editor_properties({
        'blend_mode': unreal.BlendMode.BLEND_TRANSLUCENT,
        'shading_model': unreal.MaterialShadingModel.MSM_UNLIT,
        'two_sided': True,
    })
    graph.library.set_material_usage(material, unreal.MaterialUsage.MATUSAGE_PARTICLE_SPRITES)
    dust = graph.sample('surface', (0.0, -0.15))
    energy = graph.sample('detail', (0.0, -0.29))
    uv = graph.node(unreal.MaterialExpressionTextureCoordinate)
    graph.output(graph.calculation(MIST_COLOR, 3, Dust=dust, Energy=energy), 'EMISSIVE_COLOR')
    graph.output(graph.calculation(MIST_ALPHA, 1, UV=uv, Dust=dust), 'OPACITY')
    graph.finish()
    return material


def _apply_mist(tools, editor, destination, root, sources, actors, imported_particle_ids=()):
    templates = [source for source in actors if source.get('particle_system') == 'P_UN_Liquid_GooFalls'
                 and source['id'] not in imported_particle_ids]
    if not sources or not templates:
        return 0
    if mixer := getattr(unreal, 'UnrealizerParticleImportTools', None):
        settings = unreal.UnrealizerImportedParticleSettings()
    elif mixer := getattr(unreal, 'UTParticleImportTools', None):
        settings = unreal.UTImportedParticleSettings()
    else:
        unreal.log_warning('Goo mist needs the Unrealizer particle import library')
        return 0
    material = _mist_material(tools, destination, root, sources)
    system = _asset(tools, destination, 'P_AcidMist', unreal.ParticleSystem, unreal.ParticleSystemFactoryNew)
    settings.rate = 3.5
    settings.lifetime = unreal.Vector2D(8.0, 8.0)
    settings.warmup = 10.0
    settings.size = unreal.Box(unreal.Vector(64, 256, 64), unreal.Vector(128, 512, 128))
    settings.location = unreal.Box(unreal.Vector(-16, -16, 0), unreal.Vector(16, 16, 0))
    settings.velocity = unreal.Box(unreal.Vector(-5, -5, -256), unreal.Vector(5, 5, -234))
    settings.acceleration = unreal.Box(unreal.Vector(-2, 0, -64), unreal.Vector(2, 0, -48))
    if not mixer.configure_emitter(system, material, None, settings):
        raise RuntimeError('Could not configure the UE3 goo mist emitter')
    for source in templates:
        pitch, yaw, roll = (value * (360.0 / 65536.0) for value in source['rotation'])
        actor = editor.spawn_actor_from_class(unreal.Emitter, unreal.Vector(*source['location']),
                                               unreal.Rotator(pitch=pitch, yaw=yaw, roll=roll))
        if actor is None:
            raise RuntimeError(f'Could not spawn UE3 goo mist {source["id"]}')
        actor.set_actor_label(f'UT3 Goo Mist {source["id"]}')
        scale = source.get('particle_scale', 1.0)
        actor.set_actor_scale3d(unreal.Vector(scale, scale, scale))
        actor.get_component_by_class(unreal.ParticleSystemComponent).set_template(system)
    return len(templates)


def _slime_volumes(editor, actors, defaults):
    if not defaults:
        return 0
    volume_type = getattr(unreal, 'UnrealizerContactPainVolume', None)
    if volume_type is None:
        unreal.log_warning('Enable Unrealizer Kismet for UE3 slime damage on brush contact')
        volume_type = unreal.PainCausingVolume
    installed = 0
    for source in actors:
        if source['class'] != 'UTSlimeVolume':
            continue
        points = {tuple(round(value, 2) for value in position)
                  for face in source.get('brush_faces', []) for position in face}
        axes = [sorted(set(values)) for values in zip(*points)]
        if len(points) != 8 or any(len(axis) != 2 for axis in axes):
            unreal.log_warning(f'UE3 slime volume {source["id"]} needs a non-box brush importer')
            continue
        center = unreal.Vector(*[(a + b) / 2 for a, b in axes])
        volume = editor.spawn_actor_from_class(volume_type, center)
        if volume is None:
            raise RuntimeError(f'Could not spawn UE3 slime volume {source["id"]}')
        _, extent = volume.get_actor_bounds(False)
        if min(extent.x, extent.y, extent.z) <= 0:
            editor.destroy_actor(volume)
            raise RuntimeError('The slime volume has no brush geometry')
        volume.set_actor_scale3d(unreal.Vector(*[
            (b - a) / (2 * original) for (a, b), original in zip(axes, (extent.x, extent.y, extent.z))]))
        volume.set_actor_label(f'UT3 Slime {source["id"]}')
        volume.set_editor_properties({
            'pain_causing': True,
            'water_volume': True,
            'damage_per_sec': defaults['damage_per_second'],
            'fluid_friction': defaults['fluid_friction'],
            'terminal_velocity': defaults['terminal_velocity'],
        })
        installed += 1
    return installed


def import_liquids(editor, folder, destination, manifest, actors, gltf, components, *, world_scale=1.0,
                   surface_layers=None, build_emission=None, material_channels=None, build_channels=None,
                   imported_particle_ids=()):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    root = Path(folder) / 'liquids'
    destination += '/Liquids'
    surfaces = _apply_surfaces(tools, destination, root, manifest['surfaces'], gltf, components,
                               world_scale=world_scale, surface_layers=surface_layers,
                               build_emission=build_emission, material_channels=material_channels,
                               build_channels=build_channels)
    mist = _apply_mist(tools, editor, destination, root, manifest.get('mist'), actors, imported_particle_ids)
    slime = _slime_volumes(editor, actors, manifest.get('slime'))
    return {'acid_pool_surfaces': surfaces.get('acid_pool', 0),
            'acid_waterfall_surfaces': surfaces.get('acid_waterfall', 0),
            'acid_fog_surfaces': surfaces.get('acid_fog', 0),
            'acid_mist_emitters': mist,
            'acid_damage_volumes': slime}
