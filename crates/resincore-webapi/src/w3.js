// WP-W3 (phase-4 design §12; ADR 0032): the Web API library written in JavaScript over the
// realm's native hooks `N` (src/w3.rs). Run once per realm, before any page script; `N`
// stays private to these closures. Everything here follows the WHATWG specs (URL,
// Encoding, Fetch, Streams, XHR, HTML storage/history, DOM AbortController) in a
// simplified form; the gaps are listed in docs/design/phase-4.md §22 WP-W3.
(function (N) {
  'use strict';
  var G = globalThis;
  var hasBytes = typeof Uint8Array === 'function';
  var iterSym = Symbol.iterator;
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
  function getter(C, name, f, set) {
    Object.defineProperty(C.prototype, name, { get: f, set: set, configurable: true, enumerable: true });
  }
  function toBytes(arr) { return hasBytes ? new Uint8Array(arr) : arr; }
  // Bytes of a BufferSource (or an array of numbers) as an array-like of octets.
  function bytesOf(v) {
    if (typeof ArrayBuffer === 'function') {
      if (v instanceof ArrayBuffer) return new Uint8Array(v);
      if (ArrayBuffer.isView && ArrayBuffer.isView(v)) return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
    }
    if (Array.isArray(v)) return v;
    return null;
  }
  function arrayBufferOf(arr) {
    if (typeof ArrayBuffer !== 'function') return toBytes(arr);
    var u = new Uint8Array(arr);
    return u.buffer;
  }
  function plainArray(a) {
    var out = new Array(a.length);
    for (var i = 0; i < a.length; i++) out[i] = a[i] & 255;
    return out;
  }

  // ---- DOMException ----
  var CODES = {
    IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5,
    NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11,
    SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15,
    SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21,
    QuotaExceededError: 22, TimeoutError: 23, DataCloneError: 25
  };
  function DOMException(message, name) {
    if (!new.target) throw new TypeError("Constructor DOMException requires 'new'");
    var e = Reflect.construct(Error, [message === undefined ? '' : String(message)], new.target);
    hide(e, 'name', name === undefined ? 'Error' : String(name));
    return e;
  }
  DOMException.prototype = Object.create(Error.prototype);
  hide(DOMException.prototype, 'constructor', DOMException);
  getter(DOMException, 'code', function () { return CODES[this.name] || 0; });
  Object.keys(CODES).forEach(function (k) {
    var c = k.replace(/Error$/, '').replace(/([a-z])([A-Z])/g, '$1_$2').toUpperCase() + '_ERR';
    Object.defineProperty(DOMException, c, { value: CODES[k], enumerable: true });
  });
  expose('DOMException', DOMException);
  function domError(name, msg) { return new DOMException(msg || name, name); }

  // ---- a small listener list (for objects the native EventTarget cannot back) ----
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
      var h = this['on' + type];
      var list = ((this.__l && this.__l[type]) || []).slice();
      try { Object.defineProperty(ev, 'target', { value: this, configurable: true }); } catch (e) { }
      try { Object.defineProperty(ev, 'currentTarget', { value: this, configurable: true }); } catch (e) { }
      if (typeof h === 'function') call(h, this, ev);
      for (var i = 0; i < list.length; i++) {
        var x = list[i];
        if (x.once) this.removeEventListener(type, x.cb);
        if (typeof x.cb === 'function') call(x.cb, this, ev);
        else if (x.cb && typeof x.cb.handleEvent === 'function') call(x.cb.handleEvent, x.cb, ev);
      }
      return !ev.defaultPrevented;
    }
  });
  // A listener that throws is reported, not propagated (DOM "inner invoke").
  function call(f, self, ev) {
    try { f.call(self, ev); } catch (e) { N.report(e); }
  }
  function simpleEvent(type) { return new Event(type); }

  // ---- percent-encoding and form encoding ----
  function utf8(s) { return N.encode(String(s)); }
  function decodeBytes(b, fatal) { return N.decode(plainArray(b), !!fatal); }
  function percentDecode(s) {
    if (s.indexOf('%') < 0) return s;
    var bytes = [];
    var enc = utf8(s);
    for (var i = 0; i < enc.length; i++) {
      var c = enc[i];
      if (c === 37 && i + 2 < enc.length) {
        var h = parseInt(String.fromCharCode(enc[i + 1], enc[i + 2]), 16);
        if (h === h && /^[0-9A-Fa-f]{2}$/.test(String.fromCharCode(enc[i + 1], enc[i + 2]))) {
          bytes.push(h); i += 2; continue;
        }
      }
      bytes.push(c);
    }
    return N.decode(bytes, false);
  }
  var HEX = '0123456789ABCDEF';
  function formEncode(s) {
    var b = utf8(s), out = '';
    for (var i = 0; i < b.length; i++) {
      var c = b[i];
      if (c === 32) out += '+';
      else if ((c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122) ||
        c === 42 || c === 45 || c === 46 || c === 95) out += String.fromCharCode(c);
      else out += '%' + HEX[c >> 4] + HEX[c & 15];
    }
    return out;
  }
  function formParse(s) {
    var out = [];
    if (s === '') return out;
    s.split('&').forEach(function (part) {
      if (part === '') return;
      var i = part.indexOf('=');
      var name = i < 0 ? part : part.slice(0, i);
      var value = i < 0 ? '' : part.slice(i + 1);
      out.push([percentDecode(name.replace(/\+/g, ' ')), percentDecode(value.replace(/\+/g, ' '))]);
    });
    return out;
  }
  // USVString conversion: lone surrogates become U+FFFD.
  function usv(v) {
    var s = String(v);
    return s.replace(/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(^|[^\uD800-\uDBFF])[\uDC00-\uDFFF]/g, function (m, pre) {
      return (pre === undefined ? '' : pre) + '�';
    });
  }

  // ---- iterators over a snapshot ----
  function listIterator(items, kind, name) {
    var i = 0;
    var it = {
      next: function () {
        if (i >= items.length) return { value: undefined, done: true };
        var e = items[i++];
        return { value: kind === 'key' ? e[0] : kind === 'value' ? e[1] : [e[0], e[1]], done: false };
      }
    };
    it[iterSym] = function () { return this; };
    it[tagSym] = name + ' Iterator';
    return it;
  }

  // ---- URLSearchParams ----
  var SP = new WeakMap();
  function URLSearchParams(init) {
    if (!new.target) throw new TypeError("Constructor URLSearchParams requires 'new'");
    var list = [];
    if (init instanceof URLSearchParams) list = SP.get(init).list.map(function (e) { return e.slice(); });
    else if (init !== undefined && init !== null && typeof init === 'object') {
      if (typeof init[iterSym] === 'function') {
        for (var p of init) {
          var pair = Array.from(p);
          if (pair.length !== 2) throw new TypeError('Each pair must have exactly two items');
          list.push([usv(pair[0]), usv(pair[1])]);
        }
      } else {
        Object.keys(init).forEach(function (k) { list.push([usv(k), usv(init[k])]); });
      }
    } else if (init !== undefined) {
      var s = usv(init);
      if (s.charAt(0) === '?') s = s.slice(1);
      list = formParse(s);
    }
    SP.set(this, { list: list, url: null });
  }
  function sp(o) {
    var s = SP.get(o);
    if (!s) throw new TypeError('Illegal invocation');
    return s;
  }
  function spUpdate(s) {
    if (s.url) urlSetQuery(s.url, serializeParams(s.list));
  }
  function serializeParams(list) {
    return list.map(function (e) { return formEncode(e[0]) + '=' + formEncode(e[1]); }).join('&');
  }
  methods(URLSearchParams, {
    append: function (n, v) { var s = sp(this); s.list.push([usv(n), usv(v)]); spUpdate(s); },
    'delete': function (n, v) {
      var s = sp(this); n = usv(n);
      var hasV = arguments.length > 1 && v !== undefined; if (hasV) v = usv(v);
      s.list = s.list.filter(function (e) { return !(e[0] === n && (!hasV || e[1] === v)); });
      spUpdate(s);
    },
    get: function (n) {
      n = usv(n);
      var l = sp(this).list;
      for (var i = 0; i < l.length; i++) if (l[i][0] === n) return l[i][1];
      return null;
    },
    getAll: function (n) {
      n = usv(n);
      return sp(this).list.filter(function (e) { return e[0] === n; }).map(function (e) { return e[1]; });
    },
    has: function (n, v) {
      n = usv(n);
      var hasV = arguments.length > 1 && v !== undefined; if (hasV) v = usv(v);
      return sp(this).list.some(function (e) { return e[0] === n && (!hasV || e[1] === v); });
    },
    set: function (n, v) {
      var s = sp(this); n = usv(n); v = usv(v);
      var found = false, out = [];
      s.list.forEach(function (e) {
        if (e[0] !== n) out.push(e);
        else if (!found) { found = true; out.push([n, v]); }
      });
      if (!found) out.push([n, v]);
      s.list = out; spUpdate(s);
    },
    sort: function () {
      var s = sp(this);
      s.list = s.list.map(function (e, i) { return [e, i]; }).sort(function (a, b) {
        return a[0][0] < b[0][0] ? -1 : a[0][0] > b[0][0] ? 1 : a[1] - b[1];
      }).map(function (x) { return x[0]; });
      spUpdate(s);
    },
    toString: function () { return serializeParams(sp(this).list); },
    forEach: function (cb, thisArg) {
      var l = sp(this).list;
      for (var i = 0; i < l.length; i++) cb.call(thisArg, l[i][1], l[i][0], this);
    },
    keys: function () { return listIterator(sp(this).list.slice(), 'key', 'URLSearchParams'); },
    values: function () { return listIterator(sp(this).list.slice(), 'value', 'URLSearchParams'); },
    entries: function () { return listIterator(sp(this).list.slice(), 'both', 'URLSearchParams'); }
  });
  hide(URLSearchParams.prototype, iterSym, URLSearchParams.prototype.entries);
  getter(URLSearchParams, 'size', function () { return sp(this).list.length; });
  tag(URLSearchParams, 'URLSearchParams');
  expose('URLSearchParams', URLSearchParams);

  // ---- URL ----
  var UR = new WeakMap();
  var PARTS = ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'];
  function parseURL(input, base) {
    var r = N.url(usv(input), base === undefined ? undefined : usv(base));
    if (!r) return null;
    var o = {};
    PARTS.forEach(function (k, i) { o[k] = r[i]; });
    return o;
  }
  function URL(url, base) {
    if (!new.target) throw new TypeError("Constructor URL requires 'new'");
    var p = parseURL(url, base);
    if (!p) throw new TypeError("Failed to construct 'URL': Invalid URL");
    var params = new URLSearchParams(p.search);
    var st = { p: p, params: params };
    UR.set(this, st);
    SP.get(params).url = this;
  }
  function ur(o) {
    var s = UR.get(o);
    if (!s) throw new TypeError('Illegal invocation');
    return s;
  }
  function rebuild(p, change) {
    var q = Object.assign({}, p, change);
    var auth = p.href.slice(p.protocol.length, p.protocol.length + 2) === '//';
    var s = q.protocol;
    if (auth || q.host) {
      s += '//';
      if (q.username || q.password) s += q.username + (q.password ? ':' + q.password : '') + '@';
      s += q.host;
    }
    return s + q.pathname + q.search + q.hash;
  }
  function urlReparse(u, href) {
    var st = ur(u);
    var p = parseURL(href);
    if (!p) return false;
    st.p = p;
    SP.get(st.params).list = formParse(p.search.slice(1));
    return true;
  }
  function urlSetQuery(u, q) {
    var st = ur(u);
    var p = parseURL(rebuild(st.p, { search: q === '' ? '' : '?' + q }));
    if (p) st.p = p;
  }
  PARTS.forEach(function (k) {
    getter(URL, k, function () { return ur(this).p[k]; }, k === 'origin' ? undefined : function (v) {
      var st = ur(this);
      v = usv(v);
      if (k === 'href') {
        if (!urlReparse(this, v)) throw new TypeError("Failed to set the 'href' property on 'URL': Invalid URL");
        return;
      }
      var ch = {};
      if (k === 'protocol') ch.protocol = v.replace(/:.*$/, '') + ':';
      else if (k === 'search') ch.search = v === '' ? '' : (v.charAt(0) === '?' ? v : '?' + v);
      else if (k === 'hash') ch.hash = v === '' ? '' : (v.charAt(0) === '#' ? v : '#' + v);
      else if (k === 'pathname') ch.pathname = v.charAt(0) === '/' || !st.p.host ? v : '/' + v;
      else if (k === 'hostname') ch.host = v + (st.p.port ? ':' + st.p.port : '');
      else if (k === 'port') ch.host = st.p.hostname + (v === '' ? '' : ':' + v);
      else ch[k] = v;
      urlReparse(this, rebuild(st.p, ch));
    });
  });
  getter(URL, 'searchParams', function () { return ur(this).params; });
  methods(URL, {
    toString: function () { return ur(this).p.href; },
    toJSON: function () { return ur(this).p.href; }
  });
  hide(URL, 'canParse', function (url, base) { return parseURL(url, base) !== null; });
  hide(URL, 'parse', function (url, base) {
    try { return new URL(url, base); } catch (e) { return null; }
  });
  hide(URL, 'createObjectURL', function () { throw domError('NotSupportedError', 'Blob URLs are not supported'); });
  hide(URL, 'revokeObjectURL', function () { });
  tag(URL, 'URL');
  expose('URL', URL);
  expose('webkitURL', URL);
  function docURL() { return N.docURL(); }
  function resolve(u) {
    var p = parseURL(u, docURL());
    if (!p) throw new TypeError('Invalid URL: ' + u);
    return p.href;
  }

  // ---- Encoding ----
  var UTF8 = ['utf-8', 'utf8', 'unicode-1-1-utf-8', 'unicode11utf8', 'unicode20utf8', 'x-unicode20utf8'];
  var LATIN1 = ['latin1', 'iso-8859-1', 'iso8859-1', 'l1', 'ascii', 'us-ascii', 'windows-1252', 'cp1252', 'x-cp1252'];
  function TextEncoder() {
    if (!new.target) throw new TypeError("Constructor TextEncoder requires 'new'");
  }
  getter(TextEncoder, 'encoding', function () { return 'utf-8'; });
  methods(TextEncoder, {
    encode: function (s) { return toBytes(utf8(s === undefined ? '' : usv(s))); },
    encodeInto: function (s, dest) {
      s = usv(s);
      var read = 0, written = 0;
      for (var ch of s) {
        var b = utf8(ch);
        if (written + b.length > dest.length) break;
        for (var i = 0; i < b.length; i++) dest[written + i] = b[i];
        written += b.length;
        read += ch.length;
      }
      return { read: read, written: written };
    }
  });
  tag(TextEncoder, 'TextEncoder');
  expose('TextEncoder', TextEncoder);

  var TD = new WeakMap();
  function TextDecoder(label, opts) {
    if (!new.target) throw new TypeError("Constructor TextDecoder requires 'new'");
    var l = label === undefined ? 'utf-8' : String(label).trim().toLowerCase();
    var enc;
    if (UTF8.indexOf(l) >= 0) enc = 'utf-8';
    else if (LATIN1.indexOf(l) >= 0) enc = 'windows-1252';
    else if (l === 'utf-16le' || l === 'utf-16') enc = 'utf-16le';
    else throw new RangeError("Failed to construct 'TextDecoder': The encoding label provided ('" + label + "') is invalid.");
    opts = opts || {};
    TD.set(this, { enc: enc, fatal: !!opts.fatal, ignoreBOM: !!opts.ignoreBOM, pending: [], bomSeen: false });
  }
  function td(o) { var s = TD.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; }
  getter(TextDecoder, 'encoding', function () { return td(this).enc; });
  getter(TextDecoder, 'fatal', function () { return td(this).fatal; });
  getter(TextDecoder, 'ignoreBOM', function () { return td(this).ignoreBOM; });
  // How many bytes at the end of `b` start a UTF-8 sequence that is not complete yet.
  function utf8Tail(b) {
    for (var k = 1; k <= 3 && k <= b.length; k++) {
      var c = b[b.length - k];
      if ((c & 0xC0) === 0x80) continue;
      var need = c >= 0xF0 ? 4 : c >= 0xE0 ? 3 : c >= 0xC0 ? 2 : 1;
      return need > k ? k : 0;
    }
    return 0;
  }
  methods(TextDecoder, {
    decode: function (input, opts) {
      var s = td(this);
      var stream = !!(opts && opts.stream);
      var b = input === undefined || input === null ? [] : bytesOf(input);
      if (b === null) throw new TypeError("Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer' or 'ArrayBufferView'.");
      var all = s.pending.concat(plainArray(b));
      s.pending = [];
      if (s.enc === 'utf-8' && stream) {
        var t = utf8Tail(all);
        if (t) { s.pending = all.slice(all.length - t); all = all.slice(0, all.length - t); }
      }
      var out;
      if (s.enc === 'utf-8') {
        out = N.decode(all, s.fatal);
        if (out === null) throw new TypeError("Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.");
      } else if (s.enc === 'utf-16le') {
        out = '';
        for (var i = 0; i + 1 < all.length; i += 2) out += String.fromCharCode(all[i] | (all[i + 1] << 8));
        if (all.length & 1) { if (stream) s.pending = [all[all.length - 1]]; else out += '�'; }
      } else {
        out = N.latin1(all);
      }
      if (!s.ignoreBOM && !s.bomSeen && out.length) {
        s.bomSeen = true;
        if (out.charCodeAt(0) === 0xFEFF) out = out.slice(1);
      }
      if (!stream) s.bomSeen = false;
      return out;
    }
  });
  tag(TextDecoder, 'TextDecoder');
  expose('TextDecoder', TextDecoder);

  // ---- atob / btoa ----
  var B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  expose('btoa', function btoa(s) {
    if (arguments.length < 1) throw new TypeError("Failed to execute 'btoa': 1 argument required.");
    s = String(s);
    var out = '';
    for (var i = 0; i < s.length; i += 3) {
      var a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
      if (a > 255 || b > 255 || c > 255) throw domError('InvalidCharacterError', "Failed to execute 'btoa': The string to be encoded contains characters outside of the Latin1 range.");
      var n = (a << 16) | ((b || 0) << 8) | (c || 0);
      out += B64[n >> 18] + B64[(n >> 12) & 63] + (i + 1 < s.length ? B64[(n >> 6) & 63] : '=') + (i + 2 < s.length ? B64[n & 63] : '=');
    }
    return out;
  });
  expose('atob', function atob(s) {
    if (arguments.length < 1) throw new TypeError("Failed to execute 'atob': 1 argument required.");
    s = String(s).replace(/[\t\n\f\r ]/g, '');
    if (s.length % 4 === 0) s = s.replace(/==?$/, '');
    if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) throw domError('InvalidCharacterError', "Failed to execute 'atob': The string to be decoded is not correctly encoded.");
    var out = '', buf = 0, bits = 0;
    for (var i = 0; i < s.length; i++) {
      buf = (buf << 6) | B64.indexOf(s[i]);
      bits += 6;
      if (bits >= 8) { bits -= 8; out += String.fromCharCode((buf >> bits) & 255); }
    }
    return out;
  });

  // ---- crypto ----
  var crypto = {};
  hide(crypto, 'getRandomValues', function getRandomValues(a) {
    var isInt = typeof ArrayBuffer === 'function' && ArrayBuffer.isView && ArrayBuffer.isView(a) &&
      !(typeof Float32Array === 'function' && (a instanceof Float32Array || a instanceof Float64Array)) &&
      !(typeof DataView === 'function' && a instanceof DataView);
    if (!isInt) throw new TypeError("Failed to execute 'getRandomValues' on 'Crypto': parameter 1 is not an integer typed array.");
    if (a.byteLength > 65536) throw domError('QuotaExceededError', "Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length (" + a.byteLength + ') exceeds the number of bytes of entropy available via this API (65536).');
    var r = N.random(a.byteLength);
    var view = new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
    for (var i = 0; i < r.length; i++) view[i] = r[i];
    return a;
  });
  hide(crypto, 'randomUUID', function randomUUID() {
    var r = N.random(16);
    r[6] = (r[6] & 15) | 64;
    r[8] = (r[8] & 63) | 128;
    var h = r.map(function (x) { return (x < 16 ? '0' : '') + x.toString(16); }).join('');
    return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20);
  });
  crypto[tagSym] = 'Crypto';
  Object.defineProperty(G, 'crypto', { get: function () { return crypto; }, configurable: true, enumerable: true });

  // ---- AbortController / AbortSignal ----
  function AbortSignal() { throw new TypeError('Illegal constructor'); }
  AbortSignal.prototype = Object.create(Emitter.prototype);
  hide(AbortSignal.prototype, 'constructor', AbortSignal);
  function newSignal() {
    var s = Object.create(AbortSignal.prototype);
    hide(s, '__aborted', false);
    hide(s, '__reason', undefined);
    hide(s, '__deps', []);
    s.onabort = null;
    return s;
  }
  function signalAbort(s, reason) {
    if (s.__aborted) return;
    s.__aborted = true;
    s.__reason = reason === undefined ? domError('AbortError', 'signal is aborted without reason') : reason;
    var deps = s.__deps; s.__deps = [];
    s.dispatchEvent(simpleEvent('abort'));
    deps.forEach(function (d) { signalAbort(d, s.__reason); });
  }
  getter(AbortSignal, 'aborted', function () { return !!this.__aborted; });
  getter(AbortSignal, 'reason', function () { return this.__reason; });
  methods(AbortSignal, {
    throwIfAborted: function () { if (this.__aborted) throw this.__reason; }
  });
  hide(AbortSignal, 'abort', function (reason) { var s = newSignal(); signalAbort(s, reason); return s; });
  hide(AbortSignal, 'timeout', function (ms) {
    var s = newSignal();
    setTimeout(function () { signalAbort(s, domError('TimeoutError', 'signal timed out')); }, ms);
    return s;
  });
  hide(AbortSignal, 'any', function (signals) {
    var s = newSignal();
    for (var x of signals) {
      if (x.__aborted) { signalAbort(s, x.__reason); return s; }
    }
    for (var y of signals) y.__deps.push(s);
    return s;
  });
  tag(AbortSignal, 'AbortSignal');
  expose('AbortSignal', AbortSignal);
  function AbortController() {
    if (!new.target) throw new TypeError("Constructor AbortController requires 'new'");
    hide(this, '__signal', newSignal());
  }
  getter(AbortController, 'signal', function () { return this.__signal; });
  methods(AbortController, { abort: function (reason) { signalAbort(this.__signal, reason); } });
  tag(AbortController, 'AbortController');
  expose('AbortController', AbortController);

  // ---- Headers ----
  var TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
  var HD = new WeakMap();
  function normValue(v) { return String(v).replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, ''); }
  function checkName(n) {
    n = String(n);
    if (!TOKEN.test(n)) throw new TypeError("Failed to execute on 'Headers': Invalid name");
    return n.toLowerCase();
  }
  function checkValue(v) {
    v = normValue(v);
    if (/[\0\r\n]/.test(v)) throw new TypeError("Failed to execute on 'Headers': Invalid value");
    return v;
  }
  function Headers(init) {
    if (!new.target) throw new TypeError("Constructor Headers requires 'new'");
    HD.set(this, { list: [], guard: 'none' });
    fillHeaders(this, init);
  }
  function hd(o) { var s = HD.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; }
  function fillHeaders(h, init) {
    if (init === undefined || init === null) return;
    if (init instanceof Headers) { hd(init).list.forEach(function (e) { h.append(e[0], e[1]); }); return; }
    if (typeof init !== 'object') throw new TypeError("Failed to construct 'Headers': The provided value is not of type 'HeadersInit'.");
    if (typeof init[iterSym] === 'function') {
      for (var p of init) {
        var pair = Array.from(p);
        if (pair.length !== 2) throw new TypeError("Failed to construct 'Headers': Invalid value");
        h.append(pair[0], pair[1]);
      }
    } else Object.keys(init).forEach(function (k) { h.append(k, init[k]); });
  }
  function headersSorted(list) {
    var names = [];
    list.forEach(function (e) { if (names.indexOf(e[0]) < 0) names.push(e[0]); });
    names.sort();
    var out = [];
    names.forEach(function (n) {
      var vals = list.filter(function (e) { return e[0] === n; }).map(function (e) { return e[1]; });
      if (n === 'set-cookie') vals.forEach(function (v) { out.push([n, v]); });
      else out.push([n, vals.join(', ')]);
    });
    return out;
  }
  function immutable(s) { if (s.guard === 'immutable') throw new TypeError('Headers are immutable'); }
  methods(Headers, {
    append: function (n, v) { var s = hd(this); immutable(s); s.list.push([checkName(n), checkValue(v)]); },
    'delete': function (n) {
      var s = hd(this); immutable(s); n = checkName(n);
      s.list = s.list.filter(function (e) { return e[0] !== n; });
    },
    get: function (n) {
      n = checkName(n);
      var v = hd(this).list.filter(function (e) { return e[0] === n; }).map(function (e) { return e[1]; });
      return v.length ? v.join(', ') : null;
    },
    getSetCookie: function () {
      return hd(this).list.filter(function (e) { return e[0] === 'set-cookie'; }).map(function (e) { return e[1]; });
    },
    has: function (n) { n = checkName(n); return hd(this).list.some(function (e) { return e[0] === n; }); },
    set: function (n, v) {
      var s = hd(this); immutable(s); n = checkName(n); v = checkValue(v);
      var found = false, out = [];
      s.list.forEach(function (e) {
        if (e[0] !== n) out.push(e);
        else if (!found) { found = true; out.push([n, v]); }
      });
      if (!found) out.push([n, v]);
      s.list = out;
    },
    forEach: function (cb, thisArg) {
      var l = headersSorted(hd(this).list);
      for (var i = 0; i < l.length; i++) cb.call(thisArg, l[i][1], l[i][0], this);
    },
    keys: function () { return listIterator(headersSorted(hd(this).list), 'key', 'Headers'); },
    values: function () { return listIterator(headersSorted(hd(this).list), 'value', 'Headers'); },
    entries: function () { return listIterator(headersSorted(hd(this).list), 'both', 'Headers'); }
  });
  hide(Headers.prototype, iterSym, Headers.prototype.entries);
  tag(Headers, 'Headers');
  expose('Headers', Headers);
  function headersFrom(list, guard) {
    var h = new Headers();
    var s = hd(h);
    s.list = list;
    s.guard = guard;
    return h;
  }

  // ---- ReadableStream (a queue without backpressure: enough for reading bodies) ----
  var RS = new WeakMap();
  function ReadableStream(source, strategy) {
    if (!new.target) throw new TypeError("Constructor ReadableStream requires 'new'");
    source = source || {};
    var st = { queue: [], closed: false, errored: false, error: undefined, reader: null, waiting: [], source: source, pulling: false };
    RS.set(this, st);
    var self = this;
    var controller = {
      enqueue: function (chunk) {
        if (st.closed || st.errored) throw new TypeError('Cannot enqueue a chunk into a closed stream');
        if (st.waiting.length) st.waiting.shift().resolve({ value: chunk, done: false });
        else st.queue.push(chunk);
      },
      close: function () {
        if (st.closed) return;
        st.closed = true;
        if (!st.queue.length) flushDone(st);
      },
      error: function (e) {
        if (st.errored || st.closed) return;
        st.errored = true; st.error = e; st.queue = [];
        st.waiting.splice(0).forEach(function (w) { w.reject(e); });
      },
      get desiredSize() { return st.closed ? 0 : 1 - st.queue.length; }
    };
    st.controller = controller;
    if (typeof source.start === 'function') {
      try {
        var r = source.start(controller);
        if (r && typeof r.then === 'function') r.then(null, function (e) { controller.error(e); });
      } catch (e) { controller.error(e); }
    }
    void self;
  }
  function flushDone(st) {
    st.waiting.splice(0).forEach(function (w) { w.resolve({ value: undefined, done: true }); });
  }
  function rs(o) { var s = RS.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; }
  function pull(st) {
    if (st.pulling || st.closed || st.errored || typeof st.source.pull !== 'function') return;
    st.pulling = true;
    var r;
    try { r = st.source.pull(st.controller); } catch (e) { st.controller.error(e); }
    Promise.resolve(r).then(function () { st.pulling = false; if (st.waiting.length) pull(st); },
      function (e) { st.pulling = false; st.controller.error(e); });
  }
  function ReadableStreamDefaultReader(stream) {
    var st = rs(stream);
    if (st.reader) throw new TypeError('ReadableStream is locked');
    st.reader = this;
    hide(this, '__st', st);
    var closedP = new Promise(function (res, rej) { hide(st, 'closedRes', res); hide(st, 'closedRej', rej); });
    hide(this, '__closed', closedP);
  }
  methods(ReadableStreamDefaultReader, {
    read: function () {
      var st = this.__st;
      if (!st || st.reader !== this) return Promise.reject(new TypeError('Reader is released'));
      if (st.errored) return Promise.reject(st.error);
      if (st.queue.length) {
        var v = st.queue.shift();
        if (st.closed && !st.queue.length) { if (st.closedRes) st.closedRes(); }
        return Promise.resolve({ value: v, done: false });
      }
      if (st.closed) { if (st.closedRes) st.closedRes(); return Promise.resolve({ value: undefined, done: true }); }
      var p = new Promise(function (resolve, reject) { st.waiting.push({ resolve: resolve, reject: reject }); });
      pull(st);
      return p;
    },
    releaseLock: function () { var st = this.__st; if (st && st.reader === this) st.reader = null; },
    cancel: function (reason) { var st = this.__st; return cancelStream(st, reason); }
  });
  getter(ReadableStreamDefaultReader, 'closed', function () { return this.__closed; });
  function cancelStream(st, reason) {
    st.closed = true; st.queue = [];
    flushDone(st);
    if (typeof st.source.cancel === 'function') {
      try { return Promise.resolve(st.source.cancel(reason)).then(function () { }); } catch (e) { return Promise.reject(e); }
    }
    return Promise.resolve();
  }
  getter(ReadableStream, 'locked', function () { return !!rs(this).reader; });
  methods(ReadableStream, {
    getReader: function (opts) {
      if (opts && opts.mode === 'byob') throw new TypeError('BYOB readers are not supported');
      return new ReadableStreamDefaultReader(this);
    },
    cancel: function (reason) {
      var st = rs(this);
      if (st.reader) return Promise.reject(new TypeError('ReadableStream is locked'));
      return cancelStream(st, reason);
    },
    tee: function () {
      var reader = this.getReader();
      var ca, cb;
      var a = new ReadableStream({ start: function (c) { ca = c; } });
      var b = new ReadableStream({ start: function (c) { cb = c; } });
      (function pump() {
        reader.read().then(function (r) {
          if (r.done) { ca.close(); cb.close(); return; }
          ca.enqueue(r.value); cb.enqueue(r.value); pump();
        }, function (e) { ca.error(e); cb.error(e); });
      })();
      return [a, b];
    },
    pipeTo: function (dest) {
      var reader = this.getReader();
      var writer = dest.getWriter();
      return new Promise(function (resolve, reject) {
        (function pump() {
          reader.read().then(function (r) {
            if (r.done) { Promise.resolve(writer.close()).then(resolve, reject); return; }
            Promise.resolve(writer.write(r.value)).then(pump, reject);
          }, reject);
        })();
      });
    },
    pipeThrough: function (t) { this.pipeTo(t.writable); return t.readable; }
  });
  hide(ReadableStream.prototype, Symbol.asyncIterator, function () {
    var reader = this.getReader();
    var it = {
      next: function () { return reader.read(); },
      'return': function () { reader.releaseLock(); return Promise.resolve({ value: undefined, done: true }); }
    };
    it[Symbol.asyncIterator] = function () { return this; };
    return it;
  });
  hide(ReadableStream, 'from', function (iterable) {
    var it = iterable[Symbol.asyncIterator] ? iterable[Symbol.asyncIterator]() : iterable[iterSym]();
    return new ReadableStream({
      pull: function (c) {
        return Promise.resolve(it.next()).then(function (r) { if (r.done) c.close(); else c.enqueue(r.value); });
      }
    });
  });
  tag(ReadableStream, 'ReadableStream');
  expose('ReadableStream', ReadableStream);
  expose('ReadableStreamDefaultReader', ReadableStreamDefaultReader);
  // WritableStream / TransformStream: the minimum for `pipeThrough(new TextDecoderStream())`.
  function WritableStream(sink) {
    if (!new.target) throw new TypeError("Constructor WritableStream requires 'new'");
    sink = sink || {};
    var ctl = { error: function () { } };
    if (typeof sink.start === 'function') sink.start(ctl);
    hide(this, '__sink', sink);
    hide(this, '__ctl', ctl);
  }
  methods(WritableStream, {
    getWriter: function () {
      var sink = this.__sink, ctl = this.__ctl;
      return {
        write: function (c) { return Promise.resolve(sink.write ? sink.write(c, ctl) : undefined); },
        close: function () { return Promise.resolve(sink.close ? sink.close() : undefined); },
        abort: function (r) { return Promise.resolve(sink.abort ? sink.abort(r) : undefined); },
        releaseLock: function () { },
        get ready() { return Promise.resolve(); },
        get closed() { return new Promise(function () { }); }
      };
    }
  });
  expose('WritableStream', WritableStream);
  function TransformStream(t) {
    if (!new.target) throw new TypeError("Constructor TransformStream requires 'new'");
    t = t || {};
    var rc;
    var readable = new ReadableStream({ start: function (c) { rc = c; } });
    var ctl = {
      enqueue: function (x) { rc.enqueue(x); },
      error: function (e) { rc.error(e); },
      terminate: function () { rc.close(); }
    };
    if (typeof t.start === 'function') t.start(ctl);
    var writable = new WritableStream({
      write: function (chunk) { return t.transform ? t.transform(chunk, ctl) : ctl.enqueue(chunk); },
      close: function () { return Promise.resolve(t.flush ? t.flush(ctl) : undefined).then(function () { rc.close(); }); }
    });
    hide(this, 'readable', readable);
    hide(this, 'writable', writable);
  }
  expose('TransformStream', TransformStream);
  function TextDecoderStream(label, opts) {
    var d = new TextDecoder(label, opts);
    return new TransformStream({
      transform: function (chunk, c) { var s = d.decode(chunk, { stream: true }); if (s) c.enqueue(s); },
      flush: function (c) { var s = d.decode(); if (s) c.enqueue(s); }
    });
  }
  expose('TextDecoderStream', TextDecoderStream);
  function TextEncoderStream() {
    var e = new TextEncoder();
    return new TransformStream({ transform: function (chunk, c) { c.enqueue(e.encode(chunk)); } });
  }
  expose('TextEncoderStream', TextEncoderStream);

  // ---- FormData (string entries) ----
  var FD = new WeakMap();
  function FormData(form) {
    if (!new.target) throw new TypeError("Constructor FormData requires 'new'");
    var list = [];
    if (form !== undefined) {
      if (!(form instanceof HTMLFormElement)) throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.");
      list = N.formEntries(form).map(function (e) { return [e[0], e[1]]; });
    }
    FD.set(this, list);
  }
  function fd(o) { var s = FD.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; }
  methods(FormData, {
    append: function (n, v) { fd(this).push([usv(n), usv(v)]); },
    'delete': function (n) { n = usv(n); FD.set(this, fd(this).filter(function (e) { return e[0] !== n; })); },
    get: function (n) { n = usv(n); var l = fd(this); for (var i = 0; i < l.length; i++) if (l[i][0] === n) return l[i][1]; return null; },
    getAll: function (n) { n = usv(n); return fd(this).filter(function (e) { return e[0] === n; }).map(function (e) { return e[1]; }); },
    has: function (n) { n = usv(n); return fd(this).some(function (e) { return e[0] === n; }); },
    set: function (n, v) {
      n = usv(n); v = usv(v);
      var found = false, out = [];
      fd(this).forEach(function (e) {
        if (e[0] !== n) out.push(e); else if (!found) { found = true; out.push([n, v]); }
      });
      if (!found) out.push([n, v]);
      FD.set(this, out);
    },
    forEach: function (cb, thisArg) { var l = fd(this); for (var i = 0; i < l.length; i++) cb.call(thisArg, l[i][1], l[i][0], this); },
    keys: function () { return listIterator(fd(this).slice(), 'key', 'FormData'); },
    values: function () { return listIterator(fd(this).slice(), 'value', 'FormData'); },
    entries: function () { return listIterator(fd(this).slice(), 'both', 'FormData'); }
  });
  hide(FormData.prototype, iterSym, FormData.prototype.entries);
  tag(FormData, 'FormData');
  expose('FormData', FormData);
  function multipart(list) {
    var boundary = '----ResinCoreFormBoundary' + N.random(12).map(function (x) { return B64[x & 63]; }).join('');
    var esc = function (s) { return s.replace(/\r\n|\r|\n/g, '\r\n').replace(/"/g, '%22').replace(/\r\n/g, '%0D%0A'); };
    var body = '';
    list.forEach(function (e) {
      body += '--' + boundary + '\r\nContent-Disposition: form-data; name="' + esc(e[0]) + '"\r\n\r\n' +
        e[1].replace(/\r\n|\r|\n/g, '\r\n') + '\r\n';
    });
    body += '--' + boundary + '--\r\n';
    return { text: body, type: 'multipart/form-data; boundary=' + boundary };
  }

  // ---- Body (shared by Request and Response) ----
  // A body is null, { bytes: array-like } or { native: id } (bytes held by the realm).
  function extractBody(init) {
    if (init === undefined || init === null) return { body: null, type: null };
    if (typeof init === 'string') return { body: { bytes: utf8(init) }, type: 'text/plain;charset=UTF-8' };
    if (init instanceof URLSearchParams) return { body: { bytes: utf8(init.toString()) }, type: 'application/x-www-form-urlencoded;charset=UTF-8' };
    if (init instanceof FormData) { var m = multipart(fd(init)); return { body: { bytes: utf8(m.text) }, type: m.type }; }
    var b = bytesOf(init);
    if (b) return { body: { bytes: plainArray(b) }, type: null };
    if (init instanceof ReadableStream) return { body: { stream: init }, type: null };
    if (typeof Blob === 'function' && init instanceof Blob) return { body: { bytes: init.__bytes || [] }, type: init.type || null };
    return { body: { bytes: utf8(String(init)) }, type: 'text/plain;charset=UTF-8' };
  }
  function bodyState(o) { return o.__body; }
  // The body's bytes (`asText`: its text, UTF-8 decoded) once; a second read rejects.
  function consume(o, asText) {
    var st = bodyState(o);
    if (st.used) return Promise.reject(new TypeError('Body has already been consumed.'));
    st.used = true;
    var b = st.body;
    var out = function (bytes) { return asText ? N.decode(bytes, false, true) : bytes; };
    if (b === null) return Promise.resolve(asText ? '' : []);
    if (b.native !== undefined) {
      var v = asText ? N.bodyText(b.native) : N.bodyBytes(b.native);
      N.bodyFree(b.native);
      return Promise.resolve(v);
    }
    if (b.stream) {
      var reader = b.stream.getReader(), parts = [];
      return new Promise(function (resolve, reject) {
        (function pump() {
          reader.read().then(function (r) {
            if (r.done) { resolve(out(parts)); return; }
            var v = r.value;
            var bytes = typeof v === 'string' ? utf8(v) : plainArray(bytesOf(v) || []);
            for (var i = 0; i < bytes.length; i++) parts.push(bytes[i]);
            pump();
          }, reject);
        })();
      });
    }
    return Promise.resolve(out(plainArray(b.bytes)));
  }
  function cloneBody(st) {
    if (st.used) throw new TypeError('Body has already been consumed.');
    var b = st.body;
    if (b === null) return null;
    if (b.native !== undefined) return { native: N.bodyClone(b.native) };
    if (b.stream) { var t = b.stream.tee(); b.stream = t[0]; return { stream: t[1] }; }
    return { bytes: b.bytes };
  }
  var bodyMethods = {
    text: function () { return consume(this, true); },
    json: function () { return consume(this, true).then(JSON.parse); },
    arrayBuffer: function () { return consume(this).then(arrayBufferOf); },
    bytes: function () { return consume(this).then(toBytes); },
    blob: function () {
      var type = this.headers.get('content-type') || '';
      return consume(this).then(function (b) { return makeBlob(b, type); });
    },
    formData: function () {
      var type = this.headers.get('content-type') || '';
      return consume(this, true).then(function (t) {
        if (!/^application\/x-www-form-urlencoded/i.test(type)) throw new TypeError('Only urlencoded form bodies can be read as FormData');
        var f = new FormData();
        formParse(t).forEach(function (e) { f.append(e[0], e[1]); });
        return f;
      });
    }
  };
  function bodyGetters(C) {
    getter(C, 'bodyUsed', function () { return bodyState(this).used; });
    getter(C, 'body', function () {
      var st = bodyState(this);
      if (st.body === null) return null;
      if (st.body.stream) return st.body.stream;
      var self = this;
      var s = new ReadableStream({
        start: function (c) {
          consume(self).then(function (b) { if (b.length) c.enqueue(toBytes(b)); c.close(); }, function (e) { c.error(e); });
        }
      });
      st.body = { stream: s };
      st.used = false;
      return s;
    });
    methods(C, bodyMethods);
  }

  // ---- Blob (bytes in memory; enough for `response.blob()` and `new Blob([text])`) ----
  function makeBlob(bytes, type) {
    var b = Object.create(Blob.prototype);
    hide(b, '__bytes', plainArray(bytes));
    hide(b, '__type', String(type || '').toLowerCase());
    return b;
  }
  function Blob(parts, opts) {
    if (!new.target) throw new TypeError("Constructor Blob requires 'new'");
    var bytes = [];
    (parts ? Array.from(parts) : []).forEach(function (p) {
      var b = p instanceof Blob ? p.__bytes : (bytesOf(p) || utf8(String(p)));
      for (var i = 0; i < b.length; i++) bytes.push(b[i] & 255);
    });
    hide(this, '__bytes', bytes);
    hide(this, '__type', opts && opts.type ? String(opts.type).toLowerCase() : '');
  }
  getter(Blob, 'size', function () { return this.__bytes.length; });
  getter(Blob, 'type', function () { return this.__type; });
  methods(Blob, {
    text: function () { return Promise.resolve(N.decode(this.__bytes, false, true)); },
    arrayBuffer: function () { return Promise.resolve(arrayBufferOf(this.__bytes)); },
    bytes: function () { return Promise.resolve(toBytes(this.__bytes)); },
    slice: function (a, b, type) { return makeBlob(this.__bytes.slice(a, b), type || ''); },
    stream: function () {
      var bytes = this.__bytes;
      return new ReadableStream({ start: function (c) { if (bytes.length) c.enqueue(toBytes(bytes)); c.close(); } });
    }
  });
  tag(Blob, 'Blob');
  expose('Blob', Blob);

  // ---- Request ----
  var METHODS = ['DELETE', 'GET', 'HEAD', 'OPTIONS', 'POST', 'PUT', 'PATCH'];
  function Request(input, init) {
    if (!new.target) throw new TypeError("Constructor Request requires 'new'");
    init = init || {};
    var src = input instanceof Request ? input : null;
    var url = src ? src.url : resolve(usv(input));
    var method = init.method !== undefined ? String(init.method) : src ? src.method : 'GET';
    if (!TOKEN.test(method)) throw new TypeError("Failed to construct 'Request': '" + method + "' is not a valid HTTP method.");
    var up = method.toUpperCase();
    if (METHODS.indexOf(up) >= 0) method = up;
    if (/^(CONNECT|TRACE|TRACK)$/.test(up)) throw new TypeError("Failed to construct 'Request': '" + method + "' HTTP method is unsupported.");
    var headers = new Headers(init.headers !== undefined ? init.headers : src ? src.headers : undefined);
    var body = null;
    if (init.body !== undefined && init.body !== null) {
      if (method === 'GET' || method === 'HEAD') throw new TypeError("Failed to construct 'Request': Request with GET/HEAD method cannot have body.");
      var x = extractBody(init.body);
      body = x.body;
      if (x.type && !headers.has('content-type')) headers.append('content-type', x.type);
    } else if (src && init.body === undefined) {
      body = cloneBody(bodyState(src));
    }
    hide(this, '__body', { body: body, used: false });
    hide(this, '__r', {
      url: url, method: method, headers: headers,
      mode: init.mode || (src ? src.mode : 'cors'),
      credentials: init.credentials || (src ? src.credentials : 'same-origin'),
      cache: init.cache || (src ? src.cache : 'default'),
      redirect: init.redirect || (src ? src.redirect : 'follow'),
      referrer: init.referrer !== undefined ? String(init.referrer) : 'about:client',
      referrerPolicy: init.referrerPolicy || '',
      integrity: init.integrity || '',
      keepalive: !!init.keepalive,
      signal: init.signal || (src ? src.signal : newSignal()),
      destination: ''
    });
  }
  ['url', 'method', 'headers', 'mode', 'credentials', 'cache', 'redirect', 'referrer', 'referrerPolicy', 'integrity', 'keepalive', 'signal', 'destination'].forEach(function (k) {
    getter(Request, k, function () { return this.__r[k]; });
  });
  bodyGetters(Request);
  methods(Request, {
    clone: function () {
      var r = Object.create(Request.prototype);
      hide(r, '__body', { body: cloneBody(bodyState(this)), used: false });
      hide(r, '__r', Object.assign({}, this.__r, { headers: new Headers(this.__r.headers) }));
      return r;
    }
  });
  tag(Request, 'Request');
  expose('Request', Request);

  // ---- Response ----
  function Response(body, init) {
    if (!new.target) throw new TypeError("Constructor Response requires 'new'");
    init = init || {};
    var status = init.status === undefined ? 200 : Number(init.status);
    if (!(status >= 200 && status <= 599) || status !== Math.floor(status)) throw new RangeError("Failed to construct 'Response': The status provided (" + init.status + ') is outside the range [200, 599].');
    var headers = new Headers(init.headers);
    var b = null;
    if (body !== undefined && body !== null) {
      if (status === 204 || status === 205 || status === 304) throw new TypeError("Failed to construct 'Response': Response with null body status cannot have body");
      var x = extractBody(body);
      b = x.body;
      if (x.type && !headers.has('content-type')) headers.append('content-type', x.type);
    }
    hide(this, '__body', { body: b, used: false });
    hide(this, '__r', { type: 'default', url: '', status: status, statusText: init.statusText === undefined ? '' : String(init.statusText), headers: headers, redirected: false });
  }
  function makeResponse(r, body) {
    var o = Object.create(Response.prototype);
    hide(o, '__body', { body: body, used: false });
    hide(o, '__r', r);
    return o;
  }
  ['type', 'url', 'status', 'statusText', 'headers', 'redirected'].forEach(function (k) {
    getter(Response, k, function () { return this.__r[k]; });
  });
  getter(Response, 'ok', function () { return this.__r.status >= 200 && this.__r.status < 300; });
  bodyGetters(Response);
  methods(Response, {
    clone: function () {
      return makeResponse(Object.assign({}, this.__r, { headers: new Headers(this.__r.headers) }), cloneBody(bodyState(this)));
    }
  });
  hide(Response, 'error', function () {
    return makeResponse({ type: 'error', url: '', status: 0, statusText: '', headers: headersFrom([], 'immutable'), redirected: false }, null);
  });
  hide(Response, 'json', function (data, init) {
    var s = JSON.stringify(data);
    if (s === undefined) throw new TypeError('The data is not JSON serializable');
    var r = new Response(s, init);
    r.headers.set('content-type', 'application/json');
    return r;
  });
  hide(Response, 'redirect', function (url, status) {
    status = status === undefined ? 302 : status;
    if ([301, 302, 303, 307, 308].indexOf(status) < 0) throw new RangeError('Invalid status code');
    return makeResponse({ type: 'default', url: '', status: status, statusText: '', headers: headersFrom([['location', resolve(url)]], 'immutable'), redirected: false }, null);
  });
  tag(Response, 'Response');
  expose('Response', Response);

  // ---- fetch ----
  var pending = new Map();
  var nextId = 1;
  function abortError(signal) {
    return signal && signal.reason !== undefined ? signal.reason : domError('AbortError', 'The user aborted a request.');
  }
  function startFetch(req, bytes, onDone) {
    var id = nextId++;
    var flat = [];
    hd(req.headers).list.forEach(function (e) { flat.push(e[0], e[1]); });
    var ok = N.fetch(id, req.method, req.url, flat, bytes, req.mode, req.credentials, req.redirect === 'follow');
    if (!ok) return 0;
    pending.set(id, onDone);
    return id;
  }
  function cancelFetch(id) {
    if (pending.delete(id)) N.abort(id);
  }
  // Called by the realm when the host answers request `id`.
  N.setDispatcher(function (id, ok, status, statusText, url, flatHeaders, bodyId, redirected, opaque) {
    var done = pending.get(id);
    pending.delete(id);
    if (!done) { if (ok) N.bodyFree(bodyId); return; }
    done(ok, { status: status, statusText: statusText, url: url, headers: flatHeaders, body: bodyId, redirected: redirected, opaque: opaque });
  });
  function pairs(flat) {
    var out = [];
    for (var i = 0; i + 1 < flat.length; i += 2) out.push([flat[i], flat[i + 1]]);
    return out;
  }
  expose('fetch', function fetch(input, init) {
    var req;
    try { req = new Request(input, init); } catch (e) { return Promise.reject(e); }
    var signal = req.signal;
    if (signal && signal.aborted) return Promise.reject(abortError(signal));
    var go = function (bytes) {
      return new Promise(function (resolve, reject) {
        if (signal && signal.aborted) { reject(abortError(signal)); return; }
        var id;
        var onAbort = function () { cancelFetch(id); reject(abortError(signal)); };
        id = startFetch(req, bytes, function (ok, r) {
          if (signal) signal.removeEventListener('abort', onAbort);
          if (!ok) { reject(new TypeError('Failed to fetch')); return; }
          var type = r.opaque ? 'opaque' : 'basic';
          var resp = makeResponse({
            type: type, url: r.opaque ? '' : r.url, status: r.opaque ? 0 : r.status,
            statusText: r.opaque ? '' : r.statusText,
            headers: headersFrom(r.opaque ? [] : pairs(r.headers), 'immutable'),
            redirected: r.redirected
          }, r.opaque ? null : { native: r.body });
          if (r.opaque) N.bodyFree(r.body);
          resolve(resp);
        });
        if (!id) { reject(new TypeError('Failed to fetch')); return; }
        if (signal) signal.addEventListener('abort', onAbort);
      });
    };
    // Start at once unless the body is a stream to read first.
    var b = req.__body.body;
    if (b !== null && b.stream) return consume(req).then(go);
    req.__body.used = true;
    if (b === null) return go(null);
    if (b.native !== undefined) { var nb = N.bodyBytes(b.native); N.bodyFree(b.native); return go(nb); }
    return go(plainArray(b.bytes));
  });

  // ---- XMLHttpRequest ----
  function XMLHttpRequestEventTarget() { throw new TypeError('Illegal constructor'); }
  XMLHttpRequestEventTarget.prototype = Object.create(Emitter.prototype);
  hide(XMLHttpRequestEventTarget.prototype, 'constructor', XMLHttpRequestEventTarget);
  function XMLHttpRequest() {
    if (!new.target) throw new TypeError("Constructor XMLHttpRequest requires 'new'");
    hide(this, '__x', { state: 0, method: 'GET', url: '', headers: [], status: 0, statusText: '', responseURL: '', respHeaders: [], body: null, text: null, id: 0, sent: false, aborted: false });
    this.onreadystatechange = null; this.onload = null; this.onerror = null; this.onabort = null;
    this.onloadstart = null; this.onloadend = null; this.onprogress = null; this.ontimeout = null;
    this.responseType = '';
    this.timeout = 0;
    this.withCredentials = false;
    var up = Object.create(XMLHttpRequestEventTarget.prototype);
    hide(this, 'upload', up);
  }
  XMLHttpRequest.prototype = Object.create(XMLHttpRequestEventTarget.prototype);
  hide(XMLHttpRequest.prototype, 'constructor', XMLHttpRequest);
  ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'].forEach(function (k, i) {
    Object.defineProperty(XMLHttpRequest, k, { value: i, enumerable: true });
    Object.defineProperty(XMLHttpRequest.prototype, k, { value: i, enumerable: true });
  });
  function xhrState(x, s) {
    x.__x.state = s;
    x.dispatchEvent(simpleEvent('readystatechange'));
  }
  function progress(x, type, loaded) {
    var e = simpleEvent(type);
    hide(e, 'loaded', loaded || 0); hide(e, 'total', loaded || 0); hide(e, 'lengthComputable', !!loaded);
    x.dispatchEvent(e);
  }
  getter(XMLHttpRequest, 'readyState', function () { return this.__x.state; });
  getter(XMLHttpRequest, 'status', function () { return this.__x.status; });
  getter(XMLHttpRequest, 'statusText', function () { return this.__x.statusText; });
  getter(XMLHttpRequest, 'responseURL', function () { return this.__x.responseURL; });
  getter(XMLHttpRequest, 'responseText', function () {
    var t = this.responseType;
    if (t !== '' && t !== 'text') throw domError('InvalidStateError', "The value is only accessible if the object's 'responseType' is '' or 'text'.");
    var x = this.__x;
    if (x.state < 3) return '';
    if (x.text === null) x.text = x.body ? N.decode(x.body, false, true) : '';
    return x.text;
  });
  getter(XMLHttpRequest, 'response', function () {
    var x = this.__x, t = this.responseType;
    if (t === '' || t === 'text') return this.responseText;
    if (x.state !== 4) return null;
    if (t === 'json') { try { return JSON.parse(x.text === null ? '' : x.text); } catch (e) { return null; } }
    if (!x.body) return null;
    if (t === 'arraybuffer') return arrayBufferOf(x.body);
    if (t === 'blob') return makeBlob(x.body, this.getResponseHeader('content-type') || '');
    return null;
  });
  methods(XMLHttpRequest, {
    open: function (method, url, async) {
      if (arguments.length > 2 && !async) throw domError('InvalidAccessError', 'Synchronous XMLHttpRequest is not supported.');
      var x = this.__x;
      if (x.id) { cancelFetch(x.id); x.id = 0; }
      method = String(method);
      if (!TOKEN.test(method)) throw domError('SyntaxError', "'" + method + "' is not a valid HTTP method.");
      var up = method.toUpperCase();
      x.method = METHODS.indexOf(up) >= 0 ? up : method;
      x.url = resolve(usv(url));
      x.headers = []; x.sent = false; x.aborted = false; x.status = 0; x.statusText = ''; x.body = null; x.text = null;
      xhrState(this, 1);
    },
    setRequestHeader: function (n, v) {
      var x = this.__x;
      if (x.state !== 1 || x.sent) throw domError('InvalidStateError', "The object's state must be OPENED.");
      x.headers.push([checkName(n), checkValue(v)]);
    },
    send: function (body) {
      var x = this.__x, self = this;
      if (x.state !== 1 || x.sent) throw domError('InvalidStateError', "The object's state must be OPENED.");
      x.sent = true;
      var init = { method: x.method, headers: x.headers, credentials: this.withCredentials ? 'include' : 'same-origin' };
      if (body !== undefined && body !== null && x.method !== 'GET' && x.method !== 'HEAD') {
        init.body = body;
        if (typeof body === 'string' && !x.headers.some(function (h) { return h[0] === 'content-type'; })) init.headers = x.headers.concat([['content-type', 'text/plain;charset=UTF-8']]);
      }
      var req = new Request(x.url, init);
      progress(this, 'loadstart');
      consume(req).then(function (bytes) {
        if (x.aborted) return;
        x.id = startFetch(req, req.__body.body === null ? null : bytes, function (ok, r) {
          x.id = 0;
          if (x.aborted) return;
          if (!ok) {
            x.state = 4; self.dispatchEvent(simpleEvent('readystatechange'));
            progress(self, 'error'); progress(self, 'loadend');
            return;
          }
          x.status = r.status; x.statusText = r.statusText; x.responseURL = r.url;
          x.respHeaders = pairs(r.headers);
          xhrState(self, 2);
          var t = self.responseType;
          var n = N.bodyLength(r.body);
          if (t === '' || t === 'text' || t === 'json') x.text = N.bodyText(r.body);
          else x.body = N.bodyBytes(r.body);
          N.bodyFree(r.body);
          xhrState(self, 3);
          progress(self, 'progress', n);
          xhrState(self, 4);
          progress(self, 'load', n);
          progress(self, 'loadend', n);
        });
        if (!x.id) {
          x.state = 4; self.dispatchEvent(simpleEvent('readystatechange'));
          progress(self, 'error'); progress(self, 'loadend');
          return;
        }
        if (self.timeout > 0) {
          var id = x.id;
          setTimeout(function () {
            if (x.id !== id) return;
            cancelFetch(id); x.id = 0; x.state = 4;
            self.dispatchEvent(simpleEvent('readystatechange'));
            progress(self, 'timeout'); progress(self, 'loadend');
          }, self.timeout);
        }
      });
    },
    abort: function () {
      var x = this.__x;
      if (x.id) { cancelFetch(x.id); x.id = 0; }
      var was = x.state;
      x.aborted = true;
      if ((was === 1 && x.sent) || was === 2 || was === 3) {
        x.state = 4; this.dispatchEvent(simpleEvent('readystatechange'));
        progress(this, 'abort'); progress(this, 'loadend');
      }
      x.state = 0;
    },
    getResponseHeader: function (n) {
      var x = this.__x;
      if (x.state < 2) return null;
      n = String(n).toLowerCase();
      var v = x.respHeaders.filter(function (e) { return e[0] === n; }).map(function (e) { return e[1]; });
      return v.length ? v.join(', ') : null;
    },
    getAllResponseHeaders: function () {
      var x = this.__x;
      if (x.state < 2) return '';
      return headersSorted(x.respHeaders).map(function (e) { return e[0] + ': ' + e[1] + '\r\n'; }).join('');
    },
    overrideMimeType: function () { }
  });
  tag(XMLHttpRequest, 'XMLHttpRequest');
  expose('XMLHttpRequestEventTarget', XMLHttpRequestEventTarget);
  expose('XMLHttpRequest', XMLHttpRequest);

  // ---- Storage ----
  function Storage() { throw new TypeError('Illegal constructor'); }
  var storageMethods = {
    getItem: function (k) { return N.storage(this.__s, 'get', String(k)); },
    setItem: function (k, v) {
      if (N.storage(this.__s, 'set', String(k), String(v)) === false) {
        throw domError('QuotaExceededError', "Failed to execute 'setItem' on 'Storage': Setting the value of '" + k + "' exceeded the quota.");
      }
    },
    removeItem: function (k) { N.storage(this.__s, 'remove', String(k)); },
    clear: function () { N.storage(this.__s, 'clear'); },
    key: function (i) { return N.storage(this.__s, 'key', Number(i) >>> 0); }
  };
  methods(Storage, storageMethods);
  getter(Storage, 'length', function () { return N.storage(this.__s, 'length'); });
  tag(Storage, 'Storage');
  expose('Storage', Storage);
  function makeStorage(session) {
    var target = Object.create(Storage.prototype);
    hide(target, '__s', session);
    var own = function (k) { return typeof k === 'string' && !(k in Storage.prototype) && k !== '__s'; };
    return new Proxy(target, {
      get: function (t, k) {
        if (own(k)) { var v = N.storage(session, 'get', k); return v === null ? undefined : v; }
        return Reflect.get(t, k, t);
      },
      set: function (t, k, v) {
        if (own(k)) { storageMethods.setItem.call(t, k, v); return true; }
        return Reflect.set(t, k, v, t);
      },
      has: function (t, k) { return own(k) ? N.storage(session, 'get', k) !== null : k in t; },
      deleteProperty: function (t, k) { if (own(k)) N.storage(session, 'remove', k); else delete t[k]; return true; },
      ownKeys: function () { return N.storage(session, 'keys'); },
      getOwnPropertyDescriptor: function (t, k) {
        if (!own(k)) return Reflect.getOwnPropertyDescriptor(t, k);
        var v = N.storage(session, 'get', k);
        return v === null ? undefined : { value: v, writable: true, enumerable: true, configurable: true };
      }
    });
  }
  var stores = [null, null];
  [['localStorage', 0], ['sessionStorage', 1]].forEach(function (e) {
    Object.defineProperty(G, e[0], {
      get: function () { return stores[e[1]] || (stores[e[1]] = makeStorage(e[1] === 1)); },
      configurable: true, enumerable: true
    });
  });

  // ---- History ----
  var hist = { state: null, added: 0, scrollRestoration: 'auto' };
  function History() { throw new TypeError('Illegal constructor'); }
  function changeURL(state, url, replace) {
    var target = docURL();
    if (url !== undefined && url !== null) {
      var p = parseURL(usv(url), docURL());
      if (!p) throw domError('SecurityError', "Failed to execute '" + (replace ? 'replaceState' : 'pushState') + "' on 'History': A history state object with URL '" + url + "' cannot be created in a document with origin '" + location.origin + "'.");
      var cur = parseURL(docURL());
      if (p.origin !== cur.origin || p.username !== cur.username || p.password !== cur.password) {
        throw domError('SecurityError', "Failed to execute '" + (replace ? 'replaceState' : 'pushState') + "' on 'History': A history state object with URL '" + p.href + "' cannot be created in a document with origin '" + cur.origin + "'.");
      }
      target = p.href;
    }
    hist.state = structuredClone(state);
    if (!replace) hist.added++;
    N.urlChanged(target, !!replace);
  }
  methods(History, {
    pushState: function (state, unused, url) { changeURL(state, url, false); },
    replaceState: function (state, unused, url) { changeURL(state, url, true); },
    go: function (d) { N.go(Number(d) | 0); },
    back: function () { N.go(-1); },
    forward: function () { N.go(1); }
  });
  getter(History, 'state', function () { return hist.state; });
  getter(History, 'length', function () { return N.historyLength() + hist.added; });
  getter(History, 'scrollRestoration', function () { return hist.scrollRestoration; }, function (v) {
    if (v === 'auto' || v === 'manual') hist.scrollRestoration = v;
  });
  tag(History, 'History');
  expose('History', History);
  var history = Object.create(History.prototype);
  Object.defineProperty(G, 'history', { get: function () { return history; }, configurable: true, enumerable: true });

  // ---- Location: navigation (the read side is native) ----
  var LP = G.Location && G.Location.prototype;
  if (LP) {
    var hrefGet = Object.getOwnPropertyDescriptor(LP, 'href').get;
    var navigateTo = function (url, replace) {
      var target = resolve(usv(url));
      var cur = parseURL(docURL());
      var p = parseURL(target);
      // A change of fragment only is a same-document navigation (`hashchange`).
      if (p && cur && p.href.split('#')[0] === cur.href.split('#')[0] && p.hash !== '' ) {
        if (p.href !== cur.href) {
          if (!replace) hist.added++;
          N.urlChanged(p.href, !!replace);
          var ev = new Event('hashchange');
          hide(ev, 'oldURL', cur.href); hide(ev, 'newURL', p.href);
          G.dispatchEvent(ev);
        }
        return;
      }
      N.navigate(target, !!replace);
    };
    Object.defineProperty(LP, 'href', { get: hrefGet, set: function (v) { navigateTo(v, false); }, configurable: true, enumerable: true });
    ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'].forEach(function (k) {
      var d = Object.getOwnPropertyDescriptor(LP, k);
      if (!d) return;
      Object.defineProperty(LP, k, {
        get: d.get, configurable: true, enumerable: true,
        set: function (v) {
          var u = new URL(docURL());
          u[k] = v;
          navigateTo(u.href, false);
        }
      });
    });
    hide(LP, 'assign', function assign(url) { navigateTo(url, false); });
    hide(LP, 'replace', function replace(url) { navigateTo(url, true); });
    hide(LP, 'reload', function reload() { N.navigate(docURL(), true); });
  }

  // ---- document.cookie ----
  var DP = G.Document && G.Document.prototype;
  if (DP) {
    Object.defineProperty(DP, 'cookie', {
      get: function () { return N.cookie(); },
      set: function (v) { N.setCookie(String(v)); },
      configurable: true, enumerable: true
    });
  }

  // ---- structuredClone (HTML §2.7; plain data, Date, RegExp, Map, Set, arrays, cycles) ----
  function clone(v, seen) {
    if (v === null || (typeof v !== 'object' && typeof v !== 'function')) {
      if (typeof v === 'symbol') throw domError('DataCloneError', String(v) + ' could not be cloned.');
      return v;
    }
    if (typeof v === 'function') throw domError('DataCloneError', 'function could not be cloned.');
    if (seen.has(v)) return seen.get(v);
    var out;
    if (Array.isArray(v)) {
      out = []; seen.set(v, out);
      for (var i = 0; i < v.length; i++) if (i in v) out[i] = clone(v[i], seen);
      out.length = v.length;
      return out;
    }
    if (v instanceof Date) { out = new Date(v.getTime()); seen.set(v, out); return out; }
    if (v instanceof RegExp) { out = new RegExp(v.source, v.flags); seen.set(v, out); return out; }
    if (v instanceof Map) { out = new Map(); seen.set(v, out); v.forEach(function (val, k) { out.set(clone(k, seen), clone(val, seen)); }); return out; }
    if (v instanceof Set) { out = new Set(); seen.set(v, out); v.forEach(function (val) { out.add(clone(val, seen)); }); return out; }
    if (v instanceof Error) { out = new Error(v.message); hide(out, 'name', v.name); seen.set(v, out); return out; }
    if (v instanceof Blob) return v;
    if (typeof ArrayBuffer === 'function') {
      if (v instanceof ArrayBuffer) { out = v.slice(0); seen.set(v, out); return out; }
      if (ArrayBuffer.isView(v) && !(typeof DataView === 'function' && v instanceof DataView)) {
        out = new v.constructor(v); seen.set(v, out); return out;
      }
    }
    if (v instanceof Node || v instanceof EventTarget) throw domError('DataCloneError', 'Platform object could not be cloned.');
    if (v instanceof Boolean || v instanceof Number || v instanceof String) { out = Object(v.valueOf()); seen.set(v, out); return out; }
    out = {}; seen.set(v, out);
    Object.keys(v).forEach(function (k) { out[k] = clone(v[k], seen); });
    return out;
  }
  expose('structuredClone', function structuredClone(v) {
    if (arguments.length < 1) throw new TypeError("Failed to execute 'structuredClone': 1 argument required.");
    return clone(v, new Map());
  });
})
