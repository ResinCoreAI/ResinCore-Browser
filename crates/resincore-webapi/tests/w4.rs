//! WP-W4: rendering-related Web APIs (viewport and `matchMedia`, geometry, computed style,
//! `MessageChannel`/`postMessage`, the three observers, `dataset`, `attributes`, DOMParser)
//! over a realm with hooks that fake a layout.

use std::sync::{Arc, Mutex};

use resincore_dom::{Document, NodeId};
use resincore_script::vm::{EvalError, RuntimeLimits};
use resincore_webapi::{
    ConsoleLevel, CssRect, DocumentInfo, ElementGeometry, HostHooks, TaskId, TaskSource, TimerId,
    ViewportInfo, WebRealm,
};

#[derive(Default)]
struct Log {
    tasks: Vec<TaskId>,
    console: Vec<String>,
    scrolls: Vec<(bool, f64, f64)>,
    viewport: Option<ViewportInfo>,
}

struct Hooks(Arc<Mutex<Log>>);

/// Whether element `node` has attribute `name`.
fn has_attr(doc: &Document, node: NodeId, name: &str) -> bool {
    doc.get(node)
        .is_some_and(|n| n.attrs().any(|a| a.name_str == name))
}

/// The fake layout: every element is a 100 × 20 box at (10, 20 × depth) with a 1 px border;
/// elements with `data-hidden` have no box.
fn fake_geometry(doc: &Document, node: NodeId) -> Option<ElementGeometry> {
    let n = doc.get(node)?;
    if has_attr(doc, node, "data-hidden") {
        return Some(ElementGeometry::default());
    }
    let mut depth = 0.0;
    let mut up = n.parent();
    while let Some(a) = up {
        depth += 1.0;
        up = a.parent();
    }
    Some(ElementGeometry {
        rects: vec![CssRect {
            x: 10.0,
            y: 20.0 * depth,
            width: 100.0,
            height: 20.0,
        }],
        border: [1.0; 4],
        scroll: (0.0, 0.0),
        scroll_size: (98.0, 18.0),
        offset_parent: n.parent().map(|p| p.id()),
        offset: (0.0, 20.0),
    })
}

impl HostHooks for Hooks {
    fn now(&self) -> f64 {
        0.0
    }
    fn console(&mut self, _level: ConsoleLevel, message: &str) {
        self.0.lock().unwrap().console.push(message.to_owned());
    }
    fn set_timer(&mut self, _id: TimerId, _delay_ms: u32, _repeat: bool) {}
    fn clear_timer(&mut self, _id: TimerId) {}
    fn request_animation_frame(&mut self) {}
    fn queue_task(&mut self, source: TaskSource, task: TaskId) {
        assert_eq!(source, TaskSource::PostedMessage);
        self.0.lock().unwrap().tasks.push(task);
    }
    fn viewport(&self) -> ViewportInfo {
        self.0.lock().unwrap().viewport.unwrap_or_default()
    }
    fn element_geometry(&mut self, doc: &mut Document, node: NodeId) -> Option<ElementGeometry> {
        fake_geometry(doc, node)
    }
    fn computed_style(&mut self, doc: &mut Document, node: NodeId) -> Vec<(String, String)> {
        let display = if has_attr(doc, node, "data-hidden") {
            "none"
        } else {
            "block"
        };
        vec![
            ("display".into(), display.into()),
            ("padding-left".into(), "2px".into()),
            ("padding-top".into(), "0px".into()),
            ("padding-right".into(), "2px".into()),
            ("padding-bottom".into(), "0px".into()),
            ("background-color".into(), "rgb(1, 2, 3)".into()),
        ]
    }
    fn scroll_to(&mut self, _doc: &mut Document, node: Option<NodeId>, x: f64, y: f64) {
        self.0.lock().unwrap().scrolls.push((node.is_some(), x, y));
    }
}

fn realm(html: &str) -> (WebRealm, Arc<Mutex<Log>>) {
    let log = Arc::new(Mutex::new(Log::default()));
    let doc = resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
    let mut r =
        WebRealm::new(doc, Box::new(Hooks(log.clone())), RuntimeLimits::default()).expect("realm");
    r.set_document_info(DocumentInfo {
        url: "https://example.test/page".into(),
        ..DocumentInfo::default()
    });
    (r, log)
}

fn eval(r: &mut WebRealm, src: &str) -> String {
    match r.eval(src) {
        Ok(v) => {
            let _ = r.checkpoint();
            r.runtime().display(v)
        }
        Err(EvalError::Thrown { message, .. }) => format!("threw {message}"),
        Err(e) => format!("error {e:?}"),
    }
}

/// Run the posted tasks the realm queued (and those they queue), with checkpoints.
fn run_tasks(r: &mut WebRealm, log: &Arc<Mutex<Log>>) {
    for _ in 0..100 {
        let tasks = std::mem::take(&mut log.lock().unwrap().tasks);
        if tasks.is_empty() {
            return;
        }
        for t in tasks {
            r.run_task(t).expect("task");
            r.checkpoint().expect("checkpoint");
        }
    }
}

#[test]
fn class_list_iterates_and_attributes_are_live() {
    let (mut r, _) = realm("<div id=a class='x lenis y' data-foo-bar=1 title=t></div>");
    assert_eq!(
        eval(
            &mut r,
            "var a = document.getElementById('a'); Array.from(a.classList).join(',')"
        ),
        "x,lenis,y"
    );
    assert_eq!(
        eval(&mut r, "var s = ''; for (const c of a.classList) s += c; s"),
        "xlenisy"
    );
    assert_eq!(
        eval(
            &mut r,
            "var at = a.attributes; at.length + ':' + at[0].name + '=' + at[0].value + ':' + \
             at.getNamedItem('title').value"
        ),
        "4:id=a:t"
    );
    // React's reset loop needs the collection to be live.
    assert_eq!(
        eval(
            &mut r,
            "while (at.length) a.removeAttributeNode(at[0]); a.getAttributeNames().length"
        ),
        "0"
    );
}

#[test]
fn dataset_maps_data_attributes() {
    let (mut r, _) = realm("<div id=a data-foo-bar=1></div>");
    assert_eq!(
        eval(
            &mut r,
            "var d = document.getElementById('a').dataset; d.motion = 'off'; \
             [d.fooBar, document.getElementById('a').getAttribute('data-motion'), \
              Object.keys(d).join('|'), 'fooBar' in d, delete d.fooBar, d.fooBar].join(',')"
        ),
        "1,off,fooBar|motion,true,true,"
    );
}

#[test]
fn collections_index_and_errors_have_stacks() {
    let (mut r, _) = realm("<div id=a class='p q'></div><input name='n\"x'>");
    assert_eq!(
        eval(
            &mut r,
            "var c = document.getElementById('a').classList; \
             [c[0], c[1], c[2], c.length, 1 in c, c instanceof DOMTokenList, \
              Array.prototype.slice.call(c).join('+')].join(',')"
        ),
        "p,q,,2,true,true,p+q"
    );
    assert_eq!(
        eval(&mut r, "c.add('z'); c.contains('z') + ':' + c[2]"),
        "true:z"
    );
    // core-js replaces the iterator of DOM collections with `Array.prototype.values`.
    assert_eq!(
        eval(
            &mut r,
            "DOMTokenList.prototype[Symbol.iterator] = Array.prototype.values; \
             Array.from(c).join(',')"
        ),
        "p,q,z"
    );
    assert_eq!(
        eval(&mut r, "document.getElementsByName('n\"x').length"),
        "1"
    );
    assert_eq!(
        eval(
            &mut r,
            r"var e = new TypeError('boom'); [e.stack.split('\n')[0],
              e.stack.indexOf('\n    at') > 0].join('|')"
        ),
        "TypeError: boom|true"
    );
}

/// Hooks that serve modules from a table at once (on the next `serve_modules`).
struct ModHooks(Arc<Mutex<Vec<String>>>);

impl HostHooks for ModHooks {
    fn now(&self) -> f64 {
        0.0
    }
    fn console(&mut self, _level: ConsoleLevel, _message: &str) {}
    fn set_timer(&mut self, _id: TimerId, _delay_ms: u32, _repeat: bool) {}
    fn clear_timer(&mut self, _id: TimerId) {}
    fn request_animation_frame(&mut self) {}
    fn queue_task(&mut self, _source: TaskSource, _task: TaskId) {}
    fn load_module(
        &mut self,
        request: &resincore_webapi::ModuleRequest,
    ) -> Result<(), resincore_webapi::ModuleLoadError> {
        self.0.lock().unwrap().push(request.specifier.clone());
        Ok(())
    }
}

#[test]
fn modules_resolve_load_and_run() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let doc = resincore_html::parse_str(
        "<div id=root></div>",
        &resincore_html::ParseOptions::default(),
    )
    .document;
    let mut r = WebRealm::new(
        doc,
        Box::new(ModHooks(asked.clone())),
        RuntimeLimits::default(),
    )
    .expect("realm");
    r.set_document_info(DocumentInfo {
        url: "https://app.test/index.html".into(),
        ..DocumentInfo::default()
    });
    r.eval_module(
        "https://app.test/index.html#module-1",
        "import { render } from './assets/main.js'; render('hi');",
    )
    .expect("main");
    assert_eq!(*asked.lock().unwrap(), ["https://app.test/assets/main.js"]);
    r.provide_module(
        "https://app.test/assets/main.js",
        Ok("import { tag } from '/assets/dep.js';\
            export function render(t) { document.getElementById('root').textContent = tag + t + ':' + import.meta.url; }"),
    )
    .expect("main.js");
    assert_eq!(asked.lock().unwrap().len(), 2);
    assert!(eval(&mut r, "document.getElementById('root').textContent").is_empty());
    r.provide_module(
        "https://app.test/assets/dep.js",
        Ok("export const tag = '>';"),
    )
    .expect("dep.js");
    let _ = r.checkpoint();
    assert_eq!(
        eval(&mut r, "document.getElementById('root').textContent"),
        ">hi:https://app.test/assets/main.js"
    );
    // A bare specifier (no import map) fails to resolve.
    let e = r.eval_module("https://app.test/index.html#module-2", "import 'react';");
    assert!(
        matches!(e, Err(EvalError::Thrown { ref message, .. }) if message.contains("react")),
        "{e:?}"
    );
}

#[test]
fn match_media_and_viewport() {
    let (mut r, log) = realm("<p>x</p>");
    assert_eq!(
        eval(
            &mut r,
            "[innerWidth, innerHeight, devicePixelRatio, scrollY, \
              matchMedia('(min-width: 1000px)').matches, \
              matchMedia('(max-width: 600px)').matches, \
              matchMedia('(prefers-color-scheme: dark)').matches, \
              matchMedia('(hover: hover) and (pointer: fine)').matches].join()"
        ),
        "1280,800,1,0,true,false,false,true"
    );
    // A change of the viewport reaches `change` listeners at the next rendering update.
    eval(
        &mut r,
        "var seen = []; var mq = matchMedia('(max-width: 600px)'); \
         mq.addEventListener('change', function (e) { seen.push(e.matches + ':' + e.media); }); \
         addEventListener('resize', function () { seen.push('resize:' + innerWidth); });",
    );
    log.lock().unwrap().viewport = Some(ViewportInfo {
        width: 500.0,
        height: 800.0,
        ..ViewportInfo::default()
    });
    r.update_rendering().expect("rendering");
    let _ = r.checkpoint();
    assert_eq!(
        eval(&mut r, "seen.join('|')"),
        "resize:500|true:(max-width: 600px)"
    );
}

#[test]
fn posted_messages_are_tasks_in_order() {
    let (mut r, log) = realm("<p>x</p>");
    eval(
        &mut r,
        "var order = []; var ch = new MessageChannel(); \
         ch.port1.onmessage = function (e) { order.push('port:' + e.data.n); }; \
         addEventListener('message', function (e) { order.push('window:' + e.data); }); \
         ch.port2.postMessage({ n: 1 }); postMessage('w', '*'); ch.port2.postMessage({ n: 2 }); \
         Promise.resolve().then(function () { order.push('micro'); }); order.push('sync');",
    );
    assert_eq!(eval(&mut r, "order.join()"), "sync,micro");
    assert!(log.lock().unwrap().tasks.len() >= 3);
    run_tasks(&mut r, &log);
    assert_eq!(
        eval(&mut r, "order.join()"),
        "sync,micro,port:1,window:w,port:2"
    );
    // structuredClone copies (and keeps cycles).
    assert_eq!(
        eval(
            &mut r,
            "var o = { a: [1, { b: 2 }], d: new Date(5), m: new Map([[1, 2]]) }; o.self = o; \
             var c = structuredClone(o); \
             [c !== o, c.a[1].b, c.d.getTime(), c.m.get(1), c.self === c].join()"
        ),
        "true,2,5,2,true"
    );
}

#[test]
fn mutation_observer_records() {
    let (mut r, _) = realm("<div id=a><i>gone</i><span id=s>t</span></div>");
    assert_eq!(
        eval(
            &mut r,
            "var recs = []; var a = document.getElementById('a'); \
             var mo = new MutationObserver(function (list, obs) { \
               list.forEach(function (m) { recs.push(m.type + ':' + (m.attributeName || '') + \
                 ':' + m.addedNodes.length + ':' + m.removedNodes.length + ':' + m.oldValue); }); }); \
             mo.observe(a, { childList: true, attributes: true, attributeOldValue: true, \
                             subtree: true, characterData: true, characterDataOldValue: true }); \
             a.setAttribute('title', 'one'); a.setAttribute('title', 'two'); \
             a.appendChild(document.createElement('b')); \
             document.getElementById('s').firstChild.data = 'u'; \
             a.removeChild(a.firstChild); \
             recs.length"
        ),
        // Delivered at the microtask checkpoint, not synchronously.
        "0"
    );
    assert_eq!(
        eval(&mut r, "recs.join('|')"),
        "attributes:title:0:0:null|attributes:title:0:0:one|childList::1:0:null|\
         characterData::0:0:null|childList::0:1:null"
    );
    assert_eq!(
        eval(
            &mut r,
            "recs = []; mo.disconnect(); a.setAttribute('x', '1'); \
             var mo2 = new MutationObserver(function () {}); \
             mo2.observe(a, { attributes: true, attributeFilter: ['y'] }); \
             a.setAttribute('x', '2'); a.setAttribute('y', '3'); \
             var t = mo2.takeRecords(); t.length + ':' + t[0].attributeName + ':' + recs.length"
        ),
        "1:y:0"
    );
}

#[test]
fn geometry_and_computed_style_come_from_the_host() {
    let (mut r, log) = realm("<div id=a><p id=p>x</p></div><div id=h data-hidden></div>");
    assert_eq!(
        eval(
            &mut r,
            "var p = document.getElementById('p'); var b = p.getBoundingClientRect(); \
             [b.x, b.y, b.width, b.height, b.right, b.bottom, b instanceof DOMRect, \
              p.clientWidth, p.clientHeight, p.offsetTop, p.offsetParent.id, \
              p.getClientRects().length].join()"
        ),
        // <p> is at depth 4 (document > html > body > div > p).
        "10,80,100,20,110,100,true,98,18,20,a,1"
    );
    assert_eq!(
        eval(
            &mut r,
            "var h = document.getElementById('h'); \
             [h.getBoundingClientRect().width, h.getClientRects().length, \
              getComputedStyle(h).display, getComputedStyle(p).backgroundColor, \
              getComputedStyle(p).getPropertyValue('padding-left'), \
              h.checkVisibility(), p.checkVisibility()].join()"
        ),
        "0,0,none,rgb(1, 2, 3),2px,false,true"
    );
    eval(&mut r, "scrollTo(0, 120); p.scrollTop = 5;");
    assert_eq!(
        log.lock().unwrap().scrolls,
        [(false, 0.0, 120.0), (true, 0.0, 5.0)]
    );
}

#[test]
fn resize_and_intersection_observers_report_at_rendering() {
    let (mut r, _) = realm("<div id=a>x</div><div id=h data-hidden></div>");
    eval(
        &mut r,
        "var out = []; var a = document.getElementById('a'), h = document.getElementById('h'); \
         new ResizeObserver(function (es) { es.forEach(function (e) { \
           out.push('ro:' + e.target.id + ':' + e.contentRect.width + 'x' + e.contentRect.height); }); \
         }).observe(a); \
         new IntersectionObserver(function (es) { es.forEach(function (e) { \
           out.push('io:' + e.target.id + ':' + e.isIntersecting + ':' + e.intersectionRatio); }); \
         }).observe(a); \
         new IntersectionObserver(function (es) { es.forEach(function (e) { \
           out.push('io:' + e.target.id + ':' + e.isIntersecting); }); }).observe(h);",
    );
    assert_eq!(eval(&mut r, "out.join('|')"), "");
    r.update_rendering().expect("rendering");
    let _ = r.checkpoint();
    // Content box: 100 − 2 × 1 px border − 2 × 2 px padding wide, 20 − 2 tall.
    assert_eq!(
        eval(&mut r, "out.join('|')"),
        "ro:a:94x18|io:a:true:1|io:h:false"
    );
    // Nothing changed: no new entries.
    r.update_rendering().expect("rendering");
    let _ = r.checkpoint();
    assert_eq!(eval(&mut r, "out.length"), "3");
}

#[test]
fn dom_parser_and_shadow_roots() {
    let (mut r, _) = realm("<div id=a></div>");
    assert_eq!(
        eval(
            &mut r,
            "var d = new DOMParser().parseFromString('<p class=q>hi <b>there</b></p>', 'text/html'); \
             var root = document.getElementById('a').attachShadow({ mode: 'open' }); \
             root.appendChild(document.createElement('i')); \
             [d.querySelector('.q').textContent, d.body.children.length, \
              document.getElementById('a').shadowRoot === root, root.host.id, \
              root.childNodes.length, document.getElementById('a').childNodes.length].join()"
        ),
        "hi there,1,true,a,1,0"
    );
}
