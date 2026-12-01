//! UnrealScript tooling: lexing for highlighting, class outlines, a class
//! index with go-to-definition, source extraction from script packages,
//! compiling with the game's own `ucc`, plain-language help, and templates.
//!
//! Everything here is UI-free so the viewer's script editor, the CLI and any
//! other front end share it.

pub mod compile;
pub mod help;
pub mod index;
pub mod lexer;
pub mod outline;
pub mod source;
pub mod templates;

use crate::package::EngineGeneration;

/// The three UnrealScript dialects. UC2 is UE2 (Unreal Championship 2 shares
/// UT2004's language); UE4/5 have no UnrealScript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Dialect {
    /// UE1: Unreal, UT99.
    Ue1,
    /// UE2: UT2003/UT2004, Unreal Championship 2, Unreal II.
    #[default]
    Ue2,
    /// UE3: UT3, UDK.
    Ue3,
}

impl Dialect {
    pub const ALL: [Dialect; 3] = [Dialect::Ue1, Dialect::Ue2, Dialect::Ue3];

    pub fn label(self) -> &'static str {
        match self {
            Dialect::Ue1 => "UE1 · UT99",
            Dialect::Ue2 => "UE2 · UT2004 / UC2",
            Dialect::Ue3 => "UE3 · UT3",
        }
    }

    pub fn from_generation(generation: EngineGeneration) -> Self {
        match generation {
            EngineGeneration::Ue1 => Dialect::Ue1,
            EngineGeneration::Ue2 => Dialect::Ue2,
            _ => Dialect::Ue3,
        }
    }

    /// Guess the dialect from source text alone (for loose `.uc` files).
    pub fn guess(text: &str) -> Self {
        let lower = text.to_ascii_lowercase();
        let ue3 = [
            "`log",
            "`if",
            "`define",
            "`include",
            " implements(",
            "repnotify",
            "dependson(",
            "<tooltip",
        ];
        if ue3.iter().any(|m| lower.contains(m)) || lower.contains("extends ut") {
            return Dialect::Ue3;
        }
        let ue1 = [
            "playerpawn",
            "tournamentweapon",
            "tournamentplayer",
            "botpack.",
        ];
        let ue2 = [
            "playercontroller",
            "xpawn",
            "weaponfire",
            "dynamicactors",
            "xweapons",
            "emitter",
        ];
        if ue1.iter().any(|m| lower.contains(m)) && !ue2.iter().any(|m| lower.contains(m)) {
            return Dialect::Ue1;
        }
        Dialect::Ue2
    }
}
