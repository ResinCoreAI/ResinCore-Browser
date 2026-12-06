//! `resincore open`: the browser window (phase-2 design §9, ADR 0016).
//!
//! ```text
//! resincore open [--exit-after-first-frame] [<url|path>]
//! ```
//!
//! This is the only module that uses `winit` (design §3 rule 2). Everything that can be
//! tested without a display — history, the address bar, scrolling, hit testing and composing
//! a frame — is in [`Browser`], which knows nothing about `winit`; [`App`] only translates
//! window events into [`Input`]s and presents the frames.
//!
//! The chrome (address bar, back and forward buttons) is drawn by [`draw_chrome`] through a
//! [`TextPainter`]; the page through the seams of `render.rs`. Loading is blocking, on the
//! main thread (phase 2 has no worker threads).

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use patina_gfx::present::Presenter;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use crate::dump::{self, EXIT_GENERAL, EXIT_USAGE, Failure};
use crate::render::{
    self, BlockText, Canvas, DEFAULT_HEIGHT, DEFAULT_WIDTH, Document, LINE_H, MAX_CANVAS,
    PageLayout, Rect, TextPainter, blit_rows, fill_rect, new_canvas,
};

/// Exit code: no display, or the window or its drawing surface could not be created.
/// (Not in the phase-0 table, which stops at 8 here; 10-19 belong to `update`.)
pub const EXIT_NO_DISPLAY: u8 = 9;

const USAGE: &str = "\
  resincore open [--exit-after-first-frame] [<url|path>]
      open a browser window (1280x800); --exit-after-first-frame prints
      'first_frame_us <n>' (microseconds from start to the first present) on stderr and exits
";

/// Height of the chrome strip at the top of the window.
pub const CHROME_H: u32 = 40;
/// Scroll step of the arrow keys and of one wheel notch line.
const LINE_STEP: i64 = 3 * LINE_H as i64;

// Chrome colours, `0xRRGGBBAA`.
const CHROME_BG: u32 = 0xF1F3_F4FF;
const CHROME_LINE: u32 = 0xDADC_E0FF;
const BUTTON_FG: u32 = 0x3C40_43FF;
const BUTTON_OFF: u32 = 0xBDC1_C6FF;
const FIELD_BG: u32 = 0xFFFF_FFFF;
const FOCUS: u32 = 0x1A73_E8FF;
const SELECTION: u32 = 0xC6DA_FCFF;

/// Back button.
const BACK: Rect = Rect::new(8, 6, 28, 28);
/// Forward button.
const FORWARD: Rect = Rect::new(40, 6, 28, 28);

/// The address field for a window `width` pixels wide.
fn address_rect(width: u32) -> Rect {
    Rect::new(76, 6, width.saturating_sub(84).max(1), 28)
}

/// What `open` was asked to do.
#[derive(Debug, PartialEq, Eq)]
struct Args {
    target: Option<String>,
    exit_after_first_frame: bool,
}

fn parse_args(args: &[String]) -> Result<Args, Failure> {
    let usage = |m: String| Failure::new(EXIT_USAGE, format!("{m}\n\nusage:\n{USAGE}"));
    let mut a = Args {
        target: None,
        exit_after_first_frame: false,
    };
    for arg in args {
        match arg.as_str() {
            "--exit-after-first-frame" => a.exit_after_first_frame = true,
            flag if flag.starts_with('-') => return Err(usage(format!("unknown option '{flag}'"))),
            positional => {
                if a.target.is_some() {
                    return Err(usage(format!("unexpected argument '{positional}'")));
                }
                a.target = Some(positional.to_owned());
            }
        }
    }
    Ok(a)
}

/// Run `resincore open` with the arguments after `open`. `started` is taken at the top of
/// `main`.
pub fn run(args: &[String], started: Instant) -> Result<(), Failure> {
    let args = parse_args(args)?;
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

/// The `winit` side: the window, its presenter and event translation.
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
        let frame = self.browser.frame(&BlockText);
        let Some(presenter) = self.presenter.as_mut() else {
            return;
        };
        if let Err(e) = presenter.present(&frame) {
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

/// Draw the chrome strip (`CHROME_H` pixels high) at the top of `canvas`. Text goes through
/// `text`, so real glyphs replace the placeholder blocks without changes here.
pub fn draw_chrome(canvas: &mut Canvas, state: &ChromeState<'_>, text: &dyn TextPainter) {
    let width = canvas.width;
    let all = Rect::new(0, 0, width, canvas.height);
    fill_rect(canvas, Rect::new(0, 0, width, CHROME_H - 1), all, CHROME_BG);
    fill_rect(
        canvas,
        Rect::new(0, CHROME_H as i32 - 1, width, 1),
        all,
        CHROME_LINE,
    );

    for (rect, enabled, left) in [
        (BACK, state.can_back, true),
        (FORWARD, state.can_forward, false),
    ] {
        draw_arrow(
            canvas,
            rect,
            left,
            if enabled { BUTTON_FG } else { BUTTON_OFF },
        );
    }

    let field = address_rect(width);
    let a = state.address;
    let border = if a.focused { FOCUS } else { CHROME_LINE };
    fill_rect(canvas, field, all, border);
    let inner = Rect::new(
        field.x + 1,
        field.y + 1,
        field.w.saturating_sub(2),
        field.h.saturating_sub(2),
    );
    fill_rect(canvas, inner, all, FIELD_BG);
    let text_box = Rect::new(inner.x + 7, inner.y, inner.w.saturating_sub(14), inner.h);
    // Scroll the text so that the caret stays visible.
    let caret_x = text.advance(&a.text[..a.cursor.min(a.text.len())]);
    let shift = caret_x.saturating_sub(text_box.w.saturating_sub(2));
    let x = text_box.x.saturating_sub(shift.min(i32::MAX as u32) as i32);
    let line_top = inner.y + (inner.h.saturating_sub(text.line_height()) / 2) as i32;
    if a.focused && a.all_selected && !a.text.is_empty() {
        let w = text.advance(&a.text);
        fill_rect(
            canvas,
            Rect::new(x, line_top, w, text.line_height()),
            text_box,
            SELECTION,
        );
    }
    text.draw(canvas, x, line_top, &a.text, render::TEXT, text_box);
    if a.focused {
        let cx = x.saturating_add(caret_x.min(i32::MAX as u32) as i32);
        fill_rect(
            canvas,
            Rect::new(cx, line_top, 2, text.line_height()),
            inner,
            render::TEXT,
        );
    }
}

/// An arrow pointing left or right, centred in `rect`: a triangle head and a short shaft.
fn draw_arrow(canvas: &mut Canvas, rect: Rect, left: bool, color: u32) {
    let clip = Rect::new(0, 0, canvas.width, canvas.height);
    let (cx, cy) = (rect.x + rect.w as i32 / 2, rect.y + rect.h as i32 / 2);
    let half: i32 = 6;
    for dy in -half..=half {
        // The head's flat side is the column `cx`; its tip is `half` pixels away.
        let w = (half - dy.abs() + 1) as u32;
        let x = if left {
            cx - half + dy.abs()
        } else {
            cx + half - dy.abs() - w as i32 + 1
        };
        fill_rect(canvas, Rect::new(x, cy + dy, w, 1), clip, color);
    }
    let shaft_x = if left { cx } else { cx - half };
    fill_rect(
        canvas,
        Rect::new(shaft_x, cy - 1, half as u32 + 1, 3),
        clip,
        color,
    );
}

/// The browser without the window: history, address bar, current page and scroll offset.
pub struct Browser {
    history: History,
    /// The address bar.
    pub address: AddressBar,
    doc: Document,
    layout: PageLayout,
    scroll_y: u32,
    width: u32,
    height: u32,
    load: fn(&str) -> Result<Document, Failure>,
}

impl Browser {
    /// A browser `width × height` pixels with a blank page; `load` fetches or reads pages.
    pub fn new(width: u32, height: u32, load: fn(&str) -> Result<Document, Failure>) -> Browser {
        let mut b = Browser {
            history: History::default(),
            address: AddressBar::default(),
            doc: Document::blank(),
            layout: PageLayout::default(),
            scroll_y: 0,
            width: 1,
            height: 1,
            load,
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
        self.layout.height.saturating_sub(self.viewport_h())
    }

    /// The window has a new size (each side clamped to 1..=MAX_CANVAS).
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.clamp(1, MAX_CANVAS);
        self.height = height.clamp(1, MAX_CANVAS);
        if width != self.width || self.layout.width != width {
            self.width = width;
            self.layout = render::layout_page(&self.doc, width);
        }
        self.scroll_y = self.scroll_y.min(self.max_scroll());
    }

    /// Show `doc` and lay it out.
    fn show(&mut self, doc: Document) {
        self.layout = render::layout_page(&doc, self.width);
        self.address.set(&doc.address);
        self.doc = doc;
        self.scroll_y = 0;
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

    /// Compose the whole window: chrome on top, the page viewport below.
    pub fn frame(&self, text: &dyn TextPainter) -> Canvas {
        let mut canvas = new_canvas(self.width, self.height, render::WHITE);
        let state = ChromeState {
            address: &self.address,
            can_back: self.history.can_back(),
            can_forward: self.history.can_forward(),
        };
        draw_chrome(&mut canvas, &state, text);
        let vh = self.viewport_h();
        if vh > 0 {
            let page = render::paint_page(&self.layout, text, self.scroll_y, self.width, vh);
            blit_rows(&mut canvas, &page, CHROME_H);
        }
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

    fn browser() -> Browser {
        Browser::new(1280, 800, fake_load)
    }

    #[test]
    fn arguments() {
        let a = parse_args(&["--exit-after-first-frame".into(), "p.html".into()]).expect("ok");
        assert_eq!(
            a,
            Args {
                target: Some("p.html".into()),
                exit_after_first_frame: true
            }
        );
        assert_eq!(parse_args(&[]).expect("ok").target, None);
        for bad in [&["--x"][..], &["a", "b"][..]] {
            let v: Vec<String> = bad.iter().map(|s| (*s).to_owned()).collect();
            assert_eq!(parse_args(&v).expect_err("bad").code, EXIT_USAGE);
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
        let f = b.frame(&BlockText);
        assert_eq!((f.width, f.height), (1280, 800));
        assert_eq!(f.pixels[0], CHROME_BG);
        // Page text below the chrome.
        assert!(f.pixels[CHROME_H as usize * 1280..].contains(&render::TEXT));
        b.handle(Input::Key(Key::End));
        let _ = b.frame(&BlockText);
        // Degenerate window sizes do not panic.
        for (w, h) in [(0, 0), (1, 1), (5, 39), (90, 41), (u32::MAX, 3)] {
            b.resize(w, h);
            let f = b.frame(&BlockText);
            assert_eq!(f.pixels.len(), f.width as usize * f.height as usize);
        }
        b.handle(Input::FocusAddress);
        b.handle(Input::Text("x".repeat(500)));
        b.resize(300, 100);
        let _ = b.frame(&BlockText);
    }
}
