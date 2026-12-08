//! Decompression bomb through the whole client (phase-1 design §10.3):
//! about 10 KiB of gzip that expands to 10 MiB fails with
//! `DecompressionLimit`, and peak heap stays under 2 MiB.
//!
//! This binary installs a counting global allocator, so it holds only this
//! test (the server thread's small allocations are counted too).

mod common;

use common::{Reply, Server, client, ok_with};
use resincore_net::Error;
use resincore_testutil::alloc::AllocCounter;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

static BOMB: &[u8] = include_bytes!("../../resincore-inflate/tests/data/bomb.gz");

#[test]
fn bomb_is_rejected_with_bounded_heap() {
    ALLOC.count_only_this_thread(); // the harness allocates on other threads
    assert!(BOMB.len() < 12 * 1024);
    let response = ok_with("Content-Encoding: gzip\r\n", BOMB);
    let server = Server::start(move |_| Reply::Send(response.clone()));
    let client = client();
    let url = server.url("/");

    ALLOC.reset();
    let before = ALLOC.snapshot();
    let result = client.get(&url);
    let after = ALLOC.snapshot();

    let err = result.unwrap_err();
    assert!(matches!(err, Error::DecompressionLimit), "{err:?}");
    let peak = after.peak_live_bytes - before.live_bytes;
    println!("net.bomb_peak_live_bytes = {peak}");
    assert!(peak <= 2 * 1024 * 1024, "peak live heap {peak} bytes");
}
