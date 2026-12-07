//! [`ProcessRuntime`]: renderers and the network service in child processes (phase-3 design
//! §13.1–§13.2).
//!
//! Every renderer process is the browser's own executable started with `--type=renderer`; it
//! gets one pipe (`--channel=`) and the shared section its tiles live in (`--shm=`). The
//! channels (tabs) of one site share a process: [`TilePools`] decides which, and each channel's
//! frames travel on the pipe under its `RendererId` as route. The network service is one
//! process (`--type=net`) on a pipe of its own. Every child is started through
//! `resincore_sandbox::prepare_spawn`.
//!
//! A renderer process that ends, breaks the framing or sends what does not decode is killed;
//! each of its channels is reported with [`ShellEvent::RendererGone`]. A network process that
//! ends is started again at once and [`ShellEvent::NetRestarted`] is reported (the browser
//! fails the requests that were in flight; the next one goes to the new process). After the
//! first frame one spare renderer process is kept ready for the next new site.
//!
//! Large bodies cross the pipe as blobs right before the message that names them
//! (`resincore_ipc::pipe`), and are put back into the channel's memory on arrival, so the
//! browser sees the same [`Bytes::Shared`] regions as in process.
//!
//! The sandbox fails closed (design §14, ARCHITECTURE §5). A child that cannot be started
//! because the executable is missing is a [`ChildFailure::Start`]. A pipe or shared-memory
//! section that cannot be made or handed over (an OS resource that is short for a moment) is
//! tried again, at most [`SETUP_ATTEMPTS`] times; if it still fails, that one child is a
//! [`ChildFailure::Setup`]: its tabs show the crash page and its requests fail, and the next
//! child is tried again. No content runs for it, sandboxed or not. Anything else that keeps a
//! child from running sandboxed (`prepare_spawn`, the confined spawn, or the child's own
//! lockdown, which ends it with `resincore_sandbox::LOCKDOWN_FAILED_EXIT`) is a
//! [`ChildFailure::Sandbox`]. After a sandbox failure no child starts any more: new channels
//! are reported gone at once and listed by [`ProcessRuntime::take_refused_renderers`],
//! requests fail and [`ProcessRuntime::take_net_refused`] says so, so the window can show
//! why instead of content. With [`ProcessRuntime::no_sandbox`] a failed `prepare_spawn` is a
//! warning and the child starts without the spawn-time confinement.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use resincore_ipc::net::{FromNet, NetError, ToNet};
use resincore_ipc::pipe::{Incoming, PipeReader, PipeReceiver, PipeSender, Waker};
use resincore_ipc::renderer::{Bytes, FromRenderer, MAX_SELECTION, ToRenderer};
use resincore_ipc::transport::{Frame, TransportError};
use resincore_ipc::types::{RendererId, ShmId};
use resincore_platform::process::SpawnSandbox;
use resincore_platform::{ChannelPair, ChildProcess, Command, ExitStatus, OsPipe, Stdio};
use resincore_sandbox::Role;

use super::Runtime;
use crate::event::{ShellEffect, ShellEvent};
use crate::lifecycle::{MemoryReport, MemorySampler, MemorySource, RendererProcessMemory};
use crate::memory::{SharedMemory, TilePools};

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
/// How long a child that closed its pipe may take to exit by itself before it is killed (its
/// exit code tells a failed lockdown from a crash).
const EXIT_WAIT: Duration = Duration::from_millis(500);
/// Most extra environment variables given to children ([`ProcessRuntime::child_env`]).
const MAX_CHILD_ENV: usize = 16;
/// How many times a child whose pipe or shared memory could not be set up is tried.
pub const SETUP_ATTEMPTS: usize = 3;
/// Wait before each attempt after the first (the event loop waits too: kept short).
const SETUP_BACKOFF: [Duration; SETUP_ATTEMPTS - 1] =
    [Duration::from_millis(10), Duration::from_millis(40)];

/// Why a child process could not run (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildFailure {
    /// The executable is missing or is not a file: nothing to do with the sandbox. The
    /// browser may run its pages in its own process instead (as `--single-process`).
    Start(String),
    /// The pipe or a shared-memory section could not be made or handed to the child, after
    /// [`SETUP_ATTEMPTS`] tries: nothing to do with the sandbox, and nothing ran. Only the
    /// child that needed it fails (its tabs crash, its requests fail); later children are
    /// started as usual. Never a reason to run content in the browser's process.
    Setup(String),
    /// Anything else: the sandbox could not be applied (`prepare_spawn`, the confined spawn,
    /// or the child's lockdown failed). No web content may run; the runtime starts no more
    /// children.
    Sandbox(String),
}

impl std::fmt::Display for ChildFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChildFailure::Start(why) => write!(f, "cannot start a child process: {why}"),
            ChildFailure::Setup(why) => write!(f, "cannot set up a child process: {why}"),
            ChildFailure::Sandbox(why) => write!(f, "the sandbox could not be applied: {why}"),
        }
    }
}

/// How one attempt to start a child failed.
enum Attempt {
    /// The pipe or a section could not be set up: try again.
    Setup(String),
    /// Anything else: final.
    Failed(ChildFailure),
}

/// `status` as a log shows it (Windows status codes in hex).
fn show_status(status: Option<ExitStatus>) -> String {
    match status {
        Some(ExitStatus::Code(c)) => format!("exit code {c} ({:#x})", c as u32),
        Some(ExitStatus::Signal(s)) => format!("signal {s}"),
        None => "no exit status".to_owned(),
    }
}

/// Whether a child ended because its lockdown failed.
fn lockdown_failed(status: Option<ExitStatus>) -> bool {
    status
        == Some(ExitStatus::Code(i32::from(
            resincore_sandbox::LOCKDOWN_FAILED_EXIT,
        )))
}

/// End a lost child and return how it ended: when it closed its pipe (`closed`), give it
/// [`EXIT_WAIT`] to exit by itself first; then kill it and reap it.
fn end_child(child: &mut ChildProcess, closed: bool) -> Option<ExitStatus> {
    if closed {
        if let Ok(Some(status)) = child.wait_timeout(EXIT_WAIT) {
            return Some(status);
        }
    }
    let _ = child.kill();
    child.wait_timeout(REAP).ok().flatten()
}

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
    /// Extra environment variables of every child.
    child_env: Vec<(OsString, OsString)>,
    /// Setup attempts still to fail on purpose ([`ProcessRuntime::inject_setup_failures`]).
    setup_faults: usize,
    /// The last child that could not run, and why.
    failure: Option<ChildFailure>,
    /// A child could not be sandboxed: no child starts any more (fail closed).
    sandbox_failed: bool,
    /// Channels reported gone because of a sandbox failure, not yet taken.
    refused: Vec<RendererId>,
    /// Requests failed because the network process could not be sandboxed, not yet taken.
    net_refused: bool,
    /// Renderer processes by their number in `pools`.
    procs: BTreeMap<u32, RendererProc>,
    /// The process of each open channel.
    routes: BTreeMap<RendererId, u32>,
    /// The browser's memory of each channel (`attach_memory`): large bodies are taken from
    /// and put into it.
    memories: BTreeMap<RendererId, SharedMemory>,
    net: Option<NetProc>,
    /// The network process died and the next one must be announced with `NetRestarted`.
    net_lost: bool,
    net_retry_at: Option<Instant>,
    net_restarts: u32,
    /// A renderer sent its first frame: a spare process may start.
    framed: bool,
    spare_retry_at: Option<Instant>,
    waker: WakerSlot,
    pending: Vec<ShellEvent>,
    /// When memory is measured next (design §16.3).
    sampler: MemorySampler,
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
            child_env: Vec::new(),
            setup_faults: 0,
            failure: None,
            sandbox_failed: false,
            refused: Vec::new(),
            net_refused: false,
            procs: BTreeMap::new(),
            routes: BTreeMap::new(),
            memories: BTreeMap::new(),
            net: None,
            net_lost: false,
            net_retry_at: None,
            net_restarts: 0,
            framed: false,
            spare_retry_at: None,
            waker: Arc::new(Mutex::new(None)),
            pending: Vec::new(),
            sampler: MemorySampler::default(),
        }
    }

    /// Measure memory with `source` every `interval` (tests: a fake source, a short interval).
    pub fn memory_source(mut self, source: Box<dyn MemorySource>, interval: Duration) -> Self {
        self.sampler = MemorySampler::new(source, interval);
        self
    }

    /// Measure every process now (design §16.3): the browser, the network process, each
    /// renderer process with its channels, and the tile buffers in use, counted once.
    pub fn sample_memory(&mut self) -> MemoryReport {
        let source = self.sampler.source();
        let browser = source.own().unwrap_or(0);
        let network = self.net.as_ref().and_then(|n| source.child(&n.child));
        let renderers = self
            .procs
            .values()
            .map(|p| RendererProcessMemory {
                pid: p.child.id(),
                channels: p.channels.iter().copied().collect(),
                bytes: source.child(&p.child).unwrap_or(0),
            })
            .collect();
        MemoryReport {
            browser,
            network,
            renderers,
            tiles: self.pools.tile_bytes(),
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

    /// Children are started with `--no-sandbox`: a failed lockdown is a warning, not an exit,
    /// and a failed `prepare_spawn` starts the child without its spawn-time confinement
    /// (debugging only).
    pub fn no_sandbox(mut self, yes: bool) -> ProcessRuntime {
        self.no_sandbox = yes;
        self
    }

    /// Every child gets the environment variable `key` = `value` on top of the inherited
    /// environment (tests: `resincore_sandbox::FORCE_FAILURE_ENV`, `SECCOMP_LOG_ENV`). At most
    /// 16; more are ignored.
    pub fn child_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        if self.child_env.len() < MAX_CHILD_ENV {
            self.child_env.push((key.into(), value.into()));
        }
        self
    }

    /// Tests: the next `n` attempts to set up a child's pipe fail as if the system were short of
    /// pipes, so the retry and [`ChildFailure::Setup`] can be seen without starving the OS.
    #[doc(hidden)]
    pub fn inject_setup_failures(mut self, n: usize) -> ProcessRuntime {
        self.setup_faults = n;
        self
    }

    /// The last child that could not run, and why.
    pub fn failure(&self) -> Option<&ChildFailure> {
        self.failure.as_ref()
    }

    /// Whether a child could not be sandboxed; from then on no child starts.
    pub fn sandbox_failed(&self) -> bool {
        self.sandbox_failed
    }

    /// Channels that were reported with [`ShellEvent::RendererGone`] because their renderer
    /// could not be sandboxed, since the last call. The window shows an error page for them
    /// (`Browser::renderer_refused`) instead of the crash page.
    pub fn take_refused_renderers(&mut self) -> Vec<RendererId> {
        std::mem::take(&mut self.refused)
    }

    /// Whether requests failed (or `NetRestarted` was reported without a restart) because the
    /// network process could not be sandboxed, since the last call. The window then fails
    /// the navigations with an error page that says so (`Browser::net_refused`).
    pub fn take_net_refused(&mut self) -> bool {
        std::mem::take(&mut self.net_refused)
    }

    /// Note a child that could not run; a sandbox failure stops every later start.
    fn note_failure(&mut self, failure: ChildFailure) {
        match &failure {
            ChildFailure::Sandbox(why) => {
                if !self.sandbox_failed {
                    eprintln!(
                        "resincore: the sandbox could not be applied ({why}); no child \
                         process starts any more and no page is shown"
                    );
                }
                self.sandbox_failed = true;
            }
            ChildFailure::Setup(why) => eprintln!(
                "resincore: cannot set up a child process ({why}, {SETUP_ATTEMPTS} tries); \
                 the next one is tried again"
            ),
            ChildFailure::Start(_) => {}
        }
        self.failure = Some(failure);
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
            .name("resincore-runtime-timer".into())
            .spawn(move || {
                thread::sleep(delay);
                wake();
            });
    }

    /// Start a child of `role` with a channel pipe and the extra arguments; returns it with
    /// the parent's end of the pipe. A missing executable is a [`ChildFailure::Start`]; a pipe
    /// or section that cannot be set up is tried again, up to [`SETUP_ATTEMPTS`] times, then is
    /// a [`ChildFailure::Setup`]; every other failure counts as the sandbox's (fail closed).
    fn start_child(
        &mut self,
        role: Role,
        shm: Option<&resincore_platform::SharedMemory>,
    ) -> Result<(ChildProcess, PipeSender, PipeReceiver), ChildFailure> {
        let mut last = String::new();
        for attempt in 0..SETUP_ATTEMPTS {
            if let Some(wait) = attempt.checked_sub(1).and_then(|i| SETUP_BACKOFF.get(i)) {
                thread::sleep(*wait);
            }
            match self.try_start_child(role, shm) {
                Ok(started) => return Ok(started),
                Err(Attempt::Setup(why)) => last = why,
                Err(Attempt::Failed(f)) => return Err(f),
            }
        }
        Err(ChildFailure::Setup(last))
    }

    /// One attempt of [`ProcessRuntime::start_child`].
    fn try_start_child(
        &mut self,
        role: Role,
        shm: Option<&resincore_platform::SharedMemory>,
    ) -> Result<(ChildProcess, PipeSender, PipeReceiver), Attempt> {
        let (name, arg) = match role {
            Role::Renderer => ("renderer", "--type=renderer"),
            Role::Network => ("network", "--type=net"),
        };
        if self.sandbox_failed {
            return Err(Attempt::Failed(ChildFailure::Sandbox(format!(
                "{name} process not started after an earlier sandbox failure"
            ))));
        }
        match std::fs::metadata(&self.exe) {
            Ok(m) if m.is_file() => {}
            Ok(_) => {
                return Err(Attempt::Failed(ChildFailure::Start(format!(
                    "{} is not a file",
                    self.exe.display()
                ))));
            }
            Err(e) => {
                return Err(Attempt::Failed(ChildFailure::Start(format!(
                    "{}: {e}",
                    self.exe.display()
                ))));
            }
        }
        let setup = |what: &str, e: io::Error| Attempt::Setup(format!("{name} {what}: {e}"));
        let refuse = |what: &str, e: io::Error| {
            Attempt::Failed(ChildFailure::Sandbox(format!("{name} {what}: {e}")))
        };
        if self.setup_faults > 0 {
            self.setup_faults -= 1;
            return Err(setup("pipe", io::Error::other("injected setup failure")));
        }
        let ChannelPair { parent, child } = ChannelPair::new().map_err(|e| setup("pipe", e))?;
        let mut cmd = Command::new(&self.exe);
        cmd.arg(arg);
        let token = cmd.pass_pipe(child).map_err(|e| setup("pipe", e))?;
        cmd.arg(format!("--channel={token}"));
        if let Some(shm) = shm {
            let token = cmd.pass_shm(shm).map_err(|e| setup("tile section", e))?;
            cmd.arg(format!("--shm={token}"));
        }
        if role == Role::Network {
            if let Some(dir) = &self.profile_dir {
                // The sandbox can open only a directory that exists (Landlock, Seatbelt).
                if let Err(e) = std::fs::create_dir_all(dir) {
                    eprintln!("resincore: network directory {}: {e}", dir.display());
                }
                let mut a = OsString::from("--profile-dir=");
                a.push(dir.as_os_str());
                cmd.arg(a);
                resincore_sandbox::allow_network_dir(&mut cmd, dir);
            }
        }
        if self.no_sandbox {
            cmd.arg("--no-sandbox");
        }
        for (k, v) in &self.child_env {
            cmd.env(k, v);
        }
        cmd.stdio(Stdio::Inherit);
        if let Err(e) = resincore_sandbox::prepare_spawn(&mut cmd, role) {
            if !self.no_sandbox {
                return Err(refuse("prepare_spawn", e));
            }
            eprintln!(
                "resincore: warning: --no-sandbox: the {name} process starts without its \
                 spawn-time sandbox ({e})"
            );
            cmd.sandbox(SpawnSandbox::default());
        }
        let child = ChildProcess::spawn(cmd).map_err(|e| refuse("spawn", e))?;
        // On an error below, dropping `child` kills and reaps it.
        let (sender, receiver) = self.connect(parent).map_err(|e| setup("pipe", e))?;
        Ok((child, sender, receiver))
    }

    fn connect(&self, parent: OsPipe) -> io::Result<(PipeSender, PipeReceiver)> {
        let max_blob = MAX_SELECTION;
        let reader = PipeReader::new(parent.try_clone()?, max_blob);
        let receiver = PipeReceiver::spawn(reader, Some(self.pipe_waker()))?;
        let sender = PipeSender::spawn(parent)?;
        Ok((sender, receiver))
    }

    /// Start the renderer process `proc` of the pools; a failure is noted.
    fn start_renderer(&mut self, proc: u32) -> Result<(), ChildFailure> {
        let started = match self.pools.section(proc) {
            Ok(section) => self.start_child(Role::Renderer, Some(&section)),
            Err(e) => Err(ChildFailure::Setup(format!("renderer tile section: {e}"))),
        };
        let (child, sender, receiver) = match started {
            Ok(c) => c,
            Err(f) => {
                self.note_failure(f.clone());
                return Err(f);
            }
        };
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

    /// Start the network process; a failure is noted.
    fn start_net(&mut self) -> Result<(), ChildFailure> {
        let (child, sender, receiver) = match self.start_child(Role::Network, None) {
            Ok(c) => c,
            Err(f) => {
                self.note_failure(f.clone());
                return Err(f);
            }
        };
        self.net = Some(NetProc {
            child,
            sender,
            receiver,
        });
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
                self.routes.remove(&id);
                self.memories.remove(&id);
                if self.sandbox_failed {
                    self.refused.push(id);
                }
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

    /// Renderer process `proc` died (`closed`: it closed its pipe) or broke the contract: end
    /// it and report its channels. A failed lockdown is a sandbox failure.
    fn renderer_process_lost(&mut self, proc: u32, closed: bool) {
        let Some(mut p) = self.procs.remove(&proc) else {
            return;
        };
        let pid = p.child.id();
        let status = end_child(&mut p.child, closed);
        self.pools.mark_dead(proc);
        eprintln!(
            "resincore: renderer process {pid} ended ({})",
            show_status(status)
        );
        let refused = lockdown_failed(status);
        if refused {
            self.note_failure(ChildFailure::Sandbox(format!(
                "renderer process {pid}: lockdown failed"
            )));
        }
        for id in p.channels {
            self.routes.remove(&id);
            self.memories.remove(&id);
            if refused {
                self.refused.push(id);
            }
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
        if let Err(e) = sent {
            // Closed (it died) or a full queue (it stopped reading): either way it is lost.
            self.renderer_process_lost(proc, e == TransportError::Closed);
        }
    }

    fn send_net(&mut self, msg: ToNet) {
        if self.net.is_none() && self.start_net().is_err() && !self.sandbox_failed {
            self.net_retry_at = Some(Instant::now() + NET_RETRY);
        }
        let result = match (&self.net, Frame::from_message(&msg)) {
            (Some(n), Ok(frame)) => Some(n.sender.send(NET_ROUTE, &frame)),
            _ => None,
        };
        if result == Some(Err(TransportError::Closed)) {
            // It is gone: find out now whether its lockdown failed.
            self.lose_net(true);
        }
        if result != Some(Ok(())) {
            if let ToNet::Fetch { req, .. } = msg {
                let error = if self.sandbox_failed && self.net.is_none() {
                    self.net_refused = true;
                    NetError::Blocked
                } else {
                    NetError::Connect
                };
                self.pending
                    .push(ShellEvent::Net(FromNet::Failed { req, error }));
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
                        self.renderer_process_lost(proc, true);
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
                        return self.renderer_process_lost(proc, false);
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
                Err(e) => {
                    return self.renderer_process_lost(proc, e == TransportError::Closed);
                }
            }
        }
    }

    /// The network process ended (`closed`: it closed its pipe) or broke the contract: end
    /// it. It is started again, unless a child could not be sandboxed (its own lockdown, say):
    /// then the requests in flight fail through `NetRestarted` and nothing restarts.
    fn lose_net(&mut self, closed: bool) {
        let Some(mut n) = self.net.take() else {
            return;
        };
        let pid = n.child.id();
        let status = end_child(&mut n.child, closed);
        eprintln!(
            "resincore: network process {pid} ended ({})",
            show_status(status)
        );
        if lockdown_failed(status) {
            self.note_failure(ChildFailure::Sandbox(format!(
                "network process {pid}: lockdown failed"
            )));
        }
        if self.sandbox_failed {
            self.net_refused = true;
            self.net_lost = false;
            self.net_retry_at = None;
            self.pending.push(ShellEvent::NetRestarted);
            return;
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
                            self.lose_net(false);
                            break;
                        }
                    }
                }
                Some(other) => {
                    // End of stream, a broken unit, another route or a blob: start again.
                    self.lose_net(matches!(other, Err(TransportError::Closed)));
                    break;
                }
                None => {
                    if !matches!(n.child.try_wait(), Ok(None)) {
                        self.lose_net(true);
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
                Err(ChildFailure::Sandbox(_)) => {
                    // Not again (fail closed): the requests in flight fail.
                    self.net_lost = false;
                    self.net_retry_at = None;
                    self.net_refused = true;
                    out.push(ShellEvent::NetRestarted);
                }
                Err(ChildFailure::Setup(_)) => {
                    // Tried already (bounded): the requests in flight fail, and the next
                    // request starts it again.
                    self.net_lost = false;
                    self.net_retry_at = None;
                    out.push(ShellEvent::NetRestarted);
                }
                Err(ChildFailure::Start(_)) => {
                    self.net_retry_at = Some(Instant::now() + NET_RETRY);
                    self.wake_after(NET_RETRY);
                }
            }
        }
    }

    /// Keep one spare renderer process after the first frame (design §13.2), below the cap
    /// ([`TilePools::process_cap`], design §16.5).
    fn keep_spare(&mut self) {
        if !self.framed || self.sandbox_failed || self.procs.len() >= self.pools.process_cap() {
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
            Err(e) => Err(ChildFailure::Setup(format!("spare renderer: {e}"))),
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
        if self.sampler.due(Instant::now()) {
            out.push(ShellEvent::Memory(self.sample_memory()));
        }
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
