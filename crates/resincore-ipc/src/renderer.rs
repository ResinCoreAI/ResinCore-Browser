//! The browser ↔ renderer contract (phase-3 design §4.1). Fixed in P0: wave A codes against
//! these types; wave B only changes the transport.

use crate::codec::{BoundedString, BoundedVec, wire_enum, wire_struct};
use crate::types::{
    BodyId, BuildId, CursorKind, Disposition, EditCommand, InputEvent, IpcPoint, IpcRect,
    Lifecycle, NavId, NavMethod, RendererId, ReqId, ResourceKind, ShmId, TileId,
};

/// Longest URL accepted across the boundary (bytes).
pub const MAX_URL: usize = 8 * 1024;
/// Longest page title (bytes).
pub const MAX_TITLE: usize = 1024;
/// Most tiles granted to one renderer channel: 192 × 256 KiB = 48 MiB, enough for a
/// 3840 × 2160 window whose edges do not fall on tile edges (design §13.2, provisional — §23
/// item 12). The browser grants what its window needs, not this many.
pub const MAX_TILES: usize = 192;
/// Largest form body sent inline (bytes); larger bodies are refused in phase 3.
pub const MAX_FORM_BODY: usize = 1 << 20;
/// Largest copied selection (bytes; above [`crate::MAX_INLINE_BYTES`] it travels as shm).
pub const MAX_SELECTION: usize = 4 << 20;
/// Largest form-state snapshot for the session journal (bytes).
pub const MAX_FORM_STATE: usize = 256 * 1024;

/// Longest `document.cookie` snapshot (bytes).
pub const MAX_COOKIE_STRING: usize = 64 * 1024;
/// Longest `Content-Security-Policy` text sent to a renderer (bytes).
pub const MAX_CSP_TEXT: usize = 64 * 1024;
/// Longest cookie a script sets in one assignment (bytes).
pub const MAX_SET_COOKIE: usize = 8 * 1024;
/// Longest storage key or value sent as one change (bytes); larger values stay in the
/// renderer for the page's life and are not persisted.
pub const MAX_STORAGE_VALUE: usize = 256 * 1024;
/// Largest storage snapshot (bytes, [`encode_storage`] form).
pub const MAX_STORAGE_SNAPSHOT: usize = 16 << 20;

/// A URL as it crosses the boundary. The receiver parses and checks it; this type only bounds
/// its length.
pub type IpcUrl = BoundedString<MAX_URL>;

/// Response metadata the renderer needs to decode a document or resource.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ResponseMeta {
    /// HTTP status.
    pub status: u16,
    /// Final URL after redirects.
    pub url: IpcUrl,
    /// `Content-Type` essence, lower case (`text/html`).
    pub mime: BoundedString<256>,
    /// `charset` parameter, if any.
    pub charset: Option<BoundedString<64>>,
}

/// Bytes of a body: inline up to [`crate::MAX_INLINE_BYTES`], otherwise a shared region.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Bytes {
    /// Inline bytes.
    Inline(BoundedVec<u8, { crate::MAX_INLINE_BYTES }>),
    /// A shared-memory region of `len` bytes.
    Shared {
        /// Region.
        shm: ShmId,
        /// Length used.
        len: u32,
    },
}

/// Why a subresource could not be delivered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResourceError {
    /// Network failure.
    Network,
    /// Refused by policy (ORB, mixed content, quota).
    Blocked,
    /// Larger than the renderer's limit.
    TooLarge,
    /// Request was cancelled.
    Cancelled,
}

/// Find-in-page options.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FindOptions {
    /// Search backwards.
    pub backwards: bool,
    /// Match case exactly.
    pub match_case: bool,
}

/// Browser → renderer.
#[derive(Clone, PartialEq, Debug)]
pub enum ToRenderer {
    /// First message on a channel.
    Hello {
        /// Browser's build id.
        build: BuildId,
        /// This renderer's id.
        renderer: RendererId,
        /// Site this renderer is locked to (`scheme://registrable-domain`), or `None` for a
        /// spare renderer not yet locked.
        site: Option<BoundedString<512>>,
    },
    /// Tile buffers the renderer may draw into.
    GrantTiles(BoundedVec<(TileId, ShmId), MAX_TILES>),
    /// Tiles the browser finished reading; the renderer may reuse them.
    TilesReleased(BoundedVec<TileId, MAX_TILES>),
    /// Load a document the browser approved.
    Navigate {
        /// Navigation id to echo.
        nav: NavId,
        /// Response metadata.
        meta: ResponseMeta,
        /// Body stream.
        body: BodyId,
    },
    /// Part of a document body.
    BodyChunk {
        /// Stream.
        body: BodyId,
        /// Bytes.
        bytes: Bytes,
    },
    /// End of a document body.
    BodyEnd {
        /// Stream.
        body: BodyId,
    },
    /// A subresource the renderer requested.
    ResourceData {
        /// Request.
        req: ReqId,
        /// Metadata.
        meta: ResponseMeta,
        /// Whole body (subresources are delivered complete in phase 3).
        bytes: Bytes,
    },
    /// A subresource request failed.
    ResourceFailed {
        /// Request.
        req: ReqId,
        /// Why.
        error: ResourceError,
    },
    /// The viewport changed.
    Resize {
        /// Width, CSS px.
        width: u32,
        /// Height, CSS px.
        height: u32,
        /// Device scale factor ×64.
        scale_64: u32,
    },
    /// Input in the content area.
    Input(InputEvent),
    /// Scroll the root scroller to this offset (1/64 px).
    ScrollTo(IpcPoint),
    /// Change lifecycle state.
    SetLifecycle(Lifecycle),
    /// Find in page; an empty string clears the highlights.
    Find {
        /// Text to find.
        text: BoundedString<1024>,
        /// Options.
        options: FindOptions,
    },
    /// Editing command.
    Edit(EditCommand),
    /// IME composition update in the focused control.
    ImeSetComposition {
        /// Preedit text.
        text: BoundedString<1024>,
        /// Cursor range within `text`, byte offsets.
        cursor: Option<(u32, u32)>,
    },
    /// IME committed text.
    ImeCommit(BoundedString<1024>),
    /// Close the page and exit.
    Shutdown,
    /// Advance CSS animations to this time and draw what changed (ADR 0027). Sent only while
    /// the renderer reports [`FromRenderer::Animating`]`(true)`, at most one unanswered.
    BeginFrame {
        /// The browser's monotonic clock, milliseconds.
        time_ms: u64,
    },
    /// The delay the renderer asked for with [`FromRenderer::WakeAfter`] has passed: run the
    /// timers that are due (ADR 0028). Sent to background tabs too, never to frozen ones.
    Wake,
    /// Status and headers of a script fetch (`FromRenderer::Fetch`); its body follows as
    /// `ResourceData` (or the request fails with `ResourceFailed`).
    FetchHead {
        /// The fetch.
        req: ReqId,
        /// HTTP status (0 for an opaque response).
        status: u16,
        /// Reason phrase.
        status_text: BoundedString<256>,
        /// Headers the page may see (CORS-filtered; never `Set-Cookie`).
        headers: BoundedVec<crate::net::Header, { crate::net::MAX_HEADERS }>,
        /// A redirect was followed.
        redirected: bool,
        /// An opaque (`no-cors`, cross-origin) response.
        opaque: bool,
    },
    /// The document's cookies script may read (`document.cookie`), after the commit and
    /// whenever they may have changed.
    Cookies(BoundedString<MAX_COOKIE_STRING>),
    /// The origin's `localStorage` (`session`: `sessionStorage`) items, [`encode_storage`]
    /// form, sent before the commit's first script.
    Storage {
        /// `sessionStorage`.
        session: bool,
        /// Items.
        items: Bytes,
    },
    /// `history.length` of the tab when the document commits.
    HistoryLength(u32),
    /// The document's `Content-Security-Policy` header values joined with `,` (SEC), sent
    /// after `Navigate` when there are any: the renderer enforces the inline-script, event
    /// handler and `eval` parts; the browser enforces the URL parts.
    ContentSecurityPolicy(BoundedString<MAX_CSP_TEXT>),
    /// The user's colour scheme (`prefers-color-scheme`), read from the OS by the browser:
    /// `true` for dark. Sent after `Hello` when it is dark and whenever it changes; a
    /// renderer starts light.
    ColorScheme {
        /// Dark.
        dark: bool,
    },
}

/// `fetch()` request mode.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FetchMode {
    /// `cors`.
    Cors,
    /// `no-cors`.
    NoCors,
    /// `same-origin`.
    SameOrigin,
}

/// A change to the origin's storage.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StorageEdit {
    /// `setItem`.
    Set {
        /// Key.
        key: BoundedString<MAX_STORAGE_VALUE>,
        /// Value.
        value: BoundedString<MAX_STORAGE_VALUE>,
    },
    /// `removeItem`.
    Remove(BoundedString<MAX_STORAGE_VALUE>),
    /// `clear()`.
    Clear,
}

/// Storage items as bytes: for each item, key length (u32 LE), key, value length, value.
pub fn encode_storage(items: &[(String, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in items {
        for s in [k, v] {
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
    }
    out
}

/// The items of [`encode_storage`] bytes; `None` if they are malformed (or not UTF-8).
pub fn decode_storage(mut b: &[u8]) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    let take = |b: &mut &[u8]| -> Option<String> {
        let (len, rest) = b.split_first_chunk::<4>()?;
        let len = usize::try_from(u32::from_le_bytes(*len)).ok()?;
        let s = rest.get(..len)?;
        let s = std::str::from_utf8(s).ok()?.to_owned();
        *b = rest.get(len..)?;
        Some(s)
    };
    while !b.is_empty() {
        let k = take(&mut b)?;
        let v = take(&mut b)?;
        out.push((k, v));
    }
    Some(out)
}

/// One updated tile in a frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TileUpdate {
    /// Tile buffer the renderer drew into.
    pub tile: TileId,
    /// Tile's top-left in document space, CSS px (multiples of 256).
    pub x: i32,
    /// Tile's top-left in document space, CSS px.
    pub y: i32,
}

/// Renderer → browser.
#[derive(Clone, PartialEq, Debug)]
pub enum FromRenderer {
    /// First message: the renderer's build id.
    Ready {
        /// Renderer's build id.
        build: BuildId,
    },
    /// A navigation committed.
    DidCommitNavigation {
        /// Echo of `Navigate::nav`.
        nav: NavId,
        /// Final URL.
        url: IpcUrl,
        /// Title so far.
        title: BoundedString<MAX_TITLE>,
    },
    /// The title changed.
    TitleChanged(BoundedString<MAX_TITLE>),
    /// New pixels are ready.
    Frame {
        /// Tiles drawn since the last frame.
        tiles: BoundedVec<TileUpdate, MAX_TILES>,
        /// Damaged area of the viewport.
        damage: IpcRect,
        /// Content width and height, CSS px.
        content: (u32, u32),
        /// Root scroll offset, 1/64 px.
        scroll: IpcPoint,
    },
    /// The page wants to navigate (link click, form submit).
    RequestNavigation {
        /// Target URL.
        url: IpcUrl,
        /// Method.
        method: NavMethod,
        /// Form body for POST.
        body: Option<BoundedVec<u8, MAX_FORM_BODY>>,
        /// Where to open it.
        disposition: Disposition,
        /// Whether a user gesture caused it.
        user_gesture: bool,
    },
    /// Load a subresource.
    RequestResource {
        /// Request id (unique on this channel).
        req: ReqId,
        /// URL.
        url: IpcUrl,
        /// What it is for.
        kind: ResourceKind,
    },
    /// Cursor shape changed.
    CursorChanged(CursorKind),
    /// Text for the clipboard, in answer to `Copy` or `Cut`.
    SelectionText(Bytes),
    /// Find result.
    FindResult {
        /// Number of matches.
        matches: u32,
        /// 1-based index of the current match, 0 if none.
        current: u32,
    },
    /// Caret rectangle of the focused control, for placing the IME window.
    ImeCaret(Option<IpcRect>),
    /// Form state for the session journal (never includes password fields).
    FormState(BoundedVec<u8, MAX_FORM_STATE>),
    /// The sandbox level the renderer's process reached, sent once after its lockdown (for
    /// `resincore://sandbox`; design §14.1). A claim of the renderer, shown, never trusted.
    SandboxStatus(SandboxReport),
    /// Whether CSS animations or transitions run and want [`ToRenderer::BeginFrame`]s; sent
    /// when it changes and in answer to every `BeginFrame` (ADR 0027).
    Animating(bool),
    /// Send [`ToRenderer::Wake`] after this many milliseconds (the next script timer is due
    /// then; ADR 0028), replacing an earlier request; `None` cancels it.
    WakeAfter(Option<u32>),
    /// `fetch()`/`XMLHttpRequest` (phase-4 WP-W3). Answered with [`ToRenderer::FetchHead`]
    /// then `ResourceData`, or `ResourceFailed`.
    Fetch {
        /// Request id (unique on this channel, shared with `RequestResource`).
        req: ReqId,
        /// URL.
        url: IpcUrl,
        /// Method.
        method: crate::net::NetMethod,
        /// Headers (the browser drops forbidden ones).
        headers: BoundedVec<crate::net::Header, { crate::net::MAX_HEADERS }>,
        /// Body.
        body: Option<BoundedVec<u8, MAX_FORM_BODY>>,
        /// Mode.
        mode: FetchMode,
        /// Credentials.
        credentials: crate::net::Credentials,
    },
    /// The page no longer wants the answer to fetch `req` (`AbortController`).
    AbortFetch(ReqId),
    /// `document.cookie = value`.
    SetCookie(BoundedString<MAX_SET_COOKIE>),
    /// The page changed its origin's storage.
    StorageChanged {
        /// `sessionStorage`.
        session: bool,
        /// What changed.
        edit: StorageEdit,
    },
    /// `history.pushState`/`replaceState` or a fragment change: the document's URL is now
    /// `url` (same origin as the document), without a load.
    UrlChanged {
        /// New URL.
        url: IpcUrl,
        /// The current history entry changed instead of a new one being added.
        replace: bool,
    },
    /// `history.go(delta)`.
    HistoryGo(i32),
}

/// Longest text naming what a reduced sandbox lacks (bytes).
pub const MAX_SANDBOX_NOTE: usize = 64;

/// A process's sandbox level as it crosses the boundary (the IPC form of
/// `resincore_sandbox::SandboxLevel`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SandboxReport {
    /// Every protection the design lists for the role and OS.
    Full,
    /// Part of them; the text names what is missing (for example `win32k`).
    Reduced(BoundedString<MAX_SANDBOX_NOTE>),
    /// No lockdown.
    None,
}

// ---- Wire form (design §12.1). The `u16` tag of a message is its frame message id. ----

wire_struct!(ResponseMeta {
    status,
    url,
    mime,
    charset
});

wire_enum!(Bytes: u8 {
    0 => Inline(v),
    1 => Shared { shm, len },
});

impl Bytes {
    /// Number of bytes carried (inline length or the shared region's used length).
    pub fn len(&self) -> u64 {
        match self {
            Bytes::Inline(v) => v.as_slice().len() as u64,
            Bytes::Shared { len, .. } => u64::from(*len),
        }
    }

    /// Whether no bytes are carried.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

wire_enum!(ResourceError: u8 {
    0 => Network,
    1 => Blocked,
    2 => TooLarge,
    3 => Cancelled,
});

wire_struct!(FindOptions {
    backwards,
    match_case
});

wire_struct!(TileUpdate { tile, x, y });

wire_enum!(ToRenderer: u16 {
    1 => Hello { build, renderer, site },
    2 => GrantTiles(tiles),
    3 => TilesReleased(tiles),
    4 => Navigate { nav, meta, body },
    5 => BodyChunk { body, bytes },
    6 => BodyEnd { body },
    7 => ResourceData { req, meta, bytes },
    8 => ResourceFailed { req, error },
    9 => Resize { width, height, scale_64 },
    10 => Input(event),
    11 => ScrollTo(offset),
    12 => SetLifecycle(state),
    13 => Find { text, options },
    14 => Edit(command),
    15 => ImeSetComposition { text, cursor },
    16 => ImeCommit(text),
    17 => Shutdown,
    18 => BeginFrame { time_ms },
    19 => Wake,
    20 => FetchHead { req, status, status_text, headers, redirected, opaque },
    21 => Cookies(cookies),
    22 => Storage { session, items },
    23 => HistoryLength(n),
    24 => ContentSecurityPolicy(policy),
    25 => ColorScheme { dark },
});

wire_enum!(FetchMode: u8 {
    0 => Cors,
    1 => NoCors,
    2 => SameOrigin,
});

wire_enum!(StorageEdit: u8 {
    0 => Set { key, value },
    1 => Remove(key),
    2 => Clear,
});

wire_enum!(FromRenderer: u16 {
    1 => Ready { build },
    2 => DidCommitNavigation { nav, url, title },
    3 => TitleChanged(title),
    4 => Frame { tiles, damage, content, scroll },
    5 => RequestNavigation { url, method, body, disposition, user_gesture },
    6 => RequestResource { req, url, kind },
    7 => CursorChanged(cursor),
    8 => SelectionText(bytes),
    9 => FindResult { matches, current },
    10 => ImeCaret(rect),
    11 => FormState(state),
    12 => SandboxStatus(level),
    13 => Animating(on),
    14 => WakeAfter(ms),
    15 => Fetch { req, url, method, headers, body, mode, credentials },
    16 => AbortFetch(req),
    17 => SetCookie(value),
    18 => StorageChanged { session, edit },
    19 => UrlChanged { url, replace },
    20 => HistoryGo(delta),
});

wire_enum!(SandboxReport: u8 {
    0 => Full,
    1 => Reduced(note),
    2 => None,
});

impl ToRenderer {
    /// Highest message id; ids run from 1 to this.
    pub const MAX_ID: u16 = 25;
}

impl FromRenderer {
    /// Highest message id; ids run from 1 to this.
    pub const MAX_ID: u16 = 20;
}

crate::transport::impl_message!(ToRenderer, crate::transport::Interface::Renderer);
crate::transport::impl_message!(FromRenderer, crate::transport::Interface::Renderer);
