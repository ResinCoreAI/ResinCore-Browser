//! Every protocol version, cipher suite, key exchange group and certificate algorithm the
//! HTTPS crypto provider offers, exercised in memory against a rustls server on an
//! independent implementation (`rustls-graviola`, which has the private-key signing our
//! client-only provider lacks), with chains to test CAs in `tests/data/pki/` (ECDSA P-256,
//! ECDSA P-384, RSA 2048 with SHA-256, Ed25519; valid until 2126).
//!
//! The required lists below are what ResinCore Browser promises (ADR 0002 / ADR 0023):
//! a provider change that drops one of them fails here.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{
    CipherSuite, ClientConfig, ClientConnection, NamedGroup, ProtocolVersion, RootCertStore,
    ServerConfig, ServerConnection, SupportedCipherSuite,
};

const PKI: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pki/");
const CERTS: &[&str] = &["p256", "p384", "rsa2048", "ed25519"];

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{PKI}{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn server_config(provider: Arc<CryptoProvider>, cert: &str) -> Arc<ServerConfig> {
    let chain = vec![CertificateDer::from(read(&format!("{cert}-leaf.der")))];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(read(&format!(
        "{cert}-leaf.key.der"
    ))));
    Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap_or_else(|e| panic!("{cert}: {e}")),
    )
}

fn client_config(provider: Arc<CryptoProvider>, ca: &str) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(read(&format!("{ca}-ca.der"))))
        .unwrap();
    Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

/// Move TLS records between the two ends until neither has anything to send.
fn pump(client: &mut ClientConnection, server: &mut ServerConnection) -> Result<(), rustls::Error> {
    for _ in 0..64 {
        let mut moved = false;
        while client.wants_write() {
            let mut buf = Vec::new();
            client.write_tls(&mut buf).unwrap();
            moved |= !buf.is_empty();
            let mut slice = &buf[..];
            while !slice.is_empty() {
                server.read_tls(&mut slice).unwrap();
                server.process_new_packets()?;
            }
        }
        while server.wants_write() {
            let mut buf = Vec::new();
            server.write_tls(&mut buf).unwrap();
            moved |= !buf.is_empty();
            let mut slice = &buf[..];
            while !slice.is_empty() {
                client.read_tls(&mut slice).unwrap();
                client.process_new_packets()?;
            }
        }
        if !moved {
            return Ok(());
        }
    }
    panic!("handshake did not settle");
}

fn only(
    base: &CryptoProvider,
    suite: SupportedCipherSuite,
    group: NamedGroup,
) -> Arc<CryptoProvider> {
    let mut p = base.clone();
    p.cipher_suites = vec![suite];
    p.kx_groups.retain(|g| g.name() == group);
    Arc::new(p)
}

/// The server side: every suite and group, with signing keys.
fn server() -> Arc<CryptoProvider> {
    Arc::new(rustls_graviola::default_provider())
}

fn version_of(suite: SupportedCipherSuite) -> ProtocolVersion {
    match suite {
        SupportedCipherSuite::Tls13(_) => ProtocolVersion::TLSv1_3,
        SupportedCipherSuite::Tls12(_) => ProtocolVersion::TLSv1_2,
    }
}

/// Handshake, then send a message each way. Returns what the client negotiated.
fn exchange(
    client_provider: Arc<CryptoProvider>,
    server_provider: Arc<CryptoProvider>,
    cert: &str,
    ca: &str,
) -> Result<(CipherSuite, NamedGroup, ProtocolVersion), rustls::Error> {
    use std::io::{Read, Write};
    let mut client = ClientConnection::new(
        client_config(client_provider, ca),
        ServerName::try_from("localhost").unwrap(),
    )
    .unwrap();
    let mut server = ServerConnection::new(server_config(server_provider, cert)).unwrap();
    pump(&mut client, &mut server)?;
    assert!(!client.is_handshaking() && !server.is_handshaking());
    client
        .writer()
        .write_all(b"GET / HTTP/1.1\r\n\r\n")
        .unwrap();
    pump(&mut client, &mut server)?;
    let mut got = [0u8; 18];
    server.reader().read_exact(&mut got).unwrap();
    assert_eq!(&got, b"GET / HTTP/1.1\r\n\r\n");
    server.writer().write_all(b"HTTP/1.1 200 OK\r\n").unwrap();
    pump(&mut client, &mut server)?;
    let mut got = [0u8; 17];
    client.reader().read_exact(&mut got).unwrap();
    assert_eq!(&got, b"HTTP/1.1 200 OK\r\n");
    Ok((
        client.negotiated_cipher_suite().unwrap().suite(),
        client.negotiated_key_exchange_group().unwrap().name(),
        client.protocol_version().unwrap(),
    ))
}

#[test]
fn provider_offers_the_required_suites_and_groups() {
    let p = resincore_net::crypto_provider();
    let groups: Vec<NamedGroup> = p.kx_groups.iter().map(|g| g.name()).collect();
    assert_eq!(
        groups.first(),
        Some(&NamedGroup::X25519MLKEM768),
        "hybrid post-quantum key exchange must be offered first: {groups:?}"
    );
    for g in [
        NamedGroup::X25519MLKEM768,
        NamedGroup::X25519,
        NamedGroup::secp256r1,
        NamedGroup::secp384r1,
    ] {
        assert!(groups.contains(&g), "{g:?} missing from {groups:?}");
    }
    let suites: Vec<CipherSuite> = p.cipher_suites.iter().map(|s| s.suite()).collect();
    for s in [
        CipherSuite::TLS13_AES_128_GCM_SHA256,
        CipherSuite::TLS13_AES_256_GCM_SHA384,
        CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
        CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
        CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
        CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
        CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
        CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
        CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
    ] {
        assert!(suites.contains(&s), "{s:?} missing from {suites:?}");
    }
}

#[test]
fn every_suite_group_and_certificate_handshakes() {
    let base = resincore_net::crypto_provider();
    let mut ran = 0;
    for &suite in &base.cipher_suites {
        let version = version_of(suite);
        for group in &base.kx_groups {
            if !group.usable_for_version(version) {
                continue;
            }
            for cert in CERTS {
                // A TLS 1.2 suite names its certificate type.
                if let SupportedCipherSuite::Tls12(s12) = suite {
                    let rsa = *cert == "rsa2048";
                    let suite_rsa = s12.sign.iter().any(|s| format!("{s:?}").starts_with("RSA"));
                    // The test server cannot sign TLS 1.2 handshakes with Ed25519 (no
                    // public CA issues Ed25519 server certificates either).
                    if rsa != suite_rsa || *cert == "ed25519" {
                        continue;
                    }
                }
                let p = only(&base, suite, group.name());
                let (got_suite, got_group, got_version) = exchange(p, server(), cert, cert)
                    .unwrap_or_else(|e| {
                        panic!("{:?} {:?} {cert}: {e}", suite.suite(), group.name())
                    });
                assert_eq!(got_suite, suite.suite());
                assert_eq!(got_group, group.name());
                assert_eq!(got_version, version);
                ran += 1;
            }
        }
    }
    assert!(ran >= 30, "only {ran} combinations ran");
}

#[test]
fn default_negotiation_is_tls13_with_post_quantum_key_exchange() {
    let p = resincore_net::crypto_provider();
    for cert in CERTS {
        let (_, group, version) = exchange(p.clone(), server(), cert, cert).unwrap();
        assert_eq!(version, ProtocolVersion::TLSv1_3, "{cert}");
        assert_eq!(group, NamedGroup::X25519MLKEM768, "{cert}");
    }
}

#[test]
fn certificate_from_an_untrusted_ca_is_rejected() {
    let p = resincore_net::crypto_provider();
    for (cert, ca) in [
        ("p256", "rsa2048"),
        ("rsa2048", "ed25519"),
        ("ed25519", "p384"),
    ] {
        let err = exchange(p.clone(), server(), cert, ca).unwrap_err();
        assert!(
            matches!(err, rustls::Error::InvalidCertificate(_)),
            "{cert} under {ca}: {err:?}"
        );
    }
}

#[test]
fn server_without_post_quantum_uses_the_x25519_share_without_a_retry() {
    let mut classic = rustls_graviola::default_provider();
    classic.kx_groups.retain(|g| g.name() == NamedGroup::X25519);
    let (_, group, _) = exchange(
        resincore_net::crypto_provider(),
        Arc::new(classic),
        "p256",
        "p256",
    )
    .unwrap();
    assert_eq!(group, NamedGroup::X25519);
}

#[test]
fn server_with_only_nist_curves_is_reached_through_hello_retry() {
    for name in [NamedGroup::secp256r1, NamedGroup::secp384r1] {
        let mut nist = rustls_graviola::default_provider();
        nist.kx_groups.retain(|g| g.name() == name);
        let (_, group, _) = exchange(
            resincore_net::crypto_provider(),
            Arc::new(nist),
            "rsa2048",
            "rsa2048",
        )
        .unwrap();
        assert_eq!(group, name);
    }
}

/// Bulk transfer with records of every size, through every suite: a body of pseudo-random
/// bytes in pseudo-random write sizes arrives intact, also across TLS 1.3 key updates.
#[test]
fn bulk_transfer_of_every_record_size_is_intact() {
    use std::io::{Read, Write};
    let base = resincore_net::crypto_provider();
    for &suite in &base.cipher_suites {
        let group = if matches!(suite, SupportedCipherSuite::Tls13(_)) {
            NamedGroup::X25519MLKEM768
        } else {
            NamedGroup::X25519
        };
        let cert = match suite {
            SupportedCipherSuite::Tls12(s) if format!("{:?}", s.sign[0]).starts_with("RSA") => {
                "rsa2048"
            }
            _ => "p256",
        };
        let mut client = ClientConnection::new(
            client_config(only(&base, suite, group), cert),
            ServerName::try_from("localhost").unwrap(),
        )
        .unwrap();
        let mut server = ServerConnection::new(server_config(server(), cert)).unwrap();
        pump(&mut client, &mut server).unwrap();
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut sent = Vec::new();
        let mut got = Vec::new();
        let mut buf = vec![0u8; 1 << 16];
        for round in 0..600 {
            let len = match round % 4 {
                0 => (next() % 40) as usize,
                1 => 16384 + (next() % 3) as usize - 1,
                _ => (next() % 70_000) as usize,
            };
            let chunk: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            sent.extend_from_slice(&chunk);
            // TLS 1.3 KeyUpdate from both sides now and then: the new keys must take over.
            if round % 97 == 96 && matches!(suite, SupportedCipherSuite::Tls13(_)) {
                server.refresh_traffic_keys().unwrap();
                client.refresh_traffic_keys().unwrap();
                pump(&mut client, &mut server).unwrap();
            }
            // rustls caps buffered outgoing TLS data, so hand it over in slices.
            let mut records = Vec::new();
            for piece in chunk.chunks(20_000) {
                server.writer().write_all(piece).unwrap();
                while server.wants_write() {
                    server.write_tls(&mut records).unwrap();
                }
            }
            let mut r = &records[..];
            while !r.is_empty() {
                client.read_tls(&mut r).unwrap();
                client
                    .process_new_packets()
                    .unwrap_or_else(|e| panic!("{:?} round {round}: {e}", suite.suite()));
                loop {
                    match client.reader().read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) => panic!("{e}"),
                    }
                }
            }
        }
        assert_eq!(got.len(), sent.len(), "{:?}", suite.suite());
        assert!(got == sent, "{:?}: corrupted", suite.suite());
    }
}

/// Many fresh handshakes per key exchange group: a share or secret that is wrong for some
/// keys (rare in a handful of handshakes) shows up as a failed handshake here.
#[test]
fn many_handshakes_per_group_agree() {
    let base = resincore_net::crypto_provider();
    let rounds: usize = std::env::var("RESINCORE_HANDSHAKE_ROUNDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    for group in &base.kx_groups {
        let mut p = (*base).clone();
        p.kx_groups.retain(|g| g.name() == group.name());
        p.cipher_suites
            .retain(|s| matches!(s, SupportedCipherSuite::Tls13(_)));
        let client_cfg = client_config(Arc::new(p), "p256");
        let server_cfg = server_config(server(), "p256");
        for round in 0..rounds {
            let mut client = ClientConnection::new(
                client_cfg.clone(),
                ServerName::try_from("localhost").unwrap(),
            )
            .unwrap();
            let mut server = ServerConnection::new(server_cfg.clone()).unwrap();
            pump(&mut client, &mut server)
                .unwrap_or_else(|e| panic!("{:?} round {round}: {e}", group.name()));
            assert!(!client.is_handshaking(), "{:?} round {round}", group.name());
        }
    }
}
