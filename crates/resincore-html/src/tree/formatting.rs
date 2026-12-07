//! The list of active formatting elements (§13.2.4.3) and the adoption agency algorithm
//! (§13.2.6.4.7 "in body", end tags of formatting elements).

use std::rc::Rc;

use resincore_common::Atom;
use resincore_dom::{Namespace, NodeId};

use super::tags::{Scope, is_special};
use super::{AttrSrc, Open, TagTok, TreeBuilder};

/// An entry of the list of active formatting elements.
#[derive(Clone, Debug)]
pub(crate) enum Entry {
    Marker,
    El(Fmt),
}

/// A formatting element and a copy of the token it was created for.
#[derive(Clone, Debug)]
pub(crate) struct Fmt {
    pub node: NodeId,
    pub name: Atom,
    pub attrs: Rc<[(Atom, Box<str>)]>,
    /// Order-independent hash of `attrs` (a cheap first test for the Noah's Ark clause).
    pub sig: u64,
}

fn attr_hash(name: Atom, value: &str) -> u64 {
    // FNV-1a over the atom and the value bytes.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.to_raw().to_le_bytes().iter().chain(value.as_bytes()) {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn same_attrs(x: &Fmt, y: &Fmt) -> bool {
    if x.attrs.len() != y.attrs.len() || x.sig != y.sig {
        return false;
    }
    if x.attrs.is_empty() {
        return true;
    }
    sorted_attrs(x) == sorted_attrs(y)
}

fn sorted_attrs(f: &Fmt) -> Vec<(u32, &str)> {
    let mut v: Vec<(u32, &str)> = f.attrs.iter().map(|(n, v)| (n.to_raw(), &**v)).collect();
    v.sort_unstable();
    v
}

/// Where the adoption agency puts the new formatting element in the list.
#[derive(Clone, Copy)]
enum Bookmark {
    /// In place of the old formatting element.
    Replace,
    /// Right after this element.
    After(NodeId),
}

impl TreeBuilder {
    /// Position of the formatting entry for `node`.
    pub(super) fn afe_position(&self, node: NodeId) -> Option<usize> {
        self.afe
            .iter()
            .rposition(|e| matches!(e, Entry::El(f) if f.node == node))
    }

    /// Push a marker.
    pub(super) fn afe_push_marker(&mut self) {
        self.afe.push(Entry::Marker);
    }

    /// "Clear the list of active formatting elements up to the last marker".
    pub(super) fn afe_clear_to_marker(&mut self) {
        while let Some(e) = self.afe.pop() {
            if matches!(e, Entry::Marker) {
                return;
            }
        }
    }

    /// The last formatting element named `name` after the last marker.
    pub(super) fn afe_find_after_marker(&self, name: Atom) -> Option<(usize, NodeId)> {
        for (i, e) in self.afe.iter().enumerate().rev() {
            match e {
                Entry::Marker => return None,
                Entry::El(f) if f.name == name => return Some((i, f.node)),
                Entry::El(_) => {}
            }
        }
        None
    }

    /// "Push onto the list of active formatting elements" `node`, created for `t`, with the
    /// Noah's Ark clause (at most three identical entries after the last marker).
    pub(super) fn afe_push(&mut self, node: NodeId, t: &TagTok<'_>) {
        let mut attrs: Vec<(Atom, Box<str>)> = Vec::new();
        if let Some(tag) = t.tag {
            attrs.reserve(tag.attr_count());
            for attr in tag.attrs() {
                match self.doc.intern(attr.name) {
                    Ok(n) => attrs.push((n, attr.value.into())),
                    Err(_) => {
                        self.limit_hit();
                        return;
                    }
                }
            }
        }
        let sig = attrs
            .iter()
            .fold(0u64, |acc, (n, v)| acc.wrapping_add(attr_hash(*n, v)));
        let new = Fmt {
            node,
            name: t.name,
            attrs: attrs.into(),
            sig,
        };
        let mut count = 0;
        let mut earliest = None;
        for (i, e) in self.afe.iter().enumerate().rev() {
            match e {
                Entry::Marker => break,
                Entry::El(f) if f.name == new.name && same_attrs(f, &new) => {
                    count += 1;
                    earliest = Some(i);
                }
                Entry::El(_) => {}
            }
        }
        if count >= 3 {
            if let Some(i) = earliest {
                self.afe.remove(i);
            }
        }
        self.afe.push(Entry::El(new));
    }

    fn entry_open(&self, i: usize) -> bool {
        match self.afe.get(i) {
            Some(Entry::Marker) | None => true,
            Some(Entry::El(f)) => self.in_stack(f.node),
        }
    }

    /// "Reconstruct the active formatting elements".
    pub(super) fn reconstruct(&mut self) {
        let len = self.afe.len();
        if len == 0 || self.entry_open(len - 1) {
            return;
        }
        let mut start = len - 1;
        while start > 0 && !self.entry_open(start - 1) {
            start -= 1;
        }
        for i in start..len {
            let Some(Entry::El(f)) = self.afe.get(i) else {
                continue;
            };
            let (name, attrs) = (f.name, Rc::clone(&f.attrs));
            let Some(el) = self.insert_element(Namespace::Html, name, AttrSrc::Saved(attrs), false)
            else {
                return;
            };
            if let Some(Entry::El(f)) = self.afe.get_mut(i) {
                f.node = el;
            }
        }
    }

    /// The adoption agency algorithm for an end tag named `subject`. Returns `false` when the
    /// caller must act as for "any other end tag".
    pub(super) fn adoption_agency(&mut self, subject: Atom) -> bool {
        if let Some(cur) = self.current() {
            if cur.is(subject) && self.afe_position(cur.node).is_none() {
                self.pop();
                return true;
            }
        }
        for _outer in 0..8 {
            let Some((fe_afe, fe_node)) = self.afe_find_after_marker(subject) else {
                return false;
            };
            let Some(fe_stack) = self.stack.iter().rposition(|o| o.node == fe_node) else {
                self.err();
                self.afe.remove(fe_afe);
                return true;
            };
            if !self.node_in_scope(fe_node) {
                self.err();
                return true;
            }
            if self.current().is_some_and(|o| o.node != fe_node) {
                self.err();
            }
            let furthest = (fe_stack + 1..self.stack.len())
                .find(|&i| self.stack.get(i).is_some_and(|o| is_special(o.ns, o.name)));
            let Some(fb_idx) = furthest else {
                while self.stack.len() > fe_stack {
                    self.pop();
                }
                if let Some(p) = self.afe_position(fe_node) {
                    self.afe.remove(p);
                }
                return true;
            };
            let Some(common) = fe_stack
                .checked_sub(1)
                .and_then(|i| self.stack.get(i))
                .copied()
            else {
                return true;
            };
            let Some(fb) = self.stack.get(fb_idx).copied() else {
                return true;
            };
            let mut bookmark = Bookmark::Replace;
            let mut node_idx = fb_idx;
            let mut last_node = fb.node;
            let mut inner = 0u32;
            // Each iteration moves `node_idx` one entry up the stack; the formatting element is
            // above, so the loop ends within `fb_idx - fe_stack` iterations.
            loop {
                inner += 1;
                if node_idx == 0 {
                    return true;
                }
                node_idx -= 1;
                let Some(node) = self.stack.get(node_idx).copied() else {
                    return true;
                };
                if node.node == fe_node {
                    break;
                }
                let mut pos = self.afe_position(node.node);
                if inner > 3 {
                    if let Some(p) = pos {
                        self.afe.remove(p);
                        pos = None;
                    }
                }
                let Some(p) = pos else {
                    self.stack.remove(node_idx);
                    continue;
                };
                let Some(Entry::El(f)) = self.afe.get(p) else {
                    return true;
                };
                let (name, attrs) = (f.name, Rc::clone(&f.attrs));
                let Some(new) = self.create_element(Namespace::Html, name, AttrSrc::Saved(attrs))
                else {
                    return true;
                };
                if let Some(Entry::El(f)) = self.afe.get_mut(p) {
                    f.node = new;
                }
                if let Some(o) = self.stack.get_mut(node_idx) {
                    *o = Open {
                        node: new,
                        name,
                        ns: Namespace::Html,
                        html_ip: false,
                    };
                }
                if last_node == fb.node {
                    bookmark = Bookmark::After(new);
                }
                let r = self.doc.detach(last_node);
                self.check(r);
                let r = self.doc.append_child(new, last_node);
                self.check(r);
                last_node = new;
            }
            let r = self.doc.detach(last_node);
            self.check(r);
            if let Some(loc) = self.appropriate_place(Some(common)) {
                self.insert_at(loc, last_node);
            }
            let Some(Entry::El(fe)) = self
                .afe_position(fe_node)
                .and_then(|p| self.afe.get(p))
                .cloned()
            else {
                return true;
            };
            let Some(new) = self.create_element(
                Namespace::Html,
                fe.name,
                AttrSrc::Saved(Rc::clone(&fe.attrs)),
            ) else {
                return true;
            };
            let r = self.doc.reparent_children(fb.node, new);
            self.check(r);
            let r = self.doc.append_child(fb.node, new);
            self.check(r);
            let entry = Entry::El(Fmt {
                node: new,
                ..fe.clone()
            });
            match bookmark {
                Bookmark::Replace => {
                    if let Some(p) = self.afe_position(fe_node) {
                        if let Some(slot) = self.afe.get_mut(p) {
                            *slot = entry;
                        }
                    }
                }
                Bookmark::After(after) => {
                    if let Some(p) = self.afe_position(fe_node) {
                        self.afe.remove(p);
                    }
                    let at = self.afe_position(after).map_or(self.afe.len(), |p| p + 1);
                    self.afe.insert(at, entry);
                }
            }
            self.remove_from_stack(fe_node);
            let at = self
                .stack
                .iter()
                .rposition(|o| o.node == fb.node)
                .map_or(self.stack.len(), |p| p + 1);
            self.stack.insert(
                at,
                Open {
                    node: new,
                    name: fe.name,
                    ns: Namespace::Html,
                    html_ip: false,
                },
            );
        }
        true
    }

    /// Is any element of `names` in table scope?
    pub(super) fn any_in_table_scope(&self, names: &[Atom]) -> bool {
        self.in_scope_by(Scope::Table, |o| o.is_one_of(names))
    }
}
