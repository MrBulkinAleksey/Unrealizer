"""Map supported UE3 pickups and local teleporters to Unreal Tournament actors."""

import unreal


_RESTRICTED = '/Game/RestrictedAssets/'
_TELEPORTERS = {'teleporter', 'utteleporter'}
_WEAPON_FACTORY = 'utweaponpickupfactory'
_DEFAULT_WEAPON_FACTORY = 'Weapons/WeaponBase'
_WEAPON_BASE_MESH = _RESTRICTED + 'Pickups/Pickup_Proto/Meshes/Weapon_base.Weapon_base'
_DEFAULT_TELEPORTER = 'Blueprints/Teleporter/BP_Teleporter_New'
_ASSETS = {
    'utweap_biorifle': 'Weapons/BioRifle/BP_BioRifle',
    'utweap_flakcannon': 'Weapons/Flak/BP_FlakCannon',
    'utweap_linkgun': 'Weapons/LinkGun/BP_LinkGun',
    'utweap_redeemer': 'Weapons/Redeemer/BP_Redeemer',
    'utweap_rocketlauncher': 'Weapons/RocketLauncher/BP_RocketLauncher',
    'utweap_shockrifle': 'Weapons/ShockRifle/ShockRifle',
    'utweap_sniperrifle': 'Weapons/Sniper/BP_Sniper',
    'utweap_stinger': 'Weapons/Minigun/BP_Minigun',
    'utammo_biorifle': 'Weapons/BioRifle/BioAmmoPickup',
    'utammo_enforcer': 'Weapons/Enforcer/EnforcerAmmoPickup',
    'utammo_flakcannon': 'Weapons/Flak/FlakAmmoPickup',
    'utammo_linkgun': 'Weapons/LinkGun/LinkAmmoPickup',
    'utammo_rocketlauncher': 'Weapons/RocketLauncher/RocketAmmoPickup',
    'utammo_shockrifle': 'Weapons/ShockRifle/ShockAmmoPickup',
    'utammo_sniperrifle': 'Weapons/Sniper/SniperAmmoPickup',
    'utammo_stinger': 'Weapons/Minigun/MinigunAmmoPickup',
    'utarmorpickup_shieldbelt': 'Pickups/Armor/Armor_ShieldBelt',
    'utarmorpickup_thighpads': 'Pickups/Armor/Armor_ThighPads',
    'utarmorpickup_vest': 'Pickups/Armor/Armor_Chest',
    'utpickupfactory_healthvial': 'Pickups/Health/Health_Small',
    'utpickupfactory_mediumhealth': 'Pickups/Health/Health_Medium',
    'utpickupfactory_superhealth': 'Pickups/Health/Health_Large',
    'utpickupfactory_jumpboots': 'Pickups/Powerups/BP_JumpBoots',
    'utpickupfactory_udamage': 'Pickups/Powerups/BP_UDamage',
}


def _is_pickup(class_name):
    return class_name.startswith(('utammo_', 'utammopickup', 'utpickupfactory_', 'utarmorpickup_')) or (
        class_name == _WEAPON_FACTORY)


def _class_path(family):
    return f'{_RESTRICTED}{family}.{family.rsplit("/", 1)[-1]}_C'


def _rotation(source):
    pitch, yaw, roll = (value * (360.0 / 65536.0) for value in source['rotation'])
    return unreal.Rotator(pitch=pitch, yaw=yaw, roll=roll)


def _spawn(editor, cls, source):
    actor = editor.spawn_actor_from_class(cls, unreal.Vector(*source['location']), _rotation(source))
    if actor is None:
        raise RuntimeError(f'Could not place UE3 gameplay actor {source["id"]}')
    actor.set_actor_label(f'{source["name"]}_{source["id"]}')
    actor.tags = [*actor.tags, f'UnrealizerGameplay_{source["id"]}']
    return actor


def _seat_weapon_base(actor):
    base = next((component for component in actor.get_components_by_class(unreal.StaticMeshComponent)
                 if (mesh := component.get_editor_property('static_mesh'))
                 and mesh.get_path_name() == _WEAPON_BASE_MESH), None)
    if base is None:
        return
    origin = actor.get_actor_location()
    capsule = actor.get_component_by_class(unreal.CapsuleComponent)
    reach = capsule.get_scaled_capsule_half_height() * 2.0
    hit = unreal.SystemLibrary.line_trace_single_for_objects(
        actor, origin, origin - unreal.Vector(0, 0, reach),
        [unreal.ObjectTypeQuery.OBJECT_TYPE_QUERY1], False, [actor],
        unreal.DrawDebugTrace.NONE, True)
    if hit is None:
        return
    contact = hit.to_tuple()
    if contact[7].z < 0.7:
        return
    center, extent, _ = unreal.SystemLibrary.get_component_bounds(base)
    offset = unreal.Vector(0, 0, contact[5].z - (center.z - extent.z))
    for component in (base, actor.get_editor_property('base_effect')):
        if component:
            component.set_world_location(component.get_world_location() + offset, False, True)


def _pickup(editor, source, cls, default_object, weapon_factory):
    if isinstance(default_object, unreal.UTWeapon):
        actor = _spawn(editor, weapon_factory, source)
        actor.set_editor_property('weapon_type', cls)
        _seat_weapon_base(actor)
        # Native weapon factories take timing and visibility from the weapon rules.
        return actor
    if isinstance(default_object, unreal.UTInventory):
        actor = _spawn(editor, unreal.UTPickupInventory, source)
        actor.set_editor_property('inventory_type', cls)
        return actor
    if isinstance(default_object, unreal.UTPickup):
        actor = _spawn(editor, cls, source)
    else:
        return None
    if 'pickup_respawn_time' in source:
        actor.set_editor_property('respawn_time', source['pickup_respawn_time'])
    if 'pickup_delayed_spawn' in source:
        actor.set_editor_property('delayed_spawn', source['pickup_delayed_spawn'])
    return actor


def import_gameplay(editor, sources, overrides, world_scale):
    overrides = {key.casefold(): path for key, path in (overrides or {}).items()}
    class_paths = {key: _class_path(family) for key, family in _ASSETS.items()}
    class_paths.update({key: _class_path(_DEFAULT_TELEPORTER) for key in _TELEPORTERS})
    class_paths[_WEAPON_FACTORY] = _class_path(_DEFAULT_WEAPON_FACTORY)
    class_paths.update(overrides)
    loaded = {}

    def load(key):
        path = class_paths.get(key, class_paths.get(key.removesuffix('_content')))
        if path is None:
            return None, None
        if path not in loaded:
            cls = unreal.load_class(None, path)
            loaded[path] = cls, unreal.get_default_object(cls) if cls else None
        return loaded[path]

    counts = {'placed_pickups': 0, 'unresolved_pickups': 0, 'active_teleporters': 0,
              'teleporter_destinations': 0, 'unresolved_teleporters': 0}
    teleporters = [source for source in sources if source['class'].casefold() in _TELEPORTERS]
    by_tag = {}
    for source in teleporters:
        if tag := source.get('tag', '').strip().casefold():
            by_tag.setdefault(tag, []).append(source)

    destinations = {}
    for source in teleporters:
        url = source.get('url', '').strip().casefold()
        if not url:
            continue
        targets = by_tag.get(url, [])
        cls, default = load(source['class'].casefold())
        if len(targets) != 1 or targets[0]['id'] == source['id'] or not isinstance(default, unreal.UTTeleporter):
            counts['unresolved_teleporters'] += 1
            unreal.log_warning(f'Could not bind teleporter {source["id"]} to a unique destination for {url}')
            continue

        dest = targets[0]
        portal = _spawn(editor, cls, source)
        change_yaw = source.get('teleport_changes_yaw', True)
        dest_transform = unreal.Transform()
        dest_transform.translation = unreal.Vector(*dest['location'])
        dest_transform.rotation = _rotation(dest if change_yaw else source).quaternion()
        relative = dest_transform.make_relative(portal.get_actor_transform())
        portal.set_editor_properties({
            'teleport_target': relative,
            'set_rotation': change_yaw,
        })
        if trigger := source.get('teleport_trigger'):
            radius, half_height = (value * world_scale for value in trigger)
            portal.get_editor_property('trigger_box').set_box_extent(unreal.Vector(radius, radius, half_height))
        destinations[dest['id']] = dest
        counts['active_teleporters'] += 1

    for dest in destinations.values():
        if not dest.get('url', '').strip():
            _spawn(editor, unreal.TargetPoint, dest)
            counts['teleporter_destinations'] += 1

    weapon_factory = unreal.UTPickupWeapon
    if any(source['class'].casefold() == _WEAPON_FACTORY for source in sources):
        factory, default = load(_WEAPON_FACTORY)
        if isinstance(default, unreal.UTPickupWeapon):
            weapon_factory = factory

    for source in sources:
        name = source['class'].casefold()
        if not _is_pickup(name):
            continue
        key = source.get('weapon', '').casefold() if name == _WEAPON_FACTORY else name
        cls, default = load(key)
        actor = _pickup(editor, source, cls, default, weapon_factory)
        if actor is None:
            counts['unresolved_pickups'] += 1
            unreal.log_warning(f'No pickup binding for UE3 actor {source["id"]} ({key or name})')
            continue
        counts['placed_pickups'] += 1
    return counts
