//! A duplex byte pipe between two processes (phase-3 design §12.4).
//!
//! Both ends carry an ordered byte stream in each direction; framing is the caller's job
//! (`resincore-ipc` writes length-prefixed frames). Windows uses two anonymous pipes (one per
//! direction); Linux and macOS use an `AF_UNIX` `SOCK_STREAM` socket pair. Design §12.4 names
//! `SOCK_SEQPACKET` for Linux; a stream socket is used instead so that all three systems have
//! the same byte-stream semantics (a short read never drops the rest of a message), and
//! `SCM_RIGHTS` works on stream sockets too when wave B needs to send descriptors.

use std::io;

use crate::ffi;
use crate::handle::OsHandle;
#[cfg(windows)]
use crate::token::invalid;
use crate::token::parse_u64;

/// One end of a duplex byte pipe.
///
/// Reads take `&mut self`: an end has one reader. Writes take `&self`, so a writer thread can
/// share the end through an `Arc` or use [`try_clone`](Self::try_clone).
#[derive(Debug)]
pub struct OsPipe {
    #[cfg(windows)]
    read: OsHandle,
    #[cfg(windows)]
    write: OsHandle,
    #[cfg(unix)]
    sock: OsHandle,
}

/// Both ends of a new pipe: keep `parent`, pass `child` to the other process with
/// [`Command::pass_pipe`](crate::Command::pass_pipe).
#[derive(Debug)]
pub struct ChannelPair {
    /// The end that stays in this process.
    pub parent: OsPipe,
    /// The end for the other process.
    pub child: OsPipe,
}

impl ChannelPair {
    /// Creates a connected pair. Neither end is inheritable.
    pub fn new() -> io::Result<Self> {
        #[cfg(windows)]
        {
            let (a_read, b_write) = ffi::pipe()?;
            let (b_read, a_write) = ffi::pipe()?;
            Ok(Self {
                parent: OsPipe {
                    read: OsHandle(a_read),
                    write: OsHandle(a_write),
                },
                child: OsPipe {
                    read: OsHandle(b_read),
                    write: OsHandle(b_write),
                },
            })
        }
        #[cfg(unix)]
        {
            let (a, b) = ffi::socket_pair()?;
            Ok(Self {
                parent: OsPipe { sock: OsHandle(a) },
                child: OsPipe { sock: OsHandle(b) },
            })
        }
    }
}

impl OsPipe {
    /// Blocks until at least one byte arrives. `Ok(0)` means the other end is closed (every
    /// copy of it, including any held by a dead process) and nothing is left to read.
    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        {
            ffi::pipe_read(&self.read.0, buf)
        }
        #[cfg(unix)]
        {
            Ok(ffi::sock_recv(&self.sock.0, buf, false)?.unwrap_or(0))
        }
    }

    /// Reads without blocking: `Ok(None)` when no byte is ready yet, `Ok(Some(0))` at end of
    /// stream, `Ok(Some(n))` after reading `n` bytes.
    pub fn try_read(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        if buf.is_empty() {
            return Ok(Some(0));
        }
        #[cfg(windows)]
        {
            match ffi::pipe_available(&self.read.0)? {
                None => Ok(Some(0)),
                Some(0) => Ok(None),
                // Data is ready and this end has a single reader, so ReadFile returns at once.
                Some(n) => {
                    let take = n.min(buf.len());
                    buf.get_mut(..take)
                        .map_or(Ok(Some(0)), |b| ffi::pipe_read(&self.read.0, b).map(Some))
                }
            }
        }
        #[cfg(unix)]
        {
            ffi::sock_recv(&self.sock.0, buf, true)
        }
    }

    /// Writes all of `buf`, blocking while the pipe is full. Fails with
    /// [`io::ErrorKind::BrokenPipe`] once the other end is closed.
    pub fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            #[cfg(windows)]
            let n = ffi::pipe_write(&self.write.0, buf)?;
            #[cfg(unix)]
            let n = ffi::sock_send(&self.sock.0, buf)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "pipe took no bytes",
                ));
            }
            buf = buf.get(n..).unwrap_or_default();
        }
        Ok(())
    }

    /// A second handle to the same end.
    pub fn try_clone(&self) -> io::Result<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                read: self.read.try_clone()?,
                write: self.write.try_clone()?,
            })
        }
        #[cfg(unix)]
        {
            Ok(Self {
                sock: self.sock.try_clone()?,
            })
        }
    }

    /// Takes ownership of the end the parent passed with
    /// [`Command::pass_pipe`](crate::Command::pass_pipe); `token` is the string that call
    /// returned. Each token can be adopted once per process.
    pub fn from_arg(token: &str) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let (r, w) = token
                .split_once('.')
                .ok_or_else(|| invalid("malformed pipe token"))?;
            let (r, w) = (parse_u64(r)?, parse_u64(w)?);
            if r == w {
                return Err(invalid("malformed pipe token"));
            }
            Ok(Self {
                read: OsHandle::adopt(r)?,
                write: OsHandle::adopt(w)?,
            })
        }
        #[cfg(unix)]
        {
            Ok(Self {
                sock: OsHandle::adopt(parse_u64(token)?)?,
            })
        }
    }

    /// The handles that make up this end, in token order.
    pub(crate) fn into_handles(self) -> Vec<OsHandle> {
        #[cfg(windows)]
        {
            vec![self.read, self.write]
        }
        #[cfg(unix)]
        {
            vec![self.sock]
        }
    }
}

impl io::Read for OsPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        OsPipe::read(self, buf)
    }
}

impl io::Write for &OsPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        #[cfg(windows)]
        {
            ffi::pipe_write(&self.write.0, buf)
        }
        #[cfg(unix)]
        {
            ffi::sock_send(&self.sock.0, buf)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_flow_both_ways() {
        let ChannelPair {
            mut parent,
            mut child,
        } = ChannelPair::new().unwrap();
        parent.write_all(b"ping").unwrap();
        let mut buf = [0u8; 16];
        let mut got = Vec::new();
        while got.len() < 4 {
            let n = child.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, b"ping");
        // Through the `io::Write` impl this time.
        std::io::Write::write_all(&mut &child, b"pong").unwrap();
        got.clear();
        while got.len() < 4 {
            let n = parent.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, b"pong");
    }

    #[test]
    fn try_read_tells_empty_from_end_of_stream() {
        let ChannelPair { parent, mut child } = ChannelPair::new().unwrap();
        let mut buf = [0u8; 8];
        assert_eq!(child.try_read(&mut buf).unwrap(), None);
        parent.write_all(b"abc").unwrap();
        assert_eq!(child.try_read(&mut buf).unwrap(), Some(3));
        assert_eq!(&buf[..3], b"abc");
        assert_eq!(child.try_read(&mut buf).unwrap(), None);
        drop(parent);
        assert_eq!(child.try_read(&mut buf).unwrap(), Some(0));
        assert_eq!(child.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn data_written_before_close_is_still_read() {
        let ChannelPair { parent, mut child } = ChannelPair::new().unwrap();
        parent.write_all(b"last words").unwrap();
        drop(parent);
        let mut buf = [0u8; 4];
        let mut got = Vec::new();
        loop {
            let n = child.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, b"last words");
    }

    #[test]
    fn writing_to_a_closed_peer_is_broken_pipe() {
        let ChannelPair { parent, child } = ChannelPair::new().unwrap();
        drop(child);
        let err = parent.write_all(b"anyone?").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn a_large_write_crosses_the_pipe_buffer() {
        let ChannelPair { parent, mut child } = ChannelPair::new().unwrap();
        let data: Vec<u8> = (0..1_048_576u32).map(|i| (i % 251) as u8).collect();
        let expect = data.clone();
        let writer = std::thread::spawn(move || parent.write_all(&data));
        let mut got = Vec::with_capacity(expect.len());
        let mut buf = vec![0u8; 70_000];
        while got.len() < expect.len() {
            let n = child.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            got.extend_from_slice(&buf[..n]);
        }
        writer.join().unwrap().unwrap();
        assert!(got == expect);
    }

    #[test]
    fn from_arg_rejects_malformed_tokens() {
        for bad in ["", ".", "1.", ".1", "a.b", "8.8", "1.2.3", "-3"] {
            assert!(OsPipe::from_arg(bad).is_err(), "{bad:?}");
        }
    }
}
