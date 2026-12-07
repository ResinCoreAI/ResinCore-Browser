//! Carrying out the effects of [`Browser`](crate::Browser) that belong to renderers and the
//! network (phase-3 design §13.1). The window adapter owns a [`Runtime`]: it hands every
//! [`ShellEffect`] to [`Runtime::run`], does the ones that come back itself (window, clipboard,
//! title, exit), and feeds what [`Runtime::poll`] returns into `Browser::handle`.
//!
//! P1 status: the trait only. WP-SH writes the in-process runtime (renderers on threads over
//! `Loopback`), WP-MP the one with real processes.

use crate::event::{ShellEffect, ShellEvent};

mod in_process;
mod process;
pub use in_process::InProcessRuntime;
pub use process::{ChildFailure, ProcessRuntime, SETUP_ATTEMPTS};

/// Where renderers and the network service run.
pub trait Runtime {
    /// Carry out `effect` if it belongs to a renderer or the network (`SpawnRenderer`,
    /// `ToRenderer`, `CloseRenderer`, `ToNet`); any other effect is returned unchanged for the
    /// caller.
    fn run(&mut self, effect: ShellEffect) -> Option<ShellEffect>;

    /// Append the events that arrived since the last call (messages from renderers and the
    /// network, `RendererGone`, `NetRestarted`). Never blocks.
    fn poll(&mut self, out: &mut Vec<ShellEvent>);

    /// Called from another thread whenever an event arrives, so a sleeping event loop wakes
    /// up (the window adapter passes a closure over winit's `EventLoopProxy`).
    fn set_waker(&mut self, waker: Box<dyn Fn() + Send>);
}
