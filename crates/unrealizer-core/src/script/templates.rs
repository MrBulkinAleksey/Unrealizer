//! Starter mods and code snippets per dialect. Templates favour subclassing
//! a stock class and changing a few defaults, since that compiles on the
//! first try and teaches the pattern; comments say what each hook is for.
//!
//! Placeholders: `{{Package}}` (the mod package) and `{{Name}}` (the class).

use super::Dialect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateKind {
    Mutator,
    Weapon,
    Character,
    GameType,
}

impl TemplateKind {
    pub const ALL: [TemplateKind; 4] = [
        TemplateKind::Mutator,
        TemplateKind::Weapon,
        TemplateKind::Character,
        TemplateKind::GameType,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TemplateKind::Mutator => "Mutator",
            TemplateKind::Weapon => "Weapon",
            TemplateKind::Character => "Character",
            TemplateKind::GameType => "Game type",
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            TemplateKind::Mutator => "Change rules or swap items in any match. The best first mod.",
            TemplateKind::Weapon => {
                "A new gun based on a stock one, plus a mutator that puts it in maps."
            }
            TemplateKind::Character => {
                "Register a playable character that uses your mesh and skins."
            }
            TemplateKind::GameType => "New match rules built on Deathmatch.",
        }
    }
}

/// Where a template file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The package's `Classes/` folder.
    Classes,
    /// UE1/UE2 `System/` (`.int`, `.upl`).
    System,
    /// UT3 `UTGame/Config/`.
    Config,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TemplateFile {
    pub place: Place,
    pub name: String,
    pub contents: String,
}

/// Fill a template for `package`/`name`. `name` is the main class name.
pub fn render(
    kind: TemplateKind,
    dialect: Dialect,
    package: &str,
    name: &str,
) -> Vec<TemplateFile> {
    raw(kind, dialect)
        .iter()
        .map(|(place, file, body)| TemplateFile {
            place: *place,
            name: fill(file, package, name),
            contents: fill(body, package, name),
        })
        .collect()
}

fn fill(s: &str, package: &str, name: &str) -> String {
    s.replace("{{Package}}", package).replace("{{Name}}", name)
}

type Raw = &'static [(Place, &'static str, &'static str)];

fn raw(kind: TemplateKind, dialect: Dialect) -> Raw {
    use Dialect::*;
    use TemplateKind::*;
    match (kind, dialect) {
        (Mutator, Ue1) => &[
            (
                Place::Classes,
                "{{Name}}.uc",
                r#"//=============================================================================
// {{Name}}: a UT99 mutator. Add it from the Mutators list when starting a match.
//=============================================================================
class {{Name}} extends Mutator;

// Called for every actor as it enters the level.
// Return false to remove it (after ReplaceWith to swap it for something else).
function bool CheckReplacement(Actor Other, out byte bSuperRelevant)
{
    // Example: replace every Enforcer pickup with a Minigun.
    // if (Other.IsA('Enforcer'))
    // {
    //     ReplaceWith(Other, "Botpack.Minigun2");
    //     return false;
    // }
    return true;
}

// Called each time a player or bot spawns.
function ModifyPlayer(Pawn Other)
{
    Other.Health = 150;
    Super.ModifyPlayer(Other); // let the next mutator in the chain run too
}
"#,
            ),
            (
                Place::System,
                "{{Package}}.int",
                r#"[Public]
Object=(Name={{Package}}.{{Name}},Class=Class,MetaClass=Engine.Mutator,Description="{{Name}},Describe your mutator here.")
"#,
            ),
        ],
        (Mutator, Ue2) => &[(
            Place::Classes,
            "{{Name}}.uc",
            r#"//=============================================================================
// {{Name}}: a UT2004 mutator. After ucc make it appears in the Mutators menu
// under FriendlyName.
//=============================================================================
class {{Name}} extends Mutator;

// Called for every actor as it enters the level. Return false to remove it.
function bool CheckReplacement(Actor Other, out byte bSuperRelevant)
{
    // Example: turn every weapon base into a Shock Rifle base.
    // if (xWeaponBase(Other) != None)
    //     xWeaponBase(Other).WeaponType = class'XWeapons.ShockRifle';
    return true;
}

// Called each time a player or bot spawns.
function ModifyPlayer(Pawn Other)
{
    Other.Health = 150;
    Super.ModifyPlayer(Other); // let the next mutator in the chain run too
}

defaultproperties
{
    GroupName="{{Name}}"
    FriendlyName="{{Name}}"
    Description="Describe your mutator here."
}
"#,
        )],
        (Mutator, Ue3) => &[
            (
                Place::Classes,
                "{{Name}}.uc",
                r#"//=============================================================================
// {{Name}}: a UT3 mutator. The Config/UT{{Package}}.ini file lists it in the
// Mutators menu.
//=============================================================================
class {{Name}} extends UTMutator;

// Called for every actor as it enters the level. Return false to remove it.
function bool CheckReplacement(Actor Other)
{
    return true;
}

// Called each time a player or bot spawns.
function ModifyPlayer(Pawn Other)
{
    Other.Health = 150;
    Super.ModifyPlayer(Other);
}

defaultproperties
{
    GroupNames[0]="{{Name}}"
}
"#,
            ),
            (
                Place::Config,
                "UT{{Package}}.ini",
                r#"[{{Name}} UTUIDataProvider_Mutator]
ClassName={{Package}}.{{Name}}
FriendlyName={{Name}}
Description=Describe your mutator here.
GroupNames=
bStandaloneOnly=False
"#,
            ),
        ],
        (Weapon, Ue1) => &[
            (
                Place::Classes,
                "{{Name}}.uc",
                r#"//=============================================================================
// {{Name}}: a UT99 weapon based on the Shock Rifle.
// Primary fire is an instant hit; alt fire launches {{Name}}Proj.
//=============================================================================
class {{Name}} extends ShockRifle;

// Runs for whatever the primary beam hits.
function ProcessTraceHit(Actor Other, Vector HitLocation, Vector HitNormal, Vector X, Vector Y, Vector Z)
{
    Super.ProcessTraceHit(Other, HitLocation, HitNormal, X, Y, Z);
}

defaultproperties
{
    AltProjectileClass=Class'{{Package}}.{{Name}}Proj'
    ItemName="{{Name}}"
    PickupMessage="You got the {{Name}}."
}
"#,
            ),
            (
                Place::Classes,
                "{{Name}}Proj.uc",
                r#"// The ball {{Name}} fires with alt fire.
class {{Name}}Proj extends ShockProj;

defaultproperties
{
    speed=1500.000000
    Damage=80.000000
}
"#,
            ),
            (
                Place::Classes,
                "{{Name}}Arena.uc",
                r#"// Swaps every Shock Rifle in the level for the {{Name}}.
class {{Name}}Arena extends Mutator;

function bool CheckReplacement(Actor Other, out byte bSuperRelevant)
{
    if (Other.Class == class'Botpack.ShockRifle')
    {
        ReplaceWith(Other, "{{Package}}.{{Name}}");
        return false;
    }
    return true;
}
"#,
            ),
            (
                Place::System,
                "{{Package}}.int",
                r#"[Public]
Object=(Name={{Package}}.{{Name}}Arena,Class=Class,MetaClass=Engine.Mutator,Description="{{Name}} Arena,Replaces the Shock Rifle with the {{Name}}.")
"#,
            ),
        ],
        (Weapon, Ue2) => &[
            (
                Place::Classes,
                "{{Name}}.uc",
                r#"//=============================================================================
// {{Name}}: a UT2004 weapon based on the Shock Rifle. In UE2 the firing logic
// lives in WeaponFire classes: FireModeClass[0] is primary, [1] is alt.
//=============================================================================
class {{Name}} extends ShockRifle;

defaultproperties
{
    FireModeClass(0)=Class'{{Package}}.{{Name}}Fire'
    PickupClass=Class'{{Package}}.{{Name}}Pickup'
    ItemName="{{Name}}"
}
"#,
            ),
            (
                Place::Classes,
                "{{Name}}Fire.uc",
                r#"// Primary fire: the Shock beam with new numbers.
class {{Name}}Fire extends ShockBeamFire;

defaultproperties
{
    DamageMin=60
    DamageMax=60
    FireRate=0.5
}
"#,
            ),
            (
                Place::Classes,
                "{{Name}}Pickup.uc",
                r#"// What lies on a weapon base and gives the {{Name}}.
class {{Name}}Pickup extends ShockRiflePickup;

defaultproperties
{
    InventoryType=Class'{{Package}}.{{Name}}'
    PickupMessage="You got the {{Name}}."
}
"#,
            ),
            (
                Place::Classes,
                "{{Name}}Arena.uc",
                r#"// Puts the {{Name}} on every weapon base that held a Shock Rifle.
class {{Name}}Arena extends Mutator;

function bool CheckReplacement(Actor Other, out byte bSuperRelevant)
{
    if (xWeaponBase(Other) != None && xWeaponBase(Other).WeaponType == class'XWeapons.ShockRifle')
        xWeaponBase(Other).WeaponType = class'{{Package}}.{{Name}}';
    return true;
}

defaultproperties
{
    GroupName="{{Name}}Arena"
    FriendlyName="{{Name}} Arena"
    Description="Replaces the Shock Rifle with the {{Name}}."
}
"#,
            ),
        ],
        (Weapon, Ue3) => &[
            (
                Place::Classes,
                "{{Name}}.uc",
                r#"//=============================================================================
// {{Name}}: a UT3 weapon based on the Shock Rifle. UE3 weapons keep both fire
// modes in arrays: index 0 is primary, 1 is alt.
//=============================================================================
class {{Name}} extends UTWeap_ShockRifle;

defaultproperties
{
    InstantHitDamage(0)=60
    FireInterval(0)=+0.5
}
"#,
            ),
            (
                Place::Classes,
                "{{Name}}Arena.uc",
                r#"// Puts the {{Name}} on every weapon pickup that held a Shock Rifle.
class {{Name}}Arena extends UTMutator;

function bool CheckReplacement(Actor Other)
{
    local UTWeaponPickupFactory F;

    F = UTWeaponPickupFactory(Other);
    if (F != None && F.WeaponPickupClass == class'UTWeap_ShockRifle')
    {
        F.WeaponPickupClass = class'{{Name}}';
        F.InitializePickup();
    }
    return true;
}
"#,
            ),
            (
                Place::Config,
                "UT{{Package}}.ini",
                r#"[{{Name}}Arena UTUIDataProvider_Mutator]
ClassName={{Package}}.{{Name}}Arena
FriendlyName={{Name}} Arena
Description=Replaces the Shock Rifle with the {{Name}}.
GroupNames=
bStandaloneOnly=False
"#,
            ),
        ],
        (Character, Ue1) => &[
            (
                Place::Classes,
                "{{Name}}.uc",
                r#"//=============================================================================
// {{Name}}: a UT99 player class. Point Mesh and the skins at your own assets
// (import them with #exec lines, or a separate .u/.utx package).
//=============================================================================
class {{Name}} extends TFemale1;

defaultproperties
{
    MenuName="{{Name}}"
    // Mesh=LodMesh'{{Package}}.{{Name}}Mesh'
    // MultiSkins(0)=Texture'{{Package}}Skins.Body'
}
"#,
            ),
            (
                Place::System,
                "{{Package}}.int",
                r#"[Public]
Object=(Name={{Package}}.{{Name}},Class=Class,MetaClass=Botpack.TournamentPlayer,Description="{{Name}}")
"#,
            ),
        ],
        (Character, Ue2) => &[(
            Place::System,
            "{{Package}}.upl",
            r#"; {{Name}}: a UT2004 character. UT2004 characters are data, not code:
; this record picks the mesh, skins, portrait and species (voice, gibs).
; Unrealizer's Character Builder writes these for you from a mix.
[Public]
Player=(DefaultName="{{Name}}",Race="Human",Mesh=HumanFemaleA.MercFemaleA,species=xGame.SPECIES_Merc,BodySkin=PlayerSkins.MercFemaleABodyA,FaceSkin=PlayerSkins.MercFemaleAHeadA,Portrait=PlayerPictures.cMercFemaleAA,Text=XPlayers.MercFemaleA,Sex=Female,Menu="SP",Tags="")
"#,
        )],
        (Character, Ue3) => &[(
            Place::Classes,
            "{{Name}}Family.uc",
            r#"//=============================================================================
// {{Name}}Family: a UT3 character family. A family picks the shared meshes,
// sounds and physics asset; individual characters are listed in
// UTGame/Config/UTCustomChar.ini and reference it by FamilyID.
//=============================================================================
class {{Name}}Family extends UTFamilyInfo_Ironguard_Male;

defaultproperties
{
    FamilyID="{{Name}}"
}
"#,
        )],
        (GameType, Ue1) => &[
            (
                Place::Classes,
                "{{Name}}.uc",
                r#"//=============================================================================
// {{Name}}: a UT99 game type built on Deathmatch.
//=============================================================================
class {{Name}} extends DeathMatchPlus;

// Called whenever someone dies. Killer can be None (fell, suicided).
function ScoreKill(Pawn Killer, Pawn Other)
{
    Super.ScoreKill(Killer, Other);
    // Example: a kill is worth 2 points.
    // if (Killer != None && Killer != Other)
    //     Killer.PlayerReplicationInfo.Score += 1;
}

defaultproperties
{
    GameName="{{Name}}"
}
"#,
            ),
            (
                Place::System,
                "{{Package}}.int",
                r#"[Public]
Object=(Name={{Package}}.{{Name}},Class=Class,MetaClass=Botpack.TournamentGameInfo)
"#,
            ),
        ],
        (GameType, Ue2) => &[(
            Place::Classes,
            "{{Name}}.uc",
            r#"//=============================================================================
// {{Name}}: a UT2004 game type built on Deathmatch.
//=============================================================================
class {{Name}} extends xDeathMatch;

// Called whenever someone dies. Killer can be None (fell, suicided).
function ScoreKill(Controller Killer, Controller Other)
{
    Super.ScoreKill(Killer, Other);
    // Example: a kill is worth 2 points.
    // if (Killer != None && Killer != Other)
    //     Killer.PlayerReplicationInfo.Score += 1;
}

defaultproperties
{
    GameName="{{Name}}"
    Acronym="{{Name}}"
    Description="Describe your game type here."
    MapPrefix="DM"
}
"#,
        )],
        (GameType, Ue3) => &[
            (
                Place::Classes,
                "{{Name}}.uc",
                r#"//=============================================================================
// {{Name}}: a UT3 game type built on Deathmatch.
//=============================================================================
class {{Name}} extends UTDeathmatch;

// Called whenever someone dies. Killer can be None (fell, suicided).
function ScoreKill(Controller Killer, Controller Other)
{
    Super.ScoreKill(Killer, Other);
}

defaultproperties
{
    Acronym="{{Name}}"
    MapPrefixes[0]="DM"
}
"#,
            ),
            (
                Place::Config,
                "UT{{Package}}.ini",
                r#"[{{Name}} UTUIDataProvider_GameModeInfo]
GameMode={{Package}}.{{Name}}
FriendlyName={{Name}}
Description=Describe your game type here.
Prefixes=DM
"#,
            ),
        ],
    }
}

/// A small insertable code pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snippet {
    pub label: &'static str,
    pub help: &'static str,
    pub body: &'static str,
}

pub fn snippets(dialect: Dialect) -> Vec<Snippet> {
    let mut out = vec![
        Snippet {
            label: "Function override",
            help: "Replace a parent's function and still run the original.",
            body: "function PostBeginPlay()\n{\n    Super.PostBeginPlay();\n    \n}\n",
        },
        Snippet {
            label: "State",
            help: "A mode with its own versions of functions; enter it with GotoState('MyState').",
            body: "state MyState\n{\n    function BeginState()\n    {\n    }\n\nBegin:\n    Sleep(1.0);\n    GotoState('');\n}\n",
        },
        Snippet {
            label: "defaultproperties",
            help: "Starting values for this class's variables.",
            body: "defaultproperties\n{\n    \n}\n",
        },
        Snippet {
            label: "Spawn an actor",
            help: "Create an actor in the world next to this one.",
            body: "local Actor A;\nA = Spawn(class'Actor', self,, Location, Rotation);\n",
        },
        Snippet {
            label: "Cast and check",
            help: "Treat an object as a more specific class; the result is None if it isn't one.",
            body: "local Pawn P;\nP = Pawn(Other);\nif (P != None)\n{\n    \n}\n",
        },
    ];
    match dialect {
        Dialect::Ue1 => out.extend([
            Snippet {
                label: "Loop over players",
                help: "Visit every pawn through the level's pawn list (the fast way in UE1).",
                body: "local Pawn P;\nfor (P = Level.PawnList; P != None; P = P.NextPawn)\n{\n    if (P.bIsPlayer)\n    {\n        \n    }\n}\n",
            },
            Snippet {
                label: "Timer",
                help: "Call Timer() every second.",
                body: "SetTimer(1.0, true);\n\nfunction Timer()\n{\n    \n}\n",
            },
            Snippet {
                label: "Log message",
                help: "Write a line to UnrealTournament.log.",
                body: "log(\"value is\" @ SomeVar);\n",
            },
            Snippet {
                label: "Replication",
                help: "Send variables from the server to clients.",
                body: "replication\n{\n    reliable if (Role == ROLE_Authority)\n        MyVar;\n}\n",
            },
        ]),
        Dialect::Ue2 => out.extend([
            Snippet {
                label: "Loop over players",
                help: "Visit every controller (players and bots).",
                body: "local Controller C;\nfor (C = Level.ControllerList; C != None; C = C.NextController)\n{\n    if (PlayerController(C) != None)\n    {\n        \n    }\n}\n",
            },
            Snippet {
                label: "Loop over actors",
                help: "DynamicActors skips static level geometry, so it's much faster than AllActors.",
                body: "local Pawn P;\nforeach DynamicActors(class'Pawn', P)\n{\n    \n}\n",
            },
            Snippet {
                label: "Timer",
                help: "Call Timer() every second.",
                body: "SetTimer(1.0, true);\n\nfunction Timer()\n{\n    \n}\n",
            },
            Snippet {
                label: "Log message",
                help: "Write a line to UT2004.log.",
                body: "log(\"value is\" @ SomeVar);\n",
            },
            Snippet {
                label: "Replication",
                help: "Send variables from the server to clients.",
                body: "replication\n{\n    reliable if (bNetDirty && Role == ROLE_Authority)\n        MyVar;\n}\n",
            },
        ]),
        Dialect::Ue3 => out.extend([
            Snippet {
                label: "Loop over players",
                help: "Visit every controller (players and bots).",
                body: "local Controller C;\nforeach WorldInfo.AllControllers(class'Controller', C)\n{\n    \n}\n",
            },
            Snippet {
                label: "Loop over actors",
                help: "DynamicActors skips static level geometry, so it's much faster than AllActors.",
                body: "local Pawn P;\nforeach DynamicActors(class'Pawn', P)\n{\n    \n}\n",
            },
            Snippet {
                label: "Timer",
                help: "Call a function every second. UE3 timers name the function to call.",
                body: "SetTimer(1.0, true, 'MyTimer');\n\nfunction MyTimer()\n{\n    \n}\n",
            },
            Snippet {
                label: "Log message",
                help: "Write a line to Launch.log. `log is a macro in UE3.",
                body: "`log(\"value is\" @ SomeVar);\n",
            },
            Snippet {
                label: "Replication",
                help: "Send variables to clients; UE3 only replicates variables here, functions use client/server.",
                body: "replication\n{\n    if (bNetDirty)\n        MyVar;\n}\n",
            },
        ]),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::outline::outline;

    #[test]
    fn every_template_renders_and_outlines() {
        for d in Dialect::ALL {
            for k in TemplateKind::ALL {
                let files = render(k, d, "MyMod", "Zapper");
                assert!(!files.is_empty());
                for f in &files {
                    assert!(!f.contents.contains("{{"), "{k:?}/{d:?} {}", f.name);
                    if f.place == Place::Classes {
                        let o = outline(&f.contents, d);
                        let stem = f.name.trim_end_matches(".uc");
                        assert_eq!(o.name.as_deref(), Some(stem), "{k:?}/{d:?}");
                        assert!(o.parent.is_some());
                    }
                }
            }
        }
        assert!(snippets(Dialect::Ue3)
            .iter()
            .any(|s| s.body.contains("`log")));
    }
}
