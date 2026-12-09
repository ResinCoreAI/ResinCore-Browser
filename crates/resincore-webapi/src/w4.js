// WP-W4 (phase-4 design §12.2 level W6; ADR 0033): rendering-related Web APIs written in
// JavaScript over the realm's native hooks `N` (src/w4.rs). Run once per realm after the
// WP-W3 library; `N` stays private to these closures. The gaps are listed in
// docs/design/phase-4.md §22 WP-W4.
(function (N) {
  'use strict';
  var G = globalThis;
  var tagSym = Symbol.toStringTag;

  function hide(o, name, v) {
    Object.defineProperty(o, name, { value: v, writable: true, configurable: true, enumerable: false });
  }
  function expose(name, v) { hide(G, name, v); }
  function methods(C, m) {
    var p = C.prototype;
    Object.keys(m).forEach(function (k) { hide(p, k, m[k]); });
  }
  function tag(C, name) {
    Object.defineProperty(C.prototype, tagSym, { value: name, configurable: true });
  }
  function getter(o, name, f, set) {
    Object.defineProperty(o, name, { get: f, set: set, configurable: true, enumerable: true });
  }
  function report(e) { try { N.report(e); } catch (_) { /* the report itself failed */ } }
  function domError(name, msg) { return new DOMException(msg || name, name); }
  function num(v, d) { v = Number(v); return isFinite(v) ? v : d; }

  // ---- a small listener list for objects that are not DOM nodes ----
  function Emitter() {}
  methods(Emitter, {
    addEventListener: function (type, cb, opts) {
      if (cb == null) return;
      var l = this.__l || (hide(this, '__l', {}), this.__l);
      var list = l[type] || (l[type] = []);
      var once = typeof opts === 'object' && opts !== null && !!opts.once;
      for (var i = 0; i < list.length; i++) if (list[i].cb === cb) return;
      list.push({ cb: cb, once: once });
    },
    removeEventListener: function (type, cb) {
      var list = this.__l && this.__l[type];
      if (!list) return;
      for (var i = 0; i < list.length; i++) if (list[i].cb === cb) { list.splice(i, 1); return; }
    },
    dispatchEvent: function (ev) {
      var type = ev.type;
      var list = (this.__l && this.__l[type] || []).slice();
      var on = this['on' + type];
      try { if (!('target' in ev) || ev.target == null) hide(ev, 'target', this); } catch (_) { /* native */ }
      try { hide(ev, 'currentTarget', this); } catch (_) { /* native */ }
      if (typeof on === 'function') { try { on.call(this, ev); } catch (e) { report(e); } }
      for (var i = 0; i < list.length; i++) {
        var l = list[i];
        if (l.once) this.removeEventListener(type, l.cb);
        try {
          if (typeof l.cb === 'function') l.cb.call(this, ev);
          else if (l.cb && typeof l.cb.handleEvent === 'function') l.cb.handleEvent(ev);
        } catch (e) { report(e); }
      }
      return !ev.defaultPrevented;
    }
  });
  function plainEvent(type, props) {
    var e = { type: type, bubbles: false, cancelable: false, defaultPrevented: false, timeStamp: performance.now() };
    e.preventDefault = function () { e.defaultPrevented = true; };
    e.stopPropagation = function () { };
    e.stopImmediatePropagation = function () { };
    for (var k in props) e[k] = props[k];
    return e;
  }

  // ---- posted-message tasks ----
  var tasks = new Map();
  function postTask(fn) {
    var id = N.queueTask();
    if (id) tasks.set(id, fn); else setTimeout(fn, 0);
  }

  // ---- structuredClone (HTML §2.7) ----
  function clone(v, seen) {
    if (v === null || typeof v !== 'object') {
      if (typeof v === 'function' || typeof v === 'symbol') {
        throw domError('DataCloneError', String(typeof v) + ' could not be cloned');
      }
      return v;
    }
    if (seen.has(v)) return seen.get(v);
    var out;
    if (Array.isArray(v)) {
      out = new Array(v.length); seen.set(v, out);
      for (var i = 0; i < v.length; i++) if (i in v) out[i] = clone(v[i], seen);
      return out;
    }
    if (v instanceof Date) { out = new Date(v.getTime()); seen.set(v, out); return out; }
    if (v instanceof RegExp) { out = new RegExp(v.source, v.flags); seen.set(v, out); return out; }
    if (v instanceof Map) {
      out = new Map(); seen.set(v, out);
      v.forEach(function (val, key) { out.set(clone(key, seen), clone(val, seen)); });
      return out;
    }
    if (v instanceof Set) {
      out = new Set(); seen.set(v, out);
      v.forEach(function (val) { out.add(clone(val, seen)); });
      return out;
    }
    if (typeof ArrayBuffer === 'function') {
      if (v instanceof ArrayBuffer) { out = v.slice(0); seen.set(v, out); return out; }
      if (ArrayBuffer.isView(v)) {
        var buf = clone(v.buffer, seen);
        var C = v.constructor;
        out = C === DataView ? new DataView(buf, v.byteOffset, v.byteLength)
          : new C(buf, v.byteOffset, v.length);
        seen.set(v, out); return out;
      }
    }
    if (v instanceof Error) {
      out = new Error(v.message); seen.set(v, out);
      hide(out, 'name', v.name);
      return out;
    }
    if (typeof v.nodeType === 'number' || v === G) {
      throw domError('DataCloneError', 'platform objects could not be cloned');
    }
    out = {}; seen.set(v, out);
    Object.keys(v).forEach(function (k) { out[k] = clone(v[k], seen); });
    return out;
  }
  expose('structuredClone', function structuredClone(v) {
    if (arguments.length === 0) throw new TypeError('structuredClone requires an argument');
    return clone(v, new Map());
  });

  // ---- MessageChannel / MessagePort / postMessage (HTML §9.4) ----
  function MessageEvent(type, init) {
    if (!new.target) throw new TypeError("Constructor MessageEvent requires 'new'");
    init = init || {};
    var e = new Event(String(type), init);
    Object.setPrototypeOf(e, MessageEvent.prototype);
    hide(e, 'data', init.data === undefined ? null : init.data);
    hide(e, 'origin', init.origin === undefined ? '' : String(init.origin));
    hide(e, 'lastEventId', init.lastEventId === undefined ? '' : String(init.lastEventId));
    hide(e, 'source', init.source === undefined ? null : init.source);
    hide(e, 'ports', Object.freeze((init.ports || []).slice()));
    return e;
  }
  MessageEvent.prototype = Object.create(Event.prototype);
  hide(MessageEvent.prototype, 'constructor', MessageEvent);
  tag(MessageEvent, 'MessageEvent');
  expose('MessageEvent', MessageEvent);

  function MessagePort() { throw new TypeError('Illegal constructor'); }
  MessagePort.prototype = Object.create(Emitter.prototype);
  hide(MessagePort.prototype, 'constructor', MessagePort);
  function newPort() {
    var p = Object.create(MessagePort.prototype);
    hide(p, '__q', []);
    hide(p, '__started', false);
    hide(p, '__closed', false);
    hide(p, '__other', null);
    hide(p, '__onmessage', null);
    return p;
  }
  function deliver(port) {
    if (!port.__started || port.__closed) return;
    while (port.__q.length) {
      var data = port.__q.shift();
      port.dispatchEvent(plainEvent('message', { data: data, origin: '', lastEventId: '', source: null, ports: [] }));
    }
  }
  Object.defineProperty(MessagePort.prototype, 'onmessage', {
    get: function () { return this.__onmessage; },
    set: function (f) {
      this.__onmessage = typeof f === 'function' ? f : null;
      if (this.__onmessage && !this.__started) { this.__started = true; var p = this; postTask(function () { deliver(p); }); }
    },
    configurable: true, enumerable: true
  });
  methods(MessagePort, {
    postMessage: function (data) {
      var other = this.__other;
      if (!other || this.__closed) return;
      var copy = clone(data, new Map());
      postTask(function () {
        if (other.__closed) return;
        other.__q.push(copy);
        deliver(other);
      });
    },
    start: function () {
      if (this.__started) return;
      this.__started = true;
      var p = this;
      postTask(function () { deliver(p); });
    },
    close: function () {
      this.__closed = true;
      if (this.__other) this.__other.__other = null;
      this.__other = null;
    }
  });
  // `onmessage` dispatches through the emitter's `on…` property.
  Object.defineProperty(MessagePort.prototype, 'onmessageerror', { value: null, writable: true, configurable: true });
  tag(MessagePort, 'MessagePort');
  expose('MessagePort', MessagePort);

  function MessageChannel() {
    if (!new.target) throw new TypeError("Constructor MessageChannel requires 'new'");
    var a = newPort(), b = newPort();
    a.__other = b; b.__other = a;
    hide(this, '__p1', a);
    hide(this, '__p2', b);
  }
  getter(MessageChannel.prototype, 'port1', function () { return this.__p1; });
  getter(MessageChannel.prototype, 'port2', function () { return this.__p2; });
  tag(MessageChannel, 'MessageChannel');
  expose('MessageChannel', MessageChannel);

  expose('postMessage', function postMessage(message, targetOrigin) {
    var origin = location.origin;
    if (typeof targetOrigin === 'object' && targetOrigin !== null) targetOrigin = targetOrigin.targetOrigin;
    if (targetOrigin !== undefined && targetOrigin !== '*' && targetOrigin !== '/') {
      var t;
      try { t = new URL(String(targetOrigin)).origin; } catch (e) { throw domError('SyntaxError', 'Invalid target origin'); }
      if (t !== origin) return;
    }
    var data = clone(message, new Map());
    postTask(function () {
      G.dispatchEvent(new MessageEvent('message', { data: data, origin: origin, source: G }));
    });
  });

  // ---- requestIdleCallback (Cooperative Scheduling of Background Tasks) ----
  var idle = new Map();
  var nextIdle = 1;
  expose('requestIdleCallback', function requestIdleCallback(cb, opts) {
    if (typeof cb !== 'function') throw new TypeError('callback is not a function');
    var id = nextIdle++;
    var timeout = opts && opts.timeout > 0 ? Number(opts.timeout) : 0;
    var t = setTimeout(function () {
      idle.delete(id);
      var start = performance.now();
      cb({
        didTimeout: false,
        timeRemaining: function () { return Math.max(0, 50 - (performance.now() - start)); }
      });
    }, timeout > 0 ? Math.min(timeout, 1) : 1);
    idle.set(id, t);
    return id;
  });
  expose('cancelIdleCallback', function cancelIdleCallback(id) {
    var t = idle.get(id);
    if (t !== undefined) { clearTimeout(t); idle.delete(id); }
  });

  // ---- performance additions (User Timing, PerformanceObserver) ----
  var marks = [];
  function PerformanceEntry() {}
  tag(PerformanceEntry, 'PerformanceEntry');
  function entry(name, type, start, duration, detail) {
    var e = Object.create(PerformanceEntry.prototype);
    e.name = name; e.entryType = type; e.startTime = start; e.duration = duration; e.detail = detail === undefined ? null : detail;
    e.toJSON = function () { return { name: e.name, entryType: e.entryType, startTime: e.startTime, duration: e.duration }; };
    return e;
  }
  var perfProto = Object.getPrototypeOf(performance);
  var perfExtra = {
    mark: function (name, opts) {
      var e = entry(String(name), 'mark', opts && opts.startTime !== undefined ? num(opts.startTime, 0) : performance.now(), 0, opts && opts.detail);
      if (marks.length < 10000) marks.push(e);
      return e;
    },
    measure: function (name, start, end) {
      function at(m, d) {
        if (m === undefined) return d;
        if (typeof m === 'number') return m;
        for (var i = marks.length - 1; i >= 0; i--) if (marks[i].name === m && marks[i].entryType === 'mark') return marks[i].startTime;
        throw domError('SyntaxError', "The mark '" + m + "' does not exist.");
      }
      var s, e;
      if (typeof start === 'object' && start !== null) { s = at(start.start, 0); e = at(start.end, performance.now()); }
      else { s = at(start, 0); e = at(end, performance.now()); }
      var m = entry(String(name), 'measure', s, e - s);
      if (marks.length < 10000) marks.push(m);
      return m;
    },
    clearMarks: function (name) { marks = marks.filter(function (m) { return m.entryType !== 'mark' || (name !== undefined && m.name !== name); }); },
    clearMeasures: function (name) { marks = marks.filter(function (m) { return m.entryType !== 'measure' || (name !== undefined && m.name !== name); }); },
    clearResourceTimings: function () { },
    setResourceTimingBufferSize: function () { },
    getEntries: function () { return marks.slice(); },
    getEntriesByType: function (t) { return marks.filter(function (m) { return m.entryType === t; }); },
    getEntriesByName: function (n, t) { return marks.filter(function (m) { return m.name === n && (t === undefined || m.entryType === t); }); },
    toJSON: function () { return { timeOrigin: performance.timeOrigin }; }
  };
  Object.keys(perfExtra).forEach(function (k) { if (!(k in perfProto)) hide(perfProto, k, perfExtra[k]); });
  if (!('navigation' in perfProto)) getter(perfProto, 'navigation', function () { return { type: 0, redirectCount: 0 }; });
  if (!('timing' in perfProto)) getter(perfProto, 'timing', function () { var t = performance.timeOrigin; return { navigationStart: t, fetchStart: t, responseEnd: t, domLoading: t }; });
  function PerformanceObserver(cb) {
    if (!new.target) throw new TypeError("Constructor PerformanceObserver requires 'new'");
    if (typeof cb !== 'function') throw new TypeError('callback is not a function');
  }
  methods(PerformanceObserver, { observe: function () { }, disconnect: function () { }, takeRecords: function () { return []; } });
  hide(PerformanceObserver, 'supportedEntryTypes', Object.freeze(['mark', 'measure']));
  tag(PerformanceObserver, 'PerformanceObserver');
  expose('PerformanceObserver', PerformanceObserver);
  expose('PerformanceEntry', PerformanceEntry);

  // ---- the viewport (CSSOM View §4) ----
  function vp() { return N.viewport(); }
  [['innerWidth', 0], ['innerHeight', 1], ['outerWidth', 0], ['outerHeight', 1],
    ['scrollX', 2], ['scrollY', 3], ['pageXOffset', 2], ['pageYOffset', 3], ['devicePixelRatio', 4]]
    .forEach(function (p) { getter(G, p[0], function () { return vp()[p[1]]; }); });
  ['screenX', 'screenY', 'screenLeft', 'screenTop'].forEach(function (n) { getter(G, n, function () { return 0; }); });
  var screen = Object.create(Emitter.prototype);
  getter(screen, 'width', function () { return vp()[0]; });
  getter(screen, 'height', function () { return vp()[1]; });
  getter(screen, 'availWidth', function () { return vp()[0]; });
  getter(screen, 'availHeight', function () { return vp()[1]; });
  getter(screen, 'availLeft', function () { return 0; });
  getter(screen, 'availTop', function () { return 0; });
  hide(screen, 'colorDepth', 24);
  hide(screen, 'pixelDepth', 24);
  var orientation = Object.create(Emitter.prototype);
  getter(orientation, 'type', function () { var v = vp(); return v[1] > v[0] ? 'portrait-primary' : 'landscape-primary'; });
  getter(orientation, 'angle', function () { return 0; });
  hide(screen, 'orientation', orientation);
  getter(G, 'screen', function () { return screen; });
  var visual = Object.create(Emitter.prototype);
  getter(visual, 'width', function () { return vp()[0]; });
  getter(visual, 'height', function () { return vp()[1]; });
  getter(visual, 'offsetLeft', function () { return 0; });
  getter(visual, 'offsetTop', function () { return 0; });
  getter(visual, 'pageLeft', function () { return vp()[2]; });
  getter(visual, 'pageTop', function () { return vp()[3]; });
  getter(visual, 'scale', function () { return 1; });
  getter(G, 'visualViewport', function () { return visual; });

  function scrollArgs(a, b, base) {
    var x = base[0], y = base[1];
    if (typeof a === 'object' && a !== null) {
      if (a.left !== undefined) x = num(a.left, 0) + (base.rel ? base[0] : 0);
      if (a.top !== undefined) y = num(a.top, 0) + (base.rel ? base[1] : 0);
    } else if (a !== undefined) {
      x = num(a, 0) + (base.rel ? base[0] : 0);
      y = num(b, 0) + (base.rel ? base[1] : 0);
    }
    return [x, y];
  }
  function winScroll(a, b) { var v = vp(); var p = scrollArgs(a, b, [v[2], v[3]]); N.scrollTo(p[0], p[1], null); }
  expose('scrollTo', winScroll);
  expose('scroll', winScroll);
  expose('scrollBy', function scrollBy(a, b) {
    var v = vp(); var base = [v[2], v[3]]; base.rel = true;
    var p = scrollArgs(a, b, base); N.scrollTo(p[0], p[1], null);
  });

  // ---- matchMedia (CSSOM View §4.2) ----
  var mqls = [];
  function MediaQueryList() { throw new TypeError('Illegal constructor'); }
  MediaQueryList.prototype = Object.create(Emitter.prototype);
  hide(MediaQueryList.prototype, 'constructor', MediaQueryList);
  getter(MediaQueryList.prototype, 'media', function () { return this.__media; });
  getter(MediaQueryList.prototype, 'matches', function () { return N.media(this.__media); });
  hide(MediaQueryList.prototype, 'onchange', null);
  var mqlAdd = Emitter.prototype.addEventListener;
  methods(MediaQueryList, {
    addListener: function (cb) { this.addEventListener('change', cb); },
    removeListener: function (cb) { this.removeEventListener('change', cb); },
    addEventListener: function (type, cb, opts) {
      mqlAdd.call(this, type, cb, opts);
      if (mqls.indexOf(this) < 0 && mqls.length < 10000) { this.__last = N.media(this.__media); mqls.push(this); }
    }
  });
  Object.defineProperty(MediaQueryList.prototype, 'onchange', {
    get: function () { return this.__onchange || null; },
    set: function (f) {
      hide(this, '__onchange', typeof f === 'function' ? f : null);
      if (mqls.indexOf(this) < 0 && mqls.length < 10000) { this.__last = N.media(this.__media); mqls.push(this); }
    },
    configurable: true, enumerable: true
  });
  tag(MediaQueryList, 'MediaQueryList');
  expose('MediaQueryList', MediaQueryList);
  function MediaQueryListEvent(type, init) {
    init = init || {};
    return plainEvent(String(type), { media: init.media || '', matches: !!init.matches });
  }
  expose('MediaQueryListEvent', MediaQueryListEvent);
  expose('matchMedia', function matchMedia(q) {
    if (arguments.length === 0) throw new TypeError('matchMedia requires an argument');
    var m = Object.create(MediaQueryList.prototype);
    hide(m, '__media', String(q).trim().replace(/\s+/g, ' '));
    return m;
  });

  // ---- DOMRect (Geometry Interfaces §6) ----
  function DOMRectReadOnly(x, y, w, h) {
    if (!new.target) throw new TypeError("Constructor DOMRectReadOnly requires 'new'");
    hide(this, '__r', [num(x, 0), num(y, 0), num(w, 0), num(h, 0)]);
  }
  function DOMRect(x, y, w, h) {
    if (!new.target) throw new TypeError("Constructor DOMRect requires 'new'");
    hide(this, '__r', [num(x, 0), num(y, 0), num(w, 0), num(h, 0)]);
  }
  DOMRect.prototype = Object.create(DOMRectReadOnly.prototype);
  hide(DOMRect.prototype, 'constructor', DOMRect);
  ['x', 'y', 'width', 'height'].forEach(function (n, i) {
    getter(DOMRectReadOnly.prototype, n, function () { return this.__r[i]; });
    getter(DOMRect.prototype, n, function () { return this.__r[i]; }, function (v) { this.__r[i] = num(v, 0); });
  });
  getter(DOMRectReadOnly.prototype, 'top', function () { var r = this.__r; return Math.min(r[1], r[1] + r[3]); });
  getter(DOMRectReadOnly.prototype, 'bottom', function () { var r = this.__r; return Math.max(r[1], r[1] + r[3]); });
  getter(DOMRectReadOnly.prototype, 'left', function () { var r = this.__r; return Math.min(r[0], r[0] + r[2]); });
  getter(DOMRectReadOnly.prototype, 'right', function () { var r = this.__r; return Math.max(r[0], r[0] + r[2]); });
  methods(DOMRectReadOnly, {
    toJSON: function () {
      return { x: this.x, y: this.y, width: this.width, height: this.height, top: this.top, right: this.right, bottom: this.bottom, left: this.left };
    }
  });
  hide(DOMRectReadOnly, 'fromRect', function (o) { o = o || {}; return new DOMRectReadOnly(o.x, o.y, o.width, o.height); });
  hide(DOMRect, 'fromRect', function (o) { o = o || {}; return new DOMRect(o.x, o.y, o.width, o.height); });
  tag(DOMRectReadOnly, 'DOMRectReadOnly');
  tag(DOMRect, 'DOMRect');
  expose('DOMRectReadOnly', DOMRectReadOnly);
  expose('DOMRect', DOMRect);
  function rectList(rs) {
    var l = rs.slice();
    hide(l, 'item', function (i) { return l[i] || null; });
    return l;
  }

  // ---- element geometry (CSSOM View §6, §7) ----
  var EP = Element.prototype;
  var HP = HTMLElement.prototype;
  // Geometry of `el`: { rects, border, scroll, scrollSize, parent, offset } or null.
  function geo(el) {
    var g = N.geometry(el);
    if (!g) return null;
    var flat = g[0], rects = [];
    for (var i = 0; i + 3 < flat.length; i += 4) rects.push([flat[i], flat[i + 1], flat[i + 2], flat[i + 3]]);
    return { rects: rects, border: [g[1], g[2], g[3], g[4]], scroll: [g[5], g[6]], scrollSize: [g[7], g[8]], parent: g[9], offset: [g[10], g[11]] };
  }
  function bounds(rects) {
    if (!rects.length) return [0, 0, 0, 0];
    var x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    rects.forEach(function (r) {
      x0 = Math.min(x0, r[0]); y0 = Math.min(y0, r[1]);
      x1 = Math.max(x1, r[0] + r[2]); y1 = Math.max(y1, r[1] + r[3]);
    });
    return [x0, y0, x1 - x0, y1 - y0];
  }
  function isRoot(el) { return el === document.documentElement; }
  function isBody(el) { return el === document.body; }
  hide(EP, 'getBoundingClientRect', function getBoundingClientRect() {
    var g = geo(this); var b = bounds(g ? g.rects : []);
    return new DOMRect(b[0], b[1], b[2], b[3]);
  });
  hide(EP, 'getClientRects', function getClientRects() {
    var g = geo(this);
    return rectList((g ? g.rects : []).map(function (r) { return new DOMRect(r[0], r[1], r[2], r[3]); }));
  });
  function clientSize(el, i) {
    if (isRoot(el)) return vp()[i];
    var g = geo(el); if (!g || !g.rects.length) return 0;
    var r = g.rects[0];
    return i === 0 ? Math.max(0, r[2] - g.border[1] - g.border[3]) : Math.max(0, r[3] - g.border[0] - g.border[2]);
  }
  getter(EP, 'clientWidth', function () { return Math.floor(clientSize(this, 0)); });
  getter(EP, 'clientHeight', function () { return Math.floor(clientSize(this, 1)); });
  getter(EP, 'clientTop', function () { var g = geo(this); return g && g.rects.length ? g.border[0] : 0; });
  getter(EP, 'clientLeft', function () { var g = geo(this); return g && g.rects.length ? g.border[3] : 0; });
  function scrollSize(el, i) {
    var g = geo(el);
    if (isRoot(el) || isBody(el)) {
      var b = bounds(g ? g.rects : []);
      return Math.max(vp()[i], i === 0 ? b[2] : b[3], g ? g.scrollSize[i] : 0);
    }
    if (!g) return 0;
    return Math.max(g.scrollSize[i], clientSize(el, i));
  }
  getter(EP, 'scrollWidth', function () { return Math.round(scrollSize(this, 0)); });
  getter(EP, 'scrollHeight', function () { return Math.round(scrollSize(this, 1)); });
  function scrollPos(el, i) {
    if (isRoot(el) || (isBody(el) && document.compatMode === 'BackCompat')) return vp()[2 + i];
    var g = geo(el); return g ? g.scroll[i] : 0;
  }
  function setScroll(el, x, y) {
    if (isRoot(el) || (isBody(el) && document.compatMode === 'BackCompat')) N.scrollTo(x, y, null);
    else N.scrollTo(x, y, el);
  }
  getter(EP, 'scrollTop', function () { return scrollPos(this, 1); }, function (v) { setScroll(this, scrollPos(this, 0), num(v, 0)); });
  getter(EP, 'scrollLeft', function () { return scrollPos(this, 0); }, function (v) { setScroll(this, num(v, 0), scrollPos(this, 1)); });
  function elScroll(a, b) {
    var p = scrollArgs(a, b, [scrollPos(this, 0), scrollPos(this, 1)]);
    setScroll(this, p[0], p[1]);
  }
  hide(EP, 'scrollTo', elScroll);
  hide(EP, 'scroll', elScroll);
  hide(EP, 'scrollBy', function scrollBy(a, b) {
    var base = [scrollPos(this, 0), scrollPos(this, 1)]; base.rel = true;
    var p = scrollArgs(a, b, base); setScroll(this, p[0], p[1]);
  });
  hide(EP, 'scrollIntoView', function scrollIntoView(arg) {
    var g = geo(this); if (!g || !g.rects.length) return;
    var b = bounds(g.rects), v = vp();
    var block = arg === false ? 'end' : (typeof arg === 'object' && arg && arg.block) || 'start';
    var y = v[3] + b[1];
    if (block === 'end') y = v[3] + b[1] + b[3] - v[1];
    else if (block === 'center') y = v[3] + b[1] + b[3] / 2 - v[1] / 2;
    else if (block === 'nearest') {
      if (b[1] >= 0 && b[1] + b[3] <= v[1]) return;
      y = b[1] < 0 ? v[3] + b[1] : v[3] + b[1] + b[3] - v[1];
    }
    N.scrollTo(v[2], Math.max(0, y), null);
  });
  hide(EP, 'scrollIntoViewIfNeeded', function () { EP.scrollIntoView.call(this, { block: 'nearest' }); });
  getter(HP, 'offsetParent', function () { var g = geo(this); return g ? g.parent : null; });
  getter(HP, 'offsetTop', function () { var g = geo(this); return g && g.rects.length ? Math.round(g.offset[1]) : 0; });
  getter(HP, 'offsetLeft', function () { var g = geo(this); return g && g.rects.length ? Math.round(g.offset[0]) : 0; });
  getter(HP, 'offsetWidth', function () { var g = geo(this); return g ? Math.round(bounds(g.rects)[2]) : 0; });
  getter(HP, 'offsetHeight', function () { var g = geo(this); return g ? Math.round(bounds(g.rects)[3]) : 0; });
  hide(EP, 'checkVisibility', function checkVisibility() { var g = geo(this); return !!(g && g.rects.length); });

  // ---- dataset (HTML §3.2.6.6 DOMStringMap) ----
  var datasets = new WeakMap();
  function dataAttr(prop) { return 'data-' + prop.replace(/[A-Z]/g, function (c) { return '-' + c.toLowerCase(); }); }
  function dataProp(attr) { return attr.slice(5).replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); }); }
  function datasetOf(el) {
    var d = datasets.get(el);
    if (d) return d;
    d = new Proxy(Object.create(DOMStringMap.prototype), {
      get: function (t, p) {
        if (typeof p !== 'string') return t[p];
        var v = el.getAttribute(dataAttr(p));
        return v === null ? (p in t ? t[p] : undefined) : v;
      },
      set: function (t, p, v) {
        if (typeof p !== 'string') { t[p] = v; return true; }
        if (/-[a-z]/.test(p)) throw domError('SyntaxError', "'" + p + "' is not a valid property name.");
        el.setAttribute(dataAttr(p), String(v));
        return true;
      },
      has: function (t, p) { return typeof p === 'string' ? el.hasAttribute(dataAttr(p)) : p in t; },
      deleteProperty: function (t, p) { if (typeof p === 'string') el.removeAttribute(dataAttr(p)); return true; },
      ownKeys: function () {
        return el.getAttributeNames().filter(function (n) { return n.indexOf('data-') === 0; }).map(dataProp);
      },
      getOwnPropertyDescriptor: function (t, p) {
        if (typeof p !== 'string') return undefined;
        var v = el.getAttribute(dataAttr(p));
        return v === null ? undefined : { value: v, writable: true, enumerable: true, configurable: true };
      },
      defineProperty: function (t, p, desc) {
        if (typeof p === 'string' && 'value' in desc) el.setAttribute(dataAttr(p), String(desc.value));
        return true;
      }
    });
    datasets.set(el, d);
    return d;
  }
  function DOMStringMap() { throw new TypeError('Illegal constructor'); }
  tag(DOMStringMap, 'DOMStringMap');
  expose('DOMStringMap', DOMStringMap);
  [HTMLElement.prototype, typeof SVGElement === 'function' ? SVGElement.prototype : null].forEach(function (P) {
    if (P && !Object.getOwnPropertyDescriptor(P, 'dataset')) getter(P, 'dataset', function () { return datasetOf(this); });
  });

  // ---- iteration of DOMTokenList (DOM §7.1) ----
  // The native members, which need the platform object itself as `this` (captured before
  // anything here or in the page adds methods that must see the indexed wrapper).
  var nativeTokenFns = new Set();
  if (typeof DOMTokenList === 'function') {
    Object.getOwnPropertyNames(DOMTokenList.prototype).forEach(function (n) {
      var d = Object.getOwnPropertyDescriptor(DOMTokenList.prototype, n);
      if (d && typeof d.value === 'function' && n !== 'constructor') nativeTokenFns.add(d.value);
    });
  }
  if (typeof DOMTokenList === 'function' && !DOMTokenList.prototype[Symbol.iterator]) {
    hide(DOMTokenList.prototype, Symbol.iterator, function () {
      var list = this, i = 0;
      return {
        next: function () {
          if (i < list.length) return { value: list.item(i++), done: false };
          return { value: undefined, done: true };
        },
        [Symbol.iterator]: function () { return this; }
      };
    });
    methods(DOMTokenList, {
      forEach: function (cb, thisArg) { for (var i = 0; i < this.length; i++) cb.call(thisArg, this.item(i), i, this); },
      entries: function () { var a = []; for (var i = 0; i < this.length; i++) a.push([i, this.item(i)]); return a[Symbol.iterator](); },
      keys: function () { var a = []; for (var i = 0; i < this.length; i++) a.push(i); return a[Symbol.iterator](); },
      values: function () { return this[Symbol.iterator](); }
    });
  }

  // ---- indexed access to classList (`list[0]`; core-js iterates DOM collections that way) ----
  function indexed(target) {
    var bound = new Map();
    function isIndex(p) { return typeof p === 'string' && /^(0|[1-9][0-9]*)$/.test(p); }
    return new Proxy(target, {
      get: function (t, p) {
        if (isIndex(p)) { var v = t.item(Number(p)); return v === null ? undefined : v; }
        var v2 = Reflect.get(t, p, t);
        if (typeof v2 !== 'function' || !nativeTokenFns.has(v2)) return v2;
        var b = bound.get(v2);
        if (!b) { b = v2.bind(t); bound.set(v2, b); }
        return b;
      },
      set: function (t, p, v) { return Reflect.set(t, p, v, t); },
      has: function (t, p) { return isIndex(p) ? Number(p) < t.length : p in t; },
      ownKeys: function (t) {
        var keys = [];
        for (var i = 0; i < t.length; i++) keys.push(String(i));
        return keys.concat(Reflect.ownKeys(t));
      },
      getOwnPropertyDescriptor: function (t, p) {
        if (isIndex(p)) {
          return Number(p) < t.length ? { value: t.item(Number(p)), writable: false, enumerable: true, configurable: true } : undefined;
        }
        return Reflect.getOwnPropertyDescriptor(t, p);
      }
    });
  }
  (function () {
    var d = Object.getOwnPropertyDescriptor(EP, 'classList');
    if (!d || !d.get) return;
    var lists = new WeakMap();
    getter(EP, 'classList', function () {
      var native = d.get.call(this);
      var p = lists.get(native);
      if (!p) { p = indexed(native); lists.set(native, p); }
      return p;
    }, function (v) { if (d.set) d.set.call(this, v); else this.setAttribute('class', String(v)); });
  })();

  // ---- attachShadow (DOM §4.2.2): a detached fragment, not rendered ----
  var shadows = new WeakMap();
  function ShadowRoot() { throw new TypeError('Illegal constructor'); }
  tag(ShadowRoot, 'ShadowRoot');
  expose('ShadowRoot', ShadowRoot);
  if (!EP.attachShadow) {
    hide(EP, 'attachShadow', function attachShadow(init) {
      if (!init || (init.mode !== 'open' && init.mode !== 'closed')) {
        throw new TypeError("Failed to execute 'attachShadow': The provided value is not a valid enum value of type ShadowRootMode.");
      }
      if (shadows.has(this)) throw domError('NotSupportedError', 'Shadow root cannot be created on a host which already hosts a shadow tree.');
      var root = document.createDocumentFragment();
      hide(root, 'host', this);
      hide(root, 'mode', init.mode);
      hide(root, 'delegatesFocus', !!init.delegatesFocus);
      Object.defineProperty(root, 'innerHTML', {
        get: function () { var d = document.createElement('div'); d.appendChild(root.cloneNode(true)); return d.innerHTML; },
        set: function (v) {
          while (root.firstChild) root.removeChild(root.firstChild);
          var t = document.createElement('template'); t.innerHTML = String(v);
          root.appendChild(t.content);
        },
        configurable: true
      });
      shadows.set(this, root);
      return root;
    });
    getter(EP, 'shadowRoot', function () { var r = shadows.get(this); return r && r.mode === 'open' ? r : null; });
  }

  // ---- document.getElementsByName (HTML §3.1.5) ----
  if (!Document.prototype.getElementsByName) {
    hide(Document.prototype, 'getElementsByName', function getElementsByName(name) {
      return this.querySelectorAll('[name="' + String(name).replace(/["\\]/g, '\\$&') + '"]');
    });
  }

  // ---- Error.prototype.stack (no locations; design §14.3 keeps local paths out) ----
  var STACK_TAIL = '\n    at <anonymous>';
  if (!('stack' in Error.prototype)) {
    Object.defineProperty(Error.prototype, 'stack', {
      get: function () { return String(this.name) + ': ' + String(this.message) + STACK_TAIL; },
      set: function (v) { Object.defineProperty(this, 'stack', { value: v, writable: true, configurable: true }); },
      configurable: true
    });
  }
  if (typeof Error.captureStackTrace !== 'function') {
    hide(Error, 'captureStackTrace', function captureStackTrace(o) {
      if (o !== null && typeof o === 'object') {
        Object.defineProperty(o, 'stack', { value: String(o.name || 'Error') + ': ' + String(o.message || '') + STACK_TAIL, writable: true, configurable: true });
      }
    });
  }

  // ---- Element.attributes: Attr and a live NamedNodeMap (DOM §4.9.1, §4.9.2) ----
  function Attr() { throw new TypeError('Illegal constructor'); }
  function attrOf(el, name) {
    var a = Object.create(Attr.prototype);
    hide(a, '__el', el);
    hide(a, '__name', name);
    hide(a, '__value', '');
    return a;
  }
  getter(Attr.prototype, 'name', function () { return this.__name; });
  getter(Attr.prototype, 'nodeName', function () { return this.__name; });
  getter(Attr.prototype, 'localName', function () { var n = this.__name, i = n.indexOf(':'); return i < 0 ? n : n.slice(i + 1); });
  getter(Attr.prototype, 'prefix', function () { var n = this.__name, i = n.indexOf(':'); return i < 0 ? null : n.slice(0, i); });
  getter(Attr.prototype, 'namespaceURI', function () { return null; });
  getter(Attr.prototype, 'ownerElement', function () { return this.__el; });
  getter(Attr.prototype, 'specified', function () { return true; });
  getter(Attr.prototype, 'nodeType', function () { return 2; });
  function attrValue() {
    if (this.__el) { var v = this.__el.getAttribute(this.__name); return v === null ? '' : v; }
    return this.__value;
  }
  function setAttrValue(v) {
    if (this.__el) this.__el.setAttribute(this.__name, String(v)); else this.__value = String(v);
  }
  getter(Attr.prototype, 'value', attrValue, setAttrValue);
  getter(Attr.prototype, 'nodeValue', attrValue, setAttrValue);
  getter(Attr.prototype, 'textContent', attrValue, setAttrValue);
  tag(Attr, 'Attr');
  expose('Attr', Attr);
  function NamedNodeMap() { throw new TypeError('Illegal constructor'); }
  tag(NamedNodeMap, 'NamedNodeMap');
  expose('NamedNodeMap', NamedNodeMap);
  var attrMaps = new WeakMap();
  function attributesOf(el) {
    var m = attrMaps.get(el);
    if (m) return m;
    var base = Object.create(NamedNodeMap.prototype);
    var api = {
      item: function (i) { var n = el.getAttributeNames()[i]; return n === undefined ? null : attrOf(el, n); },
      getNamedItem: function (n) { return el.hasAttribute(n) ? attrOf(el, String(n).toLowerCase()) : null; },
      getNamedItemNS: function (ns, n) { return el.hasAttribute(n) ? attrOf(el, n) : null; },
      setNamedItem: function (a) { var old = api.getNamedItem(a.name); el.setAttribute(a.name, a.value); return old; },
      setNamedItemNS: function (a) { return api.setNamedItem(a); },
      removeNamedItem: function (n) {
        var old = api.getNamedItem(n);
        if (!old) throw domError('NotFoundError', 'No item with name ' + n + ' was found.');
        var v = old.value; el.removeAttribute(n); hide(old, '__el', null); old.__value = v; return old;
      },
      removeNamedItemNS: function (ns, n) { return api.removeNamedItem(n); }
    };
    m = new Proxy(base, {
      get: function (t, p) {
        if (p === 'length') return el.getAttributeNames().length;
        if (typeof p === 'string' && /^(0|[1-9][0-9]*)$/.test(p)) return api.item(Number(p)) || undefined;
        if (p === Symbol.iterator) {
          return function () { return el.getAttributeNames().map(function (n) { return attrOf(el, n); })[Symbol.iterator](); };
        }
        if (Object.prototype.hasOwnProperty.call(api, p)) return api[p];
        if (typeof p === 'string' && p !== 'constructor' && !(p in t) && el.hasAttribute(p)) return attrOf(el, p);
        return t[p];
      },
      has: function (t, p) {
        if (p === 'length') return true;
        if (typeof p === 'string' && /^(0|[1-9][0-9]*)$/.test(p)) return Number(p) < el.getAttributeNames().length;
        return p in t || p in api;
      },
      ownKeys: function () {
        var n = el.getAttributeNames().length, keys = [];
        for (var i = 0; i < n; i++) keys.push(String(i));
        return keys;
      },
      getOwnPropertyDescriptor: function (t, p) {
        if (typeof p === 'string' && /^(0|[1-9][0-9]*)$/.test(p) && Number(p) < el.getAttributeNames().length) {
          return { value: api.item(Number(p)), writable: false, enumerable: true, configurable: true };
        }
        return undefined;
      }
    });
    attrMaps.set(el, m);
    return m;
  }
  if (!Object.getOwnPropertyDescriptor(EP, 'attributes')) {
    getter(EP, 'attributes', function () { return attributesOf(this); });
  }
  methods(Element, {
    getAttributeNode: function (n) { return this.hasAttribute(n) ? attrOf(this, String(n).toLowerCase()) : null; },
    getAttributeNodeNS: function (ns, n) { return this.hasAttribute(n) ? attrOf(this, n) : null; },
    setAttributeNode: function (a) {
      var old = this.getAttributeNode(a.name);
      this.setAttribute(a.name, a.value);
      hide(a, '__el', this);
      return old;
    },
    removeAttributeNode: function (a) {
      if (!a || !this.hasAttribute(a.name)) throw domError('NotFoundError', 'The attribute was not found.');
      var v = this.getAttribute(a.name);
      this.removeAttribute(a.name);
      if (a.__el === this) { hide(a, '__el', null); a.__value = v; }
      return a;
    }
  });
  if (typeof Document === 'function' && !Document.prototype.createAttribute) {
    hide(Document.prototype, 'createAttribute', function createAttribute(n) { return attrOf(null, String(n).toLowerCase()); });
  }

  // ---- getComputedStyle (CSSOM §9) ----
  function camel(p) { return p.replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); }); }
  function ComputedStyle() { throw new TypeError('Illegal constructor'); }
  methods(ComputedStyle, {
    getPropertyValue: function (p) { p = String(p); var v = this.__v[p.startsWith('--') ? p : p.toLowerCase()]; return v === undefined ? '' : v; },
    getPropertyPriority: function () { return ''; },
    item: function (i) { return this.__k[i] || ''; },
    setProperty: function () { throw domError('NoModificationAllowedError', 'The computed style is read-only'); },
    removeProperty: function () { throw domError('NoModificationAllowedError', 'The computed style is read-only'); }
  });
  getter(ComputedStyle.prototype, 'length', function () { return this.__k.length; });
  getter(ComputedStyle.prototype, 'cssText', function () { return ''; });
  getter(ComputedStyle.prototype, 'parentRule', function () { return null; });
  tag(ComputedStyle, 'CSSStyleDeclaration');
  expose('getComputedStyle', function getComputedStyle(el) {
    if (!(el instanceof Element)) throw new TypeError("Failed to execute 'getComputedStyle': parameter 1 is not of type 'Element'.");
    var flat = N.style(el), vals = {}, keys = [];
    var s = Object.create(ComputedStyle.prototype);
    for (var i = 0; i + 1 < flat.length; i += 2) {
      var k = flat[i], v = flat[i + 1];
      if (!(k in vals)) keys.push(k);
      vals[k] = v;
      hide(s, k, v);
      if (k.indexOf('-') > 0) hide(s, camel(k), v);
      if (k === 'float') hide(s, 'cssFloat', v);
    }
    for (var j = 0; j < keys.length; j++) hide(s, String(j), keys[j]);
    hide(s, '__v', vals);
    hide(s, '__k', keys);
    return s;
  });

  // ---- CSS namespace (CSSOM §6.6.1, css-conditional §6.1) ----
  if (typeof G.CSS !== 'object') {
    var CSSns = {};
    hide(CSSns, 'escape', function escape(s) {
      s = String(s);
      var out = '';
      for (var i = 0; i < s.length; i++) {
        var c = s.charCodeAt(i);
        if (c === 0) { out += '�'; continue; }
        if ((c >= 1 && c <= 31) || c === 127 || (i === 0 && c >= 48 && c <= 57) ||
          (i === 1 && c >= 48 && c <= 57 && s.charCodeAt(0) === 45)) { out += '\\' + c.toString(16) + ' '; continue; }
        if (i === 0 && c === 45 && s.length === 1) { out += '\\-'; continue; }
        if (c >= 128 || c === 45 || c === 95 || (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)) { out += s[i]; continue; }
        out += '\\' + s[i];
      }
      return out;
    });
    hide(CSSns, 'supports', function supports(a, b) {
      var decl = b === undefined ? String(a) : String(a) + ':' + String(b);
      var d = document.createElement('div');
      try { d.style.cssText = decl.replace(/^\(|\)$/g, ''); } catch (_) { return false; }
      return d.style.length > 0;
    });
    expose('CSS', CSSns);
  }

  // ---- Element.animate / getAnimations (no-op, design §12.2) ----
  function Animation() { throw new TypeError('Illegal constructor'); }
  Animation.prototype = Object.create(Emitter.prototype);
  hide(Animation.prototype, 'constructor', Animation);
  tag(Animation, 'Animation');
  expose('Animation', Animation);
  hide(EP, 'animate', function animate(keyframes, opts) {
    var a = Object.create(Animation.prototype);
    var id = typeof opts === 'object' && opts && opts.id ? String(opts.id) : '';
    hide(a, 'id', id);
    hide(a, 'playState', 'finished');
    hide(a, 'currentTime', null);
    hide(a, 'startTime', null);
    hide(a, 'playbackRate', 1);
    hide(a, 'pending', false);
    hide(a, 'effect', null);
    hide(a, 'timeline', null);
    hide(a, 'onfinish', null);
    hide(a, 'oncancel', null);
    hide(a, 'ready', Promise.resolve(a));
    hide(a, 'finished', Promise.resolve(a));
    ['play', 'pause', 'reverse', 'finish', 'cancel', 'commitStyles', 'persist', 'updatePlaybackRate'].forEach(function (m) { hide(a, m, function () { }); });
    setTimeout(function () { a.dispatchEvent(plainEvent('finish', { currentTime: null, timelineTime: null })); }, 0);
    return a;
  });
  hide(EP, 'getAnimations', function getAnimations() { return []; });
  hide(Document.prototype, 'getAnimations', function getAnimations() { return []; });

  // ---- DOMParser / XMLSerializer (HTML §8.5) ----
  function DOMParser() { if (!new.target) throw new TypeError("Constructor DOMParser requires 'new'"); }
  methods(DOMParser, {
    parseFromString: function (str, type) {
      type = String(type);
      if (['text/html', 'text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'].indexOf(type) < 0) {
        throw new TypeError("Failed to execute 'parseFromString': '" + type + "' is not a valid type.");
      }
      var html = document.createElement('html');
      html.innerHTML = String(str);
      var head = null, body = null;
      for (var c = html.firstElementChild; c; c = c.nextElementSibling) {
        if (c.localName === 'head') head = c;
        if (c.localName === 'body') body = c;
      }
      if (!head) { head = document.createElement('head'); html.insertBefore(head, html.firstChild); }
      if (!body) {
        body = document.createElement('body');
        while (head.nextSibling) body.appendChild(head.nextSibling);
        html.appendChild(body);
      }
      var d = Object.create(ParsedDocument.prototype);
      hide(d, 'documentElement', type === 'text/html' ? html : (body.firstElementChild || html));
      hide(d, 'head', head);
      hide(d, 'body', body);
      hide(d, 'contentType', type);
      return d;
    }
  });
  tag(DOMParser, 'DOMParser');
  expose('DOMParser', DOMParser);
  function ParsedDocument() { throw new TypeError('Illegal constructor'); }
  methods(ParsedDocument, {
    querySelector: function (s) { return this.documentElement.matches(s) ? this.documentElement : this.documentElement.querySelector(s); },
    querySelectorAll: function (s) { return this.documentElement.querySelectorAll(s); },
    getElementById: function (id) { return this.documentElement.querySelector('#' + G.CSS.escape(String(id))); },
    getElementsByTagName: function (n) { return this.documentElement.getElementsByTagName(n); },
    getElementsByClassName: function (n) { return this.documentElement.getElementsByClassName(n); },
    createElement: function (n) { return document.createElement(n); },
    createTextNode: function (t) { return document.createTextNode(t); },
    importNode: function (n, deep) { return n.cloneNode(!!deep); },
    adoptNode: function (n) { return n; }
  });
  getter(ParsedDocument.prototype, 'title', function () { var t = this.documentElement.querySelector('title'); return t ? t.textContent.trim() : ''; });
  getter(ParsedDocument.prototype, 'firstElementChild', function () { return this.documentElement; });
  getter(ParsedDocument.prototype, 'children', function () { return [this.documentElement]; });
  getter(ParsedDocument.prototype, 'nodeType', function () { return 9; });
  tag(ParsedDocument, 'Document');
  function XMLSerializer() { if (!new.target) throw new TypeError("Constructor XMLSerializer requires 'new'"); }
  methods(XMLSerializer, {
    serializeToString: function (n) {
      if (n instanceof ParsedDocument) n = n.documentElement;
      if (n && n.nodeType === 1) return n.outerHTML;
      if (n && n.nodeType === 9) return n.documentElement ? n.documentElement.outerHTML : '';
      return n && n.textContent !== undefined ? String(n.textContent || '') : '';
    }
  });
  tag(XMLSerializer, 'XMLSerializer');
  expose('XMLSerializer', XMLSerializer);

  // ---- MutationObserver (DOM §4.3) ----
  var observers = [];
  function moState(o) { return o.__mo; }
  function MutationObserver(cb) {
    if (!new.target) throw new TypeError("Constructor MutationObserver requires 'new'");
    if (typeof cb !== 'function') throw new TypeError('callback is not a function');
    hide(this, '__mo', { cb: cb, regs: [], records: [] });
  }
  function syncJournal() {
    var any = observers.some(function (o) { return moState(o).regs.length > 0; });
    N.observeMutations(any);
  }
  methods(MutationObserver, {
    observe: function (target, opts) {
      if (!(target instanceof Node)) throw new TypeError("Failed to execute 'observe': parameter 1 is not of type 'Node'.");
      opts = opts || {};
      var o = {
        childList: !!opts.childList,
        attributes: opts.attributes,
        characterData: opts.characterData,
        subtree: !!opts.subtree,
        attributeOldValue: !!opts.attributeOldValue,
        characterDataOldValue: !!opts.characterDataOldValue,
        attributeFilter: opts.attributeFilter ? Array.prototype.map.call(opts.attributeFilter, String) : null
      };
      if (o.attributes === undefined && (opts.attributeOldValue !== undefined || opts.attributeFilter !== undefined)) o.attributes = true;
      if (o.characterData === undefined && opts.characterDataOldValue !== undefined) o.characterData = true;
      o.attributes = !!o.attributes; o.characterData = !!o.characterData;
      if (!o.childList && !o.attributes && !o.characterData) {
        throw new TypeError("Failed to execute 'observe': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.");
      }
      var s = moState(this);
      var found = false;
      for (var i = 0; i < s.regs.length; i++) if (s.regs[i].node === target) { s.regs[i].opts = o; found = true; }
      if (!found) s.regs.push({ node: target, opts: o });
      if (observers.indexOf(this) < 0) observers.push(this);
      syncJournal();
    },
    disconnect: function () {
      var s = moState(this);
      s.regs = []; s.records = [];
      var i = observers.indexOf(this);
      if (i >= 0) observers.splice(i, 1);
      syncJournal();
    },
    takeRecords: function () {
      collect();
      var s = moState(this); var r = s.records; s.records = []; return r;
    }
  });
  tag(MutationObserver, 'MutationObserver');
  expose('MutationObserver', MutationObserver);
  expose('WebKitMutationObserver', MutationObserver);
  function MutationRecord() { throw new TypeError('Illegal constructor'); }
  tag(MutationRecord, 'MutationRecord');
  expose('MutationRecord', MutationRecord);
  function nodeList(a) { var l = a.slice(); hide(l, 'item', function (i) { return l[i] || null; }); return l; }
  function record(type, target, added, removed, prev, next, name, ns, old) {
    var r = Object.create(MutationRecord.prototype);
    r.type = type; r.target = target; r.addedNodes = nodeList(added); r.removedNodes = nodeList(removed);
    r.previousSibling = prev; r.nextSibling = next; r.attributeName = name; r.attributeNamespace = ns; r.oldValue = old;
    return r;
  }
  // Move journal entries into the records of interested observers.
  function collect() {
    if (!observers.length) return;
    var flat = N.takeMutations();
    for (var i = 0; i + 7 < flat.length; i += 8) {
      var kind = flat[i], target = flat[i + 1];
      var type = kind === 2 ? 'attributes' : kind === 3 ? 'characterData' : 'childList';
      for (var k = 0; k < observers.length; k++) {
        var s = moState(observers[k]);
        var opts = null;
        for (var n = target, direct = true; n && !opts; n = n.parentNode, direct = false) {
          for (var j = 0; j < s.regs.length; j++) {
            var reg = s.regs[j];
            if (reg.node !== n || (!direct && !reg.opts.subtree)) continue;
            var o = reg.opts;
            if (type === 'childList' && !o.childList) continue;
            if (type === 'characterData' && !o.characterData) continue;
            if (type === 'attributes' && (!o.attributes || (o.attributeFilter && o.attributeFilter.indexOf(flat[i + 5]) < 0))) continue;
            opts = o;
            break;
          }
        }
        if (!opts || s.records.length >= 100000) continue;
        if (type === 'childList') {
          var node = flat[i + 2];
          s.records.push(record(type, target, kind === 0 ? [node] : [], kind === 1 ? [node] : [], flat[i + 3], flat[i + 4], null, null, null));
        } else if (type === 'attributes') {
          s.records.push(record(type, target, [], [], null, null, flat[i + 5], flat[i + 6], opts.attributeOldValue ? flat[i + 7] : null));
        } else {
          s.records.push(record(type, target, [], [], null, null, null, null, null));
        }
      }
    }
  }
  function deliverMutations() {
    collect();
    observers.slice().forEach(function (ob) {
      var s = moState(ob);
      if (!s.records.length) return;
      var r = s.records; s.records = [];
      try { s.cb.call(ob, r, ob); } catch (e) { report(e); }
    });
  }

  // ---- ResizeObserver (Resize Observer §3) ----
  var resizeObservers = [];
  function ResizeObserverSize(i, b) { this.inlineSize = i; this.blockSize = b; Object.freeze(this); }
  tag(ResizeObserverSize, 'ResizeObserverSize');
  function ResizeObserverEntry() { throw new TypeError('Illegal constructor'); }
  tag(ResizeObserverEntry, 'ResizeObserverEntry');
  expose('ResizeObserverEntry', ResizeObserverEntry);
  expose('ResizeObserverSize', ResizeObserverSize);
  function ResizeObserver(cb) {
    if (!new.target) throw new TypeError("Constructor ResizeObserver requires 'new'");
    if (typeof cb !== 'function') throw new TypeError('callback is not a function');
    hide(this, '__ro', { cb: cb, targets: [] });
  }
  methods(ResizeObserver, {
    observe: function (target, opts) {
      if (!(target instanceof Element)) throw new TypeError("Failed to execute 'observe': parameter 1 is not of type 'Element'.");
      var s = this.__ro;
      var box = opts && opts.box ? String(opts.box) : 'content-box';
      for (var i = 0; i < s.targets.length; i++) if (s.targets[i].el === target) { s.targets[i].box = box; return; }
      if (s.targets.length < 100000) s.targets.push({ el: target, box: box, last: null });
      if (resizeObservers.indexOf(this) < 0) resizeObservers.push(this);
    },
    unobserve: function (target) {
      var s = this.__ro;
      s.targets = s.targets.filter(function (t) { return t.el !== target; });
    },
    disconnect: function () {
      this.__ro.targets = [];
      var i = resizeObservers.indexOf(this);
      if (i >= 0) resizeObservers.splice(i, 1);
    }
  });
  tag(ResizeObserver, 'ResizeObserver');
  expose('ResizeObserver', ResizeObserver);
  function sizes(el) {
    var cs = null;
    var g = geo(el);
    if (!g || !g.rects.length) return { border: [0, 0], content: [0, 0], pad: [0, 0] };
    var r = g.rects[0];
    var bw = r[2], bh = r[3];
    cs = getComputedStyle(el);
    function px(p) { return parseFloat(cs.getPropertyValue(p)) || 0; }
    var pl = px('padding-left'), pt = px('padding-top');
    var cw = Math.max(0, bw - g.border[1] - g.border[3] - pl - px('padding-right'));
    var ch = Math.max(0, bh - g.border[0] - g.border[2] - pt - px('padding-bottom'));
    return { border: [bw, bh], content: [cw, ch], pad: [pl, pt] };
  }
  function runResizeObservers() {
    resizeObservers.slice().forEach(function (ob) {
      var s = ob.__ro, entries = [];
      s.targets.forEach(function (t) {
        var z = sizes(t.el);
        var cur = t.box === 'border-box' ? z.border : z.content;
        if (t.last && t.last[0] === cur[0] && t.last[1] === cur[1]) return;
        t.last = cur;
        var e = Object.create(ResizeObserverEntry.prototype);
        e.target = t.el;
        e.contentRect = new DOMRectReadOnly(z.pad[0], z.pad[1], z.content[0], z.content[1]);
        e.contentBoxSize = Object.freeze([new ResizeObserverSize(z.content[0], z.content[1])]);
        e.borderBoxSize = Object.freeze([new ResizeObserverSize(z.border[0], z.border[1])]);
        e.devicePixelContentBoxSize = Object.freeze([new ResizeObserverSize(z.content[0] * vp()[4], z.content[1] * vp()[4])]);
        entries.push(e);
      });
      if (entries.length) { try { s.cb.call(ob, entries, ob); } catch (e) { report(e); } }
    });
  }

  // ---- IntersectionObserver (Intersection Observer §3) ----
  var intersectionObservers = [];
  // `rootMargin`: one to four lengths in px or %, as in the `margin` shorthand.
  function margins(m) {
    var parts = String(m === undefined ? '0px' : m).trim().split(/\s+/);
    if (parts.length > 4) parts = parts.slice(0, 4);
    if (parts[0] === '') parts = ['0px'];
    var vals = parts.map(function (p) {
      var x = /^(-?[0-9]*\.?[0-9]+)(px|%)?$/.exec(p);
      if (!x || (x[2] === undefined && Number(x[1]) !== 0)) {
        throw domError('SyntaxError', "Failed to construct 'IntersectionObserver': rootMargin must be specified in pixels or percent.");
      }
      return [Number(x[1]), x[2] === '%'];
    });
    if (vals.length === 1) return [vals[0], vals[0], vals[0], vals[0]];
    if (vals.length === 2) return [vals[0], vals[1], vals[0], vals[1]];
    if (vals.length === 3) return [vals[0], vals[1], vals[2], vals[1]];
    return vals;
  }
  function IntersectionObserverEntry(init) {
    if (!new.target) throw new TypeError("Constructor IntersectionObserverEntry requires 'new'");
    for (var k in init) this[k] = init[k];
  }
  tag(IntersectionObserverEntry, 'IntersectionObserverEntry');
  getter(IntersectionObserverEntry.prototype, 'isVisible', function () { return false; });
  expose('IntersectionObserverEntry', IntersectionObserverEntry);
  function IntersectionObserver(cb, opts) {
    if (!new.target) throw new TypeError("Constructor IntersectionObserver requires 'new'");
    if (typeof cb !== 'function') throw new TypeError('callback is not a function');
    opts = opts || {};
    var th = opts.threshold === undefined ? [0] : Array.isArray(opts.threshold) ? opts.threshold.slice() : [opts.threshold];
    th = th.map(Number);
    th.forEach(function (t) { if (!(t >= 0 && t <= 1)) throw new RangeError("Failed to construct 'IntersectionObserver': Threshold values must be numbers between 0 and 1"); });
    th.sort(function (a, b) { return a - b; });
    if (!th.length) th = [0];
    var m = margins(opts.rootMargin);
    hide(this, '__io', { cb: cb, root: opts.root || null, margin: m, thresholds: th, targets: [], queue: [] });
  }
  getter(IntersectionObserver.prototype, 'root', function () { return this.__io.root; });
  getter(IntersectionObserver.prototype, 'rootMargin', function () {
    return this.__io.margin.map(function (v) { return v[0] + (v[1] ? '%' : 'px'); }).join(' ');
  });
  getter(IntersectionObserver.prototype, 'thresholds', function () { return Object.freeze(this.__io.thresholds.slice()); });
  methods(IntersectionObserver, {
    observe: function (target) {
      if (!(target instanceof Element)) throw new TypeError("Failed to execute 'observe': parameter 1 is not of type 'Element'.");
      var s = this.__io;
      for (var i = 0; i < s.targets.length; i++) if (s.targets[i].el === target) return;
      if (s.targets.length < 100000) s.targets.push({ el: target, index: -1, inter: null });
      if (intersectionObservers.indexOf(this) < 0) intersectionObservers.push(this);
    },
    unobserve: function (target) { var s = this.__io; s.targets = s.targets.filter(function (t) { return t.el !== target; }); },
    disconnect: function () {
      this.__io.targets = [];
      var i = intersectionObservers.indexOf(this);
      if (i >= 0) intersectionObservers.splice(i, 1);
    },
    takeRecords: function () { var q = this.__io.queue; this.__io.queue = []; return q; }
  });
  tag(IntersectionObserver, 'IntersectionObserver');
  expose('IntersectionObserver', IntersectionObserver);
  function runIntersectionObservers() {
    var now = performance.now();
    intersectionObservers.slice().forEach(function (ob) {
      var s = ob.__io;
      var root;
      if (s.root) {
        var rg = geo(s.root);
        if (!rg || !rg.rects.length) root = null;
        else {
          var r0 = rg.rects[0];
          root = [r0[0] + rg.border[3], r0[1] + rg.border[0], r0[2] - rg.border[1] - rg.border[3], r0[3] - rg.border[0] - rg.border[2]];
        }
      } else {
        var v = vp(); root = [0, 0, v[0], v[1]];
      }
      if (root) {
        var m = s.margin;
        var mt = m[0][1] ? root[3] * m[0][0] / 100 : m[0][0], mr = m[1][1] ? root[2] * m[1][0] / 100 : m[1][0];
        var mb = m[2][1] ? root[3] * m[2][0] / 100 : m[2][0], ml = m[3][1] ? root[2] * m[3][0] / 100 : m[3][0];
        root = [root[0] - ml, root[1] - mt, root[2] + ml + mr, root[3] + mt + mb];
      }
      s.targets.forEach(function (t) {
        var g = t.el.isConnected ? geo(t.el) : null;
        var b = bounds(g ? g.rects : []);
        var inter = null;
        if (root && g && g.rects.length) {
          var x0 = Math.max(b[0], root[0]), y0 = Math.max(b[1], root[1]);
          var x1 = Math.min(b[0] + b[2], root[0] + root[2]), y1 = Math.min(b[1] + b[3], root[1] + root[3]);
          if (x1 >= x0 && y1 >= y0) inter = [x0, y0, x1 - x0, y1 - y0];
        }
        var isect = !!inter;
        var area = b[2] * b[3];
        var ratio = isect ? (area > 0 ? (inter[2] * inter[3]) / area : 1) : 0;
        var index = 0;
        if (isect) { while (index < s.thresholds.length && s.thresholds[index] <= ratio) index++; }
        if (index === t.index && isect === t.inter) return;
        t.index = index; t.inter = isect;
        var ir = inter || [0, 0, 0, 0];
        s.queue.push(new IntersectionObserverEntry({
          time: now,
          rootBounds: root ? new DOMRectReadOnly(root[0], root[1], root[2], root[3]) : null,
          boundingClientRect: new DOMRectReadOnly(b[0], b[1], b[2], b[3]),
          intersectionRect: new DOMRectReadOnly(ir[0], ir[1], ir[2], ir[3]),
          isIntersecting: isect,
          intersectionRatio: ratio,
          target: t.el
        }));
      });
      if (s.queue.length) {
        var q = s.queue; s.queue = [];
        try { s.cb.call(ob, q, ob); } catch (e) { report(e); }
      }
    });
  }

  // ---- the rendering update ----
  // The viewport the page started with: the first change fires `resize`.
  var lastVp = vp();
  function updateRendering() {
    var v = vp();
    if (lastVp) {
      if (v[0] !== lastVp[0] || v[1] !== lastVp[1]) {
        try { G.dispatchEvent(new Event('resize')); } catch (e) { report(e); }
      }
      if (v[2] !== lastVp[2] || v[3] !== lastVp[3]) {
        try { document.dispatchEvent(new Event('scroll', { bubbles: true })); } catch (e) { report(e); }
      }
    }
    lastVp = v;
    if (mqls.length) {
      mqls.slice().forEach(function (m) {
        var now = N.media(m.__media);
        if (now === m.__last) return;
        m.__last = now;
        var ev = plainEvent('change', { media: m.__media, matches: now, target: m, currentTarget: m });
        var list = (m.__l && m.__l.change || []).slice();
        if (typeof m.__onchange === 'function') list.unshift({ cb: m.__onchange });
        list.forEach(function (l) {
          if (l.once) m.removeEventListener('change', l.cb);
          try {
            if (typeof l.cb === 'function') l.cb.call(m, ev);
            else if (l.cb && typeof l.cb.handleEvent === 'function') l.cb.handleEvent(ev);
          } catch (e) { report(e); }
        });
      });
    }
    if (resizeObservers.length) runResizeObservers();
    if (intersectionObservers.length) runIntersectionObservers();
  }

  N.setDispatcher(function (kind, id) {
    if (kind === 0) {
      var f = tasks.get(id);
      if (f) { tasks.delete(id); try { f(); } catch (e) { report(e); } }
    } else if (kind === 1) {
      deliverMutations();
    } else if (kind === 2) {
      updateRendering();
    }
  });
})
