//! String representation (phase-4 design §6.3, WP-VM2): Latin-1/UTF-16 storage, ropes for
//! repeated concatenation, interning across representations, and `js.realm_bytes` (§19.4).

use std::time::Instant;

use resincore_script::vm::{Runtime, RuntimeLimits};

fn rt() -> Runtime {
    Runtime::new(RuntimeLimits::default())
}

fn stress() -> Runtime {
    Runtime::new(RuntimeLimits {
        gc_stress: true,
        ..RuntimeLimits::default()
    })
}

fn eval(rt: &mut Runtime, src: &str) -> String {
    match rt.eval_script(src) {
        Ok(v) => rt.display(v),
        Err(e) => panic!("{src}: {e:?}"),
    }
}

fn check(rt: &mut Runtime, src: &str) {
    assert_eq!(eval(rt, src), "true", "{src}");
}

/// `js.realm_bytes`: heap bytes of an empty realm after a collection (gate: ≤ 1.5 MB).
#[test]
fn empty_realm_bytes() {
    let mut rt = rt();
    rt.collect_garbage();
    let bytes = rt.heap_bytes();
    eprintln!("js.realm_bytes = {bytes}");
    assert!(bytes <= 1_536 * 1024, "js.realm_bytes = {bytes}");
}

/// `s += "x"` up to 1 MiB is linear-ish (ropes) and ends at about one byte per character.
#[test]
fn megabyte_concat_loop() {
    const N: usize = 1 << 20;
    let mut rt = rt();
    rt.collect_garbage();
    let base = rt.heap_bytes();
    // The same loop without the growing string: the interpreter's own share of the time.
    let t = Instant::now();
    eval(
        &mut rt,
        &format!("var z = ''; for (var i = 0; i < {N}; i++) z = 'x' + 'y'; z.length"),
    );
    eprintln!("1 MiB loop of short concatenations: {:?}", t.elapsed());
    eval(&mut rt, "z = undefined");
    rt.collect_garbage();
    let base = base.max(rt.heap_bytes());
    let t = Instant::now();
    eval(
        &mut rt,
        &format!("var s = ''; for (var i = 0; i < {N}; i++) s += 'x'; s.length"),
    );
    let built = t.elapsed();
    // A read that needs contiguous units flattens the rope.
    check(
        &mut rt,
        &format!("s.charCodeAt({}) === 120 && s.indexOf('y') === -1", N - 1),
    );
    let total = t.elapsed();
    rt.collect_garbage();
    let grown = rt.heap_bytes().saturating_sub(base);
    eprintln!(
        "1 MiB concat: build {built:?}, with flatten {total:?}, heap +{grown} bytes ({:.3} B/char)",
        grown as f64 / N as f64
    );
    assert!(grown < N + N / 4, "heap grew by {grown} bytes");
    assert!(grown >= N, "heap grew by {grown} bytes");
    assert!(total.as_secs() < 60, "took {total:?}");
    assert_eq!(eval(&mut rt, "s.length"), N.to_string());
}

#[test]
fn lone_surrogates_survive_every_form() {
    let mut rt = stress();
    check(
        &mut rt,
        r#"var hi = "\uD800", lo = "\uDC00";
        var long = "a".repeat(300);
        var r = long + hi;           // rope with a UTF-16 leaf
        var r2 = r + lo + long;      // pairs only across leaves
        r.length === 301 && r.charCodeAt(300) === 0xD800 &&
        r2.length === 602 && r2.charCodeAt(300) === 0xD800 && r2.charCodeAt(301) === 0xDC00 &&
        r2.codePointAt(300) === 0x10000 &&
        r2.slice(300, 302) === "𐀀" &&
        JSON.stringify(hi + "x") === '"\\ud800x"' &&
        (hi + long).slice(0, 1) === hi &&
        [...(lo + hi)].length === 2"#,
    );
}

#[test]
fn mixed_latin1_and_utf16_concatenation() {
    let mut rt = stress();
    check(
        &mut rt,
        r#"var lat = "café ".repeat(60), wide = "€ ".repeat(60);
        var m = lat + wide + lat;
        m.length === 720 && m.indexOf("€") === 300 && m.lastIndexOf("café") === 715 &&
        m.charAt(299) === " " && m.charCodeAt(3) === 0xe9 && m.charCodeAt(300) === 0x20ac &&
        m.slice(300, 302) === "€ " && m.slice(0, 5) === "café " &&
        (m + "").toUpperCase().indexOf("CAFÉ") === 0 &&
        m.substring(300).length === 420 && m < m + "!" && !(m < lat) &&
        m.split("€").length === 61 && /€ €/.test(m) &&
        m.replace(/caf/g, "x").length === 720 - 2 * 120"#,
    );
}

#[test]
fn interning_is_representation_independent() {
    let mut rt = stress();
    check(
        &mut rt,
        r#"var o = {};
        o["café"] = 1;
        var k1 = "caf" + String.fromCharCode(0xe9);
        var k2 = "€café".slice(1);         // UTF-16 source, Latin-1 result
        var big = "k".repeat(400), r = "";
        for (var i = 0; i < 400; i++) r += "k";       // a rope key
        o[big] = 2;
        var m = new Map([[big, 3], ["café", 4]]);
        o[k1] === 1 && o[k2] === 1 && o[r] === 2 && r === big && m.get(r) === 3 &&
        m.get(k2) === 4 && m.has("€".slice(1) + "café") &&
        Object.keys(o).indexOf(r) === 1 && JSON.parse('{"caf\\u00e9": 5}')[k2] === 5"#,
    );
}

#[test]
fn deep_ropes_stay_bounded() {
    let mut rt = rt();
    check(
        &mut rt,
        r#"var s = "", t = "";
        for (var i = 0; i < 100000; i++) { s = "ab" + s; t += "ab"; }
        var u = "";
        for (var j = 0; j < 10; j++) u = u + "xyz".repeat(100) + u;   // a DAG, not a tree
        s.length === 200000 && s === t && s.charAt(199999) === "b" &&
        u.length === 300 * (Math.pow(2, 10) - 1) && u.charAt(u.length - 1) === "z""#,
    );
}

#[test]
fn ropes_survive_collections() {
    let mut rt = stress();
    check(
        &mut rt,
        r#"var parts = [];
        for (var i = 0; i < 50; i++) {
            var p = "";
            for (var j = 0; j < 40; j++) p += String.fromCharCode(97 + (i + j) % 26).repeat(10);
            parts.push(p);
        }
        parts.every(function (p, i) {
            return p.length === 400 && p.charCodeAt(0) === 97 + i % 26 &&
                p.charCodeAt(399) === 97 + (i + 39) % 26;
        })"#,
    );
    eval(
        &mut rt,
        r#"var keep = "q".repeat(300) + "r".repeat(300); var keep2 = keep + "Ā";"#,
    );
    rt.collect_garbage();
    check(
        &mut rt,
        r#"keep.length === 600 && keep[299] === "q" && keep[300] === "r" &&
        keep2.charCodeAt(600) === 256"#,
    );
}
