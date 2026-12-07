//! IPC codec and loopback transport (phase-3 design §17):
//!
//! - `ipc.frame_alloc` (det, gate 0): heap allocations of 1,000 rounds of encoding every
//!   fixed-size message (no strings or vectors) as a whole frame into a reused buffer, parsing
//!   the frame without copying and decoding it back.
//! - `ipc.frame_fixed_mb_s` (wall): wire bytes per second of the same loop.
//! - `ipc.codec_mb_s` (wall): wire bytes per second of encode + decode of a document stream —
//!   64 KiB inline body chunks, a `Frame` with 64 tiles, input events.
//! - `ipc.roundtrip_us` (wall, R1 < 50 µs): one message to the other end of a [`Loopback`] and
//!   one answer back, both through the typed [`Channel`] (encode → bytes → decode each way),
//!   on one thread. Wave B measures the same across processes.

use resincore_ipc::fuzzing::FixedSizeSet;
use resincore_ipc::renderer::{Bytes, TileUpdate};
use resincore_ipc::types::{CursorKind, InputEvent, Modifiers};
use resincore_ipc::{
    BodyId, BoundedVec, Channel, FromRenderer, IpcPoint, IpcRect, Loopback, TileId, ToRenderer,
    decode_frame, encode_frame,
};

use crate::harness::{Ctx, round};
use crate::report::{Better, Kind, Metric};

const FIXED_ROUNDS: usize = 1_000;
const ROUNDTRIPS: u32 = 2_000;

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    frame_alloc(ctx)?;
    codec_throughput(ctx)?;
    roundtrip(ctx)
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
