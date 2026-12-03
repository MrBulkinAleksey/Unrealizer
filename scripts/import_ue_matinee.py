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


def _track_transform(sequence, component, move, length, track_time, world_scale):
    binding = sequence.add_possessable(component.get_owner())
    section = binding.add_track(unreal.MovieScene3DTransformTrack).add_section()
    section.set_range(0, math.ceil(length * _DISPLAY_RATE))
    channels = section.get_all_channels()
    if [str(channel.channel_name) for channel in channels[:6]] != [
            'Location.X', 'Location.Y', 'Location.Z', 'Rotation.X', 'Rotation.Y', 'Rotation.Z']:
        raise RuntimeError('Unexpected UE transform channel order')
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
        local_offset = unreal.Vector(*(v - origin for v, origin in zip(pos, reference_position)))
        relative_pos = start + local_offset.rotate(offset_rotation) * world_scale
        local_angles = unreal.MathLibrary.compose_rotators(_rotator(angles), inverse)
        relative_angles = unreal.MathLibrary.compose_rotators(local_angles, rotation)
        # Keep equivalent Euler angles continuous when sampled motion crosses 180 degrees.
        unwrapped = [last + (a - last + 180) % 360 - 180
                     for a, last in zip((relative_angles.roll, relative_angles.pitch, relative_angles.yaw), previous)]
        values.append((relative_pos.x, relative_pos.y, relative_pos.z, *unwrapped))
        previous = unwrapped
    for channel, samples in zip(channels, zip(*values)):
        for frame, value in _keyframes(samples):
            channel.add_key(unreal.FrameNumber(frame), value, interpolation=unreal.MovieSceneKeyInterpolation.LINEAR)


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


def _material_placements(placements, wanted):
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
            names = {str(name) for name in library.get_scalar_parameter_names(material)}
            for name in wanted[int(match[1])].intersection(names):
                result.setdefault((int(match[1]), name), []).append(
                    (component, slot, f'Animate {name}' in names))
    return result


def import_matinee(editor, destination, clips, placements, world_scale, preview_delayed):
    if not hasattr(unreal.MovieSceneSequence, 'add_possessable'):
        unreal.log_warning('Enable Sequencer Scripting to import UE3 Matinee tracks')
        return 0, 0
    wanted = {}
    for clip in clips:
        for scalar in clip['scalars']:
            wanted.setdefault(scalar['material_slot'], set()).add(scalar['parameter'])
    materials = _material_placements(placements, wanted) if wanted else {}
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    assets = unreal.EditorAssetLibrary
    created = active = 0
    for clip in clips:
        moves = [move for move in clip['moves'] if move['actor'] in placements]
        scalars = [(scalar, target) for scalar in clip['scalars']
                   for target in materials.get((scalar['material_slot'], scalar['parameter']), [])]
        if not (moves or scalars):
            continue
        complete = (clip['unsupported_tracks'] == 0 and len(moves) == len(clip['moves'])
                    and all(materials.get((s['material_slot'], s['parameter'])) for s in clip['scalars']))
        preview = bool(complete and preview_delayed and clip.get('preview_delays'))
        auto = complete and (clip['start_on_load'] or preview)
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
        for move in moves:
            component = placements[move['actor']]
            component.set_editor_property('mobility', unreal.ComponentMobility.MOVABLE)
            _track_transform(sequence, component, move, length, track_time, world_scale)
        component_bindings = {}
        material_sections = {}
        for scalar, (component, slot, weight) in scalars:
            binding = component_bindings.get(component)
            if binding is None:
                binding = sequence.add_possessable(component)
                component_bindings[component] = binding
            section = material_sections.get((component, slot))
            if section is None:
                section = _material_section(binding, slot, length)
                material_sections[component, slot] = section
            _track_scalar(section, scalar['parameter'], scalar['keys'], length, track_time, weight)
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
        created += 1
        active += int(auto)
    return created, active
