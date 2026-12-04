"""Convert the supported UE3 Matinee tracks to editable Level Sequences."""

from bisect import bisect_right
import math
import re

import unreal

_DISPLAY_RATE = 60
_TICK_RATE = 24000


def _evaluate(keys, times, time, axis=None):
    def value(key, field):
        result = key[field]
        return result if axis is None else result[axis]

    right = bisect_right(times, time)
    if right == 0:
        return value(keys[0], 'value')
    left = keys[right - 1]
    a = value(left, 'value')
    if right == len(keys) or left['mode'] == 'constant':
        return a
    following = keys[right]
    b = value(following, 'value')
    span = following['time'] - left['time']
    t = (time - left['time']) / span
    if left['mode'] == 'linear':
        return a + (b - a) * t
    t2, t3 = t * t, t * t * t
    return ((2 * t3 - 3 * t2 + 1) * a + (t3 - 2 * t2 + t) * span * value(left, 'leave')
            + (-2 * t3 + 3 * t2) * b + (t3 - t2) * span * value(following, 'arrive'))


def _timeline(clip, preview):
    duration = clip['duration']
    if not preview:
        return duration, lambda t: min(t, duration)
    delay, reverse = clip['preview_delays']
    rate = clip['play_rate']
    length = delay + reverse + duration / rate

    def track_time(t):
        elapsed = t - delay
        value = elapsed * rate if elapsed < reverse else duration - (elapsed - reverse) * rate
        return min(max(value, 0), duration)

    return length, track_time


def _samples(keys, length, track_time, axis=None):
    times = [key['time'] for key in keys]
    return [_evaluate(keys, times, track_time(min(frame / _DISPLAY_RATE, length)), axis)
            for frame in range(math.ceil(length * _DISPLAY_RATE) + 1)]


def _keyframes(samples):
    for frame, value in enumerate(samples):
        if frame in (0, len(samples) - 1) or value != samples[frame - 1] or value != samples[frame + 1]:
            yield frame, value


def _rotator(values):
    roll, pitch, yaw = values
    return unreal.Rotator(roll=roll, pitch=pitch, yaw=yaw)


def _track_transform(sequence, component, move, scale, length, track_time, world_scale):
    binding = sequence.add_possessable(component.get_owner())
    section = binding.add_track(unreal.MovieScene3DTransformTrack).add_section()
    section.set_range(0, math.ceil(length * _DISPLAY_RATE))
    mask = unreal.MovieSceneScriptingTransformChannels()
    mask.set_editor_properties({f'{kind}_{axis}': enabled
                                for kind, enabled in (('translation', bool(move)), ('rotation', bool(move)),
                                                      ('scale', bool(scale))) for axis in 'xyz'})
    unreal.MovieSceneSectionExtensions.set_transform_mask(section, mask)
    channels = {str(channel.channel_name): channel for channel in section.get_all_channels()}
    parent = component.get_attach_parent()
    parent_scale = parent.get_world_scale() if parent else unreal.Vector(1, 1, 1)
    if move:
        names = ('Location.X', 'Location.Y', 'Location.Z', 'Rotation.X', 'Rotation.Y', 'Rotation.Z')
        values = _motion_samples(component, move, length, track_time, world_scale, parent_scale)
        for name, samples in zip(names, zip(*values)):
            _write_channel(channels[name], samples)
    if scale:
        for index, (axis, parent_axis) in enumerate(zip('XYZ', (parent_scale.x, parent_scale.y, parent_scale.z))):
            factor = scale['draw_scale'] * world_scale / parent_axis
            samples = [v * factor for v in _samples(scale['keys'], length, track_time, index)]
            _write_channel(channels[f'Scale.{axis}'], samples)


def _write_channel(channel, samples):
    for frame, value in _keyframes(samples):
        channel.add_key(unreal.FrameNumber(frame), value, interpolation=unreal.MovieSceneKeyInterpolation.LINEAR)


def _motion_samples(component, move, length, track_time, world_scale, parent_scale):
    start = component.get_editor_property('relative_location')
    rotation = component.get_editor_property('relative_rotation')
    raw_position = [_samples(move['position'], length, track_time, axis) for axis in range(3)]
    raw_rotation = [_samples(move['rotation'], length, track_time, axis) for axis in range(3)]
    reference_position = move['position'][0]['value']
    reference_rotation = _rotator(move['rotation'][0]['value'])
    inverse = unreal.MathLibrary.negate_rotator(reference_rotation)
    offset_rotation = unreal.MathLibrary.compose_rotators(inverse, rotation)
    previous = [rotation.roll, rotation.pitch, rotation.yaw]
    values = []
    for pos, angles in zip(zip(*raw_position), zip(*raw_rotation)):
        if move.get('world'):
            relative_pos = unreal.Vector(*pos) * world_scale
            relative_angles = _rotator(angles)
        else:
            local_offset = unreal.Vector(*(v - origin for v, origin in zip(pos, reference_position)))
            relative_pos = start + local_offset.rotate(offset_rotation) * world_scale / parent_scale
            local_angles = unreal.MathLibrary.compose_rotators(_rotator(angles), inverse)
            relative_angles = unreal.MathLibrary.compose_rotators(local_angles, rotation)
        # Keep equivalent Euler angles continuous when sampled motion crosses 180 degrees.
        unwrapped = [last + (a - last + 180) % 360 - 180
                     for a, last in zip((relative_angles.roll, relative_angles.pitch, relative_angles.yaw), previous)]
        values.append((relative_pos.x, relative_pos.y, relative_pos.z, *unwrapped))
        previous = unwrapped
    return values


def _material_section(binding, slot, length):
    track = binding.add_track(unreal.MovieSceneComponentMaterialTrack)
    info = unreal.ComponentMaterialInfo()
    info.set_editor_properties({'material_slot_index': slot,
                                'material_type': unreal.ComponentMaterialType.INDEXED_MATERIAL})
    track.set_material_info(info)
    section = track.add_section()
    section.set_range(0, math.ceil(length * _DISPLAY_RATE))
    return section


def _track_scalar(section, name, keys, length, track_time, disable_preview_shader):
    interpolation = unreal.MovieSceneKeyInterpolation.LINEAR
    parameter = unreal.MaterialParameterInfo()
    parameter.set_editor_property('name', name)
    for frame, value in _keyframes(_samples(keys, length, track_time)):
        tick = unreal.FrameNumber(round(frame * _TICK_RATE / _DISPLAY_RATE))
        section.add_scalar_parameter_key(parameter, tick, value, '', '', interpolation)
    if disable_preview_shader:
        weight = unreal.MaterialParameterInfo()
        weight.set_editor_property('name', f'Animate {name}')
        section.add_scalar_parameter_key(weight, unreal.FrameNumber(0), 0.0, '', '', interpolation)


def _track_vector(section, name, keys, length, track_time):
    parameter = _struct(unreal.MaterialParameterInfo, name=name)
    samples = zip(*(_samples(keys, length, track_time, axis) for axis in range(3)))
    for frame, value in _keyframes(list(samples)):
        tick = unreal.FrameNumber(round(frame * _TICK_RATE / _DISPLAY_RATE))
        section.add_color_parameter_key(parameter, tick, unreal.LinearColor(*value, 1.0), '', '',
                                        unreal.ParameterChannelNames(), unreal.MovieSceneKeyInterpolation.LINEAR)


def _track_particle(sequence, actor, keys, length):
    binding = sequence.add_possessable(actor)
    section = binding.add_track(unreal.MovieSceneParticleTrack).add_section()
    section.set_range(0, math.ceil(length * _DISPLAY_RATE))
    channels = [channel for channel in section.get_all_channels()
                if isinstance(channel, unreal.MovieSceneScriptingParticleChannel)]
    if len(channels) != 1:
        raise RuntimeError(f'Could not create Matinee particle channel for {actor.get_name()}')
    for key in keys:
        tick = unreal.FrameNumber(round(key['time'] * _TICK_RATE))
        value = getattr(unreal.ParticleKey, key['action'].upper())
        channels[0].add_key(tick, value, time_unit=unreal.MovieSceneTimeUnit.TICK_RESOLUTION)


def _material_placements(placements, wanted, *, vector=False):
    result = {}
    library = unreal.MaterialEditingLibrary
    for component in placements.values():
        mesh = component.get_editor_property('static_mesh')
        for slot in range(component.get_num_materials()):
            original = mesh.get_material(slot)
            if not isinstance(original, unreal.MaterialInstanceConstant):
                continue
            data = original.get_editor_property('asset_import_data')
            if not isinstance(data, unreal.InterchangeAssetImportData):
                continue
            match = re.search(r'_material_(\d+)$', data.get_editor_property('node_unique_id') or '')
            if match is None or int(match[1]) not in wanted:
                continue
            material = component.get_material(slot)
            parameters = (library.get_vector_parameter_names(material) if vector
                          else library.get_scalar_parameter_names(material))
            names = {str(name) for name in parameters}
            for name in wanted[int(match[1])].intersection(names):
                result.setdefault((int(match[1]), name), []).append(
                    (component, slot, not vector and f'Animate {name}' in names))
    return result


def _restore_bases(clips, actors, placements):
    clips = list(clips)
    moves = [move for clip in clips for move in clip['moves']]
    moving = {move['actor'] for move in moves}
    moving.update(scale['actor'] for clip in clips for scale in clip.get('scales', []))
    in_world = {move['actor'] for move in moves if move.get('world')}
    parents = {actor['id']: actor['base'] for actor in actors if actor.get('base') in placements
               and actor['id'] in placements and actor['id'] not in in_world}
    for child in parents:
        path = {child}
        parent = parents[child]
        while parent in parents and parent not in path:
            path.add(parent)
            parent = parents[parent]
        if not (path | {parent}).intersection(moving):
            continue
        if parent in path:
            raise ValueError(f'Cyclic base references for UE3 Matinee placement {child}')
        component = placements[child]
        parent = placements[parents[child]]
        component.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
        rule = unreal.AttachmentRule.KEEP_WORLD
        if not component.get_owner().attach_to_actor(parent.get_owner(), '', rule, rule, rule, False):
            raise RuntimeError(f'Could not restore the moving base for UE3 actor {child}')


def _struct(cls, **fields):
    value = cls()
    value.set_editor_properties(fields)
    return value


def _disable_runtime_material_previews(destination, prepared, driven, tools, assets):
    library = unreal.MaterialEditingLibrary
    for clip_id in sorted(driven):
        for scalar, (component, slot, weight) in prepared[clip_id][3]:
            if not weight:
                continue
            material = component.get_material(slot)
            if not isinstance(material, unreal.MaterialInstanceConstant):
                folder = destination + '/Matinee'
                name = f"MI_UE3_Track_{scalar['material_slot']}"
                path = f'{folder}/{name}'
                instance = assets.load_asset(path) if assets.does_asset_exist(path) else tools.create_asset(
                    name, folder, unreal.MaterialInstanceConstant, unreal.MaterialInstanceConstantFactoryNew())
                if instance is None:
                    raise RuntimeError(f'Could not create {path}')
                library.set_material_instance_parent(instance, material)
                component.set_material(slot, instance)
                material = instance
            library.set_material_instance_scalar_parameter_value(material, f"Animate {scalar['parameter']}", 0.0)
            library.update_material_instance(material)


def _place_kismet(editor, graph, clips, sequences, flare_bindings=None):
    source_nodes = graph['nodes']
    indices = {node['id']: i for i, node in enumerate(source_nodes)}
    kinds = unreal.UnrealizerKismetKind
    flare_ids = sorted({target for source in source_nodes for target in source.get('flare_targets', [])})
    flare_indices = {source: index for index, source in enumerate(flare_ids)}
    flare_bindings = flare_bindings or {}
    flares = []
    for source in flare_ids:
        effect, actors = flare_bindings[source]
        flares.append(_struct(unreal.UnrealizerKismetFlare, actors=actors,
                              initially_active=effect.get('initially_active', True),
                              initially_hidden=effect.get('initially_hidden', False)))
    nodes = []
    for source in source_nodes:
        outputs = []
        for port in source['outputs']:
            links = []
            if not port['disabled']:
                for edge in port['links']:
                    target = indices.get(edge['target'])
                    if target is None:
                        continue
                    pin = source_nodes[target]['inputs'][edge['input']]
                    if not pin['disabled']:
                        links.append(_struct(unreal.UnrealizerKismetLink, target=target, input=pin['name'],
                                             delay=port['delay'] + pin['delay']))
            outputs.append(_struct(unreal.UnrealizerKismetOutput, name=port['name'],
                                   enabled=not port['disabled'], links=links))
        clip = clips.get(source['id'], {})
        markers = [_struct(unreal.UnrealizerKismetMarker, name=event['name'], seconds=event['time'],
                           forwards=event['forwards'], backwards=event['backwards'])
                   for event in clip.get('events', [])]
        targets = source.get('flare_targets', [])
        effect_options = {'flare_targets': [flare_indices[target] for target in targets]} if targets else {}
        float_input = source.get('float_input')
        variable_options = ({
            'has_float_input': True,
            'float_input': _struct(unreal.UnrealizerKismetFloatInput, **float_input),
            'float_targets': source.get('float_targets', []),
        } if float_input is not None else {})
        if switch := source.get('switch'):
            variable_options.update({'switch_' + key: value for key, value in switch.items()})
        nodes.append(_struct(unreal.UnrealizerKismetNode, source_id=source['id'],
                             kind=getattr(kinds, source['kind'].upper()), outputs=outputs,
                             markers=markers, sequence=sequences.get(source['id']),
                             duration=clip.get('duration', source['duration']), rate=clip.get('play_rate', 1.0),
                             loop=clip.get('looping', False), initially_open=source['initially_open'],
                             auto_close_count=source['auto_close_count'], restart_delay=source.get('restart_delay', False),
                             rewind_on_play=source['rewind_on_play'],
                             rewind_while_playing=source['rewind_while_playing'],
                             **effect_options, **variable_options))
    player = editor.spawn_actor_from_class(unreal.UnrealizerKismetPlayer, unreal.Vector())
    if player is None:
        raise RuntimeError('Could not place the imported Kismet player')
    player.set_actor_label('UE3 Kismet Startup')
    player.set_editor_property('nodes', nodes)
    if flares:
        player.set_editor_property('flares', flares)
    return len(nodes)


def import_matinee(editor, destination, clips, placements, world_scale, preview_delayed, *,
                   graph=None, actors=(), flare_bindings=None, particle_placements=None):
    if clips and not hasattr(unreal.MovieSceneSequence, 'add_possessable'):
        unreal.log_warning('Enable Sequencer Scripting to import UE3 Matinee tracks')
        return 0, 0, 0
    def material_targets(key, vector=False):
        wanted = {}
        for clip in clips:
            for entry in clip.get(key, []):
                wanted.setdefault(entry['material_slot'], set()).add(entry['parameter'])
        return _material_placements(placements, wanted, vector=vector) if wanted else {}

    materials = material_targets('scalars')
    vectors_by_parameter = material_targets('vectors', vector=True)
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    assets = unreal.EditorAssetLibrary
    particle_placements = particle_placements or {}
    prepared = {}
    for clip in clips:
        moves = {move['actor']: move for move in clip['moves'] if move['actor'] in placements}
        scales = {scale['actor']: scale for scale in clip.get('scales', []) if scale['actor'] in placements}
        scalars = [(scalar, target) for scalar in clip['scalars']
                   for target in materials.get((scalar['material_slot'], scalar['parameter']), [])]
        toggles = [track for track in clip.get('particle_toggles', [])
                   if track['actor'] in particle_placements]
        vectors = [(vector, target) for vector in clip.get('vectors', [])
                   for target in vectors_by_parameter.get((vector['material_slot'], vector['parameter']), [])]
        if moves or scales or scalars or toggles or vectors or clip.get('events'):
            prepared[clip['id']] = (clip, moves, scales, scalars, toggles, vectors)
    driven = {node['id'] for node in graph['nodes'] if node['kind'] == 'matinee'} if graph else set()
    required_flares = {target for node in graph['nodes'] for target in node.get('flare_targets', [])} if graph else set()
    if graph and (not hasattr(unreal, 'UnrealizerKismetPlayer') or not driven.issubset(prepared)
                  or any(len(prepared[id][4]) != len(prepared[id][0].get('particle_toggles', []))
                         for id in driven)
                  or (required_flares and (not hasattr(unreal, 'UnrealizerKismetFlare')
                                          or not required_flares.issubset(flare_bindings or {})))):
        unreal.log_warning('UE3 Kismet needs the Unrealizer Kismet plugin and all linked actors and Matinee clips')
        graph = None
        driven.clear()

    _restore_bases((entry[0] for entry in prepared.values()), actors, placements)
    sequences = {}
    active = 0
    for clip, moves, scales, scalars, toggles, vectors in prepared.values():
        complete = (clip['unsupported_tracks'] == 0 and len(moves) == len(clip['moves'])
                    and len(scales) == len(clip.get('scales', []))
                    and len(toggles) == len(clip.get('particle_toggles', []))
                    and all(materials.get((s['material_slot'], s['parameter'])) for s in clip['scalars'])
                    and all(vectors_by_parameter.get((v['material_slot'], v['parameter']))
                            for v in clip.get('vectors', [])))
        native = clip['id'] in driven
        preview = bool(not native and complete and not toggles and preview_delayed and clip.get('preview_delays'))
        auto = not native and complete and (clip['start_on_load'] or preview)
        length, track_time = _timeline(clip, preview)
        title = re.sub(r'[^a-zA-Z0-9_]', '_', clip['title'])[:64].strip('_') or 'Matinee'
        name = f'LS_UE3_{title}_{clip["id"]}'
        folder = destination + '/Matinee'
        path = f'{folder}/{name}'
        sequence = assets.load_asset(path) if assets.does_asset_exist(path) else tools.create_asset(
            name, folder, unreal.LevelSequence, unreal.LevelSequenceFactoryNew())
        if sequence is None:
            raise RuntimeError(f'Could not create {path}')
        for binding in sequence.get_bindings():
            binding.remove()
        sequence.set_display_rate(unreal.FrameRate(_DISPLAY_RATE, 1))
        sequence.set_tick_resolution_directly(unreal.FrameRate(_TICK_RATE, 1))
        sequence.set_playback_start(0)
        sequence.set_playback_end(math.ceil(length * _DISPLAY_RATE))
        sequence.delete_marked_frames()
        for event in clip.get('events', []):
            marker = _struct(unreal.MovieSceneMarkedFrame, label=event['name'],
                             frame_number=unreal.FrameNumber(round(event['time'] * _DISPLAY_RATE)))
            sequence.add_marked_frame_to_sequence(marker)
        for track in toggles:
            _track_particle(sequence, particle_placements[track['actor']], track['keys'], length)
        for export in sorted(moves.keys() | scales.keys()):
            component = placements[export]
            component.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
            _track_transform(sequence, component, moves.get(export), scales.get(export),
                             length, track_time, world_scale)
        component_bindings = {}
        material_sections = {}
        for entry, (component, slot, weight), vector in (
                [(entry, target, False) for entry, target in scalars]
                + [(entry, target, True) for entry, target in vectors]):
            binding = component_bindings.get(component)
            if binding is None:
                binding = sequence.add_possessable(component)
                component_bindings[component] = binding
            section = material_sections.get((component, slot))
            if section is None:
                section = _material_section(binding, slot, length)
                material_sections[component, slot] = section
            if vector:
                _track_vector(section, entry['parameter'], entry['keys'], length, track_time)
            else:
                _track_scalar(section, entry['parameter'], entry['keys'], length, track_time, weight)
        actor = editor.spawn_actor_from_class(unreal.LevelSequenceActor, unreal.Vector())
        if actor is None:
            raise RuntimeError(f'Could not place {name}')
        actor.set_actor_label(name)
        actor.set_sequence(sequence)
        settings = actor.get_editor_property('playback_settings')
        loops = unreal.MovieSceneSequenceLoopCount()
        loops.set_editor_property('value', -1 if preview or clip['looping'] else 0)
        settings.set_editor_properties({'auto_play': auto, 'loop_count': loops,
                                        'play_rate': 1.0 if preview else clip['play_rate']})
        actor.set_editor_property('playback_settings', settings)
        sequences[clip['id']] = actor
        active += int(auto)
    if graph is None:
        return len(sequences), active, 0
    kismet_nodes = _place_kismet(editor, graph, {c['id']: c for c in clips}, sequences, flare_bindings)
    _disable_runtime_material_previews(destination, prepared, driven, tools, assets)
    return len(sequences), active, kismet_nodes
