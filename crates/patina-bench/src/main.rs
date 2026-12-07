//! `patina-bench` binary: installs the counting allocator and runs the CLI of the library.

use std::process::ExitCode;

use patina_testutil::alloc::AllocCounter;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(patina_bench::main_with(&args, Some(&ALLOC)))
}
