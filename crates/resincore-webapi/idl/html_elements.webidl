// Subset of the HTML Standard: the element interfaces scripts commonly touch
// (https://html.spec.whatwg.org/#elements-3). Attributes reflect content attributes.

[Exposed=Window]
interface HTMLScriptElement : HTMLElement {
  attribute USVString src;
  attribute DOMString type;
  attribute boolean noModule;
  attribute boolean async;
  attribute boolean defer;
  attribute DOMString? crossOrigin;
  attribute DOMString text;
  attribute DOMString integrity;
  attribute DOMString charset;
  attribute DOMString referrerPolicy;
};

[Exposed=Window]
interface HTMLInputElement : HTMLElement {
  attribute DOMString accept;
  attribute DOMString alt;
  attribute DOMString autocomplete;
  attribute boolean defaultChecked;
  attribute boolean checked;
  attribute boolean disabled;
  readonly attribute HTMLFormElement? form;
  attribute DOMString max;
  attribute long maxLength;
  attribute DOMString min;
  attribute boolean multiple;
  attribute DOMString name;
  attribute DOMString pattern;
  attribute DOMString placeholder;
  attribute boolean readOnly;
  attribute boolean required;
  attribute DOMString step;
  attribute DOMString type;
  attribute DOMString defaultValue;
  attribute DOMString value;
  undefined select();
};

[Exposed=Window]
interface HTMLTextAreaElement : HTMLElement {
  attribute boolean disabled;
  readonly attribute HTMLFormElement? form;
  attribute DOMString name;
  attribute DOMString placeholder;
  attribute boolean readOnly;
  attribute boolean required;
  readonly attribute DOMString type;
  attribute DOMString defaultValue;
  attribute DOMString value;
  undefined select();
};

[Exposed=Window]
interface HTMLSelectElement : HTMLElement {
  attribute boolean disabled;
  readonly attribute HTMLFormElement? form;
  attribute boolean multiple;
  attribute DOMString name;
  attribute boolean required;
  readonly attribute DOMString type;
  readonly attribute unsigned long length;
  attribute long selectedIndex;
  attribute DOMString value;
};

[Exposed=Window]
interface HTMLOptionElement : HTMLElement {
  attribute boolean disabled;
  attribute DOMString label;
  attribute boolean defaultSelected;
  attribute boolean selected;
  attribute DOMString value;
  attribute DOMString text;
  readonly attribute long index;
};

[Exposed=Window]
interface HTMLButtonElement : HTMLElement {
  attribute boolean disabled;
  readonly attribute HTMLFormElement? form;
  attribute DOMString name;
  attribute DOMString type;
  attribute DOMString value;
};

[Exposed=Window]
interface HTMLFormElement : HTMLElement {
  attribute DOMString acceptCharset;
  attribute USVString action;
  attribute DOMString enctype;
  attribute DOMString method;
  attribute DOMString name;
  attribute boolean noValidate;
  attribute DOMString target;
  undefined submit();
  undefined requestSubmit();
  undefined reset();
};

[Exposed=Window]
interface HTMLAnchorElement : HTMLElement {
  attribute DOMString target;
  attribute DOMString download;
  attribute DOMString rel;
  attribute USVString href;
  attribute DOMString text;
};

[Exposed=Window]
interface HTMLLinkElement : HTMLElement {
  attribute USVString href;
  attribute DOMString? crossOrigin;
  attribute DOMString rel;
  attribute DOMString as;
  attribute DOMString media;
  attribute DOMString type;
};

[Exposed=Window]
interface HTMLImageElement : HTMLElement {
  attribute DOMString alt;
  attribute USVString src;
  attribute USVString srcset;
  attribute DOMString sizes;
  attribute DOMString? crossOrigin;
  attribute DOMString loading;
  attribute DOMString decoding;
};

[Exposed=Window]
interface HTMLIFrameElement : HTMLElement {
  attribute USVString src;
  attribute DOMString name;
  readonly attribute any contentWindow;
};

[Exposed=Window]
interface HTMLTemplateElement : HTMLElement {
  readonly attribute DocumentFragment content;
};

[Exposed=Window]
interface HTMLStyleElement : HTMLElement {
  attribute DOMString media;
};

[Exposed=Window]
interface HTMLMetaElement : HTMLElement {
  attribute DOMString name;
  attribute DOMString httpEquiv;
  attribute DOMString content;
};

[Exposed=Window]
interface HTMLLabelElement : HTMLElement {
  attribute DOMString htmlFor;
};
