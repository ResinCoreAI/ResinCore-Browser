// The ParentNode and ChildNode mixins of the DOM Standard
// (https://dom.spec.whatwg.org/#interface-parentnode). Simplified: `(Node or DOMString)...`
// is `any...`, `children` is a static Array.

[Impl=parent_node]
interface mixin ParentNode {
  readonly attribute any children;
  readonly attribute Element? firstElementChild;
  readonly attribute Element? lastElementChild;
  readonly attribute unsigned long childElementCount;

  undefined prepend(any... nodes);
  undefined append(any... nodes);
  undefined replaceChildren(any... nodes);

  Element? querySelector(DOMString selectors);
  any querySelectorAll(DOMString selectors);
};
Document includes ParentNode;
DocumentFragment includes ParentNode;
Element includes ParentNode;

[Impl=child_node]
interface mixin NonDocumentTypeChildNode {
  readonly attribute Element? previousElementSibling;
  readonly attribute Element? nextElementSibling;
};
Element includes NonDocumentTypeChildNode;
CharacterData includes NonDocumentTypeChildNode;

[Impl=child_node]
interface mixin ChildNode {
  undefined before(any... nodes);
  undefined after(any... nodes);
  undefined replaceWith(any... nodes);
  undefined remove();
};
DocumentType includes ChildNode;
Element includes ChildNode;
CharacterData includes ChildNode;
