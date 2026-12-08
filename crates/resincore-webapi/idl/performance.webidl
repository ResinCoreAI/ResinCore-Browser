// Subset of High Resolution Time (https://w3c.github.io/hr-time/#the-performance-attribute).

[Exposed=Window]
interface Performance : EventTarget {
  DOMHighResTimeStamp now();
  readonly attribute DOMHighResTimeStamp timeOrigin;
};
