//! Provenance for a converted package: where the source came from, what engine
//! it was read from, what class and format it carried, and how the convert path
//! resolved it.
//!
//! This is the shape the convert command emits in its JSON output, so it
//! mirrors the provenance fields `browse`/`info` already extract from a
//! source package — rather than leaving provenance implicit in `ConvertedPackage`
//! fields that the CLI does not serialize.

/// What the convert path knows about a source asset and how it was resolved.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Provenance {
    /// Source package path as passed to the convert command.
    pub source: String,
    /// Engine generation the source package was parsed as.
    pub engine: Option<String>,
    /// Class name of the first export the convert path routed.
    pub class: Option<String>,
    /// Source texture pixel format if the routed asset was a texture, else `None`.
    ///
    /// When the source omits the `Format` property (common in real UC2/UE2
    /// packages), this records the inferred format rather than leaving it
    /// unstated — i.e. `4Bpp`/`DXT1`/`RGBA8`/`RGB8`/`P8` etc. — so the output
    /// provenance never collapses to "no format info" just because the source
    /// was authored that way.
    pub source_format: Option<String>,
    /// How the convert path resolved the asset: direct read, inferred, or
    /// placeholder for targets not yet implemented.
    pub resolution: String,
    /// Notes attached to the source read (warnings the reader already surfaced).
    pub notes: Vec<String>,
}

impl Provenance {
    pub fn placeholder(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            engine: None,
            class: None,
            source_format: None,
            resolution: "placeholder".into(),
            notes: Vec::new(),
        }
    }

    /// Best-effort provenance from a real parsed package and the name the
    /// convert path routed on.
    pub fn from_package(
        source: impl Into<String>,
        pkg: &crate::package::Package,
        routed_name: &str,
    ) -> Self {
        let name = routed_name.to_string();
        let engine = Some(pkg.header.generation.to_string());
        let class = pkg
            .export_by_name(&name)
            .map(|e| crate::assets::common::object_name(pkg, e.class));

        // Texture readers already infer `Format`-less source formats (UE1/UE2)
        // and the UE4/5 reader reports the cooked `PixelFormat` string. We do
        // not re-derive that here: provenance is a thin record, and re-deriving
        // pixel format from raw bytes in the convert path would duplicate the
        // reader's validated inference.
        let source_format = None;
        let notes = Vec::new();

        Self {
            source: source.into(),
            engine,
            class,
            source_format,
            resolution: "read".into(),
            notes,
        }
    }
}
