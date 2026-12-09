//! The browser ↔ network contract (phase-3 design §4.5).

use crate::codec::{BoundedString, BoundedVec, wire_enum};
use crate::renderer::{Bytes, IpcUrl, MAX_FORM_BODY, SandboxReport};
use crate::types::{BodyId, ReqId};

/// Most request or response headers carried.
pub const MAX_HEADERS: usize = 128;

/// One header line.
pub type Header = (BoundedString<256>, BoundedString<8192>);

/// What a request is for; decides priority, ORB and cookie behaviour.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Destination {
    /// A top-level document.
    Document,
    /// A stylesheet.
    Stylesheet,
    /// An image.
    Image,
    /// A font.
    Font,
    /// A file the user chose to save.
    Download,
    /// A script (`<script src>`).
    Script,
    /// `fetch()` or `XMLHttpRequest` from a page (Fetch "empty" destination, phase 4 WP-W3).
    Fetch,
}

/// Whether cookies are sent and stored.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Credentials {
    /// Never.
    Omit,
    /// Only for same-site requests.
    SameOrigin,
    /// Always (subject to `SameSite` and partitioning).
    Include,
}

/// Request method.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NetMethod {
    /// GET.
    Get,
    /// HEAD.
    Head,
    /// POST.
    Post,
    /// PUT.
    Put,
    /// DELETE.
    Delete,
    /// PATCH.
    Patch,
    /// OPTIONS.
    Options,
}

/// Why a request failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetError {
    /// Name lookup failed.
    Dns,
    /// TCP connect failed or was refused.
    Connect,
    /// TLS failed for a reason other than the certificate.
    Tls,
    /// The certificate was rejected.
    Certificate,
    /// A timeout elapsed.
    Timeout,
    /// The response exceeded a limit.
    TooLarge,
    /// Refused by policy (HSTS, ORB, mixed content).
    Blocked,
    /// Malformed response.
    Protocol,
    /// Cancelled by the browser.
    Cancelled,
}

/// Kinds of stored data `ClearData` removes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DataKind {
    /// Cookies.
    Cookies,
    /// HTTP cache.
    Cache,
    /// HSTS entries learned from sites.
    Hsts,
}

/// Browser → network.
#[derive(Clone, PartialEq, Debug)]
pub enum ToNet {
    /// Start a request.
    Fetch {
        /// Request id (unique on this channel).
        req: ReqId,
        /// URL.
        url: IpcUrl,
        /// Method.
        method: NetMethod,
        /// Headers the browser allows (never `Cookie`).
        headers: BoundedVec<Header, MAX_HEADERS>,
        /// Request body.
        body: Option<BoundedVec<u8, MAX_FORM_BODY>>,
        /// What the request is for.
        destination: Destination,
        /// Top-level site, for cookie partitioning and the cache key.
        top_level_site: BoundedString<512>,
        /// Site of the document that started the request.
        initiator_site: Option<BoundedString<512>>,
        /// Cookie mode.
        credentials: Credentials,
    },
    /// Cancel a request.
    Cancel(ReqId),
    /// Remove stored data changed at or after `since` (Unix seconds; 0 = everything).
    ClearData {
        /// What to clear.
        kind: DataKind,
        /// Start of the range.
        since: u64,
    },
    /// `document.cookie = value` of the top-level document at `url` (phase-4 WP-W3): stored
    /// as from a non-HTTP API (never `HttpOnly`, never replacing an `HttpOnly` cookie).
    SetDocumentCookie {
        /// The document's URL.
        url: IpcUrl,
        /// The `Set-Cookie`-form string.
        value: BoundedString<{ crate::renderer::MAX_SET_COOKIE }>,
    },
}

/// Network → browser.
#[derive(Clone, PartialEq, Debug)]
pub enum FromNet {
    /// Response headers arrived.
    Response {
        /// Request.
        req: ReqId,
        /// Final URL after redirects.
        url: IpcUrl,
        /// Status code.
        status: u16,
        /// Headers after filtering (never `Set-Cookie`).
        headers: BoundedVec<Header, MAX_HEADERS>,
        /// Body stream.
        body: BodyId,
        /// Whether ORB replaced the body with an empty one.
        orb_blocked: bool,
    },
    /// Part of a body.
    BodyChunk {
        /// Stream.
        body: BodyId,
        /// Bytes.
        bytes: Bytes,
    },
    /// End of a body.
    BodyEnd {
        /// Stream.
        body: BodyId,
    },
    /// The request failed.
    Failed {
        /// Request.
        req: ReqId,
        /// Why.
        error: NetError,
    },
    /// Download progress.
    DownloadProgress {
        /// Request.
        req: ReqId,
        /// Bytes received.
        received: u64,
        /// Total size if known.
        total: Option<u64>,
    },
    /// The sandbox level the network process reached, sent once after its lockdown and before
    /// anything else (for `resincore://sandbox`; design §14.1). A claim of the process, shown,
    /// never trusted. Added after wave B's first release of the protocol (WP-SW): a browser
    /// that does not know it is a different build and fails the handshake anyway.
    SandboxStatus(SandboxReport),
    /// Whether the cookie jar holds a cookie for the final URL of a `Document` request (after
    /// the response's own `Set-Cookie`), sent right before its `Response`. The browser lets
    /// only sites without cookies share a renderer process (design §16.5). Added in WP-LC; a
    /// browser that does not know it is a different build and fails the handshake anyway.
    SiteCookies {
        /// Request (a `Document` fetch without a response yet).
        req: ReqId,
        /// The jar has a cookie for it.
        has_cookies: bool,
    },
    /// The cookies script of the final URL of a `Document` request may read
    /// (`document.cookie`: no `HttpOnly`), after the response's own `Set-Cookie`, sent right
    /// before its `Response` (phase-4 WP-W3).
    DocumentCookies {
        /// Request (a `Document` fetch without a response yet).
        req: ReqId,
        /// `name=value; name2=value2`.
        cookies: BoundedString<{ crate::renderer::MAX_COOKIE_STRING }>,
    },
}

/// Largest shared-memory body chunk the browser accepts from the network process (bytes).
pub const MAX_SHARED_CHUNK: u32 = 16 << 20;

// ---- Wire form (design §12.1). The `u16` tag of a message is its frame message id. ----

wire_enum!(Destination: u8 {
    0 => Document,
    1 => Stylesheet,
    2 => Image,
    3 => Font,
    4 => Download,
    5 => Script,
    6 => Fetch,
});

wire_enum!(Credentials: u8 {
    0 => Omit,
    1 => SameOrigin,
    2 => Include,
});

wire_enum!(NetMethod: u8 {
    0 => Get,
    1 => Head,
    2 => Post,
    3 => Put,
    4 => Delete,
    5 => Patch,
    6 => Options,
});

wire_enum!(NetError: u8 {
    0 => Dns,
    1 => Connect,
    2 => Tls,
    3 => Certificate,
    4 => Timeout,
    5 => TooLarge,
    6 => Blocked,
    7 => Protocol,
    8 => Cancelled,
});

wire_enum!(DataKind: u8 {
    0 => Cookies,
    1 => Cache,
    2 => Hsts,
});

wire_enum!(ToNet: u16 {
    1 => Fetch {
        req,
        url,
        method,
        headers,
        body,
        destination,
        top_level_site,
        initiator_site,
        credentials
    },
    2 => Cancel(req),
    3 => ClearData { kind, since },
    4 => SetDocumentCookie { url, value },
});

wire_enum!(FromNet: u16 {
    1 => Response { req, url, status, headers, body, orb_blocked },
    2 => BodyChunk { body, bytes },
    3 => BodyEnd { body },
    4 => Failed { req, error },
    5 => DownloadProgress { req, received, total },
    6 => SandboxStatus(level),
    7 => SiteCookies { req, has_cookies },
    8 => DocumentCookies { req, cookies },
});

impl ToNet {
    /// Highest message id; ids run from 1 to this.
    pub const MAX_ID: u16 = 4;
}

impl FromNet {
    /// Highest message id; ids run from 1 to this.
    pub const MAX_ID: u16 = 8;
}

crate::transport::impl_message!(ToNet, crate::transport::Interface::Net);
crate::transport::impl_message!(FromNet, crate::transport::Interface::Net);
