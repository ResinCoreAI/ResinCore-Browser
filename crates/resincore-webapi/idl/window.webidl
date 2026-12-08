// Subset of the HTML Standard (https://html.spec.whatwg.org/#the-window-object).

[Global=Window, Exposed=Window, LegacyUnenumerableNamedProperties]
interface Window : EventTarget {
  [LegacyUnforgeable] readonly attribute Window window;
  [Replaceable] readonly attribute Window self;
  [LegacyUnforgeable] readonly attribute Document document;
  [LegacyUnforgeable] readonly attribute Location location;
  [Replaceable] readonly attribute Navigator navigator;
  [Replaceable] readonly attribute Performance performance;
};
