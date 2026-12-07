//! The rustls crypto provider for HTTPS, built on RustCrypto and dalek crates (ADR 0023).
//!
//! Pure Rust: no C, C++ or assembler is compiled. It is a TLS *client* provider: it offers
//! the cipher suites, key exchange groups and certificate signature algorithms the browser
//! needs and has no private-key signing (the browser sends no client certificates).
//!
//! - TLS 1.3: `TLS_AES_256_GCM_SHA384`, `TLS_AES_128_GCM_SHA256`,
//!   `TLS_CHACHA20_POLY1305_SHA256`.
//! - TLS 1.2: ECDHE with ECDSA or RSA authentication and AES-GCM or ChaCha20-Poly1305.
//! - Key exchange, in order of preference: X25519MLKEM768 (hybrid post-quantum,
//!   draft-ietf-tls-ecdhe-mlkem), secp384r1, X25519, secp256r1 (the same list and order as
//!   the `aws-lc-rs` provider used before 0.2.0).
//! - Certificate and handshake signatures: ECDSA P-256 / P-384 with SHA-256/384/512,
//!   Ed25519, RSA PKCS#1 v1.5 and RSA-PSS with SHA-256/384/512 for 2048 to 8192-bit keys.
//!
//! The record layer and handshake logic stay in rustls; this module only supplies
//! primitives through rustls' `CryptoProvider` interface.

mod aead;
mod hash;
mod kx;
mod verify;

use std::fmt;
use std::sync::Arc;

use rustls::SignatureScheme;
use rustls::crypto::tls12::PrfUsingHmac;
use rustls::crypto::tls13::HkdfUsingHmac;
use rustls::crypto::{
    CipherSuiteCommon, CryptoProvider, GetRandomFailed, KeyExchangeAlgorithm, KeyProvider,
    SecureRandom,
};
use rustls::pki_types::PrivateKeyDer;
use rustls::{CipherSuite, SupportedCipherSuite, Tls12CipherSuite, Tls13CipherSuite};

/// The provider: cipher suites, key exchange groups, signature verification, randomness.
pub(crate) fn provider() -> CryptoProvider {
    CryptoProvider {
        cipher_suites: CIPHER_SUITES.to_vec(),
        kx_groups: kx::GROUPS.to_vec(),
        signature_verification_algorithms: verify::ALGORITHMS,
        secure_random: &Rng,
        key_provider: &NoKeys,
    }
}

/// Fill `buf` from the operating system's CSPRNG.
pub(crate) fn fill_random(buf: &mut [u8]) -> Result<(), GetRandomFailed> {
    getrandom::fill(buf).map_err(|_| GetRandomFailed)
}

#[derive(Debug)]
struct Rng;

impl SecureRandom for Rng {
    fn fill(&self, buf: &mut [u8]) -> Result<(), GetRandomFailed> {
        fill_random(buf)
    }
}

/// The browser authenticates no TLS client, so no private key is ever loaded.
struct NoKeys;

impl fmt::Debug for NoKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NoKeys")
    }
}

impl KeyProvider for NoKeys {
    fn load_private_key(
        &self,
        _key_der: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn rustls::sign::SigningKey>, rustls::Error> {
        Err(rustls::Error::General(
            "private keys are not supported by this provider".into(),
        ))
    }
}

static CIPHER_SUITES: &[SupportedCipherSuite] = &[
    TLS13_AES_256_GCM_SHA384,
    TLS13_AES_128_GCM_SHA256,
    TLS13_CHACHA20_POLY1305_SHA256,
    TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
    TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
    TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
    TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
    TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
    TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
];

static HKDF_SHA256: HkdfUsingHmac<'static> = HkdfUsingHmac(&hash::HMAC_SHA256);
static HKDF_SHA384: HkdfUsingHmac<'static> = HkdfUsingHmac(&hash::HMAC_SHA384);
static PRF_SHA256: PrfUsingHmac<'static> = PrfUsingHmac(&hash::HMAC_SHA256);
static PRF_SHA384: PrfUsingHmac<'static> = PrfUsingHmac(&hash::HMAC_SHA384);

// Confidentiality limits as in rustls' own providers: 2^24 records for AES-GCM
// (draft-irtf-cfrg-aead-limits), none for ChaCha20-Poly1305.
const AES_GCM_LIMIT: u64 = 1 << 24;

const TLS13_AES_256_GCM_SHA384: SupportedCipherSuite =
    SupportedCipherSuite::Tls13(&Tls13CipherSuite {
        common: CipherSuiteCommon {
            suite: CipherSuite::TLS13_AES_256_GCM_SHA384,
            hash_provider: &hash::SHA384,
            confidentiality_limit: AES_GCM_LIMIT,
        },
        hkdf_provider: &HKDF_SHA384,
        aead_alg: &aead::AES_256_GCM,
        quic: None,
    });

const TLS13_AES_128_GCM_SHA256: SupportedCipherSuite =
    SupportedCipherSuite::Tls13(&Tls13CipherSuite {
        common: CipherSuiteCommon {
            suite: CipherSuite::TLS13_AES_128_GCM_SHA256,
            hash_provider: &hash::SHA256,
            confidentiality_limit: AES_GCM_LIMIT,
        },
        hkdf_provider: &HKDF_SHA256,
        aead_alg: &aead::AES_128_GCM,
        quic: None,
    });

const TLS13_CHACHA20_POLY1305_SHA256: SupportedCipherSuite =
    SupportedCipherSuite::Tls13(&Tls13CipherSuite {
        common: CipherSuiteCommon {
            suite: CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
            hash_provider: &hash::SHA256,
            confidentiality_limit: u64::MAX,
        },
        hkdf_provider: &HKDF_SHA256,
        aead_alg: &aead::CHACHA20_POLY1305,
        quic: None,
    });

static TLS12_ECDSA_SCHEMES: &[SignatureScheme] = &[
    SignatureScheme::ED25519,
    SignatureScheme::ECDSA_NISTP384_SHA384,
    SignatureScheme::ECDSA_NISTP256_SHA256,
];

static TLS12_RSA_SCHEMES: &[SignatureScheme] = &[
    SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PSS_SHA256,
    SignatureScheme::RSA_PKCS1_SHA512,
    SignatureScheme::RSA_PKCS1_SHA384,
    SignatureScheme::RSA_PKCS1_SHA256,
];

macro_rules! tls12_suite {
    ($name:ident, $hash:expr, $prf:expr, $sign:expr, $aead:expr, $limit:expr) => {
        const $name: SupportedCipherSuite = SupportedCipherSuite::Tls12(&Tls12CipherSuite {
            common: CipherSuiteCommon {
                suite: CipherSuite::$name,
                hash_provider: $hash,
                confidentiality_limit: $limit,
            },
            kx: KeyExchangeAlgorithm::ECDHE,
            sign: $sign,
            aead_alg: $aead,
            prf_provider: $prf,
        });
    };
}

tls12_suite!(
    TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
    &hash::SHA384,
    &PRF_SHA384,
    TLS12_ECDSA_SCHEMES,
    &aead::TLS12_AES_256_GCM,
    AES_GCM_LIMIT
);
tls12_suite!(
    TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
    &hash::SHA256,
    &PRF_SHA256,
    TLS12_ECDSA_SCHEMES,
    &aead::TLS12_AES_128_GCM,
    AES_GCM_LIMIT
);
tls12_suite!(
    TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
    &hash::SHA256,
    &PRF_SHA256,
    TLS12_ECDSA_SCHEMES,
    &aead::TLS12_CHACHA20_POLY1305,
    u64::MAX
);
tls12_suite!(
    TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
    &hash::SHA384,
    &PRF_SHA384,
    TLS12_RSA_SCHEMES,
    &aead::TLS12_AES_256_GCM,
    AES_GCM_LIMIT
);
tls12_suite!(
    TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
    &hash::SHA256,
    &PRF_SHA256,
    TLS12_RSA_SCHEMES,
    &aead::TLS12_AES_128_GCM,
    AES_GCM_LIMIT
);
tls12_suite!(
    TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
    &hash::SHA256,
    &PRF_SHA256,
    TLS12_RSA_SCHEMES,
    &aead::TLS12_CHACHA20_POLY1305,
    u64::MAX
);
