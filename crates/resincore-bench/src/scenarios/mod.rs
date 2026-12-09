//! The scenarios of phase 1 (phase-1 design §12.2) and phase 2 (phase-2 design §12). Each
//! one records one or more metrics.
//!
//! To add a scenario: write `fn run(ctx: &mut Ctx<'_>) -> Result<(), String>` in a new
//! module, measure with [`Ctx::measure`](crate::harness::Ctx::measure), record with
//! `throughput`/`millis`/`det`/`alloc_metrics`, and add a line to [`SCENARIOS`]. Metrics
//! whose code is not merged yet are declared with `unavailable` so that `xtask` can tell
//! "not built yet" from "renamed by mistake".

use crate::harness::Ctx;

mod atoms;
mod dom;
mod dump;
mod enc;
mod flex;
mod idna;
mod image;
mod incremental;
mod inflate;
pub mod ipc;
pub mod js;
mod layout;
mod static10;
mod store;
mod style;
mod text;
mod tok;
mod tree;

/// A named group of measurements.
#[derive(Clone, Copy)]
pub struct Scenario {
    /// Name used on the command line, e.g. `tok`.
    pub name: &'static str,
    /// One line for `resincore-bench list`.
    pub about: &'static str,
    /// Measure and record into the context.
    pub run: fn(&mut Ctx<'_>) -> Result<(), String>,
}

/// Every scenario, in the order `all` runs them.
pub const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "atoms",
        about: "static atom lookups allocate nothing (M1.1)",
        run: atoms::run,
    },
    Scenario {
        name: "enc",
        about: "UTF-8 and windows-874 decoding throughput (M1.1)",
        run: enc::run,
    },
    Scenario {
        name: "tok",
        about: "tokenizer over the 1 MiB corpus with a counting sink (M1.2)",
        run: tok::run,
    },
    Scenario {
        name: "dom",
        about: "DOM node size and bytes per node of the parsed static-10 pages (M1.3)",
        run: dom::run,
    },
    Scenario {
        name: "tree",
        about: "parse_bytes of the 1 MiB corpus (M1.3)",
        run: tree::run,
    },
    Scenario {
        name: "idna",
        about: "allocations of URL parsing on the ASCII host fast path (M1.4)",
        run: idna::run,
    },
    Scenario {
        name: "inflate",
        about: "gzip throughput on static-10 and peak heap of a 10 MiB bomb (M1.4)",
        run: inflate::run,
    },
    Scenario {
        name: "dump",
        about: "parse + text render of the 1 MiB corpus into a sink (M1.5)",
        run: dump::run,
    },
    Scenario {
        name: "style",
        about: "CSS parse throughput, style groups per element, no UA sheet parsing (M2.1)",
        run: style::run,
    },
    Scenario {
        name: "text",
        about: "font index cache load, Thai segmentation of 1 MiB, dictionary size and heap (M2.2, M2.3)",
        run: text::run,
    },
    Scenario {
        name: "layout",
        about: "static-10 layout and relayout, scroll frame paint at 1280x800 (M2.4, M2.5)",
        run: layout::run,
    },
    Scenario {
        name: "ipc",
        about: "IPC frame encode/decode allocations and throughput, loopback and cross-process round trips (§17)",
        run: ipc::run,
    },
    Scenario {
        name: "flex",
        about: "first layout of the committed flex test page at 1280x800 (§17)",
        run: flex::run,
    },
    Scenario {
        name: "incremental",
        about: "incremental layout after one text edit in each static-10 page (§6.2, WP-L4)",
        run: incremental::run,
    },
    Scenario {
        name: "image",
        about: "decode time per megapixel of the committed bench images, JPEG/PNG/WebP (§17)",
        run: image::run,
    },
    Scenario {
        name: "store",
        about: "opening a 10,000-URL history: clean, half superseded, damaged (§17)",
        run: store::run,
    },
    Scenario {
        name: "js",
        about: "JavaScript engine: empty realm, 1 MiB parse + compile, GC pause, benches/js (M4.5)",
        run: js::run,
    },
];

/// The scenario called `name`.
pub fn find(name: &str) -> Option<&'static Scenario> {
    SCENARIOS.iter().find(|s| s.name == name)
}
