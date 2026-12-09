//! What a page's script asks of the browser (phase-4 WP-W3, ADR 0032): `fetch()` and
//! `XMLHttpRequest` under the browser's CORS limits, `document.cookie`, `localStorage` and
//! `sessionStorage`, and `history`.
//!
//! The renderer is not trusted: every request is checked here as for any web content. Until
//! CORS preflight exists, a cross-origin request that would need one is refused, and forbidden
//! request headers are dropped whatever the renderer sent.

use std::collections::BTreeMap;

use resincore_ipc::codec::{BoundedString, BoundedVec};
use resincore_ipc::net::{Credentials, Destination, Header, MAX_HEADERS, NetMethod, ToNet};
use resincore_ipc::renderer::{
    Bytes, FetchMode, MAX_FORM_BODY, ResourceError, StorageEdit, ToRenderer, encode_storage,
};
use resincore_ipc::types::{RendererId, ReqId};
use resincore_url::Url;
use resincore_url::csp::Directive;

use super::{Browser, NetPurpose, header, origin_of};
use crate::event::ShellEffect;

/// Origins whose `localStorage` the browser keeps (the oldest written goes first).
pub(super) const MAX_STORAGE_ORIGINS: usize = 256;
/// `localStorage`/`sessionStorage` quota of one origin, in bytes of keys and values.
pub(super) const STORAGE_QUOTA_BYTES: usize = 10 << 20;
/// Origins whose `sessionStorage` one tab keeps.
pub(super) const MAX_SESSION_ORIGINS: usize = 32;

/// A `fetch()` the network answers for a renderer.
#[derive(Clone, Debug)]
pub(super) struct FetchInfo {
    /// The requesting document's origin.
    origin: String,
    mode: FetchMode,
    /// `credentials: "include"` on a cross-origin request: the response must name the origin
    /// and allow credentials.
    credentialed: bool,
}

/// One origin's storage items, in insertion order.
pub(super) type StorageItems = Vec<(String, String)>;

/// `localStorage` of every origin, in memory (not kept across restarts yet).
#[derive(Debug, Default)]
pub(super) struct LocalStorage {
    origins: BTreeMap<String, (u64, StorageItems)>,
    clock: u64,
}

impl LocalStorage {
    fn items(&self, origin: &str) -> StorageItems {
        self.origins
            .get(origin)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    fn edit(&mut self, origin: &str, edit: &StorageEdit) {
        self.clock += 1;
        if !self.origins.contains_key(origin) && self.origins.len() >= MAX_STORAGE_ORIGINS {
            let oldest = self
                .origins
                .iter()
                .min_by_key(|(_, (t, _))| *t)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                self.origins.remove(&k);
            }
        }
        let entry = self
            .origins
            .entry(origin.to_owned())
            .or_insert((0, Vec::new()));
        entry.0 = self.clock;
        apply_edit(&mut entry.1, edit);
    }
}

/// Apply `edit` to `items`, unless it would pass the quota.
pub(super) fn apply_edit(items: &mut StorageItems, edit: &StorageEdit) {
    match edit {
        StorageEdit::Set { key, value } => {
            let (key, value) = (key.as_str(), value.as_str());
            let used: usize = items
                .iter()
                .filter(|(k, _)| k != key)
                .map(|(k, v)| k.len() + v.len())
                .sum();
            if used + key.len() + value.len() > STORAGE_QUOTA_BYTES {
                return;
            }
            match items.iter_mut().find(|(k, _)| k == key) {
                Some(item) => item.1 = value.to_owned(),
                None => items.push((key.to_owned(), value.to_owned())),
            }
        }
        StorageEdit::Remove(key) => items.retain(|(k, _)| k != key.as_str()),
        StorageEdit::Clear => items.clear(),
    }
}

/// Request headers script may not set (Fetch §2.2.2 "forbidden request-header").
fn forbidden_header(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "accept-charset",
        "accept-encoding",
        "access-control-request-headers",
        "access-control-request-method",
        "access-control-request-private-network",
        "connection",
        "content-length",
        "cookie",
        "cookie2",
        "date",
        "dnt",
        "expect",
        "host",
        "keep-alive",
        "origin",
        "referer",
        "set-cookie",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "via",
        "x-http-method",
        "x-http-method-override",
        "x-method-override",
    ];
    let n = name.to_ascii_lowercase();
    NAMES.contains(&n.as_str()) || n.starts_with("proxy-") || n.starts_with("sec-")
}

/// A CORS-safelisted request header (Fetch §2.2.2), which needs no preflight.
fn safelisted_request_header(name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    match name.to_ascii_lowercase().as_str() {
        "accept" | "accept-language" | "content-language" => {
            !value.bytes().any(|b| b < 0x20 && b != b'\t' || b == 0x7F)
        }
        "content-type" => {
            let essence = value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            matches!(
                essence.as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            )
        }
        _ => false,
    }
}

/// Response headers a cross-origin CORS response always exposes (Fetch §2.2.6).
fn safelisted_response_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "cache-control"
            | "content-language"
            | "content-length"
            | "content-type"
            | "expires"
            | "last-modified"
            | "pragma"
    )
}

/// The reason phrase of `status` (HTTP/2 and HTTP/3 send none).
fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        410 => "Gone",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

/// The request a `FromRenderer::Fetch` asked for.
pub(super) struct ScriptFetch {
    pub req: ReqId,
    pub url: String,
    pub method: NetMethod,
    pub headers: Vec<Header>,
    pub body: Option<BoundedVec<u8, MAX_FORM_BODY>>,
    pub mode: FetchMode,
    pub credentials: Credentials,
}

impl Browser {
    /// `FromRenderer::Fetch`: check it as web content may be checked, then send it.
    pub(super) fn script_fetch(&mut self, id: RendererId, f: ScriptFetch) {
        let req = f.req;
        let busy = self
            .net
            .values()
            .any(|r| r.purpose == NetPurpose::Resource { renderer: id, req });
        if busy {
            return self.bad_message(id, "request id reused");
        }
        let over = self
            .channels
            .get(&id)
            .is_none_or(|c| c.outstanding >= super::MAX_RESOURCES_PER_RENDERER);
        let doc_url = self
            .channels
            .get(&id)
            .map(|c| c.doc_url.clone())
            .unwrap_or_default();
        let target = self.allowed_url(id, &f.url, false).filter(|t| {
            !over
                && Url::parse(t).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
                && self.csp_allows(id, Directive::ConnectSrc, t)
        });
        let site = origin_of(&doc_url);
        let origin = site.as_str().to_owned();
        let Some(target) = target else {
            return self.fail_script_fetch(id, req);
        };
        let cross_origin = origin_of(&target).as_str() != origin;
        // Headers: forbidden ones are dropped; a cross-origin request needs only safelisted
        // ones (no preflight yet).
        let mut headers: Vec<Header> = f
            .headers
            .into_iter()
            .filter(|(k, _)| !forbidden_header(k.as_str()))
            .collect();
        let simple_method = matches!(f.method, NetMethod::Get | NetMethod::Head | NetMethod::Post);
        let simple_headers = headers
            .iter()
            .all(|(k, v)| safelisted_request_header(k.as_str(), v.as_str()));
        let allowed = match (f.mode, cross_origin) {
            (_, false) => true,
            (FetchMode::SameOrigin, true) => false,
            (FetchMode::Cors, true) => simple_method && simple_headers,
            (FetchMode::NoCors, true) => {
                headers.retain(|(k, v)| safelisted_request_header(k.as_str(), v.as_str()));
                simple_method
            }
        };
        if !allowed {
            return self.fail_script_fetch(id, req);
        }
        if cross_origin || !matches!(f.method, NetMethod::Get | NetMethod::Head) {
            headers.push((
                BoundedString::truncated("origin"),
                BoundedString::truncated(&origin),
            ));
        }
        let credentials = match (f.credentials, cross_origin) {
            (Credentials::Omit, _) | (Credentials::SameOrigin, true) => Credentials::Omit,
            (Credentials::SameOrigin, false) => Credentials::SameOrigin,
            (Credentials::Include, _) => Credentials::Include,
        };
        if let Some(c) = self.channels.get_mut(&id) {
            c.outstanding += 1;
        }
        let net_req = self.new_net_request(NetPurpose::Resource { renderer: id, req });
        if let Some(r) = self.net.get_mut(&net_req) {
            r.fetch_url = Some(target.clone());
            r.fetch = Some(Box::new(FetchInfo {
                origin,
                mode: f.mode,
                credentialed: cross_origin && credentials == Credentials::Include,
            }));
        }
        headers.truncate(MAX_HEADERS);
        self.out.push(ShellEffect::ToNet(ToNet::Fetch {
            req: net_req,
            url: BoundedString::truncated(&target),
            method: f.method,
            headers: BoundedVec::new(headers).unwrap_or_default(),
            body: f.body,
            destination: Destination::Fetch,
            top_level_site: site.clone(),
            initiator_site: Some(site),
            credentials,
        }));
    }

    fn fail_script_fetch(&mut self, id: RendererId, req: ReqId) {
        let error = ResourceError::Blocked;
        self.send_renderer(id, ToRenderer::ResourceFailed { req, error });
    }

    /// `FromRenderer::AbortFetch`: the page no longer wants the answer.
    pub(super) fn abort_script_fetch(&mut self, id: RendererId, req: ReqId) {
        let net_req = self.net.iter().find_map(|(n, r)| {
            (r.purpose == NetPurpose::Resource { renderer: id, req } && r.fetch.is_some())
                .then_some(*n)
        });
        if let Some(n) = net_req {
            self.drop_net_request(n, true);
        }
    }

    /// The response head of fetch `net_req` arrived: check CORS and tell the renderer what
    /// the page may see (`FetchHead`).
    pub(super) fn script_fetch_response(
        &mut self,
        net_req: ReqId,
        final_url: &str,
        status: u16,
        headers: &[Header],
    ) {
        let Some(r) = self.net.get_mut(&net_req) else {
            return;
        };
        let (Some(info), NetPurpose::Resource { renderer, req }) = (r.fetch.as_deref(), r.purpose)
        else {
            return;
        };
        let cross_origin = origin_of(final_url).as_str() != info.origin;
        let opaque = cross_origin && info.mode == FetchMode::NoCors;
        let blocked = cross_origin
            && match info.mode {
                FetchMode::SameOrigin => true,
                FetchMode::NoCors => false,
                FetchMode::Cors => {
                    let allow = header(headers, "access-control-allow-origin").map(str::trim);
                    if info.credentialed {
                        allow == Some(info.origin.as_str())
                            && header(headers, "access-control-allow-credentials")
                                .is_some_and(|v| v.trim() == "true")
                    } else {
                        allow == Some("*") || allow == Some(info.origin.as_str())
                    }
                    .then_some(())
                    .is_none()
                }
            };
        r.cors_blocked = blocked;
        r.opaque = opaque;
        if blocked {
            return;
        }
        let exposed: Vec<String> = header(headers, "access-control-expose-headers")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let star = exposed.iter().any(|e| e == "*") && !info.credentialed;
        let visible: Vec<Header> = if opaque {
            Vec::new()
        } else {
            headers
                .iter()
                .filter(|(k, _)| {
                    let k = k.as_str().to_ascii_lowercase();
                    !matches!(k.as_str(), "set-cookie" | "set-cookie2")
                        && (!cross_origin
                            || star
                            || safelisted_response_header(&k)
                            || exposed.contains(&k))
                })
                .take(MAX_HEADERS)
                .cloned()
                .collect()
        };
        let redirected = self
            .net
            .get(&net_req)
            .and_then(|r| r.fetch_url.as_deref())
            .is_some_and(|u| u != final_url);
        let msg = ToRenderer::FetchHead {
            req,
            status: if opaque { 0 } else { status },
            status_text: BoundedString::truncated(if opaque { "" } else { reason_phrase(status) }),
            headers: BoundedVec::new(visible).unwrap_or_default(),
            redirected: redirected && !opaque,
            opaque,
        };
        self.send_renderer(renderer, msg);
    }

    /// `FromRenderer::SetCookie`: `document.cookie = value` of renderer `id`'s document.
    pub(super) fn script_set_cookie(&mut self, id: RendererId, value: &str) {
        let Some(url) = self.channels.get(&id).map(|c| c.doc_url.clone()) else {
            return;
        };
        if !Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) {
            return;
        }
        let (Some(url), Some(value)) = (BoundedString::new(url), BoundedString::new(value)) else {
            return;
        };
        self.out
            .push(ShellEffect::ToNet(ToNet::SetDocumentCookie { url, value }));
    }

    /// `FromRenderer::StorageChanged` of renderer `id`, in tab `ti`.
    pub(super) fn script_storage(
        &mut self,
        id: RendererId,
        ti: usize,
        session: bool,
        edit: &StorageEdit,
    ) {
        let Some(origin) = self.channels.get(&id).map(|c| origin_of(&c.doc_url)) else {
            return;
        };
        let origin = origin.as_str();
        if origin.is_empty() || origin == "null" {
            return;
        }
        if session {
            let Some(t) = self.tabs.get_mut(ti) else {
                return;
            };
            if !t.session_storage.contains_key(origin)
                && t.session_storage.len() >= MAX_SESSION_ORIGINS
            {
                return;
            }
            apply_edit(
                t.session_storage.entry(origin.to_owned()).or_default(),
                edit,
            );
        } else {
            self.local_storage.edit(origin, edit);
        }
    }

    /// `FromRenderer::UrlChanged`: `history.pushState`/`replaceState` or a fragment change
    /// moved renderer `id`'s document, in tab `ti`, to `url` (same origin only).
    pub(super) fn script_url_changed(
        &mut self,
        id: RendererId,
        ti: usize,
        url: &str,
        replace: bool,
    ) {
        let Some(doc) = self.channels.get(&id).map(|c| c.doc_url.clone()) else {
            return;
        };
        let Ok(u) = Url::parse(url) else {
            return self.bad_message(id, "URL change to an invalid URL");
        };
        if origin_of(u.as_str()).as_str() != origin_of(&doc).as_str()
            || origin_of(&doc).as_str() == "null"
        {
            return self.bad_message(id, "URL change to another origin");
        }
        // Only the committed document of the tab moves (a loading one commits its URL).
        if self
            .tabs
            .get(ti)
            .is_none_or(|t| t.loading.is_some() || t.renderer != Some(id))
        {
            return;
        }
        if let Some(c) = self.channels.get_mut(&id) {
            c.doc_url = u.as_str().to_owned();
        }
        let Some(t) = self.tabs.get_mut(ti) else {
            return;
        };
        let title = t.title.clone();
        if replace {
            t.history.replace_current(Some(u.as_str()), &title);
        } else {
            t.history.push(u.as_str(), &title);
        }
        t.url = u.as_str().to_owned();
        self.session_dirty = true;
        self.star_dirty = true;
        if ti == self.active {
            if !self.address.focused {
                self.address.set(u.as_str());
            }
            self.redraw_chrome();
        }
    }

    /// What a new document's scripts read before they run: `history.length`, the origin's
    /// storage and its cookies (`cookies` from the network, if it sent them).
    pub(super) fn send_document_state(
        &mut self,
        rid: RendererId,
        ti: usize,
        url: &str,
        cookies: Option<String>,
    ) {
        // `history.length` once this navigation commits.
        let length = self.tabs.get(ti).map_or(1, |t| {
            let entries = t.history.entries().len();
            match t.loading.as_ref().map(|p| p.kind) {
                Some(super::NavKind::New) | None if entries > 0 => t.history.index() + 2,
                Some(super::NavKind::New) | None => 1,
                Some(_) => entries.max(1),
            }
        });
        self.send_renderer(
            rid,
            ToRenderer::HistoryLength(u32::try_from(length).unwrap_or(u32::MAX)),
        );
        if let Some(c) = cookies {
            self.send_renderer(rid, ToRenderer::Cookies(BoundedString::truncated(&c)));
        }
        let origin = origin_of(url);
        let origin = origin.as_str();
        if origin.is_empty() || origin == "null" {
            return;
        }
        let local = self.local_storage.items(origin);
        let session = self
            .tabs
            .get(ti)
            .and_then(|t| t.session_storage.get(origin).cloned())
            .unwrap_or_default();
        for (session_flag, items) in [(false, local), (true, session)] {
            if items.is_empty() {
                continue;
            }
            let bytes = encode_storage(&items);
            let bytes = if bytes.len() <= resincore_ipc::MAX_INLINE_BYTES {
                BoundedVec::new(bytes).map(Bytes::Inline)
            } else {
                let len = u32::try_from(bytes.len()).ok();
                self.channels.get(&rid).and_then(|c| {
                    c.memory
                        .put_blob(&bytes)
                        .zip(len)
                        .map(|(shm, len)| Bytes::Shared { shm, len })
                })
            };
            if let Some(items) = bytes {
                self.send_renderer(
                    rid,
                    ToRenderer::Storage {
                        session: session_flag,
                        items,
                    },
                );
            }
        }
    }
}
