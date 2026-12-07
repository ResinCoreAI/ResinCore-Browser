//! Signature verification for certificates (webpki) and handshake signatures.
//!
//! Supported: ECDSA on P-256 and P-384 with SHA-256/384/512, Ed25519, RSA PKCS#1 v1.5 and
//! RSA-PSS (MGF1 with the same hash, salt length = hash length, as TLS 1.3 requires) with
//! SHA-256/384/512 for 2048 to 8192-bit moduli. Not supported (the `aws-lc-rs` provider had
//! them): ECDSA P-521 and ML-DSA; no root in `webpki-roots` uses them.

use rustls::SignatureScheme;
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{
    AlgorithmIdentifier, InvalidSignature, SignatureVerificationAlgorithm, alg_id,
};
use sha2::{Digest, Sha256, Sha384, Sha512};

pub(crate) static ALGORITHMS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[
        ECDSA_P256_SHA256,
        ECDSA_P256_SHA384,
        ECDSA_P256_SHA512,
        ECDSA_P384_SHA256,
        ECDSA_P384_SHA384,
        ECDSA_P384_SHA512,
        ED25519,
        RSA_PSS_SHA256,
        RSA_PSS_SHA384,
        RSA_PSS_SHA512,
        RSA_PKCS1_SHA256,
        RSA_PKCS1_SHA384,
        RSA_PKCS1_SHA512,
        RSA_PKCS1_SHA256_ABSENT_PARAMS,
        RSA_PKCS1_SHA384_ABSENT_PARAMS,
        RSA_PKCS1_SHA512_ABSENT_PARAMS,
    ],
    mapping: &[
        // TLS 1.2 does not tie the curve to the scheme; TLS 1.3 does (rustls checks).
        (
            SignatureScheme::ECDSA_NISTP384_SHA384,
            &[ECDSA_P384_SHA384, ECDSA_P256_SHA384],
        ),
        (
            SignatureScheme::ECDSA_NISTP256_SHA256,
            &[ECDSA_P256_SHA256, ECDSA_P384_SHA256],
        ),
        (SignatureScheme::ED25519, &[ED25519]),
        (SignatureScheme::RSA_PSS_SHA512, &[RSA_PSS_SHA512]),
        (SignatureScheme::RSA_PSS_SHA384, &[RSA_PSS_SHA384]),
        (SignatureScheme::RSA_PSS_SHA256, &[RSA_PSS_SHA256]),
        (SignatureScheme::RSA_PKCS1_SHA512, &[RSA_PKCS1_SHA512]),
        (SignatureScheme::RSA_PKCS1_SHA384, &[RSA_PKCS1_SHA384]),
        (SignatureScheme::RSA_PKCS1_SHA256, &[RSA_PKCS1_SHA256]),
    ],
};

#[derive(Clone, Copy, Debug)]
enum HashAlg {
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlg {
    fn digest(self, message: &[u8]) -> Vec<u8> {
        match self {
            HashAlg::Sha256 => Sha256::digest(message).to_vec(),
            HashAlg::Sha384 => Sha384::digest(message).to_vec(),
            HashAlg::Sha512 => Sha512::digest(message).to_vec(),
        }
    }
}

// ---- ECDSA ----

#[derive(Clone, Copy, Debug)]
enum Curve {
    P256,
    P384,
}

#[derive(Debug)]
struct Ecdsa {
    curve: Curve,
    hash: HashAlg,
    signature_alg_id: AlgorithmIdentifier,
}

impl SignatureVerificationAlgorithm for Ecdsa {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        use ecdsa::signature::hazmat::PrehashVerifier;
        // RFC 5480 §2.2: uncompressed (04) or compressed (02/03) points only.
        if !matches!(public_key.first(), Some(0x02..=0x04)) {
            return Err(InvalidSignature);
        }
        let prehash = self.hash.digest(message);
        // `verify_prehash` truncates or pads the digest to the field size (SEC 1 §4.1.4).
        match self.curve {
            Curve::P256 => {
                let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(public_key)
                    .map_err(|_| InvalidSignature)?;
                let sig =
                    p256::ecdsa::DerSignature::try_from(signature).map_err(|_| InvalidSignature)?;
                key.verify_prehash(&prehash, &sig)
            }
            Curve::P384 => {
                let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(public_key)
                    .map_err(|_| InvalidSignature)?;
                let sig =
                    p384::ecdsa::DerSignature::try_from(signature).map_err(|_| InvalidSignature)?;
                key.verify_prehash(&prehash, &sig)
            }
        }
        .map_err(|_| InvalidSignature)
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        match self.curve {
            Curve::P256 => alg_id::ECDSA_P256,
            Curve::P384 => alg_id::ECDSA_P384,
        }
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        self.signature_alg_id
    }
}

macro_rules! ecdsa {
    ($name:ident, $curve:ident, $hash:ident, $sig:ident) => {
        static $name: &dyn SignatureVerificationAlgorithm = &Ecdsa {
            curve: Curve::$curve,
            hash: HashAlg::$hash,
            signature_alg_id: alg_id::$sig,
        };
    };
}

ecdsa!(ECDSA_P256_SHA256, P256, Sha256, ECDSA_SHA256);
ecdsa!(ECDSA_P256_SHA384, P256, Sha384, ECDSA_SHA384);
ecdsa!(ECDSA_P256_SHA512, P256, Sha512, ECDSA_SHA512);
ecdsa!(ECDSA_P384_SHA256, P384, Sha256, ECDSA_SHA256);
ecdsa!(ECDSA_P384_SHA384, P384, Sha384, ECDSA_SHA384);
ecdsa!(ECDSA_P384_SHA512, P384, Sha512, ECDSA_SHA512);

// ---- Ed25519 ----

#[derive(Debug)]
struct Ed25519;

static ED25519: &dyn SignatureVerificationAlgorithm = &Ed25519;

impl SignatureVerificationAlgorithm for Ed25519 {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        verify_ed25519(public_key, message, signature)
            .then_some(())
            .ok_or(InvalidSignature)
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::ED25519
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::ED25519
    }
}

/// RFC 8032 Ed25519 verification of `signature` (64 bytes) over `message` with the raw
/// 32-byte `public_key`: cofactorless, a non-canonical `S` or an undecodable key is
/// rejected (the same check `aws-lc-rs` makes).
fn verify_ed25519(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    use ed25519_dalek::Verifier;
    let Ok(key) = <[u8; 32]>::try_from(public_key) else {
        return false;
    };
    let Ok(sig) = ed25519_dalek::Signature::from_slice(signature) else {
        return false;
    };
    ed25519_dalek::VerifyingKey::from_bytes(&key).is_ok_and(|key| key.verify(message, &sig).is_ok())
}

// ---- RSA ----

/// Modulus sizes accepted, as in webpki's `RSA_*_2048_8192_*` algorithms.
const RSA_BITS: std::ops::RangeInclusive<usize> = 2048..=8192;

#[derive(Clone, Copy, Debug)]
enum Padding {
    Pkcs1,
    Pss,
}

#[derive(Debug)]
struct Rsa {
    padding: Padding,
    hash: HashAlg,
    signature_alg_id: AlgorithmIdentifier,
}

/// Parse a DER `RSAPublicKey` (RFC 8017 A.1.1), the subjectPublicKey of an `rsaEncryption` key.
fn rsa_public_key(der: &[u8]) -> Option<rsa::PublicKey> {
    use rsa::pkcs1::der::Decode;
    let key = rsa::pkcs1::RsaPublicKeyRef::from_der(der).ok()?;
    let n = key.modulus.as_bytes();
    let e = key.public_exponent.as_bytes();
    let n = rsa::BoxedUint::from_be_slice_vartime(n);
    let e = rsa::BoxedUint::from_be_slice_vartime(e);
    rsa::PublicKey::new_with_size_limits(n, e, RSA_BITS).ok()
}

impl SignatureVerificationAlgorithm for Rsa {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        let key = rsa_public_key(public_key).ok_or(InvalidSignature)?;
        let hashed = self.hash.digest(message);
        let ok = match (self.padding, self.hash) {
            (Padding::Pkcs1, HashAlg::Sha256) => {
                key.verify(rsa::Pkcs1v15Sign::new::<Sha256>(), &hashed, signature)
            }
            (Padding::Pkcs1, HashAlg::Sha384) => {
                key.verify(rsa::Pkcs1v15Sign::new::<Sha384>(), &hashed, signature)
            }
            (Padding::Pkcs1, HashAlg::Sha512) => {
                key.verify(rsa::Pkcs1v15Sign::new::<Sha512>(), &hashed, signature)
            }
            (Padding::Pss, HashAlg::Sha256) => {
                key.verify(rsa::Pss::<Sha256>::new(), &hashed, signature)
            }
            (Padding::Pss, HashAlg::Sha384) => {
                key.verify(rsa::Pss::<Sha384>::new(), &hashed, signature)
            }
            (Padding::Pss, HashAlg::Sha512) => {
                key.verify(rsa::Pss::<Sha512>::new(), &hashed, signature)
            }
        };
        ok.map_err(|_| InvalidSignature)
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::RSA_ENCRYPTION
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        self.signature_alg_id
    }
}

macro_rules! rsa_alg {
    ($name:ident, $padding:ident, $hash:ident, $sig:expr) => {
        static $name: &dyn SignatureVerificationAlgorithm = &Rsa {
            padding: Padding::$padding,
            hash: HashAlg::$hash,
            signature_alg_id: $sig,
        };
    };
}

rsa_alg!(RSA_PKCS1_SHA256, Pkcs1, Sha256, alg_id::RSA_PKCS1_SHA256);
rsa_alg!(RSA_PKCS1_SHA384, Pkcs1, Sha384, alg_id::RSA_PKCS1_SHA384);
rsa_alg!(RSA_PKCS1_SHA512, Pkcs1, Sha512, alg_id::RSA_PKCS1_SHA512);
rsa_alg!(RSA_PSS_SHA256, Pss, Sha256, alg_id::RSA_PSS_SHA256);
rsa_alg!(RSA_PSS_SHA384, Pss, Sha384, alg_id::RSA_PSS_SHA384);
rsa_alg!(RSA_PSS_SHA512, Pss, Sha512, alg_id::RSA_PSS_SHA512);

// Some certificates omit the NULL parameters of the PKCS#1 signature algorithm
// (RFC 4055 §5 allows both); webpki lists these separately.
rsa_alg!(
    RSA_PKCS1_SHA256_ABSENT_PARAMS,
    Pkcs1,
    Sha256,
    AlgorithmIdentifier::from_slice(&[
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b
    ])
);
rsa_alg!(
    RSA_PKCS1_SHA384_ABSENT_PARAMS,
    Pkcs1,
    Sha384,
    AlgorithmIdentifier::from_slice(&[
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c
    ])
);
rsa_alg!(
    RSA_PKCS1_SHA512_ABSENT_PARAMS,
    Pkcs1,
    Sha512,
    AlgorithmIdentifier::from_slice(&[
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d
    ])
);
