// Subset of UI Events (https://w3c.github.io/uievents/) and of the DOM Standard's
// CustomEvent. Simplified: the init dictionaries repeat their parents' members (the
// generator has no dictionary inheritance).

[Exposed=Window]
interface CustomEvent : Event {
  constructor(DOMString type, optional CustomEventInit eventInitDict = {});
  readonly attribute any detail;
  undefined initCustomEvent(DOMString type, optional boolean bubbles = false, optional boolean cancelable = false, optional any detail);
};

dictionary CustomEventInit {
  boolean bubbles = false;
  boolean cancelable = false;
  boolean composed = false;
  any detail;
};

[Exposed=Window]
interface UIEvent : Event {
  constructor(DOMString type, optional UIEventInit eventInitDict = {});
  readonly attribute any view;
  readonly attribute long detail;
  readonly attribute unsigned long which;
};

dictionary UIEventInit {
  boolean bubbles = false;
  boolean cancelable = false;
  boolean composed = false;
  any view;
  long detail = 0;
};

[Exposed=Window]
interface MouseEvent : UIEvent {
  constructor(DOMString type, optional MouseEventInit eventInitDict = {});
  readonly attribute double screenX;
  readonly attribute double screenY;
  readonly attribute double clientX;
  readonly attribute double clientY;
  readonly attribute double pageX;
  readonly attribute double pageY;
  readonly attribute double offsetX;
  readonly attribute double offsetY;
  readonly attribute double x;
  readonly attribute double y;
  readonly attribute double movementX;
  readonly attribute double movementY;
  readonly attribute boolean ctrlKey;
  readonly attribute boolean shiftKey;
  readonly attribute boolean altKey;
  readonly attribute boolean metaKey;
  readonly attribute long button;
  readonly attribute unsigned short buttons;
  readonly attribute EventTarget? relatedTarget;
  boolean getModifierState(DOMString keyArg);
};

dictionary MouseEventInit {
  boolean bubbles = false;
  boolean cancelable = false;
  boolean composed = false;
  any view;
  long detail = 0;
  unrestricted double screenX = 0;
  unrestricted double screenY = 0;
  unrestricted double clientX = 0;
  unrestricted double clientY = 0;
  unrestricted double movementX = 0;
  unrestricted double movementY = 0;
  boolean ctrlKey = false;
  boolean shiftKey = false;
  boolean altKey = false;
  boolean metaKey = false;
  long button = 0;
  unsigned short buttons = 0;
  EventTarget? relatedTarget = null;
};

[Exposed=Window]
interface PointerEvent : MouseEvent {
  constructor(DOMString type, optional PointerEventInit eventInitDict = {});
  readonly attribute long pointerId;
  readonly attribute double width;
  readonly attribute double height;
  readonly attribute double pressure;
  readonly attribute DOMString pointerType;
  readonly attribute boolean isPrimary;
};

dictionary PointerEventInit {
  boolean bubbles = false;
  boolean cancelable = false;
  boolean composed = false;
  any view;
  long detail = 0;
  unrestricted double screenX = 0;
  unrestricted double screenY = 0;
  unrestricted double clientX = 0;
  unrestricted double clientY = 0;
  unrestricted double movementX = 0;
  unrestricted double movementY = 0;
  boolean ctrlKey = false;
  boolean shiftKey = false;
  boolean altKey = false;
  boolean metaKey = false;
  long button = 0;
  unsigned short buttons = 0;
  EventTarget? relatedTarget = null;
  long pointerId = 0;
  unrestricted double width = 1;
  unrestricted double height = 1;
  unrestricted double pressure = 0;
  DOMString pointerType = "";
  boolean isPrimary = false;
};

[Exposed=Window]
interface WheelEvent : MouseEvent {
  constructor(DOMString type, optional WheelEventInit eventInitDict = {});
  const unsigned long DOM_DELTA_PIXEL = 0x00;
  const unsigned long DOM_DELTA_LINE = 0x01;
  const unsigned long DOM_DELTA_PAGE = 0x02;
  readonly attribute double deltaX;
  readonly attribute double deltaY;
  readonly attribute double deltaZ;
  readonly attribute unsigned long deltaMode;
};

dictionary WheelEventInit {
  boolean bubbles = false;
  boolean cancelable = false;
  boolean composed = false;
  any view;
  long detail = 0;
  unrestricted double screenX = 0;
  unrestricted double screenY = 0;
  unrestricted double clientX = 0;
  unrestricted double clientY = 0;
  unrestricted double movementX = 0;
  unrestricted double movementY = 0;
  boolean ctrlKey = false;
  boolean shiftKey = false;
  boolean altKey = false;
  boolean metaKey = false;
  long button = 0;
  unsigned short buttons = 0;
  EventTarget? relatedTarget = null;
  unrestricted double deltaX = 0;
  unrestricted double deltaY = 0;
  unrestricted double deltaZ = 0;
  unsigned long deltaMode = 0;
};

[Exposed=Window]
interface KeyboardEvent : UIEvent {
  constructor(DOMString type, optional KeyboardEventInit eventInitDict = {});
  const unsigned long DOM_KEY_LOCATION_STANDARD = 0x00;
  const unsigned long DOM_KEY_LOCATION_LEFT = 0x01;
  const unsigned long DOM_KEY_LOCATION_RIGHT = 0x02;
  const unsigned long DOM_KEY_LOCATION_NUMPAD = 0x03;
  readonly attribute DOMString key;
  readonly attribute DOMString code;
  readonly attribute unsigned long location;
  readonly attribute boolean ctrlKey;
  readonly attribute boolean shiftKey;
  readonly attribute boolean altKey;
  readonly attribute boolean metaKey;
  readonly attribute boolean repeat;
  readonly attribute boolean isComposing;
  readonly attribute unsigned long charCode;
  readonly attribute unsigned long keyCode;
  boolean getModifierState(DOMString keyArg);
};

dictionary KeyboardEventInit {
  boolean bubbles = false;
  boolean cancelable = false;
  boolean composed = false;
  any view;
  long detail = 0;
  DOMString key = "";
  DOMString code = "";
  unsigned long location = 0;
  boolean ctrlKey = false;
  boolean shiftKey = false;
  boolean altKey = false;
  boolean metaKey = false;
  boolean repeat = false;
  boolean isComposing = false;
  unsigned long charCode = 0;
  unsigned long keyCode = 0;
};

[Exposed=Window]
interface FocusEvent : UIEvent {
  constructor(DOMString type, optional FocusEventInit eventInitDict = {});
  readonly attribute EventTarget? relatedTarget;
};

dictionary FocusEventInit {
  boolean bubbles = false;
  boolean cancelable = false;
  boolean composed = false;
  any view;
  long detail = 0;
  EventTarget? relatedTarget = null;
};

[Exposed=Window]
interface InputEvent : UIEvent {
  constructor(DOMString type, optional InputEventInit eventInitDict = {});
  readonly attribute DOMString? data;
  readonly attribute boolean isComposing;
  readonly attribute DOMString inputType;
};

dictionary InputEventInit {
  boolean bubbles = false;
  boolean cancelable = false;
  boolean composed = false;
  any view;
  long detail = 0;
  DOMString? data = null;
  boolean isComposing = false;
  DOMString inputType = "";
};
