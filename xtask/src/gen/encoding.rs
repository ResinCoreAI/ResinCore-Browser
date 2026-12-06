//! Generator `encoding` (phase-1 design §11.4). Filled in by its work package.

use std::path::Path;

use super::Generated;
use crate::Result;

/// Produce the generated files for `encoding`.
pub fn generate(_root: &Path) -> Result<Generated> {
    Ok(Generated::Files(Vec::new()))
}
