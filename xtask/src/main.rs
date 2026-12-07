//! ResinCore developer tasks. Run with `cargo xtask <command>`.
//!
//! Commands:
//! - `ci`: run the whole CI suite locally (fmt, clippy, tests, cargo-deny,
//!   fuzz type-check, release build, startup and binary-size budgets). This
//!   is the gate before pushing or tagging; GitHub CI only runs on demand.
//! - `keygen --out <file>`: create an ed25519 update-signing key (PKCS#8,
//!   base64) and print its public key for `crates/resincore-update/src/keys.rs`.
//! - `pubkey [--key-env <VAR>]`: print the public key of the signing key in `$VAR`.
//! - `make-manifest --version <v> --channel <stable|beta> --dist <dir> --out <file>`:
//!   write `resincore-update.json` listing every `resincore-<target>[.exe]` in `dir`.
//! - `sign-manifest --manifest <file> [--key-env <VAR>]`: sign with the
//!   base64 PKCS#8 key in `$VAR` (default `RESINCORE_UPDATE_SIGNING_KEY`) and
//!   write `<file>.sig`. Refuses keys that this build would not trust.
//! - `verify-manifest --manifest <file>`: verify `<file>.sig` against the
//!   compiled-in trusted keys.
//! - `bench-startup --bin <exe> [--runs N] [--max-ms M] [-- args...]`: median
//!   wall-clock time to run the binary to exit; fails above `M` ms.
//! - `bench-startup --first-frame [--bin <exe>] [--runs N] [--page <file>]`: run
//!   `resincore open --exit-after-first-frame` and report `startup.first_frame_cold_ms`
//!   (first run) and `startup.first_frame_warm_ms` (median of the others) (phase-2 design
//!   §9, §12). Skips with a message when there is no display.
//! - `gen <atoms|entities|encoding|idna|width|all> [--check]`: generate static tables.
//! - `vendor-check [--write]`: verify (or rewrite) `MANIFEST.sha256` of vendored test data.
//! - `fetch-data [--only <name>]`: download the files of `xtask/data-sources.lock` into
//!   `target/data-cache/` and check their SHA-256 (the only command that uses the network).
//! - `verify-unicode`: run the whole cached `NormalizationTest.txt` against `resincore-url`.
//! - `bench [--check] [--update-baseline] [--json] ...` (alias `bench-phase1`): phase 1 and
//!   phase 2 benchmarks and budget gates (`benches/budgets.toml`,
//!   `benches/baselines/phase-2.json`); see `bench.rs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, fs};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use resincore_update::encoding::{base64_decode, base64_encode};
use resincore_update::manifest::{self, AssetEntry, Manifest, SCHEMA};
use resincore_update::{Version, keys::TRUSTED_KEYS};

mod bench;
#[path = "gen/mod.rs"]
mod codegen;
mod data;
mod vendor;

type Result<T> = std::result::Result<T, String>;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("ci") => ci(),
        Some("keygen") => keygen(&args[1..]),
        Some("pubkey") => pubkey(&args[1..]),
        Some("make-manifest") => make_manifest(&args[1..]),
        Some("sign-manifest") => sign_manifest(&args[1..]),
        Some("verify-manifest") => verify_manifest(&args[1..]),
        Some("bench-startup") => bench_startup(&args[1..]),
        Some("gen") => codegen::run(&workspace_root(), &args[1..]),
        Some("vendor-check") => vendor::run(&workspace_root(), &args[1..]),
        Some("fetch-data") => data::fetch(&workspace_root(), &args[1..]),
        Some("verify-unicode") => data::verify_unicode(&workspace_root(), &args[1..]),
        Some("bench" | "bench-phase1") => bench::run(&workspace_root(), &args[1..]),
        _ => Err("usage: cargo xtask <ci|gen|vendor-check|fetch-data|verify-unicode|bench|keygen|pubkey|make-manifest|sign-manifest|verify-manifest|bench-startup> [options]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `--name value` lookup.
fn opt<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn req<'a>(args: &'a [String], name: &str) -> Result<&'a str> {
    opt(args, name).ok_or_else(|| format!("missing {name}"))
}

/// Release binary size budget (phase-3 design §17: `binary.size` < 12 MB, measured on Linux).
const MAX_BINARY_BYTES: u64 = 12 * 1024 * 1024;

fn ci() -> Result<()> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("no workspace root")?
        .to_owned();
    let run = |label: &str, args: &[&str]| -> Result<()> {
        println!(
            "
=== {label}: cargo {}",
            args.join(" ")
        );
        let status = Command::new(&cargo)
            .args(args)
            .current_dir(&root)
            .status()
            .map_err(|e| format!("{label}: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{label} failed ({status})"))
        }
    };
    let started = Instant::now();
    run("format", &["fmt", "--all", "--check"])?;
    println!(
        "
=== generated tables up to date"
    );
    codegen::run(&root, &["all".into(), "--check".into()])?;
    println!(
        "
=== vendored data integrity"
    );
    vendor::run(&root, &[])?;
    println!(
        "
=== shipped binary has no test-only dependencies"
    );
    shell_deps_clean(&cargo, &root)?;
    run(
        "clippy",
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    os_edge_check(&cargo, &root)?;
    run("tests", &["test", "--workspace"])?;
    run(
        "parser stack limits (release)",
        &[
            "test",
            "--release",
            "-p",
            "resincore-script",
            "--test",
            "limits",
        ],
    )?;
    let has_deny = Command::new(&cargo)
        .args(["deny", "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if has_deny {
        run("cargo-deny", &["deny", "check"])?;
    } else {
        println!(
            "
=== cargo-deny: SKIPPED (install with `cargo install cargo-deny --locked`)"
        );
    }
    run(
        "fuzz targets compile",
        &["check", "--manifest-path", "fuzz/Cargo.toml"],
    )?;
    run(
        "release build",
        &["build", "--release", "-p", "resincore-shell"],
    )?;

    println!(
        "
=== benchmark gates, phases 1 and 2 (deterministic gates fail; wall-clock gates only warn)"
    );
    bench::run(
        &root,
        &[
            "--check".into(),
            "--wall-advisory".into(),
            "--no-shell".into(),
        ],
    )?;

    let mut bin = root.join("target/release/resincore");
    if !bin.is_file() {
        bin.set_extension("exe");
    }
    let bin_str = bin.to_str().ok_or("non-UTF-8 path")?.to_owned();
    println!(
        "
=== startup budget"
    );
    bench_startup(&[
        "--bin".into(),
        bin_str,
        "--runs".into(),
        "30".into(),
        "--max-ms".into(),
        "300".into(),
        "--".into(),
        "--version".into(),
    ])?;
    let size = fs::metadata(&bin).map_err(|e| e.to_string())?.len();
    println!(
        "
=== binary size: {size} bytes (budget {MAX_BINARY_BYTES})"
    );
    if size > MAX_BINARY_BYTES {
        return Err(format!(
            "binary is {size} bytes, over the {MAX_BINARY_BYTES} budget"
        ));
    }
    println!(
        "
all checks passed in {:.0} s{}",
        started.elapsed().as_secs_f64(),
        if has_deny {
            ""
        } else {
            " (cargo-deny skipped)"
        }
    );
    Ok(())
}

/// Phase-3 design §3 rule 2: the crates that call the OS are written on one OS and must build
/// for the others. Checks them with clippy for Linux and macOS (and Windows when run
/// elsewhere); fails with the `rustup` command when a target's standard library is missing.
fn os_edge_check(cargo: &str, root: &Path) -> Result<()> {
    let targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    ];
    let installed = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("os-edge check: rustup: {e}"))?;
    let installed = String::from_utf8_lossy(&installed.stdout);
    for t in targets {
        if !installed.lines().any(|l| l.trim() == t) {
            return Err(format!(
                "os-edge check: target {t} is not installed; run `rustup target add {t}`"
            ));
        }
        println!(
            "
=== OS-edge crates for {t}"
        );
        let status = Command::new(cargo)
            .args([
                "clippy",
                "-p",
                "resincore-platform",
                "-p",
                "resincore-sandbox",
                "-p",
                "resincore-ipc",
                "--target",
                t,
                "--",
                "-D",
                "warnings",
            ])
            .current_dir(root)
            .status()
            .map_err(|e| format!("os-edge check {t}: {e}"))?;
        if !status.success() {
            return Err(format!("os-edge check for {t} failed ({status})"));
        }
    }
    Ok(())
}

/// `resincore-testutil` (and its unsafe allocator) must never reach the shipped binary.
fn shell_deps_clean(cargo: &str, root: &Path) -> Result<()> {
    let out = Command::new(cargo)
        .args([
            "tree",
            "-p",
            "resincore-shell",
            "-e",
            "normal",
            "--prefix",
            "none",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cargo tree: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo tree failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let tree = String::from_utf8_lossy(&out.stdout);
    if tree
        .lines()
        .any(|l| l.starts_with("resincore-testutil") || l.starts_with("resincore-bench"))
    {
        return Err("resincore-shell depends on a test-only crate".into());
    }
    println!("ok");
    Ok(())
}

fn keygen(args: &[String]) -> Result<()> {
    let out = PathBuf::from(req(args, "--out")?);
    if out.exists() {
        return Err(format!(
            "{} already exists; refusing to overwrite a key",
            out.display()
        ));
    }
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|e| e.to_string())?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|e| e.to_string())?;
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(&out, base64_encode(pkcs8.as_ref())).map_err(|e| e.to_string())?;
    println!(
        "private key written to {} (keep it secret; never commit it)",
        out.display()
    );
    println!("public key: {}", base64_encode(pair.public_key().as_ref()));
    Ok(())
}

fn make_manifest(args: &[String]) -> Result<()> {
    let version = req(args, "--version")?;
    let version = version.strip_prefix('v').unwrap_or(version);
    if Version::parse(version).is_none() {
        return Err(format!("{version} is not SemVer"));
    }
    let channel = req(args, "--channel")?;
    if !matches!(channel, "stable" | "beta") {
        return Err("channel must be stable or beta".into());
    }
    let dist = Path::new(req(args, "--dist")?);
    let out = Path::new(req(args, "--out")?);
    let mut assets = BTreeMap::new();
    for entry in fs::read_dir(dist).map_err(|e| format!("{}: {e}", dist.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let Some(target) = name.strip_prefix(manifest::BINARY_PREFIX) else {
            continue;
        };
        let target = target.strip_suffix(".exe").unwrap_or(target);
        if target.starts_with("update") || !path.is_file() {
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        assets.insert(
            target.to_owned(),
            AssetEntry {
                name: name.clone(),
                size: bytes.len() as u64,
                sha256: manifest::sha256_hex(&bytes),
            },
        );
        println!("  {target}: {name} ({} bytes)", bytes.len());
    }
    if assets.is_empty() {
        return Err(format!(
            "no resincore-<target> binaries in {}",
            dist.display()
        ));
    }
    let m = Manifest {
        schema: SCHEMA,
        version: version.to_owned(),
        channel: channel.to_owned(),
        published_at: rfc3339_now(),
        assets,
    };
    let json = serde_json::to_vec_pretty(&m).map_err(|e| e.to_string())?;
    fs::write(out, json).map_err(|e| e.to_string())?;
    println!("wrote {}", out.display());
    Ok(())
}

fn sig_path(manifest: &Path) -> PathBuf {
    let mut s = manifest.as_os_str().to_owned();
    s.push(".sig");
    PathBuf::from(s)
}

/// Load the signing key from the environment variable named by `--key-env`.
fn load_key(args: &[String]) -> Result<Ed25519KeyPair> {
    let var = opt(args, "--key-env").unwrap_or("RESINCORE_UPDATE_SIGNING_KEY");
    let key_b64 = env::var(var).map_err(|_| format!("${var} is not set"))?;
    let pkcs8 = base64_decode(key_b64.trim()).ok_or("signing key is not valid base64")?;
    Ed25519KeyPair::from_pkcs8(&pkcs8)
        .or_else(|_| Ed25519KeyPair::from_pkcs8_maybe_unchecked(&pkcs8))
        .map_err(|_| "signing key is not an ed25519 PKCS#8 document".into())
}

fn pubkey(args: &[String]) -> Result<()> {
    println!("{}", base64_encode(load_key(args)?.public_key().as_ref()));
    Ok(())
}

fn sign_manifest(args: &[String]) -> Result<()> {
    let path = Path::new(req(args, "--manifest")?);
    let pair = load_key(args)?;
    let public = base64_encode(pair.public_key().as_ref());
    if !TRUSTED_KEYS.contains(&public.as_str()) {
        return Err(format!(
            "this key (public {public}) is not in crates/resincore-update/src/keys.rs; \
             clients would reject the release"
        ));
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let sig = base64_encode(pair.sign(&bytes).as_ref());
    fs::write(sig_path(path), &sig).map_err(|e| e.to_string())?;
    Manifest::verify_and_parse(&bytes, sig.as_bytes(), TRUSTED_KEYS).map_err(|e| e.to_string())?;
    println!("signed {} -> {}", path.display(), sig_path(path).display());
    Ok(())
}

fn verify_manifest(args: &[String]) -> Result<()> {
    let path = Path::new(req(args, "--manifest")?);
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let sig = fs::read(sig_path(path)).map_err(|e| e.to_string())?;
    let m = Manifest::verify_and_parse(&bytes, &sig, TRUSTED_KEYS).map_err(|e| e.to_string())?;
    println!(
        "OK: version {} ({}), {} target(s)",
        m.version,
        m.channel,
        m.assets.len()
    );
    Ok(())
}

fn bench_startup(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a == "--first-frame") {
        return bench_first_frame(args);
    }
    let bin = req(args, "--bin")?;
    let runs: usize = opt(args, "--runs")
        .unwrap_or("30")
        .parse()
        .map_err(|_| "bad --runs")?;
    let max_ms: f64 = opt(args, "--max-ms")
        .unwrap_or("300")
        .parse()
        .map_err(|_| "bad --max-ms")?;
    let extra: Vec<&String> = match args.iter().position(|a| a == "--") {
        Some(i) => args[i + 1..].iter().collect(),
        None => Vec::new(),
    };
    let mut times: Vec<Duration> = Vec::with_capacity(runs);
    for i in 0..=runs {
        let start = Instant::now();
        let status = Command::new(bin)
            .args(&extra)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("{bin}: {e}"))?;
        let elapsed = start.elapsed();
        if !status.success() {
            return Err(format!("{bin} exited with {status}"));
        }
        if i > 0 {
            times.push(elapsed); // run 0 warms the OS file cache
        }
    }
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let median = ms(times[times.len() / 2]);
    let p95 = ms(times[(times.len() * 95 / 100).min(times.len() - 1)]);
    println!(
        "startup: median {median:.1} ms, p95 {p95:.1} ms, min {:.1} ms over {runs} runs (budget {max_ms} ms)",
        ms(times[0])
    );
    if median > max_ms {
        return Err(format!(
            "median startup {median:.1} ms exceeds budget {max_ms} ms"
        ));
    }
    Ok(())
}

/// Exit code of `resincore open` when there is no display (`apps/resincore-shell/src/open.rs`).
const EXIT_NO_DISPLAY: i32 = 9;

/// `bench-startup --first-frame`: time from `main` to the first present of `resincore open`,
/// as the shell reports it (`first_frame_us <n>` on stderr). The first run after a build is
/// the cold estimate and the median of the others the warm value (design §9; the full cold
/// definition waits for R1, ADR 0012). Wall-clock: reported, never a gate here.
fn bench_first_frame(args: &[String]) -> Result<()> {
    let root = workspace_root();
    let bin = match opt(args, "--bin") {
        Some(b) => PathBuf::from(b),
        None => {
            let mut b = root.join("target/release/resincore");
            if !b.is_file() {
                b.set_extension("exe");
            }
            b
        }
    };
    let runs: usize = opt(args, "--runs")
        .unwrap_or("10")
        .parse()
        .map_err(|_| "bad --runs")?;
    let page = opt(args, "--page").map_or_else(
        || root.join("tests/data/static-10/th-news.html"),
        PathBuf::from,
    );
    if cfg!(all(unix, not(target_os = "macos")))
        && ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .all(|v| env::var_os(v).is_none_or(|x| x.is_empty()))
    {
        println!("first-frame: SKIPPED (no display: DISPLAY and WAYLAND_DISPLAY are unset)");
        return Ok(());
    }
    if !bin.is_file() {
        return Err(format!(
            "{}: not found (cargo build --release -p resincore-shell)",
            bin.display()
        ));
    }
    let mut times_ms: Vec<f64> = Vec::with_capacity(runs + 1);
    for _ in 0..=runs {
        let mut child = Command::new(&bin)
            .args(["open", "--exit-after-first-frame"])
            .arg(&page)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{}: {e}", bin.display()))?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(s) => break s,
                None if Instant::now() > deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("resincore open did not exit within 30 s".into());
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        let mut err = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            use std::io::Read as _;
            let _ = pipe.read_to_string(&mut err);
        }
        if status.code() == Some(EXIT_NO_DISPLAY) {
            println!("first-frame: SKIPPED ({})", err.trim());
            return Ok(());
        }
        if !status.success() {
            return Err(format!(
                "resincore open exited with {status}: {}",
                err.trim()
            ));
        }
        let us: f64 = err
            .lines()
            .find_map(|l| l.strip_prefix("first_frame_us "))
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| format!("no first_frame_us line in: {}", err.trim()))?;
        times_ms.push(us / 1000.0);
    }
    let cold = times_ms[0];
    let mut warm: Vec<f64> = times_ms[1..].to_vec();
    warm.sort_by(f64::total_cmp);
    let median = warm.get(warm.len() / 2).copied().unwrap_or(cold);
    println!("startup.first_frame_cold_ms {cold:.1}");
    println!("startup.first_frame_warm_ms {median:.1}");
    println!(
        "first-frame: {} at 1280x800, cold = first run, warm = median of {runs} runs (R1 targets: < 300 / < 100 ms)",
        page.display()
    );
    Ok(())
}

/// Current UTC time as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`).
fn rfc3339_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date (H. Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::civil_from_days;

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_428), (2025, 12, 6));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }
}
