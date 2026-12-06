//! Generator `width` (phase-1 design §11.4). Filled in by its work package.

use std::path::Path;

use super::Generated;
use crate::Result;

/// Produce the generated files for `width`.
pub fn generate(_root: &Path) -> Result<Generated> {
    Ok(Generated::Files(Vec::new()))
}
