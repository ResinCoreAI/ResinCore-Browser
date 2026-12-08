//! WP-W0 smoke test: a realm over a hand-built document, read through the generated
//! bindings, plus the wrapper table, the collector and the host hooks.

use std::sync::{Arc, Mutex};

use resincore_dom::{Document, Namespace, NodeId};
use resincore_script::vm::{EvalError, RuntimeLimits, Value};
use resincore_webapi::{
    ConsoleLevel, DocumentInfo, EventTarget, HostHooks, NavigatorInfo, NullHooks, ReadyState,
    TaskId, TaskSource, TimerId, WebRealm,
};

#[derive(Default)]
struct Log {
    console: Vec<(ConsoleLevel, String)>,
    timers: Vec<(TimerId, u32, bool)>,
    cleared: Vec<TimerId>,
    frames_requested: u32,
}

#[derive(Clone, Default)]
struct FakeHooks(Arc<Mutex<Log>>);

impl FakeHooks {
    fn log(&self) -> std::sync::MutexGuard<'_, Log> {
        self.0.lock().unwrap()
    }
}

impl HostHooks for FakeHooks {
    fn now(&self) -> f64 {
        1234.5
    }
    fn console(&mut self, level: ConsoleLevel, message: &str) {
        self.log().console.push((level, message.to_string()));
    }
    fn set_timer(&mut self, id: TimerId, delay_ms: u32, repeat: bool) {
        self.log().timers.push((id, delay_ms, repeat));
    }
    fn clear_timer(&mut self, id: TimerId) {
        self.log().cleared.push(id);
    }
    fn request_animation_frame(&mut self) {
        self.log().frames_requested += 1;
    }
    fn queue_task(&mut self, _source: TaskSource, _task: TaskId) {}
}

/// `<html><head><title>t</title></head><body><p id="x" class="c">hello</p></body></html>`
fn fake_document() -> (Document, NodeId) {
    let mut d = Document::new();
    let el = |d: &mut Document, name: &str| {
        let a = d.intern(name).unwrap();
        d.create_element(Namespace::Html, a).unwrap()
    };
    let html = el(&mut d, "html");
    let head = el(&mut d, "head");
    let title = el(&mut d, "title");
    let body = el(&mut d, "body");
    let p = el(&mut d, "p");
    let root = d.root();
    d.append_child(root, html).unwrap();
    d.append_child(html, head).unwrap();
    d.append_child(head, title).unwrap();
    d.append_child(html, body).unwrap();
    d.append_child(body, p).unwrap();
    let id = d.intern("id").unwrap();
    let class = d.intern("class").unwrap();
    d.set_attribute(p, Namespace::None, id, "x").unwrap();
    d.set_attribute(p, Namespace::None, class, "c").unwrap();
    let text = d.create_text("hello").unwrap();
    d.append_child(p, text).unwrap();
    (d, body)
}

fn realm_with(limits: RuntimeLimits) -> (WebRealm, FakeHooks) {
    let hooks = FakeHooks::default();
    let (doc, _) = fake_document();
    let realm = WebRealm::new(doc, Box::new(hooks.clone()), limits).expect("realm");
    (realm, hooks)
}

fn realm() -> (WebRealm, FakeHooks) {
    realm_with(RuntimeLimits::default())
}

fn eval_str(r: &mut WebRealm, src: &str) -> String {
    match r.eval(src) {
        Ok(v) => r.runtime().display(v),
        Err(EvalError::Thrown { message, .. }) => panic!("{src}: threw {message}"),
        Err(e) => panic!("{src}: {e:?}"),
    }
}

fn eval_true(r: &mut WebRealm, src: &str) {
    assert_eq!(eval_str(r, src), "true", "{src}");
}

#[test]
fn document_body_tag_name() {
    let (mut r, _) = realm();
    assert_eq!(eval_str(&mut r, "document.body.tagName"), "BODY");
}

#[test]
fn smoke_under_gc_stress() {
    let limits = RuntimeLimits {
        gc_stress: true,
        ..RuntimeLimits::default()
    };
    let (mut r, _) = realm_with(limits);
    assert_eq!(eval_str(&mut r, "document.body.tagName"), "BODY");
    eval_true(
        &mut r,
        "var a = document.createElement('div'); a.appendChild(document.createElement('b'));\
         a.firstChild.parentNode === a && document.body === document.body",
    );
}

#[test]
fn interfaces_and_prototypes() {
    let (mut r, _) = realm();
    for src in [
        "Object.getPrototypeOf(document.body) === HTMLElement.prototype",
        "Object.getPrototypeOf(HTMLElement.prototype) === Element.prototype",
        "Object.getPrototypeOf(Element.prototype) === Node.prototype",
        "Object.getPrototypeOf(Node.prototype) === EventTarget.prototype",
        "Object.getPrototypeOf(Element) === Node",
        "document instanceof Document && document instanceof Node",
        "document.body instanceof EventTarget",
        "Node.ELEMENT_NODE === 1 && document.body.TEXT_NODE === 3",
        "typeof Node === 'function' && Node.prototype.constructor === Node",
        "Object.getPrototypeOf(window) === Window.prototype",
        "window === this && self === window && window.window === window",
        "window instanceof EventTarget",
        "typeof console.log === 'function'",
        "Object.keys(Node.prototype).indexOf('nodeType') >= 0",
        "!Object.prototype.propertyIsEnumerable.call(window, 'Node')",
    ] {
        eval_true(&mut r, src);
    }
}

#[test]
fn brand_checks_throw() {
    let (mut r, _) = realm();
    for src in [
        "try { new Node(); false } catch (e) { e instanceof TypeError }",
        "try { Node(); false } catch (e) { e instanceof TypeError }",
        "try { Object.getOwnPropertyDescriptor(Element.prototype, 'tagName').get.call({}); false }\
         catch (e) { e instanceof TypeError && e.message === 'Illegal invocation' }",
        "try { Object.getOwnPropertyDescriptor(Element.prototype, 'tagName').get.call(document); false }\
         catch (e) { e instanceof TypeError }",
        "try { document.body.appendChild({}); false } catch (e) { e instanceof TypeError }",
        "try { Event('x'); false } catch (e) { e instanceof TypeError }",
    ] {
        eval_true(&mut r, src);
    }
}

#[test]
fn tree_reading() {
    let (mut r, _) = realm();
    for (src, want) in [
        ("document.nodeName", "#document"),
        ("document.nodeType", "9"),
        ("document.documentElement.tagName", "HTML"),
        ("document.head.firstChild.localName", "title"),
        ("document.getElementById('x').className", "c"),
        ("document.getElementById('x').textContent", "hello"),
        ("document.getElementById('x').firstChild.nodeName", "#text"),
        ("document.getElementById('x').firstChild.nodeValue", "hello"),
        ("document.body.parentNode.tagName", "HTML"),
        ("document.documentElement.parentElement", "null"),
        ("document.getElementById('nope')", "null"),
        ("document.body.namespaceURI", "http://www.w3.org/1999/xhtml"),
        ("document.compatMode", "CSS1Compat"),
        ("document.readyState", "loading"),
        ("document.body.ownerDocument === document", "true"),
        (
            "document.contains(document.body) && !document.body.contains(document)",
            "true",
        ),
        ("document.body.isConnected", "true"),
    ] {
        assert_eq!(eval_str(&mut r, src), want, "{src}");
    }
    r.set_ready_state(ReadyState::Complete);
    assert_eq!(eval_str(&mut r, "document.readyState"), "complete");
}

#[test]
fn tree_mutation() {
    let (mut r, _) = realm();
    eval_true(
        &mut r,
        "var d = document.createElement('DIV'); d.id = 'n'; d.setAttribute('Data-X', '1');\
         document.body.appendChild(d);\
         d.isConnected && document.getElementById('n') === d && d.getAttribute('data-x') === '1'\
         && d.hasAttribute('DATA-X') && d.tagName === 'DIV'",
    );
    eval_true(
        &mut r,
        "d.textContent = 'hi'; d.removeAttribute('data-x');\
         d.textContent === 'hi' && !d.hasAttribute('data-x') && d.firstChild.nodeType === 3",
    );
    eval_true(
        &mut r,
        "document.body.insertBefore(d, document.body.firstChild);\
         document.body.firstChild === d && document.body.removeChild(d) === d && !d.isConnected",
    );
    eval_true(
        &mut r,
        "try { d.appendChild(d); false } catch (e) { e.message.indexOf('HierarchyRequestError') === 0 }",
    );
    eval_true(
        &mut r,
        "try { document.body.removeChild(d); false } catch (e) { e instanceof TypeError }",
    );
}

#[test]
fn wrappers_are_cached_and_connected_ones_retained() {
    let (mut r, _) = realm();
    eval_true(&mut r, "document.body === document.body");
    eval_str(
        &mut r,
        "document.body.expando = 42; document.getElementById('x').mark = 'm'",
    );
    let before = r.runtime().wrapper_count();
    r.runtime().collect_garbage();
    assert_eq!(r.runtime().wrapper_count(), before);
    eval_true(&mut r, "document.body.expando === 42");
    eval_true(&mut r, "document.getElementById('x').mark === 'm'");
}

#[test]
fn detached_cycles_are_collected() {
    let (mut r, _) = realm();
    eval_str(&mut r, "document.nodeType"); // the document's own (retained) wrapper
    r.runtime().collect_garbage();
    let base = r.runtime().wrapper_count();
    assert_eq!(base, 1);
    // A JS ↔ DOM cycle in a detached subtree with no reference left.
    eval_str(
        &mut r,
        "(function () {\
           for (var i = 0; i < 100; i++) {\
             var d = document.createElement('div'); var s = document.createElement('span');\
             d.appendChild(s); d.child = s; s.owner = d; d.self = d;\
           }\
         })()",
    );
    assert!(r.runtime().wrapper_count() >= base + 200);
    r.runtime().collect_garbage();
    assert_eq!(r.runtime().wrapper_count(), base);
}

#[test]
fn detached_subtree_lives_as_a_group() {
    let (mut r, _) = realm();
    // Only the child is referenced; the parent's wrapper (with its expando) must survive
    // because they are in the same detached tree.
    eval_str(
        &mut r,
        "var kept = (function () {\
           var d = document.createElement('div'); d.appendChild(document.createElement('i'));\
           d.expando = 'parent'; return d.firstChild;\
         })()",
    );
    r.runtime().collect_garbage();
    eval_true(&mut r, "kept.parentNode.expando === 'parent'");
    // Removing a node from the document makes its wrapper collectable.
    eval_str(
        &mut r,
        "document.body.appendChild(document.createElement('em')).tag = 1;\
         kept = null;",
    );
    r.runtime().collect_garbage();
    let with_em = r.runtime().wrapper_count();
    eval_str(
        &mut r,
        "document.body.removeChild(document.body.lastChild); undefined",
    );
    r.runtime().collect_garbage();
    assert!(r.runtime().wrapper_count() < with_em);
}

#[test]
fn console_goes_to_hooks() {
    let (mut r, hooks) = realm();
    eval_str(
        &mut r,
        "console.log('a', 1, true, null); console.error({}); console.assert(true, 'no');\
         console.assert(false, 'yes')",
    );
    let log = hooks.log();
    assert_eq!(
        log.console,
        [
            (ConsoleLevel::Log, "a 1 true null".to_string()),
            (ConsoleLevel::Error, "[object Object]".to_string()),
            (ConsoleLevel::Error, "Assertion failed: yes".to_string()),
        ]
    );
}

#[test]
fn timers_go_through_hooks() {
    let (mut r, hooks) = realm();
    eval_str(
        &mut r,
        "var out = []; var t = setTimeout(function (a, b) { out.push(a + b); }, 10, 1, 2);\
         var i = setInterval(function () { out.push('i'); }, -5);\
         var gone = setTimeout(function () { out.push('never'); }, 0); clearTimeout(gone);",
    );
    let (t, i, gone) = {
        let log = hooks.log();
        assert_eq!(log.timers.len(), 3);
        assert_eq!((log.timers[0].1, log.timers[0].2), (10, false));
        assert_eq!((log.timers[1].1, log.timers[1].2), (0, true));
        assert_eq!(log.cleared, [log.timers[2].0]);
        (log.timers[0].0, log.timers[1].0, log.timers[2].0)
    };
    r.runtime().collect_garbage();
    r.fire_timer(t).unwrap();
    r.fire_timer(t).unwrap(); // one-shot: already forgotten
    r.fire_timer(gone).unwrap();
    r.fire_timer(i).unwrap();
    r.fire_timer(i).unwrap();
    assert_eq!(eval_str(&mut r, "out.join()"), "3,i,i");
    eval_str(&mut r, "clearInterval(i)");
    r.fire_timer(i).unwrap();
    assert_eq!(eval_str(&mut r, "out.join()"), "3,i,i");
    // A throwing timer reports its exception.
    eval_str(
        &mut r,
        "setTimeout(function () { throw new Error('boom'); })",
    );
    let id = hooks.log().timers.last().unwrap().0;
    match r.fire_timer(id) {
        Err(EvalError::Thrown { message, .. }) => assert_eq!(message, "Error: boom"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn animation_frames_take_host_time() {
    let (mut r, hooks) = realm();
    eval_str(
        &mut r,
        "var times = []; requestAnimationFrame(function (t) { times.push(t);\
           requestAnimationFrame(function (t) { times.push('next ' + t); }); });\
         var c = requestAnimationFrame(function () { times.push('cancelled'); });\
         cancelAnimationFrame(c);",
    );
    assert_eq!(hooks.log().frames_requested, 1);
    r.runtime().collect_garbage();
    r.run_animation_frame_callbacks(16.5).unwrap();
    assert_eq!(eval_str(&mut r, "times.join()"), "16.5");
    r.run_animation_frame_callbacks(33.0).unwrap();
    assert_eq!(eval_str(&mut r, "times.join()"), "16.5,next 33");
}

#[test]
fn microtasks_and_events() {
    let (mut r, _) = realm();
    eval_true(
        &mut r,
        "var order = []; queueMicrotask(function () { order.push('micro'); }); order.push('sync');\
         order.length === 1",
    );
    assert_eq!(eval_str(&mut r, "order.join()"), "sync,micro");
    eval_true(
        &mut r,
        "var e = new Event('go', { bubbles: true, cancelable: true }); e.preventDefault();\
         e.type === 'go' && e.bubbles && e.defaultPrevented && !e.composed && e.target === null\
         && e.eventPhase === Event.NONE && e.timeStamp === 1234.5 && e instanceof Event",
    );
    eval_true(
        &mut r,
        "var f = new Event('x'); f.preventDefault(); !f.defaultPrevented && !f.bubbles",
    );
    eval_true(&mut r, "document.addEventListener('x', null) === undefined");
}

#[test]
fn listeners_capture_bubble_and_options() {
    let (mut r, hooks) = realm();
    eval_true(
        &mut r,
        "var log = []; var p = document.getElementById('x');         function h(tag) { return function (e) { log.push(tag + ':' + e.eventPhase); }; }         window.addEventListener('go', h('wc'), true); window.addEventListener('go', h('wb'));         document.addEventListener('go', h('dc'), { capture: true });         document.body.addEventListener('go', h('bb'));         var once = h('once'); p.addEventListener('go', once, { once: true });         p.addEventListener('go', h('pt'));         p.dispatchEvent(new Event('go', { bubbles: true }));         p.dispatchEvent(new Event('go'));         true",
    );
    assert_eq!(
        eval_str(&mut r, "log.join()"),
        "wc:1,dc:1,once:2,pt:2,bb:3,wb:3,wc:1,dc:1,pt:2"
    );
    // stopPropagation, a duplicate add, removal, handleEvent and preventDefault.
    eval_true(
        &mut r,
        "var n = 0; function inc() { n++; } var b = document.body;         b.addEventListener('t', inc); b.addEventListener('t', inc);         b.addEventListener('t', { handleEvent: function (e) { n += 10; e.stopImmediatePropagation(); } });         b.addEventListener('t', inc);         b.addEventListener('t', function (e) { e.preventDefault(); }, { passive: true });         var ok = b.dispatchEvent(new Event('t', { cancelable: true }));         b.removeEventListener('t', inc);         b.dispatchEvent(new Event('t'));         ok && n === 21",
    );
    // A listener that throws is reported and the others still run.
    eval_true(
        &mut r,
        "var ran = false; var q = document.createElement('i');         q.addEventListener('z', function () { throw new Error('boom'); });         q.addEventListener('z', function (e) { ran = e.target === q && e.isTrusted === false; });         q.dispatchEvent(new Event('z')) && ran",
    );
    assert!(
        hooks
            .log()
            .console
            .iter()
            .any(|(l, m)| *l == ConsoleLevel::Error && m == "Uncaught Error: boom")
    );
    eval_true(
        &mut r,
        "var e2 = new Event('w'); document.body.dispatchEvent(e2);         e2.eventPhase === 0 && e2.currentTarget === null && e2.target === document.body",
    );
}

#[test]
fn host_fired_events() {
    let (mut r, _) = realm();
    eval_true(
        &mut r,
        "var seen = []; document.addEventListener('DOMContentLoaded', function (e) {           seen.push('dcl:' + e.isTrusted + ':' + (e.target === document)); });         window.onload = function (e) { seen.push('load:' + (e.target === document)); return false; };         window.addEventListener('beforeunload', function (e) { e.preventDefault(); });         true",
    );
    assert!(matches!(
        r.fire_event(EventTarget::Document, "DOMContentLoaded", true, false),
        Ok(true)
    ));
    assert!(matches!(
        r.fire_event(EventTarget::Window, "load", false, false),
        Ok(true)
    ));
    assert!(matches!(
        r.fire_event(EventTarget::Window, "beforeunload", false, true),
        Ok(false)
    ));
    assert_eq!(eval_str(&mut r, "seen.join()"), "dcl:true:true,load:false");
}

#[test]
fn location_navigator_performance() {
    let (mut r, _) = realm();
    r.set_document_info(DocumentInfo {
        url: "https://example.com:8443/a/b?q=1#frag".into(),
        charset: "windows-1252".into(),
        content_type: "text/html".into(),
    });
    r.set_navigator(NavigatorInfo {
        user_agent: "UA/1".into(),
        platform: "Win32".into(),
        languages: vec!["fr-FR".into(), "en".into()],
        hardware_concurrency: 8,
    });
    for src in [
        "location === window.location && location instanceof Location",
        "location.href === 'https://example.com:8443/a/b?q=1#frag' && String(location) === location.href",
        "location.origin === 'https://example.com:8443' && location.protocol === 'https:'",
        "location.host === 'example.com:8443' && location.hostname === 'example.com'",
        "location.port === '8443' && location.pathname === '/a/b'",
        "location.search === '?q=1' && location.hash === '#frag'",
        "document.URL === location.href && document.documentURI === document.URL",
        "document.characterSet === 'windows-1252' && document.contentType === 'text/html'",
        "navigator.userAgent === 'UA/1' && navigator.platform === 'Win32'",
        "navigator.language === 'fr-FR' && navigator.languages.join() === 'fr-FR,en'",
        "navigator.hardwareConcurrency === 8 && navigator === window.navigator",
        "performance.now() === 1234.5 && typeof performance.timeOrigin === 'number'",
        "performance instanceof EventTarget",
    ] {
        eval_true(&mut r, src);
    }
}

#[test]
fn null_hooks_realm() {
    let (doc, body) = fake_document();
    let mut r = WebRealm::new(
        doc,
        Box::new(NullHooks::default()),
        RuntimeLimits::default(),
    )
    .expect("realm");
    let v = r.wrap_node(body).unwrap();
    let again = r.eval("document.body").unwrap();
    assert!(v.as_object().is_some());
    assert_eq!(v.as_object(), again.as_object());
    assert!(r.eval("console.log(1)").is_ok_and(Value::is_undefined));
}
