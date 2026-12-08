//! `cargo xtask vendor-check [--write]`: integrity of vendored test data (ADR 0015).
//!
//! Each vendored directory holds `MANIFEST.sha256` with one line per file:
//! `<sha256>  <path relative to the directory>`, sorted by path.

use std::path::{Path, PathBuf};

use crate::Result;
use crate::codegen::sha256_hex;

/// Directories whose contents are vendored unmodified.
pub const VENDORED: &[&str] = &[
    "tests/data/html5lib-tests",
    "crates/resincore-encoding/data",
    "crates/resincore-html/data",
    "crates/resincore-text/data/fonts",
    "crates/resincore-css/tests/data/css-parsing-tests",
    "crates/resincore-script/tests/data/test262",
    // Phase 3 (design §19, ADR 0022). Empty until their work package vendors files.
    "crates/resincore-layout/tests/data/wpt-position",
    "crates/resincore-layout/tests/data/wpt-flexbox",
    "crates/resincore-layout/tests/data/wpt-tables",
    "crates/resincore-text/data/test-fonts",
    "crates/resincore-image/tests/data/images",
    "crates/resincore-render/tests/data/sites",
    // Web fonts (ADR 0027): the brotli dictionary and the reference decoder's test vectors.
    "crates/resincore-brotli/data",
    "crates/resincore-brotli/tests/data",
];

const MANIFEST: &str = "MANIFEST.sha256";

fn walk(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, base, out)?;
        } else if p.file_name().is_some_and(|n| n != MANIFEST) {
            out.push(
                p.strip_prefix(base)
                    .map_err(|e| e.to_string())?
                    .to_path_buf(),
            );
        }
    }
    Ok(())
}

fn manifest_for(dir: &Path) -> Result<String> {
    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    let mut lines: Vec<String> = files
        .iter()
        .map(|rel| {
            let bytes = std::fs::read(dir.join(rel)).map_err(|e| e.to_string())?;
            let name = rel.to_string_lossy().replace('\\', "/");
            Ok(format!("{}  {name}", sha256_hex(&bytes)))
        })
        .collect::<Result<_>>()?;
    lines.sort_by(|a, b| a[66..].cmp(&b[66..]));
    Ok(lines.join("\n") + "\n")
}

/// Entry point for `cargo xtask vendor-check`.
pub fn run(root: &Path, args: &[String]) -> Result<()> {
    let write = args.iter().any(|a| a == "--write");
    let mut bad = Vec::new();
    for rel in VENDORED {
        let dir = root.join(rel);
        let expected = manifest_for(&dir)?;
        let path = dir.join(MANIFEST);
        if write {
            std::fs::write(&path, &expected).map_err(|e| e.to_string())?;
            println!("vendor-check: wrote {rel}/{MANIFEST}");
        } else {
            let current = std::fs::read_to_string(&path).unwrap_or_default();
            if current.replace("\r\n", "\n") != expected {
                bad.push(*rel);
            } else {
                println!("vendor-check: {rel} ok");
            }
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "vendored data changed or MANIFEST.sha256 is stale in: {} (if intended, run `cargo xtask vendor-check --write` and explain in the PR)",
            bad.join(", ")
        ))
    }
}
