//! WP-W2: the tree API, HTML element interfaces, form state, inline style, UI events and
//! scripts that script inserts, over a parsed document.

use resincore_dom::NodeId;
use resincore_script::vm::{EvalError, RuntimeLimits};
use resincore_webapi::{ControlState, Modifiers, NullHooks, UiEvent, WebRealm};

fn realm(html: &str) -> WebRealm {
    let doc = resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
    WebRealm::new(
        doc,
        Box::new(NullHooks::default()),
        RuntimeLimits::default(),
    )
    .expect("realm")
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

fn node_by_id(r: &WebRealm, id: &str) -> NodeId {
    let d = r.document().expect("document");
    let a = d.atoms().get("id").expect("id atom");
    d.get(d.root())
        .and_then(|root| root.descendants().find(|n| n.attr(a) == Some(id)))
        .map(|n| n.id())
        .expect("element")
}

#[test]
fn tree_api() {
    let mut r = realm("<div id=a><p class='x y'>one</p><!--c--><span>two</span></div>");
    for src in [
        "document.querySelector('#a > p.x').textContent === 'one'",
        "document.querySelectorAll('div *').length === 2",
        "document.querySelector('span').closest('div').id === 'a'",
        "document.querySelector('span').matches('div > span')",
        "document.getElementById('a').children.length === 2",
        "document.getElementById('a').childNodes.length === 3",
        "document.getElementById('a').childNodes[1].nodeType === Node.COMMENT_NODE",
        "document.getElementById('a').childNodes[1].data === 'c'",
        "document.getElementById('a').firstElementChild.nextElementSibling.tagName === 'SPAN'",
        "document.getElementsByTagName('P').length === 1",
        "document.getElementsByClassName('y x').length === 1",
        "(function(){ try { document.querySelector('$$'); return false } catch (e) { return true } })()",
        "document.body.getRootNode() === document",
        "document.createElement('i').getRootNode().tagName === 'I'",
    ] {
        eval_true(&mut r, src);
    }
    eval_true(
        &mut r,
        "var a = document.getElementById('a');
         var f = document.createDocumentFragment();
         f.append('x', document.createElement('b'));
         a.prepend(f);
         f.childNodes.length === 0 && a.firstChild.data === 'x' && a.childNodes[1].tagName === 'B'",
    );
    eval_true(
        &mut r,
        "var s = document.querySelector('span'); s.before('<'); s.after(document.createElement('u'));
         s.replaceWith('S'); a.textContent === 'xone<S'",
    );
    eval_true(
        &mut r,
        "var c = a.cloneNode(true); c.id = 'b'; document.body.appendChild(c);
         c.isEqualNode(a) === false && c.innerHTML === a.innerHTML && c !== a",
    );
    eval_true(
        &mut r,
        "var p = document.createElement('p'); a.replaceChild(p, a.firstChild);
         a.firstChild === p && (a.compareDocumentPosition(p) & Node.DOCUMENT_POSITION_CONTAINED_BY) !== 0",
    );
}

#[test]
fn inner_html_and_serialization() {
    let mut r = realm("<div id=a></div>");
    eval_true(
        &mut r,
        "var a = document.getElementById('a');
         a.innerHTML = '<b title=\"q&quot;\">x &amp; y</b><br><svg><circle r=1></circle></svg>';
         a.innerHTML === '<b title=\"q&quot;\">x &amp; y</b><br><svg><circle r=\"1\"></circle></svg>'",
    );
    eval_true(
        &mut r,
        "a.firstChild.namespaceURI === 'http://www.w3.org/1999/xhtml'",
    );
    eval_true(
        &mut r,
        "a.querySelector('circle').namespaceURI === 'http://www.w3.org/2000/svg'",
    );
    eval_true(
        &mut r,
        "a.querySelector('svg') instanceof SVGElement && a.firstChild instanceof HTMLElement",
    );
    eval_true(&mut r, "a.outerHTML.startsWith('<div id=\"a\"><b')");
    eval_true(
        &mut r,
        "a.insertAdjacentHTML('beforeend', '<i>1</i>'); a.lastChild.tagName === 'I'",
    );
    eval_true(
        &mut r,
        "var t = document.createElement('template'); t.innerHTML = '<td>c</td>';
         t.childNodes.length === 0 && t.content.firstChild.tagName === 'TD'",
    );
    eval_true(
        &mut r,
        "var e = document.createElementNS('http://www.w3.org/2000/svg', 'linearGradient');
         e.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', '#g');
         e.getAttributeNS('http://www.w3.org/1999/xlink', 'href') === '#g' && e.tagName === 'linearGradient'",
    );
}

#[test]
fn class_list_and_style() {
    let mut r = realm("<p id=p class='a b'></p>");
    eval_true(
        &mut r,
        "var p = document.getElementById('p'); var l = p.classList;
         l === p.classList && l.length === 2 && l.contains('b')",
    );
    eval_true(
        &mut r,
        "l.add('c', 'a'); l.remove('b'); l.toggle('d'); l.toggle('a', true);
         p.className === 'a c d' && l.replace('c', 'e') && l.value === 'a e d'",
    );
    eval_true(
        &mut r,
        "(function(){ try { l.add(''); return false } catch (e) { return true } })()",
    );
    eval_true(
        &mut r,
        "var s = p.style; s.color = 'red'; s.backgroundColor = 'blue'; s['margin-top'] = '1px';
         s.setProperty('--x', '2', 'important');
         p.getAttribute('style') === 'color: red; background-color: blue; margin-top: 1px; --x: 2 !important;'",
    );
    eval_true(
        &mut r,
        "s.color = ''; s.getPropertyValue('background-color') === 'blue' && s.length === 3 &&
         s.getPropertyPriority('--x') === 'important' && s.cssFloat === ''",
    );
    eval_true(
        &mut r,
        "p.style = 'width: 3px'; p.style.width === '3px' && p.style.length === 1",
    );
}

#[test]
fn element_interfaces_and_form_state() {
    let mut r = realm(
        "<form id=f><input id=i value=d><input id=c type=checkbox checked>\
         <input id=r1 type=radio name=g checked><input id=r2 type=radio name=g>\
         <textarea id=t>hi</textarea><select id=s><option>a<option selected value=B>b</select></form>\
         <a id=l href='/x?y'>l</a>",
    );
    for src in [
        "document.getElementById('i') instanceof HTMLInputElement",
        "typeof Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set === 'function'",
        "document.getElementById('i').value === 'd' && document.getElementById('i').form.id === 'f'",
        "document.getElementById('t').value === 'hi'",
        "document.getElementById('s').value === 'B' && document.getElementById('s').selectedIndex === 1",
        "document.getElementById('l').href === 'about:blank' || document.getElementById('l').href.endsWith('/x?y')",
        "document.getElementById('c').checked && document.getElementById('c').value === 'on'",
    ] {
        eval_true(&mut r, src);
    }
    eval_true(
        &mut r,
        "var i = document.getElementById('i'); i.value = 'typed';
         i.value === 'typed' && i.getAttribute('value') === 'd' && i.defaultValue === 'd'",
    );
    eval_true(
        &mut r,
        "document.getElementById('r2').checked = true; !document.getElementById('r1').checked",
    );
    let i = node_by_id(&r, "i");
    let r1 = node_by_id(&r, "r1");
    let changes = r.take_control_changes();
    assert!(changes.contains(&(
        i,
        Some(ControlState {
            value: Some("typed".into()),
            checked: None
        })
    )));
    assert!(
        changes
            .iter()
            .any(|(n, s)| *n == r1 && s.as_ref().and_then(|s| s.checked) == Some(false))
    );
    // The user types: the realm sees the new value.
    r.set_control_value(i, "user");
    eval_true(&mut r, "i.value === 'user'");
    eval_true(
        &mut r,
        "var got = []; var c = document.getElementById('c');
         c.addEventListener('click', function () { got.push('click:' + c.checked) });
         c.addEventListener('change', function () { got.push('change') });
         c.click(); got.join() === 'click:false,change' && !c.checked",
    );
    eval_true(
        &mut r,
        "c.addEventListener('click', function (e) { e.preventDefault() }); c.click(); !c.checked",
    );
    eval_true(&mut r, "document.getElementById('l').click(); true");
    assert_eq!(r.take_activations(), vec![node_by_id(&r, "l")]);
}

#[test]
fn trusted_ui_events() {
    let mut r = realm("<button id=b>x</button>");
    eval_true(
        &mut r,
        "var seen = []; var b = document.getElementById('b');
         document.addEventListener('click', function (e) {
           seen.push(e.type, e instanceof MouseEvent, e.isTrusted, e.clientX, e.target === b,
                     e.ctrlKey, e.detail, e.button);
           e.preventDefault();
         }); true",
    );
    let b = node_by_id(&r, "b");
    let ev = UiEvent::Mouse {
        type_: "click",
        x: 12.0,
        y: 3.0,
        button: 0,
        buttons: 0,
        mods: Modifiers {
            ctrl: true,
            ..Modifiers::default()
        },
        detail: 1,
        related: None,
    };
    assert_eq!(r.fire_ui_event(b, &ev).ok(), Some(false));
    assert_eq!(
        eval_str(&mut r, "seen.join()"),
        "click,true,true,12,true,true,1,0"
    );
    eval_true(
        &mut r,
        "var k = []; document.addEventListener('keydown', function (e) { k.push(e.key, e.keyCode, e instanceof KeyboardEvent) }); true",
    );
    let key = UiEvent::Key {
        type_: "keydown",
        key: "Enter",
        code: "Enter",
        location: 0,
        mods: Modifiers::default(),
        repeat: false,
        key_code: 13,
        char_code: 0,
    };
    assert_eq!(r.fire_ui_event(b, &key).ok(), Some(true));
    assert_eq!(eval_str(&mut r, "k.join()"), "Enter,13,true");
    eval_true(
        &mut r,
        "var m = new MouseEvent('mousedown', { clientX: 5, bubbles: true, shiftKey: true });
         m.clientX === 5 && m.bubbles && m.shiftKey && m.getModifierState('Shift') && !m.isTrusted",
    );
    eval_true(
        &mut r,
        "var ce = new CustomEvent('x', { detail: { a: 1 } }); ce.detail.a === 1 && ce instanceof Event",
    );
    eval_true(
        &mut r,
        "var old = document.createEvent('Event'); old.initEvent('y', true, true);
         old.bubbles && old.type === 'y' && document.dispatchEvent(old)",
    );
}

#[test]
fn focus_and_active_element() {
    let mut r = realm("<input id=i><div id=d>x</div>");
    eval_true(
        &mut r,
        "var log = []; var i = document.getElementById('i');
         i.addEventListener('focus', function (e) { log.push('focus', e instanceof FocusEvent) });
         i.addEventListener('blur', function () { log.push('blur') });
         document.activeElement === document.body",
    );
    eval_true(
        &mut r,
        "i.focus(); document.getElementById('d').focus(); document.activeElement === i",
    );
    assert_eq!(r.take_focus_request(), Some(Some(node_by_id(&r, "i"))));
    r.set_focus(None).expect("blur");
    eval_true(
        &mut r,
        "log.join() === 'focus,true,blur' && document.activeElement === document.body",
    );
}

#[test]
fn inserted_scripts() {
    let mut r = realm("<head><script id=parsed>var ran = 0</script></head><body></body>");
    let parsed = node_by_id(&r, "parsed");
    r.mark_script_started(parsed);
    eval_true(
        &mut r,
        "var ran = 0; var cur = [];
         var s = document.createElement('script');
         s.textContent = 'ran++; cur.push(document.currentScript === s)';
         document.body.appendChild(s);
         ran === 1 && cur[0] === true && document.currentScript === null",
    );
    // Moving a script that already ran does not run it again; nor does a parsed one.
    eval_true(
        &mut r,
        "document.head.appendChild(s); document.body.appendChild(document.getElementById('parsed')); ran === 1",
    );
    // innerHTML never runs scripts.
    eval_true(
        &mut r,
        "document.body.innerHTML = '<script>ran = 100<\\/script>'; ran === 1",
    );
    // A data block does not run; an empty script runs once it gets text.
    eval_true(
        &mut r,
        "var j = document.createElement('script'); j.type = 'application/json'; j.text = '{';
         document.body.appendChild(j);
         var e = document.createElement('script'); document.body.appendChild(e); e.text = 'ran = 2';
         ran === 2",
    );
    // An external script goes to the host, also when it gets `src` after insertion.
    eval_true(
        &mut r,
        "var x = document.createElement('script'); x.src = 'a.js'; document.head.appendChild(x);
         var y = document.createElement('script'); document.head.appendChild(y); y.src = 'b.js';
         var z = document.createElement('script'); z.src = 'c.js'; true",
    );
    let queued = r.take_inserted_scripts();
    assert_eq!(queued.len(), 2);
    assert!(r.take_inserted_scripts().is_empty());
    // A syntax error in an inserted script is reported, not thrown to the inserter.
    eval_true(
        &mut r,
        "var bad = document.createElement('script'); bad.text = '(('; document.body.appendChild(bad); true",
    );
}
