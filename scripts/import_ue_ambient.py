"""Restore spatial loops and intermittent UE3 ambient sounds in the open level."""

from pathlib import Path

import unreal


_DISTANCE_MODELS = {
    'ATTENUATION_Linear': 'LINEAR',
    'ATTENUATION_Logarithmic': 'LOGARITHMIC',
    'ATTENUATION_Inverse': 'INVERSE',
    'ATTENUATION_LogReverse': 'LOG_REVERSE',
}


def _attenuation(entry, scale):
    def distance(key):
        lower, upper = entry[key]
        return max(0.0, (lower + upper) * 0.5 * scale)

    inner = distance('inner_radius')
    model = _DISTANCE_MODELS.get(entry['distance_model'])
    if model is None:
        raise ValueError(f'Unsupported ambient distance model {entry["distance_model"]}')
    settings = unreal.SoundAttenuationSettings()
    settings.set_editor_properties({
        'attenuate': entry['attenuation'],
        'spatialize': entry['spatialization'],
        'distance_algorithm': getattr(unreal.AttenuationDistanceModel, model),
        'attenuation_shape_extents': unreal.Vector(inner, 0.0, 0.0),
        'falloff_distance': max(0.0, distance('outer_radius') - inner),
        'attenuate_with_lpf': entry['low_pass'],
        'lpf_radius_min': distance('low_pass_inner'),
        'lpf_radius_max': distance('low_pass_outer'),
        'lpf_frequency_at_min': 20000.0,
        'lpf_frequency_at_max': 0.0,
    })
    return settings


def _load_wave(tools, root, destination, entry, looping):
    file = Path(entry['file'])
    if file.name != entry['file'] or file.suffix.lower() != '.wav':
        raise ValueError(f'Invalid ambient wave file {file}')
    task = unreal.AssetImportTask()
    name = file.stem + ('_Loop' if looping else '')
    path = destination + '/Audio'
    task.set_editor_properties({
        'filename': str(root / 'audio' / file),
        'destination_path': path,
        'destination_name': name,
        'automated': True,
        'replace_existing': True,
    })
    tools.import_asset_tasks([task])
    wave = unreal.load_asset(f'{path}/{name}')
    if not isinstance(wave, unreal.SoundWave):
        raise RuntimeError(f'Could not import ambient wave {file}')
    wave.set_editor_property('looping', looping)
    if looping:
        wave.set_editor_property('virtualization_mode', unreal.VirtualizationMode.PLAY_WHEN_SILENT)
    return wave


def import_ambient(editor, root, destination, ambient, world_scale):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    wave_table = ambient['waves']
    imported = {}
    counts = {'ambient_loops': 0, 'ambient_intermittent': 0, 'ambient_waves': 0,
              'ambient_unresolved': len(ambient['unresolved'])}
    tagged = {str(tag): actor for actor in editor.get_all_level_actors()
              if isinstance(actor, unreal.AmbientSound)
              for tag in actor.tags if str(tag).startswith('UnrealizerAmbient_')}
    intermittent = getattr(unreal, 'UnrealizerAmbientSound', None)
    if ambient['unresolved']:
        unreal.log_warning(f'Unresolved UE3 ambient source IDs {ambient["unresolved"]}')
    for entry in ambient['emitters']:
        looping = entry['looping']
        actor_class = unreal.AmbientSound if looping else intermittent
        if actor_class is None:
            counts['ambient_unresolved'] += 1
            unreal.log_warning(f'Enable UnrealizerKismet to restore ambient sound {entry["name"]}')
            continue

        source_slots = entry['slots']
        try:
            settings = _attenuation(entry, world_scale)
            waves = []
            for slot in source_slots:
                key = (str(slot['wave']), looping)
                if key not in imported:
                    imported[key] = _load_wave(tools, root, destination, wave_table[key[0]], looping)
                waves.append(imported[key])
        except (KeyError, ValueError, RuntimeError) as error:
            counts['ambient_unresolved'] += 1
            unreal.log_warning(f'Could not restore ambient sound {entry["name"]}: {error}')
            continue

        location = unreal.Vector(*(v * world_scale for v in entry['location']))
        tag = f'UnrealizerAmbient_{entry["id"]}'
        actor = tagged.get(tag)
        if actor is not None and type(actor) is not actor_class:
            editor.destroy_actor(actor)
            actor = None
        if actor is None:
            actor = editor.spawn_actor_from_class(actor_class, location)
            actor.tags = [tag]
        else:
            actor.set_actor_location(location, False, False)
        actor.set_actor_label(entry['name'])
        component = actor.get_component_by_class(unreal.AudioComponent)
        volume_min, volume_max = entry['volume']
        pitch_min, pitch_max = entry['pitch']
        component.set_editor_properties({
            'allow_spatialization': entry['spatialization'] or entry['attenuation'] or entry['low_pass'],
            'override_attenuation': True,
            'attenuation_overrides': settings,
            'volume_modulation_min': volume_min,
            'volume_modulation_max': volume_max,
            'pitch_modulation_min': pitch_min,
            'pitch_modulation_max': pitch_max,
            'auto_activate': looping and entry['autoplay'],
        })
        if looping:
            component.set_sound(waves[0])
            counts['ambient_loops'] += 1
        else:
            slots = []
            for wave, source in zip(waves, source_slots):
                slot = unreal.UnrealizerAmbientSlot()
                slot.set_editor_properties({
                    'wave': wave, 'volume': source['volume'],
                    'pitch': source['pitch'], 'weight': source['weight'],
                })
                slots.append(slot)
            actor.set_editor_properties({
                'slots': slots,
                'delay_seconds': unreal.Vector2D(*entry['delay']),
                'start_on_begin_play': entry['autoplay'],
            })
            counts['ambient_intermittent'] += 1

    counts['ambient_waves'] = len(imported)
    return counts
