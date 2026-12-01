//! Target-package construction helpers for the convert path.
//!
//! v1 starts with a shared in-memory builder plus a UE4/UE5-style package
//! skeleton. Older-engine writers (UE1/UE2/UE3) and full binary layouts come
//! as the convert directions are implemented.

pub mod uax;
pub mod ue45;

use std::path::Path;

/// A package being assembled for a target engine/format.
///
/// This is intentionally just a mutable bag at first: per-engine writers push
/// their serialized bytes, export table, and a fidelity report into it, and
/// the CLI/GUI flush it to disk. The shape is stable enough to grow into a
/// real `FPackage` writer without changing the surface callers use.
#[derive(Debug, Default)]
pub struct ConvertedPackage {
    pub target: String,
    pub source_path: String,
    pub object_name: Option<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub body_bytes: Vec<u8>,
    pub name_map: Vec<String>,
    pub export_entries: Vec<ExportEntry>,
    pub fidelity_note: Option<String>,

    /// Provenance the convert path extracted from the source package, if any.
    /// For targets still under construction this can be a placeholder.
    pub provenance: Option<crate::convert::provenance::Provenance>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExportEntry {
    pub class_name: String,
    pub object_name: String,
    pub path_name: String,
    pub serialized_bytes: Vec<u8>,
}

impl ConvertedPackage {
    pub fn new(target: impl Into<String>, source_path: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            source_path: source_path.into(),
            ..Default::default()
        }
    }

    pub fn with_provenance(mut self, provenance: crate::convert::provenance::Provenance) -> Self {
        self.provenance = Some(provenance);
        self
    }

    pub fn with_object(mut self, object_name: impl Into<String>) -> Self {
        self.object_name = Some(object_name.into());
        self
    }

    pub fn push_warning(&mut self, note: impl Into<String>) {
        self.warnings.push(note.into());
    }

    pub fn push_error(&mut self, note: impl Into<String>) -> &mut Self {
        self.errors.push(note.into());
        self
    }

    pub fn set_body(&mut self, bytes: Vec<u8>) {
        self.body_bytes = bytes;
    }

    pub fn add_export(&mut self, entry: ExportEntry) {
        self.export_entries.push(entry);
    }

    pub fn note(&mut self, note: impl Into<String>) {
        let note = note.into();
        let existing = std::mem::take(&mut self.fidelity_note).unwrap_or_default();
        let combined = if existing.is_empty() {
            note.clone()
        } else if existing.contains(&note) {
            existing
        } else {
            format!("{existing}; {note}")
        };
        self.fidelity_note = Some(combined);
    }

    /// Try to write the package to disk. Returns the path on success.
    pub fn write_to(&self, output: &Path) -> std::io::Result<std::path::PathBuf> {
        let out = output.to_path_buf();
        if self.errors.is_empty() {
            std::fs::write(&out, &self.body_bytes)?;
        }
        Ok(out)
    }
}
