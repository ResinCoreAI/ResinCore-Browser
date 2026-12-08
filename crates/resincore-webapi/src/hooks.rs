//! [`HostHooks`]: what a realm needs from its embedder (phase-4 design §2, §10). The
//! renderer implements it in WP-W1; tests use [`NullHooks`] or their own fakes.
//!
//! The realm owns no clock and no queue of its own: time comes from [`HostHooks::now`]
//! (for the renderer, the same animation clock that drives CSS animations, so
//! `requestAnimationFrame` and `performance.now()` agree with it), and everything that runs
//! later (timers, animation frames, tasks) is handed to the host, which calls back into the
//! realm (`WebRealm::fire_timer`, `WebRealm::run_animation_frame_callbacks`) from its event
//! loop.

/// Severity of a console message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConsoleLevel {
    /// `console.debug`
    Debug,
    /// `console.log`
    Log,
    /// `console.info`
    Info,
    /// `console.warn`
    Warn,
    /// `console.error` and failed `console.assert`
    Error,
}

/// A timer created by `setTimeout`/`setInterval` (the id scripts see).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TimerId(pub i32);

/// A task the realm asks the host to run later ([`HostHooks::queue_task`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TaskId(pub u64);

/// The task source of a queued task (HTML §8.1.7.4; the event loop orders by source).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskSource {
    /// DOM manipulation (e.g. `DOMContentLoaded`).
    DomManipulation,
    /// User interaction (input events).
    UserInteraction,
    /// Networking (`fetch`, script loads).
    Networking,
    /// Posted messages (`MessageChannel`, `postMessage`).
    PostedMessage,
    /// History traversal.
    HistoryTraversal,
}

/// A module the realm needs loaded (`import`, `<script type=module>`, phase-4 design §11).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModuleRequest {
    /// Identifies the request when the host delivers the source.
    pub id: u64,
    /// The specifier as written in the source.
    pub specifier: String,
    /// The URL of the importing script or document.
    pub referrer: String,
}

/// Why a module load could not start.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ModuleLoadError {
    /// This host does not load modules.
    Unsupported,
    /// The specifier does not resolve to a URL.
    BadSpecifier,
}

/// What a realm needs from its embedder.
///
/// Every method is called from inside script execution, so implementations must not call
/// back into the realm; they record the request and act on it from the event loop.
pub trait HostHooks: Send {
    /// Milliseconds since the document's time origin, from the host's clock (for the
    /// renderer: the animation clock). Monotonic.
    fn now(&self) -> f64;

    /// The document's time origin in milliseconds since the Unix epoch
    /// (`performance.timeOrigin`). The default is 0.
    fn time_origin(&self) -> f64 {
        0.0
    }

    /// A console message, already formatted.
    fn console(&mut self, level: ConsoleLevel, message: &str);

    /// Run timer `id` after `delay_ms` (and every `delay_ms` after that if `repeat`), by
    /// calling `WebRealm::fire_timer` from a timer task. Clamping (nesting, background
    /// tabs) is the host's job.
    fn set_timer(&mut self, id: TimerId, delay_ms: u32, repeat: bool);

    /// Forget timer `id` (cleared, or a one-shot timer that has fired).
    fn clear_timer(&mut self, id: TimerId);

    /// Animation-frame callbacks are waiting: at the next rendering opportunity, call
    /// `WebRealm::run_animation_frame_callbacks` with the frame's time.
    fn request_animation_frame(&mut self);

    /// Run task `task` later, ordered with other tasks of `source`.
    fn queue_task(&mut self, source: TaskSource, task: TaskId);

    /// Start loading a module. The default refuses (no module support).
    fn load_module(&mut self, request: &ModuleRequest) -> Result<(), ModuleLoadError> {
        let _ = request;
        Err(ModuleLoadError::Unsupported)
    }
}

/// Hooks that do nothing: the clock stands still at `time`, messages are dropped and
/// nothing scheduled ever runs. For tests and tools that only evaluate scripts.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullHooks {
    /// What [`HostHooks::now`] returns.
    pub time: f64,
}

impl HostHooks for NullHooks {
    fn now(&self) -> f64 {
        self.time
    }
    fn console(&mut self, _level: ConsoleLevel, _message: &str) {}
    fn set_timer(&mut self, _id: TimerId, _delay_ms: u32, _repeat: bool) {}
    fn clear_timer(&mut self, _id: TimerId) {}
    fn request_animation_frame(&mut self) {}
    fn queue_task(&mut self, _source: TaskSource, _task: TaskId) {}
}
