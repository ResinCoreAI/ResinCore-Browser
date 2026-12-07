//! Test-only helpers for ResinCore (ADR 0015).
//!
//! - [`json`]: a small JSON reader for test data. Strings keep their UTF-16 code units so that
//!   lone surrogates (`"\uD800"`) in html5lib/WPT files survive.
//! - [`dat`]: parser for the html5lib `.dat` format (tree construction and encoding tests).
//! - [`expect`]: expectation (skip) lists with stale-entry detection.
//! - [`alloc`]: counting global allocator for deterministic allocation metrics.
//! - [`corpus`]: deterministic benchmark corpus built from the static-10 pages.
//! - [`sha256`]: SHA-256 for pinning test data.
//! - [`png`]: a compressing PNG writer for reference images awaiting review.
//!
//! This crate is a dev-dependency of engine crates and must never reach the shipped binary.

pub mod alloc;
pub mod corpus;
pub mod dat;
pub mod expect;
pub mod json;
pub mod png;
pub mod sha256;

use std::path::PathBuf;

/// Absolute path of the workspace root (the directory holding the top-level `Cargo.toml`).
pub fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR of this crate is <root>/crates/resincore-testutil.
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    here.parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .unwrap_or(here)
}

/// Path inside the workspace, e.g. `data_path("tests/data/html5lib-tests")`.
pub fn data_path(relative: &str) -> PathBuf {
    workspace_root().join(relative)
}
