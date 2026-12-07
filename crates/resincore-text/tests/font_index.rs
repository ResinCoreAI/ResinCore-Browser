//! Font index cache: scanning real files, reuse on refresh, the cache file round trip,
//! rejection of damaged caches, and the load-time budget (under 5 ms).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use resincore_text::font::index::{load_cache, refresh, save_cache, scan_dirs};
use resincore_text::font::{FontIndex, FontIndexEntry, FontIndexError, ScriptCoverage};
use resincore_text::{FontLimits, Script, embedded_thai_font, embedded_ui_font};

const SARABUN: &[u8] = include_bytes!("../data/fonts/Sarabun-Regular.ttf");

/// A fresh directory under the system temp dir, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let p =
            std::env::temp_dir().join(format!("resincore-font-index-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn font_index_scan_refresh_and_cache() {
    let dir = TempDir::new("scan");
    let sub = dir.0.join("nested").join("deeper");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(dir.0.join("NotoSans.ttf"), embedded_ui_font()).unwrap();
    std::fs::write(sub.join("Thai.TTF"), embedded_thai_font()).unwrap();
    std::fs::write(dir.0.join("Sarabun.ttf"), SARABUN).unwrap();
    // Not fonts, or not indexable: skipped without error.
    std::fs::write(dir.0.join("broken.ttf"), b"definitely not a font").unwrap();
    std::fs::write(dir.0.join("readme.txt"), b"ttf").unwrap();
    let mut otf = SARABUN.to_vec();
    otf[..4].copy_from_slice(b"OTTO");
    std::fs::write(dir.0.join("cff.otf"), otf).unwrap();

    let limits = FontLimits::default();
    let index = scan_dirs(std::slice::from_ref(&dir.0), &limits);
    let mut families: Vec<&str> = index.entries.iter().map(|e| e.family.as_str()).collect();
    families.sort_unstable();
    assert_eq!(families, ["Noto Sans", "Noto Sans Thai", "Sarabun"]);
    for e in &index.entries {
        assert_eq!((e.weight, e.italic, e.face_index), (400, false, 0));
        assert!(e.file_len > 0);
        assert!(e.coverage.contains(Script::Common));
    }
    let thai: Vec<&str> = index
        .covering(Script::Thai)
        .map(|e| e.family.as_str())
        .collect();
    assert_eq!(thai.len(), 2, "{thai:?}");
    assert!(!thai.contains(&"Noto Sans"));
    assert_eq!(
        index
            .find("noto sans", 700, false)
            .map(|e| e.family.as_str()),
        Some("Noto Sans")
    );
    assert!(index.find("Missing", 400, false).is_none());

    // Unchanged files are reused, not reparsed: a planted family name survives the refresh.
    let mut planted = index.clone();
    for e in &mut planted.entries {
        e.family.push_str(" (cached)");
    }
    let again = refresh(&planted, std::slice::from_ref(&dir.0), &limits);
    assert_eq!(again, planted);
    // A changed file (different length) is reindexed.
    std::fs::write(dir.0.join("Sarabun.ttf"), embedded_thai_font()).unwrap();
    let changed = refresh(&planted, std::slice::from_ref(&dir.0), &limits);
    let names: Vec<&str> = changed.entries.iter().map(|e| e.family.as_str()).collect();
    assert_eq!(names.iter().filter(|n| n.ends_with("(cached)")).count(), 2);
    assert!(names.contains(&"Noto Sans Thai"));

    // Cache round trip through the file system.
    let cache = dir.0.join("cache").join("fonts.idx");
    save_cache(&cache, &index).unwrap();
    assert_eq!(load_cache(&cache), Some(index.clone()));
    save_cache(&cache, &changed).unwrap();
    assert_eq!(load_cache(&cache), Some(changed));
    std::fs::write(&cache, b"PTFI garbage").unwrap();
    assert_eq!(load_cache(&cache), None);
    assert_eq!(load_cache(&dir.0.join("missing.idx")), None);
    // Missing directories scan to an empty index.
    assert!(
        scan_dirs(&[dir.0.join("no-such-dir")], &limits)
            .entries
            .is_empty()
    );
}

fn synthetic(n: usize) -> FontIndex {
    FontIndex {
        entries: (0..n)
            .map(|i| FontIndexEntry {
                family: format!("Synthetic Family {}", i / 4),
                weight: 100 * (1 + (i % 9) as u16),
                italic: i % 2 == 1,
                coverage: ScriptCoverage(0b1011),
                path: format!(
                    "C:/Windows/Fonts/synthetic-family-{:05}-variant-{}.ttf",
                    i / 4,
                    i % 4
                ),
                face_index: (i % 3) as u32,
                mtime: 1_700_000_000 + i as u64,
                file_len: 100_000 + i as u64,
            })
            .collect(),
    }
}

#[test]
fn font_index_decode_rejects_damage() {
    let bytes = synthetic(50).encode();
    assert_eq!(FontIndex::decode(&bytes), Ok(synthetic(50)));
    assert_eq!(FontIndex::decode(b""), Err(FontIndexError::BadHeader));
    assert_eq!(
        FontIndex::decode(b"XXXX\x01\0\0\0"),
        Err(FontIndexError::BadHeader)
    );
    for cut in 0..bytes.len() {
        assert!(FontIndex::decode(&bytes[..cut]).is_err(), "cut {cut}");
    }
    let mut extra = bytes.clone();
    extra.push(0);
    assert_eq!(FontIndex::decode(&extra), Err(FontIndexError::Malformed));
    // Flipping any single byte never panics, and whatever still decodes re-encodes exactly.
    for i in 0..bytes.len() {
        let mut b = bytes.clone();
        b[i] ^= 0xA5;
        if let Ok(index) = FontIndex::decode(&b) {
            assert_eq!(index.encode(), b);
        }
    }
}

#[test]
fn font_index_loads_under_5_ms() {
    // A large system: 3,000 faces (a typical Windows install has 300 to 1,000).
    let dir = TempDir::new("timing");
    let cache = dir.0.join("fonts.idx");
    let index = synthetic(3000);
    save_cache(&cache, &index).unwrap();
    let size = std::fs::metadata(&cache).unwrap().len();
    let mut best = Duration::MAX;
    for _ in 0..10 {
        let t = Instant::now();
        let loaded = load_cache(&cache).unwrap();
        best = best.min(t.elapsed());
        assert_eq!(loaded.entries.len(), 3000);
    }
    println!("font index: 3000 entries, {size} bytes, best load {best:?}");
    // Unoptimized test builds get headroom; release builds must meet the budget.
    let budget = if cfg!(debug_assertions) {
        Duration::from_millis(25)
    } else {
        Duration::from_millis(5)
    };
    assert!(best < budget, "loading took {best:?}");
}
