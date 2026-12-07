//! The browser ↔ renderer contract (phase-3 design §4.1). Fixed in P0: wave A codes against
//! these types; wave B only changes the transport.

use crate::codec::{BoundedString, BoundedVec};
use crate::types::{
    BodyId, BuildId, CursorKind, Disposition, EditCommand, InputEvent, IpcPoint, IpcRect,
    Lifecycle, NavId, NavMethod, RendererId, ReqId, ResourceKind, ShmId, TileId,
};

/// Longest URL accepted across the boundary (bytes).
pub const MAX_URL: usize = 8 * 1024;
/// Longest page title (bytes).
pub const MAX_TITLE: usize = 1024;
/// Most tiles granted to one renderer (design §4.4: 64 × 256 KiB = 16 MiB).
pub const MAX_TILES: usize = 64;
/// Largest form body sent inline (bytes); larger bodies are refused in phase 3.
pub const MAX_FORM_BODY: usize = 1 << 20;
/// Largest copied selection (bytes; above [`crate::MAX_INLINE_BYTES`] it travels as shm).
pub const MAX_SELECTION: usize = 4 << 20;
/// Largest form-state snapshot for the session journal (bytes).
pub const MAX_FORM_STATE: usize = 256 * 1024;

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
}
