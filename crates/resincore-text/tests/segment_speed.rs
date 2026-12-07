//! Speed of Thai segmentation on 1 MB of text (phase-2 design §14 row S: under 50 ms in a
//! release build). Ignored by default and never asserts on wall-clock time; run with
//! `cargo test --release -p resincore-text --test segment_speed -- --ignored --nocapture`.

use std::time::Instant;

use resincore_text::{LineBreakOptions, line_breaks, thai_words};

fn megabyte_of_thai() -> String {
    let mut unit = String::new();
    for file in [
        include_str!("data/thai-gold/news.txt"),
        include_str!("data/thai-gold/government.txt"),
        include_str!("data/thai-gold/colloquial.txt"),
        include_str!("data/thai-gold/names.txt"),
    ] {
        for line in file.lines().filter(|l| !l.starts_with('#')) {
            unit.extend(line.chars().filter(|&c| c != '|'));
            unit.push(' ');
        }
    }
    let mut text = String::with_capacity(1 << 20);
    while text.len() + unit.len() <= 1 << 20 {
        text.push_str(&unit);
    }
    text
}

#[test]
#[ignore = "timing; run in release with --ignored --nocapture"]
fn segment_one_megabyte() {
    let text = megabyte_of_thai();
    let mut words = Vec::with_capacity(text.len());
    let mut breaks = Vec::with_capacity(text.len());
    let opts = LineBreakOptions::default();
    // Warm up once, then keep the best of five runs.
    thai_words(&text, &mut words);
    line_breaks(&text, &opts, &mut breaks);
    let mut best_words = f64::MAX;
    let mut best_breaks = f64::MAX;
    for _ in 0..5 {
        let t = Instant::now();
        thai_words(&text, &mut words);
        best_words = best_words.min(t.elapsed().as_secs_f64() * 1e3);
        let t = Instant::now();
        line_breaks(&text, &opts, &mut breaks);
        best_breaks = best_breaks.min(t.elapsed().as_secs_f64() * 1e3);
    }
    println!(
        "{} bytes: thai_words {best_words:.1} ms ({} boundaries), line_breaks {best_breaks:.1} ms ({} breaks)",
        text.len(),
        words.len(),
        breaks.len()
    );
    assert!(words.len() > 50_000);
}
