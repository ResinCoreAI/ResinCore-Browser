//! Renderers and the network service in real child processes (phase-3 design §13, §20.7 MP):
//! the built `resincore` binary is started with `--type=renderer` / `--type=net` by
//! `ProcessRuntime`, pages come from a loopback server in this file, and every child is
//! killed and reaped when the runtime is dropped (also when an assertion fails).
//!
//! The `sandboxed_*` tests run the same with the real sandbox (design §14, WP-SI): no
//! `--no-sandbox`, so a child whose lockdown fails exits instead of serving pages. On Linux
//! they ask for `resincore_sandbox::SECCOMP_LOG_ENV`, so every system call the filter denies is
//! named on stderr (the CI log) while it still fails as it would without the variable.

use std::io::{Read as _, Write as _};
use std::net::{Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use resincore_browser::{
    Browser, CHROME_H, Command, FakeEnvironment, ProcessRuntime, Profile, Runtime, ShellEffect,
    ShellEvent, Size, TabContent, TabInfo, TilePools,
};
use resincore_gfx::Canvas;
use resincore_ipc::net::FromNet;
use resincore_ipc::types::BuildId;

/// The tests start many processes; one at a time keeps them independent of each other.
static SERIAL: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(30);

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// The build id the child computes for itself: SHA-256 of the executable.
fn real_build() -> BuildId {
    let bytes = std::fs::read(env!("CARGO_BIN_EXE_resincore")).expect("read the binary");
    let hex = resincore_update::manifest::sha256_hex(&bytes);
    let mut id = [0u8; 32];
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).expect("hex");
    }
    BuildId(id)
}

/// A loopback HTTP/1.1 server: `/<rrggbb>` is a page with that background colour, and
/// `/<rrggbb>?cache` the same page allowed into the HTTP cache for 10 minutes. A TLS
/// ClientHello (the HTTPS-first attempt) gets bytes that are not TLS, so the network service
/// falls back to `http:` at once.
fn serve() -> u16 {
    let v4 = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = v4.local_addr().expect("addr").port();
    // `localhost` may resolve to ::1 first; answer there too when the OS has it.
    if let Ok(v6) = TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port))) {
        thread::spawn(move || accept(v6));
    }
    thread::spawn(move || accept(v4));
    port
}

fn accept(l: TcpListener) {
    for s in l.incoming().flatten() {
        thread::spawn(move || answer(s));
    }
}

fn answer(mut s: TcpStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        head.extend_from_slice(&buf[..n]);
        if head.first() == Some(&0x16) {
            let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
            return;
        }
        if head.windows(4).any(|w| w == b"\r\n\r\n") || head.len() > 16 * 1024 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&head);
    let path = text.split_whitespace().nth(1).unwrap_or("/");
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let colour = path.trim_start_matches('/');
    let cache = if query == "cache" {
        "Cache-Control: max-age=600\r\n"
    } else {
        ""
    };
    let body = format!(
        "<!doctype html><title>{colour}</title>\
         <body style='margin:0;background:#{colour}'><div style='height:100px'></div></body>"
    );
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         {cache}Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.write_all(reply.as_bytes());
}

/// A browser on a `ProcessRuntime`. Dropping it drops the runtime, which kills and reaps
/// every child.
struct Session {
    browser: Browser,
    rt: ProcessRuntime,
    last_response: Option<Instant>,
}

impl Session {
    /// Children with `--no-sandbox`: a failed lockdown is a warning (the sandboxed runs are the
    /// `sandboxed_*` tests).
    fn new(build: BuildId) -> Session {
        Session::with(build, |rt| rt.no_sandbox(true))
    }

    /// Children with the real sandbox (a failed lockdown ends them), the network process
    /// keeping its data in `network_dir` if given.
    fn sandboxed(build: BuildId, network_dir: Option<&Path>) -> Session {
        Session::with(build, |rt| {
            let rt = rt.child_env(resincore_sandbox::SECCOMP_LOG_ENV, "1");
            match network_dir {
                Some(dir) => rt.profile_dir(dir),
                None => rt,
            }
        })
    }

    fn with(build: BuildId, configure: impl FnOnce(ProcessRuntime) -> ProcessRuntime) -> Session {
        let pools = TilePools::new();
        let mut browser = Browser::new(
            Profile::ephemeral(),
            &FakeEnvironment {
                build,
                now: Default::default(),
            },
        );
        browser.use_process_tiles(pools.clone());
        let rt = configure(ProcessRuntime::new(env!("CARGO_BIN_EXE_resincore"), pools));
        let mut s = Session {
            browser,
            rt,
            last_response: None,
        };
        s.event(ShellEvent::Resize(Size::new(400, 300)));
        s
    }

    fn event(&mut self, ev: ShellEvent) {
        if let ShellEvent::Net(FromNet::Response { .. }) = &ev {
            self.last_response = Some(Instant::now());
        }
        for fx in self.browser.handle(ev) {
            // As the window driver does: the channel's memory goes first.
            if let ShellEffect::SpawnRenderer { renderer, .. } = &fx {
                if let Some(m) = self.browser.renderer_memory(*renderer) {
                    self.rt.attach_memory(*renderer, m);
                }
            }
            // Window effects (redraw, title, cursor) have nothing to do here.
            let _: Option<ShellEffect> = self.rt.run(fx);
        }
    }

    /// Run the event loop until `done` holds; `false` after `limit`.
    fn pump_until(&mut self, limit: Duration, mut done: impl FnMut(&mut Session) -> bool) -> bool {
        let end = Instant::now() + limit;
        loop {
            let mut events = Vec::new();
            self.rt.poll(&mut events);
            let idle = events.is_empty();
            for ev in events {
                self.event(ev);
            }
            if done(self) {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
            if idle {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    fn tabs(&self) -> Vec<TabInfo> {
        self.browser.tabs()
    }

    fn committed(&self, i: usize, url: &str) -> bool {
        self.tabs()
            .get(i)
            .is_some_and(|t| t.url == url && !t.loading && t.content == TabContent::Page)
    }

    fn open(&mut self, i: usize, url: &str) {
        let cmd = if i < self.tabs().len() {
            Command::Navigate(url.to_owned())
        } else {
            Command::OpenInNewTab(url.to_owned())
        };
        self.event(ShellEvent::Command(cmd));
        let ok = self.pump_until(WAIT, |s| s.committed(i, url));
        assert!(ok, "tab {i} did not commit {url}: {:?}", self.tabs().get(i));
    }

    /// Pixel of the composited window inside the page area.
    fn page_pixel(&mut self) -> Option<u32> {
        let s = self.browser.size();
        let mut c = Canvas::new(s.width, s.height).ok()?;
        self.browser.composite(
            &mut c,
            resincore_render::PxRect::new(0, 0, s.width, s.height),
        );
        c.pixel(20, CHROME_H + 20)
    }

    fn pid(&self, i: usize) -> u32 {
        let r = self.tabs()[i].renderer.expect("renderer");
        self.rt.renderer_pid(r).expect("renderer process")
    }
}

fn report(line: &str) {
    // Straight to the test's stderr, so it shows in the CI log even when the test passes.
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Whether process `pid` runs (a zombie does not), by OS means: `tasklist` on Windows, `ps`
/// elsewhere.
#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    let out = std::process::Command::new("tasklist")
        .args(["/FI", filter.as_str(), "/NH", "/FO", "CSV"])
        .output()
        .expect("run tasklist");
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

/// Whether process `pid` runs (a zombie does not), by OS means: `tasklist` on Windows, `ps`
/// elsewhere.
#[cfg(not(windows))]
fn pid_alive(pid: u32) -> bool {
    let pid = pid.to_string();
    let out = std::process::Command::new("ps")
        .args(["-p", pid.as_str(), "-o", "stat="])
        .output()
        .expect("run ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    out.status.success() && !stat.is_empty() && !stat.starts_with('Z')
}

/// A fresh directory under the temp directory (never the user's profile), removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "resincore-mp-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temporary directory");
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether `dir` holds a cached body (`<id>.body`, written by the network process).
fn has_cached_body(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().ends_with(".body"))
    })
}

#[test]
fn sites_get_processes_crashes_stay_in_their_tab_and_the_network_restarts() {
    let _serial = serial();
    sites_crashes_and_restarts(Session::new(real_build()), "mp");
}

/// The same with the real sandbox: lockdown succeeds in every child (or they exit), and the
/// crash and restart paths work for sandboxed children.
#[test]
fn sandboxed_sites_get_processes_crashes_stay_in_their_tab_and_the_network_restarts() {
    let _serial = serial();
    let s = sites_crashes_and_restarts(Session::sandboxed(real_build(), None), "si");
    assert!(!s.rt.sandbox_failed(), "{:?}", s.rt.failure());
}

/// Three tabs on two sites, a killed renderer and a killed network process (design §20.7
/// MP); `tag` prefixes the reported numbers. Returns the session for more checks.
fn sites_crashes_and_restarts(mut s: Session, tag: &str) -> Session {
    let port = serve();
    let a_red = format!("http://127.0.0.1:{port}/ff0000");
    let b_blue = format!("http://localhost:{port}/0000ff");
    let a_green = format!("http://127.0.0.1:{port}/00ff00");

    // Two tabs of different sites: two renderer processes. A third tab of the first site
    // shares the first one's process.
    s.open(0, &a_red);
    s.open(1, &b_blue);
    s.open(2, &a_green);
    let (p0, p1, p2) = (s.pid(0), s.pid(1), s.pid(2));
    assert_ne!(p0, p1, "different sites, different processes");
    assert_eq!(p0, p2, "same site, same process");
    assert_ne!(p0, std::process::id());
    let ok = s.pump_until(WAIT, |s| s.page_pixel() == Some(0xFF00_FF00));
    assert!(ok, "the active tab composites its page");
    // After the first frame a spare process is started.
    let ok = s.pump_until(WAIT, |s| s.rt.renderer_process_count() >= 3);
    assert!(ok, "a spare renderer process");

    // Kill the process of the background tab: only that tab shows the crash page; the
    // active tab keeps compositing, also after a resize asks it for new tiles.
    let r1 = s.tabs()[1].renderer.expect("renderer");
    assert!(s.rt.kill_renderer_process(r1));
    let ok = s.pump_until(WAIT, |s| s.tabs()[1].content == TabContent::Crashed);
    assert!(
        ok,
        "the killed renderer's tab is Crashed: {:?}",
        s.tabs()[1]
    );
    assert_eq!(s.tabs()[0].content, TabContent::Page);
    assert_eq!(s.tabs()[2].content, TabContent::Page);
    assert_eq!(s.page_pixel(), Some(0xFF00_FF00));
    s.event(ShellEvent::Resize(Size::new(500, 360)));
    let ok = s.pump_until(WAIT, |s| s.page_pixel() == Some(0xFF00_FF00));
    assert!(ok, "the other tab still composites after the crash");
    assert_eq!(s.pid(2), p2);

    // Kill the network process: it is started again within 1 s and the next request
    // succeeds within 1 s.
    let net = s.rt.net_pid().expect("network process");
    assert!(s.rt.kill_net_process());
    let killed = Instant::now();
    let ok = s.pump_until(WAIT, |s| s.rt.net_restarts() == 1);
    let restart = killed.elapsed();
    assert!(ok, "the network process is restarted");
    assert_ne!(s.rt.net_pid(), Some(net));
    let asked = Instant::now();
    s.last_response = None;
    let a_red2 = format!("http://127.0.0.1:{port}/ff0001");
    s.open(2, &a_red2);
    let answered = s.last_response.expect("a response").duration_since(asked);
    let committed = asked.elapsed();
    report(&format!(
        "{tag}.net_restart_ms {} | {tag}.next_request_ms {} (committed after {} ms)",
        restart.as_millis(),
        answered.as_millis(),
        committed.as_millis()
    ));
    assert!(restart < Duration::from_secs(1), "restart took {restart:?}");
    assert!(
        answered < Duration::from_secs(1),
        "request took {answered:?}"
    );
    s
}

/// Design §14 end to end (WP-SI): with the real sandbox, a page from a loopback server loads
/// in a sandboxed renderer through a sandboxed network process and is composited; the network
/// process keeps its HTTP cache in the directory it was given (the sandbox lets it write
/// there and nowhere else); when the runtime is dropped no child is left.
#[test]
fn sandboxed_children_load_a_page_and_leave_none_behind() {
    let _serial = serial();
    let port = serve();
    let dir = TempDir::new("network");
    let url = format!("http://127.0.0.1:{port}/00ff00?cache");
    let started = Instant::now();
    let mut s = Session::sandboxed(real_build(), Some(&dir.0));
    s.open(0, &url);
    let ok = s.pump_until(WAIT, |s| s.page_pixel() == Some(0xFF00_FF00));
    assert!(ok, "the page is composited: {:?}", s.page_pixel());
    let loaded = started.elapsed();
    assert!(!s.rt.sandbox_failed(), "{:?}", s.rt.failure());
    let renderer = s.pid(0);
    let net = s.rt.net_pid().expect("network process");
    assert_ne!(renderer, std::process::id());
    assert!(pid_alive(renderer) && pid_alive(net), "{renderer} {net}");
    let cache = dir.0.join("http-cache");
    let ok = s.pump_until(WAIT, |_| has_cached_body(&cache));
    assert!(ok, "no cached body in {}", cache.display());
    // The spare renderer started after the first frame is a child too.
    let ok = s.pump_until(WAIT, |s| s.rt.renderer_process_count() >= 2);
    assert!(ok, "a spare renderer process");
    drop(s);
    let left: Vec<u32> = [renderer, net]
        .into_iter()
        .filter(|p| pid_alive(*p))
        .collect();
    assert!(left.is_empty(), "children left behind: {left:?}");
    report(&format!(
        "si.sandboxed_first_page_ms {} (two sandboxed children started)",
        loaded.as_millis()
    ));
}

#[test]
fn a_renderer_of_another_build_is_refused() {
    let _serial = serial();
    let port = serve();
    let url = format!("http://127.0.0.1:{port}/ff0000");
    let mut s = Session::new(BuildId([0x5A; 32]));
    s.event(ShellEvent::Command(Command::Navigate(url)));
    let ok = s.pump_until(WAIT, |s| s.tabs()[0].content == TabContent::Crashed);
    assert!(ok, "the tab shows the crash page: {:?}", s.tabs()[0]);
    assert!(
        s.browser
            .bad_messages()
            .iter()
            .any(|(_, why)| *why == "build id differs"),
        "{:?}",
        s.browser.bad_messages()
    );
    // The refused renderer process is gone and no spare was started.
    let ok = s.pump_until(WAIT, |s| s.rt.renderer_process_count() == 0);
    assert!(ok, "the renderer process ended");
}
