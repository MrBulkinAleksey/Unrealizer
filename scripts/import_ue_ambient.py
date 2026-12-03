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


def import_ambient(editor, root, destination, ambient, world_scale, lifts=None):
    tools = unreal.AssetToolsHelpers.get_asset_tools()
    wave_table = ambient['waves']
    imported = {}
    def wave_for(entry, looping):
        key = (str(entry['wave']), looping)
        if key not in imported:
            imported[key] = _load_wave(tools, root, destination, wave_table[key[0]], looping)
        return imported[key]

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
            waves = [wave_for(slot, looping) for slot in source_slots]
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
    counts.update(_import_mover_audio(editor, ambient, world_scale, lifts or {}, wave_for))
    return counts


def _import_mover_audio(editor, ambient, scale, lifts, wave_for):
    movers = ambient.get('movers', {})
    unresolved = ambient.get('unresolved_mover_cues', [])
    counts = {'movers_with_audio': 0, 'unresolved_mover_cues': len(unresolved)}
    if unresolved:
        unreal.log_warning(f'Unresolved UE3 mover sound phases {unresolved}')
    actor_class = getattr(unreal, 'UnrealizerMoverAudio', None)
    if movers and actor_class is None:
        unreal.log_warning('Build UnrealizerKismet with mover audio support to import UE3 mover sounds')
        counts['unresolved_mover_cues'] += sum(len(phases) for phases in movers.values())
        return counts

    for source_id, phases in movers.items():
        lift = lifts.get(int(source_id))
        if lift is None:
            counts['unresolved_mover_cues'] += len(phases)
            unreal.log_warning(f'No imported UE3 lift for mover sound source {source_id}')
            continue
        cues = {}
        for phase, entry in phases.items():
            try:
                cue = unreal.UnrealizerMoverCue()
                cue.set_editor_properties({
                    'wave': wave_for(entry, entry['looping']),
                    'attenuation': _attenuation(entry, scale),
                    'volume': unreal.Vector2D(*entry['volume']),
                    'pitch': unreal.Vector2D(*entry['pitch']),
                })
                cues[phase] = cue
            except (KeyError, ValueError, RuntimeError) as error:
                counts['unresolved_mover_cues'] += 1
                unreal.log_warning(f'Could not restore mover sound {source_id}/{phase}. {error}')
        if not cues:
            continue
        actor = editor.spawn_actor_from_class(actor_class, lift.get_actor_location())
        if actor is None:
            raise RuntimeError(f'Could not place audio for UE3 lift {source_id}')
        actor.set_actor_label(f'UT3 Lift Audio {source_id}')
        actor.set_editor_properties({
            'mover': lift,
            'travel_direction': lift.get_editor_property('travel_offset'),
            'cues': cues,
            'tags': [f'UnrealizerMoverAudio_{source_id}'],
        })
        keep = unreal.AttachmentRule.KEEP_WORLD
        if not actor.attach_to_actor(lift, '', keep, keep, keep, False):
            raise RuntimeError(f'Could not attach audio to UE3 lift {source_id}')
        counts['movers_with_audio'] += 1
    return counts


def _reverb_settings(source, effects):
    preset = source['preset']
    if preset not in effects:
        name = preset.removeprefix('REVERB_')
        if name == preset or not name.isidentifier():
            raise ValueError(f'Invalid UE3 reverb preset {preset}')
        effects[preset] = unreal.load_asset(f'/Engine/EngineSounds/ReverbSettings/{name}.{name}')
    effect = effects[preset]
    if effect is None and preset != 'REVERB_Default':
        raise ValueError(f'Engine reverb preset unavailable for {preset}')
    settings = unreal.ReverbSettings()
    settings.set_editor_properties({
        'apply_reverb': source['apply'],
        'reverb_effect': effect,
        'volume': source['volume'],
        'fade_time': source['fade_time'],
    })
    return settings


def import_reverb(world, sources, default, create_brush_volume):
    # The legacy engine migration uses no effect asset for REVERB_Default.
    effects = {'REVERB_Default': None}
    counts = {'reverb_volumes': 0, 'unresolved_reverb_volumes': 0, 'default_reverb_applied': False}
    for source in sources:
        identifier = source['id']
        volume = None
        try:
            reverb = source['reverb']
            settings = _reverb_settings(reverb['settings'], effects)
            volume = create_brush_volume(world, source.get('brush_faces', []),
                                         f'UT3 Reverb {identifier}', unreal.AudioVolume)
            if volume is None:
                raise ValueError('The source has no usable brush')
            volume.tags = [f'UnrealizerReverb_{identifier}']
            volume.set_priority(reverb['priority'])
            volume.set_reverb_settings(settings)
            volume.set_enabled(reverb['enabled'])
        except (ValueError, RuntimeError) as error:
            if volume is not None:
                volume.destroy_actor()
            counts['unresolved_reverb_volumes'] += 1
            unreal.log_warning(f'Could not restore UE3 reverb volume {identifier}. {error}')
            continue
        counts['reverb_volumes'] += 1
    if default is not None:
        try:
            settings = _reverb_settings(default, effects)
            world.get_world_settings().set_editor_property('default_reverb_settings', settings)
            counts['default_reverb_applied'] = True
        except ValueError as error:
            unreal.log_warning(f'Could not restore UE3 world reverb. {error}')
    return counts
