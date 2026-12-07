//! The browser core and its runtime, driven the way the window needs, without the window:
//! events go into [`Browser::handle`], renderer and network effects to the [`ShellRuntime`],
//! the clipboard is used here, and what only the window can do (title, cursor, IME area,
//! redraw, exit) is collected as [`WindowOps`] for the winit side. Damage is kept until the next
//! frame, which composites only those regions into a canvas kept between frames.

use std::collections::VecDeque;

use patina_browser::{
    Browser, Command, DamageRect, Environment, InProcessRuntime, Monotonic, Profile, Runtime,
    SharedMemory, ShellEffect, ShellEvent,
};
use patina_gfx::Canvas;
use patina_gfx::present::PresentRect;
use patina_ipc::types::{BuildId, CursorKind, RendererId};
use patina_platform::Clipboard;

use super::damage::{Damage, present_rect};

/// Most events handled for one call of [`Driver::event`] or [`Driver::poll`] (the clipboard
/// answer and polled messages add events; this stops a loop that never settles).
pub(crate) const MAX_EVENTS_PER_CALL: usize = 4096;

/// A [`Runtime`] the window can drive: it also takes the shared memory of a renderer's channel
/// before that renderer is spawned (the `Runtime` contract has no way to reach the browser).
pub(crate) trait ShellRuntime: Runtime {
    /// Called with `Browser::renderer_memory(renderer)` right before the `SpawnRenderer` of
    /// `renderer` goes to [`Runtime::run`].
    fn attach_memory(&mut self, renderer: RendererId, memory: SharedMemory);
}

impl ShellRuntime for InProcessRuntime {
    fn attach_memory(&mut self, renderer: RendererId, memory: SharedMemory) {
        InProcessRuntime::attach_memory(self, renderer, memory);
    }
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
    Box::new(patina_platform::SystemClipboard::new())
}

/// The clipboard of the window: one in memory on Linux and macOS (copy and paste work inside
/// the browser) until their system clipboards are written (design §23 item 11).
#[cfg(not(windows))]
pub(crate) fn window_clipboard() -> Box<dyn Clipboard> {
    Box::new(patina_platform::MemoryClipboard::default())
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
}

/// The browser, its runtime and its clipboard (see the module docs).
pub(crate) struct Driver {
    browser: Browser,
    runtime: Box<dyn ShellRuntime>,
    clipboard: Box<dyn Clipboard>,
    damage: Damage,
    ops: WindowOps,
    screen: Canvas,
}

impl Driver {
    /// A browser with one new tab, driving `runtime`, using `clipboard`.
    pub(crate) fn new(runtime: Box<dyn ShellRuntime>, clipboard: Box<dyn Clipboard>) -> Driver {
        let env = ShellEnv {
            build: in_process_build_id(),
        };
        Driver {
            browser: Browser::new(Profile::ephemeral(), &env),
            runtime,
            clipboard,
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

    /// Give the runtime the waker of the window's event loop.
    pub(crate) fn set_waker(&mut self, waker: Box<dyn Fn() + Send>) {
        self.runtime.set_waker(waker);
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
            self.runtime.poll(&mut polled);
            if polled.is_empty() {
                return;
            }
            queue.extend(polled);
            self.run(&mut queue);
        }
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

    fn carry_out(&mut self, fx: ShellEffect, queue: &mut VecDeque<ShellEvent>) {
        if let ShellEffect::SpawnRenderer { renderer, .. } = &fx
            && let Some(memory) = self.browser.renderer_memory(*renderer)
        {
            self.runtime.attach_memory(*renderer, memory);
        }
        let Some(fx) = self.runtime.run(fx) else {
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
            ShellEffect::SetTitle(t) => self.ops.title = Some(t),
            ShellEffect::Exit => self.ops.exit = true,
            // Renderer and network effects belong to the runtime; one that comes back has no
            // other place to go.
            ShellEffect::SpawnRenderer { .. }
            | ShellEffect::ToRenderer(..)
            | ShellEffect::CloseRenderer(_)
            | ShellEffect::ToNet(_) => {}
            // Update checks, restart and "open folder" are not wired to the window yet.
            ShellEffect::System(_) => {}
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
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use patina_browser::{CHROME_H, FakeNet, ImeEvent, Size, TabContent};
    use patina_ipc::types::{InputEvent, Modifiers};
    use patina_platform::MemoryClipboard;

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

    fn driver(net: &FakeNet, clip: &SharedClipboard) -> Driver {
        let rt = InProcessRuntime::with_net(Box::new(net.clone()));
        let mut d = Driver::new(Box::new(rt), Box::new(clip.clone()));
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
            patina_ipc::codec::BoundedString::truncated("ab"),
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
            patina_ipc::codec::BoundedString::truncated("https://a.test/"),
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
            key: patina_ipc::types::Key::Character(patina_ipc::codec::BoundedString::truncated(
                "t",
            )),
            repeat: false,
            mods: Modifiers(Modifiers::CTRL),
        }));
        assert_eq!(d.browser().tabs().len(), 2);
    }

    #[test]
    fn build_id_is_stable() {
        let id = in_process_build_id();
        assert_eq!(id, in_process_build_id());
        assert_ne!(id, BuildId::default());
    }
}
