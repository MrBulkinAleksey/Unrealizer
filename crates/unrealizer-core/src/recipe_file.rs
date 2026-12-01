//! Shareable recipe files (`*.recipe.json`): a versioned envelope around a
//! mix recipe so people can post a mix and someone else can rebuild it from
//! their own game install. Spec: `docs/recipes/README.md`.
//!
//! ```json
//! { "unrealizer_recipe": 1, "kind": "character",
//!   "meta": { "title": "Night Merc", "author": "...", "games": ["ut2004"] },
//!   "recipe": { /* MixRecipe */ } }
//! ```
//!
//! Package paths may start with a game id (`ut2004:Animations/HumanFemaleA.ukx`),
//! which resolves against that game's install instead of the author's disk.
//! A bare `MixRecipe` (no envelope) still loads, as an untitled character;
//! a bare weapon recipe loads as a weapon.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{ParseError, Result};
use crate::games::{Game, GameInstall};
use crate::mixer::weapon::WeaponRecipe;
use crate::mixer::MixRecipe;

/// Envelope version this build reads and writes.
pub const RECIPE_FORMAT_VERSION: u32 = 1;

/// What a recipe builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeKind {
    Character,
    /// Weapon (with projectiles). The body is the weapon mixer's recipe,
    /// kept here as raw JSON.
    Weapon,
}

/// Who made it and what it needs; shown in the gallery.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecipeMeta {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Game ids whose files the recipe reads (`ut99`, `ut2004`, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub games: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// License of the recipe itself (never of the game assets).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub license: String,
    /// Preview image next to the recipe file (PNG/JPG), for the gallery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<PathBuf>,
}

/// A recipe file as written on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeFile {
    pub unrealizer_recipe: u32,
    pub kind: RecipeKind,
    #[serde(default)]
    pub meta: RecipeMeta,
    pub recipe: serde_json::Value,
}

impl RecipeFile {
    /// Parse an envelope, or a bare `MixRecipe` / `WeaponRecipe` (wrapped
    /// as a character or weapon).
    pub fn parse(text: &str) -> Result<RecipeFile> {
        let value: serde_json::Value = serde_json::from_str(text).map_err(invalid)?;
        if value.get("unrealizer_recipe").is_none() && is_bare_weapon(&value) {
            let weapon: WeaponRecipe = serde_json::from_value(value.clone()).map_err(invalid)?;
            return Ok(RecipeFile {
                unrealizer_recipe: RECIPE_FORMAT_VERSION,
                kind: RecipeKind::Weapon,
                meta: RecipeMeta {
                    title: weapon.name,
                    ..Default::default()
                },
                recipe: value,
            });
        }
        if value.get("unrealizer_recipe").is_none() {
            let mix: MixRecipe = serde_json::from_value(value.clone()).map_err(invalid)?;
            return Ok(RecipeFile {
                unrealizer_recipe: RECIPE_FORMAT_VERSION,
                kind: RecipeKind::Character,
                meta: RecipeMeta {
                    title: mix.name,
                    ..Default::default()
                },
                recipe: value,
            });
        }
        let file: RecipeFile = serde_json::from_value(value).map_err(invalid)?;
        if file.unrealizer_recipe > RECIPE_FORMAT_VERSION {
            return Err(ParseError::Unsupported(format!(
                "recipe format {} is newer than this Unrealizer reads ({}); update Unrealizer",
                file.unrealizer_recipe, RECIPE_FORMAT_VERSION
            )));
        }
        Ok(file)
    }

    /// The character recipe, or an error for other kinds.
    pub fn character(&self) -> Result<MixRecipe> {
        if self.kind != RecipeKind::Character {
            return Err(ParseError::Unsupported(format!(
                "a {:?} recipe is not a character recipe",
                self.kind
            )));
        }
        serde_json::from_value(self.recipe.clone()).map_err(invalid)
    }

    /// The weapon recipe, or an error for other kinds.
    pub fn weapon(&self) -> Result<WeaponRecipe> {
        if self.kind != RecipeKind::Weapon {
            return Err(ParseError::Unsupported(format!(
                "a {:?} recipe is not a weapon recipe",
                self.kind
            )));
        }
        serde_json::from_value(self.recipe.clone()).map_err(invalid)
    }

    /// Problems that would stop someone else from using this recipe.
    /// Empty = shareable. Does not touch the disk.
    pub fn check(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.meta.title.trim().is_empty() {
            out.push("meta.title is empty".into());
        }
        for g in &self.meta.games {
            if Game::from_id(g).is_none() {
                out.push(format!("meta.games: unknown game id `{g}`"));
            }
        }
        if !self.recipe.is_object() {
            out.push("recipe must be a JSON object".into());
        }
        if self.kind == RecipeKind::Character {
            match self.character() {
                Err(e) => out.push(format!("recipe: {e}")),
                Ok(mix) => {
                    if !mix.sources.contains_key(&mix.base) {
                        out.push(format!("base `{}` is not in sources", mix.base));
                    }
                    for pick in &mix.parts {
                        if !mix.sources.contains_key(&pick.source) {
                            out.push(format!("part source `{}` is not in sources", pick.source));
                        }
                    }
                }
            }
        }
        let mut recipe = self.recipe.clone();
        for_each_package_path(&mut recipe, &mut |p| {
            if let Some(problem) = portability_problem(Path::new(p), &self.meta.games) {
                out.push(problem);
            }
        });
        out
    }
}

/// Split `ut2004:Animations/X.ukx` into its game and game-relative path.
/// Windows drive letters (`C:`) are not game ids, so they pass through.
pub fn split_game_path(path: &Path) -> Option<(Game, PathBuf)> {
    let s = path.to_str()?;
    let (prefix, rest) = s.split_once(':')?;
    let game = Game::from_id(prefix)?;
    Some((game, PathBuf::from(rest.trim_start_matches(['/', '\\']))))
}

fn portability_problem(path: &Path, games: &[String]) -> Option<String> {
    if let Some((game, _)) = split_game_path(path) {
        if !games.iter().any(|g| g.eq_ignore_ascii_case(game.id())) {
            return Some(format!(
                "{} uses game `{}` which meta.games does not list",
                path.display(),
                game.id()
            ));
        }
        return None;
    }
    let s = path.to_string_lossy();
    let absolute = path.is_absolute() || s.starts_with('/') || s.get(1..2) == Some(":");
    absolute.then(|| {
        format!(
            "{} is an absolute path on the author's machine; use a game path like `ut2004:Animations/...`",
            path.display()
        )
    })
}

/// Visit every package path in a recipe body: string values of `package`
/// keys and entries of `skins` arrays, at any depth. That covers character
/// `sources` and weapon `sources` / `projectiles` alike.
fn for_each_package_path(value: &mut serde_json::Value, f: &mut dyn FnMut(&mut String)) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                match (key.as_str(), v) {
                    ("package", serde_json::Value::String(s)) => f(s),
                    ("skins", serde_json::Value::Array(items)) => {
                        for item in items {
                            if let serde_json::Value::String(s) = item {
                                f(s);
                            }
                        }
                    }
                    (_, v) => for_each_package_path(v, f),
                }
            }
        }
        serde_json::Value::Array(items) => {
            for v in items {
                for_each_package_path(v, f);
            }
        }
        _ => {}
    }
}

/// Turn every package path in the recipe body into a real file path: game
/// paths join the first detected install of that game, other relative paths
/// join `recipe_dir`. Errors name the game when no install of it was found.
pub fn resolve_paths(
    file: &mut RecipeFile,
    recipe_dir: &Path,
    installs: &[GameInstall],
) -> Result<()> {
    let mut err = None;
    for_each_package_path(&mut file.recipe, &mut |s| {
        if err.is_some() {
            return;
        }
        let p = PathBuf::from(&*s);
        let resolved = if let Some((game, rel)) = split_game_path(&p) {
            match installs.iter().find(|i| i.game == game) {
                Some(install) => install.root.join(rel),
                None => {
                    err = Some(ParseError::Unsupported(format!(
                        "this recipe needs {} files ({s}), but no {} install was found; pass its folder with --game-dir",
                        game.display_name(),
                        game.id()
                    )));
                    return;
                }
            }
        } else if p.is_relative() {
            recipe_dir.join(p)
        } else {
            p
        };
        *s = resolved.to_string_lossy().into_owned();
    });
    err.map_or(Ok(()), Err)
}

/// A bare recipe is a weapon's when it says so or has weapon-only keys
/// (fire modes, projectiles, or picks that list `parts` instead of `regions`).
fn is_bare_weapon(value: &serde_json::Value) -> bool {
    if let Some(kind) = value.get("kind").and_then(|k| k.as_str()) {
        return kind == "weapon";
    }
    value.get("fire_modes").is_some()
        || value.get("projectiles").is_some()
        || value
            .get("parts")
            .and_then(|p| p.as_array())
            .is_some_and(|picks| picks.iter().any(|p| p.get("parts").is_some()))
}

fn invalid(e: serde_json::Error) -> ParseError {
    ParseError::InvalidData {
        offset: 0,
        message: e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENVELOPE: &str = r#"{
      "unrealizer_recipe": 1, "kind": "character",
      "meta": { "title": "Night Merc", "games": ["ut2004"] },
      "recipe": {
        "name": "NightMerc", "base": "merc",
        "parts": [{ "source": "night", "regions": ["left_arm"] }],
        "sources": {
          "merc":  { "package": "ut2004:Animations/HumanFemaleA.ukx", "asset": "MercFemaleB" },
          "night": { "package": "ut2004:Animations/HumanFemaleA.ukx", "asset": "NightFemaleA",
                     "skins": ["ut2004:Textures/PlayerSkins.utx"] }
        }
      }
    }"#;

    #[test]
    fn envelope_parses_and_checks_clean() {
        let f = RecipeFile::parse(ENVELOPE).unwrap();
        assert_eq!(f.kind, RecipeKind::Character);
        assert_eq!(f.character().unwrap().name, "NightMerc");
        assert!(f.check().is_empty(), "{:?}", f.check());
    }

    #[test]
    fn bare_mix_recipe_still_loads() {
        let f = RecipeFile::parse(r#"{"name":"X","base":"a","sources":{"a":{"package":"a.ukx"}}}"#)
            .unwrap();
        assert_eq!(f.meta.title, "X");
        assert!(f.check().is_empty());
    }

    #[test]
    fn bare_weapon_recipe_loads_as_a_weapon() {
        let text = r#"{"name":"W","base":"a","parts":[{"source":"b","parts":["barrel"]}],
            "sources":{"a":{"package":"ut99:System/UPak.u","class":"CARifle"},
                       "b":{"package":"b.u","asset":"RL1st"}},
            "projectiles":{"r":{"package":"b.u","class":"UPakRocket"}}}"#;
        let mut f = RecipeFile::parse(text).unwrap();
        assert_eq!(f.kind, RecipeKind::Weapon);
        assert_eq!(f.meta.title, "W");
        assert!(f.character().is_err());
        let install = GameInstall {
            game: Game::Ut99,
            root: PathBuf::from("/games/ut99"),
        };
        resolve_paths(&mut f, Path::new("/recipes"), &[install]).unwrap();
        let w = f.weapon().unwrap();
        assert_eq!(
            w.sources["a"].package,
            Path::new("/games/ut99/System/UPak.u")
        );
        assert_eq!(w.projectiles["r"].package, Path::new("/recipes/b.u"));
    }

    #[test]
    fn newer_format_is_refused() {
        let text = ENVELOPE.replace("\"unrealizer_recipe\": 1", "\"unrealizer_recipe\": 99");
        assert!(RecipeFile::parse(&text).is_err());
    }

    #[test]
    fn check_flags_unshareable_recipes() {
        let text = ENVELOPE
            .replace("\"games\": [\"ut2004\"]", "\"games\": []")
            .replace(
                "ut2004:Textures/PlayerSkins.utx",
                "/opt/games/UT2004/Textures/PlayerSkins.utx",
            )
            .replace("\"base\": \"merc\"", "\"base\": \"nobody\"");
        let problems = RecipeFile::parse(&text).unwrap().check();
        assert!(problems.iter().any(|p| p.contains("base `nobody`")));
        assert!(problems.iter().any(|p| p.contains("absolute path")));
        assert!(problems.iter().any(|p| p.contains("does not list")));
    }

    #[test]
    fn game_paths_resolve_against_installs() {
        assert!(split_game_path(Path::new("C:/UT2004/a.ukx")).is_none());
        let mut file = RecipeFile::parse(ENVELOPE).unwrap();
        let none = resolve_paths(&mut file.clone(), Path::new("."), &[]).unwrap_err();
        assert!(none.to_string().contains("--game-dir"));
        let installs = [GameInstall {
            game: Game::Ut2004,
            root: PathBuf::from("/games/UT2004"),
        }];
        resolve_paths(&mut file, Path::new("."), &installs).unwrap();
        let mix = file.character().unwrap();
        assert_eq!(
            mix.sources["night"].skins[0],
            PathBuf::from("/games/UT2004/Textures/PlayerSkins.utx")
        );
    }

    #[test]
    fn weapon_kind_is_kept_raw_and_paths_checked() {
        let f = RecipeFile::parse(
            r#"{"unrealizer_recipe":1,"kind":"weapon","meta":{"title":"W","games":["ut99"]},
                "recipe":{"name":"W","base":"car",
                  "sources":{"car":{"package":"ut99:System/UPak.u"}},
                  "projectiles":{"rocket":{"package":"/opt/games/UPak.u","class":"UPakRocket"}}}}"#,
        )
        .unwrap();
        assert!(f.character().is_err());
        let problems = f.check();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("/opt/games/UPak.u"));
    }
}
