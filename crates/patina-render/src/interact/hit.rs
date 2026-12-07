//! Hit testing on the fragment tree (design §8).

use crate::output::HitResult;
use crate::page::Page;

impl Page {
    /// What is under viewport point (`x`, `y`) in CSS px at root scroll `scroll_y`.
    /// P0 stub: nothing.
    pub fn hit_test(&self, x: i32, y: i32, scroll_y: i32) -> HitResult {
        let _ = (x, y, scroll_y);
        HitResult::default()
    }
}
