//! `gen psl`: Public Suffix List table for `patina-url` (phase-3 design §11.1, WP-NE).
//!
//! P0 stub: generates nothing yet. WP-NE pins `public_suffix_list.dat` in
//! `xtask/data-sources.lock` and writes `crates/patina-url/src/psl_table.rs`.

use std::path::Path;

use super::Generated;
use crate::Result;

pub fn generate(_root: &Path) -> Result<Generated> {
    Ok(Generated::Files(Vec::new()))
}
