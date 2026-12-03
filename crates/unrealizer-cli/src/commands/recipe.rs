//! `recipe check` and `recipe gallery`: validate shareable recipe files and
//! render a folder of them as one static HTML page (docs/recipes/README.md).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;
use unrealizer_core::recipe_file::{RecipeFile, RecipeKind};

pub fn check(files: &[PathBuf], json: bool) -> anyhow::Result<()> {
    let mut results = Vec::new();
    let mut failed = 0;
    // A folder stands for every *.recipe.json inside it, as with `gallery`.
    let mut expanded = Vec::new();
    for path in files {
        if path.is_dir() {
            let mut found = Vec::new();
            find_recipes(path, &mut found)
                .with_context(|| format!("failed to read {}", path.display()))?;
            found.sort();
            expanded.extend(found);
        } else {
            expanded.push(path.clone());
        }
    }
    for path in &expanded {
        let problems = match std::fs::read_to_string(path) {
            Err(e) => vec![format!("cannot read: {e}")],
            Ok(text) => match RecipeFile::parse(&text) {
                Err(e) => vec![e.to_string()],
                Ok(f) => f.check(),
            },
        };
        if !problems.is_empty() {
            failed += 1;
        }
        results.push((path.display().to_string(), problems));
    }
    if json {
        let out: Vec<_> = results
            .iter()
            .map(|(f, p)| serde_json::json!({ "file": f, "ok": p.is_empty(), "problems": p }))
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        for (file, problems) in &results {
            if problems.is_empty() {
                println!("ok    {file}");
            } else {
                println!("FAIL  {file}");
                for p in problems {
                    println!("      - {p}");
                }
            }
        }
    }
    if failed > 0 {
        anyhow::bail!("{failed} of {} recipe(s) failed the check", files.len());
    }
    Ok(())
}

/// Every `*.recipe.json` under `dir`, sorted by path.
fn find_recipes(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            find_recipes(&path, out)?;
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".recipe.json"))
        {
            out.push(path);
        }
    }
    Ok(())
}

pub fn gallery(dir: &Path, output: &Path) -> anyhow::Result<()> {
    let mut paths = Vec::new();
    find_recipes(dir, &mut paths).with_context(|| format!("failed to read {}", dir.display()))?;
    paths.sort();
    let out_dir = output.parent().unwrap_or(Path::new("."));

    let mut cards = String::new();
    let mut count = 0;
    for path in &paths {
        let text = std::fs::read_to_string(path)?;
        let file = match RecipeFile::parse(&text) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("skipping {}: {e}", path.display());
                continue;
            }
        };
        count += 1;
        cards.push_str(&card(&file, path, out_dir));
    }

    let html = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Unrealizer recipe gallery</title>
<style>
:root {{ --bg:#f6f6f4; --card:#fff; --text:#1d1d1b; --muted:#6b6b66; --line:#e2e1dc; --accent:#0f6fde; }}
@media (prefers-color-scheme: dark) {{ :root {{ --bg:#151515; --card:#1f1f1f; --text:#ececea; --muted:#a3a39d; --line:#33332f; --accent:#5aa2ff; }} }}
* {{ box-sizing:border-box; }}
body {{ margin:0; background:var(--bg); color:var(--text); font:15px/1.5 system-ui, sans-serif; }}
main {{ max-width:1100px; margin:0 auto; padding:32px 16px; }}
h1 {{ margin:0 0 4px; font-size:28px; }}
.lede {{ color:var(--muted); margin:0 0 24px; }}
.grid {{ display:grid; grid-template-columns:repeat(auto-fill, minmax(300px, 1fr)); gap:16px; }}
.card {{ background:var(--card); border:1px solid var(--line); border-radius:10px; overflow:hidden; display:flex; flex-direction:column; }}
.card img {{ width:100%; aspect-ratio:4/3; object-fit:cover; background:var(--line); display:block; }}
.body {{ padding:14px 16px 16px; display:flex; flex-direction:column; gap:8px; }}
.card h2 {{ margin:0; font-size:18px; }}
.by, .parts {{ color:var(--muted); font-size:13px; margin:0; }}
.chips {{ display:flex; flex-wrap:wrap; gap:6px; }}
.chip {{ border:1px solid var(--line); border-radius:999px; padding:1px 9px; font-size:12px; }}
.chip.kind {{ border-color:var(--accent); color:var(--accent); }}
code {{ font:12px ui-monospace, monospace; background:var(--bg); border:1px solid var(--line); border-radius:6px; padding:6px 8px; display:block; overflow-x:auto; white-space:nowrap; }}
a {{ color:var(--accent); }}
</style></head>
<body><main>
<h1>Recipe gallery</h1>
<p class="lede">{count} recipe(s). Each one rebuilds from your own game files: no game assets are included.</p>
<div class="grid">
{cards}</div>
</main></body></html>
"#
    );
    std::fs::write(output, html)
        .with_context(|| format!("failed to write {}", output.display()))?;
    println!("wrote {} ({count} recipe(s))", output.display());
    Ok(())
}

fn card(file: &RecipeFile, path: &Path, out_dir: &Path) -> String {
    let m = &file.meta;
    let recipe_dir = path.parent().unwrap_or(Path::new("."));
    let link = relative(path, out_dir);
    let mut s = String::from("<article class=\"card\">");
    if let Some(preview) = &m.preview {
        let src = relative(&recipe_dir.join(preview), out_dir);
        let _ = write!(s, "<img src=\"{}\" alt=\"\">", esc(&src));
    }
    s.push_str("<div class=\"body\">");
    let _ = write!(s, "<h2>{}</h2>", esc(&m.title));
    if !m.author.is_empty() {
        let _ = write!(s, "<p class=\"by\">by {}</p>", esc(&m.author));
    }
    if !m.description.is_empty() {
        let _ = write!(s, "<p>{}</p>", esc(&m.description));
    }
    let kind = match file.kind {
        RecipeKind::Character => "character",
        RecipeKind::Weapon => "weapon",
    };
    let _ = write!(
        s,
        "<div class=\"chips\"><span class=\"chip kind\">{kind}</span>"
    );
    for g in m.games.iter().chain(&m.tags) {
        let _ = write!(s, "<span class=\"chip\">{}</span>", esc(g));
    }
    s.push_str("</div>");
    if let Ok(mix) = file.character() {
        let picks: Vec<String> = mix
            .parts
            .iter()
            .map(|p| {
                let regions: Vec<String> = p
                    .regions
                    .iter()
                    .map(|r| {
                        serde_json::to_value(r)
                            .ok()
                            .and_then(|v| v.as_str().map(String::from))
                            .unwrap_or_default()
                    })
                    .collect();
                format!("{} from {}", regions.join(", "), p.source)
            })
            .collect();
        let _ = write!(
            s,
            "<p class=\"parts\">Base: {}{}</p>",
            esc(&mix.base),
            if picks.is_empty() {
                String::new()
            } else {
                format!("; {}", esc(&picks.join("; ")))
            }
        );
        let _ = write!(s, "<code>unrealizer mix {} -o out/</code>", esc(&link));
    }
    let _ = write!(s, "<a href=\"{}\">Download recipe</a>", esc(&link));
    if !m.license.is_empty() {
        let _ = write!(s, "<p class=\"by\">Recipe license: {}</p>", esc(&m.license));
    }
    s.push_str("</div></article>\n");
    s
}

/// `path` relative to `base` when it sits under it, else as given.
fn relative(path: &Path, base: &Path) -> String {
    let p = path.strip_prefix(base).unwrap_or(path);
    p.to_string_lossy().replace('\\', "/")
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
