//! Generator `css-ua` (phase-2 design §14.1). Filled in by WP-C.

use std::path::Path;

use super::Generated;
use crate::Result;

/// Produce the generated files for `css-ua`.
pub fn generate(_root: &Path) -> Result<Generated> {
    Ok(Generated::Files(Vec::new()))
}
