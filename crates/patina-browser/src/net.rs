//! The browser's end of the network interface (design §4.5): [`NetLink`] carries
//! [`ToNet`] / [`FromNet`] by value. `patina-net`'s `NetService` (WP-NE) goes behind it in
//! process (wave A, after NE merges) and a pipe to the network process in wave B. [`FakeNet`]
//! serves fixture pages from memory for tests.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use patina_ipc::codec::{BoundedString, BoundedVec};
use patina_ipc::net::{FromNet, NetError, ToNet};
use patina_ipc::renderer::Bytes;
use patina_ipc::types::{BodyId, ReqId};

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
}

impl FakeResponse {
    /// A `200 text/html; charset=utf-8` response.
    pub fn html(body: &str) -> FakeResponse {
        FakeResponse {
            status: 200,
            content_type: "text/html; charset=utf-8".into(),
            body: body.as_bytes().to_vec(),
        }
    }

    /// A `200 text/css` response.
    pub fn css(body: &str) -> FakeResponse {
        FakeResponse {
            status: 200,
            content_type: "text/css".into(),
            body: body.as_bytes().to_vec(),
        }
    }
}

#[derive(Debug, Default)]
struct FakeState {
    pages: BTreeMap<String, FakeResponse>,
    queue: VecDeque<FromNet>,
    /// Requests held while paused.
    held: Vec<(ReqId, String)>,
    paused: bool,
    next_body: u32,
    chunk: usize,
    fetched: Vec<String>,
    cancelled: Vec<ReqId>,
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
        n.0.borrow_mut().chunk = patina_ipc::MAX_INLINE_BYTES;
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

    /// Split bodies into chunks of `n` bytes (1..=64 KiB).
    pub fn set_chunk_size(&self, n: usize) {
        self.0.borrow_mut().chunk = n.clamp(1, patina_ipc::MAX_INLINE_BYTES);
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
        for (req, url) in held {
            self.answer(req, &url);
        }
    }

    /// URLs fetched so far, in order.
    pub fn fetched(&self) -> Vec<String> {
        self.0.borrow().fetched.clone()
    }

    /// Requests cancelled so far.
    pub fn cancelled(&self) -> Vec<ReqId> {
        self.0.borrow().cancelled.clone()
    }

    fn answer(&self, req: ReqId, url: &str) {
        let mut s = self.0.borrow_mut();
        let key = url.split('#').next().unwrap_or(url);
        let Some(page) = s.pages.get(key).cloned() else {
            s.queue.push_back(FromNet::Failed {
                req,
                error: NetError::Dns,
            });
            return;
        };
        s.next_body = s.next_body.wrapping_add(1);
        let body = BodyId(s.next_body);
        let mut headers = BoundedVec::default();
        let _ = headers.push((
            BoundedString::truncated("content-type"),
            BoundedString::truncated(&page.content_type),
        ));
        s.queue.push_back(FromNet::Response {
            req,
            url: BoundedString::truncated(key),
            status: page.status,
            headers,
            body,
            orb_blocked: false,
        });
        let chunk = s.chunk.max(1);
        for part in page.body.chunks(chunk) {
            let bytes = Bytes::Inline(BoundedVec::new(part.to_vec()).unwrap_or_default());
            s.queue.push_back(FromNet::BodyChunk { body, bytes });
        }
        s.queue.push_back(FromNet::BodyEnd { body });
    }
}

impl NetLink for FakeNet {
    fn send(&mut self, msg: ToNet) {
        match msg {
            ToNet::Fetch { req, url, .. } => {
                let paused = {
                    let mut s = self.0.borrow_mut();
                    s.fetched.push(url.as_str().to_owned());
                    s.paused
                };
                if paused {
                    self.0
                        .borrow_mut()
                        .held
                        .push((req, url.as_str().to_owned()));
                } else {
                    self.answer(req, url.as_str());
                }
            }
            ToNet::Cancel(req) => {
                let mut s = self.0.borrow_mut();
                s.cancelled.push(req);
                s.held.retain(|(r, _)| *r != req);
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
                    FromNet::Failed { req: r, .. } => *r != req,
                    _ => true,
                });
            }
            ToNet::ClearData { .. } => {}
        }
    }

    fn try_recv(&mut self) -> Option<FromNet> {
        self.0.borrow_mut().queue.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use patina_ipc::net::{Credentials, Destination, NetMethod};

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
