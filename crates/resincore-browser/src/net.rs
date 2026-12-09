//! The browser's end of the network interface (design §4.5): [`NetLink`] carries
//! [`ToNet`] / [`FromNet`] by value. `resincore-net`'s `NetService` (WP-NE) goes behind it in
//! process (wave A, after NE merges) and a pipe to the network process in wave B. [`FakeNet`]
//! serves fixture pages from memory for tests.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use resincore_ipc::codec::{BoundedString, BoundedVec};
use resincore_ipc::net::{Destination, FromNet, NetError, NetMethod, ToNet};
use resincore_ipc::renderer::Bytes;
use resincore_ipc::types::{BodyId, ReqId};

/// The network service as the browser sees it.
pub trait NetLink {
    /// Send one request or command.
    fn send(&mut self, msg: ToNet);
    /// The next event, if one is waiting.
    fn try_recv(&mut self) -> Option<FromNet>;
}

/// A fixture response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeResponse {
    /// HTTP status.
    pub status: u16,
    /// `Content-Type` header value.
    pub content_type: String,
    /// Body.
    pub body: Vec<u8>,
    /// More response headers (name, value), after `Content-Type`.
    pub headers: Vec<(String, String)>,
}

impl FakeResponse {
    /// A `200 text/html; charset=utf-8` response.
    pub fn html(body: &str) -> FakeResponse {
        FakeResponse {
            status: 200,
            content_type: "text/html; charset=utf-8".into(),
            body: body.as_bytes().to_vec(),
            headers: Vec::new(),
        }
    }

    /// A `200 text/css` response.
    pub fn css(body: &str) -> FakeResponse {
        FakeResponse {
            status: 200,
            content_type: "text/css".into(),
            body: body.as_bytes().to_vec(),
            headers: Vec::new(),
        }
    }

    /// A `200` response of `content_type` with `body`, sent as an attachment named
    /// `filename` (`Content-Disposition`), or with no such header for `None`.
    pub fn file(content_type: &str, body: &[u8], filename: Option<&str>) -> FakeResponse {
        let headers = filename
            .map(|f| {
                vec![(
                    "content-disposition".to_owned(),
                    format!("attachment; filename=\"{f}\""),
                )]
            })
            .unwrap_or_default();
        FakeResponse {
            status: 200,
            content_type: content_type.to_owned(),
            body: body.to_vec(),
            headers,
        }
    }
}

/// A request [`FakeNet`] received: method, URL, headers.
pub type SentRequest = (NetMethod, String, Vec<(String, String)>);

#[derive(Debug, Default)]
struct FakeState {
    pages: BTreeMap<String, FakeResponse>,
    errors: BTreeMap<String, NetError>,
    queue: VecDeque<FromNet>,
    /// Requests held while paused (id, URL, destination).
    held: Vec<(ReqId, String, Destination)>,
    /// Cookie state reported before the response of a document, by URL (fragment removed).
    cookies: BTreeMap<String, bool>,
    paused: bool,
    next_body: u32,
    chunk: usize,
    fetched: Vec<String>,
    cancelled: Vec<ReqId>,
    /// Requests as sent (method, URL, headers), in order.
    requests: Vec<SentRequest>,
    /// `document.cookie` strings reported before the response of a document, by URL.
    document_cookies: BTreeMap<String, String>,
    /// `SetDocumentCookie` values received (document URL, value).
    set_cookies: Vec<(String, String)>,
}

/// In-memory network: answers `Fetch` from a table of URLs (fragment removed), splitting
/// bodies into chunks; unknown URLs fail with [`NetError::Dns`]. Clones share one state, so a
/// test keeps a clone to add pages, pause answers or read what was fetched.
#[derive(Clone, Debug, Default)]
pub struct FakeNet(Rc<RefCell<FakeState>>);

impl FakeNet {
    /// An empty network with 64 KiB chunks.
    pub fn new() -> FakeNet {
        let n = FakeNet::default();
        n.0.borrow_mut().chunk = resincore_ipc::MAX_INLINE_BYTES;
        n
    }

    /// Serve `response` at `url`.
    pub fn add(&self, url: &str, response: FakeResponse) {
        self.0.borrow_mut().pages.insert(url.to_owned(), response);
    }

    /// Serve `html` at `url`.
    pub fn add_html(&self, url: &str, html: &str) {
        self.add(url, FakeResponse::html(html));
    }

    /// Fail requests for `url` with `error` (instead of [`NetError::Dns`] for unknown URLs).
    pub fn fail(&self, url: &str, error: NetError) {
        self.0.borrow_mut().errors.insert(url.to_owned(), error);
    }

    /// Split bodies into chunks of `n` bytes (1..=64 KiB).
    pub fn set_chunk_size(&self, n: usize) {
        self.0.borrow_mut().chunk = n.clamp(1, resincore_ipc::MAX_INLINE_BYTES);
    }

    /// Hold answers (`true`) until [`FakeNet::set_paused`]`(false)` releases them.
    pub fn set_paused(&self, paused: bool) {
        let held = {
            let mut s = self.0.borrow_mut();
            s.paused = paused;
            if paused {
                Vec::new()
            } else {
                std::mem::take(&mut s.held)
            }
        };
        for (req, url, destination) in held {
            self.answer(req, &url, destination);
        }
    }

    /// Report `FromNet::SiteCookies` with `has_cookies` before the response of a document at
    /// `url` (as `NetService` does for every document; without this call none is sent).
    pub fn set_site_cookies(&self, url: &str, has_cookies: bool) {
        self.0
            .borrow_mut()
            .cookies
            .insert(url.to_owned(), has_cookies);
    }

    /// Report `FromNet::DocumentCookies` with `cookies` before the response of a document at
    /// `url`.
    pub fn set_document_cookies(&self, url: &str, cookies: &str) {
        self.0
            .borrow_mut()
            .document_cookies
            .insert(url.to_owned(), cookies.to_owned());
    }

    /// `ToNet::SetDocumentCookie` messages received (document URL, value), in order.
    pub fn cookies_set(&self) -> Vec<(String, String)> {
        self.0.borrow().set_cookies.clone()
    }

    /// Requests sent so far (method, URL, headers), in order.
    pub fn requests(&self) -> Vec<SentRequest> {
        self.0.borrow().requests.clone()
    }

    /// URLs fetched so far, in order.
    pub fn fetched(&self) -> Vec<String> {
        self.0.borrow().fetched.clone()
    }

    /// Requests cancelled so far.
    pub fn cancelled(&self) -> Vec<ReqId> {
        self.0.borrow().cancelled.clone()
    }

    /// Answer `req` for `url`; a download also gets `DownloadProgress` after each chunk, as
    /// `NetService` sends.
    fn answer(&self, req: ReqId, url: &str, destination: Destination) {
        let download = destination == Destination::Download;
        let mut s = self.0.borrow_mut();
        let key = url.split('#').next().unwrap_or(url);
        let Some(page) = s.pages.get(key).cloned() else {
            let error = s.errors.get(key).copied().unwrap_or(NetError::Dns);
            s.queue.push_back(FromNet::Failed { req, error });
            return;
        };
        s.next_body = s.next_body.wrapping_add(1);
        let body = BodyId(s.next_body);
        let mut headers = BoundedVec::default();
        let _ = headers.push((
            BoundedString::truncated("content-type"),
            BoundedString::truncated(&page.content_type),
        ));
        for (name, value) in &page.headers {
            let _ = headers.push((
                BoundedString::truncated(name),
                BoundedString::truncated(value),
            ));
        }
        if destination == Destination::Document
            && let Some(has_cookies) = s.cookies.get(key).copied()
        {
            s.queue.push_back(FromNet::SiteCookies { req, has_cookies });
        }
        if destination == Destination::Document
            && let Some(c) = s.document_cookies.get(key).cloned()
        {
            s.queue.push_back(FromNet::DocumentCookies {
                req,
                cookies: BoundedString::truncated(&c),
            });
        }
        s.queue.push_back(FromNet::Response {
            req,
            url: BoundedString::truncated(key),
            status: page.status,
            headers,
            body,
            orb_blocked: false,
        });
        let chunk = s.chunk.max(1);
        let total = page.body.len() as u64;
        let mut received = 0u64;
        for part in page.body.chunks(chunk) {
            let bytes = Bytes::Inline(BoundedVec::new(part.to_vec()).unwrap_or_default());
            s.queue.push_back(FromNet::BodyChunk { body, bytes });
            received += part.len() as u64;
            if download {
                s.queue.push_back(FromNet::DownloadProgress {
                    req,
                    received,
                    total: Some(total),
                });
            }
        }
        s.queue.push_back(FromNet::BodyEnd { body });
    }
}

impl NetLink for FakeNet {
    fn send(&mut self, msg: ToNet) {
        match msg {
            ToNet::Fetch {
                req,
                url,
                destination,
                method,
                headers,
                ..
            } => {
                let paused = {
                    let mut s = self.0.borrow_mut();
                    s.fetched.push(url.as_str().to_owned());
                    let headers = headers
                        .as_slice()
                        .iter()
                        .map(|(k, v)| (k.as_str().to_owned(), v.as_str().to_owned()))
                        .collect();
                    s.requests.push((method, url.as_str().to_owned(), headers));
                    s.paused
                };
                if paused {
                    self.0
                        .borrow_mut()
                        .held
                        .push((req, url.as_str().to_owned(), destination));
                } else {
                    self.answer(req, url.as_str(), destination);
                }
            }
            ToNet::Cancel(req) => {
                let mut s = self.0.borrow_mut();
                s.cancelled.push(req);
                s.held.retain(|(r, _, _)| *r != req);
                // Drop queued events of the request (its response and body).
                let mut body = None;
                s.queue.retain(|m| match m {
                    FromNet::Response {
                        req: r, body: b, ..
                    } if *r == req => {
                        body = Some(*b);
                        false
                    }
                    FromNet::BodyChunk { body: b, .. } | FromNet::BodyEnd { body: b } => {
                        Some(*b) != body
                    }
                    FromNet::Failed { req: r, .. }
                    | FromNet::DownloadProgress { req: r, .. }
                    | FromNet::SiteCookies { req: r, .. }
                    | FromNet::DocumentCookies { req: r, .. } => *r != req,
                    _ => true,
                });
            }
            ToNet::ClearData { .. } => {}
            ToNet::SetDocumentCookie { url, value } => self
                .0
                .borrow_mut()
                .set_cookies
                .push((url.into_string(), value.into_string())),
        }
    }

    fn try_recv(&mut self) -> Option<FromNet> {
        self.0.borrow_mut().queue.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use resincore_ipc::net::{Credentials, Destination, NetMethod};

    use super::*;

    fn fetch(req: u32, url: &str) -> ToNet {
        ToNet::Fetch {
            req: ReqId(req),
            url: BoundedString::truncated(url),
            method: NetMethod::Get,
            headers: BoundedVec::default(),
            body: None,
            destination: Destination::Document,
            top_level_site: BoundedString::default(),
            initiator_site: None,
            credentials: Credentials::Include,
        }
    }

    #[test]
    fn serves_chunks_and_fails_unknown() {
        let mut net = FakeNet::new();
        net.set_chunk_size(4);
        net.add_html("https://a.test/", "0123456789");
        net.send(fetch(1, "https://a.test/#frag"));
        net.send(fetch(2, "https://nowhere.test/"));
        let mut kinds = Vec::new();
        while let Some(m) = net.try_recv() {
            kinds.push(match m {
                FromNet::Response { status, .. } => format!("resp {status}"),
                FromNet::BodyChunk { .. } => "chunk".into(),
                FromNet::BodyEnd { .. } => "end".into(),
                FromNet::Failed { error, .. } => format!("fail {error:?}"),
                FromNet::DownloadProgress { .. } => "progress".into(),
                FromNet::SandboxStatus(_) => "sandbox".into(),
                FromNet::SiteCookies { .. } => "cookies".into(),
                FromNet::DocumentCookies { .. } => "document cookies".into(),
            });
        }
        assert_eq!(
            kinds,
            ["resp 200", "chunk", "chunk", "chunk", "end", "fail Dns"]
        );
        assert_eq!(
            net.fetched(),
            ["https://a.test/#frag", "https://nowhere.test/"]
        );
    }

    #[test]
    fn pause_and_cancel() {
        let mut net = FakeNet::new();
        net.add_html("https://a.test/", "x");
        net.set_paused(true);
        net.send(fetch(1, "https://a.test/"));
        assert!(net.try_recv().is_none());
        net.send(ToNet::Cancel(ReqId(1)));
        net.set_paused(false);
        assert!(net.try_recv().is_none());
        net.send(fetch(2, "https://a.test/"));
        net.send(ToNet::Cancel(ReqId(2)));
        assert!(net.try_recv().is_none());
        assert_eq!(net.cancelled(), [ReqId(1), ReqId(2)]);
    }
}
