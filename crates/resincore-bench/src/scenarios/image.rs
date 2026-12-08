//! `image.decode_mpx_ms` (phase-3 design §17, R1 < 15 ms/Mpx): decode time per megapixel of
//! the committed bench images (`benches/data/images`, made by `benches/data/gen_images.py`):
//! a 1600 x 1000 photo as baseline JPEG and lossy WebP, and a 1200 x 800 page graphic as PNG
//! and lossless WebP. Each file is decoded at its natural size (no display-size reduction) to
//! premultiplied RGBA, as `resincore-image::decode` does for a page.
//!
//! - `image.decode_mpx_ms.<file>` (wall): the best run, ms per 10^6 pixels.
//! - `image.decode_mpx_ms` (wall): the mean over the files (design: "JPEG/PNG/WebP mean").

use crate::harness::{Ctx, round};
use crate::report::{Better, Kind, Metric};

const DIR: &str = "benches/data/images";
const FILES: [&str; 4] = ["photo.jpg", "photo.webp", "graphic.png", "graphic.webp"];

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let limits = resincore_image::Limits::default();
    let (mut sum_min, mut sum_median) = (0.0f64, 0.0f64);
    for file in FILES {
        let bytes = ctx.data().read(&format!("{DIR}/{file}"))?;
        let info = resincore_image::probe(&bytes).map_err(|e| format!("{file}: {e}"))?;
        let mpx = f64::from(info.width) * f64::from(info.height) / 1e6;
        let m = ctx.measure(|| {
            let b = resincore_image::decode(&bytes, None, &limits)
                .map_err(|e| format!("{file}: {e}"))?;
            Ok((b.width, b.height))
        })?;
        if m.output != (info.width, info.height) {
            return Err(format!("{file}: decoded size differs from the header"));
        }
        let per = |d: std::time::Duration| d.as_secs_f64() * 1e3 / mpx;
        let (min, median) = (per(m.min), per(m.median));
        sum_min += min;
        sum_median += median;
        let stem = file.replace('.', "_");
        ctx.put(
            &format!("image.decode_mpx_ms.{stem}"),
            Metric {
                kind: Kind::Wall,
                unit: "ms/Mpx",
                better: Better::Lower,
                value: round(min, 3),
                median: Some(round(median, 3)),
            },
        );
    }
    let n = FILES.len() as f64;
    ctx.put(
        "image.decode_mpx_ms",
        Metric {
            kind: Kind::Wall,
            unit: "ms/Mpx",
            better: Better::Lower,
            value: round(sum_min / n, 3),
            median: Some(round(sum_median / n, 3)),
        },
    );
    Ok(())
}
