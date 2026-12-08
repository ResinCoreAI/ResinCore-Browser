//! Idle keep-alive connections, shared by clones of one [`Client`](crate::Client).
//!
//! No background thread: expired connections are dropped only when the pool
//! is touched (checkout or checkin), and dropping the pool closes all of
//! them.

use std::fmt;
use std::io::{self, BufReader};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::conn::Stream;

/// Keep-alive connection pool settings (see [`Client::pool`](crate::Client::pool)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolConfig {
    /// Idle connections kept per `(scheme, host, port)`.
    pub max_idle_per_host: usize,
    /// Idle connections kept in total.
    pub max_idle_total: usize,
    /// How long an idle connection is kept. A shorter `Keep-Alive: timeout=`
    /// sent by the server takes precedence.
    pub idle_timeout: Duration,
    /// Requests sent on one connection before it is closed.
    pub max_requests_per_connection: u32,
}

impl Default for PoolConfig {
    fn default() -> Self {
        PoolConfig {
            max_idle_per_host: 2,
            max_idle_total: 16,
            idle_timeout: Duration::from_secs(60),
            max_requests_per_connection: 1000,
        }
    }
}

/// Which connections are interchangeable.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PoolKey {
    pub(crate) tls: bool,
    /// ASCII-lowercase domain or IP literal.
    pub(crate) host: String,
    pub(crate) port: u16,
}

/// An open connection with its read buffer.
pub(crate) struct Conn {
    pub(crate) reader: BufReader<Stream>,
    /// Requests already completed on this connection.
    pub(crate) requests: u32,
}

impl Conn {
    pub(crate) fn new(stream: Stream) -> Self {
        Conn {
            reader: BufReader::with_capacity(16 * 1024, stream),
            requests: 0,
        }
    }

    /// Whether an idle connection still looks usable: a non-blocking peek
    /// must report "no data yet". A closed connection reads as EOF or an
    /// error; unsolicited bytes on plain TCP mean the connection is out of
    /// sync. On TLS, pending bytes may be a session ticket or an alert, so
    /// the connection is kept and rustls decides when it is read.
    fn is_alive(&self) -> bool {
        let stream = self.reader.get_ref();
        let tcp = stream.tcp();
        if tcp.set_nonblocking(true).is_err() {
            return false;
        }
        let mut byte = [0u8; 1];
        let alive = match tcp.peek(&mut byte) {
            Err(e) => e.kind() == io::ErrorKind::WouldBlock,
            Ok(0) => false,
            Ok(_) => stream.is_tls(),
        };
        tcp.set_nonblocking(false).is_ok() && alive
    }
}

struct Idle {
    key: PoolKey,
    conn: Conn,
    since: Instant,
    timeout: Duration,
}

impl Idle {
    fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) >= self.timeout
    }
}

/// The idle connections. Oldest first, so the most recent is checked out
/// first (LIFO) and the oldest is evicted first.
pub(crate) struct Pool {
    config: PoolConfig,
    idle: Vec<Idle>,
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool")
            .field("config", &self.config)
            .field("idle", &self.idle.len())
            .finish()
    }
}

impl Pool {
    pub(crate) fn new(config: PoolConfig) -> Self {
        // `Vec::new` does not allocate until the first checkin.
        Pool {
            config,
            idle: Vec::new(),
        }
    }

    fn remove_expired(&mut self, now: Instant) {
        self.idle.retain(|i| !i.expired(now));
    }

    /// Take the most recently returned live connection for `key`.
    fn take(&mut self, key: &PoolKey) -> Option<Conn> {
        self.remove_expired(Instant::now());
        let i = self.idle.iter().rposition(|i| &i.key == key)?;
        Some(self.idle.remove(i).conn)
    }

    /// Return a connection. `server_timeout` is the `Keep-Alive: timeout=`
    /// the server announced, if any.
    fn put(&mut self, key: PoolKey, conn: Conn, server_timeout: Option<Duration>) {
        let now = Instant::now();
        self.remove_expired(now);
        let timeout = match server_timeout {
            Some(t) => t.min(self.config.idle_timeout),
            None => self.config.idle_timeout,
        };
        if timeout.is_zero()
            || self.config.max_idle_per_host == 0
            || self.config.max_idle_total == 0
            || conn.requests >= self.config.max_requests_per_connection
        {
            return; // dropped, i.e. closed
        }
        while self.idle.iter().filter(|i| i.key == key).count() >= self.config.max_idle_per_host {
            match self.idle.iter().position(|i| i.key == key) {
                Some(oldest) => drop(self.idle.remove(oldest)),
                None => break,
            }
        }
        while self.idle.len() >= self.config.max_idle_total {
            drop(self.idle.remove(0));
        }
        self.idle.push(Idle {
            key,
            conn,
            since: now,
            timeout,
        });
    }

    #[cfg(test)]
    pub(crate) fn idle_count(&self, key: &PoolKey) -> usize {
        self.idle.iter().filter(|i| &i.key == key).count()
    }
}

fn lock(pool: &Mutex<Pool>) -> MutexGuard<'_, Pool> {
    // Nothing panics while holding the lock, but a poisoned pool is still a
    // consistent list of connections.
    pool.lock().unwrap_or_else(|e| e.into_inner())
}

/// Check out a live idle connection for `key`. Dead ones are dropped. The
/// lock is not held while probing.
pub(crate) fn checkout(pool: &Mutex<Pool>, key: &PoolKey) -> Option<Conn> {
    loop {
        let conn = lock(pool).take(key)?;
        if conn.is_alive() {
            return Some(conn);
        }
    }
}

/// The pool's idle timeout (also used for idle HTTP/2 connections).
pub(crate) fn idle_timeout(pool: &Mutex<Pool>) -> Duration {
    lock(pool).config.idle_timeout
}

/// Return a connection after a complete, reusable exchange.
pub(crate) fn checkin(
    pool: &Mutex<Pool>,
    key: PoolKey,
    conn: Conn,
    server_timeout: Option<Duration>,
) {
    lock(pool).put(key, conn, server_timeout);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn key(host: &str, port: u16) -> PoolKey {
        PoolKey {
            tls: false,
            host: host.to_owned(),
            port,
        }
    }

    /// `n` connected client sockets plus the server ends (kept open).
    fn sockets(n: usize) -> (Vec<Conn>, Vec<TcpStream>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut clients = Vec::new();
        let mut servers = Vec::new();
        for _ in 0..n {
            clients.push(Conn::new(Stream::Plain(TcpStream::connect(addr).unwrap())));
            servers.push(listener.accept().unwrap().0);
        }
        (clients, servers)
    }

    #[test]
    fn enforces_idle_caps_and_lifo() {
        let config = PoolConfig {
            max_idle_per_host: 2,
            max_idle_total: 3,
            ..PoolConfig::default()
        };
        let mut pool = Pool::new(config);
        let (conns, _servers) = sockets(5);
        let mut ports = Vec::new();
        for c in conns {
            ports.push(c.reader.get_ref().tcp().local_addr().unwrap().port());
            pool.put(key("a", 1), c, None);
        }
        assert_eq!(pool.idle_count(&key("a", 1)), 2);
        // LIFO: the last one returned comes out first.
        let c = pool.take(&key("a", 1)).unwrap();
        assert_eq!(
            c.reader.get_ref().tcp().local_addr().unwrap().port(),
            ports[4]
        );
        pool.put(key("a", 1), c, None);

        let (more, _servers2) = sockets(3);
        for (i, c) in more.into_iter().enumerate() {
            pool.put(key("b", i as u16), c, None);
        }
        assert_eq!(pool.idle.len(), 3, "max_idle_total");
        assert_eq!(pool.idle_count(&key("a", 1)), 0, "oldest evicted first");
        assert!(pool.take(&key("c", 1)).is_none());
    }

    #[test]
    fn expiry_and_request_cap() {
        let mut pool = Pool::new(PoolConfig {
            idle_timeout: Duration::from_millis(30),
            max_requests_per_connection: 3,
            ..PoolConfig::default()
        });
        let (mut conns, _servers) = sockets(4);
        pool.put(key("a", 1), conns.pop().unwrap(), None);
        std::thread::sleep(Duration::from_millis(60));
        assert!(pool.take(&key("a", 1)).is_none(), "idle timeout");

        pool.put(key("a", 1), conns.pop().unwrap(), Some(Duration::ZERO));
        assert_eq!(pool.idle_count(&key("a", 1)), 0, "Keep-Alive: timeout=0");

        let mut capped = conns.pop().unwrap();
        capped.requests = 3;
        pool.put(key("a", 1), capped, None);
        assert_eq!(pool.idle_count(&key("a", 1)), 0, "request cap");

        pool.put(
            key("a", 1),
            conns.pop().unwrap(),
            Some(Duration::from_secs(3600)),
        );
        assert_eq!(pool.idle[0].timeout, Duration::from_millis(30));
    }

    #[test]
    fn probe_detects_closed_and_unsolicited_data() {
        use std::io::Write;
        let shared = Mutex::new(Pool::new(PoolConfig::default()));
        let (conns, servers) = sockets(3);
        let mut pairs = conns.into_iter().zip(servers);
        // Idle and open: usable, and blocking again afterwards.
        let (c, _s0) = pairs.next().unwrap();
        checkin(&shared, key("a", 1), c, None);
        let c = checkout(&shared, &key("a", 1)).unwrap();
        assert!(c.reader.get_ref().tcp().set_read_timeout(None).is_ok());
        drop(c);
        // Peer closed.
        let (c, s1) = pairs.next().unwrap();
        checkin(&shared, key("a", 1), c, None);
        drop(s1);
        std::thread::sleep(Duration::from_millis(50));
        assert!(checkout(&shared, &key("a", 1)).is_none());
        // Unsolicited bytes on plain TCP.
        let (c, mut s2) = pairs.next().unwrap();
        checkin(&shared, key("a", 1), c, None);
        s2.write_all(b"junk").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(checkout(&shared, &key("a", 1)).is_none());
    }
}
