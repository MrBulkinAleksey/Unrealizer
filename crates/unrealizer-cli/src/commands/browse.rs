//! Browse a package: structured summary plus per-export metadata.
//!
//! This is the human/AI-friendly "what is in this package?" command. The GUI
//! renders the same information; the CLI is the automation/auditing surface.

use std::io::Write;
use std::path::Path;

use unrealizer_core::package::Package;

#[derive(serde::Serialize)]
struct BrowseOutput {
    package: String,
    header: HeaderInfo,
    exports: Vec<ExportInfo>,
    focused: Option<ExportInfo>,
}

#[derive(Clone, serde::Serialize)]
struct HeaderInfo {
    tag: String,
    generation: String,
    version: i32,
    licensee_version: i32,
    folder: String,
    package_flags: String,
    names: i32,
    exports: i32,
    imports: i32,
    guid: Option<String>,
}

#[derive(serde::Serialize, Clone)]
struct ExportInfo {
    index: usize,
    class: String,
    object: String,
    kind: String,
    raw_size: Option<i64>,
    offset: Option<i64>,
}

fn kind_for(_package: &Package, class: &str) -> &'static str {
    let class = class.to_ascii_uppercase();
    if class.contains("TEXTURE") || class.contains("TEXTURE2D") {
        return "texture";
    }
    if class.contains("SKELETALMESH") {
        return "skeletal_mesh";
    }
    if class.contains("STATICMESH") {
        return "static_mesh";
    }
    if class.contains("MESH") {
        return "mesh";
    }
    if class.contains("ANIM") || class.contains("SEQUENCE") {
        return "animation";
    }
    if class.contains("MATERIAL") || class.contains("MATERIALINSTANCE") {
        return "material";
    }
    if class.contains("SOUND") || class.contains("WAVE") || class.contains("MUSIC") {
        return "sound";
    }
    if class.contains("PALETTE") {
        return "palette";
    }
    "unknown"
}

fn header_info(h: &Package) -> HeaderInfo {
    HeaderInfo {
        tag: format!("0x{:08X}", h.header.tag),
        generation: format!("{}", h.header.generation),
        version: h.header.version,
        licensee_version: h.header.licensee_version,
        folder: h.header.folder_name.clone(),
        package_flags: format!("0x{:08X}", h.header.package_flags),
        names: h.header.name_count,
        exports: h.header.export_count,
        imports: h.header.import_count,
        guid: h.header.guid.map(|g| format!("{}", g)),
    }
}

fn export_info(
    package: &Package,
    export: &unrealizer_core::package::ExportEntry,
    index: usize,
) -> ExportInfo {
    let class_name = class_name_for(package, export.class);
    ExportInfo {
        index,
        class: class_name.clone(),
        object: export.object_name.clone(),
        kind: kind_for(package, &class_name).to_string(),
        raw_size: if export.serial_size > 0 {
            Some(export.serial_size)
        } else {
            None
        },
        offset: if export.serial_offset > 0 || export.serial_size > 0 {
            Some(export.serial_offset)
        } else {
            None
        },
    }
}

fn class_name_for(package: &Package, class: unrealizer_core::package::ObjectRef) -> String {
    match class {
        unrealizer_core::package::ObjectRef::Null => "Class".to_string(),
        unrealizer_core::package::ObjectRef::Export(i) => package
            .exports
            .get(i as usize)
            .map(|e| e.object_name.clone())
            .unwrap_or_else(|| "<invalid export ref>".to_string()),
        unrealizer_core::package::ObjectRef::Import(i) => package
            .imports
            .get(i as usize)
            .map(|imp| imp.object_name.clone())
            .unwrap_or_else(|| "<invalid import ref>".to_string()),
    }
}

pub fn run(package_path: &Path, object: Option<&str>, json: bool) -> anyhow::Result<()> {
    let (package, _raw) = super::open_package(package_path)?;

    let header = header_info(&package);
    let exports: Vec<_> = package
        .exports
        .iter()
        .enumerate()
        .map(|(i, e)| export_info(&package, e, i))
        .collect();

    let focused = object.map(|obj| {
        let key = if let Ok(n) = obj.parse::<usize>() {
            n
        } else {
            // Try to match by object name (case-insensitive).
            exports
                .iter()
                .position(|e| e.object.eq_ignore_ascii_case(obj))
                .unwrap_or_else(|| {
                    panic!(
                        "`{}` is not a valid export name or index in {}",
                        obj,
                        package_path.display()
                    )
                })
        };
        if key >= exports.len() {
            panic!("export index {} out of range (have {})", key, exports.len());
        }
        exports[key].clone()
    });

    let json_out = BrowseOutput {
        package: package_path.display().to_string(),
        header: header.clone(),
        exports: exports.clone(),
        focused: focused.clone(),
    };

    if json {
        let mut out_handle = std::io::stdout();
        serde_json::to_writer_pretty(&mut out_handle, &json_out)?;
        out_handle.write_all(b"\n")?;
    } else {
        let BrowseOutput {
            package: _,
            header,
            exports,
            focused,
        } = json_out;
        human_output(package_path, &header, &exports, &focused);
    }

    Ok(())
}

fn human_output(
    package_path: &Path,
    header: &HeaderInfo,
    exports: &[ExportInfo],
    focused: &Option<ExportInfo>,
) {
    println!("\n{}", package_path.display());
    println!("  engine generation: {}", header.generation);
    println!(
        "  package version: {} (licensee {})",
        header.version, header.licensee_version
    );
    if !header.folder.is_empty() {
        println!("  folder: {}", header.folder);
    }
    if let Some(ref guid) = header.guid {
        println!("  guid: {guid}");
    }
    println!(
        "  {} names, {} exports, {} imports",
        header.names, header.exports, header.imports
    );

    if exports.is_empty() {
        println!("  (no exports)");
        return;
    }

    println!(
        "\n{:<6} {:<14} {:<32} {:<12} Size",
        "Idx", "Kind", "Object Name", "Class"
    );
    for e in exports {
        let size = e
            .raw_size
            .map(|s| format!("{} B", s))
            .unwrap_or_else(|| "-".to_string());
        println!(
            "{:<6} {:<14} {:<32} {:<12} {}",
            e.index, e.kind, e.object, e.class, size
        );
    }

    if let Some(f) = focused {
        println!("\nFocused export #{}: {} ({})", f.index, f.object, f.kind);
        println!("  class: {}", f.class);
        if let Some(s) = f.raw_size {
            println!("  serialized size: {s} bytes");
        }
    }
}
