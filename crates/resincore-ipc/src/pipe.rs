//! Frames over an OS pipe between processes (phase-3 design §12.4, wave B).
//!
//! One [`OsPipe`] carries the channels of one child process: a renderer process hosts every
//! tab of its site, each tab a channel of its own, and the network process has one channel.
//! Every unit on the pipe starts with a little-endian `u32` tag:
//!
//! - bit 31 clear: a frame of channel (route) `tag`, then the frame exactly as
//!   [`Loopback`](crate::Loopback) carries it (`u32 length | u16 interface | u16 message id |
//!   payload`), checked the same way: the length is at most [`MAX_FRAME_PAYLOAD`] and the
//!   interface must be known.
//! - bit 31 set: a piece of a blob for route `tag & MAX_ROUTE`, then `u32 shm | u32 total |
//!   u32 len | len bytes` (`len` ≤ [`MAX_FRAME_PAYLOAD`]). The pieces of one blob are sent one
//!   after another and the receiver hands over the whole blob (at most the `max_blob` it was
//!   made with). Blobs carry the bytes a message names with a shared-memory id
//!   ([`Bytes::Shared`](crate::renderer::Bytes::Shared)): the platform passes handles only when
//!   a child starts, so large bodies cross the pipe just before the message that names them.
//!
//! Anything else (an unknown interface, a length over the limit, a frame in the middle of a
//! blob, a blob longer than allowed, end of stream inside a unit) ends the stream with
//! [`TransportError::BadFrame`] or [`TransportError::Closed`]: the peer is treated as broken.
//!
//! [`PipeReader`] / [`PipeWriter`] are the blocking ends a child uses on its main thread.
//! [`PipeReceiver`] runs a reader on its own thread and queues what arrives (bounded, so a
//! flooding peer blocks in its writes); [`PipeSender`] queues writes for a writer thread (bounded
//! in bytes, so the browser never blocks on a peer that stopped reading). [`PipeTransport`] is a
//! [`Transport`] for one route built from the two.

use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::thread;
use std::time::Duration;

use resincore_platform::OsPipe;

use crate::transport::{
    FRAME_HEADER_LEN, Frame, FrameHeader, MAX_FRAME_PAYLOAD, Message, Transport, TransportError,
};

/// Largest route (channel) number; bit 31 of a tag marks a blob piece.
pub const MAX_ROUTE: u32 = 0x7FFF_FFFF;
/// Largest blob any receiver accepts (the largest subresource body, 16 MiB).
pub const MAX_BLOB_LEN: usize = 16 << 20;
/// Most received units a [`PipeReceiver`] queues before its reader thread waits.
pub const MAX_QUEUED_UNITS: usize = 1024;
/// Most bytes a [`PipeSender`] queues; past it a send fails (the peer stopped reading).
pub const MAX_QUEUED_BYTES: usize = 64 << 20;

const BLOB_BIT: u32 = 0x8000_0000;
const BLOB_HEADER_LEN: usize = 12;

/// Called from a reader thread whenever something arrives (to wake an event loop).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// One unit received from a pipe.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Incoming {
    /// A frame of channel `route`.
    Frame {
        /// Channel.
        route: u32,
        /// The frame (framing already checked; the payload is not decoded).
        frame: Frame,
    },
    /// A whole blob for channel `route`, named `shm` by the message that follows it.
    Blob {
        /// Channel.
        route: u32,
        /// Id the sender's message uses for these bytes.
        shm: u32,
        /// The bytes.
        bytes: Vec<u8>,
    },
}

fn write_error(e: &io::Error) -> TransportError {
    match e.kind() {
        io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::NotConnected
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::WriteZero => TransportError::Closed,
        _ => TransportError::Os,
    }
}

/// Appends the wire form of `frame` on `route` to `out`.
fn encode_frame_unit(route: u32, frame: &Frame, out: &mut Vec<u8>) -> Result<(), TransportError> {
    if route > MAX_ROUTE || frame.payload.len() > MAX_FRAME_PAYLOAD {
        return Err(TransportError::BadFrame);
    }
    let head = FrameHeader {
        len: frame.payload.len(),
        interface: frame.interface,
        message: frame.message,
    };
    out.reserve(4 + FRAME_HEADER_LEN + frame.payload.len());
    out.extend_from_slice(&route.to_le_bytes());
    out.extend_from_slice(&head.to_bytes());
    out.extend_from_slice(&frame.payload);
    Ok(())
}

/// The wire units of blob `shm` on `route`, one per piece.
fn encode_blob_units(route: u32, shm: u32, bytes: &[u8]) -> Result<Vec<Vec<u8>>, TransportError> {
    if route > MAX_ROUTE || bytes.len() > MAX_BLOB_LEN {
        return Err(TransportError::BadFrame);
    }
    let total = u32::try_from(bytes.len()).map_err(|_| TransportError::BadFrame)?;
    let pieces: Vec<&[u8]> = if bytes.is_empty() {
        vec![bytes]
    } else {
        bytes.chunks(MAX_FRAME_PAYLOAD).collect()
    };
    let mut units = Vec::with_capacity(pieces.len());
    for piece in pieces {
        let len = u32::try_from(piece.len()).map_err(|_| TransportError::BadFrame)?;
        let mut unit = Vec::with_capacity(4 + BLOB_HEADER_LEN + piece.len());
        unit.extend_from_slice(&(route | BLOB_BIT).to_le_bytes());
        unit.extend_from_slice(&shm.to_le_bytes());
        unit.extend_from_slice(&total.to_le_bytes());
        unit.extend_from_slice(&len.to_le_bytes());
        unit.extend_from_slice(piece);
        units.push(unit);
    }
    Ok(units)
}

/// The blocking writing end of a pipe.
pub struct PipeWriter {
    pipe: OsPipe,
    wire: Vec<u8>,
}

impl fmt::Debug for PipeWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PipeWriter")
    }
}

impl PipeWriter {
    /// Writes to `pipe`.
    pub fn new(pipe: OsPipe) -> PipeWriter {
        PipeWriter {
            pipe,
            wire: Vec::new(),
        }
    }

    /// Sends `frame` on `route`, blocking while the pipe is full.
    pub fn send(&mut self, route: u32, frame: &Frame) -> Result<(), TransportError> {
        self.wire.clear();
        encode_frame_unit(route, frame, &mut self.wire)?;
        self.pipe.write_all(&self.wire).map_err(|e| write_error(&e))
    }

    /// Encodes and sends `msg` on `route`.
    pub fn send_message<M: Message>(&mut self, route: u32, msg: &M) -> Result<(), TransportError> {
        let frame = Frame::from_message(msg)?;
        self.send(route, &frame)
    }

    /// Sends the bytes a following message names `shm`.
    pub fn send_blob(&mut self, route: u32, shm: u32, bytes: &[u8]) -> Result<(), TransportError> {
        for unit in encode_blob_units(route, shm, bytes)? {
            self.pipe.write_all(&unit).map_err(|e| write_error(&e))?;
        }
        Ok(())
    }
}

struct Partial {
    route: u32,
    shm: u32,
    total: usize,
    bytes: Vec<u8>,
}

/// The blocking reading end of a pipe; checks every unit (see the module docs).
pub struct PipeReader {
    pipe: OsPipe,
    max_blob: usize,
    partial: Option<Partial>,
}

impl fmt::Debug for PipeReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PipeReader")
    }
}

impl PipeReader {
    /// Reads from `pipe`, accepting blobs of at most `max_blob` bytes (0: no blobs).
    pub fn new(pipe: OsPipe, max_blob: usize) -> PipeReader {
        PipeReader {
            pipe,
            max_blob: max_blob.min(MAX_BLOB_LEN),
            partial: None,
        }
    }

    /// Blocks until a whole unit arrives. [`TransportError::Closed`] at end of stream,
    /// [`TransportError::BadFrame`] for anything malformed; after an error the stream is not
    /// usable any more.
    pub fn read(&mut self) -> Result<Incoming, TransportError> {
        loop {
            let mut tag = [0u8; 4];
            self.fill(&mut tag)?;
            let tag = u32::from_le_bytes(tag);
            if tag & BLOB_BIT == 0 {
                if self.partial.is_some() {
                    return Err(TransportError::BadFrame);
                }
                let mut head = [0u8; FRAME_HEADER_LEN];
                self.fill(&mut head)?;
                let h = FrameHeader::parse(head).map_err(|_| TransportError::BadFrame)?;
                let mut payload = vec![0u8; h.len];
                self.fill(&mut payload)?;
                return Ok(Incoming::Frame {
                    route: tag,
                    frame: Frame {
                        interface: h.interface,
                        message: h.message,
                        payload,
                    },
                });
            }
            let route = tag & MAX_ROUTE;
            let mut head = [0u8; BLOB_HEADER_LEN];
            self.fill(&mut head)?;
            let [s0, s1, s2, s3, t0, t1, t2, t3, l0, l1, l2, l3] = head;
            let shm = u32::from_le_bytes([s0, s1, s2, s3]);
            let total = usize::try_from(u32::from_le_bytes([t0, t1, t2, t3]))
                .map_err(|_| TransportError::BadFrame)?;
            let len = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3]))
                .map_err(|_| TransportError::BadFrame)?;
            if len > MAX_FRAME_PAYLOAD || total > self.max_blob {
                return Err(TransportError::BadFrame);
            }
            let mut part = match self.partial.take() {
                Some(p) if p.route == route && p.shm == shm && p.total == total => p,
                Some(_) => return Err(TransportError::BadFrame),
                None => Partial {
                    route,
                    shm,
                    total,
                    bytes: Vec::with_capacity(total.min(MAX_FRAME_PAYLOAD)),
                },
            };
            let start = part.bytes.len();
            let end = start.checked_add(len).ok_or(TransportError::BadFrame)?;
            if end > total {
                return Err(TransportError::BadFrame);
            }
            part.bytes.resize(end, 0);
            match part.bytes.get_mut(start..end) {
                Some(dst) => self.fill(dst)?,
                None => return Err(TransportError::BadFrame),
            }
            if part.bytes.len() == part.total {
                return Ok(Incoming::Blob {
                    route,
                    shm,
                    bytes: part.bytes,
                });
            }
            self.partial = Some(part);
        }
    }

    fn fill(&mut self, buf: &mut [u8]) -> Result<(), TransportError> {
        let mut at = 0;
        while at < buf.len() {
            let Some(rest) = buf.get_mut(at..) else {
                break;
            };
            match self.pipe.read(rest) {
                Ok(0) => return Err(TransportError::Closed),
                Ok(n) => at += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    return Err(match write_error(&e) {
                        TransportError::Closed => TransportError::Closed,
                        _ => TransportError::Os,
                    });
                }
            }
        }
        Ok(())
    }
}

/// A [`PipeReader`] on its own thread: units wait in a bounded queue. The last item is always
/// an error (end of stream or a broken unit); then the thread ends.
pub struct PipeReceiver {
    rx: Receiver<Result<Incoming, TransportError>>,
}

impl fmt::Debug for PipeReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PipeReceiver")
    }
}

impl PipeReceiver {
    /// Starts the reader thread; `wake` is called after each queued item.
    pub fn spawn(mut reader: PipeReader, wake: Option<Waker>) -> io::Result<PipeReceiver> {
        let (tx, rx): (SyncSender<Result<Incoming, TransportError>>, _) =
            mpsc::sync_channel(MAX_QUEUED_UNITS);
        thread::Builder::new()
            .name("resincore-ipc-read".into())
            .spawn(move || {
                loop {
                    let item = reader.read();
                    let end = item.is_err();
                    if tx.send(item).is_err() {
                        break;
                    }
                    if let Some(w) = &wake {
                        w();
                    }
                    if end {
                        break;
                    }
                }
            })?;
        Ok(PipeReceiver { rx })
    }

    /// The next unit if one is queued. Once the stream has ended this keeps returning
    /// `Some(Err(TransportError::Closed))`.
    pub fn try_recv(&self) -> Option<Result<Incoming, TransportError>> {
        match self.rx.try_recv() {
            Ok(item) => Some(item),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(TransportError::Closed)),
        }
    }

    /// Blocks until a unit arrives.
    pub fn recv(&self) -> Result<Incoming, TransportError> {
        self.rx.recv().unwrap_or(Err(TransportError::Closed))
    }

    /// Blocks up to `timeout` for a unit; `None` if none arrived.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Result<Incoming, TransportError>> {
        match self.rx.recv_timeout(timeout) {
            Ok(item) => Some(item),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Err(TransportError::Closed)),
        }
    }
}

/// A writer thread fed by a queue bounded in bytes ([`MAX_QUEUED_BYTES`]), so sending never
/// blocks. A write error ends the thread; later sends fail with [`TransportError::Closed`].
pub struct PipeSender {
    tx: Sender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
    failed: Arc<AtomicBool>,
}

impl fmt::Debug for PipeSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipeSender")
            .field("queued", &self.queued.load(Ordering::Relaxed))
            .finish()
    }
}

impl PipeSender {
    /// Starts the writer thread on `pipe`.
    pub fn spawn(pipe: OsPipe) -> io::Result<PipeSender> {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let (q, f) = (queued.clone(), failed.clone());
        thread::Builder::new()
            .name("resincore-ipc-write".into())
            .spawn(move || {
                for unit in rx {
                    let result = pipe.write_all(&unit);
                    q.fetch_sub(unit.len(), Ordering::SeqCst);
                    if result.is_err() {
                        f.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            })?;
        Ok(PipeSender { tx, queued, failed })
    }

    fn push(&self, unit: Vec<u8>) -> Result<(), TransportError> {
        if self.failed.load(Ordering::SeqCst) {
            return Err(TransportError::Closed);
        }
        let len = unit.len();
        if self.queued.load(Ordering::SeqCst).saturating_add(len) > MAX_QUEUED_BYTES {
            return Err(TransportError::Os);
        }
        self.queued.fetch_add(len, Ordering::SeqCst);
        self.tx.send(unit).map_err(|_| TransportError::Closed)
    }

    /// Queues `frame` on `route`.
    pub fn send(&self, route: u32, frame: &Frame) -> Result<(), TransportError> {
        let mut unit = Vec::new();
        encode_frame_unit(route, frame, &mut unit)?;
        self.push(unit)
    }

    /// Queues the bytes a following message names `shm`.
    pub fn send_blob(&self, route: u32, shm: u32, bytes: &[u8]) -> Result<(), TransportError> {
        let units = encode_blob_units(route, shm, bytes)?;
        let len: usize = units.iter().map(Vec::len).sum();
        if self.queued.load(Ordering::SeqCst).saturating_add(len) > MAX_QUEUED_BYTES {
            return Err(TransportError::Os);
        }
        for unit in units {
            self.push(unit)?;
        }
        Ok(())
    }

    /// Bytes waiting for the writer thread.
    pub fn queued_bytes(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }
}

/// A [`Transport`] for one route of a pipe: a [`PipeSender`] and a [`PipeReceiver`]. A blob
/// or a frame of another route is a bad frame.
#[derive(Debug)]
pub struct PipeTransport {
    sender: PipeSender,
    receiver: PipeReceiver,
    route: u32,
}

impl PipeTransport {
    /// Frames of `route` over `pipe` (a reader and a writer thread start now).
    pub fn new(pipe: OsPipe, route: u32) -> io::Result<PipeTransport> {
        let reader = PipeReader::new(pipe.try_clone()?, 0);
        let receiver = PipeReceiver::spawn(reader, None)?;
        let sender = PipeSender::spawn(pipe)?;
        Ok(PipeTransport {
            sender,
            receiver,
            route,
        })
    }

    fn take(&self, item: Result<Incoming, TransportError>) -> Result<Frame, TransportError> {
        match item? {
            Incoming::Frame { route, frame } if route == self.route => Ok(frame),
            _ => Err(TransportError::BadFrame),
        }
    }
}

impl Transport for PipeTransport {
    fn send(&mut self, frame: &Frame) -> Result<(), TransportError> {
        self.sender.send(self.route, frame)
    }

    fn recv(&mut self) -> Result<Frame, TransportError> {
        let item = self.receiver.recv();
        self.take(item)
    }

    fn try_recv(&mut self) -> Result<Option<Frame>, TransportError> {
        match self.receiver.try_recv() {
            None => Ok(None),
            Some(item) => self.take(item).map(Some),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::time::Instant;

    use resincore_platform::ChannelPair;

    use super::*;
    use crate::renderer::{FromRenderer, ToRenderer};
    use crate::transport::Channel;
    use crate::types::IpcPoint;

    fn frame(msg: &ToRenderer) -> Frame {
        Frame::from_message(msg).expect("frame")
    }

    #[test]
    fn frames_and_blobs_cross_in_order() {
        let ChannelPair { parent, child } = ChannelPair::new().expect("pair");
        let blob: Vec<u8> = (0..(MAX_FRAME_PAYLOAD * 2 + 77))
            .map(|i| (i % 253) as u8)
            .collect();
        let sent = blob.clone();
        let writer = thread::spawn(move || {
            let mut w = PipeWriter::new(parent);
            w.send(7, &frame(&ToRenderer::Shutdown))?;
            w.send_blob(9, 1234, &sent)?;
            w.send_blob(9, 5, &[])?;
            w.send_message(
                MAX_ROUTE,
                &FromRenderer::Ready {
                    build: crate::types::BuildId([3; 32]),
                },
            )
        });
        let mut r = PipeReader::new(child, MAX_BLOB_LEN);
        assert_eq!(
            r.read(),
            Ok(Incoming::Frame {
                route: 7,
                frame: frame(&ToRenderer::Shutdown)
            })
        );
        assert_eq!(
            r.read(),
            Ok(Incoming::Blob {
                route: 9,
                shm: 1234,
                bytes: blob
            })
        );
        assert_eq!(
            r.read(),
            Ok(Incoming::Blob {
                route: 9,
                shm: 5,
                bytes: Vec::new()
            })
        );
        match r.read() {
            Ok(Incoming::Frame { route, frame }) => {
                assert_eq!(route, MAX_ROUTE);
                assert_eq!(
                    frame.message::<FromRenderer>(),
                    Ok(FromRenderer::Ready {
                        build: crate::types::BuildId([3; 32])
                    })
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(writer.join().expect("writer"), Ok(()));
        assert_eq!(r.read(), Err(TransportError::Closed));
    }

    /// Writes `bytes` raw and returns what the reader makes of them.
    fn read_raw(bytes: Vec<u8>, max_blob: usize) -> Result<Incoming, TransportError> {
        let ChannelPair { parent, child } = ChannelPair::new().expect("pair");
        let writer = thread::spawn(move || {
            let _ = parent.write_all(&bytes);
        });
        let mut r = PipeReader::new(child, max_blob);
        let got = r.read();
        let _ = writer.join();
        got
    }

    #[test]
    fn malformed_units_are_bad_frames() {
        let mut ok = Vec::new();
        encode_frame_unit(1, &frame(&ToRenderer::Shutdown), &mut ok).expect("unit");
        assert!(matches!(
            read_raw(ok.clone(), 0),
            Ok(Incoming::Frame { .. })
        ));
        // Unknown interface.
        let mut bad = ok.clone();
        bad[8] = 9;
        assert_eq!(read_raw(bad, 0), Err(TransportError::BadFrame));
        // Declared length above the limit.
        let mut long = ok.clone();
        long[4..8].copy_from_slice(&((MAX_FRAME_PAYLOAD as u32) + 1).to_le_bytes());
        assert_eq!(read_raw(long, 0), Err(TransportError::BadFrame));
        // A truncated unit, then end of stream.
        assert_eq!(read_raw(ok[..6].to_vec(), 0), Err(TransportError::Closed));
        assert_eq!(read_raw(Vec::new(), 0), Err(TransportError::Closed));
        // A blob larger than the reader takes, or with a piece past its total.
        let units = encode_blob_units(1, 2, &[1, 2, 3]).expect("units");
        assert_eq!(read_raw(units[0].clone(), 2), Err(TransportError::BadFrame));
        let mut over = units[0].clone();
        over[8..12].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(read_raw(over, 16), Err(TransportError::BadFrame));
        // A frame in the middle of a blob.
        let mut split = encode_blob_units(1, 2, &[1, 2, 3]).expect("units")[0].clone();
        split[8..12].copy_from_slice(&10u32.to_le_bytes());
        split.extend_from_slice(&ok);
        assert_eq!(read_raw(split, 16), Err(TransportError::BadFrame));
        // Routes above the limit are refused on send.
        let mut out = Vec::new();
        assert_eq!(
            encode_frame_unit(MAX_ROUTE + 1, &frame(&ToRenderer::Shutdown), &mut out),
            Err(TransportError::BadFrame)
        );
    }

    #[test]
    fn transport_works_with_channels_and_reports_close() {
        let ChannelPair { parent, child } = ChannelPair::new().expect("pair");
        // The peer echoes three messages on route 3, then closes every handle of its end.
        let peer = thread::spawn(move || {
            let mut w = PipeWriter::new(child.try_clone().expect("clone"));
            let mut r = PipeReader::new(child, 0);
            for _ in 0..3 {
                match r.read() {
                    Ok(Incoming::Frame { route: 3, frame }) => {
                        if w.send(3, &frame).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        });
        let mut a = Channel::new(PipeTransport::new(parent, 3).expect("transport"));
        for i in 0..3 {
            assert_eq!(
                a.send(&ToRenderer::ScrollTo(IpcPoint { x: i, y: -i })),
                Ok(())
            );
        }
        for i in 0..3 {
            assert_eq!(
                a.recv::<ToRenderer>(),
                Ok(ToRenderer::ScrollTo(IpcPoint { x: i, y: -i }))
            );
        }
        let _ = peer.join();
        assert_eq!(
            a.recv::<FromRenderer>(),
            Err(crate::transport::ChannelError::Transport(
                TransportError::Closed
            ))
        );
        assert!(a.try_recv::<FromRenderer>().is_err());
    }

    /// `ipc.roundtrip_us` over a real OS pipe: one small message out and one back, through
    /// the queued sender and receiver threads the browser uses, against an echoing peer.
    #[test]
    fn roundtrip_over_a_real_pipe() {
        let ChannelPair { parent, child } = ChannelPair::new().expect("pair");
        let echo = thread::spawn(move || {
            let mut w = PipeWriter::new(child.try_clone().expect("clone"));
            let mut r = PipeReader::new(child, 0);
            while let Ok(Incoming::Frame { route, frame }) = r.read() {
                if frame.message::<ToRenderer>() == Ok(ToRenderer::Shutdown) {
                    break;
                }
                let reply = FromRenderer::FindResult {
                    matches: 1,
                    current: 1,
                };
                if w.send_message(route, &reply).is_err() {
                    break;
                }
            }
        });
        let sender = PipeSender::spawn(parent.try_clone().expect("clone")).expect("sender");
        let receiver = PipeReceiver::spawn(PipeReader::new(parent, 0), None).expect("receiver");
        let msg = frame(&ToRenderer::ScrollTo(IpcPoint { x: 1, y: 2 }));
        let mut samples = Vec::new();
        for i in 0..2_200 {
            let t = Instant::now();
            sender.send(1, &msg).expect("send");
            assert!(matches!(
                receiver.recv(),
                Ok(Incoming::Frame { route: 1, .. })
            ));
            if i >= 200 {
                samples.push(t.elapsed().as_secs_f64() * 1e6);
            }
        }
        samples.sort_by(f64::total_cmp);
        let median = samples[samples.len() / 2];
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        // Written to the process's stderr directly so it shows in the CI log.
        let _ = writeln!(
            std::io::stderr(),
            "ipc.roundtrip_us (OS pipe, {}): median {median:.1} mean {mean:.1} over {} round trips",
            if cfg!(debug_assertions) {
                "debug build"
            } else {
                "release build"
            },
            samples.len()
        );
        // Shutdown stops the peer, which closes its end; then both threads here end too.
        sender.send(1, &frame(&ToRenderer::Shutdown)).expect("send");
        let _ = echo.join();
        drop(sender);
        drop(receiver);
        assert!(median > 0.0);
    }
}
