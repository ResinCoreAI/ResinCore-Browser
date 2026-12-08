//! Static SVG for the ResinCore browser: a sandboxed, size-limited renderer for SVG images
//! (`<img src=*.svg>`, CSS `background-image: url(*.svg)` and SVG documents opened in a tab).
//!
//! What is drawn: `<svg>` (nested too), `<g>`, `<a>`, `<use>` of elements in the same file,
//! `<symbol>`, `<path>`, `<rect>`, `<circle>`, `<ellipse>`, `<line>`, `<polyline>`,
//! `<polygon>`; `fill`, `stroke` (width, caps, joins, miter limit), their opacities,
//! `fill-rule`, `opacity` (multiplied into the children: overlapping children of a
//! translucent group show through each other), `transform`, `viewBox` and
//! `preserveAspectRatio`, `color` / `currentColor`, `display`, `visibility`, linear and radial
//! gradients (`href` chains, both unit systems, transforms, spread methods; the focal point is
//! the centre); styles from presentation attributes, `style` attributes and `<style>` sheets
//! with compound selectors (type, `#id`, `.class`).
//!
//! What is not, on purpose: `<script>` and event attributes (never run), every external
//! reference (`<use href="other.svg#x">`, `<image>`, `@import`, fonts), `<foreignObject>`, and
//! XML entity declarations. Not yet: text, clip paths, masks, patterns, markers, filters,
//! dashes; those elements draw nothing (clip paths and masks: their content is drawn
//! unclipped).
//!
//! Limits ([`Limits`]): input size, elements, nesting, attribute size, flattened points and a
//! rasterization work budget bound memory and time for any input; output size is capped by
//! [`Limits::max_side`] and [`Limits::max_pixels`]. All arithmetic is safe Rust on `f64`.

pub mod fuzzing;
mod geom;
mod parse;
mod render;
mod xml;

use resincore_vector::{raster, stroke};

use std::fmt;

/// Resource limits of one render.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest input in bytes.
    pub max_bytes: usize,
    /// Most elements in the document.
    pub max_elements: usize,
    /// Deepest element nesting.
    pub max_depth: usize,
    /// Longest attribute value in bytes (path data).
    pub max_attr_bytes: usize,
    /// Most points produced by flattening and stroking, over the whole render.
    pub max_points: usize,
    /// Rasterization work units (active edges per sub-scanline plus pixels written).
    pub max_work: u64,
    /// Longest output side in pixels.
    pub max_side: u32,
    /// Most output pixels.
    pub max_pixels: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_bytes: 8 << 20,
            max_elements: 50_000,
            max_depth: 256,
            max_attr_bytes: 2 << 20,
            max_points: 2_000_000,
            max_work: 200_000_000,
            max_side: 8192,
            max_pixels: 16 << 20,
        }
    }
}

/// Why an SVG could not be rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgError {
    /// Not well-formed enough to find a root element.
    Malformed,
    /// The root element is not `<svg>`.
    NotSvg,
    /// Over [`Limits::max_bytes`], elements, nesting or attribute size.
    TooComplex,
    /// A requested output size of zero.
    BadSize,
}

impl fmt::Display for SvgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SvgError::Malformed => "malformed SVG",
            SvgError::NotSvg => "not an SVG document",
            SvgError::TooComplex => "SVG over the limits",
            SvgError::BadSize => "zero output size",
        })
    }
}

impl std::error::Error for SvgError {}

/// A parsed SVG document.
#[derive(Clone, Debug)]
pub struct Svg {
    tree: xml::Tree,
    size: (f64, f64),
}

/// Rendered pixels: RGBA8, premultiplied alpha, rows top to bottom.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    /// Width (≥ 1).
    pub width: u32,
    /// Height (≥ 1).
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

/// Whether `bytes` look like an SVG document: after an optional BOM, whitespace, an XML
/// declaration, comments and a doctype, the first element is `<svg` (any prefix).
pub fn sniff(bytes: &[u8]) -> bool {
    let b = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut i = 0;
    let head = &b[..b.len().min(64 << 10)];
    loop {
        while head.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let rest = &head[i.min(head.len())..];
        if rest.starts_with(b"<?") {
            match rest.windows(2).position(|w| w == b"?>") {
                Some(p) => i += p + 2,
                None => return false,
            }
        } else if rest.starts_with(b"<!--") {
            match rest.windows(3).position(|w| w == b"-->") {
                Some(p) => i += p + 3,
                None => return false,
            }
        } else if rest.starts_with(b"<!") {
            match rest.iter().position(|&c| c == b'>') {
                Some(p) => i += p + 1,
                None => return false,
            }
        } else if let Some(r) = rest.strip_prefix(b"<") {
            let name_end = r
                .iter()
                .position(|c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/'))
                .unwrap_or(r.len());
            let name = &r[..name_end];
            let local = name.rsplit(|&c| c == b':').next().unwrap_or(name);
            return local == b"svg";
        } else {
            return false;
        }
    }
}

impl Svg {
    /// Parses `bytes` (UTF-8; invalid sequences are replaced).
    pub fn parse(bytes: &[u8], limits: &Limits) -> Result<Svg, SvgError> {
        if bytes.len() > limits.max_bytes {
            return Err(SvgError::TooComplex);
        }
        let text = String::from_utf8_lossy(bytes);
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
        let tree = xml::parse(text, limits)?;
        let root = &tree.elements[0];
        if root.name != "svg" {
            return Err(SvgError::NotSvg);
        }
        let size = intrinsic_size(root);
        Ok(Svg { tree, size })
    }

    /// Size in CSS pixels: `width` / `height` when absolute, else derived from the `viewBox`
    /// (its ratio with the one length given, or its own size), else 300 × 150.
    pub fn size(&self) -> (f64, f64) {
        self.size
    }

    /// [`Svg::size`] rounded to whole pixels (at least 1), scaled down to fit `limits`.
    pub fn pixel_size(&self, limits: &Limits) -> (u32, u32) {
        fit(self.size, limits)
    }

    /// The text of the root's `<title>` child, if any.
    pub fn title(&self) -> Option<&str> {
        let root = &self.tree.elements[0];
        root.children
            .iter()
            .map(|&c| &self.tree.elements[c])
            .find(|e| e.name == "title")
            .map(|e| e.text.trim())
            .filter(|t| !t.is_empty())
    }

    /// Renders at `width × height` pixels (the viewport stretched to it).
    pub fn render(&self, width: u32, height: u32, limits: &Limits) -> Result<Image, SvgError> {
        if width == 0 || height == 0 {
            return Err(SvgError::BadSize);
        }
        let (width, height) = clamp_size(width, height, limits);
        let pm = render::render(&self.tree, self.size, width, height, limits);
        Ok(Image {
            width: pm.width,
            height: pm.height,
            rgba: pm.data,
        })
    }
}

/// Parses and renders at the intrinsic pixel size.
pub fn render(bytes: &[u8], limits: &Limits) -> Result<Image, SvgError> {
    let svg = Svg::parse(bytes, limits)?;
    let (w, h) = svg.pixel_size(limits);
    svg.render(w, h, limits)
}

fn intrinsic_size(root: &xml::Element) -> (f64, f64) {
    let abs = |n: &str| match root.attr(n).and_then(parse::length) {
        Some(parse::Length::Px(v)) if v > 0.0 && v.is_finite() => Some(v),
        _ => None,
    };
    let vb = render::view_box(root).map(|(_, _, w, h)| (w, h));
    match (abs("width"), abs("height"), vb) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((vw, vh))) => (w, w * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h * vw / vh, h),
        (None, None, Some(v)) => v,
        (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    }
}

fn fit((w, h): (f64, f64), limits: &Limits) -> (u32, u32) {
    let r = |v: f64| {
        if v.is_finite() {
            v.round().clamp(1.0, f64::from(u32::MAX)) as u32
        } else {
            1
        }
    };
    clamp_size(r(w), r(h), limits)
}

/// `(w, h)` scaled down, keeping the ratio, to fit the side and pixel limits.
fn clamp_size(w: u32, h: u32, limits: &Limits) -> (u32, u32) {
    let (wf, hf) = (f64::from(w), f64::from(h));
    let side = f64::from(limits.max_side.max(1));
    let mut k = (side / wf).min(side / hf).min(1.0);
    let px = wf * hf * k * k;
    let maxp = limits.max_pixels.max(1) as f64;
    if px > maxp {
        k *= (maxp / px).sqrt();
    }
    (
        ((wf * k).floor() as u32).max(1),
        ((hf * k).floor() as u32).max(1),
    )
}

#[cfg(test)]
mod tests;
