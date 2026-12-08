// Subset of the DOM Standard (https://dom.spec.whatwg.org/#interface-document) and of
// HTML's partial interface Document (https://html.spec.whatwg.org/#the-document-object).

[Exposed=Window]
interface Document : Node {
  readonly attribute DOMString compatMode;
  readonly attribute Element? documentElement;
  readonly attribute Element? head;
  readonly attribute Element? body;
  readonly attribute DOMString readyState;

  Element? getElementById(DOMString elementId);
  Element createElement(DOMString localName);
};
