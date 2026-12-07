//! The browser's end of a renderer channel.
//!
//! [`RendererLink`] moves whole messages by value, with no references shared between the
//! ends, so it can be backed by anything that carries bytes: [`InProcessRenderer`] calls the
//! renderer role (`resincore_render::host::RendererHost`) directly (wave A, before the `Loopback`
//! codec lands); a `Loopback`-backed link encodes every message through `resincore-ipc`; wave B
//! puts a pipe behind the same trait. Tile pixels and large bodies do not travel through the
//! link: they live in the channel's [`SharedMemory`], which the link receives when it is made,
//! as a child process receives its handles at spawn.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use resincore_ipc::renderer::{FromRenderer, ToRenderer};
use resincore_ipc::types::BuildId;
use resincore_render::host::RendererHost;

use crate::memory::SharedMemory;

/// Most messages a link queues towards the browser before it drops the oldest.
pub const MAX_QUEUED: usize = 4096;

/// One renderer channel as the browser sees it.
pub trait RendererLink {
    /// Send one message to the renderer.
    fn send(&mut self, msg: ToRenderer);
    /// The next message from the renderer, if one is waiting.
    fn try_recv(&mut self) -> Option<FromRenderer>;
}

/// A renderer in this process: each message is handled by a [`RendererHost`] as it is sent,
/// and its answers wait in a queue for [`RendererLink::try_recv`].
#[derive(Debug)]
pub struct InProcessRenderer {
    host: Rc<RefCell<RendererHost>>,
    memory: SharedMemory,
    inbox: VecDeque<FromRenderer>,
}

impl InProcessRenderer {
    /// A renderer with build id `build` drawing into `memory`.
    pub fn new(build: BuildId, memory: SharedMemory) -> InProcessRenderer {
        InProcessRenderer {
            host: Rc::new(RefCell::new(RendererHost::new(build))),
            memory,
            inbox: VecDeque::new(),
        }
    }

    /// The renderer role behind this link, for tests that look at its page or counters.
    pub fn host(&self) -> Rc<RefCell<RendererHost>> {
        self.host.clone()
    }
}

impl RendererLink for InProcessRenderer {
    fn send(&mut self, msg: ToRenderer) {
        let Ok(mut host) = self.host.try_borrow_mut() else {
            return;
        };
        for m in host.handle(msg, &self.memory) {
            if self.inbox.len() >= MAX_QUEUED {
                self.inbox.pop_front();
            }
            self.inbox.push_back(m);
        }
    }

    fn try_recv(&mut self) -> Option<FromRenderer> {
        self.inbox.pop_front()
    }
}
