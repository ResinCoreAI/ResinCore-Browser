// Subset of the DOM Standard (https://dom.spec.whatwg.org/#interface-element).

[Exposed=Window]
interface Element : Node {
  readonly attribute DOMString? namespaceURI;
  readonly attribute DOMString localName;
  readonly attribute DOMString tagName;

  attribute DOMString id;
  attribute DOMString className;

  boolean hasAttributes();
  // Simplified: a static Array of names instead of `attributes`.
  any getAttributeNames();
  DOMString? getAttribute(DOMString qualifiedName);
  undefined setAttribute(DOMString qualifiedName, DOMString value);
  undefined removeAttribute(DOMString qualifiedName);
  boolean hasAttribute(DOMString qualifiedName);
  DOMString? getAttributeNS(DOMString? namespace, DOMString localName);
  undefined setAttributeNS(DOMString? namespace, DOMString qualifiedName, DOMString value);
  undefined removeAttributeNS(DOMString? namespace, DOMString localName);
  boolean hasAttributeNS(DOMString? namespace, DOMString localName);
  boolean toggleAttribute(DOMString qualifiedName, optional boolean force);

  readonly attribute DOMTokenList classList;

  Element? closest(DOMString selectors);
  boolean matches(DOMString selectors);
  boolean webkitMatchesSelector(DOMString selectors);

  // Simplified: static Arrays instead of live HTMLCollections.
  any getElementsByTagName(DOMString qualifiedName);
  any getElementsByClassName(DOMString classNames);

  Element? insertAdjacentElement(DOMString where, Element element);
  undefined insertAdjacentText(DOMString where, DOMString data);

  // DOM Parsing (https://w3c.github.io/DOM-Parsing/).
  attribute DOMString innerHTML;
  attribute DOMString outerHTML;
  undefined insertAdjacentHTML(DOMString position, DOMString text);
};
