//! IPC codec and loopback transport (phase-3 design §17):
//!
//! - `ipc.frame_alloc` (det, gate 0): heap allocations of 1,000 rounds of encoding every
//!   fixed-size message (no strings or vectors) as a whole frame into a reused buffer, parsing
//!   the frame without copying and decoding it back.
//! - `ipc.frame_fixed_mb_s` (wall): wire bytes per second of the same loop.
//! - `ipc.codec_mb_s` (wall): wire bytes per second of encode + decode of a document stream —
//!   64 KiB inline body chunks, a `Frame` with 64 tiles, input events.
//! - `ipc.roundtrip_loopback_us` (wall, information): one message to the other end of a
//!   [`Loopback`] and one answer back, both through the typed [`Channel`] (encode → bytes →
//!   decode each way), on one thread (what WP-IP measured as `ipc.roundtrip_us`).
//! - `ipc.roundtrip_us` (wall, R1 < 50 µs; WP-BN): one small message to a child process over
//!   a real OS pipe and its answer back, through the queued [`PipeSender`] / [`PipeReceiver`]
//!   threads the browser uses; the child (this binary run as `resincore-bench ipc-echo
//!   <pipe>`) reads and answers on its main thread with [`PipeReader`] / [`PipeWriter`], as a
//!   renderer does. Unavailable when this code does not run inside the `resincore-bench`
//!   binary (a test harness) and `RESINCORE_BENCH_EXE` does not name it.

use std::path::PathBuf;
use std::time::Duration;

use resincore_ipc::fuzzing::FixedSizeSet;
use resincore_ipc::pipe::{Incoming, PipeReader, PipeReceiver, PipeSender, PipeWriter};
use resincore_ipc::renderer::{Bytes, TileUpdate};
use resincore_ipc::types::{CursorKind, InputEvent, Modifiers};
use resincore_ipc::{
    BodyId, BoundedVec, Channel, Frame, FromRenderer, IpcPoint, IpcRect, Loopback, TileId,
    ToRenderer, decode_frame, encode_frame,
};
use resincore_platform::{ChannelPair, ChildProcess, Command, OsPipe};

use crate::harness::{Ctx, round};
use crate::report::{Better, Kind, Metric};

const FIXED_ROUNDS: usize = 1_000;
const ROUNDTRIPS: u32 = 2_000;
/// Round trips across processes per measured run (the per-trip mean of the best and of the
/// median run are reported).
const PROCESS_ROUNDTRIPS: u32 = 1_000;
/// Command-line word that turns `resincore-bench` into the echoing child.
pub const ECHO_COMMAND: &str = "ipc-echo";
/// Names the `resincore-bench` executable for the cross-process round trip when this code
/// runs in another binary (tests).
pub const EXE_ENV: &str = "RESINCORE_BENCH_EXE";

/// Record the `ipc.*` metrics.
pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    frame_alloc(ctx)?;
    codec_throughput(ctx)?;
    roundtrip(ctx)?;
    roundtrip_process(ctx)
}

/// The child side of `ipc.roundtrip_us`: answer every `ToRenderer` frame on the pipe whose
/// token is `token` with one `FromRenderer::FindResult`, until `Shutdown` or end of stream.
/// Returns the process exit code.
pub fn echo_child(token: &str) -> u8 {
    let Ok(pipe) = OsPipe::from_arg(token) else {
        return 3;
    };
    let Ok(write_end) = pipe.try_clone() else {
        return 3;
    };
    let mut w = PipeWriter::new(write_end);
    let mut r = PipeReader::new(pipe, 0);
    let reply = FromRenderer::FindResult {
        matches: 1,
        current: 1,
    };
    while let Ok(Incoming::Frame { route, frame }) = r.read() {
        if frame.message::<ToRenderer>() == Ok(ToRenderer::Shutdown) {
            return 0;
        }
        if w.send_message(route, &reply).is_err() {
            return 4;
        }
    }
    0
}

/// The `resincore-bench` executable: `RESINCORE_BENCH_EXE`, or this process if it is that.
fn bench_exe() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(EXE_ENV) {
        return Some(PathBuf::from(p));
    }
    let me = std::env::current_exe().ok()?;
    (me.file_stem()? == "resincore-bench").then_some(me)
}

/// Kills and reaps the echo child unless it was waited for.
struct Child(Option<ChildProcess>);

impl Drop for Child {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn roundtrip_process(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let Some(exe) = bench_exe() else {
        ctx.unavailable(
            "ipc.roundtrip_us",
            "needs the resincore-bench binary (or RESINCORE_BENCH_EXE) to start the echo child",
        );
        return Ok(());
    };
    let ChannelPair { parent, child } = ChannelPair::new().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe);
    let token = cmd.pass_pipe(child).map_err(|e| e.to_string())?;
    cmd.arg(ECHO_COMMAND).arg(token);
    let mut guard = Child(Some(
        ChildProcess::spawn(cmd).map_err(|e| format!("{}: {e}", exe.display()))?,
    ));
    let sender = PipeSender::spawn(parent.try_clone().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let receiver =
        PipeReceiver::spawn(PipeReader::new(parent, 0), None).map_err(|e| e.to_string())?;
    let ping = Frame::from_message(&ToRenderer::ScrollTo(IpcPoint { x: 1, y: 2 }))
        .map_err(|e| e.to_string())?;
    let timeout = Duration::from_secs(5);
    let m = ctx.measure(|| {
        for _ in 0..PROCESS_ROUNDTRIPS {
            sender.send(1, &ping).map_err(|e| e.to_string())?;
            match receiver.recv_timeout(timeout) {
                Some(Ok(Incoming::Frame { route: 1, .. })) => {}
                Some(other) => return Err(format!("unexpected answer {other:?}")),
                None => return Err("the echo child did not answer within 5 s".into()),
            }
        }
        Ok(PROCESS_ROUNDTRIPS)
    })?;
    let shutdown = Frame::from_message(&ToRenderer::Shutdown).map_err(|e| e.to_string())?;
    let _ = sender.send(1, &shutdown);
    if let Some(mut c) = guard.0.take() {
        if !matches!(c.wait_timeout(timeout), Ok(Some(_))) {
            let _ = c.kill();
            let _ = c.wait();
            return Err("the echo child did not exit after Shutdown".into());
        }
    }
    let us = |d: Duration| round(d.as_secs_f64() * 1e6 / f64::from(PROCESS_ROUNDTRIPS), 3);
    ctx.put(
        "ipc.roundtrip_us",
        Metric {
            kind: Kind::Wall,
            unit: "us",
            better: Better::Lower,
            value: us(m.min),
            median: Some(us(m.median)),
        },
    );
    Ok(())
}

fn frame_alloc(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let set = FixedSizeSet::new();
    let mut wire = Vec::with_capacity(256);
    set.cycle(&mut wire)
        .ok_or("a fixed-size message did not survive the frame cycle")?;
    let m = ctx.measure(|| {
        let mut bytes = 0usize;
        for _ in 0..FIXED_ROUNDS {
            bytes += set
                .cycle(&mut wire)
                .ok_or("a fixed-size message did not survive the frame cycle")?;
        }
        Ok(bytes)
    })?;
    ctx.det(
        "ipc.frame_alloc",
        "count",
        m.usage.allocs as f64,
        m.usage_stable,
    );
    ctx.throughput("ipc.frame_fixed_mb_s", m.output as u64, &m);
    Ok(())
}

fn codec_throughput(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let chunk: Vec<u8> = (0..resincore_ipc::MAX_INLINE_BYTES)
        .map(|i| (i * 7 % 251) as u8)
        .collect();
    let mut to = Vec::new();
    for i in 0..16 {
        to.push(ToRenderer::BodyChunk {
            body: BodyId(1),
            bytes: Bytes::Inline(BoundedVec::new(chunk.clone()).ok_or("chunk too long")?),
        });
        to.push(ToRenderer::Input(InputEvent::PointerMove {
            pos: IpcPoint {
                x: i * 64,
                y: i * 128,
            },
            buttons: 0,
            mods: Modifiers(0),
        }));
    }
    to.push(ToRenderer::BodyEnd { body: BodyId(1) });
    let tiles = (0..64)
        .map(|i| TileUpdate {
            tile: TileId(i),
            x: (i as i32 % 8) * 256,
            y: (i as i32 / 8) * 256,
        })
        .collect();
    let from = FromRenderer::Frame {
        tiles: BoundedVec::new(tiles).ok_or("too many tiles")?,
        damage: IpcRect {
            x: 0,
            y: 0,
            width: 2048 * 64,
            height: 2048 * 64,
        },
        content: (2048, 2048),
        scroll: IpcPoint::default(),
    };
    let mut wire = Vec::new();
    let m = ctx.measure(|| {
        let mut bytes = 0usize;
        for msg in &to {
            encode_frame(msg, &mut wire).map_err(|e| e.to_string())?;
            let back = decode_frame::<ToRenderer>(&wire).map_err(|e| e.to_string())?;
            if back != *msg {
                return Err("message changed in a round trip".into());
            }
            bytes += wire.len();
        }
        for _ in 0..16 {
            encode_frame(&from, &mut wire).map_err(|e| e.to_string())?;
            let back = decode_frame::<FromRenderer>(&wire).map_err(|e| e.to_string())?;
            if back != from {
                return Err("message changed in a round trip".into());
            }
            bytes += wire.len();
        }
        Ok(bytes)
    })?;
    ctx.throughput("ipc.codec_mb_s", m.output as u64, &m);
    Ok(())
}

fn roundtrip(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let (a, b) = Loopback::pair();
    let mut browser = Channel::new(a);
    let mut renderer = Channel::new(b);
    let ping = ToRenderer::Input(InputEvent::PointerMove {
        pos: IpcPoint { x: 64, y: 64 },
        buttons: 0,
        mods: Modifiers(0),
    });
    let pong = FromRenderer::CursorChanged(CursorKind::Pointer);
    let m = ctx.measure(|| {
        for _ in 0..ROUNDTRIPS {
            browser.send(&ping).map_err(|e| e.to_string())?;
            let got = renderer.recv::<ToRenderer>().map_err(|e| e.to_string())?;
            if got != ping {
                return Err("ping changed on the way".into());
            }
            renderer.send(&pong).map_err(|e| e.to_string())?;
            let back = browser.recv::<FromRenderer>().map_err(|e| e.to_string())?;
            if back != pong {
                return Err("pong changed on the way".into());
            }
        }
        Ok(ROUNDTRIPS)
    })?;
    let us = |d: std::time::Duration| round(d.as_secs_f64() * 1e6 / f64::from(ROUNDTRIPS), 3);
    ctx.put(
        "ipc.roundtrip_loopback_us",
        Metric {
            kind: Kind::Wall,
            unit: "us",
            better: Better::Lower,
            value: us(m.min),
            median: Some(us(m.median)),
        },
    );
    Ok(())
}
