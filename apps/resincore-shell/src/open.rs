//! The window commands (ADR 0016):
//!
//! ```text
//! resincore open [--exit-after-first-frame | --exit-after-load] [--single-process]
//!                [--no-sandbox] [--profile <dir>] [<url|path>]
//! resincore view [--exit-after-first-frame] [<url|path>]
//! ```
//!
//! `open` is the full browser (phase-3 design §15): tabs, the address bar, pages in renderers,
//! drawn by `resincore_browser::Browser` in the window of [`crate::window`]. [`run`] parses the
//! command line, turns a path into a `file:` URL and picks the runtime ([`make_backend`]):
//! renderers and the network in child processes of this executable (`ProcessRuntime`,
//! design §13), or with `--single-process` on threads of this process (`InProcessRuntime`).
//! The profile is `--profile <dir>` or the user's (`resincore_platform::dirs::profile_dir`): the
//! browser keeps its history, bookmarks, downloads, session and settings there
//! (`resincore_browser::Profile::open`, opened once the event loop exists), and the network
//! process its cookies, HSTS entries and cache in `<profile>/network`. A profile that cannot be
//! opened is left as it is and the browser runs on an ephemeral one, saying so. Downloads go to
//! the user's downloads folder, or with `--profile` to the profile's own `Downloads`. When the
//! user restarts into a staged update, the window closes and [`run`] starts this executable
//! again with the same options (the session brings the tabs back).
//!
//! `view` keeps the phase-2 single-page window (phase-2 design §9) for tests and comparison.
//! Only this module and `window/` use `winit` (design §3 rule 2). Everything of `view` that can
//! be tested without a display — history, the address bar, scrolling, hit testing and
//! composing a frame — is in [`Browser`], which knows nothing about `winit`; [`App`] only
//! translates window events into [`Input`]s and presents the frames.
//!
//! The chrome (address bar, back and forward buttons) is drawn by [`draw_chrome`] as a
//! display list, with its text shaped by [`UiText`] (the embedded UI font), and rastered by
//! the same rasterizer as the page, which `resincore-render` draws. Scrolling moves the rows
//! that stay visible and paints only the rows that scroll in. Loading is blocking, on the
//! main thread (phase 2 has no worker threads).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use resincore_browser::{InProcessRuntime, ProcessRuntime, Profile, TilePools};
use resincore_gfx::present::Presenter;
use resincore_gfx::{Canvas, DisplayList, Item, Rgba};
use resincore_ipc::types::BuildId;
use resincore_render::{PxRect, UiText, Viewport};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use crate::dump::{self, EXIT_GENERAL, EXIT_USAGE, Failure};
use crate::render::{self, DEFAULT_HEIGHT, DEFAULT_WIDTH, Document, MAX_CANVAS};
use crate::window::{self, Backend};

/// Exit code: no display, or the window or its drawing surface could not be created.
/// (Not in the phase-0 table, which stops at 8 here; 10-19 belong to `update`.)
pub const EXIT_NO_DISPLAY: u8 = 9;

const USAGE: &str = "\
  resincore open [--exit-after-first-frame | --exit-after-load] [--single-process]
                 [--no-sandbox] [--profile <dir>] [<url|path>]
      open the browser (1280x800); --exit-after-first-frame prints 'first_frame_us <n>'
      (microseconds from start to the first present) on stderr and exits;
      --exit-after-load (tests) prints 'loaded <state>' and 'child_pids <pid>...' once the
      page has loaded, and exits; --single-process runs pages and the network in this
      process; --no-sandbox runs the child processes without a sandbox (debugging only);
      --profile keeps the profile in <dir> instead of the user's
";

const VIEW_USAGE: &str = "\
  resincore view [--exit-after-first-frame] [<url|path>]
      open the single-page window of phase 2 (1280x800)
";

/// Height of the chrome strip at the top of the window.
pub const CHROME_H: u32 = 40;
/// Height of one text line for scrolling (arrow keys, wheel notches, page overlap).
const LINE_H: u32 = 18;
/// Scroll step of the arrow keys and of one wheel notch line.
const LINE_STEP: i64 = 3 * LINE_H as i64;
/// Size of the address bar text (px).
const UI_TEXT_PX: u32 = 14;

// Chrome colours.
const CHROME_BG: Rgba = Rgba::rgb(0xF1, 0xF3, 0xF4);
const CHROME_LINE: Rgba = Rgba::rgb(0xDA, 0xDC, 0xE0);
const BUTTON_FG: Rgba = Rgba::rgb(0x3C, 0x40, 0x43);
const BUTTON_OFF: Rgba = Rgba::rgb(0xBD, 0xC1, 0xC6);
const FIELD_BG: Rgba = Rgba::WHITE;
const FOCUS: Rgba = Rgba::rgb(0x1A, 0x73, 0xE8);
const SELECTION: Rgba = Rgba::rgb(0xC6, 0xDA, 0xFC);
const TEXT: Rgba = Rgba::rgb(0x20, 0x21, 0x24);

/// Back button.
const BACK: PxRect = PxRect::new(8, 6, 28, 28);
/// Forward button.
const FORWARD: PxRect = PxRect::new(40, 6, 28, 28);

/// The address field for a window `width` pixels wide.
fn address_rect(width: u32) -> PxRect {
    PxRect::new(76, 6, width.saturating_sub(84).max(1), 28)
}

/// What `open` or `view` was asked to do.
#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    target: Option<String>,
    exit_after_first_frame: bool,
    exit_after_load: bool,
    single_process: bool,
    no_sandbox: bool,
    profile: Option<PathBuf>,
}

/// Parse the arguments of `open`, or of `view` (which has only `--exit-after-first-frame`).
fn parse_args(args: &[String], view: bool) -> Result<Args, Failure> {
    let text = if view { VIEW_USAGE } else { USAGE };
    let usage = |m: String| Failure::new(EXIT_USAGE, format!("{m}\n\nusage:\n{text}"));
    let mut a = Args::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--exit-after-first-frame" => a.exit_after_first_frame = true,
            "--exit-after-load" if !view => a.exit_after_load = true,
            "--single-process" if !view => a.single_process = true,
            "--no-sandbox" if !view => a.no_sandbox = true,
            "--profile" if !view => match it.next() {
                Some(dir) if !dir.is_empty() => a.profile = Some(PathBuf::from(dir)),
                _ => return Err(usage("--profile needs a directory".into())),
            },
            flag if flag.starts_with('-') => return Err(usage(format!("unknown option '{flag}'"))),
            positional => {
                if a.target.is_some() {
                    return Err(usage(format!("unexpected argument '{positional}'")));
                }
                a.target = Some(positional.to_owned());
            }
        }
    }
    if a.exit_after_load && (a.exit_after_first_frame || a.target.is_none()) {
        return Err(usage(
            "--exit-after-load needs a <url|path> and no --exit-after-first-frame".into(),
        ));
    }
    Ok(a)
}

/// The network process's directory in profile `profile`.
fn network_dir(profile: &Path) -> PathBuf {
    profile.join("network")
}

/// The child-process runtime of `open`, prepared while the window opens: this executable and
/// its build id, hashed on a thread (renderer processes refuse a browser whose build id is not
/// the SHA-256 of their executable, design §12.2).
struct ProcessPlan {
    exe: io::Result<PathBuf>,
    build: Option<JoinHandle<io::Result<BuildId>>>,
    /// The profile directory, if there is one.
    profile: Option<PathBuf>,
    no_sandbox: bool,
}

impl ProcessPlan {
    /// Start hashing the executable.
    fn start(profile: Option<PathBuf>, no_sandbox: bool) -> ProcessPlan {
        let exe = std::env::current_exe();
        let build = exe.as_ref().ok().cloned().and_then(|exe| {
            std::thread::Builder::new()
                .name("resincore-build-id".into())
                .spawn(move || crate::role::build_id_of(&exe))
                .ok()
        });
        ProcessPlan {
            exe,
            build,
            profile,
            no_sandbox,
        }
    }

    /// The runtime: children run this executable; nothing starts before the first request.
    fn backend(self) -> io::Result<Backend> {
        let exe = self.exe?;
        let build = match self.build {
            Some(thread) => thread
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("the build id thread panicked")))?,
            None => crate::role::build_id_of(&exe)?,
        };
        let pools = TilePools::new();
        let mut runtime = ProcessRuntime::new(exe, pools.clone()).no_sandbox(self.no_sandbox);
        if let Some(spec) = crate::timezone::spec() {
            runtime = runtime.child_env(crate::timezone::TZ_ENV, spec);
        }
        if let Some(dir) = &self.profile {
            runtime = runtime.profile_dir(network_dir(dir));
        }
        Ok(Backend {
            runtime: Box::new(runtime),
            build,
            pools: Some(pools),
            no_sandbox: self.no_sandbox,
        })
    }
}

/// The runtime of `open` (design §13.1): child processes as `plan` says, or with no plan
/// (`--single-process`) renderers on threads and the network in this process. A child-process
/// runtime that cannot be set up falls back to the in-process one, with a message on stderr.
/// Called once the event loop exists; neither runtime starts a thread or a process before the
/// first request.
fn make_backend(plan: Option<ProcessPlan>) -> Backend {
    let Some(plan) = plan else {
        return Backend::in_process(sampled_in_process());
    };
    match plan.backend() {
        Ok(backend) => backend,
        Err(e) => {
            eprintln!(
                "resincore: cannot use child processes ({e}); pages and the network run in \
                 this process instead (as with --single-process)"
            );
            Backend::in_process(sampled_in_process())
        }
    }
}

/// The in-process runtime of `open`, measuring this process's memory (design §16.3).
fn sampled_in_process() -> InProcessRuntime {
    InProcessRuntime::new().memory_source(
        Box::new(resincore_browser::OsMemory),
        resincore_browser::MEMORY_SAMPLE_INTERVAL,
    )
}

/// `file:` URL text for an absolute path: Windows (`C:\x`, `\\?\C:\x`, `\\?\UNC\host\share`)
/// or Unix (`/x`). `%`, `#`, `?` and spaces are escaped; the URL parser escapes the rest.
fn path_to_file_url(path: &str) -> String {
    let path = match path.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
    };
    let path = path.replace('\\', "/");
    let mut url = String::from("file:");
    if path.starts_with("//") {
        // `//host/share/...`: the host follows `file:` directly.
    } else if path.starts_with('/') {
        url.push_str("//");
    } else {
        url.push_str("///");
    }
    for c in path.chars() {
        match c {
            '%' => url.push_str("%25"),
            '#' => url.push_str("%23"),
            '?' => url.push_str("%3F"),
            ' ' => url.push_str("%20"),
            c => url.push(c),
        }
    }
    url
}

/// What the address bar opens for a command-line target: an existing path as a `file:` URL,
/// anything else as typed.
pub(crate) fn initial_address(target: &str) -> String {
    let path = Path::new(target);
    if !path.exists() {
        return target.to_owned();
    }
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path_to_file_url(&abs.to_string_lossy())
}

/// Run `resincore open` with the arguments after `open`: the full browser. `started` is taken
/// at the top of `main`.
pub fn run(args: &[String], started: Instant) -> Result<(), Failure> {
    let args = parse_args(args, false)?;
    // Taken now: an update renames the running file, and a restart must start the new one.
    let exe = std::env::current_exe().ok();
    let profile_dir = args
        .profile
        .clone()
        .or_else(resincore_platform::dirs::profile_dir);
    if profile_dir.is_none() {
        eprintln!("resincore: no profile directory; nothing of this session is kept");
    }
    let plan = if args.single_process {
        None
    } else {
        if args.no_sandbox {
            eprintln!(
                "resincore: warning: --no-sandbox: child processes run without a sandbox \
                 (debugging only)"
            );
        }
        Some(ProcessPlan::start(profile_dir.clone(), args.no_sandbox))
    };
    let opts = window::Options {
        started,
        address: args.target.as_deref().map(initial_address),
        exit_after_first_frame: args.exit_after_first_frame,
        exit_after_load: args.exit_after_load,
    };
    let chosen = args.profile.is_some();
    let system_exe = exe.clone();
    let closed = window::run(opts, move || window::Setup {
        backend: make_backend(plan),
        profile: open_profile(profile_dir.as_deref(), chosen),
        system: Box::new(window::RealSystem::new(system_exe)),
    })?;
    if closed.restart {
        restart(exe.as_deref(), &args)?;
    }
    Ok(())
}

/// The browser's profile in `dir` (`None`: there is no profile directory). `chosen`: the
/// directory came from `--profile` (downloads then stay inside it, so tests write nothing to
/// the user's folders). A profile that cannot be opened is not touched: the browser runs on
/// an ephemeral one.
fn open_profile(dir: Option<&Path>, chosen: bool) -> Profile {
    let Some(dir) = dir else {
        return Profile::ephemeral();
    };
    match Profile::open(dir) {
        Ok(mut profile) => {
            if !chosen && let Some(downloads) = resincore_platform::dirs::downloads_dir() {
                profile.set_downloads_dir(downloads);
            }
            profile
        }
        Err(e) => {
            eprintln!(
                "resincore: cannot open the profile in {} ({e}); it is left as it is, and \
                 nothing of this session is kept",
                dir.display()
            );
            Profile::ephemeral()
        }
    }
}

/// The arguments `open` is started with again after an update: the same options, no page
/// (the session journal brings the tabs back).
fn restart_args(args: &Args) -> Vec<std::ffi::OsString> {
    let mut v: Vec<std::ffi::OsString> = vec!["open".into()];
    if args.single_process {
        v.push("--single-process".into());
    }
    if args.no_sandbox {
        v.push("--no-sandbox".into());
    }
    if let Some(dir) = &args.profile {
        v.push("--profile".into());
        v.push(dir.clone().into_os_string());
    }
    v
}

/// Start `exe` again (after the window closed, its children were stopped and the profile was
/// closed). The new process runs on its own; this one exits.
fn restart(exe: Option<&Path>, args: &Args) -> Result<(), Failure> {
    let Some(exe) = exe else {
        return Err(Failure::new(
            EXIT_GENERAL,
            "cannot restart: the executable's path is unknown; start ResinCore Browser again"
                .to_owned(),
        ));
    };
    match std::process::Command::new(exe)
        .args(restart_args(args))
        .spawn()
    {
        Ok(_) => Ok(()),
        Err(e) => Err(Failure::new(
            EXIT_GENERAL,
            format!(
                "cannot restart {} ({e}); start ResinCore Browser again",
                exe.display()
            ),
        )),
    }
}

/// Run `resincore view` with the arguments after `view`: the phase-2 single-page window.
/// `started` is taken at the top of `main`.
pub fn run_view(args: &[String], started: Instant) -> Result<(), Failure> {
    let args = parse_args(args, true)?;
    let event_loop = EventLoop::new().map_err(|e| {
        Failure::new(
            EXIT_NO_DISPLAY,
            format!("cannot open a window (no display?): {e}"),
        )
    })?;
    let mut app = App {
        started,
        exit_after_first_frame: args.exit_after_first_frame,
        initial: args.target,
        window: None,
        presenter: None,
        browser: Browser::new(DEFAULT_WIDTH, DEFAULT_HEIGHT, render::load_document),
        modifiers: ModifiersState::empty(),
        cursor: (0, 0),
        presented: false,
        failure: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| Failure::new(EXIT_GENERAL, format!("window event loop: {e}")))?;
    match app.failure {
        Some(f) => Err(f),
        None => Ok(()),
    }
}

/// The `winit` side of `view`: the window, its presenter and event translation.
struct App {
    started: Instant,
    exit_after_first_frame: bool,
    initial: Option<String>,
    window: Option<Arc<Window>>,
    presenter: Option<Presenter<Arc<Window>>>,
    browser: Browser,
    modifiers: ModifiersState,
    cursor: (i32, i32),
    presented: bool,
    failure: Option<Failure>,
}

impl App {
    fn fail(&mut self, event_loop: &ActiveEventLoop, failure: Failure) {
        self.failure.get_or_insert(failure);
        event_loop.exit();
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        let frame = self.browser.frame();
        let Some(presenter) = self.presenter.as_mut() else {
            return;
        };
        if let Err(e) = presenter.present(frame) {
            let f = Failure::new(EXIT_GENERAL, format!("cannot draw the window: {e}"));
            self.fail(event_loop, f);
            return;
        }
        if !self.presented {
            self.presented = true;
            if self.exit_after_first_frame {
                eprintln!("first_frame_us {}", self.started.elapsed().as_micros());
                event_loop.exit();
            }
        }
    }

    /// Apply an input; redraw (and retitle) if it changed anything.
    fn apply(&mut self, input: Input) {
        if self.browser.handle(input) {
            if let Some(w) = &self.window {
                w.set_title(&self.browser.title());
                w.request_redraw();
            }
        }
    }

    fn key(&mut self, key: &WKey, text: Option<&str>) {
        let m = self.modifiers;
        let input = match key {
            WKey::Named(NamedKey::BrowserBack) => Input::Back,
            WKey::Named(NamedKey::BrowserForward) => Input::Forward,
            WKey::Named(NamedKey::ArrowLeft) if m.alt_key() => Input::Back,
            WKey::Named(NamedKey::ArrowRight) if m.alt_key() => Input::Forward,
            WKey::Named(NamedKey::F6) => Input::FocusAddress,
            WKey::Character(c)
                if (m.control_key() || m.super_key()) && c.eq_ignore_ascii_case("l") =>
            {
                Input::FocusAddress
            }
            WKey::Character(c) if m.alt_key() && c.eq_ignore_ascii_case("d") => Input::FocusAddress,
            WKey::Character(c)
                if (m.control_key() || m.super_key()) && c.eq_ignore_ascii_case("a") =>
            {
                Input::Key(Key::SelectAll)
            }
            WKey::Named(named) => match named {
                NamedKey::Enter => Input::Key(Key::Enter),
                NamedKey::Escape => Input::Key(Key::Escape),
                NamedKey::Backspace => Input::Key(Key::Backspace),
                NamedKey::Delete => Input::Key(Key::Delete),
                NamedKey::ArrowLeft => Input::Key(Key::Left),
                NamedKey::ArrowRight => Input::Key(Key::Right),
                NamedKey::ArrowUp => Input::Key(Key::Up),
                NamedKey::ArrowDown => Input::Key(Key::Down),
                NamedKey::Home => Input::Key(Key::Home),
                NamedKey::End => Input::Key(Key::End),
                NamedKey::PageUp => Input::Key(Key::PageUp),
                NamedKey::PageDown => Input::Key(Key::PageDown),
                NamedKey::Space if m.shift_key() => Input::Key(Key::ShiftSpace),
                NamedKey::Space => Input::Key(Key::Space),
                _ => return,
            },
            _ if m.control_key() || m.super_key() || m.alt_key() => return,
            _ => match text {
                Some(t) if !t.is_empty() => Input::Text(t.to_owned()),
                _ => return,
            },
        };
        self.apply(input);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("ResinCore Browser")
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
        let size = window.inner_size();
        self.browser.resize(size.width, size.height);
        match self.initial.take() {
            Some(target) => self.browser.open(&target),
            None => self.browser.address.focus_all(),
        }
        window.set_title(&self.browser.title());
        window.request_redraw();
        self.window = Some(window);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            WindowEvent::Resized(size) => {
                self.browser.resize(size.width, size.height);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let text = event.text.as_ref().map(|t| t.as_str());
                self.key(&event.logical_key, text);
            }
            WindowEvent::CursorMoved { position, .. } => {
                // Saturating float-to-int conversion: off-window positions cannot overflow.
                self.cursor = (position.x as i32, position.y as i32);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => match button {
                MouseButton::Left => self.apply(Input::Click {
                    x: self.cursor.0,
                    y: self.cursor.1,
                }),
                MouseButton::Back => self.apply(Input::Back),
                MouseButton::Forward => self.apply(Input::Forward),
                _ => {}
            },
            WindowEvent::MouseWheel { delta, .. } => {
                // winit: positive y scrolls up (content moves down).
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -(f64::from(y) * LINE_STEP as f64),
                    MouseScrollDelta::PixelDelta(p) => -p.y,
                };
                if dy.is_finite() {
                    self.apply(Input::Scroll(dy as i64));
                }
            }
            _ => {}
        }
    }
}

/// A key, as far as the browser cares (independent of `winit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Enter / Return.
    Enter,
    /// Escape.
    Escape,
    /// Backspace.
    Backspace,
    /// Delete.
    Delete,
    /// Arrow left.
    Left,
    /// Arrow right.
    Right,
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Space (page down when the page has the focus).
    Space,
    /// Shift+Space (page up).
    ShiftSpace,
    /// Ctrl+A.
    SelectAll,
}

/// One user action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// A key press.
    Key(Key),
    /// Typed text.
    Text(String),
    /// Left click at window coordinates.
    Click {
        /// x in pixels.
        x: i32,
        /// y in pixels.
        y: i32,
    },
    /// Scroll the page by this many pixels (positive: down).
    Scroll(i64),
    /// Go back in history.
    Back,
    /// Go forward in history.
    Forward,
    /// Focus the address bar and select its text.
    FocusAddress,
}

/// Back/forward history kept in memory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    entries: Vec<String>,
    index: usize,
}

impl History {
    /// Most entries kept; the oldest are dropped first.
    const MAX: usize = 1000;

    /// The current entry.
    pub fn current(&self) -> Option<&str> {
        self.entries.get(self.index).map(String::as_str)
    }

    /// Visit `target`: it becomes the current entry and the forward entries are dropped.
    pub fn push(&mut self, target: &str) {
        if self.current() == Some(target) {
            return;
        }
        if !self.entries.is_empty() {
            self.entries.truncate(self.index + 1);
        }
        self.entries.push(target.to_owned());
        if self.entries.len() > Self::MAX {
            self.entries.remove(0);
        }
        self.index = self.entries.len() - 1;
    }

    /// Whether there is an entry before the current one.
    pub fn can_back(&self) -> bool {
        self.index > 0
    }

    /// Whether there is an entry after the current one.
    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    /// Step back; the new current entry.
    pub fn back(&mut self) -> Option<&str> {
        if !self.can_back() {
            return None;
        }
        self.index -= 1;
        self.current()
    }

    /// Step forward; the new current entry.
    pub fn forward(&mut self) -> Option<&str> {
        if !self.can_forward() {
            return None;
        }
        self.index += 1;
        self.current()
    }
}

/// The text field of the address bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddressBar {
    /// The text.
    pub text: String,
    /// Caret position: a byte offset on a character boundary.
    pub cursor: usize,
    /// Keyboard focus.
    pub focused: bool,
    /// All of the text is selected (typing replaces it).
    pub all_selected: bool,
}

impl AddressBar {
    /// Most characters the field holds.
    const MAX_LEN: usize = 8192;

    /// Show `text` (not focused).
    pub fn set(&mut self, text: &str) {
        self.text = text.chars().take(Self::MAX_LEN).collect();
        self.cursor = self.text.len();
        self.focused = false;
        self.all_selected = false;
    }

    /// Focus and select everything.
    pub fn focus_all(&mut self) {
        self.focused = true;
        self.all_selected = true;
        self.cursor = self.text.len();
    }

    fn take_selection(&mut self) -> bool {
        if self.all_selected {
            self.all_selected = false;
            self.text.clear();
            self.cursor = 0;
            true
        } else {
            false
        }
    }

    /// Insert typed text at the caret (control characters are dropped).
    pub fn insert(&mut self, s: &str) {
        self.take_selection();
        let room = Self::MAX_LEN.saturating_sub(self.text.chars().count());
        let clean: String = s.chars().filter(|c| !c.is_control()).take(room).collect();
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
    }

    fn prev_boundary(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self) -> usize {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    /// Edit with a key; `false` if the key does not edit the field.
    pub fn key(&mut self, key: Key) -> bool {
        match key {
            Key::Backspace => {
                if !self.take_selection() && self.cursor > 0 {
                    let p = self.prev_boundary();
                    self.text.replace_range(p..self.cursor, "");
                    self.cursor = p;
                }
            }
            Key::Delete => {
                if !self.take_selection() && self.cursor < self.text.len() {
                    let n = self.next_boundary();
                    self.text.replace_range(self.cursor..n, "");
                }
            }
            Key::Left => {
                self.all_selected = false;
                self.cursor = self.prev_boundary();
            }
            Key::Right => {
                self.all_selected = false;
                self.cursor = self.next_boundary();
            }
            Key::Home | Key::Up => {
                self.all_selected = false;
                self.cursor = 0;
            }
            Key::End | Key::Down => {
                self.all_selected = false;
                self.cursor = self.text.len();
            }
            Key::SelectAll => self.all_selected = true,
            Key::Space | Key::ShiftSpace => self.insert(" "),
            Key::Enter | Key::Escape | Key::PageUp | Key::PageDown => return false,
        }
        true
    }
}

/// What the address bar text means: a URL with a scheme, an existing path, or a host name
/// to try over `https` (the guess phase 0 left to the address bar).
pub fn resolve_input(input: &str) -> String {
    let t = input.trim();
    if t.is_empty() {
        return "about:blank".into();
    }
    const SCHEMES: &[&str] = &["http", "https", "file", "about", "data", "javascript"];
    if let Some(s) = dump::scheme(t) {
        if SCHEMES.iter().any(|k| k.eq_ignore_ascii_case(s)) {
            return t.to_owned();
        }
    }
    if Path::new(t).exists() {
        return t.to_owned();
    }
    let host_like = !t.contains(char::is_whitespace)
        && !t.contains('\\')
        && (t.contains('.') || t.starts_with("localhost"));
    if host_like {
        format!("https://{t}")
    } else {
        t.to_owned()
    }
}

/// Where a click landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Back,
    Forward,
    Address,
    Page,
    Chrome,
}

fn hit(x: i32, y: i32, width: u32) -> Hit {
    if y >= CHROME_H as i32 {
        Hit::Page
    } else if BACK.contains(x, y) {
        Hit::Back
    } else if FORWARD.contains(x, y) {
        Hit::Forward
    } else if address_rect(width).contains(x, y) {
        Hit::Address
    } else {
        Hit::Chrome
    }
}

/// What the chrome shows.
pub struct ChromeState<'a> {
    /// The address bar.
    pub address: &'a AddressBar,
    /// Back is possible.
    pub can_back: bool,
    /// Forward is possible.
    pub can_forward: bool,
}

/// A filled rectangle item (whole pixels).
fn fill(list: &mut DisplayList, r: PxRect, color: Rgba) {
    list.items.push(Item::FillRect {
        rect: r.to_units(),
        color,
    });
}

/// Draw the chrome strip (`CHROME_H` pixels high) at the top of `canvas`: a display list of
/// rectangles and [`UiText`] glyphs, rastered like a page.
pub fn draw_chrome(canvas: &mut Canvas, state: &ChromeState<'_>, text: &mut UiText) {
    let width = canvas.width;
    let mut list = DisplayList::default();
    fill(&mut list, PxRect::new(0, 0, width, CHROME_H - 1), CHROME_BG);
    fill(
        &mut list,
        PxRect::new(0, CHROME_H as i32 - 1, width, 1),
        CHROME_LINE,
    );

    for (rect, enabled, left) in [
        (BACK, state.can_back, true),
        (FORWARD, state.can_forward, false),
    ] {
        draw_arrow(
            &mut list,
            rect,
            left,
            if enabled { BUTTON_FG } else { BUTTON_OFF },
        );
    }

    let field = address_rect(width);
    let a = state.address;
    let border = if a.focused { FOCUS } else { CHROME_LINE };
    fill(&mut list, field, border);
    let inner = PxRect::new(
        field.x + 1,
        field.y + 1,
        field.width.saturating_sub(2),
        field.height.saturating_sub(2),
    );
    fill(&mut list, inner, FIELD_BG);
    let text_box = PxRect::new(
        inner.x + 7,
        inner.y,
        inner.width.saturating_sub(14),
        inner.height,
    );
    // Scroll the text so that the caret stays visible.
    let caret_x = text.advance(&a.text[..a.cursor.min(a.text.len())]);
    let shift = caret_x.saturating_sub(text_box.width.saturating_sub(2));
    let x = text_box.x.saturating_sub(shift.min(i32::MAX as u32) as i32);
    let line_h = text.line_height();
    let line_top = inner.y + (inner.height.saturating_sub(line_h) / 2) as i32;
    list.items.push(Item::PushClip {
        rect: text_box.to_units(),
    });
    if a.focused && a.all_selected && !a.text.is_empty() {
        let w = text.advance(&a.text);
        fill(&mut list, PxRect::new(x, line_top, w, line_h), SELECTION);
    }
    text.draw(&mut list, x, line_top, &a.text, TEXT);
    list.items.push(Item::PopClip);
    if a.focused {
        let cx = x.saturating_add(caret_x.min(i32::MAX as u32) as i32);
        list.items.push(Item::PushClip {
            rect: inner.to_units(),
        });
        fill(&mut list, PxRect::new(cx, line_top, 2, line_h), TEXT);
        list.items.push(Item::PopClip);
    }
    text.raster(&list, canvas, PxRect::new(0, 0, width, CHROME_H));
}

/// An arrow pointing left or right, centred in `rect`: a triangle head and a short shaft.
fn draw_arrow(list: &mut DisplayList, rect: PxRect, left: bool, color: Rgba) {
    let (cx, cy) = (
        rect.x + rect.width as i32 / 2,
        rect.y + rect.height as i32 / 2,
    );
    let half: i32 = 6;
    for dy in -half..=half {
        // The head's flat side is the column `cx`; its tip is `half` pixels away.
        let w = (half - dy.abs() + 1) as u32;
        let x = if left {
            cx - half + dy.abs()
        } else {
            cx + half - dy.abs() - w as i32 + 1
        };
        fill(list, PxRect::new(x, cy + dy, w, 1), color);
    }
    let shaft_x = if left { cx } else { cx - half };
    fill(
        list,
        PxRect::new(shaft_x, cy - 1, half as u32 + 1, 3),
        color,
    );
}

/// The browser without the window: history, address bar, current page and scroll offset.
pub struct Browser {
    history: History,
    /// The address bar.
    pub address: AddressBar,
    doc: Document,
    scroll_y: u32,
    width: u32,
    height: u32,
    load: fn(&str) -> Result<Document, Failure>,
    ui: UiText,
    /// The last frame and what it shows: `None` until the first frame.
    canvas: Option<Canvas>,
    /// Scroll offset the page area of `canvas` shows.
    painted_scroll: u32,
    /// The page area must be repainted (new page, new size).
    page_dirty: bool,
    /// The chrome must be repainted.
    chrome_dirty: bool,
}

impl Browser {
    /// A browser `width × height` pixels with a blank page; `load` fetches or reads pages.
    pub fn new(width: u32, height: u32, load: fn(&str) -> Result<Document, Failure>) -> Browser {
        let mut b = Browser {
            history: History::default(),
            address: AddressBar::default(),
            doc: Document::blank(),
            scroll_y: 0,
            width: 1,
            height: 1,
            load,
            ui: UiText::new(UI_TEXT_PX),
            canvas: None,
            painted_scroll: 0,
            page_dirty: true,
            chrome_dirty: true,
        };
        b.resize(width, height);
        b
    }

    /// Window title.
    pub fn title(&self) -> String {
        format!("{} - ResinCore Browser", self.doc.address)
    }

    /// Height of the page viewport.
    fn viewport_h(&self) -> u32 {
        self.height.saturating_sub(CHROME_H)
    }

    fn max_scroll(&self) -> u32 {
        self.doc
            .page
            .content_height()
            .saturating_sub(self.viewport_h())
    }

    /// The page viewport for the current window size.
    fn page_viewport(&self) -> Viewport {
        Viewport::new(self.width, self.viewport_h())
    }

    /// The window has a new size (each side clamped to 1..=MAX_CANVAS).
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.clamp(1, MAX_CANVAS);
        let height = height.clamp(1, MAX_CANVAS);
        if (width, height) != (self.width, self.height) {
            self.width = width;
            self.height = height;
            let viewport = self.page_viewport();
            self.doc.page.resize(viewport);
            self.page_dirty = true;
            self.chrome_dirty = true;
        }
        self.scroll_y = self.scroll_y.min(self.max_scroll());
    }

    /// Show `doc` and lay it out for the window.
    fn show(&mut self, mut doc: Document) {
        doc.page.resize(self.page_viewport());
        self.address.set(&doc.address);
        self.doc = doc;
        self.scroll_y = 0;
        self.page_dirty = true;
        self.chrome_dirty = true;
    }

    /// Load `target` without touching history (a failure shows an error page).
    fn load_target(&mut self, target: &str) {
        let doc = if target.eq_ignore_ascii_case("about:blank") {
            Document::blank()
        } else {
            (self.load)(target).unwrap_or_else(|f| Document::error(target, &f.message))
        };
        self.show(doc);
    }

    /// Go to what the user typed in the address bar (see [`resolve_input`]).
    pub fn navigate(&mut self, input: &str) {
        self.open(&resolve_input(input));
    }

    /// Go to `target` as given (a URL or a path, as on the command line of `dump`).
    pub fn open(&mut self, target: &str) {
        self.history.push(target);
        self.load_target(target);
    }

    /// Scroll by `dy` pixels (positive: down), clamped to the page.
    pub fn scroll_by(&mut self, dy: i64) -> bool {
        let new =
            (i64::from(self.scroll_y).saturating_add(dy)).clamp(0, i64::from(self.max_scroll()));
        let new = new as u32;
        let changed = new != self.scroll_y;
        self.scroll_y = new;
        changed
    }

    /// Current scroll offset of the page.
    #[cfg(test)]
    pub fn scroll_y(&self) -> u32 {
        self.scroll_y
    }

    /// The history.
    #[cfg(test)]
    pub fn history(&self) -> &History {
        &self.history
    }

    fn back(&mut self) -> bool {
        match self.history.back().map(str::to_owned) {
            Some(t) => {
                self.load_target(&t);
                true
            }
            None => false,
        }
    }

    fn forward(&mut self) -> bool {
        match self.history.forward().map(str::to_owned) {
            Some(t) => {
                self.load_target(&t);
                true
            }
            None => false,
        }
    }

    /// Apply one input; `true` if the frame changed.
    pub fn handle(&mut self, input: Input) -> bool {
        let changed = self.handle_inner(input);
        // Anything but a scroll may change the chrome (focus, text, history buttons).
        if changed && self.painted_scroll == self.scroll_y {
            self.chrome_dirty = true;
        }
        changed
    }

    fn handle_inner(&mut self, input: Input) -> bool {
        let page = i64::from(self.viewport_h().saturating_sub(LINE_H * 2).max(LINE_H));
        match input {
            Input::Back => self.back(),
            Input::Forward => self.forward(),
            Input::FocusAddress => {
                self.address.focus_all();
                true
            }
            Input::Scroll(dy) => self.scroll_by(dy),
            Input::Click { x, y } => match hit(x, y, self.width) {
                Hit::Back => self.back(),
                Hit::Forward => self.forward(),
                Hit::Address => {
                    if !self.address.focused {
                        self.address.focus_all();
                    } else {
                        self.address.all_selected = false;
                    }
                    true
                }
                Hit::Page | Hit::Chrome => {
                    let was = self.address.focused;
                    if was {
                        let current = self.doc.address.clone();
                        self.address.set(&current);
                    }
                    was
                }
            },
            Input::Text(t) if self.address.focused => {
                self.address.insert(&t);
                true
            }
            Input::Text(_) => false,
            Input::Key(Key::Enter) if self.address.focused => {
                let text = self.address.text.clone();
                self.navigate(&text);
                true
            }
            Input::Key(Key::Escape) if self.address.focused => {
                let current = self.doc.address.clone();
                self.address.set(&current);
                true
            }
            Input::Key(k) if self.address.focused => self.address.key(k),
            Input::Key(k) => match k {
                Key::Up => self.scroll_by(-LINE_STEP),
                Key::Down => self.scroll_by(LINE_STEP),
                Key::PageUp | Key::ShiftSpace => self.scroll_by(-page),
                Key::PageDown | Key::Space => self.scroll_by(page),
                Key::Home => self.scroll_by(i64::MIN),
                Key::End => self.scroll_by(i64::MAX),
                _ => false,
            },
        }
    }

    /// Compose the whole window: chrome on top, the page viewport below. Only what changed
    /// since the last frame is drawn: after a scroll, the rows that stay visible are moved
    /// and the rows that scroll in are painted.
    pub fn frame(&mut self) -> &Canvas {
        let (w, h) = (self.width, self.height);
        let fresh = self
            .canvas
            .as_ref()
            .is_none_or(|c| (c.width, c.height) != (w, h));
        if fresh {
            self.canvas = Some(Canvas::new(w, h).unwrap_or_default());
            self.page_dirty = true;
            self.chrome_dirty = true;
        }
        let vh = self.viewport_h();
        let viewport = PxRect::new(0, CHROME_H as i32, w, vh);
        let scroll = self.scroll_y.min(i32::MAX as u32) as i32;
        let canvas = self.canvas.get_or_insert_with(Canvas::default);
        if vh > 0 {
            if self.page_dirty {
                self.doc.page.paint(scroll, viewport, canvas);
            } else if self.painted_scroll != self.scroll_y {
                let from = self.painted_scroll.min(i32::MAX as u32) as i32;
                self.doc.page.scroll_paint(from, scroll, viewport, canvas);
            }
        }
        if self.chrome_dirty {
            let state = ChromeState {
                address: &self.address,
                can_back: self.history.can_back(),
                can_forward: self.history.can_forward(),
            };
            canvas.fill_rect_px(0, 0, w as i32, CHROME_H as i32, Rgba::WHITE);
            draw_chrome(canvas, &state, &mut self.ui);
        }
        self.page_dirty = false;
        self.chrome_dirty = false;
        self.painted_scroll = self.scroll_y;
        canvas
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_load(target: &str) -> Result<Document, Failure> {
        if target.contains("missing") {
            return Err(Failure::new(1, "no such page"));
        }
        let lines: String = (0..200)
            .map(|i| format!("<p>line {i} of {target}</p>"))
            .collect();
        Ok(Document::from_html(target, &lines))
    }

    fn dark(p: u32) -> bool {
        p & 0xFF < 0x80
    }

    fn browser() -> Browser {
        Browser::new(1280, 800, fake_load)
    }

    #[test]
    fn arguments() {
        let a =
            parse_args(&["--exit-after-first-frame".into(), "p.html".into()], false).expect("ok");
        assert_eq!(
            a,
            Args {
                target: Some("p.html".into()),
                exit_after_first_frame: true,
                ..Args::default()
            }
        );
        assert_eq!(parse_args(&[], false).expect("ok").target, None);
        let single = parse_args(&["--single-process".into()], false).expect("ok");
        assert!(single.single_process);
        let v: Vec<String> = [
            "--no-sandbox",
            "--profile",
            "p dir",
            "--exit-after-load",
            "x",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        assert_eq!(
            parse_args(&v, false).expect("ok"),
            Args {
                target: Some("x".into()),
                exit_after_load: true,
                no_sandbox: true,
                profile: Some(PathBuf::from("p dir")),
                ..Args::default()
            }
        );
        for view in [false, true] {
            for bad in [
                &["--x"][..],
                &["a", "b"][..],
                &["--profile"][..],
                &["--profile", ""][..],
                &["--exit-after-load"][..],
                &["--exit-after-load", "--exit-after-first-frame", "a"][..],
            ] {
                let v: Vec<String> = bad.iter().map(|s| (*s).to_owned()).collect();
                assert_eq!(parse_args(&v, view).expect_err("bad").code, EXIT_USAGE);
            }
        }
        // `view` is the phase-2 window: it has no runtime to choose.
        for flag in [
            "--single-process",
            "--no-sandbox",
            "--exit-after-load",
            "--profile",
        ] {
            let e = parse_args(&[flag.into(), "a".into()], true).expect_err("view");
            assert_eq!(e.code, EXIT_USAGE, "{flag}");
        }
        assert_eq!(network_dir(Path::new("p")), Path::new("p").join("network"));
    }

    /// A restart after an update starts `open` again with the same options and no page (the
    /// session brings the tabs back).
    #[test]
    fn restart_keeps_the_options() {
        let to_strings = |v: Vec<std::ffi::OsString>| -> Vec<String> {
            v.into_iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        let a = parse_args(&["https://a.test/".into()], false).expect("ok");
        assert_eq!(to_strings(restart_args(&a)), ["open"]);
        let flags: Vec<String> = ["--single-process", "--no-sandbox", "--profile", "p", "x"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let a = parse_args(&flags, false).expect("ok");
        assert_eq!(
            to_strings(restart_args(&a)),
            ["open", "--single-process", "--no-sandbox", "--profile", "p"]
        );
    }

    /// A profile directory that cannot be a profile (here: a file) leaves the file as it is
    /// and gives an ephemeral profile.
    #[test]
    fn a_broken_profile_is_left_alone() {
        let file =
            std::env::temp_dir().join(format!("resincore-not-a-profile-{}", std::process::id()));
        std::fs::write(&file, b"keep me").expect("write");
        let p = open_profile(Some(&file), true);
        assert!(p.is_ephemeral());
        assert_eq!(std::fs::read(&file).expect("read"), b"keep me");
        let _ = std::fs::remove_file(&file);
        assert!(open_profile(None, false).is_ephemeral());
    }

    /// Command-line paths become `file:` URLs the address bar opens.
    #[test]
    fn file_urls_for_paths() {
        for (path, want) in [
            (r"C:\dir\a b#1.html", "file:///C:/dir/a%20b%231.html"),
            (r"\\?\C:\x\y.html", "file:///C:/x/y.html"),
            (r"\\?\UNC\srv\share\p.html", "file://srv/share/p.html"),
            ("/home/u/p?.html", "file:///home/u/p%3F.html"),
            ("/tmp/100%.html", "file:///tmp/100%25.html"),
            ("/tmp/หน้า.html", "file:///tmp/หน้า.html"),
        ] {
            assert_eq!(path_to_file_url(path), want, "{path}");
        }
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let url = initial_address(manifest);
        assert!(
            url.starts_with("file:///") && url.ends_with("/Cargo.toml"),
            "{url}"
        );
        let parsed = resincore_url::Url::parse(&url).expect("parses");
        assert_eq!(parsed.scheme(), "file");
        assert_eq!(parsed.host_str(), Some(""));
        // Not a path: as typed (the browser's address bar decides what it means).
        assert_eq!(
            initial_address("https://example.com/"),
            "https://example.com/"
        );
        assert_eq!(initial_address("no-such-file.html"), "no-such-file.html");
    }

    /// Both modes give a runtime that starts quiet: nothing runs before the first request.
    /// The child-process one has tile pools and the build id of this executable.
    #[test]
    fn runtimes_start_quiet() {
        let exe = std::env::current_exe().expect("exe");
        for process in [true, false] {
            let plan = process.then(|| ProcessPlan::start(None, false));
            let mut backend = make_backend(plan);
            let mut out = Vec::new();
            backend.runtime.poll(&mut out);
            assert!(out.is_empty(), "{process}");
            assert_eq!(backend.pools.is_some(), process);
            if process {
                assert_eq!(
                    backend.build,
                    crate::role::build_id_of(&exe).expect("build id")
                );
            }
        }
    }

    #[test]
    fn history_back_forward() {
        let mut h = History::default();
        assert!(!h.can_back() && !h.can_forward() && h.back().is_none());
        h.push("a");
        h.push("b");
        h.push("b"); // reload: no new entry
        h.push("c");
        assert_eq!(h.back(), Some("b"));
        assert_eq!(h.back(), Some("a"));
        assert_eq!(h.back(), None);
        assert_eq!(h.forward(), Some("b"));
        h.push("d"); // drops "c"
        assert!(!h.can_forward());
        assert_eq!(h.back(), Some("b"));
        assert_eq!(h.back(), Some("a"));
    }

    #[test]
    fn address_bar_editing() {
        let mut a = AddressBar::default();
        a.set("https://example.com/");
        a.focus_all();
        a.insert("ทดสอบ");
        assert_eq!(a.text, "ทดสอบ");
        a.key(Key::Backspace);
        a.key(Key::Left);
        a.key(Key::Left);
        a.insert("x");
        assert_eq!(a.text, "ทดxสอ");
        a.key(Key::Delete);
        a.key(Key::Home);
        a.key(Key::Delete);
        a.key(Key::End);
        a.key(Key::Right);
        assert_eq!(a.text, "ดxอ");
        assert_eq!(a.cursor, a.text.len());
        a.insert("\u{7}\n");
        assert_eq!(a.text, "ดxอ");
        a.key(Key::SelectAll);
        a.key(Key::Backspace);
        assert!(a.text.is_empty());
        a.key(Key::Backspace);
        a.key(Key::Left);
        a.key(Key::Delete);
        a.insert(&"y".repeat(20_000));
        assert_eq!(a.text.len(), AddressBar::MAX_LEN);
    }

    #[test]
    fn input_resolution() {
        assert_eq!(resolve_input("  "), "about:blank");
        assert_eq!(resolve_input("http://a.b/"), "http://a.b/");
        assert_eq!(resolve_input("HTTPS://a.b/"), "HTTPS://a.b/");
        assert_eq!(resolve_input("example.com"), "https://example.com");
        assert_eq!(
            resolve_input("localhost:8000/x"),
            "https://localhost:8000/x"
        );
        assert_eq!(resolve_input("no-such-file"), "no-such-file");
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert_eq!(resolve_input(manifest), manifest);
    }

    #[test]
    fn navigation_and_history() {
        let mut b = browser();
        b.navigate("one");
        b.navigate("two");
        assert_eq!(b.address.text, "two");
        assert!(b.handle(Input::Back));
        assert_eq!(b.address.text, "one");
        assert!(!b.handle(Input::Back));
        assert!(b.handle(Input::Forward));
        assert_eq!(b.address.text, "two");
        // Typing a new address and pressing Enter.
        assert!(b.handle(Input::FocusAddress));
        assert!(b.handle(Input::Text("three".into())));
        assert!(b.handle(Input::Key(Key::Enter)));
        assert_eq!(b.address.text, "three");
        assert!(!b.address.focused);
        assert!(!b.history().can_forward());
        // The back button.
        assert!(b.handle(Input::Click { x: 20, y: 20 }));
        assert_eq!(b.address.text, "two");
        assert!(b.handle(Input::Click { x: 50, y: 20 }));
        assert_eq!(b.address.text, "three");
        // A page that fails shows an error page and stays in history.
        b.navigate("missing");
        assert_eq!(b.address.text, "missing");
        assert!(b.history().can_back());
        // Escape restores the address.
        b.handle(Input::FocusAddress);
        b.handle(Input::Text("zzz".into()));
        b.handle(Input::Key(Key::Escape));
        assert_eq!(b.address.text, "missing");
    }

    #[test]
    fn scrolling() {
        let mut b = browser();
        b.open("long.html");
        assert_eq!(b.scroll_y(), 0);
        assert!(!b.handle(Input::Key(Key::Up)));
        assert!(b.handle(Input::Key(Key::Down)));
        assert_eq!(b.scroll_y(), LINE_STEP as u32);
        b.handle(Input::Key(Key::PageDown));
        b.handle(Input::Key(Key::Space));
        let after_pages = b.scroll_y();
        assert!(after_pages > 1000);
        b.handle(Input::Key(Key::ShiftSpace));
        b.handle(Input::Key(Key::PageUp));
        assert_eq!(b.scroll_y(), LINE_STEP as u32);
        b.handle(Input::Scroll(i64::MAX));
        let bottom = b.scroll_y();
        assert_eq!(bottom, b.max_scroll());
        assert!(!b.handle(Input::Key(Key::End)));
        b.handle(Input::Key(Key::Home));
        assert_eq!(b.scroll_y(), 0);
        b.handle(Input::Scroll(-5));
        assert_eq!(b.scroll_y(), 0);
        // While the address bar has the focus, the keys edit it instead.
        b.handle(Input::FocusAddress);
        assert!(b.handle(Input::Key(Key::Space)));
        assert_eq!(b.scroll_y(), 0);
        assert_eq!(b.address.text, " ");
        // Clicking the page gives the focus back.
        assert!(b.handle(Input::Click { x: 400, y: 400 }));
        assert!(!b.address.focused);
        // Resizing keeps the offset inside the page.
        b.handle(Input::Key(Key::End));
        b.resize(1280, 16384);
        assert!(b.scroll_y() <= b.max_scroll());
    }

    #[test]
    fn frames() {
        let mut b = browser();
        b.open("page.html");
        let f = b.frame().clone();
        assert_eq!((f.width, f.height), (1280, 800));
        assert_eq!(f.pixels[0], resincore_gfx::premultiply(CHROME_BG));
        // Page text below the chrome, address text in it.
        assert!(
            f.pixels[CHROME_H as usize * 1280..]
                .iter()
                .any(|&p| dark(p))
        );
        assert!(
            f.pixels[..CHROME_H as usize * 1280]
                .iter()
                .any(|&p| dark(p))
        );
        // Scrolling moves rows and paints the rest: the same pixels as a full repaint.
        for step in [
            Input::Key(Key::Down),
            Input::Key(Key::PageDown),
            Input::Scroll(-7),
        ] {
            b.handle(step);
            let scrolled = b.frame().clone();
            b.page_dirty = true;
            let full = b.frame().clone();
            assert!(scrolled == full, "scroll blit differs from a full repaint");
        }
        b.handle(Input::Key(Key::End));
        let _ = b.frame();
        // Degenerate window sizes do not panic.
        for (w, h) in [(0, 0), (1, 1), (5, 39), (90, 41), (u32::MAX, 3)] {
            b.resize(w, h);
            let f = b.frame();
            assert_eq!(f.pixels.len(), f.width as usize * f.height as usize);
        }
        b.handle(Input::FocusAddress);
        b.handle(Input::Text("x".repeat(500)));
        b.resize(300, 100);
        let _ = b.frame();
    }
}
