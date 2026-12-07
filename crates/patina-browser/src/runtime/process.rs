//! [`ProcessRuntime`]: renderers and the network service in child processes (phase-3 design
//! §13.1–§13.2).
//!
//! Every renderer process is the browser's own executable started with `--type=renderer`; it
//! gets one pipe (`--channel=`) and the shared section its tiles live in (`--shm=`). The
//! channels (tabs) of one site share a process: [`TilePools`] decides which, and each channel's
//! frames travel on the pipe under its `RendererId` as route. The network service is one
//! process (`--type=net`) on a pipe of its own. Every child is started through
//! `patina_sandbox::prepare_spawn`.
//!
//! A renderer process that ends, breaks the framing or sends what does not decode is killed;
//! each of its channels is reported with [`ShellEvent::RendererGone`]. A network process that
//! ends is started again at once and [`ShellEvent::NetRestarted`] is reported (the browser
//! fails the requests that were in flight; the next one goes to the new process). After the
//! first frame one spare renderer process is kept ready for the next new site.
//!
//! Large bodies cross the pipe as blobs right before the message that names them
//! (`patina_ipc::pipe`), and are put back into the channel's memory on arrival, so the
//! browser sees the same [`Bytes::Shared`] regions as in process.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use patina_ipc::net::{FromNet, NetError, ToNet};
use patina_ipc::pipe::{Incoming, PipeReader, PipeReceiver, PipeSender, Waker};
use patina_ipc::renderer::{Bytes, FromRenderer, MAX_SELECTION, ToRenderer};
use patina_ipc::transport::Frame;
use patina_ipc::types::{RendererId, ShmId};
use patina_platform::{ChannelPair, ChildProcess, Command, OsPipe, Stdio};
use patina_sandbox::Role;

use super::Runtime;
use crate::event::{ShellEffect, ShellEvent};
use crate::memory::{MAX_RENDERER_PROCESSES, SharedMemory, TilePools};

/// Route of the network channel on its pipe.
const NET_ROUTE: u32 = 0;
/// Most units taken from one pipe per [`Runtime::poll`], so one busy child cannot starve
/// the event loop.
const MAX_UNITS_PER_POLL: usize = 256;
/// Most blobs a renderer process may have sent ahead of the messages naming them.
const MAX_PENDING_BLOBS: usize = 16;
/// Most bytes in those blobs.
const MAX_PENDING_BLOB_BYTES: usize = 2 * MAX_SELECTION;
/// Wait before trying again to start a network process that failed to start.
const NET_RETRY: Duration = Duration::from_millis(100);
/// Wait before trying again to start a spare renderer process that failed to start.
const SPARE_RETRY: Duration = Duration::from_secs(5);
/// Most channel memories attached at once (one per open renderer channel).
const MAX_ATTACHED: usize = 4096;
/// How long a killed child may take to be reaped.
const REAP: Duration = Duration::from_secs(5);

/// Shared slot for the event-loop waker given to [`Runtime::set_waker`].
type WakerSlot = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

/// One renderer process.
struct RendererProc {
    child: ChildProcess,
    sender: PipeSender,
    receiver: PipeReceiver,
    channels: BTreeSet<RendererId>,
    /// Blobs received ahead of the message naming them, by `(route, shm)`.
    blobs: BTreeMap<(u32, u32), Vec<u8>>,
    blob_bytes: usize,
}

/// The network process.
struct NetProc {
    child: ChildProcess,
    sender: PipeSender,
    receiver: PipeReceiver,
}

/// Runs renderers and the network service in child processes. See the module docs.
pub struct ProcessRuntime {
    exe: PathBuf,
    pools: TilePools,
    profile_dir: Option<PathBuf>,
    no_sandbox: bool,
    /// Renderer processes by their number in `pools`.
    procs: BTreeMap<u32, RendererProc>,
    /// The process of each open channel.
    routes: BTreeMap<RendererId, u32>,
    /// The browser's memory of each channel (`attach_memory`): large bodies are taken from
    /// and put into it.
    memories: BTreeMap<RendererId, SharedMemory>,
    net: Option<NetProc>,
    /// A network process ran before (so a new one is a restart).
    net_ran: bool,
    /// The network process died and the next one must be announced with `NetRestarted`.
    net_lost: bool,
    net_retry_at: Option<Instant>,
    net_restarts: u32,
    /// A renderer sent its first frame: a spare process may start.
    framed: bool,
    spare_retry_at: Option<Instant>,
    waker: WakerSlot,
    pending: Vec<ShellEvent>,
}

impl std::fmt::Debug for ProcessRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessRuntime")
            .field("exe", &self.exe)
            .field("renderer_processes", &self.procs.len())
            .field("channels", &self.routes.len())
            .field("net", &self.net.is_some())
            .field("net_restarts", &self.net_restarts)
            .finish()
    }
}

fn reap(child: &mut ChildProcess) {
    let _ = child.kill();
    let _ = child.wait_timeout(REAP);
}

impl ProcessRuntime {
    /// Children run `exe` (the browser's own executable; tests pass the built binary).
    /// `pools` must be the one given to `Browser::use_process_tiles`.
    pub fn new(exe: impl Into<PathBuf>, pools: TilePools) -> ProcessRuntime {
        ProcessRuntime {
            exe: exe.into(),
            pools,
            profile_dir: None,
            no_sandbox: false,
            procs: BTreeMap::new(),
            routes: BTreeMap::new(),
            memories: BTreeMap::new(),
            net: None,
            net_ran: false,
            net_lost: false,
            net_retry_at: None,
            net_restarts: 0,
            framed: false,
            spare_retry_at: None,
            waker: Arc::new(Mutex::new(None)),
            pending: Vec::new(),
        }
    }

    /// Children run the current executable.
    pub fn for_current_exe(pools: TilePools) -> io::Result<ProcessRuntime> {
        Ok(ProcessRuntime::new(std::env::current_exe()?, pools))
    }

    /// The network process keeps its cookies, HSTS list and HTTP cache in `dir` (the
    /// profile's network directory); without it, it keeps them in memory.
    pub fn profile_dir(mut self, dir: impl Into<PathBuf>) -> ProcessRuntime {
        self.profile_dir = Some(dir.into());
        self
    }

    /// Children are started with `--no-sandbox`: a failed lockdown is a warning, not an exit.
    pub fn no_sandbox(mut self, yes: bool) -> ProcessRuntime {
        self.no_sandbox = yes;
        self
    }

    /// Process id of the renderer process channel `id` lives in.
    pub fn renderer_pid(&self, id: RendererId) -> Option<u32> {
        let proc = self.routes.get(&id)?;
        self.procs.get(proc).map(|p| p.child.id())
    }

    /// Renderer processes running (the spare included).
    pub fn renderer_process_count(&self) -> usize {
        self.procs.len()
    }

    /// Process id of the network process, if it runs.
    pub fn net_pid(&self) -> Option<u32> {
        self.net.as_ref().map(|n| n.child.id())
    }

    /// How many times the network process was started again after it ended.
    pub fn net_restarts(&self) -> u32 {
        self.net_restarts
    }

    /// Kill the renderer process of channel `id` (crash testing); the next
    /// [`Runtime::poll`]s notice it. `false` if there is no such process.
    pub fn kill_renderer_process(&mut self, id: RendererId) -> bool {
        let Some(proc) = self.routes.get(&id) else {
            return false;
        };
        match self.procs.get_mut(proc) {
            Some(p) => p.child.kill().is_ok(),
            None => false,
        }
    }

    /// Give the runtime the browser's memory of channel `renderer`
    /// (`Browser::renderer_memory`); the window driver calls it right before forwarding the
    /// matching `ShellEffect::SpawnRenderer`. Without it the runtime finds the memory through
    /// its [`TilePools`], which is the same memory when the browser uses those pools.
    pub fn attach_memory(&mut self, renderer: RendererId, memory: SharedMemory) {
        if self.memories.len() < MAX_ATTACHED || self.memories.contains_key(&renderer) {
            self.memories.insert(renderer, memory);
        }
    }

    /// The memory of channel `id`: the attached one, else the one in the pools.
    fn memory(&self, id: RendererId) -> Option<SharedMemory> {
        match self.memories.get(&id) {
            Some(m) => Some(m.clone()),
            None => self.pools.channel_memory(id),
        }
    }

    /// Kill the network process (crash testing); the next [`Runtime::poll`]s restart it.
    pub fn kill_net_process(&mut self) -> bool {
        match self.net.as_mut() {
            Some(n) => n.child.kill().is_ok(),
            None => false,
        }
    }

    fn pipe_waker(&self) -> Waker {
        let slot = self.waker.clone();
        Arc::new(move || {
            if let Ok(g) = slot.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        })
    }

    /// Wake the event loop after `delay` (to retry a start).
    fn wake_after(&self, delay: Duration) {
        let wake = self.pipe_waker();
        let _ = thread::Builder::new()
            .name("patina-runtime-timer".into())
            .spawn(move || {
                thread::sleep(delay);
                wake();
            });
    }

    /// Start a child of `role` with a channel pipe and the extra arguments; returns it with
    /// the parent's end of the pipe.
    fn start_child(
        &self,
        role: Role,
        shm: Option<&patina_platform::SharedMemory>,
    ) -> io::Result<(ChildProcess, PipeSender, PipeReceiver)> {
        let ChannelPair { parent, child } = ChannelPair::new()?;
        let mut cmd = Command::new(&self.exe);
        cmd.arg(match role {
            Role::Renderer => "--type=renderer",
            Role::Network => "--type=net",
        });
        let token = cmd.pass_pipe(child)?;
        cmd.arg(format!("--channel={token}"));
        if let Some(shm) = shm {
            let token = cmd.pass_shm(shm)?;
            cmd.arg(format!("--shm={token}"));
        }
        if role == Role::Network {
            if let Some(dir) = &self.profile_dir {
                let mut a = std::ffi::OsString::from("--profile-dir=");
                a.push(dir.as_os_str());
                cmd.arg(a);
            }
        }
        if self.no_sandbox {
            cmd.arg("--no-sandbox");
        }
        cmd.stdio(Stdio::Inherit);
        patina_sandbox::prepare_spawn(&mut cmd, role)?;
        let child = ChildProcess::spawn(cmd)?;
        let (sender, receiver) = self.connect(parent)?;
        Ok((child, sender, receiver))
    }

    fn connect(&self, parent: OsPipe) -> io::Result<(PipeSender, PipeReceiver)> {
        let max_blob = MAX_SELECTION;
        let reader = PipeReader::new(parent.try_clone()?, max_blob);
        let receiver = PipeReceiver::spawn(reader, Some(self.pipe_waker()))?;
        let sender = PipeSender::spawn(parent)?;
        Ok((sender, receiver))
    }

    /// Start the renderer process `proc` of the pools.
    fn start_renderer(&mut self, proc: u32) -> io::Result<()> {
        let section = self.pools.section(proc)?;
        let (child, sender, receiver) = self.start_child(Role::Renderer, Some(&section))?;
        self.procs.insert(
            proc,
            RendererProc {
                child,
                sender,
                receiver,
                channels: BTreeSet::new(),
                blobs: BTreeMap::new(),
                blob_bytes: 0,
            },
        );
        Ok(())
    }

    fn start_net(&mut self) -> io::Result<()> {
        let (child, sender, receiver) = self.start_child(Role::Network, None)?;
        self.net = Some(NetProc {
            child,
            sender,
            receiver,
        });
        self.net_ran = true;
        self.net_retry_at = None;
        Ok(())
    }

    fn open_channel(&mut self, id: RendererId) {
        let started = match self.pools.process_of(id) {
            None => false,
            Some(proc) if self.procs.contains_key(&proc) => {
                self.routes.insert(id, proc);
                true
            }
            Some(proc) => match self.start_renderer(proc) {
                Ok(()) => {
                    self.routes.insert(id, proc);
                    true
                }
                Err(_) => {
                    self.pools.mark_dead(proc);
                    false
                }
            },
        };
        match self.routes.get(&id).and_then(|p| self.procs.get_mut(p)) {
            Some(p) if started => {
                p.channels.insert(id);
            }
            _ => {
                self.memories.remove(&id);
                self.pending.push(ShellEvent::RendererGone(id));
            }
        }
    }

    /// Channel `id` closed; its process ends with its last channel.
    fn close_channel(&mut self, id: RendererId) {
        self.memories.remove(&id);
        let Some(proc) = self.routes.remove(&id) else {
            return;
        };
        let empty = match self.procs.get_mut(&proc) {
            Some(p) => {
                p.channels.remove(&id);
                p.blobs.retain(|(route, _), _| *route != id.0);
                p.blob_bytes = p.blobs.values().map(Vec::len).sum();
                p.channels.is_empty()
            }
            None => false,
        };
        if empty {
            if let Some(mut p) = self.procs.remove(&proc) {
                reap(&mut p.child);
            }
            self.pools.mark_dead(proc);
        }
    }

    /// Renderer process `proc` died or broke the contract: kill it and report its channels.
    fn renderer_process_lost(&mut self, proc: u32) {
        let Some(mut p) = self.procs.remove(&proc) else {
            return;
        };
        reap(&mut p.child);
        self.pools.mark_dead(proc);
        for id in p.channels {
            self.routes.remove(&id);
            self.memories.remove(&id);
            self.pending.push(ShellEvent::RendererGone(id));
        }
    }

    fn send_renderer(&mut self, id: RendererId, msg: ToRenderer) {
        let Some(&proc) = self.routes.get(&id) else {
            // The channel is gone (its process died; `RendererGone` was reported).
            return;
        };
        let blob = match &msg {
            ToRenderer::ResourceData {
                bytes: Bytes::Shared { shm, len },
                ..
            }
            | ToRenderer::BodyChunk {
                bytes: Bytes::Shared { shm, len },
                ..
            } => self
                .memory(id)
                .and_then(|m| m.take_blob(*shm, *len))
                .map(|b| (*shm, b)),
            _ => None,
        };
        let Ok(frame) = Frame::from_message(&msg) else {
            return;
        };
        let Some(p) = self.procs.get(&proc) else {
            return;
        };
        let mut sent = Ok(());
        if let Some((shm, bytes)) = blob {
            sent = p.sender.send_blob(id.0, shm.0, &bytes);
        }
        if sent.is_ok() {
            sent = p.sender.send(id.0, &frame);
        }
        if sent.is_err() {
            // Closed (it died) or a full queue (it stopped reading): either way it is lost.
            self.renderer_process_lost(proc);
        }
    }

    fn send_net(&mut self, msg: ToNet) {
        if self.net.is_none() && self.start_net().is_err() {
            self.net_retry_at = Some(Instant::now() + NET_RETRY);
        }
        let sent = match (&self.net, Frame::from_message(&msg)) {
            (Some(n), Ok(frame)) => n.sender.send(NET_ROUTE, &frame).is_ok(),
            _ => false,
        };
        if !sent {
            if let ToNet::Fetch { req, .. } = msg {
                self.pending.push(ShellEvent::Net(FromNet::Failed {
                    req,
                    error: NetError::Connect,
                }));
            }
        }
    }

    /// A `SelectionText` naming a region gets the blob that came ahead of it, put into the
    /// channel's memory; a missing blob becomes empty text.
    fn take_selection(&mut self, proc: u32, id: RendererId, msg: FromRenderer) -> FromRenderer {
        let FromRenderer::SelectionText(Bytes::Shared { shm, len }) = msg else {
            return msg;
        };
        let bytes = self.procs.get_mut(&proc).and_then(|p| {
            let b = p.blobs.remove(&(id.0, shm.0))?;
            p.blob_bytes = p.blob_bytes.saturating_sub(b.len());
            Some(b)
        });
        let shared = bytes.and_then(|mut b| {
            b.truncate(len as usize);
            let len = u32::try_from(b.len()).ok()?;
            let shm: ShmId = self.memory(id)?.put_blob(&b)?;
            Some(Bytes::Shared { shm, len })
        });
        FromRenderer::SelectionText(shared.unwrap_or(Bytes::Inline(Default::default())))
    }

    fn poll_renderer(&mut self, proc: u32, out: &mut Vec<ShellEvent>) {
        for _ in 0..MAX_UNITS_PER_POLL {
            let Some(p) = self.procs.get_mut(&proc) else {
                return;
            };
            let item = match p.receiver.try_recv() {
                Some(item) => item,
                None => {
                    if !matches!(p.child.try_wait(), Ok(None)) {
                        self.renderer_process_lost(proc);
                    }
                    return;
                }
            };
            match item {
                Ok(Incoming::Frame { route, frame }) => {
                    let id = RendererId(route);
                    if !p.channels.contains(&id) {
                        // A late message of a channel closed already.
                        continue;
                    }
                    let Ok(msg) = frame.message::<FromRenderer>() else {
                        return self.renderer_process_lost(proc);
                    };
                    if matches!(msg, FromRenderer::Frame { .. }) {
                        self.framed = true;
                    }
                    let msg = self.take_selection(proc, id, msg);
                    out.push(ShellEvent::Renderer(id, msg));
                }
                Ok(Incoming::Blob { route, shm, bytes }) => {
                    let known = p.channels.contains(&RendererId(route));
                    let fits = p.blobs.len() < MAX_PENDING_BLOBS
                        && p.blob_bytes.saturating_add(bytes.len()) <= MAX_PENDING_BLOB_BYTES;
                    if known && fits {
                        p.blob_bytes += bytes.len();
                        if let Some(old) = p.blobs.insert((route, shm), bytes) {
                            p.blob_bytes = p.blob_bytes.saturating_sub(old.len());
                        }
                    }
                }
                Err(_) => return self.renderer_process_lost(proc),
            }
        }
    }

    fn lose_net(&mut self) {
        if let Some(mut n) = self.net.take() {
            reap(&mut n.child);
        }
        self.net_lost = true;
        self.net_retry_at = Some(Instant::now());
    }

    fn poll_net(&mut self, out: &mut Vec<ShellEvent>) {
        for _ in 0..MAX_UNITS_PER_POLL {
            let Some(n) = self.net.as_mut() else {
                break;
            };
            match n.receiver.try_recv() {
                Some(Ok(Incoming::Frame { route, frame })) if route == NET_ROUTE => {
                    match frame.message::<FromNet>() {
                        Ok(msg) => out.push(ShellEvent::Net(msg)),
                        Err(_) => {
                            self.lose_net();
                            break;
                        }
                    }
                }
                Some(_) => {
                    // End of stream, a broken unit, another route or a blob: start again.
                    self.lose_net();
                    break;
                }
                None => {
                    if !matches!(n.child.try_wait(), Ok(None)) {
                        self.lose_net();
                    }
                    break;
                }
            }
        }
        // Restart a lost network process (design §13.1: within 1 s).
        let due = self.net_retry_at.is_some_and(|t| Instant::now() >= t);
        if self.net.is_none() && self.net_lost && due {
            match self.start_net() {
                Ok(()) => {
                    self.net_lost = false;
                    self.net_restarts = self.net_restarts.saturating_add(1);
                    out.push(ShellEvent::NetRestarted);
                }
                Err(_) => {
                    self.net_retry_at = Some(Instant::now() + NET_RETRY);
                    self.wake_after(NET_RETRY);
                }
            }
        }
    }

    /// Keep one spare renderer process after the first frame (design §13.2), below the cap.
    fn keep_spare(&mut self) {
        if !self.framed || self.procs.len() >= MAX_RENDERER_PROCESSES {
            return;
        }
        if self.spare_retry_at.is_some_and(|t| Instant::now() < t) {
            return;
        }
        if self.procs.keys().any(|p| self.pools.is_spare(*p)) {
            return;
        }
        let started = match self.pools.add_spare() {
            Ok(proc) => {
                let r = self.start_renderer(proc);
                if r.is_err() {
                    self.pools.mark_dead(proc);
                }
                r
            }
            Err(e) => Err(e),
        };
        if started.is_err() {
            self.spare_retry_at = Some(Instant::now() + SPARE_RETRY);
        }
    }
}

impl Runtime for ProcessRuntime {
    fn run(&mut self, effect: ShellEffect) -> Option<ShellEffect> {
        match effect {
            ShellEffect::SpawnRenderer { renderer, .. } => self.open_channel(renderer),
            ShellEffect::ToRenderer(id, msg) => self.send_renderer(id, msg),
            ShellEffect::CloseRenderer(id) => self.close_channel(id),
            ShellEffect::ToNet(msg) => self.send_net(msg),
            other => return Some(other),
        }
        None
    }

    fn poll(&mut self, out: &mut Vec<ShellEvent>) {
        out.append(&mut self.pending);
        let procs: Vec<u32> = self.procs.keys().copied().collect();
        for proc in procs {
            self.poll_renderer(proc, out);
        }
        self.poll_net(out);
        self.keep_spare();
        out.append(&mut self.pending);
    }

    fn set_waker(&mut self, waker: Box<dyn Fn() + Send>) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(waker);
        }
    }
}

impl Drop for ProcessRuntime {
    fn drop(&mut self) {
        for p in self.procs.values_mut() {
            reap(&mut p.child);
        }
        if let Some(n) = self.net.as_mut() {
            reap(&mut n.child);
        }
    }
}
