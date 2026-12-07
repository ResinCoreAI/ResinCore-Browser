//! Opening TCP and TLS connections.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use resincore_url::Host;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use crate::Error;

/// A connected byte stream, plain or TLS.
pub(crate) enum Stream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Stream {
    /// The underlying TCP socket.
    pub(crate) fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => &s.sock,
        }
    }

    /// Whether this is a TLS stream.
    pub(crate) fn is_tls(&self) -> bool {
        matches!(self, Stream::Tls(_))
    }

    /// Set the read and write timeouts (again, for a reused connection).
    pub(crate) fn set_timeouts(&self, timeout: Duration) -> io::Result<()> {
        self.tcp().set_read_timeout(Some(timeout))?;
        self.tcp().set_write_timeout(Some(timeout))
    }

    /// Whether no decrypted bytes are left inside the TLS layer (always
    /// true for plain TCP). Bytes there would belong to no request, so the
    /// connection must not be reused.
    pub(crate) fn tls_drained(&mut self) -> bool {
        match self {
            Stream::Plain(_) => true,
            Stream::Tls(s) => match s.conn.process_new_packets() {
                Ok(state) => state.plaintext_bytes_to_read() == 0 && !state.peer_has_closed(),
                Err(_) => false,
            },
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

/// The rustls crypto provider every HTTPS connection uses: its cipher suites, key
/// exchange groups (hybrid post-quantum first) and signature verification algorithms.
///
/// Public so tests and benchmarks can build a server or client on the same provider.
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(crate::crypto::provider())
}

/// Process-wide TLS configuration, built on first HTTPS use so it costs
/// nothing at startup.
fn tls_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            let mut config = ClientConfig::builder_with_provider(crypto_provider())
                .with_safe_default_protocol_versions()
                .expect("the crypto provider supports the default protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Arc::new(config)
        })
        .clone()
}

fn resolve(host: &Host, port: u16) -> Result<Vec<SocketAddr>, Error> {
    let addrs: Vec<SocketAddr> = match host {
        Host::Ipv4(a) => vec![SocketAddr::from((*a, port))],
        Host::Ipv6(a) => vec![SocketAddr::from((*a, port))],
        Host::Domain(d) => (d.as_str(), port)
            .to_socket_addrs()
            .map_err(Error::Dns)?
            .collect(),
        Host::Opaque(_) | Host::Empty => return Err(Error::Protocol("URL has no network host")),
    };
    if addrs.is_empty() {
        return Err(Error::Dns(io::Error::new(
            io::ErrorKind::NotFound,
            "no addresses",
        )));
    }
    Ok(addrs)
}

/// Connect to `host:port`, trying each resolved address in turn.
pub(crate) fn connect(
    host: &Host,
    port: u16,
    tls: bool,
    timeout: Duration,
) -> Result<Stream, Error> {
    let mut last_err = None;
    let mut tcp = None;
    for addr in resolve(host, port)? {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let tcp = tcp.ok_or_else(|| {
        Error::Connect(last_err.unwrap_or_else(|| io::Error::other("connect failed")))
    })?;
    tcp.set_read_timeout(Some(timeout)).map_err(Error::Io)?;
    tcp.set_write_timeout(Some(timeout)).map_err(Error::Io)?;
    tcp.set_nodelay(true).map_err(Error::Io)?;
    if !tls {
        return Ok(Stream::Plain(tcp));
    }
    let name = crate::tls_server_name(host)?;
    let conn = ClientConnection::new(tls_config(), name).map_err(|e| Error::Tls(e.to_string()))?;
    Ok(Stream::Tls(Box::new(StreamOwned::new(conn, tcp))))
}
