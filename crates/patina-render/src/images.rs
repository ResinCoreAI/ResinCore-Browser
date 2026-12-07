//! Images of a page (phase-3 design §7, WP-IM): request `<img>` sources, decode lazily at
//! display size, answer layout's `ReplacedSource` with intrinsic sizes, give the rasterizer
//! the bitmaps.
//!
//! P0 status: stubs.

use patina_ipc::renderer::ResourceError;
use patina_ipc::types::ReqId;

use crate::output::PageOutput;
use crate::page::Page;

/// Image requests and decoded bitmaps of one page.
#[derive(Debug, Default)]
pub struct ImageState {}

impl patina_gfx::ImageSource for ImageState {
    /// P0 stub: no bitmaps yet.
    fn image(&self, image: u32) -> Option<patina_gfx::ImagePixels<'_>> {
        let _ = image;
        None
    }
}

impl Page {
    /// Requests for every subresource the page still needs (images in phase 3; style sheets
    /// move here when the shell's loader moves behind the browser). P0 stub: none.
    pub fn pending_resources(&mut self) -> Vec<PageOutput> {
        let _ = &self.images;
        Vec::new()
    }

    /// A requested resource arrived (`Ok(bytes)`) or failed. P0 stub.
    pub fn resource_arrived(
        &mut self,
        req: ReqId,
        result: Result<&[u8], ResourceError>,
    ) -> Vec<PageOutput> {
        let _ = (req, result);
        Vec::new()
    }
}
