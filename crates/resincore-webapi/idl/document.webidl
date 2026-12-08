// Subset of the DOM Standard (https://dom.spec.whatwg.org/#interface-document) and of
// HTML's partial interface Document (https://html.spec.whatwg.org/#the-document-object).

[Exposed=Window]
interface Document : Node {
  readonly attribute DOMString compatMode;
  readonly attribute Element? documentElement;
  readonly attribute Element? head;
  readonly attribute Element? body;
  readonly attribute DOMString readyState;
  readonly attribute USVString URL;
  readonly attribute USVString documentURI;
  readonly attribute DOMString characterSet;
  readonly attribute DOMString contentType;

  Element? getElementById(DOMString elementId);
  Element createElement(DOMString localName);
};
