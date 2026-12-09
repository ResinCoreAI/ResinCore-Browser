//! [`ScriptWatch`]: what the browser sees of a renderer that may hang in script, and the
//! "stop script" button that reaches it (phase-4 design §10.4, WP-SEC).
//!
//! A renderer stuck in a loop never reads its pipe, so neither side of this uses messages.
//! The renderer counts the messages it handles ([`ScriptWatch::begin`] / [`ScriptWatch::end`]:
//! the count is odd while one runs); the browser watches the count with its own clock and
//! shows the hang bar when it stays on the same odd value for 5 s. The stop button sets
//! [`ScriptWatch::request_stop`], a flag every realm of the renderer checks at its safepoints
//! (`Runtime::set_kill_switch`). When the message finally returns the renderer turns script
//! off for the page until it is loaded again.
//!
//! In process both ends hold the same `Arc`. A renderer process keeps one for all its
//! channels and a thread copies it to and from the control words of its tile section.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// The busy count and stop flag of one renderer (thread or process).
#[derive(Debug, Default)]
pub struct ScriptWatch {
    busy: AtomicU32,
    stop: Arc<AtomicBool>,
}

impl ScriptWatch {
    /// A watch at rest.
    pub fn new() -> Arc<ScriptWatch> {
        Arc::new(ScriptWatch::default())
    }

    /// The renderer starts handling a message.
    pub fn begin(&self) {
        let n = self.busy.load(Ordering::Relaxed);
        if n % 2 == 0 {
            self.busy.store(n.wrapping_add(1), Ordering::Release);
        }
    }

    /// The renderer is done with the message.
    pub fn end(&self) {
        let n = self.busy.load(Ordering::Relaxed);
        if n % 2 == 1 {
            self.busy.store(n.wrapping_add(1), Ordering::Release);
        }
    }

    /// The count: odd while a message is being handled.
    pub fn count(&self) -> u32 {
        self.busy.load(Ordering::Acquire)
    }

    /// Set the count (the browser's copy of a renderer process's count).
    pub fn set_count(&self, n: u32) {
        self.busy.store(n, Ordering::Release);
    }

    /// The user pressed "stop script".
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Whether stop was asked for and not yet handled.
    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// Clear the stop flag; `true` if it was set.
    pub fn take_stop(&self) -> bool {
        self.stop.swap(false, Ordering::AcqRel)
    }

    /// The flag realms check at their safepoints.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_is_odd_while_busy() {
        let w = ScriptWatch::new();
        assert_eq!(w.count(), 0);
        w.begin();
        w.begin();
        assert_eq!(w.count(), 1);
        w.end();
        w.end();
        assert_eq!(w.count(), 2);
        w.request_stop();
        assert!(w.stop_flag().load(Ordering::Relaxed));
        assert!(w.take_stop());
        assert!(!w.take_stop());
    }
}
