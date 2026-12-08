//! Input dispatch (design §8–§9): pointer, keyboard and focus events to hover and cursor,
//! links, selection, focus and form controls.
//!
//! - A link navigates on release, only when the press and the release are on the same link
//!   and the pointer did not drag; the middle button, Ctrl / Meta / Shift and
//!   `target=_blank` open a new tab. Every navigation carries `user_gesture: true`.
//! - A primary press focuses the nearest focusable element (or clears focus), places the
//!   caret in a text control, or starts a page selection (1, 2 or 3 clicks: caret, word,
//!   block; Shift extends). Dragging extends it, on cluster boundaries only.
//! - Tab / Shift+Tab move focus in sequential navigation order (`tabindex`); keys edit the
//!   focused control; Enter submits implicitly; scroll keys answer with `ScrollTo`.
//! - Text only ever enters a control through [`InputEvent::Text`] (or paste / IME), never
//!   through `KeyDown` characters, so a key is never typed twice.

use resincore_common::atoms;
use resincore_css::dynamic;
use resincore_dom::{NodeId, NodeKind};
use resincore_ipc::types::{
    Disposition, InputEvent, Key, Modifiers, MouseButton, NamedKey, NavMethod,
};
use resincore_layout::{FragmentKind, PX};

use super::edit::Move;
use super::forms::{Kind, form_owner, is_disabled_node, kind_of};
use super::{PressState, ancestors, element_of};
use crate::output::PageOutput;
use crate::page::{Page, PxRect};

/// Movement (1/64 px, each axis) after which a press becomes a drag.
const DRAG_SLOP: i32 = 4 * PX;
/// Arrow-key scroll step, CSS px.
const LINE_STEP: i32 = 40;
/// Most elements visited when looking for the next focusable one.
const MAX_FOCUS_SCAN: usize = 1 << 20;

impl Page {
    /// Handle one input event at root scroll `scroll_y` (CSS px).
    pub fn handle_input(&mut self, event: &InputEvent, scroll_y: i32) -> Vec<PageOutput> {
        self.interact.scroll_y = scroll_y;
        self.ensure_controls();
        self.refresh_indexes();
        let to_doc = |x: i32, y: i32| (x, y.saturating_add(scroll_y.saturating_mul(PX)));
        match event {
            InputEvent::PointerMove { pos, buttons, .. } => {
                let (x, y) = to_doc(pos.x, pos.y);
                self.pointer_move(x, y, *buttons)
            }
            InputEvent::PointerDown {
                pos,
                button,
                click_count,
                mods,
            } => {
                let (x, y) = to_doc(pos.x, pos.y);
                self.pointer_down(x, y, *button, *click_count, *mods)
            }
            InputEvent::PointerUp {
                pos, button, mods, ..
            } => {
                let (x, y) = to_doc(pos.x, pos.y);
                self.pointer_up(x, y, *button, *mods)
            }
            InputEvent::KeyDown { key, mods, .. } => self.key_down(key, *mods),
            InputEvent::Text(t) => {
                // Enter, Tab and Backspace act through `KeyDown`; their control characters
                // in typed text are dropped so a key never acts twice.
                let typed: String = t.as_str().chars().filter(|c| !c.is_control()).collect();
                if typed.is_empty() {
                    Vec::new()
                } else {
                    self.control_insert(&typed)
                }
            }
            InputEvent::FocusOut => {
                self.interact.pointer.down = None;
                if self.interact.active.take().is_some() {
                    self.update_css_state(dynamic::ACTIVE);
                }
                Vec::new()
            }
            InputEvent::Wheel { .. } | InputEvent::KeyUp { .. } | InputEvent::FocusIn => Vec::new(),
        }
    }

    /// The element under viewport point `pos` (1/64 CSS px) at root scroll `scroll_y` (CSS
    /// px), for script events.
    pub fn element_at(&mut self, x: i32, y: i32, scroll_y: i32) -> Option<NodeId> {
        self.refresh_indexes();
        let y = y.saturating_add(scroll_y.saturating_mul(PX));
        let hit = self.hit_at(x, y);
        hit.node
            .and_then(|n| element_of(&self.doc, n))
            .map(|n| n.id())
    }

    /// Script canceled the `click` of the press in progress: end it without its default
    /// action.
    pub fn cancel_press(&mut self) {
        self.interact.pointer.down = None;
        if self.interact.active.take().is_some() {
            self.update_css_state(dynamic::ACTIVE);
        }
    }

    /// The whole viewport, for redraws.
    fn full_redraw(&self) -> PageOutput {
        PageOutput::Redraw(PxRect::new(0, 0, self.viewport.width, self.viewport.height))
    }

    fn pointer_move(&mut self, x: i32, y: i32, buttons: u8) -> Vec<PageOutput> {
        let mut out = Vec::new();
        let hit = self.hit_at(x, y);
        let link = hit.node.and_then(|n| self.link_of(n));
        let hover = hit
            .node
            .and_then(|n| element_of(&self.doc, n))
            .map(|n| n.id());
        if hover != self.interact.hover {
            self.interact.hover = hover;
            self.update_css_state(dynamic::HOVER);
            self.refresh_indexes();
        }
        let cursor = self.cursor_for(&hit, link.is_some());
        if self.interact.pointer.cursor != Some(cursor) {
            self.interact.pointer.cursor = Some(cursor);
            out.push(PageOutput::Cursor(cursor));
        }
        // Drag: primary held since a primary press.
        let Some(press) = self.interact.pointer.down.as_mut() else {
            return out;
        };
        if !press.primary || buttons & 1 == 0 {
            return out;
        }
        if !press.dragged
            && (x.saturating_sub(press.x).abs() > DRAG_SLOP
                || y.saturating_sub(press.y).abs() > DRAG_SLOP)
        {
            press.dragged = true;
        }
        if !press.dragged {
            return out;
        }
        let target = press.target;
        // Dragging inside the focused text control selects in it.
        if let Some(f) = self
            .interact
            .focus
            .filter(|&f| Some(f) == target.and_then(|t| self.control_of(t)))
        {
            if let Some(off) = self.control_point_offset(f, x, y) {
                if let Some(c) = self.interact.forms.get_mut(f) {
                    c.edit.caret = off;
                }
                out.push(self.full_redraw());
            }
            return out;
        }
        if self.interact.selection.anchor.is_some() {
            if let Some(p) = self.text_position_near(x, y) {
                self.select_extend(p);
                out.push(self.full_redraw());
            }
        }
        out
    }

    /// The control element at or above `node`.
    fn control_of(&self, node: NodeId) -> Option<NodeId> {
        ancestors(&self.doc, node)
            .find(|n| self.interact.forms.get(n.id()).is_some())
            .map(|n| n.id())
    }

    /// Value offset at document point (`x`, `y`) inside text control `node`.
    fn control_point_offset(&self, node: NodeId, x: i32, y: i32) -> Option<u32> {
        let c = self.interact.forms.get(node)?;
        if c.kind == Kind::Textarea {
            let child = self
                .doc
                .get(node)?
                .children()
                .find(|n| n.kind() == NodeKind::Text)?
                .id();
            let idx = &self.interact.layout;
            let data = self.doc.get(child).and_then(|n| n.text()).unwrap_or("");
            let list = idx.by_node.get(&child)?;
            // The line under y, else the nearest one.
            let tf = list.iter().filter_map(|&k| idx.text(k)).min_by_key(|t| {
                if y < t.top {
                    i64::from(t.top) - i64::from(y)
                } else if y >= t.bottom {
                    i64::from(y) - i64::from(t.bottom) + 1
                } else {
                    0
                }
            })?;
            let st = super::hit::stops(self, tf, data);
            return super::hit::offset_at_x(&st, x).map(|o| o.min(c.edit.value().len() as u32));
        }
        self.control_offset_at(node, x)
    }

    /// Whether `node` can take focus by clicking (and is a candidate for Tab).
    fn is_focusable(&self, node: NodeId) -> bool {
        let Some(n) = self.doc.get(node) else {
            return false;
        };
        if n.kind() != NodeKind::Element || n.namespace() != resincore_dom::Namespace::Html {
            return false;
        }
        if let Some(k) = kind_of(n) {
            return !matches!(k, Kind::Hidden) && !is_disabled_node(&self.doc, node);
        }
        if (n.is_html(atoms::A) || n.is_html(atoms::AREA)) && n.attr(atoms::HREF).is_some() {
            return true;
        }
        n.attr(atoms::TABINDEX)
            .and_then(|t| t.trim().parse::<i32>().ok())
            .is_some()
    }

    /// The `tabindex` of a focusable element (0 when absent).
    fn tab_index(&self, node: NodeId) -> i32 {
        self.doc
            .get(node)
            .and_then(|n| n.attr(atoms::TABINDEX))
            .and_then(|t| t.trim().parse::<i32>().ok())
            .unwrap_or(0)
    }

    /// Whether `node` is rendered (no `display: none` or `hidden` on it or above it).
    fn is_rendered(&self, node: NodeId) -> bool {
        ancestors(&self.doc, node).all(|n| {
            n.kind() != NodeKind::Element
                || (!super::is_hidden_element(n)
                    && !(n.namespace() == resincore_dom::Namespace::Html
                        && n.attr(atoms::HIDDEN).is_some())
                    && self
                        .styles
                        .get(n.id())
                        .is_none_or(|s| s.display != resincore_css::Display::None))
        })
    }

    /// Move focus to `node` (or clear it); returns the outputs.
    pub(crate) fn set_focus(&mut self, node: Option<NodeId>, keyboard: bool) -> Vec<PageOutput> {
        if self.interact.focus == node && self.interact.forms.focus_visible == keyboard {
            return Vec::new();
        }
        if let Some(old) = self.interact.focus {
            if let Some(c) = self.interact.forms.get_mut(old) {
                c.edit.composition = None;
            }
        }
        self.interact.focus = node;
        self.interact.forms.focus_visible = keyboard;
        self.update_css_state(dynamic::FOCUS);
        self.refresh_indexes();
        vec![
            self.full_redraw(),
            PageOutput::ImeCaret(self.ime_caret_rect()),
        ]
    }

    fn pointer_down(
        &mut self,
        x: i32,
        y: i32,
        button: MouseButton,
        clicks: u8,
        mods: Modifiers,
    ) -> Vec<PageOutput> {
        let primary = match button {
            MouseButton::Primary => true,
            MouseButton::Middle => false,
            _ => return Vec::new(),
        };
        let hit = self.hit_at(x, y);
        let link = hit.node.and_then(|n| self.link_of(n));
        let target = hit
            .node
            .and_then(|n| element_of(&self.doc, n))
            .map(|n| n.id());
        self.interact.pointer.down = Some(PressState {
            primary,
            link,
            target,
            clicks: clicks.max(1),
            dragged: false,
            x,
            y,
        });
        if !primary {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.interact.active = target;
        self.update_css_state(dynamic::ACTIVE);
        let focusable = target.and_then(|t| {
            ancestors(&self.doc, t)
                .map(|n| n.id())
                .find(|&n| self.is_focusable(n))
        });
        out.extend(self.set_focus(focusable, false));
        self.refresh_indexes();
        // A press in a text control places its caret.
        if let Some(f) =
            focusable.filter(|&f| self.interact.forms.get(f).is_some_and(|c| c.kind.is_text()))
        {
            let shift = mods.has(Modifiers::SHIFT);
            let off = self.control_point_offset(f, x, y);
            if let Some(c) = self.interact.forms.get_mut(f) {
                let len = c.edit.value().len() as u32;
                let off = off.unwrap_or(len);
                match clicks {
                    0 | 1 => {
                        c.edit.caret = off;
                        if !shift {
                            c.edit.anchor = off;
                        }
                    }
                    2 => {
                        let mut b = Vec::new();
                        resincore_text::segment::dictionary_word_boundaries(c.edit.value(), &mut b);
                        let mut start = 0;
                        for &e in &b {
                            if off < e || e == len {
                                c.edit.anchor = start;
                                c.edit.caret = e;
                                break;
                            }
                            start = e;
                        }
                    }
                    _ => c.edit.select_all(),
                }
            }
            self.interact.selection.clear();
            out.push(self.full_redraw());
            out.push(PageOutput::ImeCaret(self.ime_caret_rect()));
            return out;
        }
        let p = hit.text.or_else(|| self.text_position_near(x, y));
        match p {
            Some(p) => self.select_start(p, clicks, mods.has(Modifiers::SHIFT)),
            None => self.interact.selection.clear(),
        }
        out.push(self.full_redraw());
        out
    }

    fn pointer_up(
        &mut self,
        x: i32,
        y: i32,
        button: MouseButton,
        mods: Modifiers,
    ) -> Vec<PageOutput> {
        let Some(press) = self.interact.pointer.down.take() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if press.primary && self.interact.active.take().is_some() {
            self.update_css_state(dynamic::ACTIVE);
            self.refresh_indexes();
        }
        let same_button = matches!(
            (press.primary, button),
            (true, MouseButton::Primary) | (false, MouseButton::Middle)
        );
        if !same_button || press.dragged {
            return out;
        }
        let hit = self.hit_at(x, y);
        let link = hit.node.and_then(|n| self.link_of(n));
        if let (Some(down), Some(up)) = (&press.link, &link) {
            if down.0 == up.0 {
                let new_tab = !press.primary
                    || mods.has(Modifiers::CTRL)
                    || mods.has(Modifiers::META)
                    || mods.has(Modifiers::SHIFT);
                out.push(self.link_navigation(up.0, up.1.clone(), new_tab));
                return out;
            }
        }
        if !press.primary || press.clicks > 1 {
            return out;
        }
        // Activation: only when released over the element that was pressed.
        let up_target = hit
            .node
            .and_then(|n| element_of(&self.doc, n))
            .map(|n| n.id());
        let (Some(t), Some(u)) = (press.target, up_target) else {
            return out;
        };
        let activatable = |page: &Page, n: NodeId| {
            ancestors(&page.doc, n).map(|a| a.id()).find(|&a| {
                page.interact.forms.get(a).is_some()
                    || page.doc.get(a).is_some_and(|e| e.is_html(atoms::LABEL))
            })
        };
        let a = activatable(self, t);
        if a.is_none() || a != activatable(self, u) {
            return out;
        }
        if let Some(a) = a {
            out.extend(self.activate(a));
        }
        out
    }

    /// A navigation for link `link` to `url`.
    pub(crate) fn link_navigation(&self, link: NodeId, url: String, new_tab: bool) -> PageOutput {
        let el = self.doc.get(link);
        let blank = el
            .and_then(|n| n.attr(atoms::TARGET))
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("_blank"));
        let download = el.is_some_and(|n| n.attr(atoms::DOWNLOAD).is_some());
        let disposition = if download {
            Disposition::Download
        } else if new_tab || blank {
            Disposition::NewTab
        } else {
            Disposition::CurrentTab
        };
        PageOutput::Navigate {
            url,
            method: NavMethod::Get,
            body: None,
            disposition,
            user_gesture: true,
        }
    }

    /// Activation behaviour of control or label `node` (click, Space, Enter).
    pub(crate) fn activate(&mut self, node: NodeId) -> Vec<PageOutput> {
        if is_disabled_node(&self.doc, node) {
            return Vec::new();
        }
        let Some(el) = self.doc.get(node) else {
            return Vec::new();
        };
        if el.is_html(atoms::LABEL) {
            // The labeled control: `for`, else the first control inside.
            let target = match el.attr(atoms::FOR) {
                Some(id) => {
                    let id = id.to_owned();
                    self.interact
                        .forms
                        .controls
                        .iter()
                        .find(|c| {
                            self.doc.get(c.node).and_then(|n| n.attr(atoms::ID))
                                == Some(id.as_str())
                        })
                        .map(|c| c.node)
                }
                None => el
                    .descendants()
                    .take(MAX_FOCUS_SCAN)
                    .find(|d| self.interact.forms.get(d.id()).is_some())
                    .map(|d| d.id()),
            };
            let Some(t) = target.filter(|&t| t != node) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            if self.is_focusable(t) {
                out.extend(self.set_focus(Some(t), false));
            }
            let kind = self.interact.forms.get(t).map(|c| c.kind);
            if !matches!(kind, Some(k) if k.is_text()) {
                out.extend(self.activate(t));
            }
            return out;
        }
        let Some(kind) = self.interact.forms.get(node).map(|c| c.kind) else {
            return Vec::new();
        };
        match kind {
            Kind::Checkbox | Kind::Radio => {
                if self.activate_check(node) {
                    self.refresh_indexes();
                    vec![self.full_redraw(), PageOutput::FormStateChanged]
                } else {
                    Vec::new()
                }
            }
            Kind::Submit => match form_owner(&self.doc, node) {
                Some(form) => self.submit(form, Some(node)),
                None => Vec::new(),
            },
            Kind::Reset => match form_owner(&self.doc, node) {
                Some(form) => {
                    self.reset_form(form);
                    self.refresh_indexes();
                    vec![self.full_redraw(), PageOutput::FormStateChanged]
                }
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Elements in sequential focus navigation order: positive `tabindex` ascending, then
    /// the rest in tree order. Negative `tabindex` is focusable but skipped.
    fn focus_order(&self) -> Vec<NodeId> {
        let Some(root) = self.doc.get(self.doc.root()) else {
            return Vec::new();
        };
        let mut items: Vec<(i32, usize, NodeId)> = root
            .descendants()
            .take(MAX_FOCUS_SCAN)
            .filter(|n| n.kind() == NodeKind::Element)
            .map(|n| n.id())
            .filter(|&n| self.is_focusable(n))
            .enumerate()
            .filter_map(|(i, n)| {
                let t = self.tab_index(n);
                (t >= 0 && self.is_rendered(n)).then_some((t, i, n))
            })
            .collect();
        // tabindex 0 sorts after every positive value.
        items.sort_by_key(|&(t, i, _)| (if t == 0 { i32::MAX } else { t }, i));
        items.into_iter().map(|x| x.2).collect()
    }

    /// Document y range (1/64 px) of element `node`, for scrolling it into view.
    fn element_y(&self, node: NodeId) -> Option<(i32, i32)> {
        let idx = &self.interact.layout;
        let tree = self.tree.tree();
        if let Some(&bi) = idx.boxes.get(&node) {
            if let Some(FragmentKind::Box { border_box, .. }) =
                tree.fragments.get(bi as usize).map(|f| &f.kind)
            {
                return Some((border_box.y, border_box.y.saturating_add(border_box.height)));
            }
        }
        // An inline element: its first text.
        let el = self.doc.get(node)?;
        el.descendants().take(4096).find_map(|d| {
            let k = *idx.by_node.get(&d.id())?.first()?;
            let t = idx.text(k)?;
            Some((t.top, t.bottom))
        })
    }

    /// `ScrollTo` that brings document range `y0..y1` (1/64 px) into view, if needed.
    fn reveal(&self, y0: i32, y1: i32) -> Option<PageOutput> {
        let top = self.interact.scroll_y;
        let h = i32::try_from(self.viewport.height).unwrap_or(i32::MAX);
        let (a, b) = (y0 / PX, (y1 + PX - 1) / PX);
        if a < top {
            Some(PageOutput::ScrollTo(self.clamp_scroll(a)))
        } else if b > top.saturating_add(h) {
            Some(PageOutput::ScrollTo(self.clamp_scroll(b.saturating_sub(h))))
        } else {
            None
        }
    }

    /// Clamp a root scroll offset to the document.
    fn clamp_scroll(&self, y: i32) -> i32 {
        let max = i64::from(self.content_height()) - i64::from(self.viewport.height);
        let max = i32::try_from(max.max(0)).unwrap_or(i32::MAX);
        y.clamp(0, max)
    }

    fn move_focus(&mut self, back: bool) -> Vec<PageOutput> {
        let order = self.focus_order();
        if order.is_empty() {
            return Vec::new();
        }
        let cur = self
            .interact
            .focus
            .and_then(|f| order.iter().position(|&n| n == f));
        let next = match (cur, back) {
            (None, false) => 0,
            (None, true) => order.len() - 1,
            (Some(i), false) => (i + 1) % order.len(),
            (Some(i), true) => (i + order.len() - 1) % order.len(),
        };
        let Some(&n) = order.get(next) else {
            return Vec::new();
        };
        let mut out = self.set_focus(Some(n), true);
        if let Some(c) = self.interact.forms.get_mut(n) {
            if c.kind.is_text() {
                c.edit.select_all();
            }
        }
        self.interact.selection.clear();
        if let Some((a, b)) = self.element_y(n) {
            out.extend(self.reveal(a, b));
        }
        out
    }

    fn key_down(&mut self, key: &Key, mods: Modifiers) -> Vec<PageOutput> {
        let Key::Named(k) = key else {
            return Vec::new();
        };
        let shift = mods.has(Modifiers::SHIFT);
        if *k == NamedKey::Tab {
            return self.move_focus(shift);
        }
        let focus = self.interact.focus;
        let kind = focus
            .and_then(|f| self.interact.forms.get(f))
            .map(|c| c.kind);
        if let (Some(f), Some(kind)) = (focus, kind) {
            if is_disabled_node(&self.doc, f) {
                return Vec::new();
            }
            if kind.is_text() {
                return self.key_in_text(f, kind, *k, shift);
            }
            match (kind, k) {
                (
                    Kind::Checkbox | Kind::Radio | Kind::Submit | Kind::Reset | Kind::Button,
                    NamedKey::Space,
                ) => {
                    return self.activate(f);
                }
                (Kind::Submit | Kind::Reset | Kind::Button, NamedKey::Enter) => {
                    return self.activate(f);
                }
                (Kind::Select { .. }, NamedKey::ArrowUp | NamedKey::ArrowDown) => {
                    let Some(c) = self.interact.forms.get(f) else {
                        return Vec::new();
                    };
                    let cur = c.options.iter().position(|o| o.1);
                    let n = c.options.len();
                    let next = match (cur, *k == NamedKey::ArrowDown) {
                        (None, _) => 0,
                        (Some(i), true) => (i + 1).min(n.saturating_sub(1)),
                        (Some(i), false) => i.saturating_sub(1),
                    };
                    if Some(next) != cur && self.select_option(f, next) {
                        self.refresh_indexes();
                        return vec![self.full_redraw(), PageOutput::FormStateChanged];
                    }
                    return Vec::new();
                }
                _ => {}
            }
        }
        if let Some(f) = focus {
            if *k == NamedKey::Enter {
                if let Some(link) = self.link_of(f).filter(|l| l.0 == f) {
                    let new_tab = mods.has(Modifiers::CTRL) || mods.has(Modifiers::META) || shift;
                    return vec![self.link_navigation(link.0, link.1, new_tab)];
                }
            }
        }
        self.scroll_key(*k, shift)
    }

    /// Editing keys in focused text control `f`.
    fn key_in_text(&mut self, f: NodeId, kind: Kind, k: NamedKey, shift: bool) -> Vec<PageOutput> {
        let read_only = self
            .doc
            .get(f)
            .is_some_and(|n| n.attr(atoms::READONLY).is_some());
        match k {
            NamedKey::Backspace | NamedKey::Delete => {
                if read_only {
                    return Vec::new();
                }
                let changed = self.interact.forms.get_mut(f).is_some_and(|c| {
                    c.edit.composition = None;
                    let ch = c.edit.delete(k == NamedKey::Delete);
                    c.dirty |= ch;
                    ch
                });
                self.after_edit(f, changed)
            }
            NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Home | NamedKey::End => {
                let m = match k {
                    NamedKey::ArrowLeft => Move::Left,
                    NamedKey::ArrowRight => Move::Right,
                    NamedKey::Home => Move::Home,
                    _ => Move::End,
                };
                if let Some(c) = self.interact.forms.get_mut(f) {
                    c.edit.move_caret(m, shift);
                }
                self.after_edit(f, false)
            }
            NamedKey::Enter => {
                if kind == Kind::Textarea {
                    if read_only {
                        return Vec::new();
                    }
                    return self.control_insert("\n");
                }
                match form_owner(&self.doc, f) {
                    Some(form) => self.implicit_submit(form),
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// Root scrolling keys.
    fn scroll_key(&self, k: NamedKey, shift: bool) -> Vec<PageOutput> {
        let top = self.interact.scroll_y;
        let page = (i32::try_from(self.viewport.height).unwrap_or(i32::MAX) / 8 * 7).max(1);
        let to = match k {
            NamedKey::ArrowDown => top.saturating_add(LINE_STEP),
            NamedKey::ArrowUp => top.saturating_sub(LINE_STEP),
            NamedKey::PageDown => top.saturating_add(page),
            NamedKey::PageUp => top.saturating_sub(page),
            NamedKey::Space if shift => top.saturating_sub(page),
            NamedKey::Space => top.saturating_add(page),
            NamedKey::Home => 0,
            NamedKey::End => i32::MAX,
            _ => return Vec::new(),
        };
        let to = self.clamp_scroll(to);
        if to == top {
            Vec::new()
        } else {
            vec![PageOutput::ScrollTo(to)]
        }
    }
}
