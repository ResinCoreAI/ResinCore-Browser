//! `text.*` (phase-2 design §12, M2.2 and M2.3).
//!
//! - `text.font_index_load_ms`: `load_cache` of a 3,000-face font index cache (a large
//!   system; typical Windows installs have 300 to 1,000 faces). Gate < 5 ms.
//! - `text.thai_segment_1m_ms`: `thai_words` over 1 MiB of Thai text built from the
//!   segmentation gold set. R1 target < 50 ms.
//! - `text.thaidict_bytes`: size of the static dictionary trie (gate ≤ 600 KiB).
//! - `text.thaidict_heap`: heap allocations of segmenting that text into a buffer with room
//!   for the result (gate = 0: the dictionary is static data).

use resincore_text::font::index::{
    FontIndex, FontIndexEntry, ScriptCoverage, load_cache, save_cache,
};
use resincore_text::segment::thai_dictionary_bytes;
use resincore_text::thai_words;

use crate::harness::Ctx;

const INDEX_FACES: usize = 3000;
const THAI_BYTES: usize = 1 << 20;

fn synthetic_index(n: usize) -> FontIndex {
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

/// About 1 MiB of Thai prose: the gold files without their `|` word marks, repeated.
fn thai_megabyte(ctx: &Ctx<'_>) -> Result<String, String> {
    let mut unit = String::new();
    for name in ["news", "government", "colloquial", "names"] {
        let bytes = ctx.data().read(&format!(
            "crates/resincore-text/tests/data/thai-gold/{name}.txt"
        ))?;
        let text = String::from_utf8(bytes).map_err(|_| format!("{name}.txt is not UTF-8"))?;
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            unit.extend(line.chars().filter(|&c| c != '|'));
            unit.push(' ');
        }
    }
    if unit.trim().is_empty() {
        return Err("the Thai gold files are empty".into());
    }
    let mut out = String::with_capacity(THAI_BYTES);
    while out.len() + unit.len() <= THAI_BYTES {
        out.push_str(&unit);
    }
    Ok(out)
}

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    // text.font_index_load_ms
    let dir = std::env::temp_dir().join(format!("resincore-bench-fonts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let cache = dir.join("fonts.idx");
    save_cache(&cache, &synthetic_index(INDEX_FACES)).map_err(|e| e.to_string())?;
    let m = ctx.measure(|| {
        let index = load_cache(&cache).ok_or("the font index cache did not load")?;
        Ok(index.entries.len())
    });
    let _ = std::fs::remove_dir_all(&dir);
    let m = m?;
    ctx.millis("text.font_index_load_ms", &m);

    // text.thai_segment_1m_ms and text.thaidict_heap
    let text = thai_megabyte(ctx)?;
    let mut words: Vec<u32> = Vec::with_capacity(text.len() + 1);
    let m = ctx.measure(|| {
        thai_words(&text, &mut words);
        Ok(words.len())
    })?;
    ctx.millis("text.thai_segment_1m_ms", &m);
    ctx.det(
        "text.thaidict_heap",
        "count",
        m.usage.allocs as f64,
        m.usage_stable,
    );

    // text.thaidict_bytes
    ctx.det(
        "text.thaidict_bytes",
        "bytes",
        thai_dictionary_bytes() as f64,
        true,
    );
    Ok(())
}
