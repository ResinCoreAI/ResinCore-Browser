//! SHA-256 / SHA-384 and HMAC for the TLS transcript hash, HKDF (TLS 1.3) and PRF (TLS 1.2).

use rustls::crypto::hash::{Context, Hash, HashAlgorithm, Output};
use rustls::crypto::hmac::{Hmac, Key, Tag};
use sha2::Digest;
use sha2::digest::KeyInit;
use sha2::{Sha256, Sha384};

pub(crate) struct Sha<D>(HashAlgorithm, std::marker::PhantomData<fn() -> D>);

pub(crate) static SHA256: Sha<Sha256> = Sha(HashAlgorithm::SHA256, std::marker::PhantomData);
pub(crate) static SHA384: Sha<Sha384> = Sha(HashAlgorithm::SHA384, std::marker::PhantomData);

impl<D> Hash for Sha<D>
where
    D: Digest + Clone + Send + Sync + 'static,
{
    fn start(&self) -> Box<dyn Context> {
        Box::new(ShaContext(D::new()))
    }

    fn hash(&self, data: &[u8]) -> Output {
        Output::new(&D::digest(data))
    }

    fn output_len(&self) -> usize {
        <D as Digest>::output_size()
    }

    fn algorithm(&self) -> HashAlgorithm {
        self.0
    }
}

struct ShaContext<D>(D);

impl<D> Context for ShaContext<D>
where
    D: Digest + Clone + Send + Sync + 'static,
{
    fn fork_finish(&self) -> Output {
        Output::new(&self.0.clone().finalize())
    }

    fn fork(&self) -> Box<dyn Context> {
        Box::new(ShaContext(self.0.clone()))
    }

    fn finish(self: Box<Self>) -> Output {
        Output::new(&self.0.finalize())
    }

    fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }
}

macro_rules! hmac_alg {
    ($name:ident, $ty:ident, $digest:ty) => {
        pub(crate) struct $ty;
        pub(crate) static $name: $ty = $ty;

        impl Hmac for $ty {
            fn with_key(&self, key: &[u8]) -> Box<dyn Key> {
                Box::new(HmacKey(
                    <hmac::Hmac<$digest> as KeyInit>::new_from_slice(key)
                        .expect("HMAC accepts any key length"),
                ))
            }

            fn hash_output_len(&self) -> usize {
                <$digest as Digest>::output_size()
            }
        }
    };
}

hmac_alg!(HMAC_SHA256, HmacSha256, Sha256);
hmac_alg!(HMAC_SHA384, HmacSha384, Sha384);

struct HmacKey<M>(M);

impl<M> Key for HmacKey<M>
where
    M: hmac::Mac + Clone + Send + Sync,
{
    fn sign_concat(&self, first: &[u8], middle: &[&[u8]], last: &[u8]) -> Tag {
        let mut mac = self.0.clone();
        mac.update(first);
        for m in middle {
            mac.update(m);
        }
        mac.update(last);
        Tag::new(&mac.finalize().into_bytes())
    }

    fn tag_len(&self) -> usize {
        <M as hmac::digest::OutputSizeUser>::output_size()
    }
}
