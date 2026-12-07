//! Manual throughput check (ignored by default).
//!
//! ```text
//! RESINCORE_INFLATE_BENCH=/path/to/file.gz cargo test --release -p resincore-inflate \
//!     --test throughput -- --ignored --nocapture
//! ```
//!
//! Without the variable it uses `tests/data/text.l6.gz` repeated in memory, which is small;
//! a level-6 gzip file of a few MB gives a more stable figure.

use resincore_inflate::{Format, Inflater, Status};
use std::time::Instant;

#[test]
#[ignore = "manual benchmark; run in release mode"]
fn inflate_throughput() {
    let input = match std::env::var_os("RESINCORE_INFLATE_BENCH") {
        Some(p) => std::fs::read(p).expect("read RESINCORE_INFLATE_BENCH"),
        None => std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/text.l6.gz"
        ))
        .expect("read fixture"),
    };
    let mut out = vec![0u8; 64 * 1024];
    let mut best = f64::INFINITY;
    let mut produced_total = 0u64;
    let rounds = if input.len() > 100_000 { 20 } else { 2000 };
    for _ in 0..rounds {
        let start = Instant::now();
        let mut inf = Inflater::new(Format::Gzip);
        let mut off = 0;
        let mut produced = 0u64;
        loop {
            let p = inf.inflate(&input[off..], &mut out, true).expect("inflate");
            off += p.consumed;
            produced += p.produced as u64;
            if p.status == Status::Done {
                break;
            }
        }
        best = best.min(start.elapsed().as_secs_f64());
        produced_total = produced;
    }
    let mb_s = produced_total as f64 / best / 1e6;
    println!(
        "inflate: {} -> {} bytes, best {:.3} ms, {:.0} MB/s (output)",
        input.len(),
        produced_total,
        best * 1e3,
        mb_s
    );
}
