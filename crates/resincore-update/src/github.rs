//! The subset of the GitHub Releases REST API the updater needs.

use serde::Deserialize;

use crate::{Channel, Error};

/// A GitHub release (only the fields we read).
#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    /// Git tag, e.g. `v0.2.0`.
    pub tag_name: String,
    /// Human-readable title.
    #[serde(default)]
    pub name: Option<String>,
    /// Release notes (Markdown).
    #[serde(default)]
    pub body: Option<String>,
    /// Web page of the release.
    pub html_url: String,
    /// Whether this is a draft (never offered).
    #[serde(default)]
    pub draft: bool,
    /// Whether this is a pre-release (offered on the beta channel only).
    #[serde(default)]
    pub prerelease: bool,
    /// Uploaded files.
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

/// A file attached to a release.
#[derive(Clone, Debug, Deserialize)]
pub struct ReleaseAsset {
    /// File name.
    pub name: String,
    /// Size in bytes as reported by GitHub (informational; the signed manifest is authoritative).
    pub size: u64,
    /// Public download URL (redirects to GitHub's asset CDN).
    pub browser_download_url: String,
}

impl Release {
    /// Find an asset by exact name.
    pub fn asset(&self, name: &str) -> Option<&ReleaseAsset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

/// API URL that lists candidate releases for `channel`.
pub fn releases_url(api_base: &str, repo: &str, channel: Channel) -> String {
    match channel {
        Channel::Stable => format!("{api_base}/repos/{repo}/releases/latest"),
        Channel::Beta => format!("{api_base}/repos/{repo}/releases?per_page=10"),
    }
}

/// Parse an API response body into the newest eligible release for `channel`.
pub fn pick_release(body: &[u8], channel: Channel) -> Result<Option<Release>, Error> {
    let bad = |e: serde_json::Error| Error::BadApiResponse(e.to_string());
    let candidates: Vec<Release> = match channel {
        Channel::Stable => vec![serde_json::from_slice(body).map_err(bad)?],
        Channel::Beta => serde_json::from_slice(body).map_err(bad)?,
    };
    let mut best: Option<(crate::Version, Release)> = None;
    for r in candidates {
        if r.draft || (r.prerelease && channel == Channel::Stable) {
            continue;
        }
        let Some(v) = crate::Version::parse(&r.tag_name) else {
            continue;
        };
        if best.as_ref().is_none_or(|(bv, _)| v > *bv) {
            best = Some((v, r));
        }
    }
    Ok(best.map(|(_, r)| r))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"[
      {"tag_name":"v0.3.0-beta.1","html_url":"h","prerelease":true,"assets":[]},
      {"tag_name":"v0.2.0","html_url":"h","assets":[{"name":"a","size":1,"browser_download_url":"u","extra":1}]},
      {"tag_name":"v9.0.0","html_url":"h","draft":true},
      {"tag_name":"not-a-version","html_url":"h"}
    ]"#;

    #[test]
    fn beta_picks_newest_including_prerelease() {
        let r = pick_release(LIST.as_bytes(), Channel::Beta)
            .unwrap()
            .unwrap();
        assert_eq!(r.tag_name, "v0.3.0-beta.1");
    }

    #[test]
    fn stable_parses_single_object_and_ignores_unknown_fields() {
        let one = r#"{"tag_name":"v0.2.0","html_url":"h","assets":[],"author":{"login":"x"}}"#;
        let r = pick_release(one.as_bytes(), Channel::Stable)
            .unwrap()
            .unwrap();
        assert_eq!(r.tag_name, "v0.2.0");
        let pre = r#"{"tag_name":"v0.3.0","html_url":"h","prerelease":true}"#;
        assert!(
            pick_release(pre.as_bytes(), Channel::Stable)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(pick_release(b"<html>", Channel::Stable).is_err());
    }
}
