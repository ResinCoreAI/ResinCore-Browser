//! A connection that one thread reads while other threads write (ADR 0030).
//!
//! The TCP socket is cloned: the read side blocks in `read` without
//! holding any lock, and writers serialize on the write side. For TLS both
//! sides share one `rustls::ClientConnection` behind a mutex that is held
//! only while bytes are moved in or out of it, never across a blocking
//! socket read. Lock order, everywhere: reader → TLS → writer (and callers
//! that hold their own protocol state lock take it before all of these).

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rustls::ClientConnection;

use crate::conn::Stream;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct ReadSide {
    sock: TcpStream,
    /// TLS records read from the socket but not yet taken by rustls.
    raw: Vec<u8>,
    eof: bool,
}

/// See the module documentation.
pub(crate) struct Transport {
    tls: Option<Mutex<ClientConnection>>,
    reader: Mutex<ReadSide>,
    writer: Mutex<TcpStream>,
}

impl Transport {
    /// Split a connected stream. Bytes already decrypted inside the TLS
    /// session stay there and are read first.
    pub(crate) fn new(stream: Stream) -> io::Result<Transport> {
        match stream {
            Stream::Plain(sock) => Transport::from_parts(None, sock),
            Stream::Tls(s) => {
                let s = *s;
                Transport::from_parts(Some(s.conn), s.sock)
            }
        }
    }

    pub(crate) fn from_parts(tls: Option<ClientConnection>, sock: TcpStream) -> io::Result<Self> {
        let read = sock.try_clone()?;
        Ok(Transport {
            tls: tls.map(Mutex::new),
            reader: Mutex::new(ReadSide {
                sock: read,
                raw: Vec::new(),
                eof: false,
            }),
            writer: Mutex::new(sock),
        })
    }

    /// Set the read timeout (it applies to the shared socket).
    pub(crate) fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        lock(&self.writer).set_read_timeout(t)
    }

    /// Close both directions: a blocked `read` returns.
    pub(crate) fn shutdown(&self) {
        let _ = lock(&self.writer).shutdown(Shutdown::Both);
    }

    /// Read decrypted bytes. `Ok(0)` is the end of the stream. Only one
    /// thread reads at a time (others wait).
    pub(crate) fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut rs = lock(&self.reader);
        let Some(tls) = &self.tls else {
            return rs.sock.read(buf);
        };
        let mut tmp = [0u8; 16 * 1024];
        loop {
            {
                let mut t = lock(tls);
                match t.reader().read(buf) {
                    Ok(n) => return Ok(n),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
                if !rs.raw.is_empty() || rs.eof {
                    let ReadSide { raw, eof, .. } = &mut *rs;
                    let fed = if *eof && raw.is_empty() {
                        t.read_tls(&mut &[][..])
                    } else {
                        t.read_tls(&mut &raw[..])
                    }?;
                    raw.drain(..fed);
                    let processed = t.process_new_packets();
                    if t.wants_write() {
                        // Alerts and post-handshake replies.
                        let mut w = lock(&self.writer);
                        while t.wants_write() {
                            if t.write_tls(&mut *w).is_err() {
                                break;
                            }
                        }
                    }
                    if let Err(e) = processed {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                    }
                    if *eof && raw.is_empty() {
                        // rustls now knows about the EOF: the next read
                        // returns 0 (close_notify) or UnexpectedEof.
                        return match t.reader().read(buf) {
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
                            other => other,
                        };
                    }
                    continue;
                }
            }
            let n = rs.sock.read(&mut tmp)?;
            if n == 0 {
                rs.eof = true;
            } else {
                rs.raw.extend_from_slice(&tmp[..n]);
            }
        }
    }

    /// Write all of `data` (encrypted for TLS) and flush.
    pub(crate) fn write_all(&self, data: &[u8]) -> io::Result<()> {
        let Some(tls) = &self.tls else {
            let mut w = lock(&self.writer);
            w.write_all(data)?;
            return w.flush();
        };
        let mut t = lock(tls);
        let mut w = lock(&self.writer);
        let mut off = 0;
        while off < data.len() {
            let n = t.writer().write(&data[off..])?;
            off += n;
            let mut moved = false;
            while t.wants_write() {
                t.write_tls(&mut *w)?;
                moved = true;
            }
            if n == 0 && !moved {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "TLS session accepts no more data",
                ));
            }
        }
        while t.wants_write() {
            t.write_tls(&mut *w)?;
        }
        w.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn plain_read_while_writing_from_another_thread() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 5];
            s.read_exact(&mut buf).unwrap();
            s.write_all(&buf).unwrap();
        });
        let t = Arc::new(Transport::new(Stream::Plain(TcpStream::connect(addr).unwrap())).unwrap());
        let reader = {
            let t = t.clone();
            thread::spawn(move || {
                let mut got = Vec::new();
                let mut buf = [0u8; 8];
                loop {
                    let n = t.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    got.extend_from_slice(&buf[..n]);
                }
                got
            })
        };
        t.write_all(b"hello").unwrap();
        server.join().unwrap();
        assert_eq!(reader.join().unwrap(), b"hello");
    }
}
