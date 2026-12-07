//! `inflate.mb_s`: gzip decoding of every static-10 page compressed at level 6 (design
//! §12.2, information only; throughput counts output bytes), and
//! `inflate.bomb_peak_live_bytes`: peak heap while a 10 KiB gzip expands to 10 MiB through
//! a 4 KiB caller buffer (gate ≤ 2 MiB).
//!
//! The compressed pages live in `benches/data/static-10-l6/` (made by
//! `benches/data/gen_static10_gz.py`); they are checked against the current pages first.

use resincore_inflate::{Format, Inflater, Status};

use crate::harness::Ctx;

const GZ_DIR: &str = "benches/data/static-10-l6";
const BOMB: &str = "crates/resincore-inflate/tests/data/bomb.gz";
const BOMB_PLAIN_LEN: u64 = 10 * 1024 * 1024;

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    throughput(ctx)?;
    bomb(ctx)
}

fn throughput(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let data = ctx.data();
    let dir = data.path(GZ_DIR);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".html.gz"))
        .collect();
    names.sort();
    if names.is_empty() {
        return Err(format!("{GZ_DIR} is empty"));
    }
    let mut inputs = Vec::with_capacity(names.len());
    let mut out = vec![0u8; 64 * 1024];
    for name in &names {
        let gz = data.read(&format!("{GZ_DIR}/{name}"))?;
        let page = data.read(&format!(
            "tests/data/static-10/{}",
            name.strip_suffix(".gz").unwrap_or(name)
        ))?;
        let mut plain = Vec::with_capacity(page.len());
        let mut inflater = Inflater::new(Format::Gzip);
        let mut off = 0;
        loop {
            let input = gz.get(off..).unwrap_or_default();
            let p = inflater
                .inflate(input, &mut out, true)
                .map_err(|e| format!("{name}: {e:?}"))?;
            off += p.consumed;
            plain.extend_from_slice(out.get(..p.produced).unwrap_or_default());
            if p.status == Status::Done {
                break;
            }
            if p.consumed == 0 && p.produced == 0 {
                return Err(format!("{name}: no progress"));
            }
        }
        if plain != page {
            return Err(format!(
                "{GZ_DIR}/{name} does not match the current page; \
                 run `python benches/data/gen_static10_gz.py`"
            ));
        }
        inputs.push(gz);
    }

    let m = ctx.measure(|| {
        let mut produced = 0u64;
        for gz in &inputs {
            produced += inflate_all(gz, &mut out)?;
        }
        Ok(produced)
    })?;
    ctx.throughput("inflate.mb_s", m.output, &m);
    ctx.det(
        "inflate.plain_bytes",
        "bytes",
        m.output as f64,
        m.output_stable,
    );
    Ok(())
}

fn bomb(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let gz = ctx.data().read(BOMB)?;
    let m = ctx.measure(|| {
        let mut out = [0u8; 4096]; // the caller's buffer, on the stack
        inflate_all(&gz, &mut out)
    })?;
    if m.output != BOMB_PLAIN_LEN {
        return Err(format!(
            "bomb expanded to {} bytes, expected {BOMB_PLAIN_LEN}",
            m.output
        ));
    }
    ctx.det(
        "inflate.bomb_peak_live_bytes",
        "bytes",
        m.usage.peak_live_bytes as f64,
        m.usage_stable,
    );
    ctx.det(
        "inflate.bomb_allocs",
        "count",
        m.usage.allocs as f64,
        m.usage_stable,
    );
    Ok(())
}

/// Decode one whole gzip member through `out`; returns the output length.
fn inflate_all(gz: &[u8], out: &mut [u8]) -> Result<u64, String> {
    let mut inflater = Inflater::new(Format::Gzip);
    let mut off = 0;
    let mut produced = 0u64;
    loop {
        let input = gz.get(off..).unwrap_or_default();
        let p = inflater
            .inflate(input, out, true)
            .map_err(|e| format!("{e:?}"))?;
        off += p.consumed;
        produced += p.produced as u64;
        if p.status == Status::Done {
            return Ok(produced);
        }
        if p.consumed == 0 && p.produced == 0 {
            return Err("inflate made no progress".into());
        }
    }
}
