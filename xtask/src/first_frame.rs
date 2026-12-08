//! `startup.first_frame_cold_ms` / `startup.first_frame_warm_ms` (phase-3 design §17, ADR 0012
//! "Startup"): the time from creating the `resincore open --exit-after-first-frame` process to
//! the first present of the browser window (tab strip and address bar), measured from outside
//! the process — xtask takes the time just before it spawns the shell and again when the
//! shell's `first_frame_us <n>` line arrives on stderr — so process creation and loading the
//! binary count, as ADR 0012 asks. The shell's own number (from the first statement of `main`)
//! is reported beside it.
//!
//! Every run uses a profile written by [`full_profile`] (ADR 0012: 10,000 history entries,
//! 500 bookmarks, a session of 20 tabs; startup must not depend on its size); the same runs
//! against an empty profile are reported for comparison. One run before the measured ones is
//! not counted (ADR 0012 does not count the first run after an install or update, when the
//! antivirus scans the new file; a fresh build is such a file). Cold here is the first
//! measured run, an estimate only: ADR 0012's cold start (after a reboot, binary not in the
//! page cache) needs the R1 machine and a person. Warm is the median of the other runs.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use resincore_store::LogOptions;
use resincore_store::profile::Profile;
use resincore_store::session::{SessionEntry, SessionStub, TabSnapshot};

use crate::Result;

/// Exit code of `resincore open` when there is no display (`apps/resincore-shell/src/open.rs`).
const EXIT_NO_DISPLAY: i32 = 9;
/// How long one run may take.
const RUN_TIMEOUT: Duration = Duration::from_secs(30);

/// One run: spawn-to-present and the shell's own main-to-present time, in ms.
#[derive(Clone, Copy, Debug)]
struct Run {
    spawn_ms: f64,
    main_ms: f64,
}

/// What a series of runs measured, in ms.
#[derive(Clone, Copy, Debug)]
pub struct FirstFrame {
    /// First run (spawn to present).
    pub cold: f64,
    /// Median of the other runs (spawn to present).
    pub warm: f64,
    /// The shell's own number for the first run.
    pub cold_main: f64,
    /// The shell's own number, median of the other runs.
    pub warm_main: f64,
}

/// Write the ADR 0012 profile into `dir` (which should be empty).
pub fn full_profile(dir: &Path) -> Result<()> {
    let err = |what: &str, e: resincore_store::StoreError| format!("{what}: {e:?}");
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let p = Profile::new(dir, LogOptions::default());
    let now = 1_765_000_000_000i64;
    {
        let (mut h, _) = p.history().map_err(|e| err("history", e))?;
        for i in 0..10_000 {
            let url = format!("https://site{}.example.com/articles/{i}?ref=home", i % 640);
            let title = format!("Article {i} — a page title of ordinary length");
            h.record_visit(&url, Some(&title), now - i64::from(i) * 60_000)
                .map_err(|e| err("history", e))?;
        }
    }
    {
        let (mut b, _) = p.bookmarks().map_err(|e| err("bookmarks", e))?;
        let mut folder = resincore_store::bookmarks::ROOT;
        for i in 0..500 {
            if i % 50 == 0 {
                folder = b
                    .add_folder(
                        resincore_store::bookmarks::ROOT,
                        None,
                        &format!("Folder {i}"),
                        now,
                    )
                    .map_err(|e| err("bookmarks", e))?;
            }
            b.add_url(
                folder,
                None,
                &format!("Bookmark {i}"),
                &format!("https://bookmarks{i}.example.org/"),
                now,
            )
            .map_err(|e| err("bookmarks", e))?;
        }
    }
    {
        let (mut s, _) = p.session().map_err(|e| err("session", e))?;
        for t in 0..20u64 {
            let entries = (0..3)
                .map(|e| SessionEntry {
                    url: format!("https://tab{t}.example.net/page/{e}"),
                    title: format!("Tab {t} page {e}"),
                    ..SessionEntry::default()
                })
                .collect();
            s.put_tab(&TabSnapshot {
                id: t + 1,
                order: t as u32,
                pinned: t < 2,
                current: 2,
                entries,
            })
            .map_err(|e| err("session", e))?;
        }
        s.set_selected(Some(1)).map_err(|e| err("session", e))?;
    }
    p.write_session_stub(&SessionStub {
        tab_count: 20,
        selected_url: "https://tab0.example.net/page/2".into(),
        selected_title: "Tab 0 page 2".into(),
    })
    .map_err(|e| err("session stub", e))?;
    Ok(())
}

/// Why first-frame runs cannot happen here, if they cannot.
pub fn no_display() -> Option<String> {
    (cfg!(all(unix, not(target_os = "macos")))
        && ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .all(|v| std::env::var_os(v).is_none_or(|x| x.is_empty())))
    .then(|| "no display: DISPLAY and WAYLAND_DISPLAY are unset".to_owned())
}

/// One `resincore open --exit-after-first-frame --profile <profile> <page>`. `Ok(Err(reason))`:
/// the shell found no display.
fn run_once(bin: &Path, page: &Path, profile: &Path) -> Result<std::result::Result<Run, String>> {
    let started = Instant::now();
    let mut child = Command::new(bin)
        .args(["open", "--exit-after-first-frame", "--profile"])
        .arg(profile)
        .arg(page)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    let stderr = child.stderr.take().ok_or("no stderr pipe")?;
    let (tx, rx) = mpsc::channel::<(Instant, String)>();
    let reader = std::thread::spawn(move || {
        let mut all = String::new();
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if line.starts_with("first_frame_us ") {
                let _ = tx.send((Instant::now(), line.clone()));
            }
            all.push_str(&line);
            all.push('\n');
        }
        all
    });
    let deadline = started + RUN_TIMEOUT;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("resincore open did not exit within 30 s".into());
            }
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    };
    let err = reader.join().unwrap_or_default();
    if status.code() == Some(EXIT_NO_DISPLAY) {
        return Ok(Err(err.trim().to_owned()));
    }
    if !status.success() {
        return Err(format!(
            "resincore open exited with {status}: {}",
            err.trim()
        ));
    }
    let (at, line) = rx
        .try_recv()
        .map_err(|_| format!("no first_frame_us line in: {}", err.trim()))?;
    let us: f64 = line
        .trim_start_matches("first_frame_us ")
        .trim()
        .parse()
        .map_err(|_| format!("bad line {line:?}"))?;
    Ok(Ok(Run {
        spawn_ms: at.duration_since(started).as_secs_f64() * 1e3,
        main_ms: us / 1e3,
    }))
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// One uncounted run, then `1 + runs` runs against `profile`: the first is "cold", the
/// median of the rest "warm".
/// `Ok(Err(reason))` when there is no display.
pub fn measure(
    bin: &Path,
    page: &Path,
    profile: &Path,
    runs: usize,
) -> Result<std::result::Result<FirstFrame, String>> {
    if let Some(reason) = no_display() {
        return Ok(Err(reason));
    }
    if !bin.is_file() {
        return Err(format!(
            "{}: not found (cargo build --release -p resincore-shell)",
            bin.display()
        ));
    }
    if let Err(reason) = run_once(bin, page, profile)? {
        return Ok(Err(reason));
    }
    let mut all = Vec::with_capacity(runs + 1);
    for _ in 0..=runs.max(1) {
        match run_once(bin, page, profile)? {
            Ok(r) => all.push(r),
            Err(reason) => return Ok(Err(reason)),
        }
    }
    let cold = all[0];
    let mut warm: Vec<f64> = all[1..].iter().map(|r| r.spawn_ms).collect();
    let mut warm_main: Vec<f64> = all[1..].iter().map(|r| r.main_ms).collect();
    Ok(Ok(FirstFrame {
        cold: cold.spawn_ms,
        warm: median(&mut warm),
        cold_main: cold.main_ms,
        warm_main: median(&mut warm_main),
    }))
}

/// A fresh directory for profiles under `target` (removed first if it exists).
pub fn scratch_dir(target: &Path, name: &str) -> Result<PathBuf> {
    let dir = target.join("bench").join(name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}
