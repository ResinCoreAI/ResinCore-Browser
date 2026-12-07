//! Thai segmentation against the hand-segmented gold set (phase-2 design §11.2, §6).
//!
//! - F1 of word boundaries strictly inside Thai runs (a Thai letter on both sides). Boundaries
//!   at the edge of a run are free for any segmenter and are not scored.
//! - No boundary inside a Thai cluster, from `thai_words` or from `line_breaks` with any
//!   option combination. The check is an independent oracle (it does not call the cluster
//!   code): no boundary before a vowel above or below, a tone mark, another mark or a
//!   following vowel, and none after a leading vowel.

use std::path::PathBuf;

use resincore_text::{
    LineBreakOptions, LineBreakStrictness, WordBreak, line_breaks, thai_clusters, thai_words,
};

const FILES: [&str; 5] = [
    "news.txt",
    "government.txt",
    "colloquial.txt",
    "names.txt",
    "mixed.txt",
];

/// F1 gate with the verified dictionary (phase-2 design §6).
const F1_GATE: f64 = 0.93;

fn is_thai_letter(c: char) -> bool {
    matches!(c, '\u{0E01}'..='\u{0E3A}' | '\u{0E40}'..='\u{0E4E}')
}

/// Characters that can never start a Thai cluster.
fn never_starts(c: char) -> bool {
    matches!(
        c,
        '\u{0E30}' | '\u{0E31}' | '\u{0E32}' | '\u{0E33}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E45}' | '\u{0E47}'..='\u{0E4E}'
    )
}

/// Characters that can never end a Thai cluster (leading vowels).
fn never_ends(c: char) -> bool {
    matches!(c, '\u{0E40}'..='\u{0E44}')
}

/// Does a boundary at `b` split a Thai cluster?
fn splits_cluster(text: &str, b: usize) -> bool {
    let before = text[..b].chars().next_back();
    // A ZWJ continues the cluster only after a Thai letter.
    let zwj_after_thai =
        before == Some('\u{200D}') && text[..b].chars().rev().nth(1).is_some_and(is_thai_letter);
    let after = text[b..].chars().next();
    match (before, after) {
        (Some(p), Some(n)) => {
            (never_starts(n) && (is_thai_letter(p) || zwj_after_thai))
                || never_ends(p) && is_thai_letter(n)
        }
        _ => false,
    }
}

/// Gold text and its boundaries (from `|` and around whitespace).
fn parse_gold(line: &str) -> (String, Vec<usize>) {
    let mut text = String::new();
    let mut bounds = Vec::new();
    let mut prev_space = false;
    for c in line.chars() {
        if c == '|' {
            bounds.push(text.len());
            continue;
        }
        let space = c.is_whitespace();
        if space != prev_space && !text.is_empty() {
            bounds.push(text.len());
        }
        prev_space = space;
        text.push(c);
    }
    bounds.sort_unstable();
    bounds.dedup();
    (text, bounds)
}

/// Boundaries strictly inside a Thai run.
fn inner(text: &str, bounds: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let mut v: Vec<usize> = bounds
        .into_iter()
        .filter(|&b| {
            b > 0
                && b < text.len()
                && text[..b].chars().next_back().is_some_and(is_thai_letter)
                && text[b..].chars().next().is_some_and(is_thai_letter)
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

#[derive(Default)]
struct Score {
    tp: usize,
    fp: usize,
    fn_: usize,
    words: usize,
}

impl Score {
    fn add(&mut self, gold: &[usize], got: &[usize]) {
        let tp = got.iter().filter(|b| gold.binary_search(b).is_ok()).count();
        self.tp += tp;
        self.fp += got.len() - tp;
        self.fn_ += gold.len() - tp;
    }

    fn f1(&self) -> f64 {
        let p = self.tp as f64 / (self.tp + self.fp).max(1) as f64;
        let r = self.tp as f64 / (self.tp + self.fn_).max(1) as f64;
        if p + r == 0.0 {
            0.0
        } else {
            2.0 * p * r / (p + r)
        }
    }

    fn line(&self, name: &str) -> String {
        let p = self.tp as f64 / (self.tp + self.fp).max(1) as f64;
        let r = self.tp as f64 / (self.tp + self.fn_).max(1) as f64;
        format!(
            "{name:<16} words {:>5}  boundaries {:>5}  P {p:.4}  R {r:.4}  F1 {:.4}",
            self.words,
            self.tp + self.fn_,
            self.f1()
        )
    }
}

fn gold_lines() -> Vec<(&'static str, String)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/thai-gold");
    let mut out = Vec::new();
    for name in FILES {
        let text = std::fs::read_to_string(dir.join(name)).expect("gold file");
        for line in text.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            out.push((name, line.to_string()));
        }
    }
    out
}

#[test]
fn gold_f1_and_clusters() {
    let mut total = Score::default();
    let mut per_file: Vec<(&str, Score)> = FILES.iter().map(|f| (*f, Score::default())).collect();
    let mut out = Vec::new();
    let mut misses = Vec::new();
    for (name, line) in gold_lines() {
        let (text, gold) = parse_gold(&line);
        let words = line
            .split(['|', ' '])
            .filter(|w| w.chars().any(|c| ('\u{0E01}'..='\u{0E2E}').contains(&c)))
            .count();
        thai_words(&text, &mut out);
        for &b in &out {
            assert!(
                !splits_cluster(&text, b as usize),
                "{name}: cluster split at {b} in {text}"
            );
        }
        let gold_inner = inner(&text, gold);
        let got_inner = inner(&text, out.iter().map(|&b| b as usize));
        let score = &mut per_file
            .iter_mut()
            .find(|(f, _)| *f == name)
            .expect("file")
            .1;
        score.add(&gold_inner, &got_inner);
        score.words += words;
        total.add(&gold_inner, &got_inner);
        total.words += words;
        if gold_inner != got_inner && misses.len() < 400 {
            let mut seg = String::new();
            let mut last = 0;
            for &b in &out {
                seg.push_str(&text[last..b as usize]);
                seg.push('|');
                last = b as usize;
            }
            seg.push_str(&text[last..]);
            misses.push(format!("{name}: {seg}"));
        }
    }
    for (name, s) in &per_file {
        eprintln!("{}", s.line(name));
    }
    eprintln!("{}", total.line("total"));
    if std::env::var_os("RESINCORE_GOLD_DIFF").is_some() {
        for m in &misses {
            eprintln!("{m}");
        }
    }
    assert!(
        total.words >= 3000,
        "gold set has {} Thai words",
        total.words
    );
    assert!(
        total.f1() >= F1_GATE,
        "F1 {:.4} is below {F1_GATE}",
        total.f1()
    );
}

#[test]
fn no_line_break_inside_a_cluster() {
    let mut out = Vec::new();
    let mut checked = 0usize;
    for (_, line) in gold_lines() {
        let (text, _) = parse_gold(&line);
        for word_break in [WordBreak::Normal, WordBreak::BreakAll, WordBreak::KeepAll] {
            for line_break in [
                LineBreakStrictness::Auto,
                LineBreakStrictness::Loose,
                LineBreakStrictness::Normal,
                LineBreakStrictness::Strict,
                LineBreakStrictness::Anywhere,
            ] {
                let opts = LineBreakOptions {
                    word_break,
                    line_break,
                };
                line_breaks(&text, &opts, &mut out);
                for &(b, _) in &out {
                    assert!(
                        !splits_cluster(&text, b as usize),
                        "{opts:?}: cluster split at {b} in {text}"
                    );
                    checked += 1;
                }
            }
        }
        let mut clusters = Vec::new();
        thai_clusters(&text, &mut clusters);
        for &b in &clusters {
            assert!(
                !splits_cluster(&text, b as usize),
                "thai_clusters split at {b} in {text}"
            );
        }
        // Every word boundary is a cluster boundary.
        let mut words = Vec::new();
        thai_words(&text, &mut words);
        for b in &words {
            assert!(
                clusters.contains(b),
                "word boundary {b} is not a cluster boundary in {text}"
            );
        }
    }
    assert!(checked > 10_000);
}
