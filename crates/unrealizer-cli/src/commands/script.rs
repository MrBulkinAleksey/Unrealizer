//! `script`: UnrealScript source out of `.u` packages, class outlines, and
//! compiler-error explanations. The GUI editor is in unrealizer-viewer.

use std::path::Path;

use unrealizer_core::script::help::explain_error;
use unrealizer_core::script::outline::outline;
use unrealizer_core::script::source::{read_package_scripts, read_uc_file};
use unrealizer_core::script::Dialect;

/// Write every class's source to `<out>/<Package>/Classes/<Class>.uc`
/// (the layout `ucc batchexport` and `ucc make` use).
pub fn extract(package: &Path, out: &Path) -> anyhow::Result<()> {
    let scripts = read_package_scripts(package)?;
    let dir = out.join(&scripts.package).join("Classes");
    std::fs::create_dir_all(&dir)?;
    for s in &scripts.sources {
        // Write back as Latin-1 + CRLF, like the game's own files.
        let bytes: Vec<u8> = s
            .text
            .replace('\n', "\r\n")
            .chars()
            .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
            .collect();
        std::fs::write(dir.join(format!("{}.uc", s.class)), bytes)?;
    }
    println!(
        "{}: {} classes with source -> {}",
        scripts.package,
        scripts.sources.len(),
        dir.display()
    );
    if !scripts.stripped_classes.is_empty() {
        println!(
            "{} classes have no source in the package (stripped when cooked): {}",
            scripts.stripped_classes.len(),
            scripts
                .stripped_classes
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

/// Print a class outline from a `.uc` file, or one class of a `.u` package.
pub fn outline_cmd(path: &Path, class: Option<&str>) -> anyhow::Result<()> {
    let is_uc = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("uc"));
    let sources = if is_uc {
        let text = std::fs::read(path)?;
        let dialect = Dialect::guess(&String::from_utf8_lossy(&text));
        vec![read_uc_file(path, dialect)?]
    } else {
        read_package_scripts(path)?.sources
    };
    let mut shown = 0;
    for s in sources
        .iter()
        .filter(|s| class.is_none_or(|c| s.class.eq_ignore_ascii_case(c)))
    {
        shown += 1;
        let o = outline(&s.text, s.dialect);
        println!(
            "{}.{} extends {} [{}]",
            s.package,
            o.name.as_deref().unwrap_or(&s.class),
            o.parent.as_deref().unwrap_or("-"),
            s.dialect.label()
        );
        for m in &o.members {
            let state = m
                .state
                .as_deref()
                .map(|s| format!(" (state {s})"))
                .unwrap_or_default();
            println!("  {:>5}  {} {}{state}", m.line, m.kind.icon(), m.signature);
        }
    }
    if shown == 0 {
        anyhow::bail!("no matching class with source in {}", path.display());
    }
    Ok(())
}

/// Explain a compiler message in plain language.
pub fn explain(message: &str) -> anyhow::Result<()> {
    match explain_error(message) {
        Some(h) => println!("What it means: {}\nHow to fix it: {}", h.meaning, h.fix),
        None => println!("No explanation for that message yet."),
    }
    Ok(())
}
