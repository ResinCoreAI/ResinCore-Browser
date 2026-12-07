//! pixels-10 (phase-2 WP-I): the ten static-10 pages rendered whole at 1280 px wide must give
//! byte-identical canvases on every run, build profile and machine.
//!
//! Each page is laid out for a 1280 x 800 viewport and rendered top to bottom in bands of
//! [`BAND`] rows (whole pages exceed the 16384-row canvas limit: th-news is about 16,500 rows).
//! The SHA-256 of each band's premultiplied pixels (`0xAARRGGBB`, little-endian) is pinned in
//! `tests/data/pixels-10/SHA256SUMS`; a change names the page and band that moved.
//!
//! The hashes pin *determinism*, not correctness: they were written by `RESINCORE_BLESS=1`, which
//! also writes one whole-page PNG per page to `tests/data/pixels-10/pending/` for a person to
//! review (`tests/reftest/REVIEWED.md`). Pixels are decided in fixed point (1/64 px layout,
//! integer coverage in the rasterizer), which is what makes the hashes portable.
//!
//! After an intended rendering change, rebless (`RESINCORE_BLESS=1 cargo test -p resincore-render
//! --test pixels10`, `--release` is faster and must give the same hashes) and review again.

use std::fmt::Write as _;

use resincore_render::{Page, Viewport};

const WIDTH: u32 = 1280;
const VIEWPORT_HEIGHT: u32 = 800;
const BAND: u32 = 1024;
/// Pages taller than this are cut (none of the ten is).
const MAX_HEIGHT: u32 = 32 * 1024;

/// `(file, bytes, transport charset)` in manifest order.
fn pages() -> Vec<(String, Vec<u8>, Option<String>)> {
    let dir = resincore_testutil::workspace_root().join("tests/data/static-10");
    let manifest = std::fs::read_to_string(dir.join("MANIFEST.toml")).expect("manifest");
    let mut out = Vec::new();
    let mut file = None;
    for line in manifest.lines().map(str::trim) {
        let value = |key: &str| -> Option<String> {
            let rest = line
                .strip_prefix(key)?
                .trim_start()
                .strip_prefix('=')?
                .trim();
            Some(rest.strip_prefix('"')?.strip_suffix('"')?.to_owned())
        };
        if let Some(f) = value("file") {
            file = Some(f);
        } else if let Some(ct) = value("content_type") {
            let f = file.take().expect("file before content_type");
            let charset = ct
                .split(';')
                .find_map(|p| p.trim().strip_prefix("charset="))
                .map(str::to_owned);
            let bytes = std::fs::read(dir.join(&f)).expect("page");
            out.push((f, bytes, charset));
        }
    }
    assert_eq!(out.len(), 10);
    out
}

/// One line per band: `<file> <y> <height> <sha256>`, and the page's RGBA if `keep`.
fn render(
    file: &str,
    bytes: &[u8],
    charset: Option<&str>,
    keep: bool,
) -> (Vec<String>, Vec<u8>, u32) {
    let mut page = Page::load_bytes(bytes, charset, Viewport::new(WIDTH, VIEWPORT_HEIGHT));
    let height = page.content_height().clamp(1, MAX_HEIGHT);
    let mut lines = Vec::new();
    let mut rgba = Vec::new();
    let mut y = 0;
    while y < height {
        let h = BAND.min(height - y);
        let canvas = page.render_viewport(y as i32, WIDTH, h);
        let bytes: Vec<u8> = canvas.pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        let mut line = format!("{file} {y} {h} ");
        line.push_str(&resincore_testutil::sha256::sha256_hex(&bytes));
        lines.push(line);
        if keep {
            rgba.extend_from_slice(&canvas.to_rgba8());
        }
        y += h;
    }
    (lines, rgba, height)
}

#[test]
fn pixels10_are_byte_identical() {
    let dir = resincore_testutil::workspace_root().join("tests/data/pixels-10");
    let sums = dir.join("SHA256SUMS");
    let bless = std::env::var("RESINCORE_BLESS").is_ok_and(|v| v == "1");
    let mut all = Vec::new();
    for (file, bytes, charset) in pages() {
        let (lines, rgba, height) = render(&file, &bytes, charset.as_deref(), bless);
        if bless {
            let png = resincore_testutil::png::encode_rgba(WIDTH, height, &rgba).expect("png");
            let pending = dir.join("pending");
            std::fs::create_dir_all(&pending).expect("pending dir");
            let name = file.trim_end_matches(".html");
            std::fs::write(pending.join(format!("{name}.png")), png).expect("png");
        }
        all.extend(lines);
    }
    let mut text = String::from(
        "# pixels-10: SHA-256 of each 1024-row band of the static-10 pages at 1280 px wide\n\
         # (premultiplied 0xAARRGGBB, little-endian). Written by RESINCORE_BLESS=1; see\n\
         # crates/resincore-render/tests/pixels10.rs. Pins determinism, not correctness.\n",
    );
    for l in &all {
        let _ = writeln!(text, "{l}");
    }
    if bless {
        std::fs::write(&sums, &text).expect("write SHA256SUMS");
        return;
    }
    let expected = std::fs::read_to_string(&sums)
        .unwrap_or_else(|_| panic!("{} is missing: run with RESINCORE_BLESS=1", sums.display()));
    let expected: Vec<&str> = expected
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .collect();
    let moved: Vec<String> = all
        .iter()
        .filter(|l| !expected.contains(&l.as_str()))
        .map(|l| {
            l.rsplit_once(' ')
                .map_or(l.as_str(), |(band, _)| band)
                .to_owned()
        })
        .collect();
    assert!(
        moved.is_empty() && expected.len() == all.len(),
        "pixels-10 changed ({} bands now, {} pinned); bands that differ:\n{}",
        all.len(),
        expected.len(),
        moved.join("\n")
    );
}
