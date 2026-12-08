//! The PDF viewer (ADR 0028, `docs/design/pdf-viewer.md` §3): a PDF opened in a tab becomes
//! a synthesized HTML document with one `<img>` per page, sized from the page box and the
//! zoom. The page pixels are local images ([`Page::add_local_image`]) that the host renders
//! with `resincore-pdf` only around the viewport, at most [`PAGES_PER_FRAME`] per frame, and
//! drops again when they are far away, within [`MAX_BITMAP_BYTES`].
//!
//! Layout is fixed by the HTML (each page box has an explicit size), so the page positions
//! this module computes are the ones layout produces, and a page that is not rendered yet
//! is a white box of the right size.

use resincore_image::Bitmap;
use resincore_pdf::{Limits, Pdf, PdfError};
use resincore_url::Url;

use crate::page::Page;

/// Pages rendered per frame.
pub const PAGES_PER_FRAME: usize = 2;
/// Most page pixels kept at once (bytes of RGBA).
pub const MAX_BITMAP_BYTES: usize = 96 << 20;
/// Smallest and largest zoom.
pub const ZOOM_RANGE: (f64, f64) = (0.25, 4.0);
/// Zoom steps for Ctrl + `+` / `-`.
const ZOOM_STEPS: [f64; 12] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 2.0, 4.0,
];
/// Gap around and between pages (CSS px).
pub const GAP: u32 = 12;
/// CSS px per point at 100 %.
const PX_PER_PT: f64 = 96.0 / 72.0;
/// Pages shown (the rest of a longer document is not).
pub const MAX_VIEW_PAGES: usize = 5000;

/// The `src` of page `i`'s `<img>`.
fn page_src(i: usize) -> String {
    format!("resincore-pdf-page:{}", i + 1)
}

/// An open PDF and its view state.
#[derive(Debug)]
pub struct PdfView {
    pdf: Pdf,
    /// CSS px per CSS px at 100 %.
    zoom: f64,
    /// The zoom follows the viewport width ("fit width", at most 100 %).
    fit: bool,
    /// Page boxes (CSS px) at the current zoom.
    sizes: Vec<(u32, u32)>,
    /// Top of each page box (CSS px).
    tops: Vec<i64>,
    /// Pages with pixels, in the order they were rendered.
    held: Vec<usize>,
    held_bytes: usize,
    name: String,
}

/// Escapes text for HTML.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

impl PdfView {
    /// Opens `bytes` for a viewport `width` CSS px wide.
    pub fn open(bytes: Vec<u8>, url: Option<&Url>, width: u32) -> Result<PdfView, PdfError> {
        let pdf = Pdf::parse(bytes, Limits::default())?;
        let name = url
            .map(crate::media::file_name)
            .unwrap_or_else(|| "document.pdf".to_owned());
        let mut v = PdfView {
            pdf,
            zoom: 1.0,
            fit: true,
            sizes: Vec::new(),
            tops: Vec::new(),
            held: Vec::new(),
            held_bytes: 0,
            name,
        };
        v.fit_width(width);
        Ok(v)
    }

    /// Pages shown.
    pub fn page_count(&self) -> usize {
        self.pdf.page_count().min(MAX_VIEW_PAGES)
    }

    /// The current zoom (1.0 = 100 %).
    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    /// The tab title: the document's `/Title`, else the file name.
    pub fn title(&self) -> String {
        self.pdf.title().unwrap_or_else(|| self.name.clone())
    }

    fn layout(&mut self) {
        self.sizes.clear();
        self.tops.clear();
        let mut y = i64::from(GAP);
        for i in 0..self.page_count() {
            let (w, h) = self.pdf.page_size(i).unwrap_or((612.0, 792.0));
            let s = PX_PER_PT * self.zoom;
            let size = (
                ((w * s).round() as u32).clamp(1, 1 << 15),
                ((h * s).round() as u32).clamp(1, 1 << 15),
            );
            self.tops.push(y);
            y += i64::from(size.1) + i64::from(GAP);
            self.sizes.push(size);
        }
        self.held.clear();
        self.held_bytes = 0;
    }

    /// "Fit width" for a viewport `width` CSS px wide (never above 100 %). Returns whether
    /// the zoom changed.
    pub fn fit_width(&mut self, width: u32) -> bool {
        let widest = (0..self.page_count())
            .filter_map(|i| self.pdf.page_size(i))
            .map(|(w, _)| w * PX_PER_PT)
            .fold(1.0, f64::max);
        let room = f64::from(width.saturating_sub(2 * GAP).max(100));
        let z = (room / widest).clamp(ZOOM_RANGE.0, 1.0);
        self.fit = true;
        let changed = (z - self.zoom).abs() > 1e-9 || self.sizes.is_empty();
        self.zoom = z;
        if changed {
            self.layout();
        }
        changed
    }

    /// Steps the zoom in (`dir > 0`) or out; `dir == 0` resets to 100 %. Returns whether it
    /// changed.
    pub fn step_zoom(&mut self, dir: i32) -> bool {
        let z = match dir.signum() {
            1 => ZOOM_STEPS
                .iter()
                .copied()
                .find(|&s| s > self.zoom + 1e-6)
                .unwrap_or(ZOOM_RANGE.1),
            -1 => ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|&s| s < self.zoom - 1e-6)
                .unwrap_or(ZOOM_RANGE.0),
            _ => 1.0,
        };
        self.fit = false;
        if (z - self.zoom).abs() < 1e-9 {
            return false;
        }
        self.zoom = z;
        self.layout();
        true
    }

    /// Whether the zoom follows the viewport width.
    pub fn fits_width(&self) -> bool {
        self.fit
    }

    /// Total content height (CSS px).
    pub fn content_height(&self) -> i64 {
        self.tops
            .last()
            .zip(self.sizes.last())
            .map_or(i64::from(GAP), |(t, s)| t + i64::from(s.1) + i64::from(GAP))
    }

    /// Top of page `i` (CSS px).
    pub fn page_top(&self, i: usize) -> Option<i64> {
        self.tops.get(i).copied()
    }

    /// The synthesized document.
    pub fn html(&self) -> String {
        let mut s = format!(
            "<!DOCTYPE html><html><head><meta charset=utf-8><title>{}</title><style>\
             html{{background:#525659}}body{{margin:0;padding:{GAP}px 0 0}}\
             img{{display:block;margin:0 auto {GAP}px;background:#fff}}</style></head><body>",
            escape(&self.title())
        );
        for (i, (w, h)) in self.sizes.iter().enumerate() {
            s.push_str(&format!(
                "<img src=\"{}\" width={w} height={h} style=\"width:{w}px;height:{h}px\" alt=\"\">",
                page_src(i)
            ));
        }
        s.push_str("</body></html>");
        s
    }

    /// Registers the page images with `page` (call before its first
    /// [`Page::pending_resources`]).
    pub fn attach(&self, page: &mut Page) {
        for i in 0..self.sizes.len() {
            page.add_local_image(&page_src(i));
        }
    }

    /// Renders up to [`PAGES_PER_FRAME`] missing pages near the viewport (`scroll`..
    /// `scroll + height`, plus one screen above and below) and drops pages far from it.
    /// Returns `(changed, more)`: pixels changed; more pages are still wanted.
    pub fn update(&mut self, page: &mut Page, scroll: i32, height: u32) -> (bool, bool) {
        let h = i64::from(height.max(1));
        let (lo, hi) = (i64::from(scroll) - h, i64::from(scroll) + 2 * h);
        let near = |i: usize, tops: &[i64], sizes: &[(u32, u32)]| {
            let t = tops[i];
            t < hi && t + i64::from(sizes[i].1) > lo
        };
        let mut changed = false;
        // Drop pages out of range (and anything the page lost, e.g. when frozen).
        let mut keep = Vec::new();
        for &i in &self.held {
            let bytes = self.sizes[i].0 as usize * self.sizes[i].1 as usize * 4;
            if near(i, &self.tops, &self.sizes) && page.local_image_ready(&page_src(i)) {
                keep.push(i);
            } else {
                if page.local_image_ready(&page_src(i)) {
                    page.set_local_image(&page_src(i), None);
                    changed = true;
                }
                self.held_bytes = self.held_bytes.saturating_sub(bytes);
            }
        }
        self.held = keep;
        // Render the nearest missing pages, closest to the viewport centre first.
        let centre = i64::from(scroll) + h / 2;
        let mut want: Vec<usize> = (0..self.sizes.len())
            .filter(|&i| near(i, &self.tops, &self.sizes) && !self.held.contains(&i))
            .collect();
        want.sort_by_key(|&i| (self.tops[i] + i64::from(self.sizes[i].1) / 2 - centre).abs());
        let mut rendered = 0;
        for &i in &want {
            if rendered == PAGES_PER_FRAME {
                break;
            }
            let (w, hgt) = self.sizes[i];
            let bytes = w as usize * hgt as usize * 4;
            // Make room: drop the pages held longest.
            while self.held_bytes + bytes > MAX_BITMAP_BYTES && !self.held.is_empty() {
                let old = self.held.remove(0);
                page.set_local_image(&page_src(old), None);
                self.held_bytes = self
                    .held_bytes
                    .saturating_sub(self.sizes[old].0 as usize * self.sizes[old].1 as usize * 4);
            }
            let (pw, _) = self.pdf.page_size(i).unwrap_or((612.0, 792.0));
            let scale = f64::from(w) / pw;
            let bitmap = self.pdf.render_page(i, scale).ok().map(|img| Bitmap {
                width: img.width,
                height: img.height,
                rgba: img.data,
            });
            let got = bitmap.as_ref().map_or(0, |b| b.rgba.len());
            page.set_local_image(&page_src(i), bitmap);
            self.held.push(i);
            self.held_bytes += got;
            rendered += 1;
            changed = true;
        }
        (changed, want.len() > rendered)
    }
}

/// The notice shown when a PDF cannot be opened.
pub fn error_html(err: PdfError) -> String {
    let why = match err {
        PdfError::Encrypted => "it is encrypted",
        PdfError::TooLarge | PdfError::TooComplex => "it is too large",
        PdfError::NotPdf => "it is not a PDF file",
        _ => "it is damaged or uses features this viewer does not support",
    };
    format!(
        "<!DOCTYPE html><title>PDF</title><body style=\"font-family:sans-serif;margin:2em\">\
         <p>This PDF cannot be shown because {why}.</p></body>"
    )
}
