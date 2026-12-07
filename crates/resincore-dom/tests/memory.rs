//! `Document::memory_usage` agrees with the heap bytes the allocator sees, within 5%
//! (phase-1 design §14.3 D). One test per binary so no other test allocates concurrently.

use resincore_common::atoms;
use resincore_dom::{Document, Namespace};
use resincore_testutil::alloc::AllocCounter;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

fn within_5_percent(reported: usize, seen: u64) -> bool {
    let r = reported as f64;
    let s = seen as f64;
    (r - s).abs() <= s * 0.05
}

#[test]
fn memory_usage_matches_allocator() {
    // Everything the test itself needs is allocated before the baseline.
    let values: Vec<String> = (0..64).map(|i| format!("value-{i}")).collect();
    let words: Vec<String> = (0..64).map(|i| format!("word {i} ")).collect();
    let names: Vec<String> = (0..64).map(|i| format!("x-custom-{i}")).collect();

    let base = ALLOC.snapshot().live_bytes;
    let mut doc = Document::new();
    let root = doc.root();
    let tags = [atoms::DIV, atoms::P, atoms::SPAN, atoms::A, atoms::LI];
    let mut parent = root;
    for i in 0..5_000usize {
        let name = if i % 50 == 0 {
            doc.intern(&names[i % names.len()]).expect("intern")
        } else {
            tags[i % tags.len()]
        };
        let e = doc.create_element(Namespace::Html, name).expect("element");
        doc.append_child(parent, e).expect("append");
        if i % 3 == 0 {
            doc.set_attribute(e, Namespace::None, atoms::CLASS, &values[i % values.len()])
                .expect("attr");
        }
        if i % 7 == 0 {
            doc.set_attribute(
                e,
                Namespace::None,
                atoms::ID,
                &values[(i + 1) % values.len()],
            )
            .expect("attr");
        }
        let t = doc.create_text(&words[i % words.len()]).expect("text");
        doc.append_child(e, t).expect("append");
        doc.append_text(t, &words[(i + 3) % words.len()])
            .expect("append text");
        if i % 100 == 0 {
            let c = doc.create_comment("comment").expect("comment");
            doc.append_child(e, c).expect("append");
        }
        if i % 10 == 9 {
            parent = root;
        } else if i % 10 == 0 {
            parent = e;
        }
    }
    let dt = doc.create_doctype("html", "", "").expect("doctype");
    doc.insert_before(root, dt, None).expect("doctype");

    let seen = ALLOC.snapshot().live_bytes - base;
    let reported = doc.memory_usage().total();
    assert!(
        within_5_percent(reported, seen),
        "memory_usage {reported} vs allocator {seen}"
    );

    doc.compact();
    let seen = ALLOC.snapshot().live_bytes - base;
    let usage = doc.memory_usage();
    assert!(
        within_5_percent(usage.total(), seen),
        "after compact: memory_usage {} vs allocator {seen}",
        usage.total()
    );
    let per_node = usage.structural() as f64 / f64::from(doc.node_count());
    assert!(per_node < 120.0, "{per_node:.1} structural bytes per node");

    drop(doc);
    assert_eq!(ALLOC.snapshot().live_bytes, base, "document leaked");
}
