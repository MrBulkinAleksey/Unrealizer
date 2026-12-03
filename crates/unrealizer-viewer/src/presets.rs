//! Built-in showcase starter recipes bundled from `docs/recipes/examples/`.

use std::sync::OnceLock;

use unrealizer_core::recipe_file::{RecipeFile, RecipeKind};

#[derive(Debug, Clone)]
pub struct PresetEntry {
    pub id: &'static str,
    pub title: String,
    pub description: String,
    pub games: Vec<String>,
    pub json: &'static str,
}

const CHARACTER_SOURCES: &[(&str, &str)] = &[
    (
        "night-merc",
        include_str!("../../../docs/recipes/examples/night-merc.recipe.json"),
    ),
    (
        "corrupt-merc",
        include_str!("../../../docs/recipes/examples/corrupt-merc.recipe.json"),
    ),
    (
        "ironguard-merc",
        include_str!("../../../docs/recipes/examples/ironguard-merc.recipe.json"),
    ),
    (
        "iron-valkyrie",
        include_str!("../../../docs/recipes/examples/iron-valkyrie.recipe.json"),
    ),
    (
        "krall-jugg",
        include_str!("../../../docs/recipes/examples/krall-jugg.recipe.json"),
    ),
    (
        "skaarj-corrupt",
        include_str!("../../../docs/recipes/examples/skaarj-corrupt.recipe.json"),
    ),
];

const WEAPON_SOURCES: &[(&str, &str)] = &[
    (
        "eightball-minigun",
        include_str!("../../../docs/recipes/examples/eightball-minigun.recipe.json"),
    ),
    (
        "flak-leviathan",
        include_str!("../../../docs/recipes/examples/flak-leviathan.recipe.json"),
    ),
    (
        "plasma-link-hybrid",
        include_str!("../../../docs/recipes/examples/plasma-link-hybrid.recipe.json"),
    ),
    (
        "stinger-assault",
        include_str!("../../../docs/recipes/examples/stinger-assault.recipe.json"),
    ),
    (
        "tri-era-shock",
        include_str!("../../../docs/recipes/examples/tri-era-shock.recipe.json"),
    ),
    // Last: it needs UPak.u from Unreal Gold, which UT99 does not ship.
    (
        "rocket-car",
        include_str!("../../../docs/recipes/examples/rocket-car.recipe.json"),
    ),
];

fn build_entries(raw: &[(&'static str, &'static str)], expected: RecipeKind) -> Vec<PresetEntry> {
    raw.iter()
        .filter_map(|&(id, json)| {
            let file = RecipeFile::parse(json).ok()?;
            if file.kind != expected {
                return None;
            }
            Some(PresetEntry {
                id,
                title: if file.meta.title.is_empty() {
                    id.to_string()
                } else {
                    file.meta.title
                },
                description: file.meta.description,
                games: file.meta.games,
                json,
            })
        })
        .collect()
}

pub fn character_presets() -> &'static [PresetEntry] {
    static CACHE: OnceLock<Vec<PresetEntry>> = OnceLock::new();
    CACHE.get_or_init(|| build_entries(CHARACTER_SOURCES, RecipeKind::Character))
}

pub fn weapon_presets() -> &'static [PresetEntry] {
    static CACHE: OnceLock<Vec<PresetEntry>> = OnceLock::new();
    CACHE.get_or_init(|| build_entries(WEAPON_SOURCES, RecipeKind::Weapon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_presets_parse_and_check_clean() {
        let chars = character_presets();
        assert_eq!(chars.len(), 6);
        for p in chars {
            let f = RecipeFile::parse(p.json).unwrap();
            assert_eq!(f.kind, RecipeKind::Character);
            assert!(f.check().is_empty(), "{}: {:?}", p.id, f.check());
            f.character().unwrap();
        }
        let weapons = weapon_presets();
        assert_eq!(weapons.len(), 6);
        for p in weapons {
            let f = RecipeFile::parse(p.json).unwrap();
            assert_eq!(f.kind, RecipeKind::Weapon);
            assert!(f.check().is_empty(), "{}: {:?}", p.id, f.check());
            f.weapon().unwrap();
        }
    }
}
