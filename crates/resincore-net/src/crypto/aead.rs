//! Record protection: AES-128-GCM, AES-256-GCM and ChaCha20-Poly1305 for TLS 1.3 and 1.2.
//!
//! The constructions follow RFC 8446 §5.2-5.3 (TLS 1.3), RFC 5288 (TLS 1.2 AES-GCM, with the
//! explicit nonce part derived from the sequence number as rustls' own providers do) and
//! RFC 7905 (TLS 1.2 ChaCha20-Poly1305).

use aes_gcm::aead::inout::InOutBuf;
use aes_gcm::aead::{AeadInOut, Tag};
use aes_gcm::{Aes128Gcm, Aes256Gcm, KeyInit, Nonce};
use chacha20poly1305::ChaCha20Poly1305;
use rustls::crypto::cipher::{
    AeadKey, InboundOpaqueMessage, InboundPlainMessage, Iv, KeyBlockShape, MessageDecrypter,
    MessageEncrypter, NONCE_LEN, Nonce as TlsNonce, OutboundOpaqueMessage, OutboundPlainMessage,
    PrefixedPayload, Tls12AeadAlgorithm, Tls13AeadAlgorithm, UnsupportedOperationError,
    make_tls12_aad, make_tls13_aad,
};
use rustls::{ConnectionTrafficSecrets, ContentType, Error, ProtocolVersion};

const TAG_LEN: usize = 16;
/// Largest plaintext of one record (RFC 8446 §5.1).
const MAX_FRAGMENT_LEN: usize = 16384;
/// TLS 1.2 AES-GCM: the explicit part of the nonce sent with each record.
const GCM_EXPLICIT_NONCE_LEN: usize = 8;

#[derive(Clone, Copy)]
enum Kind {
    Aes128Gcm,
    Aes256Gcm,
    ChaCha20Poly1305,
}

pub(crate) struct Tls13Aead(Kind);
pub(crate) struct Tls12Aead(Kind);

pub(crate) static AES_128_GCM: Tls13Aead = Tls13Aead(Kind::Aes128Gcm);
pub(crate) static AES_256_GCM: Tls13Aead = Tls13Aead(Kind::Aes256Gcm);
pub(crate) static CHACHA20_POLY1305: Tls13Aead = Tls13Aead(Kind::ChaCha20Poly1305);
pub(crate) static TLS12_AES_128_GCM: Tls12Aead = Tls12Aead(Kind::Aes128Gcm);
pub(crate) static TLS12_AES_256_GCM: Tls12Aead = Tls12Aead(Kind::Aes256Gcm);
pub(crate) static TLS12_CHACHA20_POLY1305: Tls12Aead = Tls12Aead(Kind::ChaCha20Poly1305);

/// A keyed AEAD of one of the three kinds.
enum Cipher {
    Aes128Gcm(Box<Aes128Gcm>),
    Aes256Gcm(Box<Aes256Gcm>),
    ChaCha20Poly1305(Box<ChaCha20Poly1305>),
}

impl Kind {
    fn key_len(self) -> usize {
        match self {
            Kind::Aes128Gcm => 16,
            Kind::Aes256Gcm | Kind::ChaCha20Poly1305 => 32,
        }
    }

    fn keyed(self, key: &AeadKey) -> Cipher {
        // rustls derives keys of exactly `key_len()` bytes.
        let key = key.as_ref();
        match self {
            Kind::Aes128Gcm => Cipher::Aes128Gcm(Box::new(
                Aes128Gcm::new_from_slice(key).expect("AES-128 key length"),
            )),
            Kind::Aes256Gcm => Cipher::Aes256Gcm(Box::new(
                Aes256Gcm::new_from_slice(key).expect("AES-256 key length"),
            )),
            Kind::ChaCha20Poly1305 => Cipher::ChaCha20Poly1305(Box::new(
                ChaCha20Poly1305::new_from_slice(key).expect("ChaCha20 key length"),
            )),
        }
    }

    fn secrets(self, key: AeadKey, iv: Iv) -> ConnectionTrafficSecrets {
        match self {
            Kind::Aes128Gcm => ConnectionTrafficSecrets::Aes128Gcm { key, iv },
            Kind::Aes256Gcm => ConnectionTrafficSecrets::Aes256Gcm { key, iv },
            Kind::ChaCha20Poly1305 => ConnectionTrafficSecrets::Chacha20Poly1305 { key, iv },
        }
    }
}

impl Cipher {
    /// Encrypt `buf` in place and return the tag.
    fn seal(&self, nonce: &[u8; NONCE_LEN], aad: &[u8], buf: &mut [u8]) -> Result<[u8; 16], Error> {
        fn go<A: AeadInOut>(
            a: &A,
            n: &[u8; NONCE_LEN],
            aad: &[u8],
            buf: &mut [u8],
        ) -> Option<[u8; 16]> {
            let nonce = Nonce::<A::NonceSize>::try_from(&n[..]).ok()?;
            let tag: Tag<A> = a
                .encrypt_inout_detached(&nonce, aad, InOutBuf::from(buf))
                .ok()?;
            tag.as_slice().try_into().ok()
        }
        match self {
            Cipher::Aes128Gcm(a) => go(a.as_ref(), nonce, aad, buf),
            Cipher::Aes256Gcm(a) => go(a.as_ref(), nonce, aad, buf),
            Cipher::ChaCha20Poly1305(a) => go(a.as_ref(), nonce, aad, buf),
        }
        .ok_or(Error::EncryptError)
    }

    /// Check `tag` and decrypt `buf` in place.
    fn open(
        &self,
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        buf: &mut [u8],
        tag: &[u8],
    ) -> Result<(), Error> {
        fn go<A: AeadInOut>(
            a: &A,
            n: &[u8; NONCE_LEN],
            aad: &[u8],
            buf: &mut [u8],
            tag: &[u8],
        ) -> Option<()> {
            let nonce = Nonce::<A::NonceSize>::try_from(&n[..]).ok()?;
            let tag = Tag::<A>::try_from(tag).ok()?;
            a.decrypt_inout_detached(&nonce, aad, InOutBuf::from(buf), &tag)
                .ok()
        }
        match self {
            Cipher::Aes128Gcm(a) => go(a.as_ref(), nonce, aad, buf, tag),
            Cipher::Aes256Gcm(a) => go(a.as_ref(), nonce, aad, buf, tag),
            Cipher::ChaCha20Poly1305(a) => go(a.as_ref(), nonce, aad, buf, tag),
        }
        .ok_or(Error::DecryptError)
    }
}

// ---- TLS 1.3 ----

impl Tls13AeadAlgorithm for Tls13Aead {
    fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> {
        Box::new(Tls13Protect {
            cipher: self.0.keyed(&key),
            iv,
        })
    }

    fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> {
        Box::new(Tls13Protect {
            cipher: self.0.keyed(&key),
            iv,
        })
    }

    fn key_len(&self) -> usize {
        self.0.key_len()
    }

    fn extract_keys(
        &self,
        key: AeadKey,
        iv: Iv,
    ) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Ok(self.0.secrets(key, iv))
    }
}

struct Tls13Protect {
    cipher: Cipher,
    iv: Iv,
}

impl MessageEncrypter for Tls13Protect {
    fn encrypt(
        &mut self,
        msg: OutboundPlainMessage<'_>,
        seq: u64,
    ) -> Result<OutboundOpaqueMessage, Error> {
        let total_len = self.encrypted_payload_len(msg.payload.len());
        let mut payload = PrefixedPayload::with_capacity(total_len);
        let nonce = TlsNonce::new(&self.iv, seq).0;
        let aad = make_tls13_aad(total_len);
        payload.extend_from_chunks(&msg.payload);
        payload.extend_from_slice(&msg.typ.to_array());
        let tag = self.cipher.seal(&nonce, &aad, payload.as_mut())?;
        payload.extend_from_slice(&tag);
        // RFC 8446 §5.1: TLS 1.3 records carry the TLS 1.2 legacy version.
        Ok(OutboundOpaqueMessage::new(
            ContentType::ApplicationData,
            ProtocolVersion::TLSv1_2,
            payload,
        ))
    }

    fn encrypted_payload_len(&self, payload_len: usize) -> usize {
        payload_len + 1 + TAG_LEN
    }
}

impl MessageDecrypter for Tls13Protect {
    fn decrypt<'a>(
        &mut self,
        mut msg: InboundOpaqueMessage<'a>,
        seq: u64,
    ) -> Result<InboundPlainMessage<'a>, Error> {
        let payload = &mut msg.payload;
        let len = payload.len();
        if len < TAG_LEN {
            return Err(Error::DecryptError);
        }
        let nonce = TlsNonce::new(&self.iv, seq).0;
        let aad = make_tls13_aad(len);
        let (body, tag) = payload.split_at_mut(len - TAG_LEN);
        self.cipher.open(&nonce, &aad, body, tag)?;
        payload.truncate(len - TAG_LEN);
        msg.into_tls13_unpadded_message()
    }
}

// ---- TLS 1.2 ----

impl Tls12AeadAlgorithm for Tls12Aead {
    fn encrypter(&self, key: AeadKey, iv: &[u8], explicit: &[u8]) -> Box<dyn MessageEncrypter> {
        let cipher = self.0.keyed(&key);
        match self.0 {
            Kind::ChaCha20Poly1305 => Box::new(Tls12ChaCha {
                cipher,
                iv: Iv::copy(iv),
            }),
            _ => Box::new(Tls12GcmEncrypter {
                cipher,
                iv: gcm_iv(iv, explicit),
            }),
        }
    }

    fn decrypter(&self, key: AeadKey, iv: &[u8]) -> Box<dyn MessageDecrypter> {
        let cipher = self.0.keyed(&key);
        match self.0 {
            Kind::ChaCha20Poly1305 => Box::new(Tls12ChaCha {
                cipher,
                iv: Iv::copy(iv),
            }),
            _ => {
                let mut salt = [0u8; 4];
                salt.copy_from_slice(iv);
                Box::new(Tls12GcmDecrypter { cipher, salt })
            }
        }
    }

    fn key_block_shape(&self) -> KeyBlockShape {
        match self.0 {
            Kind::ChaCha20Poly1305 => KeyBlockShape {
                enc_key_len: 32,
                fixed_iv_len: NONCE_LEN,
                explicit_nonce_len: 0,
            },
            kind => KeyBlockShape {
                enc_key_len: kind.key_len(),
                fixed_iv_len: 4,
                explicit_nonce_len: GCM_EXPLICIT_NONCE_LEN,
            },
        }
    }

    fn extract_keys(
        &self,
        key: AeadKey,
        iv: &[u8],
        explicit: &[u8],
    ) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        let iv = match self.0 {
            Kind::ChaCha20Poly1305 => Iv::copy(iv),
            _ => gcm_iv(iv, explicit),
        };
        Ok(self.0.secrets(key, iv))
    }
}

/// The 4-byte salt from the key block followed by the 8-byte explicit part; records use
/// this XOR the sequence number, so the explicit nonce never repeats under one key.
fn gcm_iv(write_iv: &[u8], explicit: &[u8]) -> Iv {
    let mut iv = [0u8; NONCE_LEN];
    iv[..4].copy_from_slice(write_iv);
    iv[4..].copy_from_slice(explicit);
    Iv::new(iv)
}

struct Tls12GcmEncrypter {
    cipher: Cipher,
    iv: Iv,
}

impl MessageEncrypter for Tls12GcmEncrypter {
    fn encrypt(
        &mut self,
        msg: OutboundPlainMessage<'_>,
        seq: u64,
    ) -> Result<OutboundOpaqueMessage, Error> {
        let total_len = self.encrypted_payload_len(msg.payload.len());
        let mut payload = PrefixedPayload::with_capacity(total_len);
        let nonce = TlsNonce::new(&self.iv, seq).0;
        let aad = make_tls12_aad(seq, msg.typ, msg.version, msg.payload.len());
        payload.extend_from_slice(&nonce[4..]);
        payload.extend_from_chunks(&msg.payload);
        let tag = self.cipher.seal(
            &nonce,
            &aad,
            &mut payload.as_mut()[GCM_EXPLICIT_NONCE_LEN..],
        )?;
        payload.extend_from_slice(&tag);
        Ok(OutboundOpaqueMessage::new(msg.typ, msg.version, payload))
    }

    fn encrypted_payload_len(&self, payload_len: usize) -> usize {
        payload_len + GCM_EXPLICIT_NONCE_LEN + TAG_LEN
    }
}

struct Tls12GcmDecrypter {
    cipher: Cipher,
    salt: [u8; 4],
}

impl MessageDecrypter for Tls12GcmDecrypter {
    fn decrypt<'a>(
        &mut self,
        mut msg: InboundOpaqueMessage<'a>,
        seq: u64,
    ) -> Result<InboundPlainMessage<'a>, Error> {
        let len = msg.payload.len();
        if len < GCM_EXPLICIT_NONCE_LEN + TAG_LEN {
            return Err(Error::DecryptError);
        }
        let plain_len = len - GCM_EXPLICIT_NONCE_LEN - TAG_LEN;
        let mut nonce = [0u8; NONCE_LEN];
        nonce[..4].copy_from_slice(&self.salt);
        nonce[4..].copy_from_slice(&msg.payload[..GCM_EXPLICIT_NONCE_LEN]);
        let aad = make_tls12_aad(seq, msg.typ, msg.version, plain_len);
        let payload = &mut msg.payload;
        let (body, tag) = payload[GCM_EXPLICIT_NONCE_LEN..].split_at_mut(plain_len);
        self.cipher.open(&nonce, &aad, body, tag)?;
        if plain_len > MAX_FRAGMENT_LEN {
            return Err(Error::PeerSentOversizedRecord);
        }
        payload.copy_within(
            GCM_EXPLICIT_NONCE_LEN..GCM_EXPLICIT_NONCE_LEN + plain_len,
            0,
        );
        payload.truncate(plain_len);
        Ok(msg.into_plain_message())
    }
}

struct Tls12ChaCha {
    cipher: Cipher,
    iv: Iv,
}

impl MessageEncrypter for Tls12ChaCha {
    fn encrypt(
        &mut self,
        msg: OutboundPlainMessage<'_>,
        seq: u64,
    ) -> Result<OutboundOpaqueMessage, Error> {
        let total_len = self.encrypted_payload_len(msg.payload.len());
        let mut payload = PrefixedPayload::with_capacity(total_len);
        let nonce = TlsNonce::new(&self.iv, seq).0;
        let aad = make_tls12_aad(seq, msg.typ, msg.version, msg.payload.len());
        payload.extend_from_chunks(&msg.payload);
        let tag = self.cipher.seal(&nonce, &aad, payload.as_mut())?;
        payload.extend_from_slice(&tag);
        Ok(OutboundOpaqueMessage::new(msg.typ, msg.version, payload))
    }

    fn encrypted_payload_len(&self, payload_len: usize) -> usize {
        payload_len + TAG_LEN
    }
}

impl MessageDecrypter for Tls12ChaCha {
    fn decrypt<'a>(
        &mut self,
        mut msg: InboundOpaqueMessage<'a>,
        seq: u64,
    ) -> Result<InboundPlainMessage<'a>, Error> {
        let len = msg.payload.len();
        if len < TAG_LEN {
            return Err(Error::DecryptError);
        }
        let plain_len = len - TAG_LEN;
        let nonce = TlsNonce::new(&self.iv, seq).0;
        let aad = make_tls12_aad(seq, msg.typ, msg.version, plain_len);
        let payload = &mut msg.payload;
        let (body, tag) = payload.split_at_mut(plain_len);
        self.cipher.open(&nonce, &aad, body, tag)?;
        if plain_len > MAX_FRAGMENT_LEN {
            return Err(Error::PeerSentOversizedRecord);
        }
        payload.truncate(plain_len);
        Ok(msg.into_plain_message())
    }
}
