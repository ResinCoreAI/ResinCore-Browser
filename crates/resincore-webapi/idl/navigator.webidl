// Subset of the HTML Standard (https://html.spec.whatwg.org/#the-navigator-object).
// Simplified: `languages` is `any` (a frozen array) instead of `FrozenArray<DOMString>`.

[Exposed=Window]
interface Navigator {
  readonly attribute DOMString appCodeName;
  readonly attribute DOMString appName;
  readonly attribute DOMString appVersion;
  readonly attribute DOMString platform;
  readonly attribute DOMString product;
  readonly attribute DOMString productSub;
  readonly attribute DOMString userAgent;
  readonly attribute DOMString vendor;
  readonly attribute DOMString vendorSub;
  readonly attribute DOMString language;
  readonly attribute any languages;
  readonly attribute boolean onLine;
  readonly attribute boolean cookieEnabled;
  readonly attribute boolean pdfViewerEnabled;
  readonly attribute unsigned long hardwareConcurrency;
};
