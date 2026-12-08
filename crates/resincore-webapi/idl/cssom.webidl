// Subset of CSSOM (https://drafts.csswg.org/cssom/#the-cssstyledeclaration-interface): the
// inline style of an element. The camel-cased and dashed property attributes
// (`style.backgroundColor`, `style['background-color']`) are added by the binding layer.
// Simplified: `setProperty`'s value is `any` (null and undefined mean "").

[Exposed=Window]
interface CSSStyleDeclaration {
  attribute DOMString cssText;
  readonly attribute unsigned long length;
  DOMString item(unsigned long index);
  DOMString getPropertyValue(DOMString property);
  DOMString getPropertyPriority(DOMString property);
  undefined setProperty(DOMString property, any value, optional DOMString priority = "");
  DOMString removeProperty(DOMString property);
  attribute DOMString cssFloat;
};
