// Subset of the DOM Standard: CharacterData, Text, Comment, DocumentFragment, DocumentType
// (https://dom.spec.whatwg.org/#interface-characterdata).

[Exposed=Window]
interface CharacterData : Node {
  attribute DOMString data;
  readonly attribute unsigned long length;
  undefined appendData(DOMString data);
};

[Exposed=Window]
interface Text : CharacterData {
  readonly attribute DOMString wholeText;
};

[Exposed=Window]
interface Comment : CharacterData {
};

[Exposed=Window]
interface DocumentFragment : Node {
};

[Exposed=Window]
interface DocumentType : Node {
  readonly attribute DOMString name;
  readonly attribute DOMString publicId;
  readonly attribute DOMString systemId;
};
