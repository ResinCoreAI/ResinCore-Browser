//! Static atom lookups never touch the heap (phase-1 design §4.1, gate
//! `atoms.static_lookup_allocs = 0`). One test per binary so no other test allocates
//! concurrently.

use resincore_common::{Atom, AtomTable};
use resincore_testutil::alloc::AllocCounter;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

#[test]
fn static_atoms_do_not_allocate() {
    ALLOC.count_only_this_thread(); // the harness allocates on other threads
    let path = resincore_testutil::data_path("crates/resincore-common/data/atoms.txt");
    let text = std::fs::read_to_string(path).expect("atoms.txt");
    let names: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    assert!(names.len() > 600);
    let mut table = AtomTable::new();
    let mut found = 0usize;
    ALLOC.reset();
    for name in &names {
        if Atom::from_static_str(name).is_some() {
            found += 1;
        }
        if table.intern(name).is_ok_and(Atom::is_static) {
            found += 1;
        }
    }
    let allocs = ALLOC.snapshot().allocs;
    assert_eq!(found, names.len() * 2);
    assert_eq!(allocs, 0, "static atom lookups allocated");
}
