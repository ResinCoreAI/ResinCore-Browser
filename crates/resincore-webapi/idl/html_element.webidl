// Subset of the HTML Standard (https://html.spec.whatwg.org/#htmlelement) and of SVG 2
// (https://svgwg.org/svg2-draft/types.html#InterfaceSVGElement). Every HTML element without
// a more specific interface below is an HTMLElement (no HTMLUnknownElement).

[Exposed=Window]
interface HTMLElement : Element {
  attribute DOMString title;
  attribute DOMString lang;
  attribute DOMString dir;
  attribute boolean hidden;
  attribute DOMString accessKey;
  attribute boolean draggable;
  attribute DOMString contentEditable;
  readonly attribute boolean isContentEditable;
  attribute DOMString innerText;
  undefined click();
};

[Exposed=Window]
interface SVGElement : Element {
};

[Impl=html_element]
interface mixin HTMLOrSVGElement {
  attribute long tabIndex;
  undefined focus(optional any options);
  undefined blur();
};
HTMLElement includes HTMLOrSVGElement;
SVGElement includes HTMLOrSVGElement;

// Simplified: `style` is settable (it sets `cssText`, like [PutForwards=cssText]).
[Impl=html_element]
interface mixin ElementCSSInlineStyle {
  attribute any style;
};
HTMLElement includes ElementCSSInlineStyle;
SVGElement includes ElementCSSInlineStyle;
