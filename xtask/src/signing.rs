//! The ed25519 update-signing key: generation, loading and signing.
//!
//! Keys are PKCS#8 documents (RFC 8410 / RFC 5958). `keygen` writes version 2 (seed and
//! public key, 83 bytes), the exact format `aws-lc-rs`' `Ed25519KeyPair::generate_pkcs8`
//! wrote before 0.2.0, so the release secret keeps working; version 1 (seed only) loads too.
//! Ed25519 signing is deterministic: the same key and manifest give the same signature as
//! before (see the tests).

use ed25519_dalek::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use ed25519_dalek::{Signer, SigningKey};

use crate::Result;

/// A new key as a PKCS#8 v2 document, with its raw 32-byte public key.
pub fn generate() -> Result<(Vec<u8>, [u8; 32])> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| format!("no system randomness: {e}"))?;
    let key = SigningKey::from_bytes(&seed);
    seed.fill(0);
    let der = key
        .to_pkcs8_der()
        .map_err(|e| format!("cannot encode the key: {e}"))?;
    Ok((der.as_bytes().to_vec(), key.verifying_key().to_bytes()))
}

/// Load a PKCS#8 v1 or v2 document. A v2 document whose public key does not belong to its
/// seed is rejected.
pub fn load(pkcs8: &[u8]) -> Result<SigningKey> {
    SigningKey::from_pkcs8_der(pkcs8)
        .map_err(|_| "signing key is not an ed25519 PKCS#8 document".into())
}

/// The raw public key.
pub fn public(key: &SigningKey) -> [u8; 32] {
    key.verifying_key().to_bytes()
}

/// The 64-byte signature of `data`.
pub fn sign(key: &SigningKey, data: &[u8]) -> [u8; 64] {
    key.sign(data).to_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use resincore_update::Manifest;
    use resincore_update::encoding::{base64_decode, base64_encode};

    fn fixture(name: &str) -> Vec<u8> {
        let path = crate::workspace_root()
            .join("crates/resincore-update/tests/fixtures/aws-lc-signed")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn text(name: &str) -> String {
        String::from_utf8(fixture(name)).unwrap().trim().to_owned()
    }

    /// Keys written by the old `aws-lc-rs` keygen load, and signing the same manifest gives
    /// the byte-identical signature the old `sign-manifest` produced.
    #[test]
    fn old_keys_sign_exactly_as_before() {
        let manifest = fixture("manifest.json");
        for (key, public_b64, sig) in [
            ("key-v2.pkcs8.b64", "key-v2.pub.b64", "manifest.json.sig"),
            ("key-v1.pkcs8.b64", "key-v1.pub.b64", "manifest.json.v1.sig"),
        ] {
            let key = load(&base64_decode(&text(key)).unwrap()).unwrap();
            assert_eq!(base64_encode(&public(&key)), text(public_b64));
            assert_eq!(base64_encode(&sign(&key, &manifest)), text(sig));
        }
    }

    /// `keygen` writes the same 83-byte PKCS#8 v2 layout as `aws-lc-rs` did.
    #[test]
    fn keygen_format_matches_the_old_one() {
        let old = base64_decode(&text("key-v2.pkcs8.b64")).unwrap();
        let key = load(&old).unwrap();
        assert_eq!(key.to_pkcs8_der().unwrap().as_bytes(), &old[..]);

        let (der, public_raw) = generate().unwrap();
        assert_eq!(der.len(), 83);
        assert_eq!(der[..16], old[..16], "same header");
        assert_eq!(der[48..51], old[48..51], "same public key tag");
        assert_eq!(der[51..], public_raw);
        let loaded = load(&der).unwrap();
        assert_eq!(public(&loaded), public_raw);
        // A new key signs manifests the updater accepts.
        let manifest = fixture("manifest.json");
        let sig = base64_encode(&sign(&loaded, &manifest));
        let pubkey = base64_encode(&public_raw);
        assert!(Manifest::verify_and_parse(&manifest, sig.as_bytes(), &[&pubkey]).is_ok());
    }

    #[test]
    fn inconsistent_or_garbage_keys_are_rejected() {
        let mut v2 = base64_decode(&text("key-v2.pkcs8.b64")).unwrap();
        let last = v2.len() - 1;
        v2[last] ^= 1; // public key no longer matches the seed
        assert!(load(&v2).is_err());
        assert!(load(b"not a key").is_err());
        assert!(load(&[]).is_err());
    }
}
