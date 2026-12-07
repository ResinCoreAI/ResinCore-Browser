//! Text selection and copy (design §8): drag selection on layout cluster boundaries (never
//! inside a grapheme cluster, and never inside a Thai cluster), double click selects a word
//! (UAX #29 outside Thai, the Thai dictionary inside), triple click a block, select all;
//! [`Page::selection_text`] gives the selection as plain text laid out by blocks.

use resincore_dom::NodeId;
use resincore_ipc::renderer::MAX_SELECTION;

use super::text::{ModelPos, TextModel};
use crate::page::Page;

/// A DOM position: text node and byte offset in its data.
pub(crate) type Pos = (NodeId, u32);

/// Unit a drag extends by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Granularity {
    /// Cluster by cluster.
    #[default]
    Char,
    /// Whole words (drag after a double click).
    Word,
    /// Whole blocks (drag after a triple click).
    Block,
}

/// Current page selection.
#[derive(Debug, Default)]
pub(crate) struct SelectionState {
    pub anchor: Option<Pos>,
    pub focus: Option<Pos>,
    pub granularity: Granularity,
    /// The word or block the drag started on.
    pub unit: Option<(Pos, Pos)>,
}

impl SelectionState {
    pub fn clear(&mut self) {
        *self = SelectionState::default();
    }
}

impl Page {
    /// Order two DOM positions.
    pub(crate) fn pos_key(&self, p: Pos) -> (u32, u32) {
        (self.interact.dom_order.rank(p.0), p.1)
    }

    /// The selection as (start, end), start first; `None` if empty.
    pub(crate) fn selection_range(&self) -> Option<(Pos, Pos)> {
        let s = &self.interact.selection;
        let (a, f) = (s.anchor?, s.focus?);
        if a == f {
            return None;
        }
        Some(if self.pos_key(a) <= self.pos_key(f) {
            (a, f)
        } else {
            (f, a)
        })
    }

    /// Build the text model of the document.
    pub(crate) fn text_model(&self) -> TextModel {
        TextModel::build(&self.doc, &self.styles)
    }

    /// The word containing DOM position `p` (UAX #29 words, Thai dictionary words).
    pub(crate) fn word_at(&self, p: Pos) -> (Pos, Pos) {
        let text = self.doc.get(p.0).and_then(|n| n.text()).unwrap_or("");
        let mut b = Vec::new();
        resincore_text::segment::dictionary_word_boundaries(text, &mut b);
        let off = p.1.min(text.len() as u32);
        let mut start = 0;
        for &e in &b {
            if off < e || e == text.len() as u32 {
                return ((p.0, start), (p.0, e));
            }
            start = e;
        }
        (p, p)
    }

    /// The block (paragraph, list item, table row, ...) containing DOM position `p`.
    pub(crate) fn block_at(&self, model: &TextModel, p: Pos) -> Option<(Pos, Pos)> {
        let m = model.to_model(p.0, p.1)?;
        let blk = model.blocks.get(m.block as usize)?;
        let a = model.to_dom(ModelPos {
            block: m.block,
            off: 0,
        })?;
        let b = model.to_dom(ModelPos {
            block: m.block,
            off: blk.text.len() as u32,
        })?;
        Some((a, b))
    }

    /// Start a selection at `p` with `clicks` (1 = caret, 2 = word, 3 = block); with
    /// `extend` (shift), move the focus of the current selection instead.
    pub(crate) fn select_start(&mut self, p: Pos, clicks: u8, extend: bool) {
        let sel = &mut self.interact.selection;
        if extend && sel.anchor.is_some() {
            sel.focus = Some(p);
            return;
        }
        match clicks {
            0 | 1 => {
                *sel = SelectionState {
                    anchor: Some(p),
                    focus: Some(p),
                    granularity: Granularity::Char,
                    unit: None,
                };
            }
            2 => {
                let (a, b) = self.word_at(p);
                self.interact.selection = SelectionState {
                    anchor: Some(a),
                    focus: Some(b),
                    granularity: Granularity::Word,
                    unit: Some((a, b)),
                };
            }
            _ => {
                let model = self.text_model();
                let (a, b) = self.block_at(&model, p).unwrap_or((p, p));
                self.interact.selection = SelectionState {
                    anchor: Some(a),
                    focus: Some(b),
                    granularity: Granularity::Block,
                    unit: Some((a, b)),
                };
            }
        }
    }

    /// Extend the selection being dragged to `p`.
    pub(crate) fn select_extend(&mut self, p: Pos) {
        let (gran, unit) = {
            let s = &self.interact.selection;
            (s.granularity, s.unit)
        };
        let Some((us, ue)) = unit.filter(|_| gran != Granularity::Char) else {
            self.interact.selection.focus = Some(p);
            return;
        };
        let (ps, pe) = match gran {
            Granularity::Word => self.word_at(p),
            _ => {
                let model = self.text_model();
                self.block_at(&model, p).unwrap_or((p, p))
            }
        };
        let s = &mut self.interact.selection;
        if self_key_lt(&self.interact.dom_order, ps, us) {
            s.anchor = Some(ue);
            s.focus = Some(ps);
        } else {
            s.anchor = Some(us);
            s.focus = Some(pe);
        }
    }

    /// The selected text as plain text laid out by blocks, or the focused control's
    /// selection (empty for password fields). Right after [`Page::edit`] with
    /// `EditCommand::Cut` it is the text that was cut.
    pub fn selection_text(&self) -> String {
        if let Some(t) = self.control_selection_text() {
            return t;
        }
        let Some((a, b)) = self.selection_range() else {
            return String::new();
        };
        let model = self.text_model();
        let (Some(ma), Some(mb)) = (model.to_model(a.0, a.1), model.to_model(b.0, b.1)) else {
            return String::new();
        };
        let (ma, mb) = if ma <= mb { (ma, mb) } else { (mb, ma) };
        model.slice(ma, mb, MAX_SELECTION)
    }

    /// Select everything (or everything in the focused control).
    pub fn select_all(&mut self) {
        if self.control_select_all() {
            return;
        }
        self.interact.dom_order.refresh(&self.doc);
        let model = self.text_model();
        let last = model.blocks.len().saturating_sub(1) as u32;
        let end = model.blocks.last().map_or(0, |b| b.text.len() as u32);
        let a = model.to_dom(ModelPos { block: 0, off: 0 });
        let b = model.to_dom(ModelPos {
            block: last,
            off: end,
        });
        self.interact.selection = SelectionState {
            anchor: a,
            focus: b,
            ..SelectionState::default()
        };
    }

    /// The selected DOM range inside text node `node` whose data has `len` bytes, if any.
    pub(crate) fn selected_in_node(
        &self,
        range: (Pos, Pos),
        node: NodeId,
        len: u32,
    ) -> Option<(u32, u32)> {
        let (a, b) = range;
        let r = self.interact.dom_order.rank(node);
        let ra = self.interact.dom_order.rank(a.0);
        let rb = self.interact.dom_order.rank(b.0);
        if r < ra || r > rb {
            return None;
        }
        let s = if r == ra { a.1 } else { 0 };
        let e = if r == rb { b.1 } else { len };
        (e > s).then_some((s, e))
    }
}

fn self_key_lt(order: &super::index::DomOrder, a: Pos, b: Pos) -> bool {
    (order.rank(a.0), a.1) < (order.rank(b.0), b.1)
}
