//! `store.open_10k_history_ms` (phase-3 design §17, R1 < 20 ms): opening a history table of
//! 10,000 URLs (`HistoryStore::open`: read the file, check every record, replay it into the
//! in-memory index), in three states of the file:
//!
//! - `clean`: one record per URL (about 1.3 MB).
//! - `garbage50`: every URL visited twice, so half the records are superseded (about 2.6 MB;
//!   the most garbage compaction leaves once the file is over 1 MiB).
//! - `damaged`: the clean file with one byte flipped in the middle; the open keeps the
//!   records before it and cuts the file there. The damaged file is written again before
//!   every run, outside the time.
//!
//! `store.open_10k_history_ms.<state>` per state; `store.open_10k_history_ms` is the slowest.
//! The files are written to a directory under the system temp directory and removed at the end.

use std::path::{Path, PathBuf};

use resincore_store::history::HistoryStore;
use resincore_store::{LogOptions, SyncPolicy};

use crate::harness::{Ctx, round};
use crate::report::{Better, Kind, Metric};

const ENTRIES: usize = 10_000;

fn opts() -> LogOptions {
    LogOptions {
        sync: SyncPolicy::Never,
        ..LogOptions::default()
    }
}

/// xorshift64*: the same URLs and titles on every run and machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn text(&mut self, n: usize) -> String {
        (0..n)
            .map(|_| char::from(b'a' + (self.next() % 26) as u8))
            .collect()
    }
}

/// Write a history of [`ENTRIES`] URLs visited `1 + revisits` times to `path`.
fn build(path: &Path, revisits: usize) -> Result<(), String> {
    let err = |e: resincore_store::StoreError| format!("{}: {e:?}", path.display());
    let _ = std::fs::remove_file(path);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut h, _) = HistoryStore::open(path, opts()).map_err(err)?;
    let mut urls = Vec::with_capacity(ENTRIES);
    for i in 0..ENTRIES {
        let host = [
            "example.com",
            "th.wikipedia.org",
            "news.example.co.th",
            "docs.rs",
        ][i % 4];
        let url = format!("https://{host}/{}/{i}?q={}", rng.text(12), rng.next() >> 34);
        let title_len = 20 + (rng.next() % 40) as usize;
        let title = rng.text(title_len);
        h.record_visit(&url, Some(&title), 1_700_000_000_000 + i as i64)
            .map_err(err)?;
        urls.push(url);
    }
    for r in 0..revisits {
        for (i, u) in urls.iter().enumerate() {
            h.record_visit(u, None, 1_800_000_000_000 + (r * ENTRIES + i) as i64)
                .map_err(err)?;
        }
    }
    Ok(())
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("resincore-bench-store-{}", std::process::id()))
}

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let result = measure_all(ctx, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn measure_all(ctx: &mut Ctx<'_>, dir: &Path) -> Result<(), String> {
    let clean = dir.join("clean.log");
    let garbage = dir.join("garbage50.log");
    let damaged = dir.join("damaged.log");
    build(&clean, 0)?;
    build(&garbage, 1)?;
    let mut bytes = std::fs::read(&clean).map_err(|e| e.to_string())?;
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x5A;

    let open = |path: &Path| -> Result<usize, String> {
        let (h, _) = HistoryStore::open(path, opts()).map_err(|e| format!("{e:?}"))?;
        Ok(h.len())
    };
    let mut worst: Option<(f64, f64)> = None;
    for (state, path, restore) in [
        ("clean", &clean, false),
        ("garbage50", &garbage, false),
        ("damaged", &damaged, true),
    ] {
        let m = ctx.measure_prepared(
            || {
                if restore {
                    std::fs::write(path, &bytes).map_err(|e| e.to_string())?;
                }
                Ok(())
            },
            |()| open(path),
        )?;
        let expect_all = !restore;
        if (expect_all && m.output != ENTRIES) || m.output == 0 || m.output > ENTRIES {
            return Err(format!("{state}: opened {} entries", m.output));
        }
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
        let (min, median) = (ms(m.min), ms(m.median));
        ctx.put(
            &format!("store.open_10k_history_ms.{state}"),
            Metric {
                kind: Kind::Wall,
                unit: "ms",
                better: Better::Lower,
                value: round(min, 3),
                median: Some(round(median, 3)),
            },
        );
        if worst.is_none_or(|(w, _)| min > w) {
            worst = Some((min, median));
        }
    }
    let (min, median) = worst.unwrap_or_default();
    ctx.put(
        "store.open_10k_history_ms",
        Metric {
            kind: Kind::Wall,
            unit: "ms",
            better: Better::Lower,
            value: round(min, 3),
            median: Some(round(median, 3)),
        },
    );
    Ok(())
}
