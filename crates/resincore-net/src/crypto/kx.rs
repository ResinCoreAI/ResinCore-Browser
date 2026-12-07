//! Key exchange: X25519MLKEM768 (hybrid), X25519, secp256r1 and secp384r1.
//!
//! X25519MLKEM768 follows draft-ietf-tls-ecdhe-mlkem: the client share is the ML-KEM-768
//! encapsulation key (1184 bytes) followed by an X25519 public key (32 bytes); the server
//! share is the ML-KEM ciphertext (1088 bytes) followed by its X25519 public key; the shared
//! secret is the ML-KEM shared secret followed by the X25519 shared secret.
//!
//! The server side (`start_and_complete`) is implemented too, so the provider can be
//! tested against itself; the browser only uses the client side.

use ml_kem::kem::{Decapsulate, KeyExport, TryKeyInit};
use ml_kem::{DecapsulationKey, EncapsulationKey, MlKem768};
use rustls::crypto::{ActiveKeyExchange, CompletedKeyExchange, SharedSecret, SupportedKxGroup};
use rustls::{Error, NamedGroup, PeerMisbehaved, ProtocolVersion};

use super::fill_random;

pub(crate) static GROUPS: &[&dyn SupportedKxGroup] =
    &[&X25519MlKem768, &Secp384r1, &X25519, &Secp256r1];

fn bad_share() -> Error {
    Error::from(PeerMisbehaved::InvalidKeyShare)
}

fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut b = [0u8; N];
    fill_random(&mut b).map_err(|_| Error::FailedToGetRandomBytes)?;
    Ok(b)
}

// ---- X25519 ----

const X25519_LEN: usize = 32;

#[derive(Debug)]
struct X25519;

struct X25519Active {
    secret: x25519_dalek::StaticSecret,
    public: [u8; X25519_LEN],
}

impl X25519Active {
    fn new() -> Result<Self, Error> {
        let secret = x25519_dalek::StaticSecret::from(random::<X25519_LEN>()?);
        let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
        Ok(X25519Active { secret, public })
    }

    fn agree(&self, peer: &[u8]) -> Result<SharedSecret, Error> {
        let peer: [u8; X25519_LEN] = peer.try_into().map_err(|_| bad_share())?;
        let shared = self
            .secret
            .diffie_hellman(&x25519_dalek::PublicKey::from(peer));
        // RFC 8446 §7.4.2 / RFC 7748 §6.1: reject the all-zero output (a low-order point).
        if !shared.was_contributory() {
            return Err(bad_share());
        }
        Ok(SharedSecret::from(&shared.as_bytes()[..]))
    }
}

impl SupportedKxGroup for X25519 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        Ok(Box::new(X25519Active::new()?))
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

impl ActiveKeyExchange for X25519Active {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        self.agree(peer_pub_key)
    }

    fn pub_key(&self) -> &[u8] {
        &self.public
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

// ---- NIST curves ----

macro_rules! nist_group {
    ($group:ident, $active:ident, $curve:ident, $name:expr, $scalar_len:expr) => {
        #[derive(Debug)]
        struct $group;

        struct $active {
            secret: $curve::SecretKey,
            public: Vec<u8>,
        }

        impl $active {
            fn new() -> Result<Self, Error> {
                // Rejection sampling: fewer than 2^-32 of random strings are out of range.
                let secret = loop {
                    let mut bytes = random::<$scalar_len>()?;
                    let key = $curve::SecretKey::from_slice(&bytes);
                    bytes.fill(0);
                    if let Ok(key) = key {
                        break key;
                    }
                };
                let public = secret.public_key().to_sec1_bytes_uncompressed();
                Ok($active { secret, public })
            }

            fn agree(&self, peer: &[u8]) -> Result<SharedSecret, Error> {
                // RFC 8446 §4.2.8.2: uncompressed points only.
                if peer.len() != 1 + 2 * $scalar_len || peer[0] != 0x04 {
                    return Err(bad_share());
                }
                // Decoding checks that the point is on the curve and not the identity.
                let peer = $curve::PublicKey::from_sec1_bytes(peer).map_err(|_| bad_share())?;
                let shared =
                    $curve::ecdh::diffie_hellman(self.secret.to_nonzero_scalar(), peer.as_affine());
                Ok(SharedSecret::from(&shared.raw_secret_bytes()[..]))
            }
        }

        impl SupportedKxGroup for $group {
            fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
                Ok(Box::new($active::new()?))
            }

            fn name(&self) -> NamedGroup {
                $name
            }
        }

        impl ActiveKeyExchange for $active {
            fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
                self.agree(peer_pub_key)
            }

            fn pub_key(&self) -> &[u8] {
                &self.public
            }

            fn group(&self) -> NamedGroup {
                $name
            }
        }
    };
}

nist_group!(Secp256r1, Secp256r1Active, p256, NamedGroup::secp256r1, 32);
nist_group!(Secp384r1, Secp384r1Active, p384, NamedGroup::secp384r1, 48);

/// Uncompressed SEC1 encoding (`04 || x || y`).
trait Uncompressed {
    fn to_sec1_bytes_uncompressed(&self) -> Vec<u8>;
}

impl Uncompressed for p256::PublicKey {
    fn to_sec1_bytes_uncompressed(&self) -> Vec<u8> {
        use p256::elliptic_curve::sec1::ToSec1Point;
        self.to_sec1_point(false).as_bytes().to_vec()
    }
}

impl Uncompressed for p384::PublicKey {
    fn to_sec1_bytes_uncompressed(&self) -> Vec<u8> {
        use p384::elliptic_curve::sec1::ToSec1Point;
        self.to_sec1_point(false).as_bytes().to_vec()
    }
}

// ---- X25519MLKEM768 ----

const MLKEM768_EK_LEN: usize = 1184;
const MLKEM768_CT_LEN: usize = 1088;

#[derive(Debug)]
struct X25519MlKem768;

struct X25519MlKem768Active {
    decapsulation: Box<DecapsulationKey<MlKem768>>,
    x25519: X25519Active,
    /// Encapsulation key followed by the X25519 public key.
    share: Vec<u8>,
}

impl SupportedKxGroup for X25519MlKem768 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let mut seed = random::<64>()?;
        let decapsulation = Box::new(DecapsulationKey::<MlKem768>::from_seed(seed.into()));
        seed.fill(0);
        let x25519 = X25519Active::new()?;
        let mut share = Vec::with_capacity(MLKEM768_EK_LEN + X25519_LEN);
        share.extend_from_slice(&decapsulation.encapsulation_key().to_bytes());
        share.extend_from_slice(&x25519.public);
        debug_assert_eq!(share.len(), MLKEM768_EK_LEN + X25519_LEN);
        Ok(Box::new(X25519MlKem768Active {
            decapsulation,
            x25519,
            share,
        }))
    }

    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        if client_share.len() != MLKEM768_EK_LEN + X25519_LEN {
            return Err(bad_share());
        }
        let (ek, x) = client_share.split_at(MLKEM768_EK_LEN);
        // FIPS 203 §7.2 input checks happen in `new`.
        let ek = EncapsulationKey::<MlKem768>::new_from_slice(ek).map_err(|_| bad_share())?;
        // FIPS 203 ML-KEM.Encaps: m is 32 random bytes.
        let mut m = random::<32>()?;
        let (ct, mlkem_secret) = ek.encapsulate_deterministic(&m.into());
        m.fill(0);
        let ours = X25519Active::new()?;
        let x_secret = ours.agree(x)?;
        let mut pub_key = Vec::with_capacity(MLKEM768_CT_LEN + X25519_LEN);
        pub_key.extend_from_slice(&ct);
        pub_key.extend_from_slice(&ours.public);
        let mut secret = Vec::with_capacity(64);
        secret.extend_from_slice(&mlkem_secret);
        secret.extend_from_slice(x_secret.secret_bytes());
        Ok(CompletedKeyExchange {
            group: NamedGroup::X25519MLKEM768,
            pub_key,
            secret: SharedSecret::from(secret),
        })
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

impl ActiveKeyExchange for X25519MlKem768Active {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        if peer_pub_key.len() != MLKEM768_CT_LEN + X25519_LEN {
            return Err(bad_share());
        }
        let (ct, x) = peer_pub_key.split_at(MLKEM768_CT_LEN);
        // Decapsulation never fails on a well-sized ciphertext (implicit rejection).
        let mlkem_secret = self
            .decapsulation
            .decapsulate_slice(ct)
            .map_err(|_| bad_share())?;
        let x_secret = self.x25519.agree(x)?;
        let mut secret = Vec::with_capacity(64);
        secret.extend_from_slice(&mlkem_secret);
        secret.extend_from_slice(x_secret.secret_bytes());
        Ok(SharedSecret::from(secret))
    }

    /// The X25519 part, so rustls can also offer plain X25519 without a second key.
    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        Some((NamedGroup::X25519, &self.x25519.public))
    }

    fn complete_hybrid_component(
        self: Box<Self>,
        peer_pub_key: &[u8],
    ) -> Result<SharedSecret, Error> {
        self.x25519.agree(peer_pub_key)
    }

    fn pub_key(&self) -> &[u8] {
        &self.share
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Client `start` + `complete` against server `start_and_complete` agree, for every group.
    #[test]
    fn both_sides_derive_the_same_secret() {
        for group in GROUPS {
            for _ in 0..4 {
                let client = group.start().unwrap();
                let server = group.start_and_complete(client.pub_key()).unwrap();
                assert_eq!(server.group, group.name());
                let secret = client.complete(&server.pub_key).unwrap();
                assert_eq!(
                    secret.secret_bytes(),
                    server.secret.secret_bytes(),
                    "{group:?}"
                );
            }
        }
    }

    #[test]
    fn share_sizes() {
        let sizes = [
            (NamedGroup::X25519MLKEM768, 1216, 1120),
            (NamedGroup::secp384r1, 97, 97),
            (NamedGroup::X25519, 32, 32),
            (NamedGroup::secp256r1, 65, 65),
        ];
        for (group, (name, client_len, server_len)) in GROUPS.iter().zip(sizes) {
            assert_eq!(group.name(), name);
            let client = group.start().unwrap();
            assert_eq!(client.pub_key().len(), client_len);
            let server = group.start_and_complete(client.pub_key()).unwrap();
            assert_eq!(server.pub_key.len(), server_len);
        }
    }

    #[test]
    fn malformed_shares_are_rejected() {
        for group in GROUPS {
            let client = group.start().unwrap();
            let good = group.start_and_complete(client.pub_key()).unwrap().pub_key;
            for bad in [&good[..good.len() - 1], &[][..]] {
                assert!(group.start().unwrap().complete(bad).is_err(), "{group:?}");
                assert!(group.start_and_complete(bad).is_err(), "{group:?}");
            }
        }
        // A low-order X25519 point gives an all-zero secret.
        assert!(X25519.start().unwrap().complete(&[0u8; 32]).is_err());
        // A compressed or off-curve P-256 point.
        let mut p = vec![0x04; 65];
        assert!(Secp256r1.start().unwrap().complete(&p).is_err());
        p.truncate(33);
        p[0] = 0x02;
        assert!(Secp256r1.start().unwrap().complete(&p).is_err());
    }

    /// The hybrid share's X25519 part works on its own (rustls uses it when the server
    /// picks plain X25519).
    #[test]
    fn hybrid_component_is_usable() {
        let hybrid = X25519MlKem768.start().unwrap();
        let (name, x) = hybrid.hybrid_component().unwrap();
        assert_eq!(name, NamedGroup::X25519);
        assert_eq!(x, &hybrid.pub_key()[MLKEM768_EK_LEN..]);
        let server = X25519.start_and_complete(x).unwrap();
        let secret = hybrid.complete_hybrid_component(&server.pub_key).unwrap();
        assert_eq!(secret.secret_bytes(), server.secret.secret_bytes());
    }
}
