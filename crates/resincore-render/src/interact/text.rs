//! The plain text of the document by blocks (design §8 "Copy": block elements start a new
//! line, table cells are separated by tabs, as in `resincore-dump`), with a map back to DOM
//! positions. Copy, find and triple-click selection read it.
//!
//! White space is collapsed per the `white-space` of each text node's parent; `display: none`
//! subtrees, `visibility: hidden` text and the contents of `<head>`, `<script>`, `<style>`,
//! `<template>`, `<title>` and `<noscript>` are left out.

use resincore_common::atoms;
use resincore_css::{Display, Styles, Visibility, WhiteSpace};
use resincore_dom::{Document, Namespace, NodeId, NodeKind, NodeRef};

use super::is_hidden_element;

/// Most bytes of text in the model; the rest of the document is left out.
pub(crate) const MAX_MODEL_BYTES: usize = 64 << 20;

/// A run of block text that maps 1:1 to DOM bytes `[dom, dom + len)` of `node`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seg {
    /// Offset in the block text.
    pub at: u32,
    /// Length in bytes.
    pub len: u32,
    pub node: NodeId,
    /// Offset in the node's data.
    pub dom: u32,
}

/// One block: a paragraph-like run of text (a table row is one block, cells separated by
/// tabs).
#[derive(Clone, Debug, Default)]
pub(crate) struct Block {
    pub text: String,
    pub segs: Vec<Seg>,
}

/// A position in the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ModelPos {
    pub block: u32,
    pub off: u32,
}

/// The text model of one document version and style epoch.
#[derive(Debug, Default)]
pub(crate) struct TextModel {
    pub blocks: Vec<Block>,
    /// Per text node: `(block, first seg, end seg)`.
    nodes: std::collections::HashMap<NodeId, (u32, u32, u32)>,
    pub truncated: bool,
}

struct Builder<'a> {
    styles: &'a Styles,
    model: TextModel,
    cur: Block,
    /// The last character appended to `cur` was a collapsible space (or `cur` is empty).
    last_space: bool,
    /// Pending block break.
    brk: bool,
    total: usize,
}

impl Builder<'_> {
    fn block_break(&mut self) {
        self.brk = true;
    }

    fn flush(&mut self) {
        // Trailing collapsible space at the end of a block is removed.
        if self.cur.text.ends_with(' ') && self.last_space {
            self.cur.text.pop();
            let end = self.cur.text.len() as u32;
            while let Some(s) = self.cur.segs.last_mut() {
                if s.at >= end {
                    self.cur.segs.pop();
                } else {
                    s.len = s.len.min(end - s.at);
                    break;
                }
            }
        }
        if !self.cur.text.is_empty() {
            let b = std::mem::take(&mut self.cur);
            self.model.blocks.push(b);
        }
        self.cur = Block::default();
        self.last_space = true;
        self.brk = false;
    }

    fn start_text(&mut self) {
        if self.brk {
            self.flush();
        }
    }

    /// Append `c` that comes from DOM offset `dom` of `node` (or from nowhere).
    fn push(&mut self, c: char, src: Option<(NodeId, u32)>) {
        if self.total >= MAX_MODEL_BYTES {
            self.model.truncated = true;
            return;
        }
        let at = self.cur.text.len() as u32;
        let len = c.len_utf8() as u32;
        self.cur.text.push(c);
        self.total += len as usize;
        let Some((node, dom)) = src else {
            return;
        };
        if let Some(s) = self.cur.segs.last_mut() {
            if s.node == node && s.at + s.len == at && s.dom + s.len == dom {
                s.len += len;
                return;
            }
        }
        self.cur.segs.push(Seg { at, len, node, dom });
    }

    fn separator(&mut self, c: char) {
        self.start_text();
        if c == '\t' && self.cur.text.ends_with(' ') && self.last_space {
            self.cur.text.pop();
        }
        self.push(c, None);
        self.last_space = true;
    }

    fn text(&mut self, node: NodeRef<'_>, ws: WhiteSpace) {
        let data = node.text().unwrap_or("");
        let collapse = matches!(
            ws,
            WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
        );
        let keep_newlines = !matches!(ws, WhiteSpace::Normal | WhiteSpace::Nowrap);
        let id = node.id();
        for (i, c) in data.char_indices() {
            let src = Some((id, i as u32));
            if c == '\r' {
                continue;
            }
            if c == '\n' && keep_newlines {
                self.start_text();
                if collapse && self.cur.text.ends_with(' ') && self.last_space {
                    self.cur.text.pop();
                }
                self.push('\n', src);
                self.last_space = true;
                continue;
            }
            let space = matches!(c, ' ' | '\t' | '\n' | '\u{c}');
            if space && collapse {
                if !self.last_space {
                    self.start_text();
                    self.push(' ', src);
                    self.last_space = true;
                }
                continue;
            }
            self.start_text();
            self.push(c, src);
            self.last_space = false;
        }
    }
}

fn is_html(n: NodeRef<'_>, name: resincore_common::Atom) -> bool {
    n.namespace() == Namespace::Html && n.name() == name
}

impl TextModel {
    /// Build the model of `doc` with `styles`.
    pub fn build(doc: &Document, styles: &Styles) -> TextModel {
        let mut b = Builder {
            styles,
            model: TextModel::default(),
            cur: Block::default(),
            last_space: true,
            brk: false,
            total: 0,
        };
        let Some(root) = doc.get(doc.root()) else {
            return b.model;
        };
        // Iterative walk: enter, children, leave.
        let mut node = root.first_child();
        let mut depth = 0usize;
        while let Some(n) = node {
            let mut descend = false;
            match n.kind() {
                NodeKind::Element => {
                    let st = b.styles.get(n.id());
                    let shown =
                        st.is_some_and(|s| s.display != Display::None) && !is_hidden_element(n);
                    if shown && depth < 4096 {
                        if is_html(n, atoms::BR) {
                            b.separator('\n');
                        } else {
                            enter(&mut b, n);
                            descend = true;
                        }
                    }
                }
                NodeKind::Text => {
                    let parent_style = n.parent().and_then(|p| b.styles.get(p.id()));
                    let visible = parent_style.is_none_or(|s| s.visibility == Visibility::Visible);
                    if visible {
                        let ws = parent_style.map_or(WhiteSpace::Normal, |s| s.white_space);
                        let start_block = b.model.blocks.len() as u32;
                        let start_seg = b.cur.segs.len() as u32;
                        b.text(n, ws);
                        // The node's segments are all in the current block (text never
                        // contains a block break), unless a pending break flushed first.
                        let blk = b.model.blocks.len() as u32;
                        let first = if blk == start_block { start_seg } else { 0 };
                        let end = b.cur.segs.len() as u32;
                        if end > first {
                            b.model.nodes.insert(n.id(), (blk, first, end));
                        }
                    }
                }
                NodeKind::Document | NodeKind::DocumentFragment => descend = true,
                _ => {}
            }
            if descend {
                if let Some(c) = n.first_child() {
                    depth += 1;
                    node = Some(c);
                    continue;
                }
                if n.kind() == NodeKind::Element {
                    leave(&mut b, n);
                }
            }
            // Next sibling, or leave ancestors until one has a sibling.
            let mut cur = n;
            loop {
                if let Some(s) = cur.next_sibling() {
                    node = Some(s);
                    break;
                }
                match cur.parent() {
                    Some(p) if p.id() != root.id() && depth > 0 => {
                        depth -= 1;
                        if p.kind() == NodeKind::Element {
                            leave(&mut b, p);
                        }
                        cur = p;
                    }
                    _ => {
                        node = None;
                        break;
                    }
                }
            }
        }
        b.flush();
        // A node's block index is the index the block being built had when the node was
        // recorded; blocks are pushed in order and only non-empty ones, and a recorded node
        // made its block non-empty, so the indices hold.
        b.model
    }

    /// Model position of DOM position (`node`, `off`). Offsets inside collapsed white space
    /// map to the end of the preceding kept text.
    pub fn to_model(&self, node: NodeId, off: u32) -> Option<ModelPos> {
        let &(block, s0, s1) = self.nodes.get(&node)?;
        let all = &self.blocks.get(block as usize)?.segs;
        let end = (s1 as usize).min(all.len());
        let segs = all.get((s0 as usize).min(end)..end)?;
        let first = segs.first()?;
        let i = segs.partition_point(|s| s.dom <= off);
        let best = match i.checked_sub(1).and_then(|j| segs.get(j)) {
            Some(s) => s.at + (off - s.dom).min(s.len),
            None => first.at,
        };
        Some(ModelPos { block, off: best })
    }

    /// DOM position of model position `p`: the segment containing it, or the nearest one.
    pub fn to_dom(&self, p: ModelPos) -> Option<(NodeId, u32)> {
        let segs = &self.blocks.get(p.block as usize)?.segs;
        // Segments are in order and do not overlap: the first that ends at or after `p`.
        let i = segs.partition_point(|s| s.at + s.len < p.off);
        let prev = i
            .checked_sub(1)
            .and_then(|j| segs.get(j))
            .map(|s| (s.node, s.dom + s.len));
        match segs.get(i) {
            Some(s) if p.off < s.at => Some(prev.unwrap_or((s.node, s.dom))),
            Some(s) => Some((s.node, s.dom + (p.off - s.at))),
            None => prev,
        }
    }

    /// Text between two model positions (`a <= b`), blocks joined by newlines, at most
    /// `limit` bytes (cut at a character boundary).
    pub fn slice(&self, a: ModelPos, b: ModelPos, limit: usize) -> String {
        let mut out = String::new();
        for bi in a.block..=b.block {
            let Some(blk) = self.blocks.get(bi as usize) else {
                break;
            };
            let s = if bi == a.block { a.off as usize } else { 0 };
            let e = if bi == b.block {
                b.off as usize
            } else {
                blk.text.len()
            };
            if bi != a.block {
                out.push('\n');
            }
            if let Some(t) = blk.text.get(s.min(e)..e) {
                out.push_str(t);
            }
            if out.len() >= limit {
                let mut end = limit;
                while !out.is_char_boundary(end) {
                    end -= 1;
                }
                out.truncate(end);
                break;
            }
        }
        out
    }
}

/// Block-level elements start and end a block; table rows too. Table cells after the first
/// of a row are preceded by a tab.
fn enter(b: &mut Builder<'_>, n: NodeRef<'_>) {
    if is_html(n, atoms::TD) || is_html(n, atoms::TH) {
        let first = {
            let mut p = n.prev_sibling();
            let mut first = true;
            while let Some(s) = p {
                if is_html(s, atoms::TD) || is_html(s, atoms::TH) {
                    first = false;
                    break;
                }
                p = s.prev_sibling();
            }
            first
        };
        if !first {
            b.separator('\t');
        }
        return;
    }
    if is_block(b, n) {
        b.block_break();
    }
}

fn leave(b: &mut Builder<'_>, n: NodeRef<'_>) {
    if is_html(n, atoms::TD) || is_html(n, atoms::TH) {
        return;
    }
    if is_block(b, n) {
        b.block_break();
    }
}

fn is_block(b: &Builder<'_>, n: NodeRef<'_>) -> bool {
    if is_html(n, atoms::TR) {
        return true;
    }
    b.styles
        .get(n.id())
        .is_some_and(|s| !matches!(s.display, Display::Inline | Display::InlineBlock))
}
