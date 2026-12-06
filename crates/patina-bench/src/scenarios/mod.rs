//! The scenarios of phase 1 (design §12.2). Each one records one or more metrics.
//!
//! To add a scenario: write `fn run(ctx: &mut Ctx<'_>) -> Result<(), String>` in a new
//! module, measure with [`Ctx::measure`](crate::harness::Ctx::measure), record with
//! `throughput`/`millis`/`det`/`alloc_metrics`, and add a line to [`SCENARIOS`]. Metrics
//! whose code is not merged yet are declared with `unavailable` so that `xtask` can tell
//! "not built yet" from "renamed by mistake".

use crate::harness::Ctx;

mod atoms;
mod dom;
mod enc;
mod idna;
mod inflate;
mod pending;
mod static10;
mod tok;

/// A named group of measurements.
#[derive(Clone, Copy)]
pub struct Scenario {
    /// Name used on the command line, e.g. `tok`.
    pub name: &'static str,
    /// One line for `patina-bench list`.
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
        about: "DOM node size and bytes per node of DOMs built from static-10 tokens (M1.3)",
        run: dom::run,
    },
    Scenario {
        name: "tree",
        about: "tree builder over the 1 MiB corpus (M1.3, needs WP-E)",
        run: pending::tree,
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
        about: "parse + text render of the 1 MiB corpus (M1.5, needs WP-E and WP-J)",
        run: pending::dump,
    },
];

/// The scenario called `name`.
pub fn find(name: &str) -> Option<&'static Scenario> {
    SCENARIOS.iter().find(|s| s.name == name)
}
