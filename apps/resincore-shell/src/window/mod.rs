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
//! - [`frame`]: the window without an OS title bar: one header row holds the chrome and the
//!   window buttons (the Windows caption hook, Linux edges, macOS traffic lights).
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
mod frame;
mod input;
mod system;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use resincore_browser::{
    Command, Monotonic, PRODUCT, ShellEvent, Theme, WindowButton, WindowOp, WindowState,
};
use resincore_gfx::present::Presenter;
use resincore_platform::CaptionNotice;
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton};
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::ModifiersState;
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId};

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
    let frame_proxy = Mutex::new(proxy.clone());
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
        frame: None,
        frame_wake: Some(Box::new(move || {
            if let Ok(p) = frame_proxy.lock() {
                let _ = p.send_event(Wake);
            }
        })),
        edge: None,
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
    /// The window's frame (set when the window is made).
    frame: Option<frame::Frame>,
    /// Wakes the loop for the caption hook (taken when the window is made).
    frame_wake: Option<Box<dyn Fn() + Send + Sync>>,
    /// The window edge under the pointer, when the window resizes itself (Linux).
    edge: Option<ResizeDirection>,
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
            for op in &ops.window {
                match op {
                    WindowOp::Drag => {
                        if let Err(e) = w.drag_window() {
                            eprintln!("resincore: cannot move the window: {e}");
                        }
                    }
                    WindowOp::Minimize => w.set_minimized(true),
                    WindowOp::ToggleMaximize => w.set_maximized(!w.is_maximized()),
                }
            }
            if let Some(f) = &self.frame {
                f.set_regions(&self.driver.caption_regions());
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

    /// Tell the browser how the frame looks now (after a resize, maximise, DPI change).
    fn send_window_state(&mut self) {
        let (Some(w), Some(f)) = (&self.window, &self.frame) else {
            return;
        };
        // The system's light or dark setting (Windows `AppsUseLightTheme`, macOS
        // `AppleInterfaceStyle`, through the window). Where the window system does not say
        // (often on Linux): the GNOME / GTK setting, else light. It also becomes the pages'
        // `prefers-color-scheme`.
        let theme = match w.theme() {
            Some(winit::window::Theme::Dark) => Theme::Dark,
            Some(winit::window::Theme::Light) => Theme::Light,
            None if cfg!(all(unix, not(target_os = "macos"))) && *linux_dark() => Theme::Dark,
            None => Theme::Light,
        };
        let state = WindowState {
            caption: f.caption,
            maximized: w.is_maximized(),
            theme,
        };
        self.send(ShellEvent::WindowState(state));
    }

    /// What the caption hook saw of the maximise button (Windows).
    fn caption_notices(&mut self) {
        let notices = match self.frame.as_ref().and_then(|f| f.hook.as_ref()) {
            Some(h) => h.take_notices(),
            None => return,
        };
        for n in notices {
            match n {
                CaptionNotice::MaximizeHover(on) => {
                    let h = on.then_some(WindowButton::Maximize);
                    self.send(ShellEvent::CaptionHover(h));
                }
                CaptionNotice::MaximizeClick => {
                    if let Some(w) = &self.window {
                        w.set_maximized(!w.is_maximized());
                    }
                }
            }
        }
    }

    /// The pointer moved: over a window edge (when the window resizes itself), show a resize
    /// cursor. Returns whether the point is on an edge.
    fn track_edge(&mut self, x: f64, y: f64) -> bool {
        let (Some(w), Some(f)) = (&self.window, &self.frame) else {
            return false;
        };
        let edge = if f.own_edges() && !w.is_maximized() {
            let size = w.inner_size();
            let border = frame::edge_px(w.scale_factor());
            frame::resize_direction(x, y, size.width, size.height, border)
        } else {
            None
        };
        if edge != self.edge {
            w.set_cursor(edge.map_or(CursorIcon::Default, frame::resize_cursor));
            self.edge = edge;
        }
        edge.is_some()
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
        let attributes = frame::attributes(
            Window::default_attributes()
                .with_title(self.driver.window_title(PRODUCT))
                .with_inner_size(PhysicalSize::new(DEFAULT_WIDTH, DEFAULT_HEIGHT)),
        );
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
        let wake = self.frame_wake.take().unwrap_or_else(|| Box::new(|| {}));
        self.frame = Some(frame::Frame::install(&window, wake));
        // Text input goes through the input method everywhere (address bar and pages).
        window.set_ime_allowed(true);
        self.send(input::resize(window.inner_size()));
        self.redraw_asked = true;
        window.request_redraw();
        self.window = Some(window);
        self.send_window_state();
        self.apply_ops(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: Wake) {
        self.wake_pending.store(false, Ordering::Release);
        self.caption_notices();
        self.driver.poll();
        self.apply_ops(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let mods = input::modifiers(self.modifiers);
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            WindowEvent::Resized(size) => {
                self.send(input::resize(size));
                self.send_window_state();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let (Some(w), Some(f)) = (&self.window, &mut self.frame) {
                    f.rescale(w);
                }
                if let Some(size) = self.window.as_ref().map(|w| w.inner_size()) {
                    self.send(input::resize(size));
                }
                self.send_window_state();
            }
            WindowEvent::CursorLeft { .. } => self.send(ShellEvent::PointerLeft),
            WindowEvent::ThemeChanged(_) => self.send_window_state(),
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
                self.track_edge(position.x, position.y);
                let ev = self.pointer.moved(position.x, position.y, mods);
                self.send(ev);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let (Some(d), Some(w)) = (self.edge, &self.window) {
                    if state == ElementState::Pressed && button == MouseButton::Left {
                        if let Err(e) = w.drag_resize_window(d) {
                            eprintln!("resincore: cannot resize the window: {e}");
                        }
                        return;
                    }
                }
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
        // A renderer timer (setTimeout) due sooner than the next tick brings it forward.
        if let Some(w) = self.driver.next_wake() {
            let wait = w.0.saturating_sub(self.now_ms());
            let at = Instant::now() + std::time::Duration::from_millis(wait);
            if self.next_tick.is_none_or(|t| at < t) {
                self.next_tick = Some(at);
            }
        }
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

/// The Linux desktop's dark preference, read once (it starts a `gsettings` process).
fn linux_dark() -> &'static bool {
    static DARK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    DARK.get_or_init(resincore_platform::appearance::linux_prefers_dark)
}
