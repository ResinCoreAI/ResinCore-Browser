//! Headless browser shell core (phase-3 design §5): tabs, navigation, the chrome UI, input
//! routing and the tile compositor. It takes events and draws into a `Canvas`; `winit` stays in
//! `apps/patina-shell`, so everything here is tested without a window.
//!
//! - [`Browser`]: [`ShellEvent`] in, [`ShellEffect`] out, [`Browser::composite`] draws the
//!   window. Tabs (open, close, switch, move, pin), per-tab session history, the address bar
//!   (no default search engine: text that is not a URL asks whether to open `https://<text>`),
//!   loading through the browser side of the renderer contract (`Navigate` / `BodyChunk` /
//!   `BodyEnd` for documents, `ResourceData` for the renderer's `RequestResource`), tiles
//!   granted, received, composited and released (design §4.4), lifecycle hooks (§16), and
//!   validation of everything a renderer sends (a bad message stops the renderer).
//! - [`RendererLink`]: the browser's end of a renderer channel, messages by value.
//!   [`InProcessRenderer`] drives `patina_render::host::RendererHost` directly; a
//!   `Loopback`-backed link (through `patina-ipc`'s codec) and wave B's pipe implement the same
//!   trait. Tile pixels and large bodies live in the channel's [`SharedMemory`].
//! - [`NetLink`]: the browser's end of the network interface (`ToNet` / `FromNet`);
//!   [`FakeNet`] serves fixture pages. `patina-net`'s `NetService` goes behind it after WP-NE.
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
mod link;
mod memory;
mod net;
mod runtime;

pub use address::{AddressBar, EditKey, MAX_ADDRESS_CHARS, Typed, classify};
pub use browser::{
    Browser, Environment, FakeEnvironment, Focus, MAX_RESOURCE_BYTES, MAX_RESOURCES_PER_RENDERER,
    MAX_TABS, PRODUCT, Profile, TabContent, TabInfo,
};
pub use chrome::{CHROME_H, Hit, Layout, TAB_STRIP_H, TOOLBAR_H};
pub use event::{
    Command, DamageRect, ImeEvent, Monotonic, ShellEffect, ShellEvent, Size, TabId, UiInput,
};
pub use harness::{BrowserHarness, MAX_PUMP_ROUNDS, RendererFactory, px};
pub use history::{HistoryEntry, SessionHistory};
pub use link::{InProcessRenderer, RendererLink};
pub use memory::{ChildMemory, ChildTiles, TilePools};
pub use memory::{MAX_BLOB_BYTES, MAX_TILE_REGIONS, SharedMemory};
pub use memory::{MAX_RENDERER_PROCESSES, POOL_BYTES, POOL_TILES, TILE_BYTES};
pub use net::{FakeNet, FakeResponse, NetLink};
pub use runtime::{ChildFailure, InProcessRuntime, ProcessRuntime, Runtime};
