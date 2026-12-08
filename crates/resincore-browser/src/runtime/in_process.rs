//! [`InProcessRuntime`]: the renderers and the network of a browser, in this process (design
//! §13.1, WP-SH). It runs the window while multi-process (WP-MP) is not there, and stays as the
//! `--single-process` fallback afterwards.
//!
//! - **Renderers:** each one is a `resincore_render::host::RendererHost` on its own thread. The two
//!   ends of its channel are a `resincore_ipc::Loopback` pair, so every message is encoded to its
//!   wire bytes and decoded again with every framing check, as it will be over a pipe. Tile
//!   pixels and large bodies go through the channel's [`SharedMemory`], which the window adapter
//!   hands over with [`InProcessRuntime::attach_memory`] before it runs `SpawnRenderer`.
//! - **Validation:** every message to a renderer is recorded with
//!   `RendererChannelState::note_sent` and every message from it must pass
//!   `RendererChannelState::accept` before the browser sees it. A rejected message, an
//!   undecodable frame or a closed channel ends the renderer: the next [`Runtime::poll`] reports
//!   [`ShellEvent::RendererGone`].
//! - **Network:** `resincore_net::NetService` on one thread, started by the first request (so the
//!   first frame never waits for it), with cookies and HSTS in memory and the HTTP cache in
//!   memory (the profile store is WP-SF's). `file:` URLs are read from disk on that thread. If the
//!   thread is gone, the next poll reports [`ShellEvent::NetRestarted`] and the next request
//!   starts a new one.
//! - **Waking:** the threads call the waker after they queue messages (see
//!   [`Runtime::set_waker`]); nothing here blocks the caller.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use resincore_ipc::codec::{BoundedString, BoundedVec};
use resincore_ipc::net::{FromNet, NetError, ToNet};
use resincore_ipc::renderer::{Bytes, ToRenderer};
use resincore_ipc::state::RendererChannelState;
use resincore_ipc::transport::{Channel, ChannelError, Loopback, Transport, TransportError};
use resincore_ipc::types::{BodyId, BuildId, RendererId, ReqId};
use resincore_net::{MemoryStore, NetConfig, NetService};
use resincore_render::host::RendererHost;
use resincore_url::Url;

use super::Runtime;
use crate::event::{ShellEffect, ShellEvent};
use crate::lifecycle::{MemoryReport, MemorySampler, MemorySource};
use crate::memory::SharedMemory;
use crate::net::NetLink;

/// Most messages taken from one renderer (and from the network) in one [`Runtime::poll`]; the
/// rest wait for the next call, which the runtime asks for by calling the waker.
const MAX_POLL_MESSAGES: usize = 1024;
/// Largest file served for a `file:` URL (the renderer's own document limit).
const MAX_FILE_BYTES: u64 = resincore_render::host::MAX_DOCUMENT_BYTES as u64;
/// Body ids of `file:` responses have the top bit set, so they never meet the ids the network
/// service gives out (it counts up from 1).
const FILE_BODY_BASE: u32 = 0x8000_0000;
/// Stack of a renderer thread (layout and style are iterative, but pages are large).
const RENDERER_STACK: usize = 8 << 20;
/// How long the network thread waits for a network event before it looks at new commands again,
/// while requests are in flight. With nothing in flight it sleeps until a command comes.
const NET_POLL: Duration = Duration::from_millis(5);
/// Most memory handles attached and not yet used by a `SpawnRenderer`.
const MAX_ATTACHED: usize = 64;

/// The event loop's waker, shared with the renderer and network threads.
type WakeSlot = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

fn wake_now(slot: &WakeSlot) {
    let waker = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(f) = waker.as_ref() {
        f();
    }
}

/// The browser's end of one renderer channel.
struct RendererChannel {
    channel: Channel<Loopback>,
    state: RendererChannelState,
}

/// The network as this runtime reaches it.
enum Net {
    /// No thread yet (or the last one died): the next request starts one.
    Idle,
    /// `NetService` on its thread.
    Thread(NetThread),
    /// A link given by the embedder (tests: `FakeNet`), used on the caller's thread.
    Link(Box<dyn NetLink>),
}

/// Renderers on threads and the network service in this process (see the module docs).
pub struct InProcessRuntime {
    renderers: BTreeMap<RendererId, RendererChannel>,
    attached: BTreeMap<RendererId, SharedMemory>,
    net: Net,
    wake: WakeSlot,
    /// Events produced while carrying out effects (a renderer that could not start, a network
    /// thread that died), delivered by the next poll.
    events: VecDeque<ShellEvent>,
    /// Memory sampling, if asked for ([`InProcessRuntime::memory_source`]).
    sampler: Option<MemorySampler>,
}

impl std::fmt::Debug for InProcessRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InProcessRuntime")
            .field("renderers", &self.renderers.len())
            .field("events", &self.events.len())
            .finish()
    }
}

impl Default for InProcessRuntime {
    fn default() -> Self {
        InProcessRuntime::new()
    }
}

impl InProcessRuntime {
    /// A runtime whose network is `resincore_net::NetService` on a thread of its own, started by
    /// the first request.
    pub fn new() -> InProcessRuntime {
        InProcessRuntime {
            renderers: BTreeMap::new(),
            attached: BTreeMap::new(),
            net: Net::Idle,
            wake: Arc::new(Mutex::new(None)),
            events: VecDeque::new(),
            sampler: None,
        }
    }

    /// Measure memory with `source` every `interval` and report it as `ShellEvent::Memory`
    /// (design §16.3). Everything runs in this process, so the report has the browser's own
    /// figure only; without this call nothing is measured.
    pub fn memory_source(mut self, source: Box<dyn MemorySource>, interval: Duration) -> Self {
        self.sampler = Some(MemorySampler::new(source, interval));
        self
    }

    /// A runtime whose network is `net`, used on the caller's thread (its answers are picked up
    /// by [`Runtime::poll`]; it does not call the waker).
    pub fn with_net(net: Box<dyn NetLink>) -> InProcessRuntime {
        InProcessRuntime {
            net: Net::Link(net),
            ..InProcessRuntime::new()
        }
    }

    /// Hand over the shared memory of renderer `renderer`'s channel
    /// (`Browser::renderer_memory`); call it before running the `SpawnRenderer` effect of that
    /// renderer. A `SpawnRenderer` without it ends at once with `RendererGone`.
    pub fn attach_memory(&mut self, renderer: RendererId, memory: SharedMemory) {
        if self.attached.len() >= MAX_ATTACHED && !self.attached.contains_key(&renderer) {
            self.attached.pop_first();
        }
        self.attached.insert(renderer, memory);
    }

    /// Renderers whose channel is open.
    pub fn renderer_count(&self) -> usize {
        self.renderers.len()
    }

    fn spawn(&mut self, id: RendererId, build: BuildId) {
        // A renderer id is never reused while its channel is open; drop a stale one anyway.
        self.renderers.remove(&id);
        let Some(memory) = self.attached.remove(&id) else {
            self.events.push_back(ShellEvent::RendererGone(id));
            return;
        };
        let (ours, theirs) = Loopback::pair();
        let wake = self.wake.clone();
        let spawned = thread::Builder::new()
            .name(format!("resincore-renderer-{}", id.0))
            .stack_size(RENDERER_STACK)
            .spawn(move || renderer_main(theirs, build, &memory, &wake));
        if spawned.is_err() {
            self.events.push_back(ShellEvent::RendererGone(id));
            return;
        }
        self.renderers.insert(
            id,
            RendererChannel {
                channel: Channel::new(ours),
                state: RendererChannelState::new(),
            },
        );
    }

    fn send_renderer(&mut self, id: RendererId, msg: ToRenderer) {
        let Some(r) = self.renderers.get_mut(&id) else {
            return;
        };
        if let Err(e) = r.state.note_sent(&msg) {
            eprintln!("resincore: message to renderer {} not sent: {e}", id.0);
            return;
        }
        match r.channel.send(&msg) {
            Ok(()) => {}
            Err(TransportError::BadFrame) => {
                eprintln!("resincore: message to renderer {} too large to send", id.0);
            }
            Err(_) => {
                self.renderers.remove(&id);
                self.events.push_back(ShellEvent::RendererGone(id));
            }
        }
    }

    fn send_net(&mut self, msg: ToNet) {
        if let Net::Link(link) = &mut self.net {
            link.send(msg);
            return;
        }
        if matches!(self.net, Net::Idle) {
            match NetThread::start(self.wake.clone()) {
                Some(t) => self.net = Net::Thread(t),
                None => {
                    if let ToNet::Fetch { req, .. } = msg {
                        self.events.push_back(ShellEvent::Net(FromNet::Failed {
                            req,
                            error: NetError::Connect,
                        }));
                    }
                    return;
                }
            }
        }
        if let Net::Thread(t) = &self.net
            && t.commands.send(msg).is_err()
        {
            self.net = Net::Idle;
            self.events.push_back(ShellEvent::NetRestarted);
        }
    }

    fn poll_renderers(&mut self, out: &mut Vec<ShellEvent>) -> bool {
        let mut gone = Vec::new();
        let mut more = false;
        for (id, r) in &mut self.renderers {
            let mut taken = 0;
            loop {
                if taken >= MAX_POLL_MESSAGES {
                    more = true;
                    break;
                }
                match r.channel.transport_mut().try_recv() {
                    Ok(Some(frame)) => {
                        taken += 1;
                        match r.state.accept_frame(&frame) {
                            Ok(msg) => out.push(ShellEvent::Renderer(*id, msg)),
                            Err(e) => {
                                eprintln!("resincore: renderer {} stopped: {e}", id.0);
                                gone.push(*id);
                                break;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        gone.push(*id);
                        break;
                    }
                }
            }
        }
        for id in gone {
            self.renderers.remove(&id);
            out.push(ShellEvent::RendererGone(id));
        }
        more
    }

    fn poll_net(&mut self, out: &mut Vec<ShellEvent>) -> bool {
        let mut dead = false;
        let mut more = false;
        match &mut self.net {
            Net::Idle => {}
            Net::Link(link) => {
                for _ in 0..MAX_POLL_MESSAGES {
                    match link.try_recv() {
                        Some(m) => out.push(ShellEvent::Net(m)),
                        None => return false,
                    }
                }
                more = true;
            }
            Net::Thread(t) => {
                more = true;
                for _ in 0..MAX_POLL_MESSAGES {
                    match t.events.try_recv() {
                        Ok(m) => out.push(ShellEvent::Net(m)),
                        Err(TryRecvError::Empty) => {
                            more = false;
                            break;
                        }
                        Err(TryRecvError::Disconnected) => {
                            dead = true;
                            more = false;
                            break;
                        }
                    }
                }
            }
        }
        if dead {
            self.net = Net::Idle;
            out.push(ShellEvent::NetRestarted);
        }
        more
    }

    /// Connect a renderer channel whose other end the test plays (a hostile renderer).
    #[cfg(test)]
    fn connect_fake(&mut self, id: RendererId) -> Channel<Loopback> {
        let (ours, theirs) = Loopback::pair();
        self.renderers.insert(
            id,
            RendererChannel {
                channel: Channel::new(ours),
                state: RendererChannelState::new(),
            },
        );
        Channel::new(theirs)
    }
}

impl Runtime for InProcessRuntime {
    fn run(&mut self, effect: ShellEffect) -> Option<ShellEffect> {
        match effect {
            ShellEffect::SpawnRenderer {
                renderer, build, ..
            } => self.spawn(renderer, build),
            ShellEffect::ToRenderer(id, msg) => self.send_renderer(id, msg),
            ShellEffect::CloseRenderer(id) => {
                // Dropping our end closes the channel: the thread ends after the `Shutdown`
                // already queued (or at once if it is gone).
                self.renderers.remove(&id);
                self.attached.remove(&id);
            }
            ShellEffect::ToNet(msg) => self.send_net(msg),
            other => return Some(other),
        }
        None
    }

    fn poll(&mut self, out: &mut Vec<ShellEvent>) {
        out.extend(self.events.drain(..));
        let more_renderers = self.poll_renderers(out);
        let more_net = self.poll_net(out);
        if more_renderers || more_net {
            wake_now(&self.wake);
        }
        if let Some(s) = self.sampler.as_mut()
            && s.due(Instant::now())
        {
            out.push(ShellEvent::Memory(MemoryReport {
                browser: s.source().own().unwrap_or(0),
                ..MemoryReport::default()
            }));
        }
    }

    fn set_waker(&mut self, waker: Box<dyn Fn() + Send>) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }
}

/// A renderer thread: the renderer role behind the far end of a `Loopback` channel. It ends when
/// the browser drops its end or sends `Shutdown`.
fn renderer_main(end: Loopback, build: BuildId, memory: &SharedMemory, wake: &WakeSlot) {
    let mut channel = Channel::new(end);
    let mut host = RendererHost::new(build);
    loop {
        let msg = match channel.recv::<ToRenderer>() {
            Ok(m) => m,
            // The browser encoded it; a frame that does not decode is skipped, not trusted.
            Err(ChannelError::Decode(_) | ChannelError::Transport(TransportError::BadFrame)) => {
                continue;
            }
            Err(_) => return,
        };
        let replies = host.handle(msg, memory);
        let mut sent = false;
        for m in &replies {
            match channel.send(m) {
                Ok(()) => sent = true,
                // Larger than a frame: the message is lost, the renderer goes on.
                Err(TransportError::BadFrame) => {}
                Err(_) => return,
            }
        }
        if sent {
            wake_now(wake);
        }
        if host.is_shut_down() {
            return;
        }
    }
}

/// The main thread's end of the network thread.
struct NetThread {
    commands: Sender<ToNet>,
    events: Receiver<FromNet>,
}

impl NetThread {
    fn start(wake: WakeSlot) -> Option<NetThread> {
        let (commands, command_rx) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        thread::Builder::new()
            .name("resincore-net-service".into())
            .spawn(move || net_main(&command_rx, &event_tx, &wake))
            .ok()?;
        Some(NetThread { commands, events })
    }
}

/// Requests the network service is working on, so the thread knows whether to wait for
/// network events or only for commands.
#[derive(Debug, Default)]
struct InFlight {
    requests: BTreeSet<ReqId>,
    bodies: BTreeMap<BodyId, ReqId>,
}

impl InFlight {
    fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    fn event(&mut self, ev: &FromNet) {
        match ev {
            FromNet::Response { req, body, .. } => {
                if self.requests.contains(req) {
                    self.bodies.insert(*body, *req);
                }
            }
            FromNet::BodyEnd { body } => {
                if let Some(req) = self.bodies.remove(body) {
                    self.requests.remove(&req);
                }
            }
            FromNet::Failed { req, .. } => {
                self.requests.remove(req);
                self.bodies.retain(|_, r| *r != *req);
            }
            FromNet::BodyChunk { .. }
            | FromNet::DownloadProgress { .. }
            | FromNet::SandboxStatus(_)
            | FromNet::SiteCookies { .. }
            | FromNet::DocumentCookies { .. } => {}
        }
    }
}

/// The network thread: `NetService` plus `file:` URLs, until the runtime drops its end.
fn net_main(commands: &Receiver<ToNet>, events: &Sender<FromNet>, wake: &WakeSlot) {
    let service = NetService::new(NetConfig::default(), Box::new(MemoryStore::new()), None);
    let mut in_flight = InFlight::default();
    let mut file_bodies: u32 = 0;
    loop {
        let mut out = Vec::new();
        if in_flight.is_empty() {
            match commands.recv() {
                Ok(m) => net_command(&service, m, &mut in_flight, &mut file_bodies, &mut out),
                Err(_) => return,
            }
        } else {
            match service.events().recv_timeout(NET_POLL) {
                Ok(ev) => {
                    in_flight.event(&ev);
                    out.push(ev);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        loop {
            match commands.try_recv() {
                Ok(m) => net_command(&service, m, &mut in_flight, &mut file_bodies, &mut out),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        for _ in 0..MAX_POLL_MESSAGES {
            let Ok(ev) = service.events().try_recv() else {
                break;
            };
            in_flight.event(&ev);
            out.push(ev);
        }
        if !out.is_empty() {
            for ev in out {
                if events.send(ev).is_err() {
                    return;
                }
            }
            wake_now(wake);
        }
    }
}

fn net_command(
    service: &NetService,
    msg: ToNet,
    in_flight: &mut InFlight,
    file_bodies: &mut u32,
    out: &mut Vec<FromNet>,
) {
    match msg {
        ToNet::Fetch { req, ref url, .. } if is_file_url(url.as_str()) => {
            *file_bodies = file_bodies.wrapping_add(1);
            let body = BodyId(FILE_BODY_BASE | (*file_bodies & !FILE_BODY_BASE));
            file_events(req, url.as_str(), body, out);
        }
        ToNet::Fetch { req, .. } => match service.handle(msg) {
            Ok(()) => {
                in_flight.requests.insert(req);
            }
            Err(_) => out.push(FromNet::Failed {
                req,
                error: NetError::Blocked,
            }),
        },
        other => {
            let _ = service.handle(other);
        }
    }
}

fn is_file_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
}

/// The events of a `file:` fetch: the whole file as a `200` response, or `Failed`.
fn file_events(req: ReqId, url: &str, body: BodyId, out: &mut Vec<FromNet>) {
    let parsed = Url::parse(url).ok();
    let path = parsed.as_ref().and_then(file_path);
    let (Some(u), Some(path)) = (parsed.as_ref(), path) else {
        out.push(FromNet::Failed {
            req,
            error: NetError::Blocked,
        });
        return;
    };
    let bytes = match read_file(&path) {
        Ok(b) => b,
        Err(error) => {
            out.push(FromNet::Failed { req, error });
            return;
        }
    };
    let mut headers = BoundedVec::default();
    let _ = headers.push((
        BoundedString::truncated("content-type"),
        BoundedString::truncated(content_type(&path)),
    ));
    out.push(FromNet::Response {
        req,
        url: BoundedString::truncated(u.as_str_without_fragment()),
        status: 200,
        headers,
        body,
        orb_blocked: false,
    });
    for part in bytes.chunks(resincore_ipc::MAX_INLINE_BYTES) {
        out.push(FromNet::BodyChunk {
            body,
            bytes: Bytes::Inline(BoundedVec::new(part.to_vec()).unwrap_or_default()),
        });
    }
    out.push(FromNet::BodyEnd { body });
}

fn read_file(path: &Path) -> Result<Vec<u8>, NetError> {
    let file = std::fs::File::open(path).map_err(|_| NetError::Connect)?;
    let meta = file.metadata().map_err(|_| NetError::Connect)?;
    if !meta.is_file() {
        return Err(NetError::Connect);
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(NetError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| NetError::Connect)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(NetError::TooLarge);
    }
    Ok(bytes)
}

/// The local path of a `file:` URL with no host.
fn file_path(u: &Url) -> Option<PathBuf> {
    if u.scheme() != "file" || !u.host_str().unwrap_or("").is_empty() {
        return None;
    }
    local_path(u.path(), cfg!(windows)).map(PathBuf::from)
}

/// The local path for the path of a `file:` URL: percent-decoded (an encoded `/`, `\` or NUL
/// is refused, so a path cannot leave the folder the browser checked); on Windows it must
/// start with a drive (`/C:/...`).
fn local_path(url_path: &str, windows: bool) -> Option<String> {
    let bytes = url_path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let s = std::str::from_utf8(hex).ok()?;
            let v = u8::from_str_radix(s, 16).ok()?;
            if matches!(v, b'/' | b'\\' | 0) {
                return None;
            }
            out.push(v);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    let path = String::from_utf8(out).ok()?;
    if windows {
        let b = path.as_bytes();
        match (b.first(), b.get(1), b.get(2)) {
            (Some(b'/'), Some(d), Some(b':')) if d.is_ascii_alphabetic() => {
                path.get(1..).map(str::to_owned)
            }
            _ => None,
        }
    } else {
        path.starts_with('/').then_some(path)
    }
}

/// `Content-Type` of a local file, from its extension.
fn content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "xhtml" | "xht" => "application/xhtml+xml",
        "css" => "text/css",
        "txt" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use resincore_gfx::{Canvas, Rgba, premultiply};
    use resincore_ipc::net::{Credentials, Destination, NetMethod};
    use resincore_ipc::renderer::FromRenderer;

    use super::*;
    use crate::browser::{Browser, FakeEnvironment, Profile};
    use crate::chrome::CHROME_H;
    use crate::event::{Command, Monotonic, Size};
    use crate::net::FakeNet;
    use crate::{TabContent, TabInfo};

    const BUILD: BuildId = BuildId([3; 32]);

    /// A browser and an in-process runtime, driven the way the window adapter drives them.
    struct Rig {
        browser: Browser,
        runtime: InProcessRuntime,
        woke: Receiver<()>,
        window: Vec<ShellEffect>,
    }

    impl Rig {
        fn new(mut runtime: InProcessRuntime) -> Rig {
            let (tx, woke) = mpsc::channel();
            runtime.set_waker(Box::new(move || {
                let _ = tx.send(());
            }));
            let env = FakeEnvironment {
                build: BUILD,
                now: Monotonic(0),
            };
            let mut rig = Rig {
                browser: Browser::new(Profile::ephemeral(), &env),
                runtime,
                woke,
                window: Vec::new(),
            };
            rig.event(ShellEvent::Resize(Size::new(640, 480)));
            rig
        }

        fn event(&mut self, ev: ShellEvent) {
            let effects = self.browser.handle(ev);
            for fx in effects {
                if let ShellEffect::SpawnRenderer { renderer, .. } = &fx
                    && let Some(m) = self.browser.renderer_memory(*renderer)
                {
                    self.runtime.attach_memory(*renderer, m);
                }
                if let Some(w) = self.runtime.run(fx) {
                    self.window.push(w);
                }
            }
        }

        /// Deliver what the threads send until `done` holds (or 20 s pass).
        fn settle(&mut self, done: impl Fn(&mut Rig) -> bool) -> bool {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let mut events = Vec::new();
                self.runtime.poll(&mut events);
                let idle = events.is_empty();
                for ev in events {
                    self.event(ev);
                }
                if done(self) {
                    return true;
                }
                if Instant::now() > deadline {
                    return false;
                }
                if idle {
                    let _ = self.woke.recv_timeout(Duration::from_millis(20));
                }
            }
        }

        fn active(&self) -> TabInfo {
            let id = self.browser.active_tab().expect("active tab");
            self.browser
                .tabs()
                .into_iter()
                .find(|t| t.id == id)
                .expect("tab")
        }

        fn frame(&mut self) -> Canvas {
            let s = self.browser.size();
            let mut c = Canvas::new(s.width, s.height).expect("canvas");
            self.browser.composite(
                &mut c,
                resincore_render::PxRect::new(0, 0, s.width, s.height),
            );
            c
        }
    }

    const BLUE: Rgba = Rgba::rgb(0x20, 0x40, 0x80);

    fn page() -> String {
        "<title>In process</title><body style='margin:0'>\
         <p style='margin:0;height:40px'>Hello in-process</p>\
         <div style='height:3000px;background:#204080'></div>"
            .into()
    }

    /// A page loads through the `Loopback` codec and the renderer thread, its tiles composite,
    /// it scrolls, and copy goes through `SelectionText` to a clipboard effect.
    #[test]
    fn page_loads_scrolls_and_copies_through_loopback() {
        let net = FakeNet::new();
        net.add_html("https://a.test/", &page());
        let mut rig = Rig::new(InProcessRuntime::with_net(Box::new(net.clone())));
        rig.event(ShellEvent::Command(Command::Navigate(
            "https://a.test/".into(),
        )));
        assert_eq!(rig.runtime.renderer_count(), 1);
        let y = CHROME_H + 100;
        let loaded = rig.settle(|r| {
            let t = r.active();
            t.content == TabContent::Page
                && !t.loading
                && r.frame().pixel(20, y) == Some(premultiply(BLUE))
        });
        assert!(loaded, "page never showed: {:?}", rig.active());
        assert_eq!(rig.active().title, "In process");
        assert!(rig.browser.bad_messages().is_empty());

        rig.event(ShellEvent::Input(resincore_ipc::types::InputEvent::Wheel {
            pos: crate::px(100, 300),
            delta_x: 0,
            delta_y: 500 * 64,
            mode: resincore_ipc::types::WheelMode::Pixel,
            mods: resincore_ipc::types::Modifiers::default(),
        }));
        let scrolled = rig.settle(|r| {
            r.active().scroll.1 > 0 && r.frame().pixel(20, CHROME_H + 10) == Some(premultiply(BLUE))
        });
        assert!(scrolled, "page never scrolled: {:?}", rig.active());

        rig.event(ShellEvent::Command(Command::SelectAll));
        rig.event(ShellEvent::Command(Command::Copy));
        let copied = rig.settle(|r| {
            r.window.iter().any(
                |e| matches!(e, ShellEffect::ClipboardWrite(t) if t.contains("Hello in-process")),
            )
        });
        assert!(copied, "no clipboard write: {:?}", rig.window);

        // A new tab, then closing the page's tab, ends its renderer thread's channel.
        rig.event(ShellEvent::Command(Command::NewTab));
        let first = rig.browser.tabs().first().map(|t| t.id).expect("tab");
        rig.event(ShellEvent::Command(Command::CloseTab(first)));
        assert_eq!(rig.runtime.renderer_count(), 0);
        assert_eq!(rig.browser.tabs().len(), 1);
        assert!(rig.browser.bad_messages().is_empty());
    }

    /// Window effects come back from `run` unchanged.
    #[test]
    fn window_effects_are_returned() {
        let mut rt = InProcessRuntime::with_net(Box::new(FakeNet::new()));
        for fx in [
            ShellEffect::Redraw(resincore_render::PxRect::new(1, 2, 3, 4)),
            ShellEffect::ClipboardRead,
            ShellEffect::SetTitle("t".into()),
            ShellEffect::Exit,
        ] {
            assert_eq!(rt.run(fx.clone()), Some(fx));
        }
        // A spawn without its memory fails at once instead of drawing nothing.
        let fx = ShellEffect::SpawnRenderer {
            renderer: RendererId(9),
            site: None,
            build: BUILD,
        };
        assert_eq!(rt.run(fx), None);
        let mut out = Vec::new();
        rt.poll(&mut out);
        assert_eq!(out, [ShellEvent::RendererGone(RendererId(9))]);
        assert_eq!(rt.renderer_count(), 0);
    }

    /// A renderer that breaks the contract (a message before `Hello`, a malformed frame, a
    /// closed channel) is reported gone; its messages never reach the browser.
    #[test]
    fn bad_renderers_are_gone() {
        let mut rt = InProcessRuntime::with_net(Box::new(FakeNet::new()));
        let mut early = rt.connect_fake(RendererId(1));
        let mut garbage = rt.connect_fake(RendererId(2));
        let closed = rt.connect_fake(RendererId(3));
        let _quiet = rt.connect_fake(RendererId(4));
        assert_eq!(early.send(&FromRenderer::Ready { build: BUILD }), Ok(()));
        assert_eq!(garbage.transport_mut().send_raw(vec![1, 2, 3]), Ok(()));
        drop(closed);
        let mut out = Vec::new();
        rt.poll(&mut out);
        out.sort_by_key(|e| match e {
            ShellEvent::RendererGone(id) => id.0,
            _ => 0,
        });
        assert_eq!(
            out,
            [
                ShellEvent::RendererGone(RendererId(1)),
                ShellEvent::RendererGone(RendererId(2)),
                ShellEvent::RendererGone(RendererId(3)),
            ]
        );
        assert_eq!(rt.renderer_count(), 1);
        // Messages to a renderer that is gone are dropped.
        rt.run(ShellEffect::ToRenderer(RendererId(1), ToRenderer::Shutdown));
        // `note_sent` refuses anything before `Hello`: nothing reaches the quiet renderer.
        rt.run(ShellEffect::ToRenderer(RendererId(4), ToRenderer::Shutdown));
        let mut out = Vec::new();
        rt.poll(&mut out);
        assert!(out.is_empty(), "{out:?}");
    }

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

    /// A `file:` URL for a local path (test helper; the shell has its own).
    fn file_url(p: &Path) -> String {
        let s = p.to_string_lossy().replace('\\', "/").replace(' ', "%20");
        if s.starts_with('/') {
            format!("file://{s}")
        } else {
            format!("file:///{s}")
        }
    }

    /// The network thread serves `file:` URLs and refuses what it cannot fetch, without any
    /// network access.
    #[test]
    fn net_thread_serves_files() {
        let dir = std::env::temp_dir().join(format!("resincore-inproc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("page.html");
        let body: Vec<u8> = (0..200_000u32).map(|i| b'a' + (i % 26) as u8).collect();
        std::fs::write(&path, &body).expect("write");
        let url = Url::parse(&file_url(&path)).expect("file URL");

        let mut rt = InProcessRuntime::new();
        let (tx, woke) = mpsc::channel();
        rt.set_waker(Box::new(move || {
            let _ = tx.send(());
        }));
        rt.run(ShellEffect::ToNet(fetch(7, url.as_str())));
        let missing = Url::parse(&file_url(&dir.join("missing.html"))).expect("file URL");
        rt.run(ShellEffect::ToNet(fetch(8, missing.as_str())));
        rt.run(ShellEffect::ToNet(fetch(9, "ftp://example.com/")));
        let mut got = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut failures = Vec::new();
        let mut ended = false;
        while !(ended && failures.len() == 2) && Instant::now() < deadline {
            let _ = woke.recv_timeout(Duration::from_millis(50));
            let mut out = Vec::new();
            rt.poll(&mut out);
            for ev in out {
                match ev {
                    ShellEvent::Net(FromNet::Response {
                        req,
                        status,
                        headers,
                        url: u,
                        ..
                    }) => {
                        assert_eq!((req, status), (ReqId(7), 200));
                        assert_eq!(u.as_str(), url.as_str());
                        let ct = headers.as_slice().first().map(|(_, v)| v.as_str());
                        assert_eq!(ct, Some("text/html"));
                    }
                    ShellEvent::Net(FromNet::BodyChunk {
                        bytes: Bytes::Inline(b),
                        ..
                    }) => got.extend_from_slice(b.as_slice()),
                    ShellEvent::Net(FromNet::BodyEnd { .. }) => ended = true,
                    ShellEvent::Net(FromNet::Failed { req, error }) => failures.push((req, error)),
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ended, "no body end");
        assert!(got == body, "body differs ({} bytes)", got.len());
        failures.sort_by_key(|(r, _)| r.0);
        assert_eq!(
            failures,
            [(ReqId(8), NetError::Connect), (ReqId(9), NetError::Blocked)]
        );
    }

    #[test]
    fn file_url_paths() {
        for (path, windows, want) in [
            ("/C:/dir/a%20b.html", true, Some("C:/dir/a b.html")),
            ("/c:/x", true, Some("c:/x")),
            ("/dir/x", true, None),
            ("/C:/a%2F..%2Fb", true, None),
            ("/C:/a%5Cb", true, None),
            (
                "/home/u/%E0%B8%81.html",
                false,
                Some("/home/u/\u{e01}.html"),
            ),
            ("/a%00b", false, None),
            ("/a%zzb", false, None),
            ("/a%2", false, None),
            ("/a%FF", false, None),
            ("relative", false, None),
        ] {
            assert_eq!(local_path(path, windows).as_deref(), want, "{path}");
        }
        let remote = Url::parse("file://server/share/x").expect("url");
        assert_eq!(file_path(&remote), None);
    }

    #[test]
    fn file_content_types() {
        for (name, want) in [
            ("a.HTML", "text/html"),
            ("a.htm", "text/html"),
            ("s.css", "text/css"),
            ("p.png", "image/png"),
            ("p.JPEG", "image/jpeg"),
            ("f.woff2", "font/woff2"),
            ("noext", "application/octet-stream"),
        ] {
            assert_eq!(content_type(Path::new(name)), want, "{name}");
        }
    }
}
