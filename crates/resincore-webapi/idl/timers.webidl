// Subset of the HTML Standard: timers
// (https://html.spec.whatwg.org/#windoworworkerglobalscope-mixin),
// microtask queuing and animation frames.
// Simplified: TimerHandler is `any` (a string handler is not compiled; it is a no-op).
// [Impl=timers] (ours, not WebIDL) names the hand-written module in src/impls/.

typedef any TimerHandler;

[Impl=timers]
interface mixin WindowOrWorkerGlobalScope {
  long setTimeout(TimerHandler handler, optional long timeout = 0, any... arguments);
  undefined clearTimeout(optional long id = 0);
  long setInterval(TimerHandler handler, optional long timeout = 0, any... arguments);
  undefined clearInterval(optional long id = 0);
  undefined queueMicrotask(VoidFunction callback);
};
Window includes WindowOrWorkerGlobalScope;

callback VoidFunction = undefined ();
callback FrameRequestCallback = undefined (DOMHighResTimeStamp time);

[Impl=timers]
interface mixin AnimationFrameProvider {
  unsigned long requestAnimationFrame(FrameRequestCallback callback);
  undefined cancelAnimationFrame(unsigned long handle);
};
Window includes AnimationFrameProvider;
