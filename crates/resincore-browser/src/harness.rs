//! [`BrowserHarness`]: drives a [`Browser`] with scripted events and carries out its
//! effects in process (design §5 "test harness"): renderer channels through
//! [`RendererLink`]s made by a factory, the network through a [`NetLink`], the clipboard as a
//! string. It is also the reference for what the window adapter must do with each effect.

use std::collections::BTreeMap;

use resincore_gfx::Canvas;
use resincore_ipc::codec::BoundedString;
use resincore_ipc::renderer::ToRenderer;
use resincore_ipc::types::{
    BuildId, InputEvent, IpcPoint, Key, Modifiers, MouseButton, NamedKey, RendererId, WheelMode,
};

use crate::browser::{Browser, FakeEnvironment};
use crate::event::{Command, Monotonic, ShellEffect, ShellEvent, Size, SystemRequest};
use crate::link::{InProcessRenderer, RendererLink};
use crate::memory::SharedMemory;
use crate::net::NetLink;
use crate::profile::Profile;

/// Makes the link of a new renderer from its id, its channel's shared memory and the build id.
pub type RendererFactory =
    Box<dyn FnMut(RendererId, SharedMemory, BuildId) -> Box<dyn RendererLink>>;

/// Most rounds of message passing one [`BrowserHarness::pump`] runs.
pub const MAX_PUMP_ROUNDS: usize = 100_000;

/// A browser, its renderers and its network, all in this process.
pub struct BrowserHarness {
    browser: Browser,
    links: BTreeMap<RendererId, Box<dyn RendererLink>>,
    net: Box<dyn NetLink>,
    factory: RendererFactory,
    queue: Vec<ShellEffect>,
    effects: Vec<ShellEffect>,
    sent: Vec<(RendererId, ToRenderer)>,
    clipboard: String,
    title: String,
    exited: bool,
    now: u64,
    /// The window as an adapter that honours `Redraw` keeps it.
    screen: Canvas,
    damage: Vec<resincore_render::PxRect>,
}

impl std::fmt::Debug for BrowserHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserHarness")
            .field("browser", &self.browser)
            .field("renderers", &self.links.len())
            .finish()
    }
}

/// A point in window pixels as 1/64 px.
pub fn px(x: i32, y: i32) -> IpcPoint {
    IpcPoint {
        x: x.saturating_mul(64),
        y: y.saturating_mul(64),
    }
}

impl BrowserHarness {
    /// A `size` window with in-process renderers and `net`.
    pub fn new(size: Size, net: Box<dyn NetLink>) -> BrowserHarness {
        let factory: RendererFactory =
            Box::new(|_, mem, build| Box::new(InProcessRenderer::new(build, mem)));
        BrowserHarness::with_factory(size, net, factory)
    }

    /// Like [`BrowserHarness::new`], with renderer links from `factory`.
    pub fn with_factory(
        size: Size,
        net: Box<dyn NetLink>,
        factory: RendererFactory,
    ) -> BrowserHarness {
        BrowserHarness::build(size, net, factory, Profile::ephemeral())
    }

    /// Like [`BrowserHarness::new`], on `profile` (for example `Profile::open` of a test
    /// directory). The monotonic clock starts at 0; the wall clock at the system time, moved
    /// on only by [`BrowserHarness::tick`].
    pub fn with_profile(size: Size, net: Box<dyn NetLink>, profile: Profile) -> BrowserHarness {
        let factory: RendererFactory =
            Box::new(|_, mem, build| Box::new(InProcessRenderer::new(build, mem)));
        BrowserHarness::build(size, net, factory, profile)
    }

    fn build(
        size: Size,
        net: Box<dyn NetLink>,
        factory: RendererFactory,
        profile: Profile,
    ) -> BrowserHarness {
        let env = FakeEnvironment {
            build: BuildId([0x5A; 32]),
            now: Monotonic(0),
        };
        let mut h = BrowserHarness {
            browser: Browser::new(profile, &env),
            links: BTreeMap::new(),
            net,
            factory,
            queue: Vec::new(),
            effects: Vec::new(),
            sent: Vec::new(),
            clipboard: String::new(),
            title: String::new(),
            exited: false,
            now: 0,
            screen: Canvas::default(),
            damage: Vec::new(),
        };
        h.event(ShellEvent::Resize(size));
        h
    }

    /// The browser.
    pub fn browser(&self) -> &Browser {
        &self.browser
    }

    /// The browser, mutably (to composite into a canvas of your own; send events through
    /// [`BrowserHarness::event`] so their effects are carried out).
    pub fn browser_mut(&mut self) -> &mut Browser {
        &mut self.browser
    }

    /// Effects meant for the window (redraw, cursor, title, clipboard, exit), oldest first.
    pub fn effects(&self) -> &[ShellEffect] {
        &self.effects
    }

    /// Requests for the embedder (update check, restart, open folder) so far, oldest first.
    pub fn system_requests(&self) -> Vec<SystemRequest> {
        self.effects
            .iter()
            .filter_map(|e| match e {
                ShellEffect::System(r) => Some(r.clone()),
                _ => None,
            })
            .collect()
    }

    /// Forget the recorded window effects and renderer messages.
    pub fn clear_log(&mut self) {
        self.effects.clear();
        self.sent.clear();
    }

    /// Every message delivered to a renderer link, oldest first.
    pub fn sent(&self) -> &[(RendererId, ToRenderer)] {
        &self.sent
    }

    /// The fake clipboard.
    pub fn clipboard(&self) -> &str {
        &self.clipboard
    }

    /// Set the fake clipboard.
    pub fn set_clipboard(&mut self, text: &str) {
        self.clipboard = text.to_owned();
    }

    /// The window title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Whether the browser asked to exit.
    pub fn exited(&self) -> bool {
        self.exited
    }

    /// Renderers alive.
    pub fn renderer_count(&self) -> usize {
        self.links.len()
    }

    /// Feed one event and run until nothing moves.
    pub fn event(&mut self, ev: ShellEvent) {
        let fx = self.browser.handle(ev);
        self.queue.extend(fx);
        self.pump();
    }

    /// Carry out queued effects and deliver renderer and network messages until quiet.
    pub fn pump(&mut self) {
        for _ in 0..MAX_PUMP_ROUNDS {
            let mut moved = false;
            for fx in std::mem::take(&mut self.queue) {
                moved = true;
                self.apply(fx);
            }
            let ids: Vec<RendererId> = self.links.keys().copied().collect();
            for id in ids {
                while let Some(m) = self.links.get_mut(&id).and_then(|l| l.try_recv()) {
                    moved = true;
                    let fx = self.browser.handle(ShellEvent::Renderer(id, m));
                    self.queue.extend(fx);
                }
            }
            while let Some(m) = self.net.try_recv() {
                moved = true;
                let fx = self.browser.handle(ShellEvent::Net(m));
                self.queue.extend(fx);
            }
            if !moved {
                return;
            }
        }
    }

    fn apply(&mut self, fx: ShellEffect) {
        match fx {
            ShellEffect::SpawnRenderer {
                renderer, build, ..
            } => {
                if let Some(mem) = self.browser.renderer_memory(renderer) {
                    let link = (self.factory)(renderer, mem, build);
                    self.links.insert(renderer, link);
                }
            }
            ShellEffect::ToRenderer(id, msg) => {
                if let Some(l) = self.links.get_mut(&id) {
                    self.sent.push((id, msg.clone()));
                    l.send(msg);
                }
            }
            ShellEffect::CloseRenderer(id) => {
                self.links.remove(&id);
            }
            ShellEffect::ToNet(msg) => self.net.send(msg),
            ShellEffect::ClipboardRead => {
                let text = self.clipboard.clone();
                let fx = self
                    .browser
                    .handle(ShellEvent::Command(Command::ClipboardText(text)));
                self.queue.extend(fx);
            }
            ShellEffect::ClipboardWrite(ref t) => {
                self.clipboard = t.clone();
                self.effects.push(fx);
            }
            ShellEffect::SetTitle(ref t) => {
                self.title = t.clone();
                self.effects.push(fx);
            }
            ShellEffect::Exit => {
                self.exited = true;
                self.effects.push(fx);
            }
            ShellEffect::Redraw(r) => {
                if self.damage.len() < 4096 {
                    self.damage.push(r);
                } else {
                    let s = self.browser.size();
                    self.damage = vec![resincore_render::PxRect::new(0, 0, s.width, s.height)];
                }
                self.effects.push(fx);
            }
            other => self.effects.push(other),
        }
    }

    /// Run a command.
    pub fn command(&mut self, c: Command) {
        self.event(ShellEvent::Command(c));
    }

    /// Primary click (down and up) at window pixel (`x`, `y`).
    pub fn click(&mut self, x: i32, y: i32) {
        let mods = Modifiers::default();
        self.event(ShellEvent::Input(InputEvent::PointerDown {
            pos: px(x, y),
            button: MouseButton::Primary,
            click_count: 1,
            mods,
        }));
        self.event(ShellEvent::Input(InputEvent::PointerUp {
            pos: px(x, y),
            button: MouseButton::Primary,
            mods,
        }));
    }

    /// Drag with the primary button from (`x0`, `y0`) to (`x1`, `y1`) in `steps` moves.
    pub fn drag(&mut self, from: (i32, i32), to: (i32, i32), steps: i32) {
        let mods = Modifiers::default();
        self.event(ShellEvent::Input(InputEvent::PointerDown {
            pos: px(from.0, from.1),
            button: MouseButton::Primary,
            click_count: 1,
            mods,
        }));
        let steps = steps.max(1);
        for i in 1..=steps {
            let x = from.0 + (to.0 - from.0) * i / steps;
            let y = from.1 + (to.1 - from.1) * i / steps;
            self.event(ShellEvent::Input(InputEvent::PointerMove {
                pos: px(x, y),
                buttons: 1,
                mods,
            }));
        }
        self.event(ShellEvent::Input(InputEvent::PointerUp {
            pos: px(to.0, to.1),
            button: MouseButton::Primary,
            mods,
        }));
    }

    /// Wheel by `dy` pixels at window pixel (`x`, `y`).
    pub fn wheel(&mut self, x: i32, y: i32, dy: i32) {
        self.event(ShellEvent::Input(InputEvent::Wheel {
            pos: px(x, y),
            delta_x: 0,
            delta_y: dy.saturating_mul(64),
            mode: WheelMode::Pixel,
            mods: Modifiers::default(),
        }));
    }

    /// Press a named key with modifier bits `mods`.
    pub fn key(&mut self, key: NamedKey, mods: u8) {
        self.event(ShellEvent::Input(InputEvent::KeyDown {
            key: Key::Named(key),
            repeat: false,
            mods: Modifiers(mods),
        }));
    }

    /// Press a character key (`"t"`) with modifier bits `mods` (a shortcut).
    pub fn chord(&mut self, c: &str, mods: u8) {
        self.event(ShellEvent::Input(InputEvent::KeyDown {
            key: Key::Character(BoundedString::truncated(c)),
            repeat: false,
            mods: Modifiers(mods),
        }));
    }

    /// Type text (as the keyboard layout commits it).
    pub fn type_text(&mut self, text: &str) {
        self.event(ShellEvent::Input(InputEvent::Text(
            BoundedString::truncated(text),
        )));
    }

    /// Advance the clock by `ms`.
    pub fn tick(&mut self, ms: u64) {
        self.now = self.now.saturating_add(ms);
        self.event(ShellEvent::Tick(Monotonic(self.now)));
    }

    /// The window as a window adapter would show it: a canvas kept between calls on which
    /// only the `Redraw` rectangles since the last call are composited (all of it after a
    /// size change). Equal to [`BrowserHarness::frame`] unless a `Redraw` is missing.
    pub fn screen(&mut self) -> Canvas {
        let s = self.browser.size();
        if (self.screen.width, self.screen.height) != (s.width, s.height) {
            self.screen = Canvas::new(s.width, s.height).unwrap_or_default();
            self.damage = vec![resincore_render::PxRect::new(0, 0, s.width, s.height)];
        }
        for r in std::mem::take(&mut self.damage) {
            self.browser.composite(&mut self.screen, r);
        }
        self.screen.clone()
    }

    /// The whole window, composited.
    pub fn frame(&mut self) -> Canvas {
        let s = self.browser.size();
        let mut c = Canvas::new(s.width, s.height).unwrap_or_default();
        self.browser.composite(
            &mut c,
            resincore_render::PxRect::new(0, 0, s.width, s.height),
        );
        c
    }
}
