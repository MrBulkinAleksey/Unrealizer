use std::path::Path;

use std::io::Write;
use unrealizer_core::package::{ObjectRef, Package};

pub fn run(package_path: &Path, json: bool) -> anyhow::Result<()> {
    let (package, _raw) = super::open_package(package_path)?;

    if json {
        let out = ListJson {
            package: package_path.display().to_string(),
            exports: package
                .exports
                .iter()
                .enumerate()
                .map(|(i, export)| ListEntry {
                    index: i,
                    class: resolve_class_name(&package, export.class),
                    object: export.object_name.clone(),
                })
                .collect(),
        };
        let mut out_handle = std::io::stdout();
        serde_json::to_writer_pretty(&mut out_handle, &out)?;
        out_handle.write_all(b"\n")?;
        return Ok(());
    }

    println!("{:<6} {:<32} Object Name", "Index", "Class");
    for (i, export) in package.exports.iter().enumerate() {
        let class_name = resolve_class_name(&package, export.class);
        println!("{:<6} {:<32} {}", i, class_name, export.object_name);
    }

    Ok(())
}

#[derive(serde::Serialize)]
struct ListJson {
    package: String,
    exports: Vec<ListEntry>,
}

#[derive(serde::Serialize)]
struct ListEntry {
    index: usize,
    class: String,
    object: String,
}

fn resolve_class_name(package: &Package, class: ObjectRef) -> String {
    match class {
        // An export with a null class is itself a class definition.
        ObjectRef::Null => "Class".to_string(),
        ObjectRef::Export(i) => package
            .exports
            .get(i as usize)
            .map(|e| e.object_name.clone())
            .unwrap_or_else(|| "<invalid export ref>".to_string()),
        ObjectRef::Import(i) => package
            .imports
            .get(i as usize)
            .map(|imp| imp.object_name.clone())
            .unwrap_or_else(|| "<invalid import ref>".to_string()),
    }
}
