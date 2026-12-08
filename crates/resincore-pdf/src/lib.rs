//! PDF for the ResinCore browser (ADR 0028, `docs/design/pdf-viewer.md`): a parser and page
//! renderer in safe Rust that runs inside the sandboxed renderer process.
//!
//! - [`Pdf::parse`] reads the file structure: xref tables and streams, incremental updates,
//!   object streams, and a rebuild by scanning when the xref is damaged; then the page tree.
//! - [`Pdf::render_page`] runs a page's content stream into premultiplied RGBA: paths,
//!   fills, strokes, clips, text with embedded TrueType and CFF fonts (or the built-in face
//!   when a font is not embedded), images (Flate, JPEG, …) and form XObjects.
//! - Never: JavaScript, actions, external streams, embedded files, or any network or file
//!   access. Encrypted files are refused ([`PdfError::Encrypted`]).
//!
//! Every input is bounded by [`Limits`]: file size, objects, nesting, decoded bytes per
//! stream and per page, pages, operators and rasterization work per page, image pixels and
//! output size. When a per-page budget runs out the page is returned as far as it got.

mod cff;
mod cff_strings;
mod color;
mod document;
mod encoding;
mod encoding_data;
mod filter;
mod font;
pub mod fuzzing;
mod image;
mod object;
mod render;

use std::fmt;

pub use image::Rgba;

/// Resource limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest file.
    pub max_file_bytes: usize,
    /// Most objects in the cross-reference table.
    pub max_objects: usize,
    /// Deepest nesting of arrays and dictionaries.
    pub max_depth: u32,
    /// Largest decoded stream.
    pub max_stream_bytes: usize,
    /// Most decoded bytes per page render (and while parsing the file).
    pub max_decoded_total: u64,
    /// Longest chain of references followed.
    pub max_ref_chain: u32,
    /// Most pages.
    pub max_pages: usize,
    /// Most content operators per page (form XObjects included).
    pub max_ops: u64,
    /// Deepest nesting of form XObjects.
    pub max_form_depth: usize,
    /// Most pixels in one image.
    pub max_image_pixels: u64,
    /// Rasterization work units per page.
    pub max_work: u64,
    /// Flattened points per page.
    pub max_points: usize,
    /// Largest output side in pixels (the scale is reduced to fit).
    pub max_side: u32,
    /// Most output pixels (the scale is reduced to fit).
    pub max_pixels: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_file_bytes: 32 << 20,
            max_objects: 1_000_000,
            max_depth: 64,
            max_stream_bytes: 64 << 20,
            max_decoded_total: 256 << 20,
            max_ref_chain: 32,
            max_pages: 10_000,
            max_ops: 2_000_000,
            max_form_depth: 12,
            max_image_pixels: 64 << 20,
            max_work: 400_000_000,
            max_points: 4_000_000,
            max_side: 8192,
            max_pixels: 32 << 20,
        }
    }
}

/// Why a file or page could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfError {
    /// No `%PDF-` header.
    NotPdf,
    /// The structure is damaged beyond repair.
    Malformed(&'static str),
    /// The file is encrypted.
    Encrypted,
    /// Over a size limit.
    TooLarge,
    /// Over a count limit.
    TooComplex,
    /// A feature this reader does not implement.
    Unsupported(&'static str),
    /// No page with that index.
    NoSuchPage,
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PdfError::NotPdf => f.write_str("not a PDF file"),
            PdfError::Malformed(what) => write!(f, "damaged PDF ({what})"),
            PdfError::Encrypted => f.write_str("encrypted PDF"),
            PdfError::TooLarge => f.write_str("PDF too large"),
            PdfError::TooComplex => f.write_str("PDF too complex"),
            PdfError::Unsupported(what) => write!(f, "unsupported PDF feature ({what})"),
            PdfError::NoSuchPage => f.write_str("no such page"),
        }
    }
}

impl std::error::Error for PdfError {}

/// Whether `bytes` look like a PDF (`%PDF-` in the first 1024 bytes).
pub fn sniff(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(1024)]
        .windows(5)
        .any(|w| w == b"%PDF-")
}

/// A parsed PDF document.
#[derive(Debug)]
pub struct Pdf {
    doc: document::Document,
}

impl Pdf {
    /// Parses a file.
    pub fn parse(bytes: Vec<u8>, limits: Limits) -> Result<Pdf, PdfError> {
        Ok(Pdf {
            doc: document::Document::parse(bytes, limits)?,
        })
    }

    /// Number of pages (≥ 1).
    pub fn page_count(&self) -> usize {
        self.doc.pages.len()
    }

    /// Size of page `index` in points (1/72 inch), after `/Rotate`.
    pub fn page_size(&self, index: usize) -> Option<(f64, f64)> {
        render::page_size(&self.doc, index)
    }

    /// The document title from `/Info`, if any.
    pub fn title(&self) -> Option<String> {
        self.doc.title()
    }

    /// Renders page `index` at `scale` pixels per point, on white. The output may be smaller
    /// than asked when it would exceed [`Limits::max_side`] or [`Limits::max_pixels`].
    pub fn render_page(&self, index: usize, scale: f64) -> Result<Rgba, PdfError> {
        render::render_page(&self.doc, index, scale)
    }
}

#[cfg(test)]
mod tests;
