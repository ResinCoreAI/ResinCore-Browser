//! `CharacterData` (DOM §4.10), `Text` (§4.11) and `DocumentType` (§4.6).

use resincore_dom::{NodeId, NodeKind, NodeRef};
use resincore_script::vm::{Exception, Runtime};

use super::{mutate, tree, with_node};

pub(crate) fn data(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_node(rt, this, |n| n.text().unwrap_or("").to_string())
}

pub(crate) fn set_data(rt: &mut Runtime, this: NodeId, value: String) -> Result<(), Exception> {
    mutate(rt, |d| d.set_text(this, &value))?;
    script_text_changed(rt, this)
}

/// A script element's text changed: it may run now (HTML "children changed steps").
fn script_text_changed(rt: &mut Runtime, this: NodeId) -> Result<(), Exception> {
    match with_node(rt, this, |n| n.parent().map(NodeRef::id))? {
        Some(p) => tree::inserted(rt, p, &[]),
        None => Ok(()),
    }
}

/// The length in UTF-16 code units.
pub(crate) fn length(rt: &mut Runtime, this: NodeId) -> Result<u32, Exception> {
    with_node(rt, this, |n| {
        n.text().unwrap_or("").encode_utf16().count() as u32
    })
}

pub(crate) fn append_data(rt: &mut Runtime, this: NodeId, value: String) -> Result<(), Exception> {
    let mut s = data(rt, this)?;
    s.push_str(&value);
    set_data(rt, this, s)
}

/// `Text.wholeText`: the data of the contiguous Text siblings.
pub(crate) fn whole_text(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_node(rt, this, |n| {
        let mut first = n;
        while let Some(p) = first.prev_sibling().filter(|p| p.kind() == NodeKind::Text) {
            first = p;
        }
        let mut out = String::new();
        let mut cur = Some(first);
        while let Some(c) = cur.filter(|c| c.kind() == NodeKind::Text) {
            out.push_str(c.text().unwrap_or(""));
            cur = c.next_sibling();
        }
        out
    })
}

pub(crate) fn doctype_name(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_node(rt, this, |n| {
        n.doctype().map_or(String::new(), |d| d.name.to_string())
    })
}

pub(crate) fn public_id(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_node(rt, this, |n| {
        n.doctype()
            .map_or(String::new(), |d| d.public_id.to_string())
    })
}

pub(crate) fn system_id(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_node(rt, this, |n| {
        n.doctype()
            .map_or(String::new(), |d| d.system_id.to_string())
    })
}
