//! Every icon and symbol the viewer draws must exist in egui's bundled
//! fonts; one that does not shows up as an empty box.

use std::path::Path;

/// Characters that only appear in test data, never on screen.
const TEST_DATA: &[char] = &['日', '本', '語', '🦀'];

fn collect(dir: &Path, found: &mut Vec<(char, String)>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            for (n, line) in text.lines().enumerate() {
                // Comments are not drawn.
                let code = line.split("//").next().unwrap_or("");
                for c in code.chars().filter(|c| !c.is_ascii()) {
                    found.push((c, format!("{}:{}", path.display(), n + 1)));
                }
            }
        }
    }
}

#[test]
fn every_ui_symbol_has_a_glyph() {
    let mut found = Vec::new();
    collect(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );

    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(Default::default(), |_| {});
    output.textures_delta.clear();
    let font = egui::FontId::proportional(14.0);

    let missing: Vec<String> = found
        .into_iter()
        .filter(|(c, _)| !TEST_DATA.contains(c))
        .filter(|(c, _)| !ctx.fonts_mut(|f| f.has_glyph(&font, *c)))
        .map(|(c, at)| format!("{c} (U+{:04X}) at {at}", c as u32))
        .collect();
    assert!(
        missing.is_empty(),
        "no glyph in the bundled fonts:\n{}",
        missing.join("\n")
    );
}
