//! The browser ↔ network contract (phase-3 design §4.5).

use crate::codec::{BoundedString, BoundedVec};
use crate::renderer::{Bytes, IpcUrl, MAX_FORM_BODY};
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
}
