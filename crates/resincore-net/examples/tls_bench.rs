//! TLS handshake and bulk-transfer benchmark of the HTTPS crypto provider.
//!
//! Runs a rustls client on [`resincore_net::crypto_provider`] and a server on
//! `rustls-graviola` in one thread, with records passed in memory (no sockets, no network
//! noise), and times the client's share of the work separately from the total:
//!
//! - full handshakes (TLS 1.3, fresh connection each time, no resumption) per key exchange
//!   group and certificate type; the client's share includes key generation, the key
//!   exchange and certificate chain + `CertificateVerify` checks;
//! - bulk throughput: the server sends a body in 16 KiB writes and the client decrypts it,
//!   per cipher suite.
//!
//! ```text
//! cargo run --release -p resincore-net --example tls_bench [-- --quick]
//! ```

use std::hint::black_box;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{
    CipherSuite, ClientConfig, ClientConnection, NamedGroup, RootCertStore, ServerConfig,
    ServerConnection,
};

const PKI: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pki/");

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{PKI}{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
}

struct Pair {
    client: Arc<ClientConfig>,
    server: Arc<ServerConfig>,
}

fn configs(provider: Arc<CryptoProvider>, server: Arc<CryptoProvider>, cert: &str) -> Pair {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(read(&format!("{cert}-ca.der"))))
        .unwrap();
    let client = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut client = client;
    client.resumption = rustls::client::Resumption::disabled();
    let chain = vec![CertificateDer::from(read(&format!("{cert}-leaf.der")))];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(read(&format!(
        "{cert}-leaf.key.der"
    ))));
    let mut server = ServerConfig::builder_with_provider(server)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    server.send_tls13_tickets = 0;
    Pair {
        client: Arc::new(client),
        server: Arc::new(server),
    }
}

/// Moves records both ways until quiet; returns the time spent inside client calls.
fn pump(client: &mut ClientConnection, server: &mut ServerConnection) -> Duration {
    let mut in_client = Duration::ZERO;
    let mut buf = Vec::with_capacity(1 << 20);
    loop {
        let mut moved = false;
        while client.wants_write() {
            buf.clear();
            let t = Instant::now();
            client.write_tls(&mut buf).unwrap();
            in_client += t.elapsed();
            moved |= !buf.is_empty();
            let mut s = &buf[..];
            while !s.is_empty() {
                server.read_tls(&mut s).unwrap();
                server.process_new_packets().unwrap();
            }
        }
        while server.wants_write() {
            buf.clear();
            server.write_tls(&mut buf).unwrap();
            moved |= !buf.is_empty();
            let mut s = &buf[..];
            let t = Instant::now();
            while !s.is_empty() {
                client.read_tls(&mut s).unwrap();
                client.process_new_packets().unwrap();
            }
            in_client += t.elapsed();
        }
        if !moved {
            return in_client;
        }
    }
}

/// The server side, with private-key signing: `rustls-graviola` (pure Rust). Only the
/// client column measures the provider under test.
fn server_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls_graviola::default_provider())
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

fn restrict(base: &CryptoProvider, suite: CipherSuite, group: NamedGroup) -> Arc<CryptoProvider> {
    let mut p = base.clone();
    p.cipher_suites.retain(|s| s.suite() == suite);
    p.kx_groups.retain(|g| g.name() == group);
    assert!(
        !p.cipher_suites.is_empty() && !p.kx_groups.is_empty(),
        "{suite:?} / {group:?} not offered"
    );
    Arc::new(p)
}

fn handshake(base: &CryptoProvider, group: NamedGroup, cert: &str, runs: usize) {
    let pair = configs(
        restrict(base, CipherSuite::TLS13_AES_128_GCM_SHA256, group),
        server_provider(),
        cert,
    );
    let name = ServerName::try_from("localhost").unwrap();
    let mut total = Vec::with_capacity(runs);
    let mut client_only = Vec::with_capacity(runs);
    for _ in 0..runs + runs / 10 {
        let t = Instant::now();
        let mut c = ClientConnection::new(pair.client.clone(), name.clone()).unwrap();
        let mut s = ServerConnection::new(pair.server.clone()).unwrap();
        let start_client = t.elapsed();
        let in_client = pump(&mut c, &mut s);
        assert!(!c.is_handshaking());
        total.push(t.elapsed());
        client_only.push(in_client + start_client);
    }
    // Drop the warm-up runs.
    total.drain(..runs / 10);
    client_only.drain(..runs / 10);
    println!(
        "handshake  {:<16} {:<8} client {:>8.1} us   client+server {:>8.1} us",
        format!("{group:?}"),
        cert,
        median(client_only).as_secs_f64() * 1e6,
        median(total).as_secs_f64() * 1e6,
    );
}

fn throughput(base: &CryptoProvider, suite: CipherSuite, mib: usize) {
    let pair = configs(
        restrict(base, suite, NamedGroup::X25519),
        server_provider(),
        "p256",
    );
    let mut c = ClientConnection::new(
        pair.client.clone(),
        ServerName::try_from("localhost").unwrap(),
    )
    .unwrap();
    let mut s = ServerConnection::new(pair.server.clone()).unwrap();
    pump(&mut c, &mut s);
    let chunk = vec![0x5au8; 16 * 1024];
    let mut sink = vec![0u8; 64 * 1024];
    let mut records = Vec::with_capacity(17 * 1024);
    let (mut enc, mut dec) = (Duration::ZERO, Duration::ZERO);
    let total = mib * 1024 * 1024;
    let mut received = 0;
    while received < total {
        records.clear();
        let t = Instant::now();
        s.writer().write_all(&chunk).unwrap();
        while s.wants_write() {
            s.write_tls(&mut records).unwrap();
        }
        enc += t.elapsed();
        let t = Instant::now();
        let mut r = &records[..];
        while !r.is_empty() {
            c.read_tls(&mut r).unwrap();
            c.process_new_packets().unwrap();
            loop {
                match c.reader().read(&mut sink) {
                    Ok(0) => break,
                    Ok(n) => received += black_box(n),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => panic!("{e}"),
                }
            }
        }
        dec += t.elapsed();
    }
    let mbs = |d: Duration| total as f64 / d.as_secs_f64() / 1e6;
    println!(
        "bulk       {:<42} client decrypt {:>7.0} MB/s   (server encrypt {:>7.0} MB/s)",
        format!("{suite:?}"),
        mbs(dec),
        mbs(enc),
    );
}

fn main() {
    let quick = std::env::args().any(|a| a == "--quick");
    let (runs, mib) = if quick { (20, 8) } else { (300, 256) };
    let p = resincore_net::crypto_provider();
    let groups: Vec<_> = p.kx_groups.iter().map(|g| g.name()).collect();
    let suites: Vec<_> = p.cipher_suites.iter().map(|s| s.suite()).collect();
    println!("key exchange groups: {groups:?}");
    println!("cipher suites: {suites:?}");
    for group in [
        NamedGroup::X25519MLKEM768,
        NamedGroup::X25519,
        NamedGroup::secp256r1,
        NamedGroup::secp384r1,
    ] {
        handshake(&p, group, "p256", runs);
    }
    for cert in ["p384", "rsa2048", "ed25519"] {
        handshake(&p, NamedGroup::X25519, cert, runs);
    }
    for suite in [
        CipherSuite::TLS13_AES_128_GCM_SHA256,
        CipherSuite::TLS13_AES_256_GCM_SHA384,
        CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
    ] {
        throughput(&p, suite, mib);
    }
}
