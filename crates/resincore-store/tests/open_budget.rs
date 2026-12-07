//! Opening a 10,000-entry history (design §17 `store.open_10k_history_ms`, R1 < 20 ms,
//! acceptance §20.3 ST). Run with `cargo test --release -p resincore-store --test open_budget --
//! --nocapture` for the number; unoptimized builds only get a loose bound.

mod common;

use std::time::{Duration, Instant};

use common::{Rng, TempDir, quiet};
use resincore_store::history::HistoryStore;

const ENTRIES: usize = 10_000;

fn build(path: &std::path::Path, revisits: usize) -> u64 {
    let mut rng = Rng::new(10_000);
    let (mut h, _) = HistoryStore::open(path, quiet()).unwrap();
    let mut urls = Vec::with_capacity(ENTRIES);
    for i in 0..ENTRIES {
        let host = [
            "example.com",
            "th.wikipedia.org",
            "news.example.co.th",
            "docs.rs",
        ][i % 4];
        let url = format!(
            "https://{host}/{}/{i}?q={}",
            rng.text(12),
            rng.below(1 << 30)
        );
        let title_len = 20 + rng.below(40) as usize;
        let title = rng.text(title_len);
        h.record_visit(&url, Some(&title), 1_700_000_000_000 + i as i64)
            .unwrap();
        urls.push(url);
    }
    for r in 0..revisits {
        for (i, u) in urls.iter().enumerate() {
            h.record_visit(u, None, 1_800_000_000_000 + (r * ENTRIES + i) as i64)
                .unwrap();
        }
    }
    h.stats().file_bytes
}

fn best_open(path: &std::path::Path) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..15 {
        let t = Instant::now();
        let (h, report) = HistoryStore::open(path, quiet()).unwrap();
        best = best.min(t.elapsed());
        assert_eq!(h.len(), ENTRIES);
        assert_eq!(report.file.dropped_tail_bytes, 0);
    }
    best
}

#[test]
fn history_10k_opens_under_20_ms() {
    let dir = TempDir::new("budget");
    let clean = dir.join("clean.log");
    let clean_size = build(&clean, 0);
    // One revisit per URL: half the file is old records (the most garbage compaction allows
    // once the file is over 1 MiB).
    let garbage = dir.join("garbage.log");
    let garbage_size = build(&garbage, 1);

    let t_clean = best_open(&clean);
    let t_garbage = best_open(&garbage);
    println!(
        "store.open_10k_history_ms: {:.3} ms ({clean_size} B file); with 50% garbage {:.3} ms ({garbage_size} B)",
        t_clean.as_secs_f64() * 1e3,
        t_garbage.as_secs_f64() * 1e3,
    );
    let budget = if cfg!(debug_assertions) {
        Duration::from_millis(300)
    } else {
        Duration::from_millis(20)
    };
    assert!(t_clean < budget, "open took {t_clean:?}");
    // The worst case compaction allows reads twice the records: twice the budget.
    assert!(
        t_garbage < 2 * budget,
        "open with garbage took {t_garbage:?}"
    );
}
