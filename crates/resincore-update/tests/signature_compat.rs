//! Byte-compatibility of update signatures across crypto back ends.
//!
//! `tests/fixtures/aws-lc-signed/` was produced with `aws-lc-rs` 1.19.0, the crypto library
//! the updater and `cargo xtask keygen` / `sign-manifest` used up to 0.2.0-beta.1:
//!
//! - `key-v2.pkcs8.b64`: a key from `Ed25519KeyPair::generate_pkcs8` (PKCS#8 v2 with the
//!   public key, the format `cargo xtask keygen` writes and the CI secret holds);
//! - `key-v1.pkcs8.b64`: a key from `generate_pkcs8v1` (seed only), which `sign-manifest`
//!   also accepted through `from_pkcs8_maybe_unchecked`;
//! - `manifest.json.sig` / `manifest.json.v1.sig`: `Ed25519KeyPair::sign` over the exact
//!   bytes of `manifest.json` with each key;
//! - `manifest.json.sha256`: `digest::digest(&SHA256, manifest.json)`.
//!
//! The keys are throwaway test keys and are not trusted by any build.

use resincore_update::{Error, Manifest, encoding, keys::TRUSTED_KEYS, manifest};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/aws-lc-signed/");

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DIR}{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn text(name: &str) -> String {
    String::from_utf8(fixture(name)).unwrap().trim().to_owned()
}

#[test]
fn manifest_signed_by_the_old_code_path_verifies() {
    let json = fixture("manifest.json");
    for (sig, key) in [
        ("manifest.json.sig", "key-v2.pub.b64"),
        ("manifest.json.v1.sig", "key-v1.pub.b64"),
    ] {
        let key = text(key);
        let m = Manifest::verify_and_parse(&json, &fixture(sig), &[&key])
            .unwrap_or_else(|e| panic!("{sig}: {e}"));
        assert_eq!(m.version, "0.2.0-beta.1");
        // A key rotation list with the signing key second still verifies.
        let list = [TRUSTED_KEYS[0], key.as_str()];
        assert!(Manifest::verify_and_parse(&json, &fixture(sig), &list).is_ok());
    }
}

#[test]
fn old_signature_is_rejected_for_other_bytes_or_keys() {
    let json = fixture("manifest.json");
    let sig = fixture("manifest.json.sig");
    let mut tampered = json.clone();
    let pos = tampered.iter().position(|&b| b == b'3').unwrap();
    tampered[pos] = b'4';
    assert!(matches!(
        Manifest::verify_and_parse(&tampered, &sig, &[&text("key-v2.pub.b64")]),
        Err(Error::BadSignature)
    ));
    assert!(matches!(
        Manifest::verify_and_parse(&json, &sig, &[&text("key-v1.pub.b64")]),
        Err(Error::BadSignature)
    ));
    assert!(matches!(
        Manifest::verify_and_parse(&json, &sig, TRUSTED_KEYS),
        Err(Error::BadSignature)
    ));
}

#[test]
fn sha256_matches_the_old_digest() {
    assert_eq!(
        manifest::sha256_hex(&fixture("manifest.json")),
        text("manifest.json.sha256")
    );
    // FIPS 180-2 test vectors.
    assert_eq!(
        manifest::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        manifest::sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn trusted_keys_are_32_byte_ed25519_keys() {
    assert!(!TRUSTED_KEYS.is_empty());
    for key in TRUSTED_KEYS {
        let raw = encoding::base64_decode(key).unwrap_or_else(|| panic!("{key}: not base64"));
        assert_eq!(raw.len(), 32, "{key}");
        let raw: [u8; 32] = raw.try_into().unwrap();
        assert!(
            ed25519_dalek::VerifyingKey::from_bytes(&raw).is_ok(),
            "{key}: not a valid ed25519 point"
        );
    }
}
