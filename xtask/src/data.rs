//! External data that is locked by hash instead of vendored (phase-1 design §11.4, ADR 0015).
//!
//! - `cargo xtask fetch-data [--only <name>]`: download the files listed in
//!   `xtask/data-sources.lock` into `target/data-cache/` with ResinCore's own HTTP client,
//!   refusing any file whose SHA-256 differs from the lock.
//! - `cargo xtask verify-unicode`: run the whole `NormalizationTest.txt` from the cache
//!   against the NFC implementation in `resincore-url`.
//!
//! `fetch-data` is the only command in the repository that uses the network; `ci` never
//! calls it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::Result;
use crate::codegen::sha256_hex;

/// Lock file path relative to the workspace root.
pub const LOCK_FILE: &str = "xtask/data-sources.lock";

/// One entry of the lock file.
#[derive(Clone, Debug)]
pub struct Source {
    /// Path under `target/data-cache/`.
    pub name: String,
    /// Version of the data set (e.g. the Unicode version).
    pub version: String,
    /// Expected lowercase hex SHA-256.
    pub sha256: String,
    /// SPDX license identifier.
    pub license: String,
    /// Download URL (https only).
    pub url: String,
}

/// Parse `xtask/data-sources.lock`.
pub fn lock(root: &Path) -> Result<Vec<Source>> {
    let path = root.join(LOCK_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [name, version, sha256, license, url] = fields[..] else {
            return Err(format!("{LOCK_FILE}:{}: expected 5 fields", n + 1));
        };
        let valid_hash = sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid_hash {
            return Err(format!("{LOCK_FILE}:{}: bad sha256", n + 1));
        }
        if !url.starts_with("https://") {
            return Err(format!(
                "{LOCK_FILE}:{}: only https URLs are allowed",
                n + 1
            ));
        }
        if name.split('/').any(|part| part.is_empty() || part == "..") {
            return Err(format!("{LOCK_FILE}:{}: bad name `{name}`", n + 1));
        }
        out.push(Source {
            name: name.to_owned(),
            version: version.to_owned(),
            sha256: sha256.to_owned(),
            license: license.to_owned(),
            url: url.to_owned(),
        });
    }
    Ok(out)
}

/// The lock entry called `name`.
pub fn source(root: &Path, name: &str) -> Result<Source> {
    lock(root)?
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| format!("`{name}` is not listed in {LOCK_FILE}"))
}

/// `target/data-cache/` of this workspace.
pub fn cache_dir(root: &Path) -> PathBuf {
    root.join("target").join("data-cache")
}

/// Path of `name` inside the cache.
pub fn cache_path(root: &Path, name: &str) -> PathBuf {
    cache_dir(root).join(name)
}

/// Read `name` from the cache. `Ok(None)` when it has not been fetched; an error when the
/// cached copy does not match the lock.
pub fn read_cached(root: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let src = source(root, name)?;
    let path = cache_path(root, name);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let actual = sha256_hex(&bytes);
    if actual != src.sha256 {
        return Err(format!(
            "{}: sha256 {actual} does not match {LOCK_FILE} ({}); delete it and run `cargo xtask fetch-data`",
            path.display(),
            src.sha256
        ));
    }
    Ok(Some(bytes))
}

/// Host part of an `https://host/...` URL.
fn url_host(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    rest.split(['/', ':']).next().unwrap_or(rest)
}

/// Entry point for `cargo xtask fetch-data [--only <name>]`.
pub fn fetch(root: &Path, args: &[String]) -> Result<()> {
    let only = crate::opt(args, "--only");
    let sources: Vec<Source> = lock(root)?
        .into_iter()
        .filter(|s| only.is_none_or(|o| s.name == o || s.name.rsplit('/').next() == Some(o)))
        .collect();
    if sources.is_empty() {
        return Err(format!("no entry of {LOCK_FILE} matches"));
    }
    let mut hosts: Vec<&str> = sources.iter().map(|s| url_host(&s.url)).collect();
    hosts.sort_unstable();
    hosts.dedup();
    let client = resincore_net::Client::new()
        .https_only(true)
        .allowed_hosts(hosts.iter().copied())
        .timeout(Duration::from_secs(60));
    for src in &sources {
        if read_cached(root, &src.name).ok().flatten().is_some() {
            println!("fetch-data: {} (cached)", src.name);
            continue;
        }
        let response = client
            .get(&src.url)
            .map_err(|e| format!("{}: {e}", src.url))?;
        if !response.is_success() {
            return Err(format!("{}: HTTP {}", src.url, response.status));
        }
        let actual = sha256_hex(&response.body);
        if actual != src.sha256 {
            return Err(format!(
                "{}: sha256 {actual} does not match {LOCK_FILE} ({}); refusing the file",
                src.url, src.sha256
            ));
        }
        let path = cache_path(root, &src.name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let part = path.with_extension("part");
        std::fs::write(&part, &response.body).map_err(|e| format!("{}: {e}", part.display()))?;
        std::fs::rename(&part, &path).map_err(|e| format!("{}: {e}", path.display()))?;
        println!(
            "fetch-data: {} ({} bytes, {}, {})",
            src.name,
            response.body.len(),
            src.version,
            src.license
        );
    }
    Ok(())
}

/// Cache name of the full normalization test file.
pub const NORMALIZATION_TEST: &str = "unicode-18.0.0/ucd/NormalizationTest.txt";

/// Entry point for `cargo xtask verify-unicode`: runs the ignored test
/// `idna::nfc::tests::normalization_test_full` of `resincore-url` on the cached file.
pub fn verify_unicode(root: &Path, _args: &[String]) -> Result<()> {
    if read_cached(root, NORMALIZATION_TEST)?.is_none() {
        return Err(format!(
            "{NORMALIZATION_TEST} is not cached (run `cargo xtask fetch-data`)"
        ));
    }
    let path = cache_path(root, NORMALIZATION_TEST);
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args([
            "test",
            "-q",
            "-p",
            "resincore-url",
            "--lib",
            "--",
            "--ignored",
            "--exact",
            "--nocapture",
            "idna::nfc::tests::normalization_test_full",
        ])
        .env("RESINCORE_NORMALIZATION_TEST", &path)
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo test: {e}"))?;
    if status.success() {
        println!("verify-unicode: {NORMALIZATION_TEST} passed");
        Ok(())
    } else {
        Err(format!("verify-unicode failed ({status})"))
    }
}
