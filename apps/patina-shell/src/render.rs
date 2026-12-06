//! `resincore render`: draw a page offscreen into a PNG file (phase-2 design §9), plus the
//! page loading and the placeholder page renderer that `open` shares.
//!
//! ```text
//! resincore render <url|path> --png <file> [--width <n>] [--height <n> | --full]
//! ```
//!
//! This module never touches `winit` (design §3 rule 2): `render` runs where there is no
//! display.
//!
//! # Seams for WP-I
//!
//! Until patina-css/text/layout/paint/gfx are merged, a page is drawn from the text of
//! `patina_dump::render_text`, one grey block per character cell. Each seam below is what the
//! real pipeline replaces:
//!
//! - [`load_document`]: bytes to DOM (stays; add the style sheets).
//! - [`layout_page`] → `patina-layout` (fragment tree for a width).
//! - [`paint_page`] → `patina_paint::build_display_list` + `patina_gfx::raster` for one
//!   viewport.
//! - [`render_page`] = layout + paint of the whole page (used by `--full`).
//! - [`TextPainter`] / [`BlockText`] → glyphs from patina-text (used by the chrome of `open`).
//! - [`encode_png`] → `patina_gfx::encode_png`.
//! - [`fill_rect`] and [`Canvas`] → the rasterizer and `patina_gfx::Canvas`.

use std::io::Write as _;

use patina_html::{ByteInput, ParseOptions};

use crate::dump::{self, EXIT_GENERAL, EXIT_USAGE, Failure, Kind};

/// TEMPORARY: `patina_gfx::Canvas` does not exist yet (WP-G); the stand-in lives next to the
/// presenter.
pub use patina_gfx::present::Canvas;

/// Largest canvas side (phase-2 design §13, raster limits).
pub const MAX_CANVAS: u32 = 16384;

/// Default size of `render` (and of the window of `open`).
pub const DEFAULT_WIDTH: u32 = 1280;
/// Default height of `render`.
pub const DEFAULT_HEIGHT: u32 = 800;

/// Placeholder text metrics: one character cell.
pub const CELL_W: u32 = 8;
/// Placeholder line height.
pub const LINE_H: u32 = 18;
/// Page margin of the placeholder layout.
pub const MARGIN: u32 = 16;
/// Output limit of the placeholder text rendering.
const MAX_TEXT_BYTES: u64 = 8 << 20;

/// Colours, `0xRRGGBBAA`.
pub const WHITE: u32 = 0xFFFF_FFFF;
/// Body text.
pub const TEXT: u32 = 0x2021_24FF;

const USAGE: &str = "\
  resincore render <url|path> --png <file> [--width <n>] [--height <n> | --full]
      draw the page offscreen into a PNG (default 1280x800; --full: the whole page,
      at most 16384 pixels high)
";

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

impl Rect {
    /// `Rect { x, y, w, h }`.
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    /// Whether the point is inside.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        i64::from(x) >= i64::from(self.x)
            && i64::from(x) < i64::from(self.x) + i64::from(self.w)
            && i64::from(y) >= i64::from(self.y)
            && i64::from(y) < i64::from(self.y) + i64::from(self.h)
    }

    /// The overlap of two rectangles (empty if none).
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x0 = i64::from(self.x).max(i64::from(o.x));
        let y0 = i64::from(self.y).max(i64::from(o.y));
        let x1 = (i64::from(self.x) + i64::from(self.w)).min(i64::from(o.x) + i64::from(o.w));
        let y1 = (i64::from(self.y) + i64::from(self.h)).min(i64::from(o.y) + i64::from(o.h));
        if x1 <= x0 || y1 <= y0 {
            return Rect::default();
        }
        // Both corners come from i32 + u32 ranges, so the differences fit in u32.
        Rect {
            x: x0 as i32,
            y: y0 as i32,
            w: (x1 - x0) as u32,
            h: (y1 - y0) as u32,
        }
    }
}

/// A canvas of `width × height` filled with `color`. Callers keep both sides at most
/// [`MAX_CANVAS`].
pub fn new_canvas(width: u32, height: u32, color: u32) -> Canvas {
    let width = width.min(MAX_CANVAS);
    let height = height.min(MAX_CANVAS);
    Canvas {
        width,
        height,
        pixels: vec![color; width as usize * height as usize],
    }
}

/// TEMPORARY (until the rasterizer lands): fill `rect ∩ clip ∩ canvas` with an opaque colour.
pub fn fill_rect(canvas: &mut Canvas, rect: Rect, clip: Rect, color: u32) {
    let bounds = Rect::new(0, 0, canvas.width, canvas.height);
    let r = rect.intersect(&clip).intersect(&bounds);
    if r.w == 0 {
        return;
    }
    let stride = canvas.width as usize;
    for y in r.y as usize..r.y as usize + r.h as usize {
        let row = y * stride;
        if let Some(px) = canvas
            .pixels
            .get_mut(row + r.x as usize..row + r.x as usize + r.w as usize)
        {
            px.fill(color);
        }
    }
}

/// Copy `src` into `dst` with its top-left corner at `(0, y)`, clipped to `dst`.
pub fn blit_rows(dst: &mut Canvas, src: &Canvas, y: u32) {
    let w = dst.width.min(src.width) as usize;
    for row in 0..src.height {
        let Some(dy) = y.checked_add(row).filter(|&d| d < dst.height) else {
            break;
        };
        let s = row as usize * src.width as usize;
        let d = dy as usize * dst.width as usize;
        if let (Some(from), Some(to)) = (src.pixels.get(s..s + w), dst.pixels.get_mut(d..d + w)) {
            to.copy_from_slice(from);
        }
    }
}

/// Draws text. The chrome of `open` and the placeholder page only draw through this trait,
/// so that real glyphs (patina-text) can replace [`BlockText`] without touching them.
pub trait TextPainter {
    /// Advance width of `text` in pixels.
    fn advance(&self, text: &str) -> u32;
    /// Height of one line box.
    fn line_height(&self) -> u32;
    /// Draw `text` with the top of its line box at `(x, y)`, clipped to `clip`.
    fn draw(&self, canvas: &mut Canvas, x: i32, y: i32, text: &str, color: u32, clip: Rect);
}

/// TEMPORARY placeholder text: one block per character cell, shaped by character class
/// (capital height, x-height, descender, punctuation), so that words and lines are visible
/// but nothing is readable.
#[derive(Clone, Copy, Debug, Default)]
pub struct BlockText;

/// Display width of one character in cells (0 for combining marks, 2 for wide characters).
fn cells(c: char) -> u32 {
    let mut buf = [0u8; 4];
    patina_dump::display_width(c.encode_utf8(&mut buf)) as u32
}

impl TextPainter for BlockText {
    fn advance(&self, text: &str) -> u32 {
        text.chars()
            .map(|c| cells(c).saturating_mul(CELL_W))
            .fold(0u32, u32::saturating_add)
    }

    fn line_height(&self) -> u32 {
        LINE_H
    }

    fn draw(&self, canvas: &mut Canvas, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        // Baseline 13 px below the top of the 18 px line box.
        let base = y.saturating_add(13);
        let mut pen = x;
        let right = i64::from(clip.x) + i64::from(clip.w);
        for c in text.chars() {
            if i64::from(pen) >= right {
                break;
            }
            let n = cells(c);
            if n == 0 {
                // A combining mark (Thai vowels and tone marks among them): a short bar over
                // the previous cell.
                if !c.is_control() {
                    let r = Rect::new(pen.saturating_sub(6), base.saturating_sub(12), 4, 2);
                    fill_rect(canvas, r, clip, color);
                }
                continue;
            }
            let w = n * CELL_W;
            // (top, bottom) relative to the baseline.
            let shape: Option<(i32, i32)> = match c {
                ' ' | '\u{a0}' => None,
                c if c.is_whitespace() || c.is_control() => None,
                'A'..='Z' | '0'..='9' | 'b' | 'd' | 'f' | 'h' | 'k' | 'l' | 't' | 'i' => {
                    Some((-9, 0))
                }
                'g' | 'j' | 'p' | 'q' | 'y' => Some((-6, 3)),
                'a'..='z' => Some((-6, 0)),
                '.' | ':' => Some((-2, 0)),
                ',' | ';' => Some((-2, 2)),
                '_' => Some((1, 2)),
                '-' | '=' | '+' | '~' | '*' | '<' | '>' => Some((-5, -3)),
                '\'' | '"' | '`' | '^' => Some((-9, -6)),
                '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/' | '\\' => Some((-10, 2)),
                c if c.is_ascii() => Some((-9, 0)),
                _ if n >= 2 => Some((-10, 1)),
                _ => Some((-7, 0)),
            };
            if let Some((top, bottom)) = shape {
                let r = Rect::new(
                    pen.saturating_add(1),
                    base.saturating_add(top),
                    w - 2,
                    (bottom - top) as u32,
                );
                fill_rect(canvas, r, clip, color);
            }
            pen = pen.saturating_add(w as i32);
        }
    }
}

/// A loaded page: the DOM and where it came from.
pub struct Document {
    /// What the address bar shows: the final URL after redirects, or the path as given.
    pub address: String,
    parsed: patina_html::ParseOutput,
    base_url: Option<patina_url::Url>,
}

impl Document {
    /// An empty page (`about:blank`).
    pub fn blank() -> Document {
        Document::from_html("about:blank", "")
    }

    /// An error page for `address`.
    pub fn error(address: &str, message: &str) -> Document {
        let html = format!(
            "<title>Cannot open page</title><h1>Cannot open this page</h1><p>{}</p><p>{}</p>",
            escape_html(address),
            escape_html(message)
        );
        Document::from_html(address, &html)
    }

    /// A page from HTML text.
    pub fn from_html(address: &str, html: &str) -> Document {
        Document {
            address: address.to_owned(),
            parsed: patina_html::parse_str(html, &ParseOptions::default()),
            base_url: None,
        }
    }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// Fetch or read `target` (a URL or a path) and parse it, with the exit codes of `dump`.
pub fn load_document(target: &str) -> Result<Document, Failure> {
    let loaded = dump::load(target, false)?;
    let address = loaded
        .url
        .as_ref()
        .map_or_else(|| target.to_owned(), |u| u.as_str().to_owned());
    if loaded.kind == Kind::Plain {
        // Placeholder: the real pipeline will lay out text/plain itself.
        let text = String::from_utf8_lossy(&loaded.bytes);
        let html = format!("<pre>{}</pre>", escape_html(&text));
        let mut doc = Document::from_html(&address, &html);
        doc.base_url = loaded.url;
        return Ok(doc);
    }
    let host = loaded
        .url
        .as_ref()
        .and_then(|u| u.host_str())
        .map(str::to_owned);
    let locale = dump::locale(None);
    let parsed = patina_html::parse_bytes(
        &ByteInput {
            bytes: &loaded.bytes,
            override_label: None,
            transport_label: loaded.transport_label.as_deref().map(str::as_bytes),
            host: host.as_deref(),
            locale: locale.as_deref(),
        },
        &ParseOptions::default(),
    );
    Ok(Document {
        address,
        parsed,
        base_url: loaded.url,
    })
}

/// A page laid out for one width (placeholder: lines of text).
#[derive(Clone, Debug, Default)]
pub struct PageLayout {
    lines: Vec<String>,
    /// The width it was laid out for.
    pub width: u32,
    /// Height of the whole page in pixels.
    pub height: u32,
}

/// SEAM (WP-I: `patina-layout`): lay `doc` out for `width` pixels.
pub fn layout_page(doc: &Document, width: u32) -> PageLayout {
    let columns = (width.saturating_sub(2 * MARGIN) / CELL_W).clamp(1, u32::from(u16::MAX));
    let options = patina_dump::TextOptions {
        width: columns as u16,
        links: patina_dump::LinkMode::Numbered,
        base_url: doc.base_url.clone(),
        max_output_bytes: MAX_TEXT_BYTES,
        ..patina_dump::TextOptions::default()
    };
    let mut out = Vec::new();
    // Writing into a Vec cannot fail; a renderer limit truncates the text, which is fine
    // for a placeholder.
    let _ = patina_dump::render_text(&doc.parsed.document, &options, &mut out);
    let lines: Vec<String> = String::from_utf8_lossy(&out)
        .lines()
        .map(str::to_owned)
        .collect();
    let height = u32::try_from(lines.len())
        .unwrap_or(u32::MAX)
        .saturating_mul(LINE_H)
        .saturating_add(2 * MARGIN);
    PageLayout {
        lines,
        width,
        height,
    }
}

/// SEAM (WP-I: display list + raster): paint the part of `layout` from `scroll_y` down,
/// `width × height` pixels (each side at most [`MAX_CANVAS`]).
pub fn paint_page(
    layout: &PageLayout,
    text: &dyn TextPainter,
    scroll_y: u32,
    width: u32,
    height: u32,
) -> Canvas {
    let mut canvas = new_canvas(width, height, WHITE);
    let clip = Rect::new(0, 0, canvas.width, canvas.height);
    let line_h = text.line_height().max(1);
    let first = scroll_y.saturating_sub(MARGIN) / line_h;
    for (i, line) in layout.lines.iter().enumerate().skip(first as usize) {
        let top = i64::from(MARGIN) + i as i64 * i64::from(line_h) - i64::from(scroll_y);
        if top >= i64::from(canvas.height) {
            break;
        }
        // `top` is within (-line_h, height) here.
        text.draw(&mut canvas, MARGIN as i32, top as i32, line, TEXT, clip);
    }
    canvas
}

/// SEAM (WP-I): the whole page for `width` (its height capped at [`MAX_CANVAS`]).
pub fn render_page(doc: &Document, width: u32) -> Canvas {
    let layout = layout_page(doc, width);
    let height = layout.height.clamp(1, MAX_CANVAS);
    paint_page(&layout, &BlockText, 0, width, height)
}

/// Parsed command line of `render`.
#[derive(Debug, PartialEq, Eq)]
struct Args {
    target: String,
    png: String,
    width: u32,
    /// `None`: `--full`.
    height: Option<u32>,
}

fn parse_args(args: &[String]) -> Result<Args, Failure> {
    let usage = |m: String| Failure::new(EXIT_USAGE, format!("{m}\n\nusage:\n{USAGE}"));
    let size = |name: &str, v: Option<&String>| -> Result<u32, Failure> {
        let v = v.ok_or_else(|| usage(format!("{name} needs a value")))?;
        v.parse::<u32>()
            .ok()
            .filter(|n| (1..=MAX_CANVAS).contains(n))
            .ok_or_else(|| usage(format!("{name} needs a number 1-{MAX_CANVAS}, not '{v}'")))
    };
    let mut target = None;
    let mut png = None;
    let mut width = DEFAULT_WIDTH;
    let mut height = None;
    let mut full = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--png" => {
                png = Some(
                    it.next()
                        .cloned()
                        .ok_or_else(|| usage("--png needs a file".into()))?,
                );
            }
            "--width" => width = size("--width", it.next())?,
            "--height" => height = Some(size("--height", it.next())?),
            "--full" => full = true,
            flag if flag.starts_with('-') => return Err(usage(format!("unknown option '{flag}'"))),
            positional => {
                if target.is_some() {
                    return Err(usage(format!("unexpected argument '{positional}'")));
                }
                target = Some(positional.to_owned());
            }
        }
    }
    if full && height.is_some() {
        return Err(usage("--height and --full cannot be used together".into()));
    }
    Ok(Args {
        target: target.ok_or_else(|| usage("render needs a URL or a path".into()))?,
        png: png.ok_or_else(|| usage("render needs --png <file>".into()))?,
        width,
        height: if full {
            None
        } else {
            Some(height.unwrap_or(DEFAULT_HEIGHT))
        },
    })
}

/// Run `resincore render` with the arguments after `render`.
pub fn run(args: &[String]) -> Result<(), Failure> {
    let args = parse_args(args)?;
    let doc = load_document(&args.target)?;
    let canvas = match args.height {
        None => render_page(&doc, args.width),
        Some(h) => paint_page(&layout_page(&doc, args.width), &BlockText, 0, args.width, h),
    };
    let mut png = Vec::new();
    encode_png(&canvas, &mut png);
    std::fs::File::create(&args.png)
        .and_then(|mut f| f.write_all(&png))
        .map_err(|e| Failure::new(EXIT_GENERAL, format!("{}: {e}", args.png)))
}

/// TEMPORARY (until WP-G's `patina_gfx::encode_png`): `canvas` as an RGBA PNG with stored
/// (uncompressed) deflate blocks. Premultiplied pixels are converted to straight alpha.
pub fn encode_png(canvas: &Canvas, out: &mut Vec<u8>) {
    let (w, h) = (canvas.width as usize, canvas.height as usize);
    // Filter byte 0 (None) + RGBA per row.
    let mut raw = Vec::with_capacity(h * (1 + 4 * w));
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let p = canvas.pixels.get(y * w + x).copied().unwrap_or(0);
            raw.extend_from_slice(&unpremultiply(p));
        }
    }
    // zlib stream: CMF/FLG (no compression), stored blocks of at most 65535 bytes, Adler-32.
    let mut z = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 16);
    z.extend_from_slice(&[0x78, 0x01]);
    let mut chunks = raw.chunks(65535).peekable();
    if chunks.peek().is_none() {
        z.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        let len = chunk.len() as u16;
        z.push(u8::from(last));
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&canvas.width.to_be_bytes());
    ihdr.extend_from_slice(&canvas.height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8 bit, RGBA, deflate, adaptive, no interlace
    chunk(out, b"IHDR", &ihdr);
    chunk(out, b"IDAT", &z);
    chunk(out, b"IEND", &[]);
}

/// `0xRRGGBBAA` premultiplied → straight `[r, g, b, a]`.
fn unpremultiply(p: u32) -> [u8; 4] {
    let [r, g, b, a] = p.to_be_bytes();
    match a {
        0 => [0, 0, 0, 0],
        255 => [r, g, b, a],
        _ => {
            let un =
                |c: u8| ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
            [un(r), un(g), un(b), a]
        }
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    !data.iter().fold(!0u32, |c, &b| {
        TABLE[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8)
    })
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_arguments() {
        let a = parse_args(&args(&["p.html", "--png", "o.png"])).expect("valid");
        assert_eq!(
            a,
            Args {
                target: "p.html".into(),
                png: "o.png".into(),
                width: 1280,
                height: Some(800)
            }
        );
        let a = parse_args(&args(&[
            "--full", "--width", "300", "--png", "o.png", "p.html",
        ]))
        .expect("valid");
        assert_eq!((a.width, a.height), (300, None));
        let a = parse_args(&args(&["p.html", "--png", "o.png", "--height", "16384"])).expect("ok");
        assert_eq!(a.height, Some(16384));
    }

    #[test]
    fn bad_arguments_exit_2() {
        for bad in [
            &[][..],
            &["p.html"][..],
            &["--png", "o.png"][..],
            &["p.html", "--png"][..],
            &["p.html", "--png", "o.png", "--width", "0"][..],
            &["p.html", "--png", "o.png", "--width", "16385"][..],
            &["p.html", "--png", "o.png", "--height", "-3"][..],
            &["p.html", "--png", "o.png", "--height", "9", "--full"][..],
            &["p.html", "q.html", "--png", "o.png"][..],
            &["p.html", "--png", "o.png", "--bogus"][..],
        ] {
            let e = parse_args(&args(bad)).expect_err("must fail");
            assert_eq!(e.code, EXIT_USAGE, "{bad:?}");
        }
    }

    #[test]
    fn rect_clipping() {
        let a = Rect::new(-5, -5, 10, 10);
        assert_eq!(a.intersect(&Rect::new(0, 0, 3, 100)), Rect::new(0, 0, 3, 5));
        assert_eq!(a.intersect(&Rect::new(50, 50, 3, 3)), Rect::default());
        let far = Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX);
        assert_eq!(far.intersect(&Rect::new(0, 0, 10, 10)), Rect::default());
        assert!(a.contains(4, 4) && !a.contains(5, 4));
        let mut c = new_canvas(4, 3, WHITE);
        fill_rect(&mut c, Rect::new(-1, 1, 3, 9), Rect::new(0, 0, 100, 100), 7);
        assert_eq!(
            c.pixels,
            [
                WHITE, WHITE, WHITE, WHITE, 7, 7, WHITE, WHITE, 7, 7, WHITE, WHITE
            ]
        );
    }

    #[test]
    fn placeholder_page_draws_text_blocks() {
        let doc = Document::from_html("t", "<p>Hello world</p><p>สวัสดี</p>");
        let layout = layout_page(&doc, 400);
        assert!(layout.height > 2 * MARGIN);
        let page = paint_page(&layout, &BlockText, 0, 400, 100);
        assert_eq!((page.width, page.height), (400, 100));
        assert!(page.pixels.contains(&TEXT), "some text drawn");
        // Scrolled past the end: blank.
        let past = paint_page(&layout, &BlockText, layout.height, 400, 100);
        assert!(past.pixels.iter().all(|&p| p == WHITE));
        // A huge width or a tiny one does not panic.
        let _ = layout_page(&doc, u32::MAX);
        let _ = paint_page(&layout_page(&doc, 0), &BlockText, u32::MAX, 1, 1);
        assert_eq!(render_page(&Document::blank(), 10).height, 2 * MARGIN);
    }

    #[test]
    fn block_text_advance() {
        assert_eq!(BlockText.advance("abc"), 3 * CELL_W);
        // Thai: the vowel above is a combining mark and takes no cell.
        assert_eq!(BlockText.advance("สวัสดี"), 4 * CELL_W);
    }

    /// Read the PNG back: chunk CRCs, then the zlib stream with patina-inflate.
    #[test]
    fn png_round_trip() {
        let mut c = new_canvas(300, 120, WHITE);
        fill_rect(
            &mut c,
            Rect::new(10, 10, 5, 5),
            Rect::new(0, 0, 300, 120),
            0x1020_30FF,
        );
        c.pixels[0] = 0x4000_0080; // half-transparent, premultiplied
        let mut png = Vec::new();
        encode_png(&c, &mut png);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let mut pos = 8;
        let mut idat = Vec::new();
        let mut kinds = Vec::new();
        while pos < png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().expect("4")) as usize;
            let kind = &png[pos + 4..pos + 8];
            let data = &png[pos + 8..pos + 8 + len];
            let crc = u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().expect("4"));
            assert_eq!(crc, crc32(&png[pos + 4..pos + 8 + len]));
            if kind == b"IHDR" {
                assert_eq!(&data[..8], &[0, 0, 1, 44, 0, 0, 0, 120]);
            }
            if kind == b"IDAT" {
                idat.extend_from_slice(data);
            }
            kinds.push(String::from_utf8_lossy(kind).into_owned());
            pos += 12 + len;
        }
        assert_eq!(kinds, ["IHDR", "IDAT", "IEND"]);
        let stride = 1 + 300 * 4;
        let mut raw = vec![0u8; 120 * stride + 1];
        let p = patina_inflate::Inflater::new(patina_inflate::Format::Zlib)
            .inflate(&idat, &mut raw, true)
            .expect("valid zlib");
        assert_eq!(p.status, patina_inflate::Status::Done);
        assert_eq!(p.consumed, idat.len());
        raw.truncate(p.produced);
        assert_eq!(raw.len(), 120 * stride);
        assert_eq!(&raw[..5], &[0, 0x80, 0, 0, 0x80]);
        let px = 10 * stride + 1 + 10 * 4;
        assert_eq!(&raw[px..px + 4], &[0x10, 0x20, 0x30, 0xFF]);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }
}
