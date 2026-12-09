//! What goes into the browser core ([`ShellEvent`]) and what comes out ([`ShellEffect`])
//! (design §5). The window adapter turns OS events into `ShellEvent`s and carries out the
//! effects; tests drive the same enums through `BrowserHarness`.

use resincore_ipc::net::{FromNet, ToNet};
use resincore_ipc::renderer::{FromRenderer, ToRenderer};
use resincore_ipc::types::{BuildId, CursorKind, InputEvent, RendererId};
use resincore_render::PxRect;

use crate::chrome::{CaptionStyle, Theme, WindowButton};

/// Time in milliseconds on the browser's own monotonic clock (not `std::time::Instant`, so
/// tests make it up).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Monotonic(pub u64);

/// Window size in pixels (CSS px = device px in phase 3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Size {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl Size {
    /// `Size { width, height }`.
    pub const fn new(width: u32, height: u32) -> Size {
        Size { width, height }
    }
}

/// A part of the window to draw again, in window pixels.
pub type DamageRect = PxRect;

/// Input from the window. The same shape as the renderer's `InputEvent`, but positions are in
/// window space (1/64 px); the browser routes each event to the chrome or, translated into
/// the page's viewport, to the active tab's renderer.
pub type UiInput = InputEvent;

/// Input method events from the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeEvent {
    /// The composition (preedit) changed; `cursor` is a byte range in `text`.
    Preedit {
        /// Preedit text (empty ends the composition).
        text: String,
        /// Cursor range.
        cursor: Option<(u32, u32)>,
    },
    /// Text was committed.
    Commit(String),
}

/// A tab, as the browser numbers them (stable while the tab lives).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId(pub u32);

/// A browser command: from a menu, a shortcut the window adapter maps itself, or a test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Open a new tab with the new-tab page and focus the address bar.
    NewTab,
    /// Show `resincore://settings` (the toolbar's settings button, Ctrl+,).
    OpenSettings,
    /// Open `url` (address-bar text) in a new active tab.
    OpenInNewTab(String),
    /// Close a tab.
    CloseTab(TabId),
    /// Make a tab active.
    ActivateTab(TabId),
    /// Activate the next tab (wraps).
    NextTab,
    /// Activate the previous tab (wraps).
    PreviousTab,
    /// Move a tab to `index` (kept inside its pinned or unpinned group).
    MoveTab {
        /// Tab.
        tab: TabId,
        /// Target index in the strip.
        index: usize,
    },
    /// Pin or unpin a tab.
    PinTab {
        /// Tab.
        tab: TabId,
        /// Pinned.
        pinned: bool,
    },
    /// Go to address-bar text in the active tab (as if typed and Enter pressed).
    Navigate(String),
    /// Back in the active tab.
    Back,
    /// Forward in the active tab.
    Forward,
    /// Reload the active tab.
    Reload,
    /// Stop loading the active tab.
    Stop,
    /// Focus the address bar and select its text.
    FocusAddress,
    /// Answer "yes" to the open-as-https question.
    AcceptPrompt,
    /// Answer "no" to the open-as-https question.
    DismissPrompt,
    /// Copy the selection (address bar or page).
    Copy,
    /// Cut the selection.
    Cut,
    /// Paste: the browser asks for the clipboard with [`ShellEffect::ClipboardRead`].
    Paste,
    /// Select all in the focused field or page.
    SelectAll,
    /// The clipboard text, in answer to [`ShellEffect::ClipboardRead`].
    ClipboardText(String),
    /// Close the browser.
    Quit,
    /// Bookmark the active tab's page, or remove its bookmarks (the star in the address bar,
    /// Ctrl+D).
    ToggleBookmark,
    /// The answer to [`SystemRequest::CheckForUpdate`] (or a later state of the update the
    /// updater found): drives the update bar.
    UpdateResult(UpdateStatus),
    /// Hide the update bar until the next result.
    DismissUpdateBar,
    /// "Stop script" for the active page while it does not respond (phase-4 design §10.4).
    StopScript,
    /// Hide the download bar until the next download starts.
    DismissDownloadBar,
}

/// What the updater (outside the browser core) found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    /// The running version is the newest.
    UpToDate,
    /// A newer version exists (its version text); it is being downloaded and checked.
    Available(String),
    /// A newer version is installed next to the running one: a restart finishes the update.
    Staged(String),
    /// The check failed (no network, bad signature, ...): nothing is shown.
    Failed,
}

/// Something only the embedder can do outside the browser core and its renderers. A window
/// that cannot do it yet ignores it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SystemRequest {
    /// Check for an update (at most once per 24 h, after the first frame); answer with
    /// [`Command::UpdateResult`].
    CheckForUpdate,
    /// The user asked to restart into the staged update.
    RestartToUpdate,
    /// Show this folder in the system's file manager (a download's folder).
    OpenFolder(std::path::PathBuf),
}

/// Everything the browser core reacts to.
#[derive(Clone, Debug, PartialEq)]
pub enum ShellEvent {
    /// The window has a new size.
    Resize(Size),
    /// Pointer, wheel, keyboard or focus input in window space.
    Input(UiInput),
    /// Input method event.
    Ime(ImeEvent),
    /// The clock advanced (drives the loading animation).
    Tick(Monotonic),
    /// A message from a renderer.
    Renderer(RendererId, FromRenderer),
    /// A message from the network service.
    Net(FromNet),
    /// A browser command.
    Command(Command),
    /// The renderer's process exited or its channel closed (design §13.1): its tabs show the
    /// crash page.
    RendererGone(RendererId),
    /// The network service was restarted (design §13.1): every request in flight failed.
    NetRestarted,
    /// The runtime measured the memory of every process (design §16.3): background tabs may
    /// be frozen or discarded.
    Memory(crate::lifecycle::MemoryReport),
    /// The window's frame: who draws its controls, and whether it is maximised.
    WindowState(WindowState),
    /// The OS reports the pointer over one of the window buttons drawn in the chrome (or off
    /// them): under Windows the maximise button belongs to the OS, for its snap layouts.
    CaptionHover(Option<WindowButton>),
    /// The pointer left the window.
    PointerLeft,
}

/// The window's frame as the chrome must draw it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowState {
    /// Who draws the window's controls.
    pub caption: CaptionStyle,
    /// The window is maximised.
    pub maximized: bool,
    /// Light or dark chrome (the system's setting).
    pub theme: Theme,
}

/// Something only the window can do to itself, asked for by a click in the chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowOp {
    /// Move the window with the pointer (the primary button is down on empty chrome).
    Drag,
    /// Minimise.
    Minimize,
    /// Maximise, or restore when maximised.
    ToggleMaximize,
}

/// Everything the browser core asks of the outside world.
#[derive(Clone, Debug, PartialEq)]
pub enum ShellEffect {
    /// Draw this part of the window again (call `Browser::composite`).
    Redraw(DamageRect),
    /// Show this mouse cursor.
    SetCursor(CursorKind),
    /// Place the IME candidate window next to this rectangle (window px); `None` hides it.
    SetImeArea(Option<PxRect>),
    /// Put text on the clipboard.
    ClipboardWrite(String),
    /// Read the clipboard and answer with [`Command::ClipboardText`].
    ClipboardRead,
    /// The window title changed.
    SetTitle(String),
    /// Start a renderer; its channel's shared memory is `Browser::renderer_memory(renderer)`.
    SpawnRenderer {
        /// Id the browser gave it.
        renderer: RendererId,
        /// Site it will be locked to (`None`: not locked in wave A).
        site: Option<String>,
        /// Build id the renderer must answer `Hello` with.
        build: BuildId,
    },
    /// Deliver a message to a renderer.
    ToRenderer(RendererId, ToRenderer),
    /// The renderer is gone for the browser (after `Shutdown`, or killed for a bad message):
    /// drop its channel / end its process.
    CloseRenderer(RendererId),
    /// Deliver a message to the network service.
    ToNet(ToNet),
    /// The last tab closed or `Quit`: close the window.
    Exit,
    /// Move, minimise, maximise or restore the window.
    Window(WindowOp),
    /// A request for the embedder (update check, restart, open a folder).
    System(SystemRequest),
}
