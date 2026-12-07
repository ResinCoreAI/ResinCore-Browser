//! Compaction keeps data (acceptance §20.3 ST), property style: random puts, deletes,
//! batches, clears, explicit compactions and reopens against a model map, over many seeds.
//! Large values make the automatic rule of design §10 (file > 1 MiB and > 50% garbage) fire.

mod common;

use std::collections::HashMap;

use common::{Rng, TempDir, quiet};
use resincore_store::history::{HistorySchema, Visit};
use resincore_store::log::HEADER_LEN;
use resincore_store::table::{COMPACT_MIN_FILE_BYTES, Op, Table};

type T = Table<HistorySchema>;

fn assert_same(t: &T, model: &HashMap<String, Visit>, what: &str) {
    assert_eq!(t.len(), model.len(), "{what}: entry count");
    for (k, v) in model {
        assert_eq!(t.get(k), Some(v), "{what}: key {k}");
    }
}

fn visit(rng: &mut Rng, big: bool) -> Visit {
    let n = if big {
        1000 + rng.below(3000) as usize
    } else {
        rng.below(40) as usize
    };
    let mut title = rng.text(n);
    while title.len() > resincore_store::MAX_TITLE_BYTES {
        title.pop();
    }
    Visit {
        title,
        last_visit_ms: rng.next() as i64,
        visit_count: rng.below(1000) as u32,
    }
}

#[test]
fn random_operations_match_the_model() {
    let mut auto_compactions = 0;
    for seed in 0..12u64 {
        let dir = TempDir::new("prop");
        let path = dir.join("t.log");
        let mut rng = Rng::new(seed);
        let big = seed % 2 == 0;
        let keys = 5 + rng.below(60);
        let mut model: HashMap<String, Visit> = HashMap::new();
        let (mut t, _) = T::open(&path, quiet()).unwrap();
        for step in 0..500 {
            let key = format!("https://k{}.test/", rng.below(keys));
            match rng.below(100) {
                0..=54 => {
                    let v = visit(&mut rng, big);
                    t.put(key.clone(), v.clone()).unwrap();
                    model.insert(key, v);
                }
                55..=74 => {
                    let had = t.delete(&key).unwrap();
                    assert_eq!(had, model.remove(&key).is_some());
                }
                75..=89 => {
                    let mut ops = Vec::new();
                    for _ in 0..rng.below(8) {
                        let k = format!("https://k{}.test/", rng.below(keys));
                        if rng.chance(70) {
                            let v = visit(&mut rng, big);
                            model.insert(k.clone(), v.clone());
                            ops.push(Op::Put(k, v));
                        } else {
                            model.remove(&k);
                            ops.push(Op::Delete(k));
                        }
                    }
                    t.write(ops).unwrap();
                }
                90..=94 => {
                    t.compact().unwrap();
                    let s = t.stats();
                    assert_eq!(s.file_bytes, HEADER_LEN as u64 + s.live_bytes);
                    assert_eq!(s.garbage_bytes(), 0);
                }
                95..=98 => {
                    auto_compactions += t.compactions();
                    drop(t);
                    let (t2, report) = T::open(&path, quiet()).unwrap();
                    assert_eq!(report.skipped_records, 0);
                    assert_eq!(report.file.dropped_tail_bytes, 0);
                    t = t2;
                    assert_same(&t, &model, &format!("seed {seed} step {step} reopen"));
                }
                _ => {
                    if rng.chance(20) {
                        t.clear().unwrap();
                        model.clear();
                        assert_eq!(t.stats().file_bytes, HEADER_LEN as u64);
                    }
                }
            }
            // The automatic rule never leaves a big file mostly garbage.
            assert!(!t.needs_compaction(), "seed {seed} step {step}");
            let s = t.stats();
            assert!(s.file_bytes >= HEADER_LEN as u64 + s.live_bytes);
            if s.file_bytes > COMPACT_MIN_FILE_BYTES {
                assert!(s.garbage_bytes() * 2 <= s.file_bytes);
            }
        }
        assert_same(&t, &model, &format!("seed {seed} end"));
        auto_compactions += t.compactions();
        t.compact().unwrap();
        drop(t);
        let (t, _) = T::open(&path, quiet()).unwrap();
        assert_same(&t, &model, &format!("seed {seed} after final compaction"));
    }
    assert!(
        auto_compactions > 0,
        "the automatic compaction rule never fired"
    );
}

#[test]
fn compacted_file_survives_cuts() {
    // After a compaction the file is a normal record file: cutting it anywhere still opens.
    let dir = TempDir::new("prop-cut");
    let path = dir.join("t.log");
    let mut rng = Rng::new(99);
    {
        let (mut t, _) = T::open(&path, quiet()).unwrap();
        for i in 0..40 {
            t.put(format!("https://k{}.test/", i % 10), visit(&mut rng, false))
                .unwrap();
        }
        t.compact().unwrap();
        t.put("https://after.test/".into(), visit(&mut rng, false))
            .unwrap();
    }
    let bytes = std::fs::read(&path).unwrap();
    let cut_path = dir.join("cut.log");
    let mut last = 0;
    for cut in 0..=bytes.len() {
        std::fs::write(&cut_path, &bytes[..cut]).unwrap();
        let (t, _) = T::open(&cut_path, quiet()).unwrap();
        assert!(t.len() >= last, "entries only grow with the cut");
        last = t.len();
    }
    assert_eq!(last, 11);
}
