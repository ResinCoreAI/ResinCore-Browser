//! `atoms.static_lookup_allocs`: looking up and interning every static atom allocates
//! nothing (design §4.1, gate = 0).

use resincore_common::{Atom, AtomTable};

use crate::harness::Ctx;

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let text = ctx.data().read("crates/resincore-common/data/atoms.txt")?;
    let text = String::from_utf8(text).map_err(|_| "atoms.txt is not UTF-8")?;
    let names: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    if names.is_empty() {
        return Err("atoms.txt lists no atoms".into());
    }
    let m = ctx.measure(|| {
        let mut table = AtomTable::new();
        let mut found = 0usize;
        for name in &names {
            if Atom::from_static_str(name).is_some() {
                found += 1;
            }
            if table.intern(name).is_ok_and(Atom::is_static) {
                found += 1;
            }
        }
        Ok(found)
    })?;
    if m.output != names.len() * 2 {
        return Err(format!(
            "{} of {} static atom lookups succeeded",
            m.output,
            names.len() * 2
        ));
    }
    ctx.det(
        "atoms.static_lookup_allocs",
        "count",
        m.usage.allocs as f64,
        m.usage_stable,
    );
    Ok(())
}
