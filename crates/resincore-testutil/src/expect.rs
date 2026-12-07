//! Expectation (skip) lists for conformance suites (phase-1 design §11.2).
//!
//! File format: one entry per line, `<case-id><TAB><reason>`; `#` starts a comment line.
//!
//! [`Report::finish`] fails the test when:
//! - a case outside the list fails (with its diff),
//! - a listed case passes ("stale expectation"),
//! - an entry has an empty reason.
//!
//! With `RESINCORE_WRITE_EXPECTATIONS=1`, the list file is rewritten with every failing case
//! (new entries get the reason `TODO`) instead of failing.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// A loaded expectation list.
#[derive(Debug, Default)]
pub struct Expectations {
    path: Option<PathBuf>,
    entries: BTreeMap<String, String>,
}

impl Expectations {
    /// Load from a file; a missing file means an empty list.
    pub fn load(path: &Path) -> Self {
        let mut entries = BTreeMap::new();
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                let line = line.trim_end_matches('\r');
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let (id, reason) = line.split_once('\t').unwrap_or((line, ""));
                entries.insert(id.to_string(), reason.trim().to_string());
            }
        }
        Self {
            path: Some(path.to_path_buf()),
            entries,
        }
    }

    /// An empty list not backed by a file.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Number of listed cases.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Is the list empty?
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether a case is listed.
    pub fn is_skipped(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    /// Start collecting results for a suite.
    pub fn report<'a>(&'a self, suite: &str) -> Report<'a> {
        Report {
            exp: self,
            suite: suite.to_string(),
            passed: 0,
            skipped: 0,
            not_applicable: 0,
            unexpected: Vec::new(),
            stale: Vec::new(),
            failing_ids: Vec::new(),
            seen: Vec::new(),
        }
    }
}

/// Results of one suite run.
#[derive(Debug)]
pub struct Report<'a> {
    exp: &'a Expectations,
    suite: String,
    /// Cases that passed and were not listed.
    pub passed: usize,
    /// Listed cases that failed as expected.
    pub skipped: usize,
    /// Cases that cannot apply (counted, not skipped).
    pub not_applicable: usize,
    unexpected: Vec<(String, String)>,
    stale: Vec<String>,
    failing_ids: Vec<String>,
    seen: Vec<String>,
}

impl Report<'_> {
    /// Record one case. `failure` is `None` on success, or a diff/description.
    pub fn record(&mut self, id: &str, failure: Option<String>) {
        self.seen.push(id.to_string());
        let listed = self.exp.is_skipped(id);
        match (failure, listed) {
            (None, false) => self.passed += 1,
            (None, true) => self.stale.push(id.to_string()),
            (Some(_), true) => {
                self.skipped += 1;
                self.failing_ids.push(id.to_string());
            }
            (Some(diff), false) => {
                self.failing_ids.push(id.to_string());
                self.unexpected.push((id.to_string(), diff));
            }
        }
    }

    /// Record a case that does not apply (e.g. input not representable as `&str`).
    pub fn not_applicable(&mut self) {
        self.not_applicable += 1;
    }

    /// Total number of recorded cases (excluding not-applicable).
    pub fn total(&self) -> usize {
        self.passed + self.skipped + self.unexpected.len() + self.stale.len()
    }

    /// Print the summary and panic on any violation (see module docs).
    pub fn finish(self) {
        let summary = format!(
            "{}: passed {} / skipped {} / not-applicable {} / total {}",
            self.suite,
            self.passed,
            self.skipped,
            self.not_applicable,
            self.total() + self.not_applicable
        );
        eprintln!("{summary}");

        if std::env::var_os("RESINCORE_WRITE_EXPECTATIONS").is_some() {
            if let Some(path) = &self.exp.path {
                let mut out =
                    String::from("# case-id<TAB>reason — see docs/design/phase-1.md §11.2\n");
                let mut ids = self.failing_ids.clone();
                ids.sort();
                ids.dedup();
                for id in ids {
                    let reason = self
                        .exp
                        .entries
                        .get(&id)
                        .filter(|r| !r.is_empty())
                        .cloned()
                        .unwrap_or_else(|| "TODO".to_string());
                    let _ = writeln!(out, "{id}\t{reason}");
                }
                std::fs::write(path, out).expect("write expectations");
                eprintln!("wrote {}", path.display());
                return;
            }
        }

        let mut problems = String::new();
        for (id, reason) in &self.exp.entries {
            if reason.is_empty() {
                let _ = writeln!(problems, "entry without reason: {id}");
            }
        }
        for id in &self.stale {
            let _ = writeln!(problems, "stale expectation (now passes): {id}");
        }
        let shown = self.unexpected.len().min(30);
        for (id, diff) in self.unexpected.iter().take(shown) {
            let _ = writeln!(problems, "--- FAIL {id}\n{diff}");
        }
        if self.unexpected.len() > shown {
            let _ = writeln!(
                problems,
                "... and {} more failures",
                self.unexpected.len() - shown
            );
        }
        if !problems.is_empty() {
            panic!("{summary}\n{problems}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_and_unexpected() {
        let mut exp = Expectations::empty();
        exp.entries.insert("a".into(), "known".into());
        let mut r = exp.report("t");
        r.record("a", None);
        r.record("b", Some("diff".into()));
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| r.finish()));
        assert!(res.is_err());
    }

    #[test]
    fn clean_run() {
        let mut exp = Expectations::empty();
        exp.entries.insert("a".into(), "known".into());
        let mut r = exp.report("t");
        r.record("a", Some("still broken".into()));
        r.record("b", None);
        r.finish();
    }
}
