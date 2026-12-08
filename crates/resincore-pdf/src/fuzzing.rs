//! Entry points for the fuzz targets (`fuzz/fuzz_targets/pdf_*.rs`): small limits so every
//! input finishes quickly, and invariants checked on the output.

use crate::{Limits, Pdf};

/// Limits for fuzzing.
pub fn limits() -> Limits {
    Limits {
        max_file_bytes: 1 << 20,
        max_objects: 20_000,
        max_depth: 32,
        max_stream_bytes: 4 << 20,
        max_decoded_total: 16 << 20,
        max_ref_chain: 16,
        max_pages: 64,
        max_ops: 50_000,
        max_form_depth: 6,
        max_image_pixels: 1 << 20,
        max_work: 5_000_000,
        max_points: 200_000,
        max_side: 256,
        max_pixels: 1 << 16,
    }
}

/// `pdf_parse`: the file structure, page tree and title.
pub fn parse(data: &[u8]) {
    if let Ok(pdf) = Pdf::parse(data.to_vec(), limits()) {
        assert!(pdf.page_count() >= 1);
        for i in 0..pdf.page_count() {
            let (w, h) = pdf.page_size(i).expect("page");
            assert!(w >= 1.0 && h >= 1.0);
        }
        let _ = pdf.title();
    }
}

/// `pdf_render`: the first two pages at a small scale.
pub fn render(data: &[u8]) {
    let Ok(pdf) = Pdf::parse(data.to_vec(), limits()) else {
        return;
    };
    for i in 0..pdf.page_count().min(2) {
        if let Ok(img) = pdf.render_page(i, 0.25) {
            assert_eq!(img.data.len(), img.width as usize * img.height as usize * 4);
            assert!(img.width <= limits().max_side && img.height <= limits().max_side);
        }
    }
}

/// `pdf_font`: CFF and TrueType programs straight from bytes, every glyph outlined.
pub fn font(data: &[u8]) {
    if let Some(c) = crate::cff::Cff::parse(data.to_vec()) {
        for g in 0..c.num_glyphs().min(512) {
            let _ = c.outline(g as u16);
        }
        for code in 0..=255u8 {
            let _ = crate::encoding::standard_name(code).map(|n| c.glyph_by_name(n));
        }
    }
    let _ = crate::encoding::ToUnicode::parse(data, 4096);
}
