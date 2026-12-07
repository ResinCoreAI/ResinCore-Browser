//! Shared test helpers: a test-only PNG decoder, golden-image comparison, and a glyph source
//! with hand-made outlines.

#![allow(dead_code)]

use std::path::PathBuf;

use resincore_gfx::{Canvas, FontId, GlyphSource, OutlineSink, encode_png};
use resincore_inflate::{Format, Inflater, Status};

/// A decoded 8-bit RGBA image (straight alpha).
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Minimal PNG decoder for tests: 8-bit RGBA or RGB, non-interlaced, all five filters, CRCs
/// checked with `resincore-inflate`'s CRC-32 (independent of the encoder under test).
pub fn decode_png(data: &[u8]) -> Result<Image, String> {
    let sig = b"\x89PNG\r\n\x1a\n";
    if data.len() < 8 || &data[..8] != sig {
        return Err("bad signature".into());
    }
    let mut pos = 8;
    let (mut width, mut height, mut channels) = (0u32, 0u32, 0usize);
    let mut idat = Vec::new();
    let mut seen_end = false;
    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &data[pos + 4..pos + 8];
        let body_end = pos + 8 + len;
        if body_end + 4 > data.len() {
            return Err("truncated chunk".into());
        }
        let body = &data[pos + 8..body_end];
        let crc = u32::from_be_bytes(data[body_end..body_end + 4].try_into().unwrap());
        if resincore_inflate::crc32(0, &data[pos + 4..body_end]) != crc {
            return Err(format!("bad CRC in {}", String::from_utf8_lossy(kind)));
        }
        match kind {
            b"IHDR" => {
                width = u32::from_be_bytes(body[0..4].try_into().unwrap());
                height = u32::from_be_bytes(body[4..8].try_into().unwrap());
                let (depth, color, interlace) = (body[8], body[9], body[12]);
                if depth != 8 || interlace != 0 {
                    return Err("unsupported depth/interlace".into());
                }
                channels = match color {
                    6 => 4,
                    2 => 3,
                    _ => return Err(format!("unsupported colour type {color}")),
                };
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => {
                seen_end = true;
                break;
            }
            _ => {}
        }
        pos = body_end + 4;
    }
    if !seen_end || channels == 0 {
        return Err("missing IHDR or IEND".into());
    }
    let row = 1 + channels * width as usize;
    let mut raw = vec![0u8; row * height as usize];
    let mut inf = Inflater::new(Format::Zlib);
    let p = inf
        .inflate(&idat, &mut raw, true)
        .map_err(|e| e.to_string())?;
    if p.status != Status::Done || p.produced != raw.len() {
        return Err(format!("inflate: {:?}, {} bytes", p.status, p.produced));
    }
    // Unfilter.
    let bpp = channels;
    let mut out = vec![0u8; channels * width as usize * height as usize];
    let stride = channels * width as usize;
    for y in 0..height as usize {
        let filter = raw[y * row];
        for x in 0..stride {
            let cur = raw[y * row + 1 + x];
            let a = if x >= bpp {
                out[y * stride + x - bpp]
            } else {
                0
            } as i32;
            let b = if y > 0 { out[(y - 1) * stride + x] } else { 0 } as i32;
            let c = if x >= bpp && y > 0 {
                out[(y - 1) * stride + x - bpp]
            } else {
                0
            } as i32;
            let pred = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                f => return Err(format!("bad filter {f}")),
            };
            out[y * stride + x] = (cur as i32 + pred) as u8;
        }
    }
    let rgba = if channels == 4 {
        out
    } else {
        out.chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect()
    };
    Ok(Image {
        width,
        height,
        rgba,
    })
}

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(format!("{name}.png"))
}

/// Compares `canvas` with `tests/data/<name>.png` exactly. With `RESINCORE_BLESS=1` the golden
/// is (re)written instead; a human must review blessed images before they are committed.
pub fn check_golden(name: &str, canvas: &Canvas) {
    let path = golden_path(name);
    if std::env::var("RESINCORE_BLESS").is_ok_and(|v| v == "1") {
        let mut png = Vec::new();
        encode_png(canvas, &mut png);
        std::fs::write(&path, &png).unwrap();
        eprintln!("blessed {}", path.display());
        return;
    }
    let bytes = std::fs::read(&path).unwrap_or_else(|_| {
        panic!(
            "golden {} is missing: run with RESINCORE_BLESS=1, then review the image",
            path.display()
        )
    });
    let img = decode_png(&bytes).unwrap();
    assert_eq!(
        (img.width, img.height),
        (canvas.width, canvas.height),
        "{name}: size"
    );
    let actual = canvas.to_rgba8();
    if img.rgba != actual {
        let diff_px = img
            .rgba
            .chunks(4)
            .zip(actual.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        let max = img
            .rgba
            .iter()
            .zip(&actual)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.actual.png"));
        let mut png = Vec::new();
        encode_png(canvas, &mut png);
        let _ = std::fs::write(&out, &png);
        panic!(
            "{name}: {diff_px} pixel(s) differ (max channel diff {max}); actual written to {}",
            out.display()
        );
    }
}

/// Hand-made glyph outlines. Font 0 has 1000 units per em; font 1 has the same shapes at
/// 2048 units per em. Coordinates are y up, baseline at 0.
pub struct TestFont;

pub const G_BOX: u16 = 1;
pub const G_RING: u16 = 2;
pub const G_STAR: u16 = 3;
pub const G_STEM: u16 = 4;
pub const G_MARK: u16 = 5;
pub const G_WEDGE: u16 = 6;
pub const G_BOWL: u16 = 7;
pub const G_EMPTY: u16 = 8;

/// Advance of every test glyph in font units of font 0.
pub const ADVANCE: i32 = 600;

fn outline_1000(glyph: u16, s: &mut dyn FnMut(Cmd)) -> bool {
    use Cmd::*;
    match glyph {
        G_BOX => {
            s(M(80, 0));
            s(L(80, 700));
            s(L(520, 700));
            s(L(520, 0));
            s(Z);
        }
        G_RING => {
            // Outer contour clockwise (y up), inner counter-clockwise: a hole.
            s(M(300, 0));
            s(Q(60, 0, 60, 350));
            s(Q(60, 700, 300, 700));
            s(Q(540, 700, 540, 350));
            s(Q(540, 0, 300, 0));
            s(Z);
            s(M(300, 110));
            s(Q(450, 110, 450, 350));
            s(Q(450, 590, 300, 590));
            s(Q(150, 590, 150, 350));
            s(Q(150, 110, 300, 110));
            s(Z);
        }
        G_STAR => {
            // Self-intersecting pentagram: the nonzero rule fills the centre.
            s(M(300, 720));
            s(L(476, 0));
            s(L(20, 450));
            s(L(580, 450));
            s(L(124, 0));
            s(Z);
        }
        G_STEM => {
            s(M(250, 0));
            s(L(250, 720));
            s(L(330, 720));
            s(L(330, 0));
            s(Z);
        }
        G_MARK => {
            // A small diamond above the cap height, like a stacked tone mark.
            s(M(300, 760));
            s(L(220, 860));
            s(L(300, 960));
            s(L(380, 860));
            s(Z);
        }
        G_WEDGE => {
            // Two overlapping triangles with the same winding: no hole where they overlap.
            s(M(40, 0));
            s(L(300, 700));
            s(L(400, 0));
            s(Z);
            s(M(200, 0));
            s(L(460, 700));
            s(L(560, 0));
            s(Z);
        }
        G_BOWL => {
            // Descender: a bowl below the baseline with an open-ended last contour.
            s(M(100, 450));
            s(Q(100, -220, 300, -220));
            s(Q(500, -220, 500, 450));
            s(L(420, 450));
            s(Q(420, -140, 300, -140));
            s(Q(180, -140, 180, 450));
        }
        G_EMPTY => {}
        _ => return false,
    }
    true
}

enum Cmd {
    M(i32, i32),
    L(i32, i32),
    Q(i32, i32, i32, i32),
    Z,
}

impl GlyphSource for TestFont {
    fn outline(&self, font: FontId, glyph: u16, out: &mut dyn OutlineSink) -> bool {
        let scale = |v: i32| match font.0 {
            0 => v,
            _ => v * 2048 / 1000,
        };
        outline_1000(glyph, &mut |c| match c {
            Cmd::M(x, y) => out.move_to(scale(x), scale(y)),
            Cmd::L(x, y) => out.line_to(scale(x), scale(y)),
            Cmd::Q(a, b, x, y) => out.quad_to(scale(a), scale(b), scale(x), scale(y)),
            Cmd::Z => out.close(),
        })
    }

    fn units_per_em(&self, font: FontId) -> u16 {
        match font.0 {
            0 => 1000,
            1 => 2048,
            _ => 0,
        }
    }
}
