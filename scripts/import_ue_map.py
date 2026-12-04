"""Import an Unrealizer UE3 map with its collision, materials, and lights.

Run inside Unreal Editor with Python, Interchange, and Geometry Script enabled.
"""

import hashlib
import json
import math
from pathlib import Path
import re
import runpy
import tempfile

import unreal


def _sky_cubemap(destination, name, upper, lower):
    def rgbe(rgb):
        peak = max(rgb)
        if peak <= 0.0:
            return (0, 0, 0, 0)
        mantissa, exponent = math.frexp(peak)
        scale = mantissa * 256.0 / peak
        return (*[min(255, int(value * scale)) for value in rgb], exponent + 128)

    width, height = 32, 16
    header = f'#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n'.encode('ascii')
    with tempfile.TemporaryDirectory() as folder:
        filename = Path(folder) / (name + '.hdr')
        with filename.open('wb') as stream:
            stream.write(header)
            for hemisphere in (upper, lower):
                scanline = bytes((2, 2, 0, width))
                scanline += b''.join(bytes((128 + width, value)) for value in rgbe(hemisphere))
                stream.write(scanline * (height // 2))
        task = unreal.AssetImportTask()
        task.set_editor_properties({
            'filename': str(filename), 'destination_path': destination, 'automated': True,
            'replace_existing': True, 'save': False,
        })
        unreal.AssetToolsHelpers.get_asset_tools().import_asset_tasks([task])
        textures = [asset for asset in task.get_objects() if isinstance(asset, unreal.TextureCube)]
        if len(textures) != 1:
            raise RuntimeError(f'Could not import UE3 sky hemispheres as a cubemap for {name}')
        return textures[0]


def _import_skylights(editor, destination, lights, world_scale):
    sources = [(index, source) for index, source in enumerate(lights) if source.get('kind') == 'sky']
    if not sources:
        return []
    upper = [0.0, 0.0, 0.0]
    lower = [0.0, 0.0, 0.0]
    cast_shadows = True
    # UE5 supports a single active SkyLight per world. Sum UE3's ambient contributions.
    for _, source in sources:
        for channel in range(3):
            upper[channel] += max(0.0, source['color'][channel] * source['intensity'])
            lower[channel] += max(0.0, source.get('lower_color', source['color'])[channel]
                                  * source.get('lower_brightness', 0.0))
        rendering = source.get('ue3_rendering', {})
        cast_shadows &= rendering.get('cast_shadows', True) and rendering.get('cast_dynamic_shadows', True)

    index, first = sources[0]
    cubemap = _sky_cubemap(f'{destination}/SkyLight', f'T_UE3_Sky_{index}', upper, lower)
    actor = editor.spawn_actor_from_class(unreal.SkyLight, unreal.Vector(*first['location']) * world_scale)
    if actor is None:
        raise RuntimeError(f'Could not place UE3 SkyLight {first["name"]}')
    actor.set_actor_label(f'UE3 {first["name"]}_{index}')
    actor.tags = [*actor.tags, *(f'UnrealizerSkyLight_{index}' for index, _ in sources)]
    component = actor.get_component_by_class(unreal.SkyLightComponent)
    component.set_editor_properties({
        'mobility': unreal.ComponentMobility.MOVABLE,
        'source_type': unreal.SkyLightSourceType.SLS_SPECIFIED_CUBEMAP,
        'cubemap': cubemap,
        'intensity': 1.0,
        'lower_hemisphere_is_black': False,
        'cast_shadows': cast_shadows,
    })
    component.recapture_sky()
    return [actor]


def _particle_mesh(root, destination, index):
    name = f'SM_UE3Particle_{index}'
    task = unreal.AssetImportTask()
    filename = root / 'particle_meshes' / (name + '.gltf')
    if not filename.is_file():
        return None
    task.set_editor_properties({
        'filename': str(filename), 'destination_path': destination + '/Particles/Meshes',
        'destination_name': name, 'automated': True, 'replace_existing': True, 'save': False,
    })
    unreal.AssetToolsHelpers.get_asset_tools().import_asset_tasks([task])
    meshes = [asset for asset in task.get_objects() if isinstance(asset, unreal.StaticMesh)]
    return meshes[0] if len(meshes) == 1 else None


def _trail_source_offsets(level, overrides):
    source = level['trail_source']
    count = min(source['offset_count'], max(1, level['trail']['max_trail_count']))
    defaults = source.get('offset_defaults') or [(0.0, 0.0, 0.0)]
    return [overrides.get(index, tuple(defaults[index % len(defaults)])) for index in range(count)]


def _split_actor_trail_lods(lods, splits):
    expanded = list(lods)
    names = {row[0]['emitter_name'].casefold() for row in lods
             if row and row[0] and row[0].get('emitter_name')}
    for index, counts in splits:
        levels = lods[index]
        trail = levels[0]['trail']
        total = sum(counts)
        limit = max(0, trail['max_particles'])
        used = 0
        for group, count in enumerate(counts):
            first = used * limit // total
            used += count
            budget = used * limit // total - first
            name = levels[0].get('emitter_name')
            if group:
                name = f'{(name or "Ribbon")[:128]} Trail {group + 1}'
                while name.casefold() in names:
                    name += '_'
                names.add(name.casefold())
            row = [dict(level, emitter_name=name,
                        trail={**level['trail'], 'max_trail_count': count, 'max_particles': budget})
                   for level in levels]
            if group:
                expanded.append(row)
            else:
                expanded[index] = row
    return expanded


def _trail_instance_offsets(source, *, can_split=False):
    owner_slots = 0
    actor_sources = {}
    particle_sources = {}
    particle_strands = {}
    splits = []
    lods = source.get('particle_lods', [])
    next_emitter = len(lods)
    parameters = source.get('particle_parameters', [])
    reserved = {parameter['name'].casefold() for parameter in parameters}
    actor_targets = {parameter['name'].casefold(): parameter['actor']
                     for parameter in parameters if 'actor' in parameter}
    offsets = {}
    for parameter in parameters:
        if not (match := re.fullmatch(r'trailsourceoffset([0-9]{1,10})', parameter['name'].casefold())):
            continue
        index = int(match[1])
        if 'vector' in parameter:
            offsets.setdefault(index, tuple(float(axis or 0) for axis in parameter['vector']))
        elif 'scalar' in parameter:
            offsets.setdefault(index, (float(parameter['scalar'] or 0), 0.0, 0.0))

    trail_sources = [row[0]['trail_source'] for row in lods
                     if row and row[0] and row[0].get('trail_source')]
    reserved.update(trail['name'].casefold() for trail in trail_sources)
    referenced = {trail['name'].casefold() for trail in trail_sources if trail['method'] == 1}
    for index, row in enumerate(lods):
        if not row or not row[0] or not (trail := row[0].get('trail')):
            continue
        level = row[0]
        settings = level.get('trail_source') or {}
        count = settings.get('offset_count', 0)
        if not count:
            continue
        if settings['method'] == 0:
            owner_slots = max(owner_slots, min(count, max(1, trail['max_trail_count'])))
        elif settings['method'] in (1, 2):
            slots = _trail_source_offsets(level, offsets)
            if settings['method'] == 1:
                if any(map(any, slots)) and any(lod and lod['local_space'] for lod in row):
                    unreal.log_warning(f'UE3 particle effect {source["particle_system"]}, emitter {index}: '
                                       'particle trail offsets require a world-space Ribbon')
                    continue
                if len(set(slots)) == 1:
                    particle_sources[index] = slots[0]
                elif getattr(unreal, 'UnrealizerRibbonOffsets', None) is not None:
                    particle_strands[index] = tuple(slots)
                else:
                    unreal.log_warning(f'UE3 particle effect {source["particle_system"]}, emitter {index}: '
                                       'distinct particle trail offsets require the UnrealizerKismet runtime module')
                continue

            name = settings['name']
            receiver_id = actor_targets.get(name.casefold())
            if receiver_id is None and any(map(any, slots)):
                unreal.log_warning(f'UE3 particle effect {source["particle_system"]}, emitter {index}: '
                                   f'actor parameter {name} has no placed source')
                continue
            groups = {}
            total = max(1, trail['max_trail_count'])
            repeats, remainder = divmod(total, len(slots))
            for slot, offset in enumerate(slots):
                groups[offset] = groups.get(offset, 0) + repeats + (slot < remainder)
            indices = [index]
            if len(groups) > 1:
                limit = trail['max_particles']
                can_split_lod = (
                    can_split and level.get('trail_spawn')
                    and (level.get('emitter_name') or '').casefold() not in referenced
                    and (limit <= 0 or limit >= 2 * total)
                    and all(lod and lod.get('trail') == trail and lod.get('trail_source') == settings
                            for lod in row)
                )
                if not can_split_lod:
                    unreal.log_warning(f'UE3 particle effect {source["particle_system"]}, emitter {index}: '
                                       'could not preserve distinct offsets on trails sharing an actor source')
                    continue
                splits.append((index, tuple(groups.values())))
                indices.extend(range(next_emitter, next_emitter + len(groups) - 1))
                next_emitter += len(groups) - 1
            for emitter_index, offset in zip(indices, groups):
                alias = name
                if any(offset):
                    alias = f'UnrealizerTrailActor_{emitter_index}'
                    while alias.casefold() in reserved:
                        alias += '_'
                    reserved.add(alias.casefold())
                actor_sources[emitter_index] = (alias, receiver_id, offset)
    owner_offsets = tuple(sorted((index, offset) for index, offset in offsets.items() if index < owner_slots))
    return owner_offsets, actor_sources, tuple(particle_sources.items()), tuple(splits), tuple(particle_strands.items())


def _particle_import_class(name):
    return getattr(unreal, 'Unrealizer' + name, None) or getattr(unreal, 'UT' + name, None)


def _source_color(rgba):
    red, green, blue, alpha = rgba
    return unreal.Color(r=red, g=green, b=blue, a=alpha)


def _particle_asset(destination, name, template, source, build_material, world_scale=1.0,
                    build_mesh=None, *, trail_offsets=(), actor_trail_names=(), particle_trail_offsets=(),
                    split_trails=(), particle_strand_offsets=()):
    """Apply the supported UE3 distributions per LOD on a destination-owned Cascade asset."""
    lods = source.get('particle_lods', [])
    bridge = _particle_import_class('ParticleImportTools')
    if not lods or destination is None or bridge is None or not hasattr(bridge, 'apply_imported_lod'):
        return template, False

    if split_trails and template is None:
        lods = _split_actor_trail_lods(lods, split_trails)

    emitter_names = [(row[0].get('emitter_name') or '').casefold() if row and row[0] else ''
                     for row in lods]
    trail_settings = {}
    instance_offsets = dict(trail_offsets)
    actor_names = dict(actor_trail_names)
    particle_offsets = dict(particle_trail_offsets)
    strand_offsets = dict(particle_strand_offsets)
    module_owner = unreal.new_object(unreal.ParticleSystem) if strand_offsets else None
    supports_color_parameter = bridge == getattr(unreal, 'UnrealizerParticleImportTools', None)

    def needs_template(level, emitter_index):
        if level is None or (level.get('color_parameter') and not supports_color_parameter):
            return True
        # Older map.json files mark all external sources with offsets this way.
        return level['requires_template'] and (
            (emitter_index not in actor_names and emitter_index not in particle_offsets
             and emitter_index not in strand_offsets)
            or level.get('unsupported_modules') != ['ParticleModuleTrailSource']
        )

    for emitter_index, levels in enumerate(lods):
        first = levels[0] if levels else None
        if not first or not first.get('trail'):
            if template is None and any(level and level.get('trail') for level in levels):
                return None, False
            continue
        trail = first['trail']
        spawn = first.get('trail_spawn')
        trail_source = first.get('trail_source') or {}
        fields = ('trail', 'trail_spawn', 'trail_source', 'trail_source_strength')
        # Ribbon selects its spawning and source modules from LOD 0.
        compatible = all(not needs_template(level, emitter_index)
                         and all(level.get(field) == first.get(field) for field in fields)
                         for level in levels)
        offset_count = trail_source.get('offset_count', 0)
        method = trail_source.get('method', 0 if first.get('trail_source_strength') else -1)
        if offset_count and method == 1:
            compatible &= emitter_index in particle_offsets or emitter_index in strand_offsets
        if offset_count and method == 2:
            compatible &= emitter_index in actor_names
        if trail_source.get('method') == 1:
            source_name = trail_source['name'].casefold()
            unique = emitter_names.count(source_name) == 1 and source_name != emitter_names[emitter_index]
            if not unique:
                unreal.log_warning(f'UE3 particle effect {name} has no unique trail source {trail_source["name"]}')
            compatible &= unique
        if not compatible or _particle_import_class('ImportedParticleTrail') is None:
            if template is None:
                return None, False
            continue
        spacing = 0.0
        if spawn:
            low, high = spawn['distance']
            min_count, max_count = spawn['count']
            if (not 0 < low < high or not 0 < min_count <= max_count
                    or not math.isclose(min_count / low, max_count / high, rel_tol=1e-5)):
                if template is None:
                    return None, False
                continue
            spacing = low / min_count
        factor = max(1, trail['tessellation_factor'])
        full_distance = trail['tessellation_distance'] or spacing
        max_trail_count = max(1, trail['max_trail_count'])
        offsets = []
        if offset_count and method == 0:
            slots = _trail_source_offsets(first, instance_offsets)
            # In world space Cascade transforms these offsets by the component's
            # rotation and scale, including the scale already applied to the map.
            offset_scale = world_scale if first['local_space'] else 1.0
            offsets = [unreal.Vector(*slots[index % len(slots)]) * offset_scale
                       for index in range(max_trail_count)]
        settings = _particle_import_class('ImportedParticleTrail')()
        settings.set_editor_properties({
            'enabled': True,
            'max_trail_count': max_trail_count,
            'max_particles': max(0, trail['max_particles']),
            'tessellation_factor': factor,
            'tessellation_step': full_distance * world_scale / factor,
            'clip_source_segment': trail['clip_source_segment'],
            'render_geometry': trail['render_geometry'],
            'spawn_spacing': spacing * world_scale,
            'source_method': method,
            'source_name': actor_names.get(emitter_index, trail_source.get('name') or ''),
            'source_selection': trail_source.get('selection', 1),
            'source_strength': trail_source.get('strength') or first.get('trail_source_strength') or [],
            'source_offsets': offsets,
            'particle_source_offset': unreal.Vector(*particle_offsets.get(emitter_index, (0.0, 0.0, 0.0)))
            * world_scale,
        })
        if emitter_index in strand_offsets:
            offset_module = unreal.new_object(unreal.UnrealizerRibbonOffsets, outer=module_owner)
            offset_module.set_editor_property('offsets', [
                unreal.Vector(*offset) * world_scale for offset in strand_offsets[emitter_index]
            ])
            settings.set_editor_property('particle_trail_offset_module', offset_module)
        trail_settings[emitter_index] = settings

    inputs = []
    section_materials = {}
    if template is None:
        lod_count = len(lods[0])
        if build_material is None or not 1 <= lod_count <= 8:
            return None, False
        for emitter_index, levels in enumerate(lods):
            if len(levels) != lod_count or any(needs_template(level, emitter_index) for level in levels):
                return None, False
            profile = levels[0]
            mesh_index = profile.get('mesh')
            if any(level.get('mesh') != mesh_index for level in levels):
                return None, False
            if any(level.get('beam') != profile.get('beam') for level in levels):
                return None, False
            if any(level.get('mesh_alignment') != profile.get('mesh_alignment') for level in levels):
                return None, False
            slot = profile['material_slot']
            if mesh_index is not None and profile.get('mesh_section_materials'):
                slot = profile['mesh_section_materials'][0]
                for lod_index, level in enumerate(levels):
                    materials = [build_material(section) for section in level.get('mesh_section_materials', [])]
                    if not materials or any(material is None for material in materials):
                        return None, False
                    section_materials[emitter_index, lod_index] = materials
            rate = profile.get('spawn_rate')
            if (slot is None or (not profile.get('spawn_rate_parameter') and (not rate or min(rate) < 0))
                    or not profile.get('lifetime') or min(profile['lifetime']) < 0):
                return None, False
            mesh = None
            if mesh_index is not None:
                mesh = build_mesh(mesh_index) if build_mesh is not None else None
                if mesh is None:
                    unreal.log_warning(f'Could not import mesh {mesh_index} for UE3 particle effect {name}')
                    return None, False
            material = build_material(slot)
            if material is None:
                return None, False
            inputs.append((profile, material, mesh))

    assets = unreal.EditorAssetLibrary
    asset_name = 'PS_UE3_' + re.sub(r'[^A-Za-z0-9_]', '_', name)
    if trail_offsets or actor_trail_names or particle_trail_offsets or split_trails or particle_strand_offsets:
        # Actor offsets live on the placed source points. The asset only stores their parameter names.
        variant = (trail_offsets, actor_trail_names) if actor_trail_names else trail_offsets
        if particle_trail_offsets:
            variant = (variant, particle_trail_offsets)
        if split_trails:
            variant = (variant, split_trails)
        if particle_strand_offsets:
            variant = (variant, particle_strand_offsets)
        data = json.dumps(variant, separators=(',', ':')).encode('ascii')
        asset_name += '_Offset_' + hashlib.sha256(data).hexdigest()[:16]
    folder = destination + '/Particles'
    path = f'{folder}/{asset_name}'
    if assets.does_asset_exist(path):
        system = unreal.load_asset(path)
    elif template is not None:
        system = assets.duplicate_loaded_asset(template, path)
    else:
        tools = unreal.AssetToolsHelpers.get_asset_tools()
        system = tools.create_asset(asset_name, folder, unreal.ParticleSystem, unreal.ParticleSystemFactoryNew())
    if not isinstance(system, unreal.ParticleSystem):
        raise RuntimeError(f'Could not create source particle asset {path}')

    for index, (profile, material, mesh) in enumerate(inputs):
        basic = _particle_import_class('ImportedParticleSettings')()
        basic.set_editor_properties({
            'emitter_name': profile.get('emitter_name') or '',
            'rate': (profile['spawn_rate'] or [0.0])[0],
            'lifetime': unreal.Vector2D(*profile['lifetime']),
        })
        if not bridge.configure_emitter(system, material, mesh, basic, index > 0, len(lods[index])):
            raise RuntimeError(f'Could not construct emitter {index} for {path}')

    def curve_entries(keys):
        entries = []
        for key in keys:
            point = _particle_import_class('ImportedParticleCurveKey')()
            point.set_editor_properties({
                'time': key['time'], 'value': unreal.Vector(*key['value']),
                'arrive_tangent': unreal.Vector(*key['arrive']), 'leave_tangent': unreal.Vector(*key['leave']),
                'mode': key['mode'],
            })
            entries.append(point)
        return entries

    def scaled_range(values):
        return [value * world_scale for value in values]

    def scaled_vectors(values):
        return [unreal.Vector(*scaled_range(value)) for value in values]

    def axes(flags):
        return unreal.IntVector(*(int(flag) for flag in flags))

    def beam_distribution(source, scale):
        def scaled_curve(keys, endpoint=None):
            return curve_entries([
                {**key, **{field: [v * scale for v in (key[field] if endpoint is None else key[field][endpoint])]
                            for field in ('value', 'arrive', 'leave')}}
                for key in keys])

        result = _particle_import_class('ImportedBeamDistribution')()
        if 'range' in source:
            result.set_editor_property('range', [
                unreal.Vector(*(v * scale for v in endpoint)) for endpoint in source['range']])
        elif 'curve' in source:
            result.set_editor_property('curve', scaled_curve(source['curve']))
        elif 'vector_uniform_curve' in source:
            curve = source['vector_uniform_curve']
            result.set_editor_properties({
                'curve': scaled_curve(curve['keys'], 0),
                'uniform_curve_second': scaled_curve(curve['keys'], 1),
                'locked_axes': unreal.IntPoint(*curve['locked_axes']),
                'mirror_flags': unreal.IntVector(*curve['mirror_flags']),
                'use_extremes': curve['use_extremes'],
            })
        else:
            parameter = source['vector_parameter']
            result.set_editor_properties({
                'parameter_name': parameter['name'],
                'parameter_constant': unreal.Vector(*(v * scale for v in parameter['constant'])),
            })
        return result

    def beam_settings(struct_type, source, distributions, lengths=()):
        parsed = struct_type()
        properties = dict(source)
        for field, scale in distributions.items():
            value = properties.pop(field, None)
            if value is not None:
                properties[field] = beam_distribution(value, scale)
        properties.update({field: source[field] * world_scale for field in lengths})
        parsed.set_editor_properties(properties)
        return parsed

    def spawn_volume(source):
        primitive = _particle_import_class('ImportedParticleSphere')()
        primitive.set_editor_properties({
            'radius': scaled_range(source['radius']),
            'center': scaled_vectors(source['center']),
            'positive': axes(source['positive']),
            'negative': axes(source['negative']),
            'surface_only': source['surface_only'],
            'velocity_scale': source['velocity_scale'] or [],
        })
        return primitive

    any_imported = False
    for emitter_index, levels in enumerate(lods):
        for lod_index, level in enumerate(levels):
            if level is None:
                continue
            settings = _particle_import_class('ImportedParticleLOD')()
            settings.set_editor_properties({
                'enabled': level['enabled'],
                'local_space': level['local_space'],
                'duration': level['duration'],
                'duration_low': -1.0 if level['duration_low'] is None else level['duration_low'],
                'delay': level['delay'],
                'loops': level['loops'],
                'sub_uv': unreal.IntVector(*level['sub_uv']),
                'random_image_time': level['random_image_time'],
                'screen_alignment': -1 if level.get('screen_alignment') is None else level['screen_alignment'],
                'axis_lock': level.get('axis_lock', -1),
                'mesh_alignment': level.get('mesh_alignment', -1),
                'mesh_section_materials': section_materials.get((emitter_index, lod_index), []),
                'mesh_rotation_inherits_parent': level.get('mesh_rotation_inherits_parent', False),
                'mesh_rotation': [unreal.Vector(*entry) for entry in level.get('mesh_rotation') or []],
                'mesh_rotation_rate': [unreal.Vector(*entry) for entry in level.get('mesh_rotation_rate') or []],
                'sub_uv_real_time': level.get('sub_uv_real_time', False),
                'color_scale_emitter_time': level.get('color_scale_emitter_time', False),
                'clamp_alpha_over_life': -1 if level.get('clamp_alpha_over_life') is None
                else int(level['clamp_alpha_over_life']),
                'size_over_life_axes': unreal.IntVector(
                    *(-1 if flag is None else int(flag) for flag in level.get('size_over_life_axes', [None] * 3))),
                **{key: curve_entries(level.get(key, []))
                   for key in ('sub_uv_index', 'color_over_life', 'alpha_over_life', 'size_over_life',
                               'color_scale_over_life', 'alpha_scale_over_life', 'size_scale')},
                **{key: level.get(key) or [] for key in ('spawn_rate', 'lifetime', 'alpha',
                                                        'rotation', 'rotation_rate')},
                **{key: [unreal.Vector(*entry)
                         for entry in level[key] or []]
                   for key in ('size', 'location', 'velocity', 'acceleration', 'color')},
            })
            if sphere := level.get('sphere'):
                settings.set_editor_property('sphere', spawn_volume(sphere))
            if supports_color_parameter and (parameter := level.get('color_parameter')):
                settings.set_editor_properties({
                    'has_color_parameter': True,
                    'color_parameter_name': parameter['name'],
                    'color_parameter_default': _source_color(parameter['default_color']),
                })
            for field in ('spawn_rate_parameter', 'alpha_scale_over_life_parameter'):
                if parameter := level.get(field):
                    scalar = _particle_import_class('ImportedParticleScalarParameter')()
                    scalar.set_editor_properties(parameter)
                    settings.set_editor_property(field, scalar)
            if parameter := level.get('size_scale_parameter'):
                vector = _particle_import_class('ImportedParticleVectorParameter')()
                vector.set_editor_properties({
                    **parameter,
                    **{field: unreal.Vector(*parameter[field])
                       for field in ('constant', 'min_input', 'max_input', 'min_output', 'max_output')},
                    'mode': unreal.IntVector(*parameter['mode']),
                })
                settings.set_editor_property('size_scale_parameter', vector)
            if cylinder := level.get('cylinder'):
                primitive = _particle_import_class('ImportedParticleCylinder')()
                primitive.set_editor_properties({
                    'volume': spawn_volume(cylinder),
                    'height': scaled_range(cylinder['height']),
                    'height_axis': cylinder['height_axis'],
                    'radial_velocity': cylinder['radial_velocity'],
                })
                settings.set_editor_property('cylinder', primitive)
            if point := level.get('point_attractor'):
                attractor = _particle_import_class('ImportedParticlePointAttractor')()
                attractor.set_editor_properties({
                    **point,
                    'position': scaled_vectors(point['position']),
                    'range': scaled_range(point['range']),
                    'strength': scaled_range(point['strength']),
                    'positive': axes(point['positive']),
                    'negative': axes(point['negative']),
                })
                settings.set_editor_property('point_attractor', attractor)
            if collision := level.get('collision'):
                module = _particle_import_class('ImportedParticleCollision')()
                module.set_editor_properties({
                    **collision,
                    'damping': [unreal.Vector(*entry) for entry in collision['damping']],
                    'rotation_damping': [unreal.Vector(*entry) for entry in collision['rotation_damping']],
                })
                settings.set_editor_property('collision', module)
            if emitter_index in trail_settings:
                settings.set_editor_property('trail', trail_settings[emitter_index])
            if beam := level.get('beam'):
                settings.set_editor_property('beam', beam_settings(
                    _particle_import_class('ImportedBeam'), beam, {'distance': world_scale, 'taper_factor': 1.0, 'taper_scale': 1.0},
                    ('texture_tile_distance', 'speed')))
            for name in ('beam_source', 'beam_target'):
                if endpoint := level.get(name):
                    settings.set_editor_property(name, beam_settings(
                        _particle_import_class('ImportedBeamEndpoint'), endpoint,
                        {'position': world_scale, 'tangent': 1.0, 'strength': world_scale}, ('lock_radius',)))
            if noise := level.get('beam_noise'):
                settings.set_editor_property('beam_noise', beam_settings(
                    _particle_import_class('ImportedBeamNoise'), {**noise, 'apply_scale': noise['scale'] is not None},
                    {'range': world_scale, 'range_scale': 1.0, 'speed': world_scale,
                     'tangent_strength': world_scale, 'scale': 1.0}, ('lock_radius', 'frequency_distance')))
            if level.get('bursts') is not None:
                bursts = []
                for entry in level['bursts']:
                    burst = _particle_import_class('ImportedParticleBurst')()
                    burst.set_editor_properties(entry)
                    bursts.append(burst)
                settings.set_editor_properties({'has_bursts': True, 'bursts': bursts,
                                                'interpolated_bursts': level['interpolated_bursts']})
            slot = level['material_slot']
            material = build_material(slot) if slot is not None and build_material is not None else None
            if (level.get('beam') is not None or emitter_index in trail_settings) and isinstance(material, unreal.Material):
                unreal.MaterialEditingLibrary.set_material_usage(material, unreal.MaterialUsage.MATUSAGE_BEAM_TRAILS)
            if bridge.apply_imported_lod(system, emitter_index, lod_index, material, settings):
                any_imported = True
            else:
                if (emitter_index, lod_index) in section_materials:
                    raise RuntimeError(f'Could not match sections for UE3 particle effect {name}, '
                                       f'emitter {emitter_index}, LOD {lod_index}')
                unreal.log_warning(f'UE3 particle profile {name} has no match for emitter {emitter_index} LOD {lod_index}')
    if any_imported:
        settings = source.get('particle_settings') or {}
        distances = [distance * world_scale for distance in settings.get('lod_distances', [])]
        check_time = settings.get('lod_check_time')
        bridge.rebuild_imported_system(system, settings.get('warmup', 0.0), distances,
                                       -1.0 if check_time is None else check_time,
                                       settings.get('direct_lod', False))
        return system, True
    return template, False


def _attach_trail_source(editor, receiver, offset):
    point = editor.spawn_actor_from_class(unreal.TargetPoint, receiver.get_actor_location())
    if point is None:
        raise RuntimeError(f'Could not create UE3 trail source for {receiver.get_name()}')
    root = point.get_editor_property('root_component')
    root.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
    snap = unreal.AttachmentRule.SNAP_TO_TARGET
    if not point.attach_to_actor(receiver, '', snap, snap, snap, False):
        editor.destroy_actor(point)
        raise RuntimeError(f'Could not attach UE3 trail source to {receiver.get_name()}')
    point.set_actor_relative_location(unreal.Vector(*offset), False, True)
    point.set_actor_label(f'UE3 trail source for {receiver.get_actor_label()}')
    point.set_folder_path('Unrealizer/Particles')
    return point


def _import_particle_emitters(editor, sources, particle_systems, build_particle_material=None, *,
                              destination=None, world_scale=1.0, mesh_root=None, receivers=None):
    sources = [source for source in sources if source.get('particle_system')]
    if not sources:
        return []
    bindings = {name.casefold(): unreal.load_asset(path)
                for name, path in (particle_systems or {}).items()}
    if any(not isinstance(asset, unreal.ParticleSystem) for asset in bindings.values()):
        raise ValueError('particle_systems must refer to existing Cascade ParticleSystem assets')
    names = {source['particle_system'].casefold() for source in sources} - bindings.keys()
    if names:
        registry = unreal.AssetRegistryHelpers.get_asset_registry()
        registry.scan_paths_synchronous(['/Game'])
        package, _, class_name = unreal.ParticleSystem.static_class().get_path_name().partition('.')
        candidates = {}
        for asset in registry.get_assets_by_class(unreal.TopLevelAssetPath(package, class_name)):
            key = str(asset.asset_name).casefold()
            if key in names:
                candidates.setdefault(key, []).append(asset)
        bindings.update({key: matches[0].get_asset() for key, matches in candidates.items() if len(matches) == 1})
    imported = []
    placements = dict(receivers or {})
    pending = []
    configured = {}
    meshes = {}

    def build_mesh(index):
        if index not in meshes:
            meshes[index] = _particle_mesh(mesh_root, destination, index) if mesh_root is not None else None
        return meshes[index]

    for source in sources:
        name = source['particle_system']
        original = bindings.get(name.casefold())
        trail_offsets, actor_sources, particle_offsets, split_trails, strand_offsets = _trail_instance_offsets(
            source, can_split=original is None)
        actor_names = tuple((index, binding[0]) for index, binding in actor_sources.items())
        key = (name.casefold(), trail_offsets, actor_names, particle_offsets, split_trails, strand_offsets)
        if key not in configured:
            configured[key] = _particle_asset(destination, name, original, source,
                                              build_particle_material, world_scale, build_mesh,
                                              trail_offsets=trail_offsets, actor_trail_names=actor_names,
                                              particle_trail_offsets=particle_offsets, split_trails=split_trails,
                                              particle_strand_offsets=strand_offsets)
        template, restored = configured[key]
        if template is None:
            continue
        pitch, yaw, roll = (value * (360.0 / 65536.0) for value in source['rotation'])
        actor = editor.spawn_actor_from_class(
            unreal.Emitter, unreal.Vector(*source['location']), unreal.Rotator(pitch=pitch, yaw=yaw, roll=roll))
        if actor is None:
            raise RuntimeError(f'Could not place UE3 emitter {source["id"]}')
        actor.set_actor_label(f'UE3 {source["particle_system"]}_{source["id"]}')
        actor.tags = [*actor.tags, f'UnrealizerEmitter_{source["id"]}']
        scale = source.get('particle_scale', 1.0)
        actor.set_actor_scale3d(unreal.Vector(scale, scale, scale))
        component = actor.get_component_by_class(unreal.ParticleSystemComponent)
        if 'particle_auto_activate' in source:
            component.set_editor_property('auto_activate', source['particle_auto_activate'])
        vector_parameters = {
            parameter['name'].casefold()
            for row in source.get('particle_lods', []) for level in row if level is not None
            for kind in ('beam_source', 'beam_target')
            if (parameter := level.get(kind, {}).get('position', {}).get('vector_parameter'))
        }
        for parameter in source.get('particle_parameters', []):
            name = parameter['name']
            if 'scalar' in parameter:
                component.set_float_parameter(name, parameter['scalar'])
            elif 'vector' in parameter:
                scale = world_scale if name.casefold() in vector_parameters else 1.0
                component.set_vector_parameter(name, unreal.Vector(*(v * scale for v in parameter['vector'])))
            elif 'color' in parameter:
                color = unreal.MathLibrary.conv_color_to_linear_color(_source_color(parameter['color']))
                component.set_color_parameter(name, color)
        imported.append(actor)
        placements[source['id']] = actor
        pending.append((source, component, template, restored, actor_sources))

    # All emitter placements exist before assigning an actor parameter, even when
    # the receiver occurs later in the UE3 level's actor array.
    bridge = _particle_import_class('ParticleImportTools')
    anchors = {}
    for source, component, template, restored, actor_sources in pending:
        actor_parameters = [(parameter['name'], parameter['actor'], None)
                            for parameter in source.get('particle_parameters', []) if 'actor' in parameter]
        if restored:
            actor_parameters.extend((name, receiver, offset) for name, receiver, offset in actor_sources.values()
                                    if any(offset))
        for name, receiver_id, offset in actor_parameters:
            receiver = placements.get(receiver_id)
            if receiver is None:
                unreal.log_warning(f'UE3 particle effect {source["particle_system"]}: '
                                   f'actor {receiver_id} for {name} is unavailable')
                continue
            if offset is not None:
                key = (receiver.get_path_name(), offset)
                if key not in anchors:
                    anchors[key] = _attach_trail_source(editor, receiver, offset)
                receiver = anchors[key]
            if bridge is not None and hasattr(bridge, 'bind_imported_actor_parameter'):
                bridge.bind_imported_actor_parameter(component, name, receiver)
            else:
                component.get_owner().set_actor_parameter(name, receiver)
        component.set_template(template)
        if not restored and build_particle_material is not None and source.get('particle_materials'):
            if component.get_num_materials() == source['particle_emitter_count']:
                for emitter, slot in source['particle_materials']:
                    component.set_material(emitter, build_particle_material(slot))
            else:
                unreal.log_warning(f'UE3 particle materials skipped for {source["particle_system"]}: emitter count differs')
    return imported


def _convex_shapes(hulls):
    options = unreal.GeometryScriptCollisionFromMeshOptions()
    options.method = unreal.GeometryScriptCollisionGenerationMethod.CONVEX_HULLS
    options.auto_detect_spheres = False
    options.auto_detect_boxes = False
    options.auto_detect_capsules = False
    options.simplify_hulls = False
    options.remove_fully_contained_shapes = False
    options.emit_transaction = False

    shapes = unreal.GeometryScriptSimpleCollision()
    for hull in hulls:
        buffers = unreal.GeometryScriptSimpleMeshBuffers()
        buffers.vertices = [unreal.Vector(*v) for v in hull['vertices']]
        buffers.triangles = [unreal.IntVector(*t) for t in hull['triangles']]
        mesh = unreal.DynamicMesh()
        mesh.append_buffers_to_mesh(buffers)
        hull_shape = unreal.GeometryScript_Collision.generate_collision_from_mesh(mesh, options)
        if hull_shape.get_simple_collision_shape_count() != 1:
            raise ValueError('A source convex hull did not produce one simple collision shape')
        shapes.combine_simple_collision(hull_shape)
    return shapes


def _additive_materials(assets, gltf):
    native_key = 'unrealizer_ue3_blend'
    used = {primitive['material'] for index in assets for primitive in gltf['meshes'][index]['primitives']
            if 'material' in primitive}
    expected = {index for index in used
                if gltf['materials'][index].get('extras', {}).get(native_key) == 'additive'}
    if not expected:
        return []

    additive = {}
    inspected = set()
    for mesh in assets.values():
        for entry in mesh.get_editor_property('static_materials'):
            mat = entry.get_editor_property('material_interface')
            if not isinstance(mat, unreal.MaterialInstanceConstant) or mat.get_path_name() in inspected:
                continue
            inspected.add(mat.get_path_name())
            data = mat.get_editor_property('asset_import_data')
            if not isinstance(data, unreal.InterchangeAssetImportData):
                continue
            # The factory UID keeps the original glTF material index despite renamed assets.
            match = re.search(r'_material_(\d+)$', data.get_editor_property('node_unique_id'))
            if match and (index := int(match.group(1))) in expected:
                if additive.setdefault(index, mat) != mat:
                    raise RuntimeError(f'Interchange split glTF material {index} across imported assets')
    if additive.keys() != expected:
        raise RuntimeError(f'Could not locate imported additive material slots {sorted(expected - additive.keys())}')
    return list(additive.values())


def _spotlight_ranges(gltf):
    extension = 'KHR_lights_punctual'
    lights = gltf.get('extensions', {}).get(extension, {}).get('lights', [])
    ranges = {}
    for index, node in enumerate(gltf['nodes']):
        punctual = node.get('extensions', {}).get(extension)
        if punctual is None:
            continue
        light = lights[punctual['light']]
        if light['type'] == 'spot' and 'range' in light:
            ranges[index] = light['range'] * 100.0  # metres to centimetres
    return ranges


def _apply_light_rendering(component, settings, source):
    shadows = {name: settings[name] for name in ('cast_shadows', 'cast_static_shadows', 'cast_dynamic_shadows')
               if name in settings}
    falloff = settings.get('falloff_exponent')
    local = isinstance(component, unreal.PointLightComponent)
    legacy_falloff = falloff is not None and local
    if shadows:
        component.set_editor_properties(shadows)
    if legacy_falloff:
        component.set_editor_properties({
            'use_inverse_squared_falloff': False,
            'intensity_units': unreal.LightUnits.UNITLESS,
            'light_falloff_exponent': falloff,
            'intensity': source['intensity'],
        })
    return bool(shadows), legacy_falloff


def _attach_imported_lights(gltf, by_node, lights, lifts, world_scale):
    parents = {export: component.get_owner() for index, component in by_node.items()
               if (export := gltf['nodes'][index].get('extras', {}).get('unrealizer_source_export'))
               is not None and export not in lifts}
    parents.update(lifts)
    for index, light in lights.items():
        parents[gltf['nodes'][index]['extras']['unrealizer_source_export']] = light

    applied = 0
    source_lights = gltf.get('extensions', {}).get('KHR_lights_punctual', {}).get('lights', [])
    for index, node in enumerate(gltf['nodes']):
        extras = node.get('extras', {})
        if 'unrealizer_base_export' not in extras:
            continue
        actor = lights.get(index)
        base = parents.get(extras['unrealizer_base_export'])
        if actor is None or base is None or base == actor:
            unreal.log_warning(f'Could not resolve UE3 light attachment on node {index}')
            continue

        component = actor.get_component_by_class(unreal.LightComponent)
        component.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
        light = source_lights[node['extensions']['KHR_lights_punctual']['light']]
        if 'range' in light:
            component.set_editor_property('attenuation_radius', light['range'] * 100.0 * world_scale)
        keep_world = unreal.AttachmentRule.KEEP_WORLD
        if not actor.attach_to_actor(base, '', keep_world, keep_world, keep_world, False):
            unreal.log_warning(f'Could not attach UE3 light on node {index} to {base.get_name()}')
            continue
        applied += 1
    return applied


def _transparent_meshes(gltf):
    materials = gltf.get('materials', [])
    blended = {i for i, mat in enumerate(materials)
               if mat.get('alphaMode') == 'BLEND'
               or mat.get('extras', {}).get('unrealizer_ue3_blend') == 'additive'}
    return {i for i, mesh in enumerate(gltf['meshes'])
            if any(primitive.get('material') in blended for primitive in mesh['primitives'])}


def _hidden_surface_material(destination):
    name = 'M_UE3_RemoveSurface'
    path = f'{destination}/{name}'
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        return unreal.load_asset(path)
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    material = tools.create_asset(name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if material is None:
        raise RuntimeError(f'Could not create {path}')
    material.set_editor_property('blend_mode', unreal.BlendMode.BLEND_MASKED)
    material.set_editor_property('shading_model', unreal.MaterialShadingModel.MSM_UNLIT)
    library = unreal.MaterialEditingLibrary
    mask = library.create_material_expression(material, unreal.MaterialExpressionConstant, -260, 100)
    mask.set_editor_property('r', 0.0)
    if not library.connect_material_property(mask, '', unreal.MaterialProperty.MP_OPACITY_MASK):
        raise RuntimeError(f'Could not connect invisible surface mask in {path}')
    return material


def _hide_removed_surfaces(components, gltf, destination, material_index):
    hidden = set()
    for index, source in enumerate(gltf['materials']):
        pbr = source.get('pbrMetallicRoughness', {})
        if (source.get('alphaMode') == 'MASK' and 'baseColorTexture' not in pbr
                and pbr.get('baseColorFactor', [1.0] * 4)[3] < source.get('alphaCutoff', 0.5)):
            hidden.add(index)
    if not hidden:
        return
    material = _hidden_surface_material(destination)
    for component in components.values():
        mesh = component.static_mesh
        for index in range(component.get_num_materials()):
            if material_index(mesh.get_material(index)) in hidden:
                # The BSP lighting replacement also reads these overrides.
                component.set_material(index, material)


def _orient_brush_triangles(positions, triangles):
    if not triangles:
        return triangles
    # UE3 BSP polygons use conventional outward winding. Geometry Script uses
    # the reversed cross product. Check each closed brush after its transform,
    # which can mirror the source winding.
    origin = positions[triangles[0].x]
    relative = [point - origin for point in positions]
    dot, cross = unreal.MathLibrary.dot_vector_vector, unreal.MathLibrary.cross_vector_vector
    signed_volume = math.fsum(dot(relative[t.x], cross(relative[t.y], relative[t.z])) for t in triangles)
    if signed_volume > 0.0:
        return [unreal.IntVector(t.x, t.z, t.y) for t in triangles]
    return triangles


def _create_brush_volume(world, polygons, label, volume_type):
    positions, triangles, indices = [], [], {}
    for polygon in polygons:
        face = []
        for point in polygon:
            key = tuple(point)
            if key not in indices:
                indices[key] = len(positions)
                positions.append(unreal.Vector(*point))
            face.append(indices[key])
        triangles.extend(unreal.IntVector(face[0], face[i], face[i + 1])
                         for i in range(1, len(face) - 1)
                         if len({face[0], face[i], face[i + 1]}) == 3)
    if not triangles:
        return None
    buffers = unreal.GeometryScriptSimpleMeshBuffers()
    buffers.vertices = positions
    buffers.triangles = _orient_brush_triangles(positions, triangles)
    mesh = unreal.DynamicMesh()
    mesh.append_buffers_to_mesh(buffers)
    options = unreal.GeometryScriptCreateNewVolumeFromMeshOptions()
    options.volume_type = volume_type
    options.auto_simplify = False
    volume, *_ = unreal.GeometryScript_NewAssetUtils.create_new_volume_from_mesh(
        mesh, world, unreal.Transform(), label, options)
    if volume is None:
        raise RuntimeError(f'Could not create UE3 brush volume {label}')
    volume.set_actor_label(label)
    return volume


def _scale_world_settings(sidecar, scale):
    """Convert source distances, keeping time, angles, UVs and colors intact."""
    for actor in sidecar.get('map_actors', []):
        actor['location'] = [value * scale for value in actor['location']]
        if 'brush_faces' in actor:
            actor['brush_faces'] = [[[value * scale for value in point] for point in face]
                                    for face in actor['brush_faces']]
        if motion := actor.get('lift_motion'):
            motion['displacement'] = [value * scale for value in motion['displacement']]
        if decal := actor.get('decal'):
            decal['location'] = [value * scale for value in decal['location']]
            for key in ('width', 'height', 'near_plane', 'far_plane'):
                decal[key] *= scale
        if actor.get('particle_system'):
            actor['particle_scale'] = actor.get('particle_scale', 1.0) * scale

    for layer in sidecar.get('height_fog', []):
        for key in ('height', 'start_distance', 'extinction_distance'):
            layer[key] *= scale
        layer['density'] /= scale
    for key in ('fog_sheets', 'light_beams'):
        for profile in sidecar.get(key, {}).values():
            profile['distance'] *= scale
            profile['world_scale'] = scale
    if slime := sidecar.get('liquids', {}).get('slime'):
        slime['terminal_velocity'] *= scale


def _music_key(name):
    name = re.sub(r'^(?:a_)?music_', '', name.casefold())
    return re.sub(r'_(?:dm|tdm|duel|ctf|war|vctf)$', '', name)


def apply_world_settings(world, source, world_scale, music_assets=None):
    """Apply UE3 settings when importing or updating an existing level."""
    settings = world.get_world_settings()
    result = {}
    if 'kill_z' in source:
        kill_z = source['kill_z'] * world_scale
        if not math.isfinite(kill_z):
            raise ValueError('Scaled UE3 KillZ must be finite')
        settings.set_editor_property('kill_z', kill_z)
        result['kill_z'] = kill_z

    if source_music := source.get('music'):
        overrides = {name.casefold(): path for name, path in (music_assets or {}).items()}
        sound = None
        if path := overrides.get(source_music.casefold()):
            sound = unreal.load_asset(path)
        elif isinstance(settings, getattr(unreal, 'UTWorldSettings', ())):
            registry = unreal.AssetRegistryHelpers.get_asset_registry()
            sound_type = unreal.TopLevelAssetPath('/Script/Engine', 'SoundBase')
            key = _music_key(source_music)
            matches = [asset for asset in registry.get_assets_by_class(sound_type, True)
                       if _music_key(str(asset.asset_name)) == key]
            if len(matches) == 1:
                sound = matches[0].get_asset()
        if isinstance(settings, getattr(unreal, 'UTWorldSettings', ())) and isinstance(sound, unreal.SoundBase):
            settings.set_editor_property('music', sound)
            result['music'] = sound.get_path_name()
        else:
            result['unresolved_music'] = source_music
            unreal.log_warning(f'Could not bind UE3 level music {source_music} to a unique destination sound')

    return result


def _scale_scene_actor(actor, scale, is_mesh):
    transform = actor.get_actor_transform()
    transform.translation = transform.translation * scale
    if is_mesh:
        # Leave the mesh and its hulls in local space. The transform applies to both.
        transform.scale3d = transform.scale3d * scale
    actor.set_actor_transform(transform, False, True)

    component = actor.get_component_by_class(unreal.PointLightComponent)
    if component is not None:
        component.set_editor_property('attenuation_radius', component.get_editor_property('attenuation_radius') * scale)
        if component.get_editor_property('use_inverse_squared_falloff'):
            component.set_editor_property('intensity', component.get_editor_property('intensity') * scale ** 2)


def _player_starts(editor, actors, start_class):
    for source in actors:
        if source['class'].lower() not in ('playerstart', 'utteamplayerstart'):
            continue
        pitch, yaw, roll = (value * (360.0 / 65536.0) for value in source['rotation'])
        actor = editor.spawn_actor_from_class(
            start_class, unreal.Vector(*source['location']),
            unreal.Rotator(pitch=pitch, yaw=yaw, roll=roll))
        if actor is None:
            raise RuntimeError(f'Could not spawn player start {source["id"]}')
        actor.set_actor_label(f'{source["name"]}_{source["id"]}')
        actor.tags = [*actor.tags, 'UnrealizerPlayerStart']
        yield actor


def _align_lift_exits(world, exits, world_scale):
    if not exits or world_scale <= 1.0 or not hasattr(unreal, 'UTCharacter'):
        return False
    nav = unreal.NavigationSystemV1
    mesh = unreal.GameplayStatics.get_actor_of_class(world, unreal.RecastNavMesh)
    if mesh is None:
        return False
    scout = unreal.get_default_object(unreal.UTCharacter)
    capsule = scout.get_component_by_class(unreal.CapsuleComponent)
    half_height = capsule.get_unscaled_capsule_half_height()
    radius = mesh.get_editor_property('agent_radius')
    extent = unreal.Vector(radius, radius, half_height)
    scaled_extent = unreal.Vector(radius, radius, half_height * world_scale)
    moved = False
    for endpoint in exits:
        point = endpoint.get_actor_location()
        if nav.project_point_to_navigation(world, point, mesh, None, extent) is not None:
            continue
        floor = nav.project_point_to_navigation(world, point, mesh, None, scaled_extent)
        if floor is None or floor.z >= point.z:
            continue
        # Match the target pawn's standing height, keeping the authored XY.
        point.z = floor.z + half_height - 1.0
        if not endpoint.set_actor_location(point, False, True):
            raise RuntimeError(f'Could not align lift exit {endpoint.get_actor_label()} to navigation')
        moved = True
    return moved


def _build_navigation(editor, world, actors, world_scale, layers_per_tile, lift_exits=()):
    volumes = unreal.GameplayStatics.get_all_actors_of_class(world, unreal.NavMeshBoundsVolume)
    walkable = {'pathnode', 'playerstart', 'utteamplayerstart', 'liftcenter',
                'liftexit', 'utjumpliftexit', 'utteleporter', 'teleporter', 'utjumppad'}
    anchors = [actor['location'] for actor in actors if actor['class'].lower() in walkable]
    created = False
    if not volumes:
        if not anchors:
            return created, 0, 0
        bounds = [(min(axis), max(axis)) for axis in zip(*anchors)]
        center = unreal.Vector(*[(low + high) / 2 for low, high in bounds])
        volume = editor.spawn_actor_from_class(unreal.NavMeshBoundsVolume, center)
        if volume is None:
            raise RuntimeError('Could not create navigation bounds for the imported level')
        _, extent = volume.get_actor_bounds(False)
        if min(extent.x, extent.y, extent.z) <= 0:
            editor.destroy_actor(volume)
            raise RuntimeError('The navigation bounds volume has no brush geometry')
        volume.set_actor_scale3d(unreal.Vector(*[
            ((high - low) / 2 + margin * world_scale) / original
            for (low, high), margin, original in zip(bounds, (250, 250, 220), (extent.x, extent.y, extent.z))]))
        volume.set_actor_label('Unrealizer Navigation Bounds')
        created = True

    unreal.SystemLibrary.execute_console_command(world, 'BUILDPATHS')
    if layers_per_tile is not None:
        # The first build registers the actual nav data for the current agent.
        meshes = unreal.GameplayStatics.get_all_actors_of_class(world, unreal.RecastNavMesh)
        for mesh in meshes:
            if not mesh.get_editor_property('fixed_tile_pool_size'):
                mesh.set_editor_property('average_layers_per_tile', layers_per_tile)
        unreal.SystemLibrary.execute_console_command(world, 'BUILDPATHS')
    if _align_lift_exits(world, lift_exits, world_scale):
        unreal.SystemLibrary.execute_console_command(world, 'BUILDPATHS')
    search_extent = unreal.Vector(80, 80, 150) * world_scale
    projected = sum(unreal.NavigationSystemV1.project_point_to_navigation(
        world, unreal.Vector(*point), None, None, search_extent) is not None
                    for point in anchors)
    if anchors and not projected:
        unreal.log_warning('Navigation build could not project any source gameplay anchors')
    return created, projected, len(anchors)


def _audit_navigation_links(world, actors, links, world_scale):
    """Report source endpoints that need validation before adding path rules."""
    endpoints = {link[side] for link in links for side in ('start', 'end')}
    known = {actor['id']: actor['location'] for actor in actors if actor['id'] in endpoints}
    extent = unreal.Vector(80, 80, 150) * world_scale
    nav = unreal.NavigationSystemV1
    projected = {
        source_id for source_id, point in known.items()
        if nav.project_point_to_navigation(world, unreal.Vector(*point), None, None, extent) is not None
    }
    result = {}
    for link in links:
        counts = result.setdefault(link['kind'], {'total': 0, 'both_ends_projected': 0, 'unprojected': []})
        counts['total'] += 1
        unavailable = [link[side] for side in ('start', 'end') if link[side] not in projected]
        if unavailable:
            counts['unprojected'].append({'id': link['id'], 'endpoints': unavailable})
        else:
            counts['both_ends_projected'] += 1
    return result


def import_navigation_rules(editor, actors, links):
    """Place source endpoints for the UT path builder; it validates links against collision."""
    if not hasattr(unreal, 'UTRecastNavMesh'):
        return 0
    by_id = {actor['id']: actor for actor in actors}
    tags_by_id = {}
    for link in links:
        start, end, kind = link['start'], link['end'], link['kind']
        if kind not in ('jump', 'forced', 'proscribed') or start not in by_id or end not in by_id:
            continue
        tags_by_id.setdefault(start, set()).add(f'UnrealizerNavRule_{kind}_{end}')
        tags_by_id.setdefault(end, set())

    point_prefix = 'UnrealizerNavPoint_'
    existing = {}
    for point in editor.get_all_level_actors():
        if not isinstance(point, unreal.TargetPoint):
            continue
        for tag in point.tags:
            suffix = str(tag).removeprefix(point_prefix)
            if suffix != str(tag) and suffix.isdecimal():
                existing[int(suffix)] = point
                break

    for id_, rules in tags_by_id.items():
        location = unreal.Vector(*by_id[id_]['location'])
        point = existing.pop(id_, None)
        if point is None:
            point = editor.spawn_actor_from_class(unreal.TargetPoint, location)
            if point is None:
                raise RuntimeError(f'Could not place UE3 navigation endpoint {id_}')
            point.set_actor_label(f'UE3 navigation endpoint {id_}')
            point.set_folder_path('Unrealizer/Navigation')
        elif point.get_actor_location() != location:
            point.set_actor_location(location, False, True)
        point.tags = [f'{point_prefix}{id_}', *sorted(rules)]
    for point in existing.values():
        editor.destroy_actor(point)
    return len(tags_by_id)


def _create_decal_material(tools, root, destination, slot, source, emission=None, *, cooked=False):
    name = re.sub(r'[^a-zA-Z0-9_]', '_', source['name'])
    prefix = 'M_DecalSurface' if cooked else 'M_Decal'
    mat_name = f'{prefix}_{name}_{slot}'
    if unreal.EditorAssetLibrary.does_asset_exist(f'{destination}/{mat_name}'):
        return unreal.load_asset(f'{destination}/{mat_name}')

    mat = tools.create_asset(mat_name, destination, unreal.Material, unreal.MaterialFactoryNew())
    if mat is None:
        raise RuntimeError(f'Could not create decal material {mat_name}')
    emissive_surface = cooked and emission is not None
    masked = emissive_surface and source.get('alpha_cutoff') is not None
    coverage_property = (unreal.MaterialProperty.MP_OPACITY_MASK if masked
                         else unreal.MaterialProperty.MP_OPACITY)
    mat.set_editor_property('blend_mode', unreal.BlendMode.BLEND_MASKED if masked
                            else unreal.BlendMode.BLEND_TRANSLUCENT)
    if emissive_surface:
        mat.set_editor_property('shading_model', unreal.MaterialShadingModel.MSM_UNLIT)
    else:
        mat.set_editor_property('material_domain', unreal.MaterialDomain.MD_DEFERRED_DECAL)
    if cooked:
        mat.set_editor_property('two_sided', True)
    materials = unreal.MaterialEditingLibrary
    expr = materials.create_material_expression
    connect = materials.connect_material_expressions

    oriented_uv = None
    if not cooked:
        uv = expr(mat, unreal.MaterialExpressionTextureCoordinate, -920, -120)
        oriented_uv = expr(mat, unreal.MaterialExpressionCustom, -720, -120)
        oriented_uv.set_editor_property('description', 'UE3 decal tangent and binormal')
        oriented_uv.set_editor_property('output_type', unreal.CustomMaterialOutputType.CMOT_FLOAT2)
        oriented_uv.set_editor_property('code', 'return float2(1.0 - UV.y, UV.x);')
        uv_input = unreal.CustomInput()
        uv_input.set_editor_property('input_name', 'UV')
        oriented_uv.set_editor_property('inputs', [uv_input])
        connect(uv, '', oriented_uv, 'UV')

    if emission is not None:
        glow, coverage = emission(slot, mat, destination, uv=oriented_uv, cutoff=source.get('alpha_cutoff'))
        if not (materials.connect_material_property(glow, '', unreal.MaterialProperty.MP_EMISSIVE_COLOR)
                and coverage is not None
                and materials.connect_material_property(coverage, '', coverage_property)):
            raise RuntimeError(f'Could not connect source emissive decal {mat_name}')
        if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
            materials.recompile_material(mat)
        return mat

    texture_file = root / source['texture']
    task = unreal.AssetImportTask()
    task.filename = str(texture_file)
    task.destination_path = destination
    task.automated = True
    tools.import_asset_tasks([task])
    if len(task.imported_object_paths) != 1:
        raise RuntimeError(f'Could not import decal texture {texture_file}')
    texture = unreal.load_asset(task.imported_object_paths[0])
    texture.set_editor_property('srgb', source['srgb'])
    texture.set_editor_property('address_x', unreal.TextureAddress.TA_CLAMP)
    texture.set_editor_property('address_y', unreal.TextureAddress.TA_CLAMP)

    sample = expr(mat, unreal.MaterialExpressionTextureSample, -480, -120)
    sample.set_editor_property('texture', texture)
    sample.set_editor_property('sampler_type', unreal.MaterialSamplerType.SAMPLERTYPE_COLOR
                               if source['srgb'] else unreal.MaterialSamplerType.SAMPLERTYPE_LINEAR_COLOR)
    if oriented_uv is not None:
        connect(oriented_uv, '', sample, 'Coordinates')

    tint = source['tint']
    color = expr(mat, unreal.MaterialExpressionConstant3Vector, -480, 170)
    color.set_editor_property('constant', unreal.LinearColor(r=tint[0], g=tint[1], b=tint[2], a=1.0))
    multiply = expr(mat, unreal.MaterialExpressionMultiply, -210, -120)
    connect(sample, 'RGB', multiply, 'A')
    connect(color, '', multiply, 'B')
    materials.connect_material_property(multiply, '', unreal.MaterialProperty.MP_BASE_COLOR)

    opacity = expr(mat, unreal.MaterialExpressionMultiply, -210, 170)
    opacity.set_editor_property('const_b', tint[3])
    connect(sample, 'A', opacity, 'A')
    cutoff = source.get('alpha_cutoff')
    if cutoff is not None:
        masked = expr(mat, unreal.MaterialExpressionStep, 0, 170)
        masked.set_editor_property('const_y', cutoff)
        connect(opacity, '', masked, 'X')
        opacity = masked
    materials.connect_material_property(opacity, '', coverage_property)
    if '-nullrhi' not in unreal.SystemLibrary.get_command_line().lower().split():
        materials.recompile_material(mat)
    return mat


def _place_decal_surfaces(editor, destination, source, projection, material, world_scale, receivers):
    groups = {}
    for surface in projection['receivers']:
        groups.setdefault(surface.get('actor'), []).append(surface)
    origin = unreal.Vector(*projection['location'])
    for receiver_id, surfaces in groups.items():
        path = f'{destination}/SM_Decal_{source["id"]}_{receiver_id or 0}'
        vertices, normals, uv, triangles = [], [], [], []
        for surface in surfaces:
            first = len(vertices)
            for position, normal, texcoord in zip(surface['positions'], surface['normals'], surface['uv']):
                normal = unreal.MathLibrary.normal(unreal.Vector(*normal))
                # Keep the overlay in front of its receiver, including at a grazing angle.
                vertices.append(unreal.Vector(*position) * world_scale - origin + normal * 0.12)
                normals.append(normal)
                uv.append(unreal.Vector2D(*texcoord))
            triangles.extend(unreal.IntVector(*(first + index for index in triangle))
                             for triangle in surface['triangles'])
        buffers = unreal.GeometryScriptSimpleMeshBuffers()
        buffers.set_editor_properties({'vertices': vertices, 'normals': normals,
                                       'triangles': triangles, 'uv0': uv})
        dynamic_mesh = unreal.DynamicMesh()
        dynamic_mesh.append_buffers_to_mesh(buffers)
        mesh = unreal.load_asset(path) if unreal.EditorAssetLibrary.does_asset_exist(path) else None
        if mesh is None:
            options = unreal.GeometryScriptCreateNewStaticMeshAssetOptions()
            options.set_editor_properties({'enable_collision': False, 'enable_recompute_tangents': True})
            mesh, _ = unreal.GeometryScript_NewAssetUtils.create_new_static_mesh_asset_from_mesh(
                dynamic_mesh, path, options)
        else:
            options = unreal.GeometryScriptCopyMeshToAssetOptions()
            options.set_editor_properties({'enable_recompute_tangents': True, 'emit_transaction': False})
            _, outcome = unreal.GeometryScript_AssetUtils.copy_mesh_to_static_mesh(
                dynamic_mesh, mesh, options, unreal.GeometryScriptMeshWriteLOD())
            if outcome != unreal.GeometryScriptOutcomePins.SUCCESS:
                raise RuntimeError(f'Could not update cooked decal mesh {path}')
        if mesh is None:
            raise RuntimeError(f'Could not create cooked decal mesh {path}')
        actor = editor.spawn_actor_from_class(unreal.StaticMeshActor, origin)
        if actor is None:
            raise RuntimeError(f'Could not place cooked decal {source["id"]}')
        actor.set_actor_label(f'{source["name"]}_{source["id"]}_Surface_{receiver_id or 0}')
        actor.set_folder_path('Unrealizer/Decals')
        component = actor.static_mesh_component
        component.set_collision_profile_name('NoCollision')
        component.set_static_mesh(mesh)
        component.set_material(0, material)
        component.set_editor_properties({
            'cast_shadow': False, 'receives_decals': False, 'can_ever_affect_navigation': False,
            'translucency_sort_priority': projection['sort_order'],
        })
        if receiver := receivers.get(receiver_id):
            component.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
            rule = unreal.AttachmentRule.KEEP_WORLD
            if not actor.attach_to_actor(receiver, '', rule, rule, rule, False):
                raise RuntimeError(f'Could not attach cooked decal {source["id"]} to receiver {receiver_id}')


def _import_decals(editor, root, destination, actors, material_sources, surface_layers, emission, *,
                   world_scale=1.0, receivers=None):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    materials = {}
    installed = unresolved = 0
    for actor in actors:
        projection = actor.get('decal')
        if not projection:
            unresolved += int(actor['class'].lower() == 'decalactor')
            continue
        slot = str(projection.get('material_slot'))
        source = material_sources.get(slot)
        graph = emission if surface_layers.get(slot, {}).get('kind') == 'emissive' else None
        if source is None or (graph is None and not source.get('texture')):
            unreal.log_warning(f'Could not resolve UE3 decal {actor["id"]} material {projection["material"]}')
            unresolved += 1
            continue
        cooked = bool(projection.get('receivers')) and hasattr(unreal, 'GeometryScript_NewAssetUtils')
        key = slot, cooked
        folder = f'{destination}/Decals'
        if key not in materials:
            materials[key] = _create_decal_material(tools, root, folder, slot, source, graph, cooked=cooked)
        if cooked:
            _place_decal_surfaces(editor, folder, actor, projection, materials[key], world_scale, receivers or {})
            installed += 1
            continue

        pitch, yaw, roll = (value * (360.0 / 65536.0) for value in projection['rotation'])
        rotation = unreal.Rotator(pitch=pitch, yaw=yaw, roll=roll)
        near, far = projection['near_plane'], projection['far_plane']
        # UE5 fades at the projector box edges, so a mark on the UE3 near plane
        # needs some room before the start of the original projection volume.
        near -= (far - near) / 7.0
        center = unreal.Vector(*projection['location']) + unreal.MathLibrary.get_forward_vector(rotation) * (
            (near + far) * 0.5)
        decal = editor.spawn_actor_from_class(unreal.DecalActor, center, rotation)
        if decal is None:
            raise RuntimeError(f'Could not spawn UE3 decal {actor["id"]}')
        decal.set_actor_label(f'{actor["name"]}_{actor["id"]}')
        component = decal.get_component_by_class(unreal.DecalComponent)
        component.set_editor_property('decal_size', unreal.Vector(
            (far - near) * 0.5, projection['width'] * 0.5, projection['height'] * 0.5))
        component.set_editor_property('sort_order', projection['sort_order'])
        component.set_decal_material(materials[key])
        installed += 1
    return installed, unresolved, len(materials)


def _import_lifts(editor, actors, gltf, components, modes):
    motions = [actor for actor in actors if actor.get('lift_motion')]
    if not motions:
        return {}, []
    lift_class = getattr(unreal, 'UTImportedLift', None)
    exit_class = getattr(unreal, 'UTLiftExit', None)
    if lift_class is None or exit_class is None:
        unreal.log_warning('Install the UTImportedLift and UTLiftExit classes to activate imported lifts')
        return {}, []

    by_export = {}
    for node, component in components.items():
        export = gltf['nodes'][node].get('extras', {}).get('unrealizer_source_export')
        if export is not None:
            if export in by_export:
                raise ValueError(f'Multiple glTF placements match UE3 mover export {export}')
            by_export[export] = (node, component)

    lifts = {}
    exits = []
    for source in motions:
        export = source['id']
        node, original = by_export.get(export, (None, None))
        if (original is None or modes[gltf['nodes'][node]['mesh']]['mode'] != 'convex'
                or original.get_collision_enabled() == unreal.CollisionEnabled.NO_COLLISION):
            unreal.log_warning(f'UE3 lift {export} has no imported convex platform collision')
            continue
        owner = original.get_owner()
        lift = editor.spawn_actor_from_class(lift_class, owner.get_actor_location(), owner.get_actor_rotation())
        if lift is None:
            raise RuntimeError(f'Could not spawn UE3 lift {export}')
        lift.set_actor_label(f'UT3 Lift {export}')
        lift.set_actor_scale3d(owner.get_actor_scale3d())
        motion = source['lift_motion']
        lift.set_editor_property('travel_offset', unreal.Vector(*motion['displacement']))
        lift.set_editor_property('travel_seconds', motion['duration'])
        platform = lift.get_editor_property('platform')
        platform.set_static_mesh(original.get_editor_property('static_mesh'))
        for slot in range(original.get_num_materials()):
            platform.set_material(slot, original.get_material(slot))
        primitive_data = original.get_editor_property('custom_primitive_data').get_editor_property('data')
        if primitive_data:
            platform.set_default_custom_primitive_data_float_array(0, primitive_data)
        if original.get_editor_property('disallow_nanite'):
            platform.set_editor_property('disallow_nanite', True)

        centers = {actor['id'] for actor in actors
                   if actor['class'].lower() == 'liftcenter' and actor.get('lift') == export}
        for actor in actors:
            cls = actor['class'].lower()
            if actor.get('base') == export and actor['id'] in by_export:
                _, attachment = by_export[actor['id']]
                attachment.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
                attachment.set_editor_property('can_ever_affect_navigation', False)
                attachment.set_collision_profile_name('NoCollision')
                rule = unreal.AttachmentRule.KEEP_WORLD
                if not attachment.get_owner().attach_to_actor(lift, '', rule, rule, rule, False):
                    raise RuntimeError(f'Could not attach UE3 mover export {actor["id"]} to lift {export}')
            if cls in ('liftexit', 'utjumpliftexit') and actor.get('lift') in centers:
                endpoint = editor.spawn_actor_from_class(exit_class, unreal.Vector(*actor['location']))
                if endpoint is None:
                    raise RuntimeError(f'Could not spawn UE3 lift exit {actor["id"]}')
                endpoint.set_actor_label(f'UT3 Lift Exit {actor["id"]}')
                jump = cls == 'utjumpliftexit'
                endpoint.set_editor_properties({'my_lift': lift, 'lift_jump': jump, 'only_exit': jump})
                exits.append(endpoint)
        if not editor.destroy_actor(owner):
            raise RuntimeError(f'Could not remove the static placement for UE3 lift {export}')
        lifts[export] = lift
    return lifts, exits


def import_blocking_volumes(editor, actors, destination, *, existing_actor=None):
    """Build hidden collision from the authored BlockingVolume faces."""
    brushes = [actor for actor in actors
               if actor['class'].lower() == 'blockingvolume' and actor.get('brush_faces')]
    if not brushes:
        return 0
    path = destination + '/SM_UT3BlockingVolumes'
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        raise RuntimeError(f'Blocking-volume mesh already exists: {path}')
    vertices = []
    triangles = []
    for brush in brushes:
        positions = []
        faces = []
        for points in brush['brush_faces']:
            first = len(positions)
            positions.extend(unreal.Vector(*point) for point in points)
            # Keep disconnected brush faces separate so intersecting volumes do not
            # invalidate the mesh as non-manifold.
            faces.extend(unreal.IntVector(first, first + i, first + i + 1)
                         for i in range(1, len(points) - 1))
        offset = len(vertices)
        vertices.extend(positions)
        triangles.extend(unreal.IntVector(t.x + offset, t.y + offset, t.z + offset)
                         for t in _orient_brush_triangles(positions, faces))
    data = unreal.GeometryScriptSimpleMeshBuffers()
    data.vertices = vertices
    data.uv0 = [unreal.Vector2D()] * len(vertices)  # StaticMesh build requires a UV channel.
    data.triangles = triangles
    dynamic_mesh = unreal.DynamicMesh()
    dynamic_mesh.append_buffers_to_mesh(data)
    options = unreal.GeometryScriptCreateNewStaticMeshAssetOptions()
    options.collision_mode = unreal.CollisionTraceFlag.CTF_USE_COMPLEX_AS_SIMPLE
    mesh, _ = unreal.GeometryScript_NewAssetUtils.create_new_static_mesh_asset_from_mesh(
        dynamic_mesh, path, options)
    if mesh is None:
        raise RuntimeError('Could not create blocking-volume collision')
    mesh.get_editor_property('body_setup').set_editor_property('double_sided_geometry', True)
    actor = existing_actor or editor.spawn_actor_from_class(unreal.StaticMeshActor, unreal.Vector())
    if actor is None:
        raise RuntimeError('Could not place blocking-volume collision')
    actor.set_actor_label('UT3 Blocking Volumes')
    component = actor.get_component_by_class(unreal.StaticMeshComponent)
    if not component.set_static_mesh(mesh):
        raise RuntimeError('Could not assign blocking-volume collision')
    component.set_collision_profile_name('BlockAll')
    component.set_visibility(False)
    actor.set_actor_hidden_in_game(True)
    return len(brushes)


def _surface_layers(gltf, sidecar):
    layers = sidecar.get('surface_layers', {}).copy()
    scales = sidecar.get('emissive_scales', {})
    slots = {}
    for slot, layer in layers.items():
        if layer['kind'] == 'emissive':
            name = gltf['materials'][int(slot)].get('name')
            slots.setdefault(name, []).append(slot)
    for name, scale in scales.items():
        if name not in slots:
            raise ValueError(f'No source emissive material named {name!r}')
        if type(scale) not in (int, float) or not math.isfinite(scale) or scale < 0:
            raise ValueError(f'Invalid emissive scale for {name!r}: {scale!r}')
        for slot in slots[name]:
            layers[slot] = {**layers[slot], 'emissive_scale': scale}
    return layers


def import_map(gltf_path, destination, *, save=False, baked_lighting=True,
               directional_mesh_lighting=True, player_start_class=None, build_navigation=True,
               world_scale=1.0, preview_delayed_matinee=False, gameplay_classes=None,
               navigation_layers_per_tile=None, particle_systems=None, music_assets=None):
    """Import into the open level and restore the map's UE3 settings."""
    if not math.isfinite(world_scale) or world_scale <= 0.0:
        raise ValueError('world_scale must be a finite positive factor')
    if navigation_layers_per_tile is not None and (
            not math.isfinite(navigation_layers_per_tile) or navigation_layers_per_tile < 1.0):
        raise ValueError('navigation_layers_per_tile must be a finite value of at least 1')
    gltf_path = Path(gltf_path).resolve()
    gltf = json.loads(gltf_path.read_text(encoding='utf-8'))
    sidecar = json.loads(gltf_path.with_name('map.json').read_text(encoding='utf-8'))
    surface_layers = _surface_layers(gltf, sidecar)
    collision = sidecar.get('collision')
    if not collision or collision.get('version') != 1 or collision.get('gltf') != gltf_path.name:
        raise ValueError(f'No matching Unrealizer UE3 collision manifest for {gltf_path}')

    modes = collision['meshes']
    nodes = {index: node['mesh'] for index, node in enumerate(gltf['nodes']) if 'mesh' in node}
    disabled = set(collision['disabled_nodes'])
    if len(modes) != len(gltf['meshes']) or not disabled.issubset(nodes):
        raise ValueError('The collision manifest does not describe the glTF meshes and nodes')
    if any(entry['mode'] not in {'convex', 'triangles', 'none', 'unavailable'} for entry in modes):
        raise ValueError('Unrecognized collision mode in map.json')
    if any(entry['mode'] == 'convex' for entry in modes) and not hasattr(unreal, 'GeometryScript_Collision'):
        raise RuntimeError('Enable the Geometry Script plugin to import the source convex hulls')
    if world_scale != 1.0:
        _scale_world_settings(sidecar, world_scale)

    spot_ranges = _spotlight_ranges(gltf)
    attached_light_nodes = {index for index, node in enumerate(gltf['nodes'])
                            if 'unrealizer_base_export' in node.get('extras', {})}
    transparent = _transparent_meshes(gltf)
    shapes = {index: _convex_shapes(entry['hulls']) for index, entry in enumerate(modes)
              if entry['mode'] == 'convex'}
    editor = unreal.get_editor_subsystem(unreal.EditorActorSubsystem)
    before = {actor.get_path_name() for actor in editor.get_all_level_actors()}
    manager = unreal.InterchangeManager.get_interchange_manager_scripted()
    params = unreal.ImportAssetParameters()
    params.is_automated = True
    source = manager.create_source_data(str(gltf_path))
    if not manager.import_scene(destination, source, params):
        raise RuntimeError(f'Interchange could not import {gltf_path}')

    by_node = {}
    spots_by_node = {}
    attached_lights = {}
    light_shadow_overrides = light_falloff_overrides = 0
    source_lights = gltf.get('extensions', {}).get('KHR_lights_punctual', {}).get('lights', [])
    assets = {}
    source_by_asset = {}
    for actor in editor.get_all_level_actors():
        if actor.get_path_name() in before:
            continue
        is_mesh = isinstance(actor, unreal.StaticMeshActor)
        if world_scale != 1.0 and (is_mesh or isinstance(actor, unreal.Light)):
            _scale_scene_actor(actor, world_scale, is_mesh)
        is_light = isinstance(actor, unreal.Light)
        if not (is_mesh or is_light):
            continue
        # Interchange's glTF scene actors keep the source node index in their object names.
        match = re.search(r'_node_(\d+)(?:_\d+)?$', actor.get_name())
        index = int(match.group(1)) if match else None
        if is_light:
            if index is not None and 0 <= index < len(gltf['nodes']):
                node = gltf['nodes'][index]
                if settings := node.get('extras', {}).get('unrealizer_ue3_light'):
                    source_index = node['extensions']['KHR_lights_punctual']['light']
                    shadows, falloff = _apply_light_rendering(
                        actor.get_component_by_class(unreal.LightComponent), settings, source_lights[source_index])
                    light_shadow_overrides += int(shadows)
                    light_falloff_overrides += int(falloff)
            if index in attached_light_nodes:
                if index in attached_lights:
                    raise RuntimeError(f'Cannot match attached light {actor.get_name()} to a unique glTF node')
                attached_lights[index] = actor
            if index in spot_ranges and isinstance(actor, unreal.SpotLight):
                if index in spots_by_node:
                    raise RuntimeError(f'Cannot match spotlight {actor.get_name()} to a unique glTF node')
                spots_by_node[index] = actor.get_component_by_class(unreal.SpotLightComponent)
            continue
        if index not in nodes or index in by_node:
            raise RuntimeError(f'Cannot match imported actor {actor.get_name()} to a unique glTF node')
        component = actor.get_component_by_class(unreal.StaticMeshComponent)
        mesh = component.get_editor_property('static_mesh')
        mesh_index = nodes[index]
        if mesh is None or assets.setdefault(mesh_index, mesh) != mesh:
            raise RuntimeError(f'Interchange split glTF mesh {mesh_index} across imported assets')
        if source_by_asset.setdefault(mesh.get_path_name(), mesh_index) != mesh_index:
            raise RuntimeError(f'Interchange combined different glTF meshes into {mesh.get_name()}')
        by_node[index] = component
    if by_node.keys() != nodes.keys():
        raise RuntimeError('Interchange did not import every glTF mesh node as a Static Mesh Actor')
    if spots_by_node.keys() != spot_ranges.keys():
        raise RuntimeError('Interchange did not import every glTF spotlight with a finite range')

    additive_materials = _additive_materials(assets, gltf)
    lightmap_helper = runpy.run_path(str(gltf_path.with_name('apply_ue_lightmaps.py')))
    _hide_removed_surfaces(by_node, gltf, destination, lightmap_helper['_material_index'])

    bodies = {}
    for index, mesh in assets.items():
        if modes[index]['mode'] in {'convex', 'triangles'}:
            body = mesh.get_editor_property('body_setup')
            if body is None:
                raise RuntimeError(f'No BodySetup on {mesh.get_name()}')
            bodies[index] = body

    for index, body in bodies.items():
        if modes[index]['mode'] == 'convex':
            options = unreal.GeometryScriptSetSimpleCollisionOptions()
            options.emit_transaction = False
            unreal.GeometryScript_Collision.set_simple_collision_of_static_mesh(shapes[index], assets[index], options)
        else:
            body.set_editor_property('collision_trace_flag', unreal.CollisionTraceFlag.CTF_USE_COMPLEX_AS_SIMPLE)
            mesh = assets[index]
            if mesh.get_editor_property('has_navigation_data'):
                # Interchange can cache navigation before the authored collision mode is set.
                mesh.set_editor_property('has_navigation_data', False)
                mesh.set_editor_property('has_navigation_data', True)

    disabled_count = 0
    fallback_count = 0
    for index, component in by_node.items():
        mode = modes[nodes[index]]['mode']
        if nodes[index] in transparent:
            component.set_editor_property('disallow_nanite', True)
            fallback_count += 1
        if index in disabled or mode == 'none':
            component.set_collision_profile_name('NoCollision')
            disabled_count += 1
        elif mode == 'triangles':
            state = component.get_collision_enabled()
            component.set_collision_enabled(unreal.CollisionEnabled.NO_COLLISION)
            component.set_collision_enabled(state)

    for mat in additive_materials:
        overrides = mat.get_editor_property('base_property_overrides')
        overrides.set_editor_property('override_blend_mode', True)
        overrides.set_editor_property('blend_mode', unreal.BlendMode.BLEND_ADDITIVE)
        mat.set_editor_property('base_property_overrides', overrides)
        unreal.MaterialEditingLibrary.update_material_instance(mat)

    # Interchange restores spotlight angles and intensity but can omit the glTF range.
    for index, component in spots_by_node.items():
        component.set_editor_property('attenuation_radius', spot_ranges[index] * world_scale)

    baked_count = 0
    bsp_count = 0
    decal_sources = sidecar.get('decal_materials', {})
    liquids = sidecar.get('liquids')
    emissive_surfaces = 0
    build_emission = None
    build_channels = None
    build_particle_material = None
    directional = max((light for light in sidecar.get('lights', []) if light['kind'] == 'directional'),
                      default=None, key=lambda light: light['intensity'])
    light_direction = None
    if directional is not None:
        pitch, yaw, _ = (value * (math.tau / 65536.0) for value in directional['rotation'])
        light_direction = (-math.cos(pitch) * math.cos(yaw),
                           -math.cos(pitch) * math.sin(yaw), -math.sin(pitch))
    material_channels = sidecar.get('material_channels', {})
    if (material_channels or any(layer['kind'] in ('emissive', 'animated_diffuse', 'translucent_graph')
                                 for layer in surface_layers.values())
            or any(actor.get('particle_lods') for actor in sidecar.get('map_actors', []))):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_light_beams.py')))
        emissive = runpy.run_path(str(gltf_path.with_name('import_ue_emissive.py')))
        emissive_surfaces = emissive['import_emissive'](
            gltf_path.parent, destination, surface_layers, by_node,
            helper['_place_materials'], helper['_texture'], decals=decal_sources,
            liquids={str(profile['slot']) for profile in (liquids or {}).get('surfaces', [])
                     if profile['profile'] == 'acid_waterfall'},
            world_scale=world_scale, light_direction=light_direction)
        tools = unreal.AssetToolsHelpers.get_asset_tools()
        import_emissive_texture = helper['_texture']

        def build_emission(slot, material, folder, **kwargs):
            slot = str(slot)
            return emissive['graph_outputs'](
                tools, gltf_path.parent, folder, slot, surface_layers[slot], material, import_emissive_texture,
                world_scale=world_scale, light_direction=light_direction, **kwargs)

        def build_channels(slot, material, folder):
            return emissive['build_material_channels'](
                tools, gltf_path.parent, folder, slot, material_channels[str(slot)],
                material, import_emissive_texture, world_scale=world_scale, light_direction=light_direction)

        particle_materials = {}

        def build_particle_material(slot):
            if slot not in particle_materials:
                folder = destination + '/ParticleMaterials'
                if str(slot) in surface_layers and surface_layers[str(slot)]['kind'] in ('emissive', 'translucent_graph'):
                    particle_materials[slot] = emissive['build_effect_material'](
                        tools, gltf_path.parent, folder, str(slot), surface_layers[str(slot)], import_emissive_texture,
                        world_scale=world_scale, particle=True, light_direction=light_direction)
                else:
                    particle_materials[slot] = emissive['build_gltf_particle_material'](
                        tools, gltf_path.parent, folder, slot, gltf, import_emissive_texture)
            return particle_materials[slot]

    baked = sidecar.get('baked_lighting')
    if baked_lighting and baked:
        helper = lightmap_helper
        atlas_assets = {}
        decal_options = {'receive_decals': True} if any(
            source.get('texture') for source in decal_sources.values()) else {}
        baked_count = helper['apply_baked_lighting'](
            gltf_path.parent, destination, gltf, baked, by_node, atlas_assets=atlas_assets,
            directional=directional_mesh_lighting, surface_layers=surface_layers,
            build_emission=build_emission, material_channels=material_channels,
            build_channels=build_channels, **decal_options)
        if 'bsp' in baked:
            bsp_count = helper['apply_bsp_lighting'](
                gltf_path, destination, gltf, baked['bsp'], by_node, atlas_assets,
                specular_manifest=baked.get('specular'), surface_layers=surface_layers,
                build_emission=build_emission, material_channels=material_channels,
                build_channels=build_channels, **decal_options)
    if build_emission is not None:
        emissive_surfaces += emissive['import_lit_emissive'](
            destination, surface_layers, by_node, build_emission,
            material_channels=material_channels, build_channels=build_channels)

    beam_surfaces = 0
    if beams := sidecar.get('light_beams'):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_light_beams.py')))
        beam_surfaces = helper['import_light_beams'](gltf_path.parent, destination, beams, by_node)

    glass_surfaces = 0
    if any(layer['kind'] == 'glass' for layer in surface_layers.values()):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_light_beams.py')))
        glass = runpy.run_path(str(gltf_path.with_name('import_ue_glass.py')))
        glass_surfaces = glass['import_glass'](
            gltf_path.parent, destination, surface_layers, by_node,
            helper['_place_materials'], helper['_texture'])

    map_actors = sidecar.get('map_actors', [])
    start_count = sum(1 for _ in _player_starts(
        editor, map_actors, player_start_class or unreal.PlayerStart))
    volume_count = import_blocking_volumes(editor, map_actors, destination)
    lifts, lift_exits = _import_lifts(editor, map_actors, gltf, by_node, modes)
    attached_light_count = (_attach_imported_lights(gltf, by_node, attached_lights, lifts, world_scale)
                            if attached_light_nodes else 0)
    receivers = {
        **{export: component.get_owner() for index, component in by_node.items()
           if (export := gltf['nodes'][index].get('extras', {}).get('unrealizer_source_export')) is not None
           and unreal.SystemLibrary.is_valid(component.get_owner())},
        **lifts,
    }
    decal_count, unresolved_decals, decal_materials = _import_decals(
        editor, gltf_path.parent, destination, map_actors, decal_sources, surface_layers, build_emission,
        world_scale=world_scale, receivers=receivers)
    imported_flares = []
    flare_sources = [actor for actor in map_actors if actor.get('lens_flare')]
    if flare_sources and build_emission is not None:
        flare = runpy.run_path(str(gltf_path.with_name('import_ue_lens_flare.py')))
        imported_flares = flare['import_lens_flares'](
            editor, gltf_path.parent, destination, flare_sources, receivers, surface_layers,
            world_scale, emissive['graph_outputs'], import_emissive_texture)
    emitters = _import_particle_emitters(
        editor, map_actors, particle_systems, build_particle_material,
        destination=destination, world_scale=world_scale, mesh_root=gltf_path.parent, receivers=receivers)
    particle_placements = {
        int(str(tag).removeprefix('UnrealizerEmitter_')): emitter for emitter in emitters for tag in emitter.tags
        if str(tag).startswith('UnrealizerEmitter_')
    }
    liquid_counts = {}
    if liquids:
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_liquids.py')))
        liquid_counts = helper['import_liquids'](
            editor, gltf_path.parent, destination, liquids, map_actors, gltf, by_node,
            world_scale=world_scale, surface_layers=surface_layers, build_emission=build_emission,
            material_channels=material_channels, build_channels=build_channels,
            imported_particle_ids=particle_placements.keys())
    skylights = _import_skylights(editor, destination, sidecar.get('lights', []), world_scale)
    fog_sheets = 0
    if sheets := sidecar.get('fog_sheets'):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_light_beams.py')))
        fog_sheets = helper['import_fog_sheets'](gltf_path.parent, destination, sheets, by_node)

    height_fog = sidecar.get('height_fog', [])
    height_layers = post_process_volumes = 0
    if height_fog or any(actor.get('post_process') for actor in map_actors):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_atmosphere.py')))
        world = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()
        options = {} if world_scale == 1.0 else {'world_scale': world_scale}
        height_layers, post_process_volumes = helper['import_atmosphere'](
            editor, world, destination, height_fog, map_actors, _create_brush_volume, **options)

    matinee_clips = matinee_autoplay = kismet_nodes = 0
    clips = sidecar.get('matinee', [])
    kismet = sidecar.get('kismet')
    if clips or kismet:
        flare_metadata = {source['id']: source['lens_flare'] for source in flare_sources}
        flare_bindings = {}
        for actor in imported_flares:
            for tag in actor.tags:
                tagged = str(tag)
                if tagged.startswith('UnrealizerLensFlare_'):
                    source_id = int(tagged.removeprefix('UnrealizerLensFlare_'))
                    flare_bindings.setdefault(source_id, (flare_metadata[source_id], []))[1].append(actor)
                    break
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_matinee.py')))
        lift_exports = {actor['id'] for actor in map_actors if actor.get('lift_motion')}
        placements = {export: component for node, component in by_node.items()
                      if (export := gltf['nodes'][node].get('extras', {}).get('unrealizer_source_export'))
                      is not None and export not in lift_exports}
        matinee_clips, matinee_autoplay, kismet_nodes = helper['import_matinee'](
            editor, destination, clips, placements, world_scale, preview_delayed_matinee,
            graph=kismet, actors=map_actors, flare_bindings=flare_bindings,
            particle_placements=particle_placements)

    world_settings = {}
    if settings := sidecar.get('world_settings'):
        world = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()
        world_settings = apply_world_settings(world, settings, world_scale, music_assets)

    audio_counts = {}
    if ambient := sidecar.get('ambient'):
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_ambient.py')))
        audio_counts = helper['import_ambient'](editor, gltf_path.parent, destination, ambient, world_scale, lifts)

    reverb_counts = {}
    reverbs = [actor for actor in map_actors if actor.get('reverb')]
    default_reverb = sidecar.get('default_reverb')
    if reverbs or default_reverb:
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_ambient.py')))
        world = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()
        reverb_counts = helper['import_reverb'](world, reverbs, default_reverb, _create_brush_volume)

    gameplay_counts = {}
    if hasattr(unreal, 'UTPickup') and map_actors:
        helper = runpy.run_path(str(gltf_path.with_name('import_ue_gameplay.py')))
        gameplay_counts = helper['import_gameplay'](editor, map_actors, gameplay_classes, world_scale)

    nav_bounds_created, nav_projected, nav_anchors = False, 0, 0
    nav_link_audit = {}
    if build_navigation:
        world = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()
        nav_links = sidecar.get('navigation_links', [])
        if nav_links:
            import_navigation_rules(editor, map_actors, nav_links)
        nav_bounds_created, nav_projected, nav_anchors = _build_navigation(
            editor, world, map_actors, world_scale, navigation_layers_per_tile, lift_exits)
        if nav_links:
            nav_link_audit = _audit_navigation_links(world, map_actors, nav_links, world_scale)

    if save:
        levels = unreal.get_editor_subsystem(unreal.LevelEditorSubsystem)
        if not unreal.EditorAssetLibrary.save_directory(destination, only_if_is_dirty=False, recursive=True):
            raise RuntimeError(f'Could not save assets in {destination}')
        if not levels.save_current_level():
            raise RuntimeError('Could not save the level')
    return {**audio_counts, **reverb_counts, **liquid_counts, **gameplay_counts, 'light_beam_surfaces': beam_surfaces, 'fog_sheet_surfaces': fog_sheets, 'glass_layer_surfaces': glass_surfaces,
            'emissive_graph_surfaces': emissive_surfaces, 'height_fog_layers': height_layers, 'post_process_volumes': post_process_volumes, 'mesh_assets': len(assets), 'mesh_actors': len(by_node),
            'lens_flare_elements': len(imported_flares),
            'convex_meshes': len(shapes), 'triangle_meshes': len(bodies) - len(shapes),
            'convex_hulls': sum(shape.get_simple_collision_shape_count() for shape in shapes.values()),
            'disabled_actors': disabled_count, 'additive_materials': len(additive_materials),
            'transparent_actors_using_fallback': fallback_count,
            'world_settings': world_settings,
            'player_starts': start_count,
            'blocking_volumes': volume_count,
            'lifts': len(lifts),
            'lift_exits': len(lift_exits),
            'decals': decal_count,
            'unresolved_decals': unresolved_decals,
            'decal_materials': decal_materials,
            'navigation_bounds_created': nav_bounds_created,
            'navigation_anchors': nav_anchors,
            'navigation_anchors_projected': nav_projected,
            'navigation_link_audit': nav_link_audit,
            'matinee_clips': matinee_clips,
            'matinee_autoplay': matinee_autoplay,
            'kismet_nodes': kismet_nodes,
            'spotlight_ranges': len(spots_by_node),
            'attached_lights': attached_light_count,
            'skylights': len(skylights),
            'bound_particle_emitters': len(emitters),
            'light_shadow_overrides': light_shadow_overrides,
            'light_falloff_overrides': light_falloff_overrides,
            'baked_lightmaps': baked_count,
            'bsp_lightmap_sections': bsp_count,
            'unavailable_meshes': sum(modes[index]['mode'] == 'unavailable' for index in assets)}


if __name__ == '__main__':
    folder = Path(__file__).resolve().parent
    manifest = json.loads((folder / 'map.json').read_text(encoding='utf-8'))
    gltf = folder / manifest['collision']['gltf']
    destination = '/Game/Unrealizer/' + re.sub(r'[^a-zA-Z0-9_]', '_', gltf.stem)
    unreal.log(f'Unrealizer map import: {import_map(gltf, destination)}')
