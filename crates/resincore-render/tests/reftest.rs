//! Reftests (phase-2 WP-I): the pages under `tests/reftest/` (workspace root) are rendered
//! through the real pipeline and compared.
//!
//! - **Pairs.** `name.html` with `name-ref.html`: both are rendered at the same size and must
//!   give the same pixels. The reference reaches them with different markup. Pairs are the
//!   preferred form: they need no image and no review.
//! - **Image cases.** `name.html` without a `-ref.html` is compared with
//!   `tests/reftest/images/name.png`, which must be listed in `tests/reftest/REVIEWED.md`. A
//!   case without a reviewed image is *pending*: it is reported, never counted as passing.
//!   `RESINCORE_BLESS=1` writes the current rendering to `tests/reftest/pending/name.png` for a
//!   human to review; a reviewer moves it to `images/` and adds a row to `REVIEWED.md`.
//! - **`name.meta`** (optional, `key = value` lines, `#` comments): `width` and `height` of
//!   the viewport (default 800 x 600), `tolerance` (largest per-channel difference that still
//!   matches, default 0) and `max_pixels` (pixels allowed to differ by more, default 0).
//!   Comparison is exact unless a `.meta` says otherwise.

mod common;

use std::path::{Path, PathBuf};

use resincore_gfx::Canvas;
use resincore_render::{Page, Viewport};

/// Pairs that must exist and pass: a guard against the harness silently finding nothing.
const MIN_PAIRS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Meta {
    width: u32,
    height: u32,
    tolerance: u8,
    max_pixels: usize,
}

impl Default for Meta {
    fn default() -> Self {
        Meta {
            width: 800,
            height: 600,
            tolerance: 0,
            max_pixels: 0,
        }
    }
}

fn read_meta(path: &Path) -> Result<Meta, String> {
    let mut meta = Meta::default();
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(meta);
    };
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("{}: bad line '{line}'", path.display()))?;
        let value = value.trim();
        let bad = || format!("{}: bad value '{value}'", path.display());
        match key.trim() {
            "width" => meta.width = value.parse().map_err(|_| bad())?,
            "height" => meta.height = value.parse().map_err(|_| bad())?,
            "tolerance" => meta.tolerance = value.parse().map_err(|_| bad())?,
            "max_pixels" => meta.max_pixels = value.parse().map_err(|_| bad())?,
            other => return Err(format!("{}: unknown key '{other}'", path.display())),
        }
    }
    if !(1..=4096).contains(&meta.width) || !(1..=4096).contains(&meta.height) {
        return Err(format!("{}: size out of range", path.display()));
    }
    Ok(meta)
}

fn render(path: &Path, meta: &Meta) -> Canvas {
    let html = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Page::load(&html, Viewport::new(meta.width, meta.height)).render_viewport(
        0,
        meta.width,
        meta.height,
    )
}

/// Pixels whose largest channel difference exceeds `tolerance`, and that largest difference.
fn differences(a: &[u8], b: &[u8], tolerance: u8) -> (usize, u8) {
    let mut count = 0;
    let mut worst = 0;
    for (p, q) in a.chunks(4).zip(b.chunks(4)) {
        let d = p
            .iter()
            .zip(q)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0);
        worst = worst.max(d);
        if d > tolerance {
            count += 1;
        }
    }
    (count, worst)
}

/// A rendering that is all one colour means the page drew nothing: never a valid reftest.
fn drawn(c: &Canvas) -> usize {
    let first = c.pixels.first().copied().unwrap_or(0);
    c.pixels.iter().filter(|&&p| p != first).count()
}

fn reviewed_images(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join("REVIEWED.md")).unwrap_or_default();
    // Rows of the table under "## Reviewed": | image | reviewer | date | notes |
    let reviewed = text
        .split_once("\n## Reviewed")
        .map_or("", |(_, rest)| rest);
    reviewed
        .lines()
        .filter_map(|l| l.trim().strip_prefix('|'))
        .filter_map(|l| l.split('|').next())
        .map(|c| c.trim().trim_matches('`').to_owned())
        .filter(|c| c.ends_with(".png"))
        .collect()
}

fn write_png(path: &Path, c: &Canvas) {
    let png = resincore_testutil::png::encode_rgba(c.width, c.height, &c.to_rgba8()).expect("png");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("pending dir");
    }
    std::fs::write(path, png).expect("write png");
}

#[test]
fn reftests() {
    let dir = resincore_testutil::workspace_root().join("tests/reftest");
    let bless = std::env::var("RESINCORE_BLESS").is_ok_and(|v| v == "1");
    let reviewed = reviewed_images(&dir);
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("tests/reftest")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "html")
                && !p.to_string_lossy().ends_with("-ref.html")
        })
        .collect();
    cases.sort();

    let mut failures = Vec::new();
    let (mut pairs, mut images, mut pending) = (0, 0, Vec::new());
    for case in &cases {
        let stem = case
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
            .to_owned();
        let meta = match read_meta(&case.with_extension("meta")) {
            Ok(m) => m,
            Err(e) => {
                failures.push(e);
                continue;
            }
        };
        let test = render(case, &meta);
        if drawn(&test) < 20 {
            failures.push(format!("{stem}: the test page draws nothing"));
            continue;
        }
        let reference = dir.join(format!("{stem}-ref.html"));
        if reference.exists() {
            let r = render(&reference, &meta);
            if drawn(&r) < 20 {
                failures.push(format!("{stem}: the reference draws nothing"));
                continue;
            }
            let (count, worst) = differences(&test.to_rgba8(), &r.to_rgba8(), meta.tolerance);
            if count > meta.max_pixels {
                failures.push(format!(
                    "{stem}: {count} pixels differ from {stem}-ref.html (largest difference \
                     {worst}, tolerance {}, max_pixels {})",
                    meta.tolerance, meta.max_pixels
                ));
            } else {
                pairs += 1;
            }
            continue;
        }
        // Image case.
        let name = format!("{stem}.png");
        let image = dir.join("images").join(&name);
        if bless {
            write_png(&dir.join("pending").join(&name), &test);
        }
        if !image.exists() {
            pending.push(name);
            continue;
        }
        if !reviewed.contains(&name) {
            failures.push(format!("images/{name} is not listed in REVIEWED.md"));
            continue;
        }
        let bytes = std::fs::read(&image).expect("image");
        match common::decode_png(&bytes) {
            Ok(img) if (img.width, img.height) == (test.width, test.height) => {
                let (count, worst) = differences(&img.rgba, &test.to_rgba8(), meta.tolerance);
                if count > meta.max_pixels {
                    failures.push(format!(
                        "{stem}: {count} pixels differ from images/{name} (largest {worst})"
                    ));
                } else {
                    images += 1;
                }
            }
            Ok(img) => failures.push(format!(
                "{stem}: images/{name} is {}x{}, the rendering {}x{}",
                img.width, img.height, test.width, test.height
            )),
            Err(e) => failures.push(format!("{stem}: images/{name}: {e}")),
        }
    }
    println!(
        "reftests: {pairs} pairs and {images} reviewed images pass; {} pending review: {}",
        pending.len(),
        pending.join(", ")
    );
    assert!(
        failures.is_empty(),
        "reftest failures:\n{}",
        failures.join("\n")
    );
    assert!(
        pairs >= MIN_PAIRS,
        "only {pairs} reftest pairs (expected at least {MIN_PAIRS})"
    );
}

/// The test-only compressing PNG writer round-trips through resincore-inflate and an independent
/// decoder: a rendered page, a noisy image (few matches) and a one-pixel image.
#[test]
fn reference_pngs_round_trip() {
    let page = Page::load(
        "<p>Round trip ภาษาไทย <u>underline</u></p>\
         <div style='height:30px;background:rgb(0,0,255)'></div>",
        Viewport::new(300, 120),
    )
    .render_viewport(0, 300, 120);
    let mut noise = Canvas::new(97, 31).expect("canvas");
    let mut x = 0x1234_5678u32;
    for p in &mut noise.pixels {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *p = x | 0xFF00_0000;
    }
    let mut one = Canvas::new(1, 1).expect("canvas");
    one.pixels[0] = 0x8040_2010;
    for c in [&page, &noise, &one] {
        let rgba = c.to_rgba8();
        let png = resincore_testutil::png::encode_rgba(c.width, c.height, &rgba).expect("png");
        let img = common::decode_png(&png).expect("decode");
        assert_eq!((img.width, img.height), (c.width, c.height));
        assert!(
            img.rgba == rgba,
            "{}x{} differs after the round trip",
            c.width,
            c.height
        );
    }
    // Real compression on a page: far smaller than stored blocks.
    let png = resincore_testutil::png::encode_rgba(300, 120, &page.to_rgba8()).expect("png");
    assert!(png.len() < 300 * 120 * 4 / 10, "{} bytes", png.len());
}

#[test]
fn meta_files_parse() {
    let dir = std::env::temp_dir().join(format!("resincore-reftest-meta-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let p = dir.join("a.meta");
    std::fs::write(
        &p,
        "# comment\nwidth = 300\ntolerance = 2 # inline\nmax_pixels=5\n",
    )
    .expect("w");
    assert_eq!(
        read_meta(&p),
        Ok(Meta {
            width: 300,
            height: 600,
            tolerance: 2,
            max_pixels: 5
        })
    );
    std::fs::write(&p, "colour = red\n").expect("w");
    assert!(read_meta(&p).is_err());
    std::fs::write(&p, "width = 0\n").expect("w");
    assert!(read_meta(&p).is_err());
    assert_eq!(read_meta(&dir.join("missing.meta")), Ok(Meta::default()));
    let _ = std::fs::remove_dir_all(&dir);
}
