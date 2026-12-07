//! Crash safety (design §10, acceptance §20.3 ST): a table file cut at every byte offset opens
//! with exactly the records that ended at or before the cut, the file is cut back to that
//! point, and appending afterwards works. Also: damaged bytes, leftover compaction files,
//! foreign files and newer format versions.

mod common;

use common::{Rng, TempDir, quiet};
use resincore_store::StoreError;
use resincore_store::history::HistoryStore;
use resincore_store::log::{
    HEADER_LEN, HeaderCheck, RawRecord, RecordLog, Records, check_header, corrupt_path, frame_len,
    tmp_path,
};
use resincore_store::session::{SessionEntry, SessionStore, TabSnapshot};

const TAG: [u8; 4] = *b"test";

type Rec = (u8, Vec<u8>);

fn open_collect(path: &std::path::Path) -> (RecordLog, resincore_store::OpenInfo, Vec<Rec>) {
    let mut got = Vec::new();
    let (log, info) = RecordLog::open(path, TAG, quiet(), &mut |r: RawRecord<'_>| {
        got.push((r.kind, r.payload.to_vec()));
    })
    .unwrap();
    (log, info, got)
}

fn sample_records() -> Vec<Rec> {
    let mut rng = Rng::new(7);
    let mut v: Vec<Rec> = vec![
        (1, Vec::new()),
        (2, b"x".to_vec()),
        (3, rng.bytes(300)),
        (1, vec![0u8; 40]),
        (255, rng.bytes(9)),
    ];
    for i in 0..6u8 {
        let n = rng.below(120) as usize;
        v.push((1 + i % 3, rng.bytes(n)));
    }
    v
}

#[test]
fn record_log_cut_at_every_offset() {
    let dir = TempDir::new("cut-log");
    let full = dir.join("full.log");
    let recs = sample_records();
    {
        let (mut log, info, got) = open_collect(&full);
        assert!(info.created && got.is_empty());
        // Mix single appends and a batch.
        for (k, p) in &recs[..4] {
            log.append(*k, p).unwrap();
        }
        let batch: Vec<(u8, &[u8])> = recs[4..].iter().map(|(k, p)| (*k, p.as_slice())).collect();
        log.append_many(&batch).unwrap();
    }
    let bytes = std::fs::read(&full).unwrap();
    let mut ends = Vec::new();
    let mut at = HEADER_LEN;
    for (_, p) in &recs {
        at += frame_len(p.len());
        ends.push(at);
    }
    assert_eq!(at, bytes.len());

    let cut_path = dir.join("cut.log");
    for cut in 0..=bytes.len() {
        std::fs::write(&cut_path, &bytes[..cut]).unwrap();
        let kept = ends.iter().filter(|&&e| e <= cut).count();
        let valid = if kept == 0 {
            HEADER_LEN
        } else {
            ends[kept - 1]
        };
        {
            let (mut log, info, got) = open_collect(&cut_path);
            assert_eq!(got, recs[..kept], "cut at {cut}");
            assert_eq!(info.valid_len, valid as u64, "cut at {cut}");
            assert_eq!(info.created, cut < HEADER_LEN, "cut at {cut}");
            assert!(info.quarantined.is_none(), "cut at {cut}");
            if cut >= HEADER_LEN {
                assert_eq!(info.dropped_tail_bytes, (cut - valid) as u64);
            }
            assert_eq!(
                std::fs::metadata(&cut_path).unwrap().len(),
                valid as u64,
                "file cut back at {cut}"
            );
            log.append(9, b"after").unwrap();
        }
        // Reopening after the append costs another open per cut (slow on Windows), so check
        // it at the header, around every record boundary and at every 4th byte.
        let near_boundary =
            cut <= HEADER_LEN + 1 || ends.iter().any(|&e| e.abs_diff(cut) <= 1) || cut % 4 == 0;
        if !near_boundary {
            continue;
        }
        let (_, info, got) = open_collect(&cut_path);
        assert_eq!(got.len(), kept + 1, "append after cut at {cut}");
        assert_eq!(got[..kept], recs[..kept]);
        assert_eq!(got[kept], (9, b"after".to_vec()));
        assert_eq!(info.dropped_tail_bytes, 0);
        assert!(!corrupt_path(&cut_path).exists());
    }
}

#[test]
fn history_cut_at_every_offset() {
    let dir = TempDir::new("cut-history");
    let full = dir.join("history.log");
    // Every operation below writes exactly one record, so the state after each write is a
    // snapshot a cut can land on.
    let mut snapshots = Vec::new();
    {
        let (mut h, _) = HistoryStore::open(&full, quiet()).unwrap();
        let mut boundary = |h: &HistoryStore| {
            let mut e = h.entries();
            e.sort_by(|a, b| a.url.cmp(&b.url));
            snapshots.push((h.stats().file_bytes, e));
        };
        boundary(&h);
        h.record_visit("https://example.com/", Some("Example"), 1_000)
            .unwrap();
        boundary(&h);
        h.record_visit("https://th.wikipedia.org/wiki/กรุงเทพมหานคร", None, 2_000)
            .unwrap();
        boundary(&h);
        h.record_visit("https://example.com/", None, 3_000).unwrap();
        boundary(&h);
        h.set_title("https://th.wikipedia.org/wiki/กรุงเทพมหานคร", "กรุงเทพมหานคร")
            .unwrap();
        boundary(&h);
        h.remove("https://example.com/").unwrap();
        boundary(&h);
        h.record_visit("https://example.org/a?b=c", Some("Org"), 4_000)
            .unwrap();
        boundary(&h);
    }
    let bytes = std::fs::read(&full).unwrap();
    assert_eq!(snapshots.last().unwrap().0, bytes.len() as u64);
    let cut_path = dir.join("cut.log");
    for cut in 0..=bytes.len() {
        std::fs::write(&cut_path, &bytes[..cut]).unwrap();
        let (h, report) = HistoryStore::open(&cut_path, quiet()).unwrap();
        let expect = snapshots
            .iter()
            .rev()
            .find(|(len, _)| *len <= cut as u64)
            .map(|(_, e)| e.clone())
            .unwrap_or_default();
        let mut got = h.entries();
        got.sort_by(|a, b| a.url.cmp(&b.url));
        assert_eq!(got, expect, "cut at {cut}");
        assert_eq!(report.skipped_records, 0);
    }
}

#[test]
fn session_cut_at_every_offset_never_fails() {
    let dir = TempDir::new("cut-session");
    let full = dir.join("session.log");
    let entry = |i: i32| SessionEntry {
        url: format!("https://example.com/{i}"),
        title: format!("หน้า {i}"),
        scroll_x: 0,
        scroll_y: i * 64,
        form_state: vec![i as u8; 5],
    };
    let mut boundaries = Vec::new();
    {
        let (mut s, _) = SessionStore::open(&full, quiet()).unwrap();
        for id in 1..=3u64 {
            let tab = TabSnapshot {
                id,
                order: id as u32,
                pinned: id == 1,
                current: 1,
                entries: (0..2).map(entry).collect(),
            };
            s.put_tab(&tab).unwrap();
            boundaries.push((s.stats().file_bytes, s.tabs()));
        }
        s.set_selected(Some(2)).unwrap();
        s.update_entry(2, 1, &entry(9)).unwrap();
        // Shrink tab 3: puts then deletes of the stale entries in one batch.
        let tab = TabSnapshot {
            id: 3,
            order: 3,
            pinned: false,
            current: 0,
            entries: vec![entry(5)],
        };
        s.put_tab(&tab).unwrap();
        boundaries.push((s.stats().file_bytes, s.tabs()));
        s.remove_tab(1).unwrap();
        boundaries.push((s.stats().file_bytes, s.tabs()));
    }
    let bytes = std::fs::read(&full).unwrap();
    let cut_path = dir.join("cut.log");
    for cut in 0..=bytes.len() {
        std::fs::write(&cut_path, &bytes[..cut]).unwrap();
        let (s, _) = SessionStore::open(&cut_path, quiet()).unwrap();
        let tabs = s.tabs();
        for t in &tabs {
            assert!(t.entries.len() <= 2);
            assert!(t.entries.is_empty() || t.current < t.entries.len());
        }
        if let Some((_, expect)) = boundaries.iter().find(|(len, _)| *len == cut as u64) {
            assert_eq!(&tabs, expect, "cut at batch boundary {cut}");
        }
    }
}

#[test]
fn flipped_bytes_keep_a_prefix() {
    let dir = TempDir::new("flip");
    let full = dir.join("full.log");
    let recs = sample_records();
    {
        let (mut log, _, _) = open_collect(&full);
        for (k, p) in &recs {
            log.append(*k, p).unwrap();
        }
    }
    let bytes = std::fs::read(&full).unwrap();
    // Record bytes: the scan `RecordLog::open` runs, in memory (a file per flip is slow).
    for i in HEADER_LEN..bytes.len() {
        for mask in [0x01u8, 0x80, 0xFF] {
            let mut b = bytes.clone();
            b[i] ^= mask;
            assert_eq!(check_header(&b, TAG), HeaderCheck::Valid);
            let got: Vec<Rec> = Records::new(&b, HEADER_LEN)
                .map(|r| (r.kind, r.payload.to_vec()))
                .collect();
            // The damaged record and everything after it are cut off.
            assert!(got.len() < recs.len(), "flip at {i} went unnoticed");
            assert_eq!(got, recs[..got.len()], "flip at {i}");
        }
    }
    // Header bytes, through real files.
    let path = dir.join("flip.log");
    for i in 0..HEADER_LEN {
        let mut b = bytes.clone();
        b[i] ^= 0x01;
        std::fs::write(&path, &b).unwrap();
        let _ = std::fs::remove_file(corrupt_path(&path));
        let mut got = Vec::new();
        match RecordLog::open(&path, TAG, quiet(), &mut |r: RawRecord<'_>| {
            got.push((r.kind, r.payload.to_vec()))
        }) {
            Ok((_, info)) => {
                if (10..12).contains(&i) {
                    // Reserved flags are not checked.
                    assert_eq!(got, recs);
                } else {
                    assert!(got.is_empty(), "flip at {i}");
                    assert_eq!(info.quarantined, Some(corrupt_path(&path)));
                    assert_eq!(std::fs::read(corrupt_path(&path)).unwrap(), b);
                }
            }
            Err(StoreError::UnsupportedVersion(_)) => assert!((8..10).contains(&i)),
            Err(e) => panic!("flip at {i}: {e}"),
        }
    }
}

#[test]
fn leftover_compaction_file_is_ignored() {
    let dir = TempDir::new("tmp-left");
    let path = dir.join("history.log");
    {
        let (mut h, _) = HistoryStore::open(&path, quiet()).unwrap();
        for i in 0..20 {
            h.record_visit(&format!("https://a.test/{i}"), Some("t"), i)
                .unwrap();
        }
    }
    let original = std::fs::read(&path).unwrap();
    // A complete new file that was never renamed, then one cut short.
    for tmp_len in [original.len(), original.len() / 2, 3] {
        std::fs::write(tmp_path(&path), &original[..tmp_len]).unwrap();
        let (h, _) = HistoryStore::open(&path, quiet()).unwrap();
        assert_eq!(h.len(), 20);
        assert!(!tmp_path(&path).exists(), "leftover tmp deleted");
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
}

#[test]
fn foreign_file_is_moved_aside() {
    let dir = TempDir::new("foreign");
    let path = dir.join("history.log");
    std::fs::write(&path, b"this is not a store file at all").unwrap();
    let (mut h, report) = HistoryStore::open(&path, quiet()).unwrap();
    assert!(h.is_empty());
    assert_eq!(report.file.quarantined, Some(corrupt_path(&path)));
    assert_eq!(
        std::fs::read(corrupt_path(&path)).unwrap(),
        b"this is not a store file at all"
    );
    h.record_visit("https://a.test/", None, 1).unwrap();
    drop(h);
    let (h, report) = HistoryStore::open(&path, quiet()).unwrap();
    assert_eq!(h.len(), 1);
    assert!(report.file.quarantined.is_none());

    // Another table's file is foreign too.
    let other = dir.join("cookies.log");
    std::fs::copy(&path, &other).unwrap();
    let (c, report) = resincore_store::cookies::CookieStore::open(&other, quiet()).unwrap();
    assert!(c.is_empty());
    assert!(report.file.quarantined.is_some());
}

#[test]
fn newer_version_is_refused_untouched() {
    let dir = TempDir::new("newer");
    let path = dir.join("history.log");
    {
        let (mut h, _) = HistoryStore::open(&path, quiet()).unwrap();
        h.record_visit("https://a.test/", None, 1).unwrap();
    }
    let mut b = std::fs::read(&path).unwrap();
    b[8] = 2;
    std::fs::write(&path, &b).unwrap();
    match HistoryStore::open(&path, quiet()) {
        Err(StoreError::UnsupportedVersion(2)) => {}
        other => panic!("expected UnsupportedVersion, got {other:?}"),
    }
    assert_eq!(std::fs::read(&path).unwrap(), b);
}

#[test]
fn zero_filled_tail_is_cut() {
    // Some file systems leave zeros after a crash where the tail was being written.
    let dir = TempDir::new("zeros");
    let path = dir.join("history.log");
    {
        let (mut h, _) = HistoryStore::open(&path, quiet()).unwrap();
        h.record_visit("https://a.test/", None, 1).unwrap();
    }
    let good = std::fs::metadata(&path).unwrap().len();
    let mut b = std::fs::read(&path).unwrap();
    b.extend_from_slice(&[0u8; 4096]);
    std::fs::write(&path, &b).unwrap();
    let (h, report) = HistoryStore::open(&path, quiet()).unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(report.file.dropped_tail_bytes, 4096);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), good);
}
