//! Known-answer tests for every signature verification algorithm of the HTTPS crypto
//! provider, with vectors made by OpenSSL 3.5 (`tests/data/sigs/`, keys from
//! `tests/data/pki/`): the TLS handshake matrix only reaches the hash and padding
//! combinations a server picks, these reach all of them.

use rustls::pki_types::{AlgorithmIdentifier, SignatureVerificationAlgorithm, alg_id};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/sigs/");

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DIR}{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn algorithm(
    key: AlgorithmIdentifier,
    sig: AlgorithmIdentifier,
) -> &'static dyn SignatureVerificationAlgorithm {
    let p = resincore_net::crypto_provider();
    *p.signature_verification_algorithms
        .all
        .iter()
        .find(|a| a.public_key_alg_id() == key && a.signature_alg_id() == sig)
        .unwrap_or_else(|| panic!("no algorithm for {key:?} / {sig:?}"))
}

/// RFC 4055 allows the PKCS#1 signature algorithms without their NULL parameters.
fn absent_params(oid_last: u8) -> AlgorithmIdentifier {
    let bytes: &'static [u8] = Box::leak(Box::new([
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, oid_last,
    ]));
    AlgorithmIdentifier::from_slice(bytes)
}

fn vectors() -> Vec<(
    &'static str,
    &'static str,
    AlgorithmIdentifier,
    AlgorithmIdentifier,
)> {
    vec![
        (
            "p256.pub.bin",
            "p256-sha256.sig",
            alg_id::ECDSA_P256,
            alg_id::ECDSA_SHA256,
        ),
        (
            "p256.pub.bin",
            "p256-sha384.sig",
            alg_id::ECDSA_P256,
            alg_id::ECDSA_SHA384,
        ),
        (
            "p256.pub.bin",
            "p256-sha512.sig",
            alg_id::ECDSA_P256,
            alg_id::ECDSA_SHA512,
        ),
        (
            "p384.pub.bin",
            "p384-sha256.sig",
            alg_id::ECDSA_P384,
            alg_id::ECDSA_SHA256,
        ),
        (
            "p384.pub.bin",
            "p384-sha384.sig",
            alg_id::ECDSA_P384,
            alg_id::ECDSA_SHA384,
        ),
        (
            "p384.pub.bin",
            "p384-sha512.sig",
            alg_id::ECDSA_P384,
            alg_id::ECDSA_SHA512,
        ),
        (
            "ed25519.pub.bin",
            "ed25519.sig",
            alg_id::ED25519,
            alg_id::ED25519,
        ),
        (
            "rsa2048.pub.der",
            "rsa-pkcs1-sha256.sig",
            alg_id::RSA_ENCRYPTION,
            alg_id::RSA_PKCS1_SHA256,
        ),
        (
            "rsa2048.pub.der",
            "rsa-pkcs1-sha384.sig",
            alg_id::RSA_ENCRYPTION,
            alg_id::RSA_PKCS1_SHA384,
        ),
        (
            "rsa2048.pub.der",
            "rsa-pkcs1-sha512.sig",
            alg_id::RSA_ENCRYPTION,
            alg_id::RSA_PKCS1_SHA512,
        ),
        (
            "rsa2048.pub.der",
            "rsa-pkcs1-sha256.sig",
            alg_id::RSA_ENCRYPTION,
            absent_params(0x0b),
        ),
        (
            "rsa2048.pub.der",
            "rsa-pkcs1-sha384.sig",
            alg_id::RSA_ENCRYPTION,
            absent_params(0x0c),
        ),
        (
            "rsa2048.pub.der",
            "rsa-pkcs1-sha512.sig",
            alg_id::RSA_ENCRYPTION,
            absent_params(0x0d),
        ),
        (
            "rsa2048.pub.der",
            "rsa-pss-sha256.sig",
            alg_id::RSA_ENCRYPTION,
            alg_id::RSA_PSS_SHA256,
        ),
        (
            "rsa2048.pub.der",
            "rsa-pss-sha384.sig",
            alg_id::RSA_ENCRYPTION,
            alg_id::RSA_PSS_SHA384,
        ),
        (
            "rsa2048.pub.der",
            "rsa-pss-sha512.sig",
            alg_id::RSA_ENCRYPTION,
            alg_id::RSA_PSS_SHA512,
        ),
    ]
}

#[test]
fn every_algorithm_verifies_its_vector() {
    let msg = read("msg.bin");
    for (key, sig, key_alg, sig_alg) in vectors() {
        let alg = algorithm(key_alg, sig_alg);
        assert!(
            alg.verify_signature(&read(key), &msg, &read(sig)).is_ok(),
            "{sig} with {key}"
        );
    }
}

#[test]
fn altered_message_signature_or_key_is_rejected() {
    let msg = read("msg.bin");
    for (key, sig, key_alg, sig_alg) in vectors() {
        let alg = algorithm(key_alg, sig_alg);
        let (key, sig) = (read(key), read(sig));
        let mut m = msg.clone();
        m[0] ^= 1;
        assert!(
            alg.verify_signature(&key, &m, &sig).is_err(),
            "{sig_alg:?} message"
        );
        let mut s = sig.clone();
        let last = s.len() - 1;
        s[last] ^= 1;
        assert!(
            alg.verify_signature(&key, &msg, &s).is_err(),
            "{sig_alg:?} signature"
        );
        assert!(alg.verify_signature(&key, &msg, &[]).is_err());
        assert!(
            alg.verify_signature(&key[..key.len() - 1], &msg, &sig)
                .is_err()
        );
        assert!(alg.verify_signature(&[], &msg, &sig).is_err());
    }
}

#[test]
fn wrong_hash_or_padding_is_rejected() {
    let msg = read("msg.bin");
    let rsa = read("rsa2048.pub.der");
    let pss = algorithm(alg_id::RSA_ENCRYPTION, alg_id::RSA_PSS_SHA256);
    assert!(
        pss.verify_signature(&rsa, &msg, &read("rsa-pkcs1-sha256.sig"))
            .is_err()
    );
    let pkcs1 = algorithm(alg_id::RSA_ENCRYPTION, alg_id::RSA_PKCS1_SHA384);
    assert!(
        pkcs1
            .verify_signature(&rsa, &msg, &read("rsa-pkcs1-sha256.sig"))
            .is_err()
    );
    let p256 = algorithm(alg_id::ECDSA_P256, alg_id::ECDSA_SHA384);
    assert!(
        p256.verify_signature(&read("p256.pub.bin"), &msg, &read("p256-sha256.sig"))
            .is_err()
    );
}

#[test]
fn rsa_keys_below_2048_bits_are_rejected() {
    let alg = algorithm(alg_id::RSA_ENCRYPTION, alg_id::RSA_PKCS1_SHA256);
    assert!(
        alg.verify_signature(
            &read("rsa1024.pub.der"),
            &read("msg.bin"),
            &read("rsa1024-pkcs1-sha256.sig")
        )
        .is_err()
    );
}

#[test]
fn compressed_ec_keys_are_accepted_and_bad_prefixes_rejected() {
    let msg = read("msg.bin");
    let alg = algorithm(alg_id::ECDSA_P256, alg_id::ECDSA_SHA256);
    let full = read("p256.pub.bin");
    let mut compressed = vec![if full[64] & 1 == 1 { 0x03 } else { 0x02 }];
    compressed.extend_from_slice(&full[1..33]);
    assert!(
        alg.verify_signature(&compressed, &msg, &read("p256-sha256.sig"))
            .is_ok()
    );
    let mut hybrid = full.clone();
    hybrid[0] = 0x06;
    assert!(
        alg.verify_signature(&hybrid, &msg, &read("p256-sha256.sig"))
            .is_err()
    );
}
