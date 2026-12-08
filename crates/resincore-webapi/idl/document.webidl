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
  Element createElementNS(DOMString? namespace, DOMString qualifiedName);
  DocumentFragment createDocumentFragment();
  Text createTextNode(DOMString data);
  Comment createComment(DOMString data);
  Node importNode(Node node, optional boolean deep = false);
  Node adoptNode(Node node);
  Event createEvent(DOMString interface);

  // Simplified: static Arrays instead of live HTMLCollections.
  any getElementsByTagName(DOMString qualifiedName);
  any getElementsByClassName(DOMString classNames);
  any getElementsByName(DOMString elementName);

  attribute DOMString title;
  attribute DOMString dir;
  readonly attribute DOMString referrer;
  readonly attribute any defaultView;
  readonly attribute Element? currentScript;
  readonly attribute Element? activeElement;
  boolean hasFocus();
  readonly attribute boolean hidden;
  readonly attribute DOMString visibilityState;
};
