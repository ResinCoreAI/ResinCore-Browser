//! Blocking driver for [`Connection`] (ADR 0030): one reader thread per
//! connection feeds received bytes in; request threads write their frames
//! themselves and wait for their stream on a condition variable.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use super::{Config, Connection, Poll, RequestHead, ResponseHead, SendError, StreamError};
use crate::Error;
use crate::pool::PoolKey;
use crate::transport::Transport;

/// Stack size of the reader thread.
const READER_STACK: usize = 256 * 1024;
/// Origins with an HTTP/2 connection (or a remembered HTTP/1.1 answer) kept
/// by one client.
const MAX_ORIGINS: usize = 64;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct State {
    conn: Connection,
    /// The transport failed or was shut down.
    dead: bool,
}

struct Shared {
    state: Mutex<State>,
    cond: Condvar,
    transport: Transport,
}

impl Shared {
    /// Send whatever the connection has queued. A write failure kills the
    /// connection.
    fn flush(&self, st: &mut State) {
        if st.dead || !st.conn.has_output() {
            return;
        }
        let out = st.conn.take_output();
        if self.transport.write_all(&out).is_err() {
            st.dead = true;
            st.conn.transport_closed();
            self.transport.shutdown();
            self.cond.notify_all();
        }
    }
}

/// How an HTTP/2 request failed.
pub(crate) enum H2Failure {
    /// The server did not process it (or it never left): safe to send again.
    Refused,
    /// The connection ended before any response head arrived: safe to send
    /// again if the method is idempotent.
    LostBeforeResponse(Error),
    /// The server wants HTTP/1.1 for this origin.
    Http1Required,
    /// Anything else.
    Failed(Error),
}

/// One HTTP/2 connection; dropping the last handle closes it.
pub(crate) struct H2Conn {
    shared: Arc<Shared>,
}

impl H2Conn {
    /// Send the preface and start the reader thread. The reader exits on
    /// EOF, on a connection error, or after `idle` without traffic while no
    /// stream is open.
    pub(crate) fn start(
        transport: Transport,
        config: Config,
        idle: Duration,
    ) -> Result<H2Conn, Error> {
        transport
            .set_read_timeout(Some(idle.max(Duration::from_millis(10))))
            .map_err(Error::Io)?;
        let mut conn = Connection::new(config);
        transport
            .write_all(&conn.take_output())
            .map_err(Error::Io)?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State { conn, dead: false }),
            cond: Condvar::new(),
            transport,
        });
        let reader = shared.clone();
        thread::Builder::new()
            .name("resincore-h2".into())
            .stack_size(READER_STACK)
            .spawn(move || read_loop(&reader))
            .map_err(Error::Io)?;
        Ok(H2Conn { shared })
    }

    /// Whether new requests may go on this connection.
    pub(crate) fn is_usable(&self) -> bool {
        let st = lock(&self.shared.state);
        !st.dead && st.conn.is_usable()
    }

    /// Send one request and read the whole response. When `discard_body`
    /// is true for the status, the stream is cancelled as soon as the head
    /// arrives and the body is empty.
    pub(crate) fn request(
        &self,
        head: &RequestHead<'_>,
        body: Option<Vec<u8>>,
        head_request: bool,
        discard_body: &dyn Fn(u16) -> bool,
        timeout: Duration,
        max_body: usize,
    ) -> Result<(ResponseHead, Vec<u8>), H2Failure> {
        let sh = &*self.shared;
        let deadline = Instant::now() + timeout;
        let timed_out = || {
            Error::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP/2 response timed out",
            ))
        };
        let mut st = lock(&sh.state);
        let id = loop {
            if st.dead {
                return Err(H2Failure::Refused);
            }
            match st.conn.send_request(head, body.clone(), head_request) {
                Ok(id) => break id,
                Err(SendError::Closed) => return Err(H2Failure::Refused),
                Err(SendError::HeadersTooLarge) => {
                    return Err(H2Failure::Failed(Error::InvalidHeader));
                }
                Err(SendError::Busy) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(H2Failure::Failed(timed_out()));
                    }
                    st = sh
                        .cond
                        .wait_timeout(st, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            }
        };
        sh.flush(&mut st);
        let mut response: Option<ResponseHead> = None;
        let mut data = Vec::new();
        loop {
            match st.conn.poll(id) {
                Poll::Pending => {
                    sh.flush(&mut st);
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        st.conn.cancel(id);
                        sh.flush(&mut st);
                        sh.cond.notify_all(); // a stream slot is free
                        return Err(H2Failure::Failed(timed_out()));
                    }
                    st = sh
                        .cond
                        .wait_timeout(st, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                Poll::Head(h) => {
                    let discard = discard_body(h.status);
                    response = Some(h);
                    if discard {
                        st.conn.cancel(id);
                        sh.flush(&mut st);
                        sh.cond.notify_all(); // a stream slot is free
                        break;
                    }
                }
                Poll::Data(d) => {
                    if data.len() + d.len() > max_body {
                        st.conn.cancel(id);
                        sh.flush(&mut st);
                        sh.cond.notify_all(); // a stream slot is free
                        return Err(H2Failure::Failed(Error::BodyTooLarge));
                    }
                    data.extend_from_slice(&d);
                }
                Poll::End => break,
                Poll::Failed(e) => {
                    sh.flush(&mut st);
                    return Err(classify(e, response.is_some()));
                }
            }
        }
        sh.flush(&mut st);
        // Interim heads are skipped by the connection, so this is the final one.
        let response = response.ok_or(H2Failure::Failed(Error::Protocol(
            "HTTP/2 response without head",
        )))?;
        Ok((response, data))
    }
}

fn classify(e: StreamError, response_started: bool) -> H2Failure {
    if e.wants_http1() {
        return H2Failure::Http1Required;
    }
    match e {
        StreamError::Refused => H2Failure::Refused,
        StreamError::Connection(_) if !response_started => {
            H2Failure::LostBeforeResponse(Error::Io(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "HTTP/2 connection closed before the response",
            )))
        }
        StreamError::Connection(_) => H2Failure::Failed(Error::Protocol("HTTP/2 connection error")),
        StreamError::Reset(_) => {
            H2Failure::Failed(Error::Protocol("HTTP/2 stream reset by server"))
        }
        StreamError::HeaderListTooLarge => {
            H2Failure::Failed(Error::Protocol("too many header fields"))
        }
        StreamError::Protocol(..) => H2Failure::Failed(Error::Protocol("HTTP/2 protocol error")),
    }
}

impl Drop for H2Conn {
    fn drop(&mut self) {
        let sh = &*self.shared;
        let mut st = lock(&sh.state);
        if !st.dead {
            st.conn.close();
            sh.flush(&mut st);
            st.dead = true;
        }
        drop(st);
        sh.transport.shutdown();
    }
}

fn read_loop(sh: &Shared) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let r = sh.transport.read(&mut buf);
        let mut st = lock(&sh.state);
        if st.dead {
            break;
        }
        match r {
            Ok(0) => {
                st.conn.transport_closed();
                st.dead = true;
            }
            Ok(n) => {
                let _ = st.conn.receive(&buf[..n]);
                sh.flush(&mut st);
                if st.conn.closed().is_some() {
                    st.dead = true;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if st.conn.is_idle() {
                    st.conn.close();
                    sh.flush(&mut st);
                    st.dead = true;
                }
            }
            Err(_) => {
                st.conn.transport_closed();
                st.dead = true;
            }
        }
        sh.cond.notify_all();
        if st.dead {
            break;
        }
    }
    sh.transport.shutdown();
}

// ---------------------------------------------------------------------------
// Per-client registry of HTTP/2 connections

enum Slot {
    /// A thread is connecting; others wait for it rather than open a second
    /// connection to the same origin.
    Connecting,
    Ready(Arc<H2Conn>),
    /// ALPN chose HTTP/1.1, or the server asked for it.
    Http1,
}

/// What [`H2Pool::get`] found.
pub(crate) enum Lookup {
    Ready(Arc<H2Conn>),
    /// The caller must connect and then call [`H2Pool::ready`],
    /// [`H2Pool::http1`] or [`H2Pool::abandon`].
    Connect,
    Http1,
}

/// HTTP/2 connections by origin, shared by clones of one client.
#[derive(Default)]
pub(crate) struct H2Pool {
    slots: Mutex<HashMap<PoolKey, Slot>>,
    cond: Condvar,
}

impl std::fmt::Debug for H2Pool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("H2Pool")
            .field("origins", &lock(&self.slots).len())
            .finish()
    }
}

impl H2Pool {
    pub(crate) fn get(&self, key: &PoolKey, timeout: Duration) -> Lookup {
        let deadline = Instant::now() + timeout;
        let mut slots = lock(&self.slots);
        loop {
            match slots.get(key) {
                Some(Slot::Ready(c)) if c.is_usable() => return Lookup::Ready(c.clone()),
                Some(Slot::Http1) => return Lookup::Http1,
                Some(Slot::Connecting) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Lookup::Connect; // give up waiting; open our own
                    }
                    slots = self
                        .cond
                        .wait_timeout(slots, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                Some(Slot::Ready(_)) | None => {
                    if slots.len() >= MAX_ORIGINS {
                        slots.retain(|_, s| !matches!(s, Slot::Ready(c) if !c.is_usable()));
                        if slots.len() >= MAX_ORIGINS {
                            if let Some(k) = slots
                                .iter()
                                .find(|(_, s)| !matches!(s, Slot::Connecting))
                                .map(|(k, _)| k.clone())
                            {
                                slots.remove(&k);
                            }
                        }
                    }
                    slots.insert(key.clone(), Slot::Connecting);
                    return Lookup::Connect;
                }
            }
        }
    }

    pub(crate) fn ready(&self, key: &PoolKey, conn: Arc<H2Conn>) {
        lock(&self.slots).insert(key.clone(), Slot::Ready(conn));
        self.cond.notify_all();
    }

    pub(crate) fn http1(&self, key: &PoolKey) {
        lock(&self.slots).insert(key.clone(), Slot::Http1);
        self.cond.notify_all();
    }

    /// The connect attempt failed: let a waiting thread try.
    pub(crate) fn abandon(&self, key: &PoolKey) {
        let mut slots = lock(&self.slots);
        if matches!(slots.get(key), Some(Slot::Connecting)) {
            slots.remove(key);
        }
        drop(slots);
        self.cond.notify_all();
    }

    /// Forget a connection that failed (if it is still the registered one).
    pub(crate) fn remove(&self, key: &PoolKey, conn: &Arc<H2Conn>) {
        let mut slots = lock(&self.slots);
        if matches!(slots.get(key), Some(Slot::Ready(c)) if Arc::ptr_eq(c, conn)) {
            slots.remove(key);
        }
    }
}
