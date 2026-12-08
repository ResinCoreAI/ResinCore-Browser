// Subset of the DOM Standard (https://dom.spec.whatwg.org/#interface-domtokenlist), for
// `Element.classList`.

[Exposed=Window]
interface DOMTokenList {
  readonly attribute unsigned long length;
  DOMString? item(unsigned long index);
  boolean contains(DOMString token);
  undefined add(any... tokens);
  undefined remove(any... tokens);
  boolean toggle(DOMString token, optional boolean force);
  boolean replace(DOMString token, DOMString newToken);
  attribute DOMString value;
  DOMString toString();
};
