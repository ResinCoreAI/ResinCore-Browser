//! The browser core and its runtime, driven the way the window needs, without the window:
//! events go into [`Browser::handle`], renderer and network effects to the [`ShellRuntime`],
//! the clipboard is used here, system requests (update check, open a folder) go to the
//! [`SystemHost`] and their answers come back through [`Driver::poll`], and what only the
//! window can do (title, cursor, IME area, redraw, exit, restart) is collected as
//! [`WindowOps`] for the winit side. Damage is kept until the next
//! frame, which composites only those regions into a canvas kept between frames.
//!
//! With child processes ([`ProcessRuntime`]), the first effect that needs a child (a renderer
//! or the network) is checked: if its process could not be started because the executable is
//! missing ([`ChildFailure::Start`]), the driver goes on with an [`InProcessRuntime`] (as
//! `--single-process`) and says so on stderr. A sandbox failure ([`ChildFailure::Sandbox`],
//! at spawn or when a child's lockdown fails later) never falls back: web content must not
//! run unsandboxed (phase-3 design §14, ARCHITECTURE §5). The tabs that needed the child show
//! an error page saying the sandbox could not be applied ([`SANDBOX_FAILED`]), and stderr
//! says why. A pipe or shared memory that could not be set up ([`ChildFailure::Setup`], after
//! the runtime's own bounded retries) neither falls back nor stops the runtime: that child's
//! tab crashes or its request fails, and the next one is tried again. Other later failures are
//! the process runtime's (a crashed tab, a failed request).

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use resincore_browser::{
    Browser, ChildFailure, Command, DamageRect, Environment, InProcessRuntime, Monotonic,
    ProcessRuntime, Profile, Runtime, SharedMemory, ShellEffect, ShellEvent, SystemRequest,
    TabContent, TilePools, UpdateStatus,
};
use resincore_gfx::Canvas;
use resincore_gfx::present::PresentRect;
use resincore_ipc::types::{BuildId, CursorKind, RendererId};
use resincore_platform::Clipboard;

use super::damage::{Damage, present_rect};
use super::system::{SystemHost, UpdateReport};

/// Most events handled for one call of [`Driver::event`] or [`Driver::poll`] (the clipboard
/// answer and polled messages add events; this stops a loop that never settles).
pub(crate) const MAX_EVENTS_PER_CALL: usize = 4096;

/// What the window title gets when child processes run without a sandbox (`--no-sandbox`).
pub(crate) const NO_SANDBOX_MARK: &str = " [NO SANDBOX]";

/// The error page of a tab whose renderer or network process could not be sandboxed.
pub(crate) const SANDBOX_FAILED: &str =
    "The sandbox could not be applied, so this page is not shown.";

/// A [`Runtime`] the window can drive: it also takes the shared memory of a renderer's channel
/// before that renderer is spawned (the `Runtime` contract has no way to reach the browser).
pub(crate) trait ShellRuntime: Runtime {
    /// Called with `Browser::renderer_memory(renderer)` right before the `SpawnRenderer` of
    /// `renderer` goes to [`Runtime::run`].
    fn attach_memory(&mut self, renderer: RendererId, memory: SharedMemory);

    /// Right after `run(fx)`: why the child process `fx` needs (the renderer's process for a
    /// `SpawnRenderer`, the network process for a `ToNet`) does not run; `None` when it runs.
    /// A runtime without child processes always says `None`.
    fn child_failure(&self, _fx: &ShellEffect) -> Option<ChildFailure> {
        None
    }

    /// Renderer channels reported gone because their process could not be sandboxed, and
    /// whether requests failed because the network process could not be, since the last call.
    fn take_refusals(&mut self) -> (Vec<RendererId>, bool) {
        (Vec::new(), false)
    }

    /// Process ids of the child processes of `renderers` and of the network (none for a
    /// runtime without child processes).
    fn child_pids(&self, _renderers: &[RendererId]) -> Vec<u32> {
        Vec::new()
    }
}

impl ShellRuntime for InProcessRuntime {
    fn attach_memory(&mut self, renderer: RendererId, memory: SharedMemory) {
        InProcessRuntime::attach_memory(self, renderer, memory);
    }
}

impl ShellRuntime for ProcessRuntime {
    fn attach_memory(&mut self, renderer: RendererId, memory: SharedMemory) {
        ProcessRuntime::attach_memory(self, renderer, memory);
    }

    fn child_failure(&self, fx: &ShellEffect) -> Option<ChildFailure> {
        let runs = match fx {
            ShellEffect::SpawnRenderer { renderer, .. } => self.renderer_pid(*renderer).is_some(),
            ShellEffect::ToNet(_) => self.net_pid().is_some(),
            _ => true,
        };
        if runs {
            return None;
        }
        // Fail closed: a child that does not run for a reason the runtime did not record is
        // not a reason to run its pages here.
        Some(self.failure().cloned().unwrap_or_else(|| {
            ChildFailure::Sandbox("the child process is not running".to_owned())
        }))
    }

    fn take_refusals(&mut self) -> (Vec<RendererId>, bool) {
        (self.take_refused_renderers(), self.take_net_refused())
    }

    fn child_pids(&self, renderers: &[RendererId]) -> Vec<u32> {
        let mut pids: Vec<u32> = renderers
            .iter()
            .filter_map(|r| self.renderer_pid(*r))
            .collect();
        pids.extend(self.net_pid());
        pids.sort_unstable();
        pids.dedup();
        pids
    }
}

/// What the driver runs on: the runtime and what the browser must agree with it on.
pub(crate) struct Backend {
    /// Renderers and the network.
    pub(crate) runtime: Box<dyn ShellRuntime>,
    /// The build id renderers answer `Hello` with: [`in_process_build_id`] on threads, the
    /// SHA-256 of the executable in child processes (`role::build_id`).
    pub(crate) build: BuildId,
    /// The tile pools a [`ProcessRuntime`] shares with the browser
    /// (`Browser::use_process_tiles`); `None` for a runtime without child processes.
    pub(crate) pools: Option<TilePools>,
    /// Child processes run without a sandbox (`--no-sandbox`): the window title says so.
    pub(crate) no_sandbox: bool,
}

impl Backend {
    /// Renderers on threads and the network in this process.
    pub(crate) fn in_process(runtime: InProcessRuntime) -> Backend {
        Backend {
            runtime: Box::new(runtime),
            build: in_process_build_id(),
            pools: None,
            no_sandbox: false,
        }
    }
}

/// The event-loop waker, kept so that a runtime that replaces another gets it too.
type WakerSlot = Arc<Mutex<Box<dyn Fn() + Send>>>;

/// A waker for a runtime that calls the one in `slot`.
fn shared_waker(slot: &WakerSlot) -> Box<dyn Fn() + Send> {
    let slot = slot.clone();
    Box::new(move || {
        if let Ok(wake) = slot.lock() {
            wake();
        }
    })
}

/// The browser's surroundings at start.
struct ShellEnv {
    build: BuildId,
}

impl Environment for ShellEnv {
    fn build_id(&self) -> BuildId {
        self.build
    }

    fn now(&self) -> Monotonic {
        Monotonic(0)
    }

    fn physical_memory(&self) -> Option<u64> {
        resincore_browser::physical_memory()
    }

    /// The window's browser answers renderers' platform fallback font requests.
    fn system_fonts(&self) -> bool {
        true
    }
}

/// The build id renderers in this process answer `Hello` with: the version, padded. (A
/// renderer in another process checks the SHA-256 of the executable instead, design §12.2;
/// in one process both ends are the same build by construction.)
pub(crate) fn in_process_build_id() -> BuildId {
    let mut id = [0u8; 32];
    for (d, s) in id
        .iter_mut()
        .zip(env!("CARGO_PKG_VERSION").bytes().chain(*b"in-process"))
    {
        *d = s;
    }
    BuildId(id)
}

/// The clipboard of the window: the system clipboard on Windows.
#[cfg(windows)]
pub(crate) fn window_clipboard() -> Box<dyn Clipboard> {
    Box::new(resincore_platform::SystemClipboard::new())
}

/// The clipboard of the window: one in memory on Linux and macOS (copy and paste work inside
/// the browser) until their system clipboards are written (design §23 item 11).
#[cfg(not(windows))]
pub(crate) fn window_clipboard() -> Box<dyn Clipboard> {
    Box::new(resincore_platform::MemoryClipboard::default())
}

/// What the window must do after events were handled.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WindowOps {
    /// New window title.
    pub(crate) title: Option<String>,
    /// New mouse cursor.
    pub(crate) cursor: Option<CursorKind>,
    /// Where the IME candidate window goes (window px).
    pub(crate) ime_area: Option<DamageRect>,
    /// Something must be drawn again.
    pub(crate) redraw: bool,
    /// Close the window.
    pub(crate) exit: bool,
    /// Move, minimise, maximise or restore the window.
    pub(crate) window: Vec<resincore_browser::WindowOp>,
}

/// What the browser starts on: the runtime, the profile and the system requests' host.
pub(crate) struct Setup {
    /// Renderers and the network.
    pub(crate) backend: Backend,
    /// History, bookmarks, downloads, the session and settings.
    pub(crate) profile: Profile,
    /// Update checks and folders.
    pub(crate) system: Box<dyn SystemHost>,
}

/// The browser, its runtime and its clipboard (see the module docs).
pub(crate) struct Driver {
    browser: Browser,
    /// `None` once [`Driver::shutdown`] stopped it.
    runtime: Option<Box<dyn ShellRuntime>>,
    /// No effect has needed a child process yet: the first one that does is checked.
    untried: bool,
    waker: Option<WakerSlot>,
    no_sandbox: bool,
    clipboard: Box<dyn Clipboard>,
    system: Box<dyn SystemHost>,
    /// Update states from the system host's thread, for [`Driver::poll`].
    updates: Receiver<UpdateStatus>,
    updates_tx: Sender<UpdateStatus>,
    /// The user asked to restart into a staged update: the window closes, then `open` starts
    /// the browser again.
    restart: bool,
    damage: Damage,
    ops: WindowOps,
    screen: Canvas,
}

impl Driver {
    /// A browser on `setup.profile` (its session stub's tab, or one new tab), driving the
    /// runtime of `setup.backend`, using `clipboard`.
    pub(crate) fn new(setup: Setup, clipboard: Box<dyn Clipboard>) -> Driver {
        let Setup {
            backend,
            profile,
            system,
        } = setup;
        let env = ShellEnv {
            build: backend.build,
        };
        let mut browser = Browser::new(profile, &env);
        let untried = backend.pools.is_some();
        let (tx, rx) = channel();
        if let Some(pools) = backend.pools {
            // Before the first navigation: channels take their tiles from the processes'
            // sections.
            browser.use_process_tiles(pools);
        }
        Driver {
            browser,
            runtime: Some(backend.runtime),
            untried,
            waker: None,
            no_sandbox: backend.no_sandbox,
            clipboard,
            system,
            updates: rx,
            updates_tx: tx,
            restart: false,
            damage: Damage::default(),
            ops: WindowOps::default(),
            screen: Canvas::default(),
        }
    }

    /// The browser.
    #[cfg(test)]
    pub(crate) fn browser(&self) -> &Browser {
        &self.browser
    }

    /// The chrome's header for the OS (the Windows caption hook).
    pub(crate) fn caption_regions(&self) -> resincore_browser::CaptionRegions {
        self.browser.caption_regions()
    }

    /// Give the runtime the waker of the window's event loop.
    pub(crate) fn set_waker(&mut self, waker: Box<dyn Fn() + Send>) {
        let slot: WakerSlot = Arc::new(Mutex::new(waker));
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.set_waker(shared_waker(&slot));
        }
        self.waker = Some(slot);
    }

    /// Whether the user asked to restart into a staged update (the window then closes).
    pub(crate) fn restart_requested(&self) -> bool {
        self.restart
    }

    /// Stop the runtime (the window is closing): its child processes are killed and waited
    /// for. Effects that would need it are dropped from now on.
    pub(crate) fn shutdown(&mut self) {
        self.runtime = None;
    }

    /// `title` as the window shows it: marked when child processes run without a sandbox.
    pub(crate) fn window_title(&self, title: &str) -> String {
        if self.no_sandbox {
            format!("{title}{NO_SANDBOX_MARK}")
        } else {
            title.to_owned()
        }
    }

    /// Process ids of the child processes behind the tabs' renderers and the network.
    pub(crate) fn child_pids(&self) -> Vec<u32> {
        let renderers: Vec<RendererId> = self
            .browser
            .tabs()
            .iter()
            .filter_map(|t| t.renderer)
            .collect();
        match &self.runtime {
            Some(runtime) => runtime.child_pids(&renderers),
            None => Vec::new(),
        }
    }

    /// What the active tab shows once it stopped loading: `page`, `blank`, `crashed` or
    /// `error: <reason>`; `None` while it loads or shows the new-tab page.
    pub(crate) fn load_state(&self) -> Option<String> {
        let id = self.browser.active_tab()?;
        let tab = self.browser.tabs().into_iter().find(|t| t.id == id)?;
        if tab.loading {
            return None;
        }
        let state = match tab.content {
            TabContent::NewTab => return None,
            TabContent::Page => "page".to_owned(),
            TabContent::Blank => "blank".to_owned(),
            TabContent::Crashed => "crashed".to_owned(),
            TabContent::Error { reason, .. } => format!("error: {reason}"),
            // Kinds of content added later (WP-SF) by their debug name.
            #[allow(unreachable_patterns)]
            other => format!("{other:?}"),
        };
        Some(state)
    }

    /// Handle one event and everything it leads to, then pick up what the runtime has.
    pub(crate) fn event(&mut self, ev: ShellEvent) {
        let mut queue = VecDeque::from([ev]);
        self.run(&mut queue);
        self.poll();
    }

    /// Hand the events that arrived in the runtime (renderer and network messages) to the
    /// browser, and carry out what follows. A runtime with more waiting wakes the loop again.
    pub(crate) fn poll(&mut self) {
        let mut queue = VecDeque::new();
        for _ in 0..MAX_EVENTS_PER_CALL {
            let mut polled = Vec::new();
            if let Some(runtime) = self.runtime.as_mut() {
                runtime.poll(&mut polled);
            }
            polled.extend(
                self.updates
                    .try_iter()
                    .map(|s| ShellEvent::Command(Command::UpdateResult(s))),
            );
            // Refusals first: the `RendererGone` and failed requests among `polled` then find
            // nothing left to do.
            let refused = self.refuse(&mut queue);
            if polled.is_empty() && !refused {
                return;
            }
            queue.extend(polled);
            self.run(&mut queue);
        }
    }

    /// Show the sandbox error page for what the runtime refused to run (see the module
    /// docs); `false` if it refused nothing since the last call.
    fn refuse(&mut self, queue: &mut VecDeque<ShellEvent>) -> bool {
        let (renderers, net) = match self.runtime.as_mut() {
            Some(runtime) => runtime.take_refusals(),
            None => return false,
        };
        if renderers.is_empty() && !net {
            return false;
        }
        let mut effects = Vec::new();
        for id in renderers {
            effects.extend(self.browser.renderer_refused(id, SANDBOX_FAILED));
        }
        if net {
            effects.extend(self.browser.net_refused(SANDBOX_FAILED));
        }
        for fx in effects {
            self.carry_out(fx, queue);
        }
        true
    }

    fn run(&mut self, queue: &mut VecDeque<ShellEvent>) {
        let mut handled = 0;
        while let Some(ev) = queue.pop_front() {
            handled += 1;
            if handled > MAX_EVENTS_PER_CALL {
                queue.clear();
                return;
            }
            for fx in self.browser.handle(ev) {
                self.carry_out(fx, queue);
            }
        }
    }

    /// Give `fx` to the runtime (a `SpawnRenderer` after its channel's memory); what comes
    /// back is the window's. Without a runtime everything comes back.
    fn run_effect(&mut self, fx: ShellEffect) -> Option<ShellEffect> {
        let Some(runtime) = self.runtime.as_mut() else {
            return Some(fx);
        };
        if let ShellEffect::SpawnRenderer { renderer, .. } = &fx
            && let Some(memory) = self.browser.renderer_memory(*renderer)
        {
            runtime.attach_memory(*renderer, memory);
        }
        runtime.run(fx)
    }

    /// `fx` was the first effect that needed a child process. If that process did not start
    /// because the executable is missing, the child-process runtime has started nothing and
    /// holds nothing but its report of this failure: replace it with an in-process runtime
    /// and give `fx` to that one. A sandbox failure keeps the runtime, which refuses to run
    /// anything from now on (fail closed).
    fn check_first_child(&mut self, fx: ShellEffect) {
        self.untried = false;
        let failure = match &self.runtime {
            Some(runtime) => runtime.child_failure(&fx),
            None => None,
        };
        match failure {
            None => return,
            Some(ChildFailure::Sandbox(why)) => {
                eprintln!(
                    "resincore: the sandbox could not be applied ({why}); no page is shown \
                     (--no-sandbox runs child processes without it, for debugging only)"
                );
                return;
            }
            // Logged by the runtime; the next child is tried again.
            Some(ChildFailure::Setup(_)) => return,
            Some(ChildFailure::Start(why)) => eprintln!(
                "resincore: cannot start a child process ({why}); pages and the network run \
                 in this process instead (as with --single-process)"
            ),
        }
        let mut runtime: Box<dyn ShellRuntime> = Box::new(InProcessRuntime::new());
        if let Some(slot) = &self.waker {
            runtime.set_waker(shared_waker(slot));
        }
        self.runtime = Some(runtime);
        // Renderer and network effects never come back from a runtime.
        let _ = self.run_effect(fx);
    }

    fn carry_out(&mut self, fx: ShellEffect, queue: &mut VecDeque<ShellEvent>) {
        let needs_child = matches!(
            fx,
            ShellEffect::SpawnRenderer { .. } | ShellEffect::ToNet(_)
        );
        let first = (self.untried && needs_child).then(|| fx.clone());
        let back = self.run_effect(fx);
        if let Some(first) = first {
            self.check_first_child(first);
        }
        let Some(fx) = back else {
            return;
        };
        match fx {
            ShellEffect::Redraw(r) => {
                self.damage.add(r);
                self.ops.redraw = true;
            }
            ShellEffect::SetCursor(c) => self.ops.cursor = Some(c),
            // `None` (no caret) leaves the candidate window where it was.
            ShellEffect::SetImeArea(area) => {
                if area.is_some() {
                    self.ops.ime_area = area;
                }
            }
            ShellEffect::ClipboardWrite(text) => {
                if let Err(e) = self.clipboard.write_text(&text) {
                    eprintln!("resincore: cannot write the clipboard: {e}");
                }
            }
            ShellEffect::ClipboardRead => {
                let text = match self.clipboard.read_text() {
                    Ok(t) => t.unwrap_or_default(),
                    Err(e) => {
                        eprintln!("resincore: cannot read the clipboard: {e}");
                        String::new()
                    }
                };
                queue.push_back(ShellEvent::Command(Command::ClipboardText(text)));
            }
            ShellEffect::SetTitle(t) => self.ops.title = Some(self.window_title(&t)),
            ShellEffect::Exit => self.ops.exit = true,
            ShellEffect::Window(op) => self.ops.window.push(op),
            // Renderer and network effects belong to the runtime; one that comes back has no
            // other place to go.
            ShellEffect::SpawnRenderer { .. }
            | ShellEffect::ToRenderer(..)
            | ShellEffect::CloseRenderer(_)
            | ShellEffect::ToNet(_) => {}
            ShellEffect::System(req) => self.system_request(req),
        }
    }

    /// Carry out a request for the system (see the module docs).
    fn system_request(&mut self, req: SystemRequest) {
        match req {
            SystemRequest::CheckForUpdate => {
                let report = UpdateReport {
                    tx: self.updates_tx.clone(),
                    wake: self.waker.as_ref().map(shared_waker),
                };
                self.system.check_for_update(report);
            }
            SystemRequest::RestartToUpdate => {
                self.restart = true;
                self.ops.exit = true;
            }
            SystemRequest::OpenFolder(dir) => {
                if let Err(e) = self.system.open_folder(&dir) {
                    eprintln!("resincore: cannot open {}: {e}", dir.display());
                }
            }
        }
    }

    /// What the window must do now; forgets it.
    pub(crate) fn take_ops(&mut self) -> WindowOps {
        std::mem::take(&mut self.ops)
    }

    /// Whether a tab is loading (the loading animation needs clock ticks).
    pub(crate) fn loading(&self) -> bool {
        self.browser.tabs().iter().any(|t| t.loading)
    }

    /// When a renderer's next script timer is due (browser clock), ADR 0028.
    pub(crate) fn next_wake(&self) -> Option<Monotonic> {
        self.browser.next_wake()
    }

    /// Whether the active page's CSS animations run (they need clock ticks at the frame
    /// rate).
    pub(crate) fn animating(&self) -> bool {
        self.browser.wants_frames()
    }

    /// Composite the damaged regions into the kept frame. Returns the frame and the regions to
    /// present: those regions (none when nothing changed), or the whole frame for an `expose`
    /// (the window system asked for the pixels again).
    pub(crate) fn draw(&mut self, expose: bool) -> (&Canvas, Vec<PresentRect>) {
        let size = self.browser.size();
        if (self.screen.width, self.screen.height) != (size.width, size.height) {
            self.screen = Canvas::new(size.width, size.height).unwrap_or_default();
            self.damage.add_full();
        }
        let regions = self.damage.take(size);
        for r in &regions {
            self.browser.composite(&mut self.screen, *r);
        }
        let present = if expose {
            vec![PresentRect {
                x: 0,
                y: 0,
                width: self.screen.width,
                height: self.screen.height,
            }]
        } else {
            regions.into_iter().map(present_rect).collect()
        };
        (&self.screen, present)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use resincore_browser::{CHROME_H, FakeNet, ImeEvent, Size, TabContent};
    use resincore_ipc::types::{InputEvent, Modifiers};
    use resincore_platform::MemoryClipboard;

    use super::*;

    /// A clipboard a test can look into.
    #[derive(Clone, Default)]
    struct SharedClipboard(Rc<RefCell<MemoryClipboard>>);

    impl Clipboard for SharedClipboard {
        fn read_text(&mut self) -> std::io::Result<Option<String>> {
            self.0.borrow_mut().read_text()
        }

        fn write_text(&mut self, text: &str) -> std::io::Result<()> {
            self.0.borrow_mut().write_text(text)
        }
    }

    /// System requests a test can look into: update checks answer with `answers`.
    #[derive(Clone, Default)]
    struct FakeSystem(Rc<RefCell<FakeSystemState>>);

    #[derive(Default)]
    struct FakeSystemState {
        answers: Vec<UpdateStatus>,
        checks: usize,
        opened: Vec<PathBuf>,
    }

    impl SystemHost for FakeSystem {
        fn check_for_update(&mut self, report: UpdateReport) {
            let answers = {
                let mut s = self.0.borrow_mut();
                s.checks += 1;
                s.answers.clone()
            };
            // As the real one does, from another thread.
            std::thread::spawn(move || {
                for a in answers {
                    report.send(a);
                }
            })
            .join()
            .expect("report thread");
        }

        fn open_folder(&mut self, dir: &std::path::Path) -> std::io::Result<()> {
            self.0.borrow_mut().opened.push(dir.to_path_buf());
            Ok(())
        }
    }

    /// `backend` on an ephemeral profile, with a fake system host.
    fn setup(backend: Backend) -> Setup {
        Setup {
            backend,
            profile: Profile::ephemeral(),
            system: Box::new(FakeSystem::default()),
        }
    }

    fn driver(net: &FakeNet, clip: &SharedClipboard) -> Driver {
        let rt = InProcessRuntime::with_net(Box::new(net.clone()));
        let mut d = Driver::new(setup(Backend::in_process(rt)), Box::new(clip.clone()));
        d.event(ShellEvent::Resize(Size::new(640, 400)));
        d
    }

    /// Poll until `done` holds (the renderer runs on its own thread).
    fn settle(d: &mut Driver, done: impl Fn(&mut Driver) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            d.poll();
            if done(d) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn active_content(d: &Driver) -> Option<TabContent> {
        let id = d.browser().active_tab()?;
        d.browser()
            .tabs()
            .into_iter()
            .find(|t| t.id == id)
            .map(|t| t.content)
    }

    /// The window's effects: title and redraw after a resize, the first frame is the whole
    /// window, later frames only what changed.
    #[test]
    fn window_ops_and_damage() {
        let net = FakeNet::new();
        let clip = SharedClipboard::default();
        let mut d = driver(&net, &clip);
        let ops = d.take_ops();
        assert!(ops.redraw && !ops.exit, "{ops:?}");
        let (frame, regions) = d.draw(false);
        assert_eq!((frame.width, frame.height), (640, 400));
        assert_eq!(
            regions,
            [PresentRect {
                x: 0,
                y: 0,
                width: 640,
                height: 400
            }]
        );
        // Nothing changed: nothing to present.
        assert!(d.draw(false).1.is_empty());
        // Typing in the address bar redraws the chrome only.
        d.event(ShellEvent::Command(Command::FocusAddress));
        d.event(ShellEvent::Input(InputEvent::Text(
            resincore_ipc::codec::BoundedString::truncated("ab"),
        )));
        let ops = d.take_ops();
        assert!(ops.redraw);
        let (_, regions) = d.draw(false);
        assert!(!regions.is_empty());
        assert!(
            regions.iter().all(|r| r.y + r.height <= CHROME_H + 40),
            "{regions:?}"
        );
        // The kept frame equals a full composite.
        let (kept, _) = d.draw(false);
        let kept = kept.clone();
        let mut full = Canvas::new(640, 400).expect("canvas");
        d.browser
            .composite(&mut full, DamageRect::new(0, 0, 640, 400));
        assert!(kept.pixels == full.pixels, "a damaged region was not drawn");
        assert_eq!(
            d.draw(true).1[0].width,
            640,
            "an expose presents everything"
        );
        // Quit closes the window.
        d.event(ShellEvent::Command(Command::Quit));
        assert!(d.take_ops().exit);
    }

    /// Copy and paste through the clipboard, in the address bar and on a page.
    #[test]
    fn clipboard_round_trip() {
        let net = FakeNet::new();
        net.add_html(
            "https://a.test/",
            "<title>Clip</title><p>Paste me somewhere</p>",
        );
        let clip = SharedClipboard::default();
        let mut d = driver(&net, &clip);
        // Address bar: select all, copy, then paste back.
        d.event(ShellEvent::Command(Command::FocusAddress));
        d.event(ShellEvent::Input(InputEvent::Text(
            resincore_ipc::codec::BoundedString::truncated("https://a.test/"),
        )));
        d.event(ShellEvent::Command(Command::SelectAll));
        d.event(ShellEvent::Command(Command::Copy));
        assert_eq!(
            clip.0.borrow().text.as_deref(),
            Some("https://a.test/"),
            "address copy"
        );
        clip.0.borrow_mut().text = Some("x.test".into());
        d.event(ShellEvent::Command(Command::SelectAll));
        d.event(ShellEvent::Command(Command::Paste));
        assert_eq!(d.browser().address().text, "x.test", "address paste");
        // A page: navigate, select all, copy.
        d.event(ShellEvent::Command(Command::Navigate(
            "https://a.test/".into(),
        )));
        assert!(settle(&mut d, |d| active_content(d)
            == Some(TabContent::Page)
            && !d.loading()));
        d.event(ShellEvent::Command(Command::SelectAll));
        d.event(ShellEvent::Command(Command::Copy));
        assert!(
            settle(&mut d, |_| clip
                .0
                .borrow()
                .text
                .as_deref()
                .is_some_and(|t| t.contains("Paste me somewhere"))),
            "page copy: {:?}",
            clip.0.borrow().text
        );
        assert_eq!(
            d.take_ops().title.as_deref(),
            Some("Clip - ResinCore Browser")
        );
    }

    /// IME events reach the browser: a commit in the address bar types there.
    #[test]
    fn ime_commit_in_address_bar() {
        let net = FakeNet::new();
        let clip = SharedClipboard::default();
        let mut d = driver(&net, &clip);
        d.event(ShellEvent::Command(Command::FocusAddress));
        d.event(ShellEvent::Ime(ImeEvent::Preedit {
            text: "にほ".into(),
            cursor: Some((6, 6)),
        }));
        d.event(ShellEvent::Ime(ImeEvent::Commit("日本".into())));
        assert_eq!(d.browser().address().text, "日本");
        // A key with Ctrl is a shortcut (Ctrl+T opens a tab), not text.
        d.event(ShellEvent::Input(InputEvent::KeyDown {
            key: resincore_ipc::types::Key::Character(
                resincore_ipc::codec::BoundedString::truncated("t"),
            ),
            repeat: false,
            mods: Modifiers(Modifiers::CTRL),
        }));
        assert_eq!(d.browser().tabs().len(), 2);
    }

    /// The system requests (WP-SW): the update check after the first frame, its answers on the
    /// update bar, its Restart button closing the window for a restart, and a folder opened.
    #[test]
    fn system_requests_reach_the_host() {
        let sys = FakeSystem::default();
        sys.0.borrow_mut().answers = vec![
            UpdateStatus::Available("9.9.9".into()),
            UpdateStatus::Staged("9.9.9".into()),
        ];
        let net = FakeNet::new();
        let rt = InProcessRuntime::with_net(Box::new(net.clone()));
        let mut d = Driver::new(
            Setup {
                backend: Backend::in_process(rt),
                profile: Profile::ephemeral(),
                system: Box::new(sys.clone()),
            },
            Box::new(SharedClipboard::default()),
        );
        d.event(ShellEvent::Resize(Size::new(640, 400)));
        assert_eq!(sys.0.borrow().checks, 0, "no check before the first frame");
        let _ = d.draw(true);
        d.event(ShellEvent::Tick(Monotonic(1)));
        assert_eq!(sys.0.borrow().checks, 1);
        d.poll();
        let restart = d
            .browser()
            .bar_item_rect("Restart")
            .unwrap_or_else(|| panic!("no Restart in {:?}", d.browser().bars()));
        assert!(!d.restart_requested());
        d.event(ShellEvent::Input(InputEvent::PointerDown {
            pos: resincore_browser::px(restart.x + 2, restart.y + 2),
            button: resincore_ipc::types::MouseButton::Primary,
            click_count: 1,
            mods: Modifiers(0),
        }));
        d.event(ShellEvent::Input(InputEvent::PointerUp {
            pos: resincore_browser::px(restart.x + 2, restart.y + 2),
            button: resincore_ipc::types::MouseButton::Primary,
            mods: Modifiers(0),
        }));
        assert!(d.restart_requested(), "Restart asks for a restart");
        assert!(d.take_ops().exit, "and closes the window");
        // A folder goes to the host.
        let dir = std::env::temp_dir();
        let mut queue = VecDeque::new();
        d.carry_out(
            ShellEffect::System(SystemRequest::OpenFolder(dir.clone())),
            &mut queue,
        );
        assert_eq!(sys.0.borrow().opened, [dir]);
        assert!(queue.is_empty());
    }

    /// The profile the window is given is the browser's: a stub written by one window brings
    /// the tab back in the next (WP-SW: `open` no longer runs on an ephemeral profile).
    #[test]
    fn the_profile_is_kept() {
        let dir = std::env::temp_dir().join(format!(
            "resincore-driver-profile-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let net = FakeNet::new();
        net.add_html("https://kept.test/", "<title>Kept</title><p>kept");
        let make = || {
            let rt = InProcessRuntime::with_net(Box::new(net.clone()));
            let mut d = Driver::new(
                Setup {
                    backend: Backend::in_process(rt),
                    profile: Profile::open(&dir).expect("profile"),
                    system: Box::new(FakeSystem::default()),
                },
                Box::new(SharedClipboard::default()),
            );
            d.event(ShellEvent::Resize(Size::new(640, 400)));
            d
        };
        let mut d = make();
        let _ = d.draw(true);
        d.event(ShellEvent::Command(Command::Navigate(
            "https://kept.test/".into(),
        )));
        assert!(settle(&mut d, |d| d.load_state().as_deref() == Some("page")));
        d.shutdown();
        drop(d);
        let d = make();
        let tabs = d.browser().tabs();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].url, "https://kept.test/");
        assert_eq!(tabs[0].content, TabContent::Discarded);
        drop(d);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_id_is_stable() {
        let id = in_process_build_id();
        assert_eq!(id, in_process_build_id());
        assert_ne!(id, BuildId::default());
    }

    /// `--no-sandbox` is shown in every window title.
    #[test]
    fn no_sandbox_marks_the_title() {
        let mut backend = Backend::in_process(InProcessRuntime::new());
        backend.no_sandbox = true;
        let d = Driver::new(setup(backend), Box::new(SharedClipboard::default()));
        assert_eq!(d.window_title("A"), format!("A{NO_SANDBOX_MARK}"));
        let net = FakeNet::new();
        let d = driver(&net, &SharedClipboard::default());
        assert_eq!(d.window_title("A"), "A");
    }

    /// A loopback HTTP/1.1 server: `/<rrggbb>` is a page with that background colour. A TLS
    /// ClientHello (the HTTPS-first attempt) gets bytes that are not TLS, so the network falls
    /// back to `http:` at once.
    fn serve() -> u16 {
        serve_counting().0
    }

    /// [`serve`], with the number of connections it accepted.
    fn serve_counting() -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                counter.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || answer(s));
            }
        });
        (port, hits)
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
        let colour = path.trim_start_matches('/');
        let body = format!(
            "<!doctype html><title>{colour}</title>\
             <body style='margin:0;background:#{colour}'><div style='height:100px'></div></body>"
        );
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = s.write_all(reply.as_bytes());
    }

    /// The `resincore` binary cargo built for this test run (the test binary itself cannot
    /// play a child role): `CARGO_BIN_EXE_resincore` where cargo gives it to unit tests, else
    /// the first `resincore` file in a directory above this test binary (`target/<profile>/`;
    /// the test binary may sit in `deps/` or deeper in the build directory).
    fn built_binary() -> PathBuf {
        if let Some(bin) = option_env!("CARGO_BIN_EXE_resincore") {
            return PathBuf::from(bin);
        }
        let test = std::env::current_exe().expect("test binary");
        let name = format!("resincore{}", std::env::consts::EXE_SUFFIX);
        test.ancestors()
            .skip(1)
            .map(|dir| dir.join(&name))
            .find(|bin| bin.is_file())
            .unwrap_or_else(|| {
                panic!(
                    "no {name} above {}: `cargo test -p resincore-shell` builds it before the \
                     tests run",
                    test.display()
                )
            })
    }

    /// Whether process `pid` runs (a zombie does not), by OS means: `tasklist` on Windows,
    /// `ps` elsewhere.
    #[cfg(windows)]
    fn pid_alive(pid: u32) -> bool {
        let filter = format!("PID eq {pid}");
        let out = std::process::Command::new("tasklist")
            .args(["/FI", filter.as_str(), "/NH", "/FO", "CSV"])
            .output()
            .expect("run tasklist");
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }

    /// Whether process `pid` runs (a zombie does not), by OS means: `tasklist` on Windows,
    /// `ps` elsewhere.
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

    /// Whether the window frame shows colour `argb` inside the page area.
    fn page_shows(d: &mut Driver, argb: u32) -> bool {
        d.draw(false).0.pixel(20, CHROME_H + 20) == Some(argb)
    }

    /// The driver on `ProcessRuntime` (design §13): a page from a loopback server loads in
    /// child processes of the built `resincore` binary and is composited into the window's
    /// frame; shutting the driver down kills and waits for every child.
    #[test]
    fn loads_a_page_in_child_processes() {
        assert!(pid_alive(std::process::id()), "the process check works");
        let port = serve();
        let bin = built_binary();
        let pools = TilePools::new();
        // A failed lockdown is a warning here: the sandbox has its own tests.
        let runtime = ProcessRuntime::new(bin.clone(), pools.clone()).no_sandbox(true);
        let backend = Backend {
            runtime: Box::new(runtime),
            // What the children compute for themselves: SHA-256 of their executable.
            build: crate::role::build_id_of(&bin).expect("build id"),
            pools: Some(pools),
            no_sandbox: true,
        };
        let mut d = Driver::new(setup(backend), Box::new(SharedClipboard::default()));
        d.event(ShellEvent::Resize(Size::new(640, 400)));
        assert!(
            d.child_pids().is_empty(),
            "no child before the first request"
        );
        d.event(ShellEvent::Command(Command::Navigate(format!(
            "http://127.0.0.1:{port}/00ff00"
        ))));
        let ok = settle(&mut d, |d| {
            d.load_state().as_deref() == Some("page") && page_shows(d, 0xFF00_FF00)
        });
        let pixel = d.draw(true).0.pixel(20, CHROME_H + 20);
        assert!(ok, "state {:?}, pixel {pixel:x?}", d.load_state());
        let pids = d.child_pids();
        assert!(pids.len() >= 2, "a renderer and the network: {pids:?}");
        assert!(!pids.contains(&std::process::id()), "{pids:?}");
        assert!(pids.iter().all(|p| pid_alive(*p)), "{pids:?}");
        d.shutdown();
        let left: Vec<u32> = pids.into_iter().filter(|p| pid_alive(*p)).collect();
        assert!(left.is_empty(), "children left behind: {left:?}");
    }

    /// Children that cannot be started (here: no such executable) leave the browser on an
    /// in-process runtime, and the page still loads.
    #[test]
    fn falls_back_in_process_when_children_cannot_start() {
        let port = serve();
        let pools = TilePools::new();
        let missing = std::env::temp_dir().join(format!(
            "resincore-missing-{}{}",
            std::process::id(),
            std::env::consts::EXE_SUFFIX
        ));
        let backend = Backend {
            runtime: Box::new(ProcessRuntime::new(missing, pools.clone())),
            build: in_process_build_id(),
            pools: Some(pools),
            no_sandbox: false,
        };
        let mut d = Driver::new(setup(backend), Box::new(SharedClipboard::default()));
        d.event(ShellEvent::Resize(Size::new(640, 400)));
        d.event(ShellEvent::Command(Command::Navigate(format!(
            "http://127.0.0.1:{port}/0000ff"
        ))));
        let ok = settle(&mut d, |d| {
            d.load_state().as_deref() == Some("page") && page_shows(d, 0xFF00_00FF)
        });
        let pixel = d.draw(true).0.pixel(20, CHROME_H + 20);
        assert!(ok, "state {:?}, pixel {pixel:x?}", d.load_state());
        assert!(d.child_pids().is_empty(), "everything runs in this process");
    }

    /// A pipe that cannot be set up is tried again (WP-SW): a failure the retries absorb
    /// loads the page; one that outlasts them fails only that load (not the sandbox error
    /// page, no fallback into this process), and the next navigation starts children again.
    #[test]
    fn setup_failures_are_retried_not_fatal() {
        let bin = built_binary();
        let build = crate::role::build_id_of(&bin).expect("build id");
        let make = |faults: usize| {
            let pools = TilePools::new();
            let runtime = ProcessRuntime::new(bin.clone(), pools.clone())
                .no_sandbox(true)
                .inject_setup_failures(faults);
            let backend = Backend {
                runtime: Box::new(runtime),
                build,
                pools: Some(pools),
                no_sandbox: true,
            };
            let mut d = Driver::new(setup(backend), Box::new(SharedClipboard::default()));
            d.event(ShellEvent::Resize(Size::new(640, 400)));
            d
        };
        let port = serve();
        // Absorbed by the retries.
        let mut d = make(resincore_browser::SETUP_ATTEMPTS - 1);
        d.event(ShellEvent::Command(Command::Navigate(format!(
            "http://127.0.0.1:{port}/00ff00"
        ))));
        let ok = settle(&mut d, |d| {
            d.load_state().as_deref() == Some("page") && page_shows(d, 0xFF00_FF00)
        });
        assert!(ok, "retried: state {:?}", d.load_state());
        d.shutdown();
        // Outlasts them: the first child fails, the page does not show, nothing runs here.
        let mut d = make(resincore_browser::SETUP_ATTEMPTS);
        d.event(ShellEvent::Command(Command::Navigate(format!(
            "http://127.0.0.1:{port}/0000ff"
        ))));
        let ok = settle(&mut d, |d| d.load_state().is_some());
        let state = d.load_state().unwrap_or_default();
        assert!(ok, "no outcome");
        assert_ne!(
            state, "page",
            "a child that was never set up showed the page"
        );
        assert!(!state.contains(SANDBOX_FAILED), "{state}");
        // The next navigation starts children as usual.
        d.event(ShellEvent::Command(Command::Navigate(format!(
            "http://127.0.0.1:{port}/00ff00"
        ))));
        let ok = settle(&mut d, |d| {
            d.load_state().as_deref() == Some("page") && page_shows(d, 0xFF00_FF00)
        });
        assert!(ok, "after the failure: state {:?}", d.load_state());
        assert!(!d.child_pids().is_empty(), "children run, not this process");
        d.shutdown();
    }

    /// Fail closed (design §14, ARCHITECTURE §5): a sandbox that cannot be applied, at spawn
    /// or in the child's lockdown, of the renderer or of the network process, leaves the tab
    /// with the sandbox error page. No in-process runtime takes over (the page never shows),
    /// no renderer is left with the tab, and when the network process is the one refused,
    /// no request reaches the server. The failure is forced with
    /// `resincore_sandbox::FORCE_FAILURE_ENV`, which only debug builds (tests) honour.
    #[test]
    fn a_sandbox_failure_shows_an_error_and_runs_no_content() {
        let bin = built_binary();
        let build = crate::role::build_id_of(&bin).expect("build id");
        // (forced failure, whether the network process is the one refused)
        let cases = [
            ("spawn-network", true),
            ("lockdown-network", true),
            ("spawn-renderer", false),
            ("lockdown-renderer", false),
        ];
        let want = format!("error: {SANDBOX_FAILED}");
        // The error page of the active tab is about an address ending in `tail`.
        let error_for = |d: &Driver, tail: &str| {
            d.load_state().as_deref() == Some(want.as_str())
                && matches!(active_content(d), Some(TabContent::Error { url, .. }) if url.ends_with(tail))
        };
        for (force, network_refused) in cases {
            let (port, hits) = serve_counting();
            let pools = TilePools::new();
            let runtime = ProcessRuntime::new(bin.clone(), pools.clone())
                .child_env(resincore_sandbox::FORCE_FAILURE_ENV, force);
            let backend = Backend {
                runtime: Box::new(runtime),
                build,
                pools: Some(pools),
                no_sandbox: false,
            };
            let mut d = Driver::new(setup(backend), Box::new(SharedClipboard::default()));
            d.event(ShellEvent::Resize(Size::new(640, 400)));
            d.event(ShellEvent::Command(Command::Navigate(format!(
                "http://127.0.0.1:{port}/00ff00"
            ))));
            let ok = settle(&mut d, |d| error_for(&*d, "/00ff00"));
            assert!(ok, "{force}: state {:?}", d.load_state());
            assert!(!page_shows(&mut d, 0xFF00_FF00), "{force}: the page shows");
            if !network_refused {
                // (The tab's renderer starts with the request: a network refusal leaves that
                // sandboxed renderer alone.)
                let tab = d.browser().tabs().into_iter().next().expect("a tab");
                assert_eq!(tab.renderer, None, "{force}: the tab kept a renderer");
            }
            // A second navigation is refused too: nothing restarts after a sandbox failure,
            // and nothing falls back to this process.
            d.event(ShellEvent::Command(Command::Navigate(format!(
                "http://127.0.0.1:{port}/0000ff"
            ))));
            let ok = settle(&mut d, |d| error_for(&*d, "/0000ff"));
            assert!(ok, "{force}: second navigation, state {:?}", d.load_state());
            assert!(!page_shows(&mut d, 0xFF00_00FF), "{force}: the page shows");
            if network_refused {
                let hits = hits.load(Ordering::SeqCst);
                assert_eq!(hits, 0, "{force}: a request reached the server");
            }
            d.shutdown();
        }
    }
}
