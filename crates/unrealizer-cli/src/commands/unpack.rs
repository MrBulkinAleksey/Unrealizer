//! `unpack`: extract a UMOD container (`.umod`, `.ut4mod`, console `.umd`)
//! or UE4/UE5 archives (`.pak`, `.utoc`/`.ucas`, or a whole `Paks` folder).

use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use unrealizer_core::archive::umod::{extract_all, read_umod};
use unrealizer_core::archive::{AesKey, GameFiles};

/// Parses `--aes-key`, falling back to `UNREALIZER_AES_KEY`.
pub fn aes_key(arg: Option<&str>) -> anyhow::Result<Option<AesKey>> {
    match arg {
        Some(k) => Ok(Some(AesKey::parse(k)?)),
        None => AesKey::from_env().transpose().map_err(Into::into),
    }
}

pub fn run_archives(
    inputs: &[PathBuf],
    output: &Path,
    list_only: bool,
    filter: Option<&str>,
    key: Option<AesKey>,
) -> anyhow::Result<()> {
    let vfs = GameFiles::open(inputs, key)?;
    for (p, why) in &vfs.skipped {
        eprintln!("skipped {}: {why}", p.display());
    }
    let filter = filter.map(str::to_ascii_lowercase);
    let wanted: Vec<_> = vfs
        .entries()
        .filter(|e| {
            filter
                .as_deref()
                .is_none_or(|f| e.path.to_ascii_lowercase().contains(f))
        })
        .collect();
    if list_only {
        for e in &wanted {
            println!("{:>10}  {}", e.size, e.path);
        }
        println!(
            "{} files in {} archive(s){}",
            wanted.len(),
            vfs.archive_count(),
            if vfs.script_objects.is_some() {
                ", engine class table loaded"
            } else {
                ""
            }
        );
        return Ok(());
    }
    let mut written = 0;
    let mut failed = 0;
    for e in wanted {
        let Some(safe) = unrealizer_core::archive::sanitize_archive_path(&e.path) else {
            eprintln!("skipped unsafe path {}", e.path);
            continue;
        };
        let rel = Path::new(&safe);
        if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            eprintln!("skipped unsafe path {}", e.path);
            continue;
        }
        let dest = output.join(rel);
        if dest.exists() {
            continue;
        }
        match vfs.read(&e.path) {
            Ok(bytes) => {
                if let Some(d) = dest.parent() {
                    std::fs::create_dir_all(d)?;
                }
                std::fs::write(&dest, bytes)?;
                written += 1;
            }
            Err(err) => {
                eprintln!("could not read {}: {err}", e.path);
                failed += 1;
            }
        }
    }
    println!("Unpacked {written} files into {}", output.display());
    if failed > 0 {
        println!("{failed} files could not be read (see above)");
    }
    println!("Next: unrealizer scan {}", output.display());
    Ok(())
}

pub fn run(container: &Path, output: &Path, list_only: bool) -> anyhow::Result<()> {
    let data =
        std::fs::read(container).with_context(|| format!("cannot read {}", container.display()))?;
    let umod = read_umod(&data).with_context(|| {
        format!(
            "{} is not a UMOD container (.umod, .ut4mod or .umd). Run `unrealizer scan` on it to see what it is.",
            container.display()
        )
    })?;
    if list_only {
        for e in &umod.entries {
            println!("{:>10}  {}", e.size, e.name);
        }
        println!("{} files", umod.entries.len());
        return Ok(());
    }
    let written = extract_all(&data, &umod, output).with_context(|| {
        format!(
            "could not unpack into {} (files that already exist are never overwritten)",
            output.display()
        )
    })?;
    println!("Unpacked {} files into {}", written.len(), output.display());
    println!("Next: unrealizer scan {}", output.display());
    Ok(())
}
