//! The browser window (phase-3 design §15, WP-SH): winit events become `ShellEvent`s for
//! `resincore_browser::Browser`, its window effects are carried out here, and the window is
//! drawn with `Browser::composite`, presenting only what changed.
//!
//! - [`input`]: the translation of winit input (keys, text, IME, mouse, wheel, size, focus)
//!   into `ShellEvent`s, as plain functions tested by tables.
//! - [`driver`]: the browser, its `ShellRuntime` (renderers and network) and the clipboard,
//!   without winit; it collects what the window must do.
//! - [`damage`]: `Redraw` rectangles → the regions composited and presented.
//! - [`system`]: update checks and opening folders (`ShellEffect::System`).
//! - This file: the winit application. The runtime's threads wake the event loop through an
//!   `EventLoopProxy`; the loading animation gets clock ticks only while a tab loads.
//!
//! The first frame is presented before any renderer or network thread or child process
//! starts, and before the session journal is read (only its stub is, design §10): the address
//! from the command line is opened right after it, or else a clock tick lets the browser start
//! its deferred work (the rest of the session, the restored tab, the update check). When the
//! window closes, the runtime is stopped (child processes are killed and waited for) before
//! the event loop returns; [`Closed::restart`] then says whether to start the browser again.

mod damage;
mod driver;
mod input;
mod system;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use resincore_browser::{Command, Monotonic, PRODUCT, ShellEvent};
use resincore_gfx::present::Presenter;
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};

pub(crate) use driver::{Backend, Setup};
pub(crate) use system::RealSystem;

use crate::dump::{EXIT_GENERAL, Failure};
use crate::open::EXIT_NO_DISPLAY;
use crate::render::{DEFAULT_HEIGHT, DEFAULT_WIDTH};

/// How often the loading animation advances while a tab loads.
const TICK: Duration = Duration::from_millis(50);
/// How often the active page's CSS animations advance while they run (60 frames a second;
/// css-animations design §4).
const FRAME_TICK: Duration = Duration::from_millis(16);
/// How often an idle window wakes, so memory is measured and hidden tabs are frozen (design
/// §16.3).
const IDLE_TICK: Duration = resincore_browser::MEMORY_SAMPLE_INTERVAL;

/// What `resincore open` asked for.
pub(crate) struct Options {
    /// Taken at the top of `main` (the first-frame time counts from it).
    pub(crate) started: Instant,
    /// Address-bar text to open after the first frame.
    pub(crate) address: Option<String>,
    /// Print `first_frame_us <n>` on stderr after the first present and exit.
    pub(crate) exit_after_first_frame: bool,
    /// Test hook: once the address has loaded, print `loaded <state>` and
    /// `child_pids <pid>...` on stderr and exit.
    pub(crate) exit_after_load: bool,
}

/// How the window closed.
#[derive(Debug, Default)]
pub(crate) struct Closed {
    /// The user asked to restart into a staged update.
    pub(crate) restart: bool,
}

/// The event that wakes the loop: the runtime has messages.
#[derive(Clone, Copy, Debug)]
struct Wake;

/// Open the browser window and run until it closes. `setup` makes the runtime and opens the
/// profile once the event loop exists (no display: exit code 9, no runtime and no profile).
pub(crate) fn run(opts: Options, setup: impl FnOnce() -> Setup) -> Result<Closed, Failure> {
    let event_loop = EventLoop::<Wake>::with_user_event().build().map_err(|e| {
        Failure::new(
            EXIT_NO_DISPLAY,
            format!("cannot open a window (no display?): {e}"),
        )
    })?;
    let mut driver = driver::Driver::new(setup(), driver::window_clipboard());
    let proxy = event_loop.create_proxy();
    let wake_pending = Arc::new(AtomicBool::new(false));
    let pending = wake_pending.clone();
    driver.set_waker(Box::new(move || {
        // One wake-up in flight is enough: the loop polls everything that arrived.
        if !pending.swap(true, Ordering::AcqRel) {
            let _ = proxy.send_event(Wake);
        }
    }));
    let mut app = App {
        opts,
        driver,
        wake_pending,
        window: None,
        presenter: None,
        modifiers: ModifiersState::empty(),
        pointer: input::Pointer::default(),
        presented: false,
        navigated: false,
        redraw_asked: false,
        next_tick: None,
        failure: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| Failure::new(EXIT_GENERAL, format!("window event loop: {e}")))?;
    let restart = app.driver.restart_requested();
    match app.failure {
        Some(f) => Err(f),
        None => Ok(Closed { restart }),
    }
}

/// The winit side: the window, its presenter, input state and the driver.
struct App {
    opts: Options,
    driver: driver::Driver,
    wake_pending: Arc<AtomicBool>,
    window: Option<Arc<Window>>,
    presenter: Option<Presenter<Arc<Window>>>,
    modifiers: ModifiersState,
    pointer: input::Pointer,
    presented: bool,
    /// The address from the command line was opened.
    navigated: bool,
    /// A redraw this side asked for is pending (any other `RedrawRequested` is an expose).
    redraw_asked: bool,
    next_tick: Option<Instant>,
    failure: Option<Failure>,
}

impl App {
    fn fail(&mut self, event_loop: &ActiveEventLoop, failure: Failure) {
        self.failure.get_or_insert(failure);
        event_loop.exit();
    }

    /// Milliseconds since start (the browser's clock).
    fn now_ms(&self) -> u64 {
        u64::try_from(self.opts.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Carry out what the browser asked of the window.
    fn apply_ops(&mut self, event_loop: &ActiveEventLoop) {
        let ops = self.driver.take_ops();
        if let Some(w) = &self.window {
            if let Some(t) = &ops.title {
                w.set_title(t);
            }
            if let Some(c) = ops.cursor {
                w.set_cursor(input::cursor_icon(c));
            }
            if let Some(a) = ops.ime_area {
                w.set_ime_cursor_area(
                    PhysicalPosition::new(a.x, a.y),
                    PhysicalSize::new(a.width.max(1), a.height.max(1)),
                );
            }
            if ops.redraw && !self.redraw_asked {
                self.redraw_asked = true;
                w.request_redraw();
            }
        }
        if ops.exit {
            event_loop.exit();
        }
        self.check_loaded(event_loop);
    }

    /// `--exit-after-load`: once the address from the command line has loaded, report what
    /// the tab shows and the child processes, and exit (closing the window stops them).
    fn check_loaded(&mut self, event_loop: &ActiveEventLoop) {
        if !self.opts.exit_after_load || !self.navigated {
            return;
        }
        let Some(state) = self.driver.load_state() else {
            return;
        };
        self.opts.exit_after_load = false;
        let pids: Vec<String> = self
            .driver
            .child_pids()
            .iter()
            .map(u32::to_string)
            .collect();
        eprintln!("loaded {state}");
        eprintln!("child_pids {}", pids.join(" "));
        event_loop.exit();
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        // The first frame and any redraw this side did not ask for present the whole window.
        let asked = std::mem::take(&mut self.redraw_asked);
        let expose = !asked || !self.presented;
        let Some(presenter) = self.presenter.as_mut() else {
            return;
        };
        let (frame, regions) = self.driver.draw(expose);
        if let Err(e) = presenter.present_damage(frame, &regions) {
            let f = Failure::new(EXIT_GENERAL, format!("cannot draw the window: {e}"));
            self.fail(event_loop, f);
            return;
        }
        if self.presented {
            return;
        }
        self.presented = true;
        if self.opts.exit_after_first_frame {
            eprintln!("first_frame_us {}", self.opts.started.elapsed().as_micros());
            event_loop.exit();
            return;
        }
        // Renderers and the network start only now (design §13: after the first frame), and
        // the session journal is read (design §10).
        if let Some(address) = self.opts.address.take() {
            self.driver
                .event(ShellEvent::Command(Command::Navigate(address)));
            self.navigated = true;
        } else {
            let now = Monotonic(self.now_ms());
            self.send(ShellEvent::Tick(now));
        }
        self.apply_ops(event_loop);
    }

    fn send(&mut self, ev: ShellEvent) {
        self.driver.event(ev);
    }
}

impl ApplicationHandler<Wake> for App {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause {
            self.next_tick = None;
            let now = Monotonic(self.now_ms());
            self.send(ShellEvent::Tick(now));
            self.apply_ops(event_loop);
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title(self.driver.window_title(PRODUCT))
            .with_inner_size(PhysicalSize::new(DEFAULT_WIDTH, DEFAULT_HEIGHT));
        let window = match event_loop.create_window(attributes) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                let f = Failure::new(EXIT_NO_DISPLAY, format!("cannot open a window: {e}"));
                return self.fail(event_loop, f);
            }
        };
        match Presenter::new(window.clone()) {
            Ok(p) => self.presenter = Some(p),
            Err(e) => {
                let f = Failure::new(EXIT_NO_DISPLAY, format!("cannot draw on the window: {e}"));
                return self.fail(event_loop, f);
            }
        }
        // Text input goes through the input method everywhere (address bar and pages).
        window.set_ime_allowed(true);
        self.send(input::resize(window.inner_size()));
        self.redraw_asked = true;
        window.request_redraw();
        self.window = Some(window);
        self.apply_ops(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: Wake) {
        self.wake_pending.store(false, Ordering::Release);
        self.driver.poll();
        self.apply_ops(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let mods = input::modifiers(self.modifiers);
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            WindowEvent::Resized(size) => self.send(input::resize(size)),
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(size) = self.window.as_ref().map(|w| w.inner_size()) {
                    self.send(input::resize(size));
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Focused(focused) => self.send(input::focus(focused)),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                // Keys held while the window gained focus are not presses.
                if !is_synthetic {
                    let text = event.text.as_ref().map(|t| t.as_str());
                    for ev in input::key(
                        &event.logical_key,
                        text,
                        event.state,
                        event.repeat,
                        self.modifiers,
                    ) {
                        self.send(ev);
                    }
                }
            }
            WindowEvent::Ime(ime) => {
                if let Some(ev) = input::ime(&ime) {
                    self.send(ev);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let ev = self.pointer.moved(position.x, position.y, mods);
                self.send(ev);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let now = self.now_ms();
                if let Some(ev) = self.pointer.button(button, state, mods, now) {
                    self.send(ev);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(ev) = input::wheel(delta, self.pointer.pos(), mods) {
                    self.send(ev);
                }
            }
            _ => {}
        }
        self.apply_ops(event_loop);
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // No orphans: child processes are killed and waited for while the window closes.
        self.driver.shutdown();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let animating = self.driver.animating();
        if animating || self.driver.loading() {
            // An idle timer further off than one animation step is brought forward.
            let soon = Instant::now() + if animating { FRAME_TICK } else { TICK };
            let next = match self.next_tick {
                Some(t) if t <= soon => t,
                _ => soon,
            };
            self.next_tick = Some(next);
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
        } else {
            // A wake for input or the network keeps the idle timer where it was.
            let next = *self
                .next_tick
                .get_or_insert_with(|| Instant::now() + IDLE_TICK);
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
        }
    }
}
