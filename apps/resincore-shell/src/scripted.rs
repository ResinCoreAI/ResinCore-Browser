//! `resincore render --scripts`: load the page as a tab of the window does, run its scripts,
//! timers and fetches until it settles, then draw it.
//!
//! The page goes through the window's own code: [`resincore_browser::Browser`] (navigation,
//! the renderer contract, every network request checked as for any tab: CORS, CSP, cookies),
//! the renderer role `resincore_render::host::RendererHost` (parser, scripts, event loop,
//! `DOMContentLoaded` and `load`), and the network of `--single-process`
//! ([`InProcessRuntime`]: `resincore_net::NetService` on a thread, `file:` URLs read from
//! disk). Everything runs in this process, driven by [`BrowserHarness`] on the real clock (the
//! renderer's timers use it). The picture is the committed page drawn with
//! `Page::render_viewport` / `Page::render_full`, as `render` without scripts draws it, so the
//! two differ only by what script did.
//!
//! Settling: after the page commits, the loop runs until `load` has fired and, for
//! [`QUIET_MS`], no request is in flight, no timer is due within the budget and no
//! animation-frame callback waits; or until the budget (`--wait`) is spent. With `--full`
//! the page is then scrolled through with the wheel, a viewport at a time, and back to the
//! top, so content that waits to be seen (intersection observers) shows in the picture.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use resincore_browser::{
    BrowserHarness, CHROME_H, Command, InProcessRenderer, InProcessRuntime, NetLink,
    RendererFactory, Runtime as _, ShellEffect, ShellEvent, Size, TabContent,
};
use resincore_gfx::Canvas;
use resincore_ipc::net::{FromNet, ToNet};
use resincore_ipc::types::RendererId;
use resincore_render::host::RendererHost;
use resincore_webapi::ConsoleLevel;

use crate::dump::{EXIT_CONNECT, EXIT_GENERAL, Failure};

/// Longest wait for the document to commit (the budget of `--wait` starts after it).
const COMMIT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the page must stay idle to count as settled.
const QUIET_MS: u64 = 100;
/// Time between turns of the loop.
const TURN: Duration = Duration::from_millis(4);
/// Clock ticks (timers, animation frames) at most this often, as a window at 60 Hz.
const FRAME_MS: u64 = 16;
/// `--full`: time spent at each stop while scrolling through the page.
const SCROLL_DWELL_MS: u64 = 150;
/// `--full`: most viewports scrolled through (the canvas is at most 16384 px high).
const MAX_SCROLL_STOPS: usize = 256;
/// `--full`: how long the page runs back at the top, so transitions that scrolling started
/// can finish (at most `--wait`).
const SCROLL_SETTLE_MS: u64 = 1500;

/// What `render --scripts` was asked for.
pub struct Options<'a> {
    /// URL or path.
    pub target: &'a str,
    /// Page width (CSS px).
    pub width: u32,
    /// Viewport height; `None`: `--full` (laid out at `layout_height`, drawn whole).
    pub height: Option<u32>,
    /// The viewport height when `height` is `None`.
    pub layout_height: u32,
    /// Settle budget after the commit (ms).
    pub wait_ms: u64,
    /// `--reduced-motion`.
    pub reduced_motion: bool,
}

/// The network of `--single-process` behind the harness's [`NetLink`].
struct RuntimeNet {
    runtime: InProcessRuntime,
    inbox: std::collections::VecDeque<FromNet>,
}

impl NetLink for RuntimeNet {
    fn send(&mut self, msg: ToNet) {
        let _: Option<ShellEffect> = self.runtime.run(ShellEffect::ToNet(msg));
    }

    fn try_recv(&mut self) -> Option<FromNet> {
        if self.inbox.is_empty() {
            let mut events = Vec::new();
            self.runtime.poll(&mut events);
            for ev in events {
                // `NetRestarted`: the requests in flight are lost; the settle budget ends the
                // wait for them.
                if let ShellEvent::Net(m) = ev {
                    self.inbox.push_back(m);
                }
            }
        }
        self.inbox.pop_front()
    }
}

type Hosts = Rc<RefCell<BTreeMap<RendererId, Rc<RefCell<RendererHost>>>>>;

/// A loaded, settled page and what its scripts reported.
pub struct Outcome {
    /// The picture.
    pub canvas: Canvas,
    /// Every console message, oldest first.
    pub console: Vec<(ConsoleLevel, String)>,
    /// Uncaught exceptions and terminated scripts.
    pub uncaught: u64,
    /// Why the page was still busy when the budget ran out (empty: it settled).
    pub busy: Vec<String>,
}

/// Load `opts.target` with scripts, let it settle, draw it.
pub fn render(opts: &Options<'_>) -> Result<Outcome, Failure> {
    let hosts: Hosts = Rc::new(RefCell::new(BTreeMap::new()));
    let factory: RendererFactory = {
        let hosts = hosts.clone();
        let reduced_motion = opts.reduced_motion;
        Box::new(move |id, mem, build| {
            let link = InProcessRenderer::new(build, mem);
            let host = link.host();
            host.borrow_mut().set_reduced_motion(reduced_motion);
            hosts.borrow_mut().insert(id, host);
            Box::new(link)
        })
    };
    let net = RuntimeNet {
        runtime: InProcessRuntime::new(),
        inbox: std::collections::VecDeque::new(),
    };
    let height = opts.height.unwrap_or(opts.layout_height);
    let size = Size::new(opts.width, height.saturating_add(CHROME_H));
    let mut h = BrowserHarness::with_factory(size, Box::new(net), factory);
    // The harness's environment serves no system fonts (tests stay independent of the fonts
    // installed); the picture is the window's, so characters no face of the page maps (CJK,
    // Thai) are drawn with an OS font as `render` without scripts and the window draw them.
    h.browser_mut().set_system_fonts(true);
    let address = crate::open::initial_address(opts.target);
    h.command(Command::Navigate(address));

    let start = Instant::now();
    let mut clock = Clock::new(start);
    // The document commits (or the navigation fails).
    let committed = loop {
        clock.turn(&mut h);
        match active(&h) {
            Some((_, TabContent::Error { reason, .. })) => {
                return Err(Failure::new(
                    EXIT_CONNECT,
                    format!("{}: {reason}", opts.target),
                ));
            }
            Some((_, TabContent::Crashed)) => {
                return Err(Failure::new(
                    EXIT_GENERAL,
                    format!("{}: the page's renderer stopped", opts.target),
                ));
            }
            Some((Some(r), TabContent::Page)) if !loading(&h) => break r,
            _ => {}
        }
        if start.elapsed() > COMMIT_TIMEOUT {
            return Err(Failure::new(
                crate::dump::EXIT_LIMIT,
                format!("{}: the page did not load within 30 s", opts.target),
            ));
        }
    };

    // Scripts, timers, fetches, `load`; then quiet, or the budget.
    let mut run = Run {
        h,
        hosts,
        clock,
        renderer: committed,
    };
    let mut busy = run.settle(opts.wait_ms, 0);
    if opts.height.is_none() {
        // The whole page: scroll through it as a reader would, so what waits for the
        // viewport (intersection observers, lazy content) shows, then back to the top.
        run.scroll_through();
        let budget = opts.wait_ms.min(SCROLL_SETTLE_MS);
        let more = run.settle(budget, budget);
        if busy.is_empty() {
            busy = more;
        }
    }

    let host = run
        .host()
        .ok_or_else(|| Failure::new(EXIT_GENERAL, "the page's renderer is gone"))?;
    let mut host = host.borrow_mut();
    let (console, uncaught) = host
        .event_loop()
        .map_or((Vec::new(), 0), |l| (l.console(), l.stats().errors));
    let page = host
        .page_mut()
        .ok_or_else(|| Failure::new(EXIT_GENERAL, "no page to draw"))?;
    let canvas = match opts.height {
        None => page.render_full(),
        Some(hh) => page.render_viewport(0, opts.width, hh),
    };
    Ok(Outcome {
        canvas,
        console,
        uncaught,
        busy,
    })
}

/// A committed page being driven.
struct Run {
    h: BrowserHarness,
    hosts: Hosts,
    clock: Clock,
    renderer: RendererId,
}

impl Run {
    /// The renderer role of the active tab.
    fn host(&self) -> Option<Rc<RefCell<RendererHost>>> {
        self.hosts.borrow().get(&self.renderer).cloned()
    }

    fn turn(&mut self) {
        self.clock.turn(&mut self.h);
        if let Some((Some(r), TabContent::Page)) = active(&self.h) {
            // A script navigation can move the tab to another renderer.
            self.renderer = r;
        }
    }

    /// Run the page for at least `min_ms` and at most `budget_ms` until it is idle for
    /// [`QUIET_MS`]; returns why it is still busy (empty: it settled).
    fn settle(&mut self, budget_ms: u64, min_ms: u64) -> Vec<String> {
        let begin = self.clock.now_ms();
        let deadline = begin.saturating_add(budget_ms);
        let mut quiet_since: Option<u64> = None;
        loop {
            self.turn();
            let now = self.clock.now_ms();
            let busy = self.busy(now, deadline);
            if busy.is_empty() {
                let since = *quiet_since.get_or_insert(now);
                if now.saturating_sub(since) >= QUIET_MS && now.saturating_sub(begin) >= min_ms {
                    return busy;
                }
            } else {
                quiet_since = None;
            }
            if now >= deadline {
                return busy;
            }
        }
    }

    /// Why the page is not idle at `now` (ms) for a wait that ends at `deadline`.
    fn busy(&self, now: u64, deadline: u64) -> Vec<String> {
        let mut busy = Vec::new();
        let Some(host) = self.host() else {
            busy.push("the page's renderer is gone".to_owned());
            return busy;
        };
        let mut host = host.borrow_mut();
        if !host.load_fired() || loading(&self.h) {
            busy.push("the load event has not fired".to_owned());
        }
        let requests = self.h.browser().net_requests_in_flight();
        if requests > 0 {
            busy.push(format!("{requests} request(s) in flight"));
        }
        if let Some(l) = host.event_loop() {
            if l.wants_frame() {
                busy.push("an animation-frame callback waits".to_owned());
            }
            if let Some(ms) = l.next_wake_ms().map(u64::from)
                && now.saturating_add(ms) <= deadline
            {
                busy.push(format!("a timer is due in {ms} ms"));
            }
        }
        busy
    }

    /// The page's root scroll offset and its largest value.
    fn scroll(&self) -> Option<(i32, i32)> {
        let host = self.host()?;
        let host = host.borrow();
        let page = host.page()?;
        Some((page.root_scroll(), page.max_root_scroll()))
    }

    /// Wheel down a viewport at a time to the end of the page, dwelling [`SCROLL_DWELL_MS`]
    /// at each stop, then back to the top.
    fn scroll_through(&mut self) {
        let size = self.h.browser().size();
        let step = i32::try_from(size.height.saturating_sub(CHROME_H).max(1)).unwrap_or(1);
        let x = i32::try_from(size.width / 2).unwrap_or(0);
        let y = i32::try_from(CHROME_H)
            .unwrap_or(0)
            .saturating_add(step / 2);
        for _ in 0..MAX_SCROLL_STOPS {
            let Some((at, max)) = self.scroll() else {
                return;
            };
            if at >= max {
                break;
            }
            self.h.wheel(x, y, step);
            self.dwell(SCROLL_DWELL_MS);
            if self.scroll().is_some_and(|(now, _)| now <= at) {
                // The wheel did not move it (script took the wheel): stop here.
                break;
            }
        }
        for _ in 0..MAX_SCROLL_STOPS {
            match self.scroll() {
                Some((at, _)) if at > 0 => {
                    self.h.wheel(x, y, at.saturating_neg());
                    self.dwell(QUIET_MS);
                }
                _ => break,
            }
        }
    }

    fn dwell(&mut self, ms: u64) {
        let end = self.clock.now_ms().saturating_add(ms);
        while self.clock.now_ms() < end {
            self.turn();
        }
    }
}

/// The active tab's renderer and content.
fn active(h: &BrowserHarness) -> Option<(Option<RendererId>, TabContent)> {
    let id = h.browser().active_tab()?;
    h.browser()
        .tabs()
        .into_iter()
        .find(|t| t.id == id)
        .map(|t| (t.renderer, t.content))
}

fn loading(h: &BrowserHarness) -> bool {
    h.browser().tabs().iter().any(|t| t.loading)
}

/// The browser's clock, following real time (the renderer's timers run on it).
struct Clock {
    start: Instant,
    /// Milliseconds the harness has been ticked to.
    ticked: u64,
}

impl Clock {
    fn new(start: Instant) -> Clock {
        Clock { start, ticked: 0 }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// One turn: wait a little, deliver what arrived, and tick the clock when a frame is due.
    fn turn(&mut self, h: &mut BrowserHarness) {
        std::thread::sleep(TURN);
        h.pump();
        let now = self.now_ms();
        if now.saturating_sub(self.ticked) >= FRAME_MS {
            h.tick(now - self.ticked);
            self.ticked = now;
        }
    }
}

/// Print what the page's scripts reported to stderr: with `--console` every message, else
/// the errors; then the count of errors.
pub fn report(outcome: &Outcome, console: bool) {
    let mut errors = 0usize;
    for (level, text) in &outcome.console {
        let is_error = *level == ConsoleLevel::Error;
        errors += usize::from(is_error);
        if console {
            let name = match level {
                ConsoleLevel::Debug => "debug",
                ConsoleLevel::Log => "log",
                ConsoleLevel::Info => "info",
                ConsoleLevel::Warn => "warn",
                ConsoleLevel::Error => "error",
            };
            eprintln!("console.{name}: {text}");
        } else if is_error {
            eprintln!("resincore: page error: {text}");
        }
    }
    let uncaught = outcome.uncaught;
    eprintln!(
        "resincore: {errors} page error{} ({uncaught} uncaught exception{})",
        if errors == 1 { "" } else { "s" },
        if uncaught == 1 { "" } else { "s" },
    );
    if !outcome.busy.is_empty() {
        eprintln!(
            "resincore: the page was still busy when the wait ended: {}",
            outcome.busy.join(", ")
        );
    }
}
