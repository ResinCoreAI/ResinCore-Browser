//! Headless browser shell core (phase-3 design §5): tabs, navigation, the chrome UI, input
//! routing and the tile compositor. It takes events and draws into a `Canvas`; `winit` stays in
//! `apps/resincore-shell`, so everything here is tested without a window.
//!
//! - [`Browser`]: [`ShellEvent`] in, [`ShellEffect`] out, [`Browser::composite`] draws the
//!   window. Tabs (open, close, switch, move, pin), per-tab session history, the address bar
//!   (text that is not a URL goes to the search engine chosen on `resincore://settings`; with
//!   none, the default, it asks whether to open `https://<text>`),
//!   loading through the browser side of the renderer contract (`Navigate` / `BodyChunk` /
//!   `BodyEnd` for documents, `ResourceData` for the renderer's `RequestResource`), tiles
//!   granted, received, composited and released (design §4.4), and validation of everything
//!   a renderer sends (a bad message stops the renderer).
//! - Tab lifecycle and memory pressure (design §16): tabs go background → frozen →
//!   discarded by time and by the [`MemoryReport`]s the runtime sends, under a
//!   [`MemoryPolicy`] tied to the machine's memory, which also caps the renderer processes.
//! - Shell features (design §15): history with address-bar suggestions, bookmarks (the star),
//!   downloads (bottom bar, `resincore://downloads`), the session journal restored at start,
//!   error pages (network, certificate, crash, HTTPS-first), the update bar (the check itself
//!   is a [`SystemRequest`] for the embedder) and `resincore://history`, `resincore://bookmarks`,
//!   `resincore://sandbox`, `resincore://settings` (the search engine, [`SearchChoice`]).
//! - [`Profile`]: history, bookmarks, downloads, the session journal and settings, in
//!   `resincore-store` tables of a directory ([`Profile::open`]) or in memory
//!   ([`Profile::ephemeral`]); every table is bounded.
//! - [`RendererLink`]: the browser's end of a renderer channel, messages by value.
//!   [`InProcessRenderer`] drives `resincore_render::host::RendererHost` directly; a
//!   `Loopback`-backed link (through `resincore-ipc`'s codec) and wave B's pipe implement the same
//!   trait. Tile pixels and large bodies live in the channel's [`SharedMemory`].
//! - [`NetLink`]: the browser's end of the network interface (`ToNet` / `FromNet`);
//!   [`FakeNet`] serves fixture pages. `resincore-net`'s `NetService` goes behind it after WP-NE.
//! - [`BrowserHarness`]: runs a browser with its renderers and network in process for tests.
//!
//! Rules: no `unsafe`, no external crates, nothing a renderer or the network sends can make
//! the browser panic, and every queue and table has a limit.

mod address;
mod browser;
mod chrome;
mod event;
mod harness;
mod history;
mod lifecycle;
mod link;
mod memory;
mod net;
mod profile;
mod runtime;
mod search;

pub use address::{AddressBar, EditKey, MAX_ADDRESS_CHARS, Typed, classify, classify_with};
pub use browser::{
    Browser, DownloadInfo, Environment, ErrorKind, FakeEnvironment, Focus, HANG_AFTER_MS,
    KILL_AFTER_STOP_MS, LAST_UPDATE_CHECK, MAX_ACTIVE_DOWNLOADS, MAX_PAGE_ITEMS,
    MAX_RESOURCE_BYTES, MAX_RESOURCES_PER_RENDERER, MAX_SUGGESTIONS, MAX_TABS, PRODUCT, ShellPage,
    TabContent, TabInfo, UPDATE_INTERVAL_MS,
};
pub use chrome::{
    BAR_H, BarAction, BarItem, BarView, CHROME_H, CaptionRegions, CaptionStyle, Hit, Layout,
    LineStyle, PageAction, PageLine, PageView, Palette, SUGGESTION_H, TAB_STRIP_H, TOOLBAR_H,
    Theme, WINDOW_BUTTON_W, WindowButton,
};
pub use event::{
    Command, DamageRect, ImeEvent, Monotonic, ShellEffect, ShellEvent, Size, SystemRequest, TabId,
    UiInput, UpdateStatus, WindowOp, WindowState,
};
pub use harness::{BrowserHarness, MAX_PUMP_ROUNDS, RendererFactory, px};
pub use history::{HistoryEntry, SessionHistory};
pub use lifecycle::{
    FREEZE_AFTER_MS, MAX_COOKIE_SITES, MAX_RENDERER_CAP, MEMORY_SAMPLE_INTERVAL,
    MIN_RENDERER_PROCESSES, MemoryPolicy, MemoryReport, MemorySampler, MemorySource, OsMemory,
    Pressure, RendererProcessMemory, physical_memory,
};
pub use link::{InProcessRenderer, RendererLink};
pub use memory::{
    CONTROL_BYTES, MAX_RENDERER_PROCESSES, POOL_BYTES, POOL_TILES, SECTION_BYTES, TILE_BYTES,
};
pub use memory::{ChildMemory, ChildTiles, TilePools, watch_section};
pub use memory::{MAX_BLOB_BYTES, MAX_TILE_REGIONS, SharedMemory};
pub use net::{FakeNet, FakeResponse, NetLink};
pub use profile::{
    BookmarkItem, DOWNLOADS_SUBDIR, MAX_MEMORY_BOOKMARKS, MAX_MEMORY_DOWNLOADS, MAX_MEMORY_HISTORY,
    Profile, Visited,
};
pub use runtime::{ChildFailure, InProcessRuntime, ProcessRuntime, Runtime, SETUP_ATTEMPTS};
pub use search::{
    BUILT_IN_ENGINES, BuiltInEngine, CUSTOM_ID, CustomError, MAX_ENGINE_NAME_CHARS,
    MAX_TEMPLATE_BYTES, NONE_ID, SEARCH_CUSTOM_NAME_SETTING, SEARCH_CUSTOM_TEMPLATE_SETTING,
    SEARCH_ENGINE_SETTING, SearchChoice, SearchEngine, custom_engine, encode_query, expand,
    parse_custom_entry,
};
