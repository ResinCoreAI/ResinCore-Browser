// Subset of the DOM Standard (https://dom.spec.whatwg.org/#interface-eventtarget).
// Simplified: `options` is `any` instead of the `(AddEventListenerOptions or boolean)` union.

[Exposed=Window]
interface EventTarget {
  undefined addEventListener(DOMString type, EventListener? callback, optional any options);
  undefined removeEventListener(DOMString type, EventListener? callback, optional any options);
  boolean dispatchEvent(Event event);
};

callback interface EventListener {
  undefined handleEvent(Event event);
};
