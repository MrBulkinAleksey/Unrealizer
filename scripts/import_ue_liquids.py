"""Rebuild supported UT3 acid materials and goo mist in the Unreal Editor."""

from pathlib import Path
import re

import unreal


POOL_COLOR = """
float2 wave = Wave.xy * 0.76 + Detail.xy * 0.56;
float sheen = pow(saturate(1.0 - length(wave - float2(0.19, -0.18)) * 1.65), 6.0);
float ripples = smoothstep(0.10, 0.58, abs(Wave.x - Detail.y));
float3 base = lerp(float3(0.036, 0.075, 0.014), float3(0.13, 0.28, 0.043), Grain.r);
return base + float3(0.73, 0.90, 0.34) * sheen + float3(0.10, 0.17, 0.032) * ripples;
"""
FALL_COLOR = """
float ridges = smoothstep(0.12, 0.86, Flow.r);
float streak = pow(saturate(0.5 + Wave.x * 0.7 - Detail.y * 0.48), 3);
return float3(0.10, 0.17, 0.062) + float3(0.54, 0.65, 0.34) * (ridges * 0.48 + streak * 0.6);
"""
FALL_ALPHA = """
return smoothstep(0.03, 0.66, Coverage.r) * (0.28 + 0.48 * saturate(Flow.r));
"""
MIST_COLOR = """
return float3(0.21, 0.46, 0.048) * (0.22 + 1.05 * Dust.r * Energy.r);
"""
MIST_ALPHA = """
float radial = saturate(1 - length((UV - 0.5) * 2));
return radial * radial * Dust.r * 0.36;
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

    def sample(self, role, rate, tiling=(1.0, 1.0)):
        tex = self.textures[role]
        sampler = unreal.MaterialSamplerType
        typ = (sampler.SAMPLERTYPE_NORMAL if role.startswith('normal')
               else sampler.SAMPLERTYPE_COLOR if tex.get_editor_property('srgb')
               else sampler.SAMPLERTYPE_LINEAR_COLOR)
        uv = self.node(unreal.MaterialExpressionTextureCoordinate, u_tiling=tiling[0], v_tiling=tiling[1])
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


def _surface_material(tools, destination, root, profile, sources):
    pool = profile == 'acid_pool'
    name = {'acid_pool': 'M_AcidPool', 'acid_waterfall': 'M_AcidWaterfall', 'acid_fog': 'M_AcidFog'}[profile]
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
        mask = graph.sample('mask', (0.0, 0.0))
        color = graph.calculation(FALL_COLOR, 3, Wave=wave, Detail=detail, Flow=flow)
        opacity = graph.calculation(FALL_ALPHA, 1, Coverage=mask, Flow=flow)
    normal = graph.calculation('return normalize(float3(Wave.xy + Detail.xy * 0.52, 1.0));',
                               3, Wave=wave, Detail=detail)
    graph.output(normal, 'NORMAL')
    graph.output(graph.calculation('return Surface * 0.35;', 3, Surface=color), 'BASE_COLOR')
    graph.output(color, 'EMISSIVE_COLOR')
    graph.output(opacity, 'OPACITY')
    graph.output(graph.constant(0.21 if pool else 0.29), 'ROUGHNESS')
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


def _apply_surfaces(tools, destination, root, sources, gltf, components):
    materials = {}
    replacements = {}
    for entry in sources:
        profile = entry['profile']
        if profile not in materials:
            materials[profile] = _surface_material(tools, destination, root, profile, entry['textures'])
        replacements[entry['slot']] = (profile, materials[profile])
    counts = {profile: 0 for profile in materials}
    for node, component in components.items():
        mesh = gltf['meshes'][gltf['nodes'][node]['mesh']]
        if not any(primitive.get('material') in replacements for primitive in mesh['primitives']):
            continue
        slots = component.get_editor_property('static_mesh').get_editor_property('static_materials')
        for index, slot in enumerate(slots):
            source_id = _source_slot(slot.get_editor_property('material_interface'))
            if source_id in replacements:
                profile, material = replacements[source_id]
                component.set_material(index, material)
                counts[profile] += 1
    return counts


def _apply_mist(tools, editor, destination, root, sources, actors):
    templates = [source for source in actors if source.get('particle_system') == 'P_UN_Liquid_GooFalls']
    if not sources or not templates:
        return 0
    mixer = getattr(unreal, 'UTParticleImportTools', None)
    if mixer is None:
        unreal.log_warning('Goo mist needs the Unreal Tournament particle import library')
        return 0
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

    system = _asset(tools, destination, 'P_AcidMist', unreal.ParticleSystem, unreal.ParticleSystemFactoryNew)
    settings = unreal.UTImportedParticleSettings()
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
        volume = editor.spawn_actor_from_class(unreal.PainCausingVolume, center)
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


def import_liquids(editor, folder, destination, manifest, actors, gltf, components):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    root = Path(folder) / 'liquids'
    destination += '/Liquids'
    surfaces = _apply_surfaces(tools, destination, root, manifest['surfaces'], gltf, components)
    mist = _apply_mist(tools, editor, destination, root, manifest.get('mist'), actors)
    slime = _slime_volumes(editor, actors, manifest.get('slime'))
    return {'acid_pool_surfaces': surfaces.get('acid_pool', 0),
            'acid_waterfall_surfaces': surfaces.get('acid_waterfall', 0),
            'acid_fog_surfaces': surfaces.get('acid_fog', 0),
            'acid_mist_emitters': mist,
            'acid_damage_volumes': slime}
