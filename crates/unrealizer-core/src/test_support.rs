//! Shared helpers for optional real-game sample tests.
//!
//! Public clones exclude `test-assets/` so no copyrighted game files ship in
//! the repository. Set `UNREALIZER_TEST_ASSETS` to a local sample directory to
//! run the real-package tests, or leave it unset when `test-assets/` is absent
//! to skip them cleanly.

use std::path::{Path, PathBuf};

/// Locate the real-game test-assets root, if present.
///
/// If `UNREALIZER_TEST_ASSETS` is set, only that directory is checked (so an
/// empty or nonexistent value simulates a clean checkout without `test-assets/`).
pub fn test_assets_dir(manifest_dir: &str) -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("UNREALIZER_TEST_ASSETS") {
        if raw.is_empty() {
            return None;
        }
        let path = PathBuf::from(raw);
        return path.exists().then_some(path);
    }
    let fallback = Path::new(manifest_dir).join("../../test-assets");
    fallback.exists().then_some(fallback)
}

/// Locate a single file or subdirectory under the test-assets root.
pub fn test_asset(manifest_dir: &str, rel: &str) -> Option<PathBuf> {
    let candidate = test_assets_dir(manifest_dir)?.join(rel);
    candidate.exists().then_some(candidate)
}
