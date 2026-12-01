use std::path::Path;

use std::io::Write;

pub fn run(package_path: &Path, json: bool) -> anyhow::Result<()> {
    let (package, _raw) = super::open_package(package_path)?;
    let h = &package.header;

    if json {
        let out = InfoJson {
            package: package_path.display().to_string(),
            tag: format!("0x{:08X}", h.tag),
            generation: format!("{}", h.generation),
            version: h.version,
            licensee_version: h.licensee_version,
            folder: h.folder_name.clone(),
            package_flags: format!("0x{:08X}", h.package_flags),
            names: h.name_count,
            name_offset: h.name_offset,
            exports: h.export_count,
            export_offset: h.export_offset,
            imports: h.import_count,
            import_offset: h.import_offset,
            guid: h.guid.map(|g| format!("{}", g)),
        };
        let mut out_handle = std::io::stdout();
        serde_json::to_writer_pretty(&mut out_handle, &out)?;
        out_handle.write_all(b"\n")?;
        return Ok(());
    }

    println!("Package: {}", package_path.display());
    println!("  Tag: 0x{:08X}", h.tag);
    println!("  Generation: {}", h.generation);
    println!("  Version: {} (licensee {})", h.version, h.licensee_version);
    println!("  Folder: {}", h.folder_name);
    println!("  Package flags: 0x{:08X}", h.package_flags);
    println!("  Names: {} (offset {})", h.name_count, h.name_offset);
    println!("  Exports: {} (offset {})", h.export_count, h.export_offset);
    println!("  Imports: {} (offset {})", h.import_count, h.import_offset);

    if let Some(guid) = h.guid {
        println!("  GUID: {guid}");
    }
    if !h.generations.is_empty() {
        println!("  Generations: {}", h.generations.len());
    }
    if let (Some(flags), false) = (h.compression_flags, h.compressed_chunks.is_empty()) {
        println!(
            "  Compression: flags 0x{:X}, {} chunk(s)",
            flags,
            h.compressed_chunks.len()
        );
    }

    Ok(())
}

#[derive(serde::Serialize)]
struct InfoJson {
    package: String,
    tag: String,
    generation: String,
    version: i32,
    licensee_version: i32,
    folder: String,
    package_flags: String,
    names: i32,
    name_offset: i32,
    exports: i32,
    export_offset: i32,
    imports: i32,
    import_offset: i32,
    guid: Option<String>,
}
