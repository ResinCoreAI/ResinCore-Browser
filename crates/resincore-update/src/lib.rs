//! Signed self-update for the ResinCore browser, delivered via GitHub Releases.
//!
//! # Trust model
//!
//! GitHub (and the network) is treated as untrusted transport. A release is
//! installed only if:
//!
//! 1. its `resincore-update.json` manifest carries a valid ed25519 signature from
//!    a key compiled into this binary ([`keys::TRUSTED_KEYS`]);
//! 2. the manifest version equals the release tag and is strictly newer than
//!    the running version (no downgrades, no replay of old manifests);
//! 3. the manifest lists a binary for the running target, and the downloaded
//!    bytes match its exact size and SHA-256.
//!
//! All requests are HTTPS-only and restricted to [`ALLOWED_HOSTS`], with
//! response size caps. Nothing is installed without an explicit call to
//! [`Updater::install`] (the UI asks the user first).
//!
//! See `docs/design/auto-update.md`.

pub mod encoding;
pub mod github;
pub mod install;
pub mod keys;
pub mod manifest;
pub mod state;
mod version;

use std::fmt;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

pub use github::Release;
pub use manifest::{AssetEntry, Manifest};
pub use state::UpdateState;
pub use version::Version;

/// The GitHub repository releases are published to.
pub const REPOSITORY: &str = "ResinCoreAI/ResinCore-Browser";
/// GitHub REST API base URL.
pub const API_BASE: &str = "https://api.github.com";
/// The only hosts the updater will talk to (including redirect targets).
pub const ALLOWED_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// The Rust target triple this binary was built for.
pub const TARGET: &str = env!("RESINCORE_TARGET");
/// The version of the running binary.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Default minimum time between automatic checks.
pub const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

const MAX_API_BYTES: usize = 2 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_BINARY_BYTES: u64 = 512 * 1024 * 1024;

/// Release channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Full releases only.
    Stable,
    /// Full releases and pre-releases.
    Beta,
}

impl Channel {
    /// Parse `stable` / `beta`.
    pub fn parse(s: &str) -> Option<Channel> {
        match s {
            "stable" => Some(Channel::Stable),
            "beta" => Some(Channel::Beta),
            _ => None,
        }
    }

    /// The channel name used in manifests.
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        }
    }
}

/// Updater errors.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// Network failure.
    Net(resincore_net::Error),
    /// Non-success HTTP status.
    Http(u16),
    /// The GitHub API response could not be understood.
    BadApiResponse(String),
    /// A required release asset is missing.
    MissingAsset(String),
    /// The manifest signature is missing, malformed or not from a trusted key.
    BadSignature,
    /// The (signed) manifest is invalid.
    BadManifest(String),
    /// The manifest version does not match the release tag.
    VersionMismatch {
        /// The release tag.
        tag: String,
        /// The manifest's version.
        manifest: String,
    },
    /// The release has no binary for this platform.
    NoAssetForTarget(String),
    /// Downloaded size differs from the manifest.
    SizeMismatch,
    /// Downloaded SHA-256 differs from the manifest.
    ChecksumMismatch,
    /// This build has no trusted update keys.
    NoTrustedKeys,
    /// Filesystem error while installing.
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Net(e) => write!(f, "network: {e}"),
            Error::Http(403 | 429) => f.write_str("GitHub rate limit reached; try again later"),
            Error::Http(s) => write!(f, "server answered HTTP {s}"),
            Error::BadApiResponse(e) => write!(f, "unexpected GitHub API response: {e}"),
            Error::MissingAsset(n) => write!(f, "release is missing {n}"),
            Error::BadSignature => f.write_str("update manifest signature is invalid"),
            Error::BadManifest(e) => write!(f, "invalid update manifest: {e}"),
            Error::VersionMismatch { tag, manifest } => {
                write!(
                    f,
                    "manifest version {manifest} does not match release tag {tag}"
                )
            }
            Error::NoAssetForTarget(t) => write!(f, "no build for this platform ({t})"),
            Error::SizeMismatch => f.write_str("downloaded file has the wrong size"),
            Error::ChecksumMismatch => f.write_str("downloaded file failed its SHA-256 check"),
            Error::NoTrustedKeys => f.write_str("this build has no update signing keys"),
            Error::Io(e) => write!(f, "file error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// How the updater fetches bytes. Production uses [`NetFetch`]; tests use a stub.
pub trait Fetch: Send + Sync {
    /// GET `url` and return the body, failing on non-2xx or more than `max_bytes`.
    fn get(&self, url: &str, max_bytes: usize, accept: &str) -> Result<Vec<u8>, Error>;
}

/// The updater's HTTP client: HTTPS only, [`ALLOWED_HOSTS`] only, and no
/// content codings (`Accept-Encoding: identity`, bodies never decoded), so
/// the update path does not run the decompressor at all.
fn net_client(max_bytes: usize) -> resincore_net::Client {
    let limits = resincore_net::Limits {
        max_body_bytes: max_bytes,
        ..Default::default()
    };
    resincore_net::Client::new()
        .https_only(true)
        .allowed_hosts(ALLOWED_HOSTS.iter().copied())
        .accept_compressed(false)
        .limits(limits)
        .timeout(Duration::from_secs(60))
}

/// [`Fetch`] over `resincore-net`: HTTPS only, [`ALLOWED_HOSTS`] only.
#[derive(Debug, Default)]
pub struct NetFetch;

impl Fetch for NetFetch {
    fn get(&self, url: &str, max_bytes: usize, accept: &str) -> Result<Vec<u8>, Error> {
        let client = net_client(max_bytes);
        let url = resincore_url::Url::parse(url)
            .map_err(|e| Error::Net(resincore_net::Error::InvalidUrl(e)))?;
        let request = resincore_net::Request::get(url)
            .header("Accept", accept)
            .and_then(|r| r.header("X-GitHub-Api-Version", "2022-11-28"))
            .map_err(Error::Net)?;
        let response = client.send(request).map_err(Error::Net)?;
        if !response.is_success() {
            return Err(Error::Http(response.status));
        }
        Ok(response.body)
    }
}

/// An available, verified update.
#[derive(Clone, Debug)]
pub struct Update {
    /// The new version.
    pub version: Version,
    /// The GitHub release it comes from.
    pub release: Release,
    /// The verified manifest.
    pub manifest: Manifest,
    /// The manifest entry for this platform.
    pub asset: AssetEntry,
    download_url: String,
}

/// Checks for, downloads and installs updates.
pub struct Updater {
    repo: String,
    api_base: String,
    channel: Channel,
    current: Version,
    target: String,
    keys: Vec<String>,
    fetch: Box<dyn Fetch>,
}

impl fmt::Debug for Updater {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Updater")
            .field("repo", &self.repo)
            .field("channel", &self.channel)
            .field("current", &self.current)
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl Updater {
    /// An updater for this binary on `channel`, with the compiled-in keys.
    pub fn new(channel: Channel) -> Updater {
        Updater {
            repo: REPOSITORY.to_owned(),
            api_base: API_BASE.to_owned(),
            channel,
            current: Version::parse(CURRENT_VERSION).expect("crate version is SemVer"),
            target: TARGET.to_owned(),
            keys: keys::TRUSTED_KEYS.iter().map(|k| (*k).to_owned()).collect(),
            fetch: Box::new(NetFetch),
        }
    }

    /// Replace the transport (for tests or alternative mirrors).
    pub fn with_fetch(mut self, fetch: impl Fetch + 'static) -> Self {
        self.fetch = Box::new(fetch);
        self
    }

    /// Replace the trusted keys (base64 raw ed25519 public keys).
    pub fn with_keys(mut self, keys: Vec<String>) -> Self {
        self.keys = keys;
        self
    }

    /// Pretend to be a different running version.
    pub fn with_current_version(mut self, v: Version) -> Self {
        self.current = v;
        self
    }

    /// Pretend to be a different target triple.
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = target.into();
        self
    }

    /// The running version this updater compares against.
    pub fn current_version(&self) -> &Version {
        &self.current
    }

    /// The channel.
    pub fn channel(&self) -> Channel {
        self.channel
    }

    /// Look for a newer, correctly signed release. `Ok(None)` means up to date.
    pub fn check(&self) -> Result<Option<Update>, Error> {
        if self.keys.is_empty() {
            return Err(Error::NoTrustedKeys);
        }
        let url = github::releases_url(&self.api_base, &self.repo, self.channel);
        let body = match self
            .fetch
            .get(&url, MAX_API_BYTES, "application/vnd.github+json")
        {
            // `releases/latest` answers 404 when nothing has been published yet.
            Err(Error::Http(404)) => return Ok(None),
            other => other?,
        };
        let Some(release) = github::pick_release(&body, self.channel)? else {
            return Ok(None);
        };
        let tag_version = Version::parse(&release.tag_name)
            .ok_or_else(|| Error::BadApiResponse("tag is not SemVer".into()))?;
        if tag_version <= self.current {
            return Ok(None);
        }

        let asset_url = |name: &str| {
            release
                .asset(name)
                .map(|a| a.browser_download_url.clone())
                .ok_or_else(|| Error::MissingAsset(name.to_owned()))
        };
        // Prefer the current manifest name; fall back to the pre-rename name for
        // releases published before the product became ResinCore Browser.
        let has = |m: &str, s: &str| release.asset(m).is_some() && release.asset(s).is_some();
        let (manifest_name, signature_name) =
            if has(manifest::MANIFEST_NAME, manifest::SIGNATURE_NAME) {
                (manifest::MANIFEST_NAME, manifest::SIGNATURE_NAME)
            } else if has(
                manifest::LEGACY_MANIFEST_NAME,
                manifest::LEGACY_SIGNATURE_NAME,
            ) {
                (
                    manifest::LEGACY_MANIFEST_NAME,
                    manifest::LEGACY_SIGNATURE_NAME,
                )
            } else {
                // A release whose assets are still uploading (or that predates the
                // updater) is "no update yet", not a hard error.
                return Ok(None);
            };
        let octets = "application/octet-stream";
        let manifest_bytes =
            self.fetch
                .get(&asset_url(manifest_name)?, MAX_MANIFEST_BYTES, octets)?;
        let signature = self
            .fetch
            .get(&asset_url(signature_name)?, 4 * 1024, octets)?;
        let keys: Vec<&str> = self.keys.iter().map(String::as_str).collect();
        let manifest = Manifest::verify_and_parse(&manifest_bytes, &signature, &keys)?;

        let version = Version::parse(&manifest.version)
            .ok_or_else(|| Error::BadManifest("version is not SemVer".into()))?;
        if version != tag_version {
            return Err(Error::VersionMismatch {
                tag: release.tag_name.clone(),
                manifest: manifest.version.clone(),
            });
        }
        if self.channel == Channel::Stable
            && (manifest.channel != "stable" || version.is_prerelease())
        {
            return Err(Error::BadManifest(
                "non-stable build on the stable channel".into(),
            ));
        }
        if version <= self.current {
            return Ok(None);
        }
        let asset = manifest
            .assets
            .get(&self.target)
            .cloned()
            .ok_or_else(|| Error::NoAssetForTarget(self.target.clone()))?;
        let download_url = asset_url(&asset.name)?;
        Ok(Some(Update {
            version,
            release,
            manifest,
            asset,
            download_url,
        }))
    }

    /// Download the binary for `update` and verify its size and SHA-256.
    pub fn download(&self, update: &Update) -> Result<Vec<u8>, Error> {
        if update.asset.size > MAX_BINARY_BYTES {
            return Err(Error::SizeMismatch);
        }
        let bytes = self.fetch.get(
            &update.download_url,
            update.asset.size as usize,
            "application/octet-stream",
        )?;
        if bytes.len() as u64 != update.asset.size {
            return Err(Error::SizeMismatch);
        }
        if manifest::sha256_hex(&bytes) != update.asset.sha256 {
            return Err(Error::ChecksumMismatch);
        }
        Ok(bytes)
    }

    /// Download, verify and install `update` over the executable at `exe`.
    ///
    /// Before swapping, the staged binary is run with `--version` and must
    /// report the expected version; a signed build that cannot start on this
    /// machine is never installed. The new version runs on next launch.
    pub fn install(&self, update: &Update, exe: &Path) -> Result<(), Error> {
        let expected = update.version.to_string();
        self.install_with(update, exe, |staged| smoke_test(staged, &expected))
    }

    /// [`Updater::install`] with a custom pre-swap check (used by tests).
    pub fn install_with(
        &self,
        update: &Update,
        exe: &Path,
        smoke_test: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<(), Error> {
        let bytes = self.download(update)?;
        install::replace_executable(exe, &bytes, smoke_test).map_err(Error::Io)
    }
}

/// Run `staged --version` (10 s timeout) and require `expected` in its output.
fn smoke_test(staged: &Path, expected: &str) -> std::io::Result<()> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new(staged)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("new binary did not exit within 10 s"));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut out);
    }
    if !status.success() || !out.split_whitespace().any(|w| w == expected) {
        return Err(std::io::Error::other(format!(
            "new binary failed its self-check (expected version {expected})"
        )));
    }
    Ok(())
}

/// Run a check on a background thread if one is due, recording the result
/// in the state file. Returns `None` (and spawns nothing) when not due, so
/// calling this at startup costs one small file read.
pub fn spawn_background_check(
    updater: Updater,
    state_dir: PathBuf,
    interval: Duration,
) -> Option<JoinHandle<Result<Option<Update>, Error>>> {
    let mut st = UpdateState::load(&state_dir);
    if !st.check_due(state::now_unix(), interval.as_secs()) {
        return None;
    }
    let spawned = std::thread::Builder::new()
        .name("resincore-update-check".into())
        .spawn(move || {
            let result = updater.check();
            if let Ok(found) = &result {
                st.last_check_unix = state::now_unix();
                st.available_version = found.as_ref().map(|u| u.version.to_string());
                let _ = st.save(&state_dir);
            }
            result
        });
    spawned.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::{TestKey, manifest_json};
    use std::collections::HashMap;
    use std::sync::Mutex;

    const T: &str = "test-target";

    /// The update path must keep sending `Accept-Encoding: identity` and
    /// never decode bodies. `resincore-net` maps `accepts_compressed() ==
    /// false` to exactly that (tested there against a local server).
    #[test]
    fn updater_client_requests_identity() {
        assert!(!net_client(1024).accepts_compressed());
    }

    #[derive(Default)]
    struct Stub {
        routes: HashMap<String, Vec<u8>>,
        log: Mutex<Vec<String>>,
    }

    impl Fetch for Stub {
        fn get(&self, url: &str, max: usize, _accept: &str) -> Result<Vec<u8>, Error> {
            self.log.lock().unwrap().push(url.to_owned());
            let body = self.routes.get(url).cloned().ok_or(Error::Http(404))?;
            if body.len() > max {
                return Err(Error::Net(resincore_net::Error::BodyTooLarge));
            }
            Ok(body)
        }
    }

    struct Fixture {
        key: TestKey,
        stub: Stub,
        bin: Vec<u8>,
    }

    fn release_json(tag: &str, prerelease: bool) -> String {
        let a = |n: &str| {
            format!(r#"{{"name":"{n}","size":1,"browser_download_url":"https://dl/{n}"}}"#)
        };
        format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/r","prerelease":{prerelease},"assets":[{},{},{}]}}"#,
            a("resincore-update.json"),
            a("resincore-update.json.sig"),
            a(&format!("resincore-{T}"))
        )
    }

    fn fixture(tag: &str, manifest_version: &str, channel: &str) -> Fixture {
        let key = TestKey::new();
        let bin = b"NEW-BINARY".to_vec();
        let json = manifest_json(manifest_version, channel, T, &bin);
        let mut stub = Stub::default();
        stub.routes.insert(
            format!("{API_BASE}/repos/{REPOSITORY}/releases/latest"),
            release_json(tag, false).into_bytes(),
        );
        stub.routes.insert(
            format!("{API_BASE}/repos/{REPOSITORY}/releases?per_page=10"),
            format!("[{}]", release_json(tag, true)).into_bytes(),
        );
        stub.routes.insert(
            "https://dl/resincore-update.json.sig".into(),
            key.sign(&json),
        );
        stub.routes
            .insert("https://dl/resincore-update.json".into(), json);
        stub.routes
            .insert(format!("https://dl/resincore-{T}"), bin.clone());
        Fixture { key, stub, bin }
    }

    fn updater(f: Fixture, current: &str, channel: Channel) -> (Updater, Vec<u8>) {
        let keys = vec![f.key.public_b64.clone()];
        let u = Updater::new(channel)
            .with_fetch(f.stub)
            .with_keys(keys)
            .with_target(T)
            .with_current_version(Version::parse(current).unwrap());
        (u, f.bin)
    }

    /// Releases published before the rename only carry `patina-update.json`.
    fn legacy_fixture(tag: &str, version: &str) -> Fixture {
        let mut f = fixture(tag, version, "stable");
        let routes = std::mem::take(&mut f.stub.routes);
        for (url, body) in routes {
            let url = url.replace("resincore-update.json", "patina-update.json");
            let body = if url.contains("/releases") {
                String::from_utf8(body)
                    .unwrap()
                    .replace("resincore-update.json", "patina-update.json")
                    .into_bytes()
            } else {
                body
            };
            f.stub.routes.insert(url, body);
        }
        f
    }

    #[test]
    fn falls_back_to_pre_rename_manifest_name() {
        let (u, _) = updater(legacy_fixture("v0.2.0", "0.2.0"), "0.1.0", Channel::Stable);
        let update = u.check().unwrap().expect("update via legacy manifest name");
        assert_eq!(update.version.to_string(), "0.2.0");
    }

    #[test]
    fn finds_downloads_and_installs_update() {
        let (u, bin) = updater(
            fixture("v0.2.0", "0.2.0", "stable"),
            "0.1.0",
            Channel::Stable,
        );
        let update = u.check().unwrap().expect("update available");
        assert_eq!(update.version.to_string(), "0.2.0");
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("resincore");
        std::fs::write(&exe, b"OLD").unwrap();
        u.install_with(&update, &exe, |_| Ok(())).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), bin);
        // The real smoke test refuses a "binary" that cannot run.
        std::fs::write(&exe, b"OLD").unwrap();
        assert!(matches!(u.install(&update, &exe), Err(Error::Io(_))));
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD");
    }

    #[test]
    fn up_to_date_skips_manifest_download() {
        let f = fixture("v0.1.0", "0.1.0", "stable");
        let (u, _) = updater(f, "0.1.0", Channel::Stable);
        assert!(u.check().unwrap().is_none());
    }

    #[test]
    fn no_releases_yet_is_up_to_date() {
        let (u, _) = updater(
            fixture("v0.2.0", "0.2.0", "stable"),
            "0.1.0",
            Channel::Stable,
        );
        let u = u.with_fetch(Stub::default());
        assert!(u.check().unwrap().is_none());
    }

    #[test]
    fn rejects_manifest_tag_mismatch_replay() {
        // An attacker re-attaches an old, validly signed 0.1.5 manifest to a v0.2.0 release.
        let (u, _) = updater(
            fixture("v0.2.0", "0.1.5", "stable"),
            "0.1.0",
            Channel::Stable,
        );
        assert!(matches!(u.check(), Err(Error::VersionMismatch { .. })));
    }

    #[test]
    fn rejects_untrusted_signer() {
        let (u, _) = updater(
            fixture("v0.2.0", "0.2.0", "stable"),
            "0.1.0",
            Channel::Stable,
        );
        let u = u.with_keys(vec![TestKey::new().public_b64]);
        assert!(matches!(u.check(), Err(Error::BadSignature)));
    }

    #[test]
    fn rejects_corrupted_binary() {
        let mut f = fixture("v0.2.0", "0.2.0", "stable");
        f.stub
            .routes
            .insert(format!("https://dl/resincore-{T}"), b"EVIL-BINARY".to_vec());
        let (u, _) = updater(f, "0.1.0", Channel::Stable);
        let update = u.check().unwrap().unwrap();
        // Oversized: refused by the transport's size cap before reaching us.
        assert!(matches!(
            u.download(&update),
            Err(Error::SizeMismatch | Error::Net(resincore_net::Error::BodyTooLarge))
        ));
        let mut f = fixture("v0.2.0", "0.2.0", "stable");
        f.stub
            .routes
            .insert(format!("https://dl/resincore-{T}"), b"EVIL-BINAR".to_vec());
        let (u, _) = updater(f, "0.1.0", Channel::Stable);
        let update = u.check().unwrap().unwrap();
        assert!(matches!(u.download(&update), Err(Error::ChecksumMismatch)));
    }

    #[test]
    fn missing_target_and_missing_keys() {
        let (u, _) = updater(
            fixture("v0.2.0", "0.2.0", "stable"),
            "0.1.0",
            Channel::Stable,
        );
        let u = u.with_target("other-target");
        assert!(matches!(u.check(), Err(Error::NoAssetForTarget(_))));
        let (u, _) = updater(
            fixture("v0.2.0", "0.2.0", "stable"),
            "0.1.0",
            Channel::Stable,
        );
        assert!(matches!(
            u.with_keys(vec![]).check(),
            Err(Error::NoTrustedKeys)
        ));
    }

    #[test]
    fn beta_channel_accepts_prerelease_stable_refuses_beta_manifest() {
        let (u, _) = updater(
            fixture("v0.2.0-beta.1", "0.2.0-beta.1", "beta"),
            "0.1.0",
            Channel::Beta,
        );
        assert_eq!(
            u.check().unwrap().unwrap().version.to_string(),
            "0.2.0-beta.1"
        );
        let (u, _) = updater(fixture("v0.2.0", "0.2.0", "beta"), "0.1.0", Channel::Stable);
        assert!(matches!(u.check(), Err(Error::BadManifest(_))));
    }

    #[test]
    fn background_check_respects_interval_and_records_state() {
        let dir = tempfile::tempdir().unwrap();
        let (u, _) = updater(
            fixture("v0.2.0", "0.2.0", "stable"),
            "0.1.0",
            Channel::Stable,
        );
        let handle = spawn_background_check(u, dir.path().to_owned(), DEFAULT_CHECK_INTERVAL)
            .expect("first check is due");
        assert!(handle.join().unwrap().unwrap().is_some());
        let st = UpdateState::load(dir.path());
        assert_eq!(st.available_version.as_deref(), Some("0.2.0"));
        let (u, _) = updater(
            fixture("v0.2.0", "0.2.0", "stable"),
            "0.1.0",
            Channel::Stable,
        );
        assert!(spawn_background_check(u, dir.path().to_owned(), DEFAULT_CHECK_INTERVAL).is_none());
    }
}
