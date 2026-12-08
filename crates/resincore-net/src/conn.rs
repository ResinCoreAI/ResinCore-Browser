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

    /// Whether TLS negotiated HTTP/2 through ALPN.
    pub(crate) fn is_h2(&self) -> bool {
        match self {
            Stream::Plain(_) => false,
            Stream::Tls(s) => s.conn.alpn_protocol() == Some(b"h2"),
        }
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

/// Which application protocols TLS offers through ALPN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Alpn {
    /// `h2`, then `http/1.1` (ADR 0030).
    H2AndHttp1,
    /// `http/1.1` only (HTTP/2 disabled, the server asked for HTTP/1.1, or
    /// WebSocket).
    Http1,
}

/// The crypto provider every TLS connection and every random value uses.
pub(crate) fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    static PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    PROVIDER
        .get_or_init(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .clone()
}

/// Fill `buf` from the provider's secure random source.
pub(crate) fn random(buf: &mut [u8]) -> Result<(), Error> {
    crypto_provider()
        .secure_random
        .fill(buf)
        .map_err(|_| Error::Tls("no secure random source".into()))
}

fn build_config(roots: RootCertStore, alpn: Alpn) -> Arc<ClientConfig> {
    let mut config = ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs provider supports the default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = match alpn {
        Alpn::H2AndHttp1 => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        Alpn::Http1 => vec![b"http/1.1".to_vec()],
    };
    Arc::new(config)
}

/// Process-wide TLS configurations, built on first HTTPS use so they cost
/// nothing at startup.
fn tls_config(alpn: Alpn) -> Arc<ClientConfig> {
    #[cfg(test)]
    if let Some(roots) = test_roots::get() {
        return build_config(roots, alpn);
    }
    static H2: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    static H1: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let cell = match alpn {
        Alpn::H2AndHttp1 => &H2,
        Alpn::Http1 => &H1,
    };
    cell.get_or_init(|| {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        build_config(roots, alpn)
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

/// Connect to `host:port`, trying each resolved address in turn. A TLS
/// handshake is completed here, so the ALPN result is known (see
/// [`Stream::is_h2`]).
pub(crate) fn connect(
    host: &Host,
    port: u16,
    tls: bool,
    timeout: Duration,
    alpn: Alpn,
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
    let mut tcp = tcp.ok_or_else(|| {
        Error::Connect(last_err.unwrap_or_else(|| io::Error::other("connect failed")))
    })?;
    tcp.set_read_timeout(Some(timeout)).map_err(Error::Io)?;
    tcp.set_write_timeout(Some(timeout)).map_err(Error::Io)?;
    tcp.set_nodelay(true).map_err(Error::Io)?;
    if !tls {
        return Ok(Stream::Plain(tcp));
    }
    let name = crate::tls_server_name(host)?;
    let mut conn =
        ClientConnection::new(tls_config(alpn), name).map_err(|e| Error::Tls(e.to_string()))?;
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp).map_err(Error::Io)?;
    }
    Ok(Stream::Tls(Box::new(StreamOwned::new(conn, tcp))))
}

/// Unit tests trust their own CA on the current thread only.
#[cfg(test)]
pub(crate) mod test_roots {
    use std::cell::RefCell;

    use rustls::RootCertStore;

    thread_local! {
        static ROOTS: RefCell<Option<RootCertStore>> = const { RefCell::new(None) };
    }

    pub(crate) fn set(roots: Option<RootCertStore>) {
        ROOTS.with(|r| *r.borrow_mut() = roots);
    }

    pub(crate) fn get() -> Option<RootCertStore> {
        ROOTS.with(|r| r.borrow().clone())
    }
}
