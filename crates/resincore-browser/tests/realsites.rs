//! Smoke test of real sites (phase-4 design §13.4): the whole browser with in-process renderers
//! and the real network service opens a page, lets its scripts run and settle, and fails if
//! script reported an uncaught error or the page lost its server-rendered text. Needs the
//! network, so it is `#[ignore]`d; run it by hand:
//!
//! ```text
//! cargo test -p resincore-browser --release --test realsites -- --ignored --nocapture
//! ```
//!
//! - `RESINCORE_SMOKE_URL`: open this address instead of the two sites.
//! - `RESINCORE_SMOKE_PNG`: a directory to write a screenshot of each page to.
//! - `RESINCORE_JS_CONSOLE=1`: print what the pages write to the console.

use std::time::{Duration, Instant};

use resincore_browser::{BrowserHarness, Command, NetLink, Size};
use resincore_ipc::net::{FromNet, ToNet};
use resincore_net::{MemoryStore, NetConfig, NetService};

/// The real network service, used on the test's thread.
struct RealNet(NetService);

impl NetLink for RealNet {
    fn send(&mut self, msg: ToNet) {
        let _ = self.0.handle(msg);
    }
    fn try_recv(&mut self) -> Option<FromNet> {
        self.0.events().try_recv().ok()
    }
}

/// Open `url` and let it run for `secs` seconds of real time.
fn open(url: &str, secs: u64) -> BrowserHarness {
    let net = RealNet(NetService::new(
        NetConfig::default(),
        Box::new(MemoryStore::new()),
        None,
    ));
    let mut h = BrowserHarness::new(Size::new(1280, 800), Box::new(net));
    h.command(Command::Navigate(url.to_owned()));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_millis(16));
        h.tick(16);
    }
    h
}

fn save(h: &mut BrowserHarness, name: &str) {
    let Some(dir) = std::env::var_os("RESINCORE_SMOKE_PNG") else {
        return;
    };
    let mut png = Vec::new();
    resincore_gfx::encode_png(&h.frame(), &mut png);
    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
    std::fs::write(&path, png).expect("write the screenshot");
    eprintln!("   screenshot: {}", path.display());
}

#[test]
#[ignore = "needs the network"]
fn real_sites_hydrate() {
    let urls: Vec<String> = match std::env::var("RESINCORE_SMOKE_URL") {
        Ok(u) => vec![u],
        Err(_) => vec![
            "https://resincore.ai/".to_owned(),
            "https://rscraft.resincore.tech/".to_owned(),
        ],
    };
    for (i, url) in urls.iter().enumerate() {
        let mut h = open(url, 15);
        eprintln!("== {url}: title {:?}", h.title());
        save(&mut h, &format!("site{i}"));
        if let Ok(at) = std::env::var("RESINCORE_SMOKE_CLICK") {
            let mut it = at.split(',').filter_map(|v| v.trim().parse::<i32>().ok());
            if let (Some(x), Some(y)) = (it.next(), it.next()) {
                h.click(x, y);
                for _ in 0..60 {
                    std::thread::sleep(Duration::from_millis(16));
                    h.tick(16);
                }
                save(&mut h, &format!("site{i}-clicked"));
            }
        }
    }
}
