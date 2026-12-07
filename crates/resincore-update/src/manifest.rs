//! The signed update manifest (`resincore-update.json`) and its verification.

use std::collections::BTreeMap;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, encoding};

/// Manifest schema version understood by this client.
pub const SCHEMA: u32 = 1;

/// File name of the manifest asset in a release.
pub const MANIFEST_NAME: &str = "resincore-update.json";
/// File name of the detached signature asset in a release.
pub const SIGNATURE_NAME: &str = "resincore-update.json.sig";
/// Manifest name used before the product was renamed to ResinCore Browser.
///
/// Builds up to 0.1.0 look only for this name, so every release also publishes the same
/// signed manifest under it; this client falls back to it for releases that predate the rename.
pub const LEGACY_MANIFEST_NAME: &str = "patina-update.json";
/// Signature name that pairs with [`LEGACY_MANIFEST_NAME`].
pub const LEGACY_SIGNATURE_NAME: &str = "patina-update.json.sig";

/// Prefix of the per-target binary assets: `resincore-<target>[.exe]`.
pub const BINARY_PREFIX: &str = "resincore-";

/// The update manifest published with every release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Schema version; must equal [`SCHEMA`].
    pub schema: u32,
    /// Release version (SemVer, no leading `v`).
    pub version: String,
    /// `stable` or `beta`.
    pub channel: String,
    /// RFC 3339 publication time.
    pub published_at: String,
    /// Binaries keyed by Rust target triple.
    pub assets: BTreeMap<String, AssetEntry>,
}

/// One downloadable binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetEntry {
    /// Release asset file name.
    pub name: String,
    /// Exact size in bytes.
    pub size: u64,
    /// Lowercase hex SHA-256 of the file.
    pub sha256: String,
}

impl Manifest {
    /// Verify `signature_b64` over the exact `manifest_bytes` against any of
    /// `trusted_keys` (base64 raw 32-byte ed25519 public keys), then parse.
    ///
    /// Nothing in the manifest is looked at before the signature checks out.
    pub fn verify_and_parse(
        manifest_bytes: &[u8],
        signature_b64: &[u8],
        trusted_keys: &[&str],
    ) -> Result<Manifest, Error> {
        let sig_text = std::str::from_utf8(signature_b64).map_err(|_| Error::BadSignature)?;
        let signature = encoding::base64_decode(sig_text.trim()).ok_or(Error::BadSignature)?;
        if signature.len() != 64 {
            return Err(Error::BadSignature);
        }
        let signature = Signature::from_slice(&signature).map_err(|_| Error::BadSignature)?;
        // RFC 8032 verification (cofactorless, canonical `S` required): the same check the
        // `aws-lc-rs` verifier made before 0.2.0, so old and new builds agree on every
        // signature (tests/signature_compat.rs).
        let verified = trusted_keys.iter().any(|key| {
            encoding::base64_decode(key)
                .and_then(|k| <[u8; 32]>::try_from(k).ok())
                .and_then(|k| VerifyingKey::from_bytes(&k).ok())
                .is_some_and(|k| k.verify(manifest_bytes, &signature).is_ok())
        });
        if !verified {
            return Err(Error::BadSignature);
        }
        let manifest: Manifest = serde_json::from_slice(manifest_bytes)
            .map_err(|e| Error::BadManifest(e.to_string()))?;
        if manifest.schema != SCHEMA {
            return Err(Error::BadManifest(format!(
                "unsupported schema {}",
                manifest.schema
            )));
        }
        if crate::Version::parse(&manifest.version).is_none() {
            return Err(Error::BadManifest("version is not SemVer".into()));
        }
        for (target, entry) in &manifest.assets {
            let hex_ok = entry.sha256.len() == 64
                && entry
                    .sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            let name_ok = !entry.name.is_empty()
                && entry
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
            if !hex_ok || !name_ok {
                return Err(Error::BadManifest(format!(
                    "invalid asset entry for {target}"
                )));
            }
        }
        Ok(manifest)
    }
}

/// Lowercase hex SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    encoding::hex_encode(&Sha256::digest(data))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use std::sync::atomic::{AtomicU64, Ordering};

    pub(crate) struct TestKey {
        pub pair: SigningKey,
        pub public_b64: String,
    }

    impl TestKey {
        /// A fresh test key (distinct seeds, no randomness needed).
        pub fn new() -> TestKey {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let seed: [u8; 32] = Sha256::digest(n.to_le_bytes()).into();
            let pair = SigningKey::from_bytes(&seed);
            let public_b64 = encoding::base64_encode(pair.verifying_key().as_bytes());
            TestKey { pair, public_b64 }
        }
        pub fn sign(&self, data: &[u8]) -> Vec<u8> {
            encoding::base64_encode(&self.pair.sign(data).to_bytes()).into_bytes()
        }
    }

    pub(crate) fn manifest_json(version: &str, channel: &str, target: &str, bin: &[u8]) -> Vec<u8> {
        let m = Manifest {
            schema: SCHEMA,
            version: version.into(),
            channel: channel.into(),
            published_at: "2026-12-06T00:00:00Z".into(),
            assets: BTreeMap::from([(
                target.to_owned(),
                AssetEntry {
                    name: format!("{BINARY_PREFIX}{target}"),
                    size: bin.len() as u64,
                    sha256: sha256_hex(bin),
                },
            )]),
        };
        serde_json::to_vec_pretty(&m).unwrap()
    }

    #[test]
    fn accepts_valid_signature() {
        let key = TestKey::new();
        let json = manifest_json("1.2.3", "stable", "x", b"bin");
        let m = Manifest::verify_and_parse(&json, &key.sign(&json), &[&key.public_b64]).unwrap();
        assert_eq!(m.version, "1.2.3");
    }

    #[test]
    fn supports_key_rotation_list() {
        let old = TestKey::new();
        let new = TestKey::new();
        let json = manifest_json("1.2.3", "stable", "x", b"bin");
        let keys = [old.public_b64.as_str(), new.public_b64.as_str()];
        assert!(Manifest::verify_and_parse(&json, &new.sign(&json), &keys).is_ok());
    }

    #[test]
    fn rejects_tampering_and_wrong_key() {
        let key = TestKey::new();
        let other = TestKey::new();
        let json = manifest_json("1.2.3", "stable", "x", b"bin");
        let sig = key.sign(&json);
        let mut tampered = json.clone();
        let pos = tampered.iter().position(|&b| b == b'3').unwrap();
        tampered[pos] = b'9';
        let keys = [key.public_b64.as_str()];
        assert!(matches!(
            Manifest::verify_and_parse(&tampered, &sig, &keys),
            Err(Error::BadSignature)
        ));
        assert!(matches!(
            Manifest::verify_and_parse(&json, &sig, &[&other.public_b64]),
            Err(Error::BadSignature)
        ));
        assert!(matches!(
            Manifest::verify_and_parse(&json, b"!!", &keys),
            Err(Error::BadSignature)
        ));
        assert!(matches!(
            Manifest::verify_and_parse(&json, &sig, &["bad"]),
            Err(Error::BadSignature)
        ));
    }

    #[test]
    fn rejects_signed_but_invalid_content() {
        let key = TestKey::new();
        let json =
            br#"{"schema":2,"version":"1.0.0","channel":"stable","published_at":"","assets":{}}"#;
        assert!(matches!(
            Manifest::verify_and_parse(json, &key.sign(json), &[&key.public_b64]),
            Err(Error::BadManifest(_))
        ));
        let json = br#"{"schema":1,"version":"1.0.0","channel":"stable","published_at":"","assets":{"t":{"name":"../evil","size":1,"sha256":"00"}}}"#;
        assert!(matches!(
            Manifest::verify_and_parse(json, &key.sign(json), &[&key.public_b64]),
            Err(Error::BadManifest(_))
        ));
    }

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
