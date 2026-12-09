//! Child-process roles (phase-3 design §13.2): `resincore --type=renderer ...` and
//! `resincore --type=net ...`. Dispatched at the top of `main`, before the window, the
//! profile or the updater are touched. The browser starts them through
//! `resincore_browser::ProcessRuntime`.
//!
//! - `--type=renderer --channel=<token> --shm=<token> [--no-sandbox]`: opens the pipe and the
//!   tile section, answers the first `Hello` (the build id must match: otherwise exit
//!   [`EXIT_BUILD_MISMATCH`]), locks itself down (a failed lockdown exits [`EXIT_SANDBOX`]
//!   before any web content is read, unless `--no-sandbox` was given: then a warning), then
//!   runs one `RendererHost` per channel of the pipe (the browser's tabs of this site).
//! - `--type=net --channel=<token> [--profile-dir=<dir>] [--no-sandbox]`: runs `NetService`
//!   behind the `resincore_ipc::net` messages. With `--profile-dir`, cookies and HSTS entries are
//!   kept in that directory's `resincore-store` tables and the HTTP cache in its `http-cache`
//!   folder (provisional, wave B: the directory is the profile's network directory the
//!   browser chooses); without it, everything stays in memory.
//! - `--type=renderer --sandbox-selftest` / `--type=net --sandbox-selftest`: runs
//!   `resincore_sandbox::selftest` and prints `level: Full` | `level: Reduced(<what>)` |
//!   `level: None`, then one `probe <name>: blocked` | `probe <name>: OPEN` line per probe;
//!   exits 0 if every probe was blocked, 1 otherwise.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use resincore_browser::{ChildMemory, ChildTiles, watch_section};
use resincore_ipc::codec::BoundedString;
use resincore_ipc::handshake::{HandshakeError, renderer_handshake};
use resincore_ipc::net::{FromNet, NetError, ToNet};
use resincore_ipc::pipe::{Incoming, MAX_BLOB_LEN, PipeReader, PipeWriter};
use resincore_ipc::renderer::{Bytes, FromRenderer, SandboxReport, ToRenderer};
use resincore_ipc::transport::{Channel, Frame, Transport, TransportError};
use resincore_ipc::types::{BuildId, ShmId};
use resincore_platform::{OsPipe, SharedMemory};
use resincore_render::host::RendererHost;
use resincore_sandbox::{Role, SandboxLevel};

use crate::dump::EXIT_USAGE;

/// A lockdown failed (and `--no-sandbox` was not given): no web content was read. The browser
/// tells a sandbox failure from a crash by this code.
pub(crate) const EXIT_SANDBOX: u8 = resincore_sandbox::LOCKDOWN_FAILED_EXIT;
/// The browser runs a different build.
pub(crate) const EXIT_BUILD_MISMATCH: u8 = 41;
/// The pipe or the tile section could not be opened, or the browser broke the protocol.
pub(crate) const EXIT_CHILD_SETUP: u8 = 42;
/// Most channels (tabs of one site) one renderer process hosts.
const MAX_HOSTS: usize = 512;
/// Most commands waiting for the network process's main loop.
const MAX_NET_QUEUE: usize = 1024;
/// Route of the network channel (see `ProcessRuntime`).
const NET_ROUTE: u32 = 0;

/// Options of a child role.
#[derive(Default, Debug)]
struct Options {
    channel: Option<String>,
    shm: Option<String>,
    profile_dir: Option<PathBuf>,
    no_sandbox: bool,
    selftest: bool,
}

fn parse(args: &[OsString]) -> Result<Options, String> {
    let mut o = Options::default();
    for a in args {
        let Some(s) = a.to_str() else {
            return Err("an argument is not UTF-8".into());
        };
        if let Some(v) = s.strip_prefix("--channel=") {
            o.channel = Some(v.to_owned());
        } else if let Some(v) = s.strip_prefix("--shm=") {
            o.shm = Some(v.to_owned());
        } else if let Some(v) = s.strip_prefix("--profile-dir=") {
            o.profile_dir = Some(PathBuf::from(v));
        } else if s == "--no-sandbox" {
            o.no_sandbox = true;
        } else if s == "--sandbox-selftest" {
            o.selftest = true;
        } else {
            return Err(format!("unknown argument {s:?}"));
        }
    }
    Ok(o)
}

/// Run the child role named by a `--type=` first argument; `None` when this is the browser.
pub(crate) fn dispatch() -> Option<ExitCode> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let first = args.first()?.to_str()?;
    let role = first.strip_prefix("--type=")?;
    let role = match role {
        "renderer" => Role::Renderer,
        "net" => Role::Network,
        other => {
            eprintln!("resincore: unknown child role {other:?}");
            return Some(ExitCode::from(EXIT_USAGE));
        }
    };
    let opts = match parse(&args[1..]) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("resincore: {e}");
            return Some(ExitCode::from(EXIT_USAGE));
        }
    };
    if opts.selftest {
        return Some(selftest(role, opts.channel.as_deref()));
    }
    Some(match role {
        Role::Renderer => renderer(&opts),
        Role::Network => net(&opts),
    })
}

/// The build id: SHA-256 of this executable (the browser computes the same for itself).
pub(crate) fn build_id() -> std::io::Result<BuildId> {
    build_id_of(&std::env::current_exe()?)
}

/// The build id of the executable at `exe`: its SHA-256.
pub(crate) fn build_id_of(exe: &std::path::Path) -> std::io::Result<BuildId> {
    let bytes = std::fs::read(exe)?;
    let hex = resincore_update::manifest::sha256_hex(&bytes);
    let mut id = [0u8; 32];
    for (i, b) in id.iter_mut().enumerate() {
        let pair = hex.get(i * 2..i * 2 + 2).unwrap_or("00");
        *b = u8::from_str_radix(pair, 16).unwrap_or(0);
    }
    Ok(BuildId(id))
}

/// `--sandbox-selftest`: the targets come from the parent (`resincore_sandbox::ProbeTargets`
/// through the environment; inside an AppContainer the self-test cannot pick its own). The
/// report goes to the `--channel=` pipe when one is given (a sandboxed child on Windows has no
/// console to print to), else to stdout; `log: ` lines say what each step did.
fn selftest(role: Role, channel: Option<&str>) -> ExitCode {
    let pipe = match channel.map(OsPipe::from_arg) {
        Some(Ok(p)) => Some(p),
        Some(Err(e)) => return setup_error("channel", e),
        None => None,
    };
    let mut lines: Vec<String> = Vec::new();
    let targets = resincore_sandbox::ProbeTargets::from_env();
    let report = resincore_sandbox::selftest_with(role, &targets, &mut |s| {
        if lines.len() < 256 {
            lines.push(format!("log: {s}"));
        }
    });
    let level = match report.level {
        SandboxLevel::Full => "Full".to_owned(),
        SandboxLevel::Reduced(what) => format!("Reduced({what})"),
        SandboxLevel::None => "None".to_owned(),
    };
    lines.push(format!("level: {level}"));
    for p in &report.probes {
        let state = if p.blocked { "blocked" } else { "OPEN" };
        lines.push(format!("probe {}: {state}", p.name));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    match &pipe {
        Some(p) => {
            let _ = p.write_all(text.as_bytes());
        }
        None => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(text.as_bytes());
            let _ = out.flush();
        }
    }
    if report.probes.iter().all(|p| p.blocked) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn setup_error(what: &str, e: impl std::fmt::Display) -> ExitCode {
    eprintln!("resincore: child setup: {what}: {e}");
    ExitCode::from(EXIT_CHILD_SETUP)
}

/// Lock down for `role` and return the level reached; `Err` with the exit code if the
/// process must stop.
fn lock_down(role: Role, no_sandbox: bool) -> Result<SandboxLevel, ExitCode> {
    match resincore_sandbox::lockdown(role) {
        Ok(level) => Ok(level),
        Err(e) if no_sandbox => {
            eprintln!("resincore: warning: running without a sandbox ({e})");
            Ok(SandboxLevel::None)
        }
        Err(e) => {
            eprintln!("resincore: {e}");
            Err(ExitCode::from(EXIT_SANDBOX))
        }
    }
}

/// The IPC form of a sandbox level (for the browser's `resincore://sandbox`).
fn sandbox_report(level: SandboxLevel) -> SandboxReport {
    match level {
        SandboxLevel::Full => SandboxReport::Full,
        SandboxLevel::Reduced(what) => SandboxReport::Reduced(BoundedString::truncated(what)),
        SandboxLevel::None => SandboxReport::None,
    }
}

/// A transport for the handshake: the first frame was read already; answers go out on the
/// first channel's route.
struct FirstFrame<'a> {
    first: Option<Frame>,
    writer: &'a mut PipeWriter,
    route: u32,
}

impl Transport for FirstFrame<'_> {
    fn send(&mut self, frame: &Frame) -> Result<(), TransportError> {
        self.writer.send(self.route, frame)
    }

    fn recv(&mut self) -> Result<Frame, TransportError> {
        self.first.take().ok_or(TransportError::Closed)
    }

    fn try_recv(&mut self) -> Result<Option<Frame>, TransportError> {
        Ok(self.first.take())
    }
}

fn renderer(opts: &Options) -> ExitCode {
    // The browser's time zone, before the lockdown (renderers never read the OS's).
    crate::timezone::init(true);
    let (Some(channel), Some(shm)) = (opts.channel.as_deref(), opts.shm.as_deref()) else {
        eprintln!("resincore: --type=renderer needs --channel= and --shm=");
        return ExitCode::from(EXIT_USAGE);
    };
    let pipe = match OsPipe::from_arg(channel) {
        Ok(p) => p,
        Err(e) => return setup_error("channel", e),
    };
    let section = match SharedMemory::from_arg(shm) {
        Ok(s) => s,
        Err(e) => return setup_error("tile section", e),
    };
    let tiles = match section.map().and_then(ChildTiles::new) {
        Ok(t) => t,
        Err(e) => return setup_error("tile section", e),
    };
    // Before the sandbox: the browser's "stop script" reaches a hung renderer through the
    // section, not the pipe (phase-4 design §10.4).
    if let Err(e) = section.map().and_then(|v| watch_section(v, tiles.watch())) {
        return setup_error("script watch", e);
    }
    let build = match build_id() {
        Ok(b) => b,
        Err(e) => return setup_error("build id", e),
    };
    let mut reader = match pipe.try_clone() {
        Ok(p) => PipeReader::new(p, MAX_BLOB_LEN),
        Err(e) => return setup_error("channel", e),
    };
    let mut writer = PipeWriter::new(pipe);

    // The first unit is the first channel's `Hello`.
    let (route, first) = match reader.read() {
        Ok(Incoming::Frame { route, frame }) => (route, frame),
        Ok(Incoming::Blob { .. }) => return setup_error("handshake", "a blob before Hello"),
        Err(TransportError::Closed) => return ExitCode::SUCCESS,
        Err(e) => return setup_error("handshake", e),
    };
    let mut channel = Channel::new(FirstFrame {
        first: Some(first),
        writer: &mut writer,
        route,
    });
    match renderer_handshake(&mut channel, build) {
        Ok(_) => {}
        Err(HandshakeError::BuildMismatch) => {
            eprintln!("resincore: the browser runs another build; renderer exits");
            return ExitCode::from(EXIT_BUILD_MISMATCH);
        }
        Err(e) => return setup_error("handshake", e),
    }
    drop(channel);
    // Before the first byte of web content (design §14).
    let level = match lock_down(Role::Renderer, opts.no_sandbox) {
        Ok(level) => level,
        Err(code) => return code,
    };
    // The level this process reached, for `resincore://sandbox` (later channels of this process
    // share it: the browser keys it by site).
    let status = FromRenderer::SandboxStatus(sandbox_report(level));
    if writer.send_message(route, &status).is_err() {
        return ExitCode::SUCCESS;
    }

    let mut hosts: BTreeMap<u32, (RendererHost, ChildMemory)> = BTreeMap::new();
    hosts.insert(
        route,
        (RendererHost::new(build), ChildMemory::new(tiles.clone())),
    );
    loop {
        let (route, frame) = match reader.read() {
            Ok(Incoming::Frame { route, frame }) => (route, frame),
            Ok(Incoming::Blob { route, shm, bytes }) => {
                if let Some((_, mem)) = hosts.get(&route) {
                    mem.add_blob(ShmId(shm), bytes);
                }
                continue;
            }
            // The browser closed the pipe: it is gone or done with this process.
            Err(TransportError::Closed) => return ExitCode::SUCCESS,
            Err(e) => return setup_error("channel", e),
        };
        let msg = match frame.message::<ToRenderer>() {
            Ok(m) => m,
            Err(e) => return setup_error("message from the browser", e),
        };
        match msg {
            ToRenderer::Hello { build: theirs, .. } if !hosts.contains_key(&route) => {
                // A new channel (another tab of this site).
                if writer
                    .send_message(route, &FromRenderer::Ready { build })
                    .is_err()
                {
                    return ExitCode::SUCCESS;
                }
                if theirs != build {
                    eprintln!("resincore: the browser runs another build; renderer exits");
                    return ExitCode::from(EXIT_BUILD_MISMATCH);
                }
                if hosts.len() >= MAX_HOSTS {
                    return setup_error("channels", "too many channels in one process");
                }
                hosts.insert(
                    route,
                    (RendererHost::new(build), ChildMemory::new(tiles.clone())),
                );
            }
            ToRenderer::Shutdown => {
                hosts.remove(&route);
            }
            msg => {
                let Some((host, mem)) = hosts.get_mut(&route) else {
                    continue;
                };
                for reply in host.handle(msg, &*mem) {
                    let mut sent = Ok(());
                    if let FromRenderer::SelectionText(Bytes::Shared { shm, .. }) = &reply {
                        if let Some(bytes) = mem.take_outgoing(*shm) {
                            sent = writer.send_blob(route, shm.0, &bytes);
                        }
                    }
                    if sent.is_ok() {
                        sent = writer.send_message(route, &reply);
                    }
                    match sent {
                        Ok(()) => {}
                        Err(TransportError::Closed) => return ExitCode::SUCCESS,
                        // A reply that does not encode is dropped; the browser times it out.
                        Err(TransportError::BadFrame) => {}
                        Err(e) => return setup_error("channel", e),
                    }
                }
            }
        }
    }
}

/// `NetStore` over the `resincore-store` cookie and HSTS tables of a directory.
struct DiskStore {
    cookies: resincore_store::cookies::CookieStore,
    hsts: resincore_store::hsts::HstsStore,
}

fn secs_to_ms(s: u64) -> i64 {
    i64::try_from(s)
        .unwrap_or(i64::MAX / 1000)
        .saturating_mul(1000)
}

fn ms_to_secs(ms: i64) -> u64 {
    u64::try_from(ms.max(0) / 1000).unwrap_or(0)
}

fn cookie_to_store(c: &resincore_net::StoredCookie) -> resincore_store::cookies::StoredCookie {
    use resincore_net::cookie::SameSite as N;
    use resincore_store::cookies::SameSite as S;
    resincore_store::cookies::StoredCookie {
        partition: c.partition.clone().unwrap_or_default(),
        name: c.name.clone(),
        value: c.value.clone(),
        domain: c.domain.clone(),
        path: c.path.clone(),
        host_only: c.host_only,
        secure: c.secure,
        http_only: c.http_only,
        same_site: match c.same_site {
            N::None => S::None,
            N::Lax => S::Lax,
            N::Strict => S::Strict,
            N::Default => S::Unspecified,
        },
        creation_ms: secs_to_ms(c.creation),
        last_access_ms: secs_to_ms(c.last_access),
        expires_ms: c.expires.map(secs_to_ms),
    }
}

fn cookie_from_store(c: resincore_store::cookies::StoredCookie) -> resincore_net::StoredCookie {
    use resincore_net::cookie::SameSite as N;
    use resincore_store::cookies::SameSite as S;
    resincore_net::StoredCookie {
        name: c.name,
        value: c.value,
        domain: c.domain,
        host_only: c.host_only,
        path: c.path,
        secure: c.secure,
        http_only: c.http_only,
        same_site: match c.same_site {
            S::None => N::None,
            S::Lax => N::Lax,
            S::Strict => N::Strict,
            S::Unspecified => N::Default,
        },
        partition: (!c.partition.is_empty()).then_some(c.partition),
        creation: ms_to_secs(c.creation_ms),
        last_access: ms_to_secs(c.last_access_ms),
        expires: c.expires_ms.map(ms_to_secs),
    }
}

impl resincore_net::NetStore for DiskStore {
    fn load_cookies(&mut self) -> Vec<resincore_net::StoredCookie> {
        self.cookies
            .load_all()
            .into_iter()
            .map(cookie_from_store)
            .collect()
    }

    fn save_cookie_changes(&mut self, changes: &[resincore_net::CookieChange]) {
        use resincore_net::CookieChange as N;
        use resincore_store::cookies::{CookieChange as S, CookieKey};
        let changes: Vec<S> = changes
            .iter()
            .map(|c| match c {
                N::Upsert(c) => S::Upsert(cookie_to_store(c)),
                N::Remove(k) => S::Remove(CookieKey {
                    partition: k.partition.clone().unwrap_or_default(),
                    domain: k.domain.clone(),
                    path: k.path.clone(),
                    name: k.name.clone(),
                }),
            })
            .collect();
        // A failed write loses the change; the jar in memory is still right.
        let _ = self.cookies.apply(&changes);
    }

    fn load_hsts(&mut self) -> Vec<resincore_net::HstsEntry> {
        self.hsts
            .load(resincore_store::now_ms())
            .into_iter()
            .map(|e| resincore_net::HstsEntry {
                host: e.host,
                include_subdomains: e.include_subdomains,
                created: ms_to_secs(e.created_ms),
                expires: ms_to_secs(e.expires_ms),
            })
            .collect()
    }

    fn save_hsts(&mut self, entry: &resincore_net::HstsEntry) {
        let e = resincore_store::hsts::HstsEntry {
            host: entry.host.clone(),
            include_subdomains: entry.include_subdomains,
            expires_ms: secs_to_ms(entry.expires),
            created_ms: secs_to_ms(entry.created),
        };
        let _ = self.hsts.save(&e);
    }
}

fn open_store(dir: &std::path::Path) -> Result<DiskStore, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let profile =
        resincore_store::profile::Profile::new(dir, resincore_store::LogOptions::default());
    let (cookies, _) = profile.cookies().map_err(|e| e.to_string())?;
    let (hsts, _) = profile.hsts().map_err(|e| e.to_string())?;
    Ok(DiskStore { cookies, hsts })
}

/// What the pipe reader thread hands the network loop.
enum NetCommand {
    Message(ToNet),
    /// The browser closed the pipe or broke the protocol.
    Stop,
}

fn net(opts: &Options) -> ExitCode {
    let Some(channel) = opts.channel.as_deref() else {
        eprintln!("resincore: --type=net needs --channel=");
        return ExitCode::from(EXIT_USAGE);
    };
    let pipe = match OsPipe::from_arg(channel) {
        Ok(p) => p,
        Err(e) => return setup_error("channel", e),
    };
    let (store, cache): (Box<dyn resincore_net::NetStore>, Option<PathBuf>) =
        match &opts.profile_dir {
            Some(dir) => match open_store(dir) {
                Ok(s) => (Box::new(s), Some(dir.join("http-cache"))),
                Err(e) => {
                    // The profile is locked or broken: run on, keeping nothing.
                    eprintln!("resincore: network store in {}: {e}", dir.display());
                    (Box::new(resincore_net::MemoryStore::new()), None)
                }
            },
            None => (Box::new(resincore_net::MemoryStore::new()), None),
        };
    let level = match lock_down(Role::Network, opts.no_sandbox) {
        Ok(level) => level,
        Err(code) => return code,
    };
    let svc = resincore_net::NetService::new(resincore_net::NetConfig::default(), store, cache);
    let mut reader = match pipe.try_clone() {
        Ok(p) => PipeReader::new(p, 0),
        Err(e) => return setup_error("channel", e),
    };
    let mut writer = PipeWriter::new(pipe);
    // The level this process reached, for `resincore://sandbox`: the first message it sends.
    let status = FromNet::SandboxStatus(sandbox_report(level));
    if writer.send_message(NET_ROUTE, &status).is_err() {
        return ExitCode::SUCCESS;
    }
    let (tx, rx) = mpsc::sync_channel::<NetCommand>(MAX_NET_QUEUE);
    let spawned = std::thread::Builder::new()
        .name("resincore-net-read".into())
        .spawn(move || {
            loop {
                let cmd = match reader.read() {
                    Ok(Incoming::Frame { route, frame }) if route == NET_ROUTE => {
                        match frame.message::<ToNet>() {
                            Ok(m) => NetCommand::Message(m),
                            Err(_) => NetCommand::Stop,
                        }
                    }
                    _ => NetCommand::Stop,
                };
                let stop = matches!(cmd, NetCommand::Stop);
                if tx.send(cmd).is_err() || stop {
                    break;
                }
            }
        });
    if let Err(e) = spawned {
        return setup_error("reader thread", e);
    }
    // Requests started and not finished: while any is, the loop looks at the service's
    // events often.
    let mut in_flight: usize = 0;
    loop {
        let wait = if in_flight > 0 {
            Duration::from_millis(1)
        } else {
            Duration::from_millis(50)
        };
        match rx.recv_timeout(wait) {
            Ok(NetCommand::Message(msg)) => {
                let fetch = match &msg {
                    ToNet::Fetch { req, .. } => Some(*req),
                    _ => None,
                };
                match (svc.handle(msg), fetch) {
                    (Ok(()), Some(_)) => in_flight += 1,
                    (Err(_), Some(req)) => {
                        let failed = FromNet::Failed {
                            req,
                            error: NetError::Blocked,
                        };
                        if writer.send_message(NET_ROUTE, &failed).is_err() {
                            return ExitCode::SUCCESS;
                        }
                    }
                    _ => {}
                }
            }
            Ok(NetCommand::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return ExitCode::SUCCESS;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        while let Ok(ev) = svc.events().try_recv() {
            if matches!(ev, FromNet::Failed { .. } | FromNet::BodyEnd { .. }) {
                in_flight = in_flight.saturating_sub(1);
            }
            match writer.send_message(NET_ROUTE, &ev) {
                Ok(()) | Err(TransportError::BadFrame) => {}
                Err(_) => return ExitCode::SUCCESS,
            }
        }
    }
}
