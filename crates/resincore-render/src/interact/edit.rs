//! Editing commands and IME composition in the focused control (design §9.1, §9.3).
//!
//! [`EditBuffer`] is the per-control text model: a UTF-8 value, caret and selection anchor as
//! byte offsets that are always on grapheme cluster boundaries, an undo/redo history of 100
//! steps, and the IME preedit. Backspace and Delete remove a whole grapheme cluster, so a
//! Thai vowel or tone mark never stays behind on its own.

use resincore_ipc::types::EditCommand;

use super::forms::{Kind, MAX_VALUE, floor_char, strip_newlines};
use crate::output::PageOutput;
use crate::page::Page;

/// Undo / redo depth.
pub(crate) const MAX_UNDO: usize = 100;

/// A snapshot for undo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Snap {
    value: String,
    caret: u32,
    anchor: u32,
}

/// Text, caret, selection, history and IME preedit of one control.
#[derive(Clone, Debug, Default)]
pub(crate) struct EditBuffer {
    value: String,
    /// Caret (byte offset, grapheme boundary).
    pub caret: u32,
    /// Selection anchor; the selection is `[min(anchor, caret), max(anchor, caret))`.
    pub anchor: u32,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    /// IME preedit text and its cursor range (bytes within the preedit).
    pub composition: Option<(String, Option<(u32, u32)>)>,
}

/// Grapheme boundaries of `s` with 0.
fn bounds(s: &str) -> Vec<u32> {
    let mut b = Vec::new();
    resincore_text::grapheme_boundaries(s, &mut b);
    b.insert(0, 0);
    b
}

impl EditBuffer {
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Replace the value (no history), caret at the end.
    pub fn set_value(&mut self, v: &str) {
        self.value = v.get(..floor_char(v, MAX_VALUE)).unwrap_or("").to_owned();
        self.caret = self.value.len() as u32;
        self.anchor = self.caret;
        self.composition = None;
    }

    /// The selection as an ordered byte range.
    pub fn selection(&self) -> (usize, usize) {
        let (a, c) = (self.anchor as usize, self.caret as usize);
        (
            a.min(c).min(self.value.len()),
            a.max(c).min(self.value.len()),
        )
    }

    pub fn selected_text(&self) -> &str {
        let (s, e) = self.selection();
        self.value.get(s..e).unwrap_or("")
    }

    fn snap(&self) -> Snap {
        Snap {
            value: self.value.clone(),
            caret: self.caret,
            anchor: self.anchor,
        }
    }

    fn restore(&mut self, s: Snap) {
        self.value = s.value;
        self.caret = s.caret.min(self.value.len() as u32);
        self.anchor = s.anchor.min(self.value.len() as u32);
    }

    fn push_undo(&mut self) {
        if self.undo.len() >= MAX_UNDO {
            self.undo.remove(0);
        }
        let s = self.snap();
        self.undo.push(s);
        self.redo.clear();
    }

    /// Replace the selection with `text`. Returns whether the value changed.
    pub fn insert(&mut self, text: &str) -> bool {
        let (s, e) = self.selection();
        if text.is_empty() && s == e {
            return false;
        }
        // Stay under the value limit, cutting on a grapheme boundary.
        let room = MAX_VALUE.saturating_sub(self.value.len() - (e - s));
        let text = if text.len() > room {
            let b = bounds(text);
            let cut = b
                .iter()
                .rev()
                .find(|&&x| x as usize <= room)
                .copied()
                .unwrap_or(0);
            text.get(..cut as usize).unwrap_or("")
        } else {
            text
        };
        if text.is_empty() && s == e {
            return false;
        }
        self.push_undo();
        self.value.replace_range(s..e, text);
        self.caret = (s + text.len()) as u32;
        self.anchor = self.caret;
        true
    }

    /// Previous / next grapheme boundary of the caret.
    fn step(&self, forward: bool) -> u32 {
        let b = bounds(&self.value);
        let c = self.caret;
        if forward {
            b.iter().copied().find(|&x| x > c).unwrap_or(c)
        } else {
            b.iter().rev().copied().find(|&x| x < c).unwrap_or(c)
        }
    }

    /// Delete the selection, or the cluster before (`forward = false`) or after the caret.
    pub fn delete(&mut self, forward: bool) -> bool {
        let (s, e) = self.selection();
        if s != e {
            return self.insert("");
        }
        let t = self.step(forward);
        if t == self.caret {
            return false;
        }
        self.anchor = t;
        self.insert("")
    }

    /// Move the caret by one cluster, or to the start / end; `extend` keeps the anchor.
    pub fn move_caret(&mut self, to: Move, extend: bool) {
        let (s, e) = self.selection();
        let target = match to {
            Move::Left if !extend && s != e => s as u32,
            Move::Right if !extend && s != e => e as u32,
            Move::Left => self.step(false),
            Move::Right => self.step(true),
            Move::Home => 0,
            Move::End => self.value.len() as u32,
        };
        self.caret = target;
        if !extend {
            self.anchor = target;
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.value.len() as u32;
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else {
            return false;
        };
        let cur = self.snap();
        self.redo.push(cur);
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else {
            return false;
        };
        let cur = self.snap();
        self.undo.push(cur);
        self.restore(s);
        true
    }

    /// The value as displayed: the preedit inserted at the caret, and the caret's byte
    /// offset in the displayed text.
    pub fn display(&self) -> (String, usize) {
        let c = (self.caret as usize).min(self.value.len());
        match &self.composition {
            Some((p, cur)) => {
                let mut s = String::with_capacity(self.value.len() + p.len());
                s.push_str(self.value.get(..c).unwrap_or(""));
                s.push_str(p);
                s.push_str(self.value.get(c..).unwrap_or(""));
                let off = cur.map_or(p.len(), |r| (r.1 as usize).min(p.len()));
                (s, c + floor_char(p, off))
            }
            None => (self.value.clone(), c),
        }
    }
}

/// Caret movements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Move {
    Left,
    Right,
    Home,
    End,
}

impl Page {
    /// The focused text control's node and kind.
    pub(crate) fn focused_text_control(&mut self) -> Option<(resincore_dom::NodeId, Kind)> {
        let f = self.interact.focus?;
        self.ensure_controls();
        let k = self.interact.forms.get(f)?.kind;
        (k.is_text() && !super::forms::is_disabled_node(&self.doc, f)).then_some((f, k))
    }

    /// Whether the focused control is read-only.
    fn focused_read_only(&self) -> bool {
        self.interact
            .focus
            .and_then(|f| self.doc.get(f))
            .is_some_and(|n| n.attr(resincore_common::atoms::READONLY).is_some())
    }

    /// Text typed or pasted into the focused control, filtered for its kind; returns the
    /// outputs (redraw, form state, IME caret).
    pub(crate) fn control_insert(&mut self, text: &str) -> Vec<PageOutput> {
        let Some((node, kind)) = self.focused_text_control() else {
            return Vec::new();
        };
        if self.focused_read_only() {
            return Vec::new();
        }
        let mut t = if kind == Kind::Textarea {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            strip_newlines(text)
        };
        if kind == Kind::Number {
            t.retain(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'));
        }
        if t.is_empty() && !text.is_empty() {
            // Nothing insertable (a newline into a single-line field): keep the selection.
            return Vec::new();
        }
        let max = self
            .doc
            .get(node)
            .and_then(|n| n.attr(resincore_common::atoms::MAXLENGTH))
            .and_then(|m| m.trim().parse::<usize>().ok());
        let changed = match self.interact.forms.get_mut(node) {
            Some(c) => {
                if let Some(max) = max {
                    // maxlength counts UTF-16 code units; cut the insertion on a cluster.
                    let (s, e) = c.edit.selection();
                    let kept_units: usize =
                        c.edit.value().get(..s).unwrap_or("").encode_utf16().count()
                            + c.edit.value().get(e..).unwrap_or("").encode_utf16().count();
                    let room = max.saturating_sub(kept_units);
                    let b = bounds(&t);
                    let (mut cut, mut prev, mut units) = (0usize, 0usize, 0usize);
                    for &x in &b {
                        let x = x as usize;
                        units += t.get(prev..x).map_or(0, |p| p.encode_utf16().count());
                        if units > room {
                            break;
                        }
                        cut = x;
                        prev = x;
                    }
                    t.truncate(cut);
                }
                c.edit.composition = None;
                let ch = c.edit.insert(&t);
                if ch {
                    c.dirty = true;
                }
                ch
            }
            None => false,
        };
        self.after_edit(node, changed)
    }

    /// Outputs after an edit of control `node`.
    pub(crate) fn after_edit(
        &mut self,
        node: resincore_dom::NodeId,
        changed: bool,
    ) -> Vec<PageOutput> {
        self.interact.forms.last_cut = None;
        if changed {
            self.sync_textarea(node);
        }
        let mut out = vec![PageOutput::Redraw(crate::page::PxRect::new(
            0,
            0,
            self.viewport.width,
            self.viewport.height,
        ))];
        if changed {
            out.push(PageOutput::FormStateChanged);
        }
        out.push(PageOutput::ImeCaret(self.ime_caret_rect()));
        out
    }

    /// Selected text of the focused control (`Some("")` for a password field), or the text
    /// of the last cut; `None` if the page selection applies.
    pub(crate) fn control_selection_text(&self) -> Option<String> {
        if let Some(t) = &self.interact.forms.last_cut {
            return Some(t.clone());
        }
        let f = self.interact.focus?;
        let c = self.interact.forms.get(f)?;
        if !c.kind.is_text() {
            return None;
        }
        if c.kind == Kind::Password {
            return Some(String::new());
        }
        let t = c.edit.selected_text();
        (!t.is_empty()).then(|| t.to_owned())
    }

    /// Select everything in the focused text control; `false` if none is focused.
    pub(crate) fn control_select_all(&mut self) -> bool {
        let Some((node, _)) = self.focused_text_control() else {
            return false;
        };
        if let Some(c) = self.interact.forms.get_mut(node) {
            c.edit.select_all();
        }
        true
    }

    /// Apply an editing command. `Copy` changes nothing (the host reads
    /// [`Page::selection_text`]); `Cut` removes the focused control's selection and keeps it
    /// for `selection_text` until the next change; `Paste` inserts into the focused control;
    /// `Undo` / `Redo` work in the focused control.
    pub fn edit(&mut self, command: &EditCommand) -> Vec<PageOutput> {
        match command {
            EditCommand::Copy => Vec::new(),
            EditCommand::SelectAll => {
                self.select_all();
                vec![PageOutput::Redraw(crate::page::PxRect::new(
                    0,
                    0,
                    self.viewport.width,
                    self.viewport.height,
                ))]
            }
            EditCommand::Cut => {
                let Some((node, kind)) = self.focused_text_control() else {
                    return Vec::new();
                };
                if kind == Kind::Password || self.focused_read_only() {
                    return Vec::new();
                }
                let (cut, changed) = match self.interact.forms.get_mut(node) {
                    Some(c) => {
                        let t = c.edit.selected_text().to_owned();
                        let ch = !t.is_empty() && c.edit.insert("");
                        if ch {
                            c.dirty = true;
                        }
                        (t, ch)
                    }
                    None => (String::new(), false),
                };
                let out = self.after_edit(node, changed);
                if changed {
                    self.interact.forms.last_cut = Some(cut);
                }
                out
            }
            EditCommand::Paste(text) => self.control_insert(text.as_str()),
            EditCommand::Undo | EditCommand::Redo => {
                let Some((node, _)) = self.focused_text_control() else {
                    return Vec::new();
                };
                let changed = self.interact.forms.get_mut(node).is_some_and(|c| {
                    let ch = if *command == EditCommand::Undo {
                        c.edit.undo()
                    } else {
                        c.edit.redo()
                    };
                    c.dirty |= ch;
                    ch
                });
                self.after_edit(node, changed)
            }
        }
    }

    /// Show IME preedit `text` with cursor byte range `cursor` in the focused control (drawn
    /// underlined at the caret, not part of the value until committed).
    pub fn ime_set_composition(
        &mut self,
        text: &str,
        cursor: Option<(u32, u32)>,
    ) -> Vec<PageOutput> {
        let Some((node, _)) = self.focused_text_control() else {
            return Vec::new();
        };
        let text = strip_newlines(text);
        if let Some(c) = self.interact.forms.get_mut(node) {
            c.edit.composition = (!text.is_empty()).then(|| {
                let cur = cursor.map(|(a, b)| {
                    let a = floor_char(&text, a as usize) as u32;
                    let b = floor_char(&text, b as usize) as u32;
                    (a.min(b), a.max(b))
                });
                (text, cur)
            });
        }
        let mut out = self.after_edit(node, false);
        out.retain(|o| !matches!(o, PageOutput::FormStateChanged));
        out
    }

    /// Insert IME committed `text` into the focused control.
    pub fn ime_commit(&mut self, text: &str) -> Vec<PageOutput> {
        self.control_insert(text)
    }

    /// The current IME preedit of the focused control.
    pub fn ime_composition(&self) -> Option<String> {
        let f = self.interact.focus?;
        self.interact
            .forms
            .get(f)?
            .edit
            .composition
            .as_ref()
            .map(|c| c.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thai_backspace_removes_whole_clusters() {
        let mut b = EditBuffer::default();
        // Clusters: กี่ | น้ำ (SARA AM is a spacing mark of the cluster).
        b.set_value("กี่น้ำ");
        assert!(b.delete(false));
        assert_eq!(b.value(), "กี่");
        assert!(b.delete(false));
        assert_eq!(b.value(), "");
        assert!(!b.delete(false));
    }

    #[test]
    fn undo_redo_and_limit() {
        let mut b = EditBuffer::default();
        for i in 0..150 {
            b.insert(&i.to_string());
        }
        let mut n = 0;
        while b.undo() {
            n += 1;
        }
        assert_eq!(n, MAX_UNDO);
        assert!(b.redo());
        b.select_all();
        b.insert("x");
        assert_eq!(b.value(), "x");
        assert!(!b.redo());
    }

    #[test]
    fn caret_moves_by_cluster() {
        let mut b = EditBuffer::default();
        b.set_value("ก่ab");
        b.move_caret(Move::Home, false);
        b.move_caret(Move::Right, false);
        assert_eq!(b.caret as usize, "ก่".len());
        b.move_caret(Move::Right, true);
        assert_eq!(b.selected_text(), "a");
        b.composition = Some(("xy".into(), None));
        assert_eq!(b.display(), ("ก่axyb".to_owned(), "ก่axy".len()));
    }
}
