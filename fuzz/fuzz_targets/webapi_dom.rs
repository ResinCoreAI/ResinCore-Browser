//! Fuzz target `webapi_dom` (phase-4 design §15, WP-W2): a program of DOM calls made from
//! bytes runs through the Web API bindings on a parsed document. Each byte picks a statement
//! (tree edits, `innerHTML`, `cloneNode`, attributes, `classList`, `style`, events, script
//! insertion) on nodes from a small table. Invariants: no panic, every call ends (step and
//! heap limits), and `resincore-dom`'s `check_invariants()` holds after the program.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_script::vm::RuntimeLimits;
use resincore_webapi::{NullHooks, WebRealm};

const STATEMENTS: [&str; 32] = [
    "n.push(document.createElement(T[b % T.length]))",
    "n.push(document.createTextNode('t' + b))",
    "n.push(document.createComment('c'))",
    "n.push(document.createDocumentFragment())",
    "p(b).appendChild(p(b + 1))",
    "p(b).insertBefore(p(b + 1), p(b + 2))",
    "p(b).removeChild(p(b + 1))",
    "p(b).replaceChild(p(b + 1), p(b + 2))",
    "p(b).append(p(b + 1), 'x')",
    "p(b).prepend(p(b + 1))",
    "p(b).before(p(b + 1))",
    "p(b).after('y', p(b + 2))",
    "p(b).replaceWith(p(b + 1))",
    "p(b).remove()",
    "n.push(p(b).cloneNode(b % 2 == 0))",
    "p(b).innerHTML = H[b % H.length]",
    "p(b).outerHTML = H[b % H.length]",
    "p(b).insertAdjacentHTML(['beforebegin','afterbegin','beforeend','afterend'][b % 4], H[b % H.length])",
    "p(b).textContent = 'z' + b",
    "p(b).setAttribute(A[b % A.length], 'v' + b)",
    "p(b).removeAttribute(A[b % A.length])",
    "p(b).toggleAttribute('hidden')",
    "p(b).classList.toggle('k' + (b % 3))",
    "p(b).style.setProperty('color', 'red'); p(b).style.cssText += ';margin:1px'",
    "p(b).dispatchEvent(new MouseEvent('click', {bubbles: true}))",
    "p(b).addEventListener('x', function () { p(b + 3).remove() }); p(b).dispatchEvent(new Event('x', {bubbles: true}))",
    "var s = document.createElement('script'); s.textContent = 'n.push(document.currentScript)'; p(b).appendChild(s)",
    "n.push(document.importNode(p(b), true))",
    "n.push(p(b).closest('div'))",
    "n.push.apply(n, Array.from(document.querySelectorAll('*')).slice(0, 4))",
    "p(b).normalize && p(b).normalize()",
    "n.push(p(b).parentNode, p(b).firstChild, p(b).nextSibling)",
];

const PRELUDE: &str = "var n = [document, document.documentElement, document.body];
var T = ['div', 'span', 'template', 'table', 'svg', 'p', 'select', 'option', 'input', 'script'];
var H = ['', '<b>x</b>', '<table><td>1</table>', '<template><i></i></template>', '<script>n.push(1)</script>', 'text<!--c-->', '<svg><g/></svg>'];
var A = ['id', 'class', 'style', 'src', 'value', 'checked'];
function p(i) { return n[i % n.length] || document; }";

fuzz_target!(|data: &[u8]| {
    let doc = resincore_html::parse_str(
        "<!doctype html><title>t</title><div id=a><p>one</p></div>",
        &resincore_html::ParseOptions::default(),
    )
    .document;
    let Ok(mut realm) = WebRealm::new(
        doc,
        Box::new(NullHooks::default()),
        RuntimeLimits {
            max_steps: Some(200_000),
            max_heap_bytes: 32 * 1024 * 1024,
            max_frames: 300,
            ..RuntimeLimits::default()
        },
    ) else {
        return;
    };
    if realm.eval(PRELUDE).is_err() {
        return;
    }
    for pair in data.chunks(2).take(64) {
        let stmt = STATEMENTS[usize::from(pair[0]) % STATEMENTS.len()];
        let b = pair.get(1).copied().unwrap_or(0);
        // Each statement on its own: one that throws does not end the program.
        let _ = realm.eval(&format!("var b = {b}; {stmt}"));
    }
    let _ = realm.take_inserted_scripts();
    let doc = realm.document().expect("document stays in the realm");
    if let Err(e) = doc.check_invariants() {
        panic!("DOM invariant broken: {e}");
    }
});
