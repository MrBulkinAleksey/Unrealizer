//! Plain-language help for newcomers: what a compiler error means and how
//! to fix it, what a stock class is for, and what a keyword does.

use super::index::ClassIndex;
use super::outline::MemberKind;
use super::Dialect;

/// An explanation of a compiler message.
#[derive(Debug, Clone, PartialEq)]
pub struct ErrorHelp {
    pub meaning: &'static str,
    pub fix: &'static str,
}

/// (lowercase fragment of the compiler message, meaning, fix). First match wins,
/// so specific fragments come before general ones.
const ERRORS: &[(&str, &str, &str)] = &[
    ("unrecognized type", "The compiler doesn't know the class or struct type you used.",
     "Check the spelling. If it lives in another package (XWeapons, BotPack, UTGame...), that package must be listed before yours in EditPackages, or loaded with #exec OBJ LOAD."),
    ("superclass", "The class you extend couldn't be found.",
     "Check the spelling after 'extends', and make sure its package comes before yours in EditPackages."),
    ("bad or missing expression", "Something in this statement isn't a complete value or condition.",
     "Look for a missing operand, an unbalanced bracket, or a typo in a variable name on this line."),
    ("missing ';'", "A statement isn't ended with a semicolon.",
     "Add ';' at the end of the previous statement. The real mistake is often on the line above."),
    ("unexpected end of file", "The file ended while a block was still open.",
     "Count your braces: a '{' somewhere is missing its '}'."),
    ("unexpected '}'", "There is a closing brace with nothing to close.",
     "Remove the extra '}' or add the '{' that should come before it."),
    ("unexpected", "The compiler found a word or symbol where it expected something else.",
     "Check the line for a typo, a missing ';' on the line before, or a keyword used as a name."),
    ("type mismatch", "A value of one type is used where another type is needed.",
     "Convert it explicitly, for example int(F), float(I), string(X), or check you're passing the right variable."),
    ("call to", "A function call has the wrong arguments.",
     "Compare your arguments with the function's declaration (use Go to definition on the function name)."),
    ("unknown function", "There's no function with that name in this class or its parents.",
     "Check the spelling, or call it on the object that has it, like Pawn.SomeFunction()."),
    ("unknown member", "That object has no variable or function with this name.",
     "Check the spelling and the object's class. You may need to cast first: MyClass(Obj).Member."),
    ("bad command or expression", "This line isn't a valid statement.",
     "Check for a typo in the first word, or a missing 'local' declaration."),
    ("redefinition", "Something with this name is already declared.",
     "Rename one of them. A local can't share a name with a class variable or a parameter."),
    ("unused local", "A local variable is declared but never used.",
     "Harmless. Remove the 'local' line to silence it."),
    ("instance variables are only allowed", "A 'var' line comes after a function or state.",
     "Move all 'var' declarations to the top of the class, right after the class line."),
    ("variable declaration", "A variable is declared in the wrong place.",
     "'var' goes at the top of the class; 'local' goes at the very start of a function body."),
    ("local", "A 'local' declaration is out of place.",
     "Put every 'local' line at the very beginning of the function, before any other statement."),
    ("can't access", "You're using something marked private or protected from outside its class.",
     "Use a public accessor function, or subclass the class that owns it."),
    ("final", "You're overriding a function its parent marked 'final'.",
     "You can't override this one. Hook a different event, or call it instead of replacing it."),
    ("script vs. class name mismatch", "The file name and the class name differ.",
     "Rename the file so it matches the 'class' line exactly (MyGun.uc holds class MyGun)."),
    ("class name", "The file name and the class name differ.",
     "Rename the file so it matches the 'class' line exactly (MyGun.uc holds class MyGun)."),
    ("can't find files matching", "ucc found no .uc files for a package in EditPackages.",
     "Your sources must be in <Game>/<Package>/Classes/*.uc for UE1/UE2, or UTGame/Src/<Package>/Classes for UT3."),
    ("can't find", "The compiler couldn't find a package, file or object.",
     "Check the name and path. Packages you depend on must be compiled (or stock) and listed before yours."),
    ("defaultproperties", "A line in defaultproperties couldn't be read.",
     "Use Name=Value with no 'var' and no ';' in UE1/UE2. Strings need quotes, objects use Class'Package.Name'."),
    ("missing '='", "An assignment is missing its '='.",
     "In defaultproperties every line is Name=Value."),
    ("expecting", "The compiler expected a specific word or symbol here.",
     "The message names what it wanted; add it, usually a ')' or ';'."),
    ("native", "Native classes and functions need C++ code that mods can't ship.",
     "Remove 'native' from your class or function; only stock packages can use it."),
];

/// Explain a compiler message, if it's one we know.
pub fn explain_error(message: &str) -> Option<ErrorHelp> {
    let lower = message.to_ascii_lowercase();
    ERRORS
        .iter()
        .find(|(frag, _, _)| lower.contains(frag))
        .map(|&(_, meaning, fix)| ErrorHelp { meaning, fix })
}

/// (class, dialects it exists in, plain-language description).
const CLASSES: &[(&str, &[Dialect], &str)] = &[
    ("Object", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "The root of everything. Pure data and logic, no position in the world."),
    ("Actor", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "Anything that exists in a level: it has a location, can tick, touch, be spawned and destroyed, and replicate online."),
    ("Info", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "An invisible Actor used to hold game state or rules."),
    ("Mutator", &[Dialect::Ue1, Dialect::Ue2], "The easiest way to mod: changes rules or replaces items in any game type. Key hooks: CheckReplacement, ModifyPlayer, AlwaysKeep."),
    ("UTMutator", &[Dialect::Ue3], "UT3's mutator base. Extend it and override CheckReplacement, ModifyPlayer or InitMutator."),
    ("GameInfo", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "The rules of a match: scoring, spawning players, when the match ends. One exists per game, on the server only."),
    ("DeathMatch", &[Dialect::Ue1, Dialect::Ue2], "Free-for-all rules. Extend it to make a new game type."),
    ("TeamGame", &[Dialect::Ue1, Dialect::Ue2], "DeathMatch with teams."),
    ("UTGame", &[Dialect::Ue3], "UT3's game type base. Extend UTDeathmatch or UTTeamGame for a new mode."),
    ("Pawn", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "A body in the world that a player or bot controls: health, movement, inventory."),
    ("PlayerPawn", &[Dialect::Ue1], "UE1's player body: in UT99 the pawn and the player's input live in the same class."),
    ("TournamentPlayer", &[Dialect::Ue1], "UT99's player model base. Characters (TMale1, TFemale1...) extend it."),
    ("xPawn", &[Dialect::Ue2], "UT2004's player body. Characters are set up through .upl files and SpeciesType, not usually a new pawn class."),
    ("UTPawn", &[Dialect::Ue3], "UT3's player body."),
    ("Controller", &[Dialect::Ue2, Dialect::Ue3], "The brain that drives a Pawn. PlayerController is a human, AIController a bot."),
    ("PlayerController", &[Dialect::Ue2, Dialect::Ue3], "A human player's brain: input, camera, HUD, console commands (exec functions)."),
    ("AIController", &[Dialect::Ue2, Dialect::Ue3], "A bot's brain."),
    ("Bot", &[Dialect::Ue1, Dialect::Ue2], "The stock bot AI."),
    ("Inventory", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "Anything a pawn can carry: weapons, armor, powerups."),
    ("Weapon", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "A carried weapon. In UE2 the firing logic is split into WeaponFire classes (FireMode[0] primary, FireMode[1] alt)."),
    ("TournamentWeapon", &[Dialect::Ue1], "UT99's weapon base. Override Fire/AltFire and ProcessTraceHit; projectiles come from ProjectileClass."),
    ("WeaponFire", &[Dialect::Ue2], "One firing mode of a UT2004 weapon: fire rate, ammo use, animation, what it spawns."),
    ("InstantFire", &[Dialect::Ue2], "A hitscan WeaponFire: traces a line and damages what it hits."),
    ("ProjectileFire", &[Dialect::Ue2], "A WeaponFire that spawns a Projectile."),
    ("UTWeapon", &[Dialect::Ue3], "UT3's weapon base. Fire modes are arrays indexed 0/1: WeaponFireTypes, WeaponProjectiles, InstantHitDamage."),
    ("Ammunition", &[Dialect::Ue1, Dialect::Ue2], "The ammo a weapon holds."),
    ("Projectile", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "Something fired that flies and explodes or hits: rockets, flak, plasma. Override ProcessTouch and Explode."),
    ("Pickup", &[Dialect::Ue1, Dialect::Ue2], "An item lying in the level that gives inventory when touched."),
    ("TournamentPickup", &[Dialect::Ue1], "UT99's pickup base for armor, health and powerups."),
    ("WeaponPickup", &[Dialect::Ue2], "The pickup that gives a weapon in UT2004. Each weapon has one."),
    ("WeaponAttachment", &[Dialect::Ue2], "The third-person weapon mesh other players see, plus its muzzle flash and tracer effects."),
    ("DamageType", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "Describes a kind of damage: death messages, gibbing, armor behaviour. Used as a class, never spawned."),
    ("HUD", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "Draws the on-screen display each frame through a Canvas."),
    ("Interaction", &[Dialect::Ue2, Dialect::Ue3], "Hooks keyboard input and drawing on the client; handy for client-side mods."),
    ("ReplicationInfo", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "An Info that's replicated to every client."),
    ("PlayerReplicationInfo", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "Per-player data everyone can see: name, score, team, ping."),
    ("GameReplicationInfo", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "Match data everyone can see: time left, scores, server name."),
    ("LocalMessage", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "A localized on-screen message (\"Double Kill!\"). Sent with BroadcastLocalizedMessage."),
    ("NavigationPoint", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "A point bots use to find their way around a level."),
    ("Trigger", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "Fires an Event when something touches it."),
    ("Mover", &[Dialect::Ue1, Dialect::Ue2], "A moving brush: doors, lifts, platforms."),
    ("Emitter", &[Dialect::Ue2], "UT2004's particle system actor."),
    ("Vehicle", &[Dialect::Ue2, Dialect::Ue3], "A drivable Pawn."),
    ("ONSVehicle", &[Dialect::Ue2], "UT2004 Onslaught vehicle base (Karma physics)."),
    ("SpeciesType", &[Dialect::Ue2], "UT2004 character race: shared sounds, gibs and stats for a group of .upl characters."),
    ("UTFamilyInfo", &[Dialect::Ue3], "UT3 character family: which meshes, sounds and physics assets a character set uses."),
    ("GUIPage", &[Dialect::Ue2], "A UT2004 menu page."),
    ("Canvas", &[Dialect::Ue1, Dialect::Ue2, Dialect::Ue3], "The 2D drawing surface passed to HUD and Interaction draw events."),
];

/// (keyword, explanation).
const KEYWORDS: &[(&str, &str)] = &[
    ("class", "Starts a class: 'class MyThing extends ParentClass;'. The file name must match."),
    ("extends", "Names the parent class this one inherits everything from."),
    ("expands", "UE1's older spelling of 'extends'."),
    ("var", "A class variable. 'var()' makes it editable in UnrealEd; the group name goes in the brackets."),
    ("local", "A variable that exists only while the function runs. Must be at the top of the function."),
    ("function", "A block of code you can call. Override a parent's function by declaring one with the same name."),
    ("event", "A function the engine itself calls (Tick, Touch, PostBeginPlay...)."),
    ("simulated", "This function may run on clients too, not just the server. Needed for client-side effects."),
    ("state", "A mode an object can be in. Functions declared inside a state replace the normal ones while in it; GotoState('Name') switches."),
    ("auto", "On a state: the object starts in this state."),
    ("replication", "Says which variables and function calls are sent between server and clients."),
    ("reliable", "In replication: guaranteed to arrive, in order. 'unreliable' may be dropped."),
    ("defaultproperties", "Starting values for the class's variables. UE1/UE2: Name=Value lines with no semicolons."),
    ("super", "Calls the parent class's version: Super.PostBeginPlay()."),
    ("self", "The object this code is running on."),
    ("default", "'default.Speed' reads the class's starting value instead of this object's current value."),
    ("static", "A function that runs on the class, not an instance: class'MyClass'.static.Foo()."),
    ("config", "Saved to and loaded from an .ini file. On a class: config(User) picks User.ini."),
    ("globalconfig", "Like config, but subclasses share the parent's ini section."),
    ("localized", "Read from the language file (.int) so it can be translated."),
    ("native", "Implemented in the engine's C++. Mods can't add native code."),
    ("exec", "A console command: the player can type the function's name."),
    ("latent", "A function that takes time (Sleep, FinishAnim, MoveTo). Only usable in state code."),
    ("foreach", "Loops over actors: foreach AllActors(class'Pawn', P) { ... }. Prefer DynamicActors in UE2/UE3."),
    ("transient", "Not saved to disk."),
    ("placeable", "Can be placed in a level in UnrealEd (UE2/UE3)."),
    ("abstract", "Can't be spawned itself; only subclasses can."),
    ("within", "Every instance must have an Outer of this class (UE2/UE3)."),
    ("delegate", "A function variable you can point at another function at runtime (UE2/UE3)."),
    ("interface", "A list of functions a class promises to implement (UE3)."),
    ("dependson", "Compile this class after the named ones, so their types are known (UE3)."),
    ("ignores", "In a state: these functions do nothing while in this state."),
    ("goto", "In state code: jump to a label."),
    ("none", "The null object reference."),
    ("cpptext", "C++ code pasted into the generated header. Only for native classes."),
];

pub fn explain_keyword(word: &str) -> Option<&'static str> {
    KEYWORDS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(word))
        .map(|(_, d)| *d)
}

/// Curated description of a stock class.
pub fn stock_class(word: &str, dialect: Dialect) -> Option<&'static str> {
    CLASSES
        .iter()
        .find(|(c, ds, _)| c.eq_ignore_ascii_case(word) && ds.contains(&dialect))
        .map(|(_, _, d)| *d)
}

/// A plain-language card about a word under the cursor: a class (curated
/// text plus what the index knows), a member, or a keyword.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SymbolHelp {
    pub title: String,
    pub kind: String,
    pub summary: String,
    /// Extra lines: parent chain, declaration, counts.
    pub details: Vec<String>,
}

pub fn explain_symbol(
    word: &str,
    index: &ClassIndex,
    from: Option<usize>,
    dialect: Dialect,
) -> Option<SymbolHelp> {
    if word.is_empty() {
        return None;
    }
    if let Some(text) = explain_keyword(word) {
        return Some(SymbolHelp {
            title: word.to_string(),
            kind: "Keyword".into(),
            summary: text.into(),
            details: vec![],
        });
    }
    let curated = stock_class(word, dialect);
    if let Some(ci) = index.find(word) {
        let entry = index.get(ci)?;
        let o = &entry.outline;
        let mut details = Vec::new();
        let chain = index.ancestry_names(ci);
        if chain.len() > 1 {
            details.push(format!("Inherits: {}", chain.join(" › ")));
        }
        details.push(format!("Package: {}", entry.source.package));
        let count = |k: &[MemberKind]| o.members.iter().filter(|m| k.contains(&m.kind)).count();
        details.push(format!(
            "{} variables · {} functions · {} states · {} subclasses",
            count(&[MemberKind::Variable]),
            count(&[
                MemberKind::Function,
                MemberKind::Event,
                MemberKind::Delegate
            ]),
            count(&[MemberKind::State]),
            index.children(ci).len()
        ));
        if !o.modifiers.is_empty() {
            details.push(format!("Modifiers: {}", o.modifiers.join(" ")));
        }
        let summary = match (curated, o.doc.is_empty()) {
            (Some(c), _) => c.to_string(),
            (None, false) => o.doc.lines().take(6).collect::<Vec<_>>().join(" "),
            (None, true) => format!(
                "A class in {} extending {}.",
                entry.source.package,
                entry.parent().unwrap_or("nothing")
            ),
        };
        return Some(SymbolHelp {
            title: entry.name().to_string(),
            kind: "Class".into(),
            summary,
            details,
        });
    }
    if let Some(c) = curated {
        return Some(SymbolHelp {
            title: word.to_string(),
            kind: "Class".into(),
            summary: c.into(),
            details: vec![],
        });
    }
    let def = index.definition(word, from)?;
    let member = def.member?;
    let owner = index.get(def.class)?.name().to_string();
    let kind = match member.kind {
        MemberKind::Variable => "Variable",
        MemberKind::Constant => "Constant",
        MemberKind::Function => "Function",
        MemberKind::Event => "Event (called by the engine)",
        MemberKind::Delegate => "Delegate",
        MemberKind::State => "State",
        MemberKind::Struct => "Struct",
        MemberKind::Enum => "Enum",
        MemberKind::Replication | MemberKind::DefaultProperties => "Block",
    };
    let mut details = vec![member.signature.clone()];
    if let Some(s) = &member.state {
        details.push(format!("Only while in state {s}"));
    }
    let inherited = from.is_some_and(|f| f != def.class);
    let summary = if inherited {
        format!("Declared in {owner} (inherited), line {}.", member.line)
    } else {
        format!("Declared in {owner}, line {}.", member.line)
    };
    Some(SymbolHelp {
        title: member.name,
        kind: kind.into(),
        summary,
        details,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_common_errors() {
        let h = explain_error("Unrecognized type 'Weapn'").unwrap();
        assert!(h.fix.contains("EditPackages"));
        assert!(explain_error("Missing ';' before 'if'")
            .unwrap()
            .fix
            .contains(';'));
        assert!(explain_error("something nobody has seen").is_none());
    }

    #[test]
    fn explains_classes_per_dialect() {
        assert!(stock_class("weapon", Dialect::Ue2)
            .unwrap()
            .contains("WeaponFire"));
        assert!(stock_class("PlayerController", Dialect::Ue1).is_none());
        let idx = ClassIndex::default();
        let h = explain_symbol("simulated", &idx, None, Dialect::Ue2).unwrap();
        assert_eq!(h.kind, "Keyword");
        let h = explain_symbol("Mutator", &idx, None, Dialect::Ue1).unwrap();
        assert!(h.summary.contains("CheckReplacement"));
    }
}
