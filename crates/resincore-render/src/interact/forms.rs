//! Form controls and submission (design §9.1–§9.2).
//!
//! - Every `<input>`, `<textarea>`, `<select>` and `<button>` gets a [`Control`] the first
//!   time forms are touched (the document has no script, so the set never changes). Values,
//!   checkedness and selected options live here; `<textarea>` values are also written to the
//!   element's text child so layout shows them.
//! - Submission follows the HTML Standard: form owner (`form` attribute or nearest
//!   ancestor), the entry list (disabled controls, unchecked boxes, buttons other than the
//!   submitter and nameless controls are skipped; `_charset_`), newline normalization,
//!   `application/x-www-form-urlencoded` in the form's encoding (`accept-charset`, else the
//!   document's; unencodable characters become `&#N;`), `GET` replaces the action's query,
//!   `POST` sends a body; `formaction` / `formmethod` / `formtarget` on the submitter.
//!   `multipart/form-data` and `text/plain` are not in phase 3 and submit as urlencoded.
//! - [`Page::form_state`] snapshots user-editable values for the session journal and never
//!   contains a password field; [`Page::restore_form_state`] ignores anything malformed.
//! - [`ControlSource`] answers layout's `ReplacedSource` with control intrinsic sizes.

use std::collections::HashMap;

use resincore_common::atoms;
use resincore_css::Styles;
use resincore_dom::{Document, Namespace, NodeId, NodeKind, NodeRef};
use resincore_ipc::renderer::{MAX_FORM_BODY, MAX_FORM_STATE, MAX_URL};
use resincore_ipc::types::{Disposition, NavMethod};
use resincore_layout::{PX, ReplacedContent, ReplacedSource};

use super::edit::EditBuffer;
use crate::output::PageOutput;
use crate::page::Page;

/// Most controls tracked per page.
const MAX_CONTROLS: usize = 65_536;
/// Most bytes in one control value.
pub(crate) const MAX_VALUE: usize = 1 << 20;

/// What a control is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `text`, `search`, `email`, `url`, `tel` and unknown types.
    Text,
    Password,
    /// Text that accepts only number characters.
    Number,
    Checkbox,
    Radio,
    /// `<input type=submit|image>` or `<button type=submit>`.
    Submit,
    Reset,
    /// `<input type=button>` / `<button type=button>`.
    Button,
    Hidden,
    Textarea,
    Select {
        multiple: bool,
    },
    /// `<input type=file>` and other types phase 3 does not submit.
    Unsupported,
}

impl Kind {
    fn tag(self) -> u8 {
        match self {
            Kind::Text => 1,
            Kind::Password => 2,
            Kind::Number => 3,
            Kind::Checkbox => 4,
            Kind::Radio => 5,
            Kind::Submit => 6,
            Kind::Reset => 7,
            Kind::Button => 8,
            Kind::Hidden => 9,
            Kind::Textarea => 10,
            Kind::Select { multiple: false } => 11,
            Kind::Select { multiple: true } => 12,
            Kind::Unsupported => 13,
        }
    }

    /// Edited as text (has a caret).
    pub fn is_text(self) -> bool {
        matches!(
            self,
            Kind::Text | Kind::Password | Kind::Number | Kind::Textarea
        )
    }

    /// Blocks implicit submission (HTML "field that blocks implicit submission").
    fn blocks_implicit(self) -> bool {
        matches!(self, Kind::Text | Kind::Password | Kind::Number)
    }
}

/// One form control.
#[derive(Clone, Debug)]
pub(crate) struct Control {
    pub node: NodeId,
    pub kind: Kind,
    /// Text value (text-like controls and textarea).
    pub edit: EditBuffer,
    pub default_value: String,
    pub checked: bool,
    pub default_checked: bool,
    /// `<option>` elements of a select, in order, with their selectedness.
    pub options: Vec<(NodeId, bool)>,
    pub default_options: Vec<bool>,
    /// The user changed it.
    pub dirty: bool,
}

/// Control values and form owners.
#[derive(Debug, Default)]
pub(crate) struct FormsState {
    pub scanned: bool,
    pub controls: Vec<Control>,
    pub by_node: HashMap<NodeId, usize>,
    /// Focus came from the keyboard (`:focus-visible`).
    pub focus_visible: bool,
    /// Text removed by the last `Cut`, until the next change.
    pub last_cut: Option<String>,
}

fn html_name(n: NodeRef<'_>) -> Option<resincore_common::Atom> {
    (n.kind() == NodeKind::Element && n.namespace() == Namespace::Html).then(|| n.name())
}

/// The kind of control element `n`, if it is one.
pub(crate) fn kind_of(n: NodeRef<'_>) -> Option<Kind> {
    let name = html_name(n)?;
    let ty = n
        .attr(atoms::TYPE)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if name == atoms::INPUT {
        return Some(match ty.as_str() {
            "password" => Kind::Password,
            "number" => Kind::Number,
            "checkbox" => Kind::Checkbox,
            "radio" => Kind::Radio,
            "submit" | "image" => Kind::Submit,
            "reset" => Kind::Reset,
            "button" => Kind::Button,
            "hidden" => Kind::Hidden,
            "file" => Kind::Unsupported,
            _ => Kind::Text,
        });
    }
    if name == atoms::BUTTON {
        return Some(match ty.as_str() {
            "reset" => Kind::Reset,
            "button" => Kind::Button,
            _ => Kind::Submit,
        });
    }
    if name == atoms::TEXTAREA {
        return Some(Kind::Textarea);
    }
    if name == atoms::SELECT {
        return Some(Kind::Select {
            multiple: n.attr(atoms::MULTIPLE).is_some(),
        });
    }
    None
}

/// Whether `node` is a text-editing control.
pub(crate) fn is_text_control(doc: &Document, node: NodeId) -> bool {
    doc.get(node)
        .and_then(kind_of)
        .is_some_and(|k| k.is_text() && !is_disabled_node(doc, node))
}

/// Value sanitization of single-line text: newlines removed.
pub(crate) fn strip_newlines(s: &str) -> String {
    s.chars().filter(|&c| c != '\n' && c != '\r').collect()
}

/// Text content of `n` (descendant text nodes).
fn text_content(n: NodeRef<'_>) -> String {
    let mut s = String::new();
    for d in n.descendants() {
        if let Some(t) = d.text() {
            if s.len() + t.len() > MAX_VALUE {
                break;
            }
            s.push_str(t);
        }
    }
    s
}

/// ASCII whitespace stripped and collapsed (option labels and values).
fn strip_collapse(s: &str) -> String {
    s.split(|c: char| c.is_ascii_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Value of an `<option>`.
pub(crate) fn option_value(o: NodeRef<'_>) -> String {
    match o.attr(atoms::VALUE) {
        Some(v) => v.to_owned(),
        None => strip_collapse(&text_content(o)),
    }
}

/// Label of an `<option>`.
pub(crate) fn option_label(o: NodeRef<'_>) -> String {
    strip_collapse(&text_content(o))
}

/// Disabled: the `disabled` attribute, or inside a disabled `<fieldset>` but not in its
/// first `<legend>`.
pub(crate) fn is_disabled_node(doc: &Document, node: NodeId) -> bool {
    let Some(n) = doc.get(node) else {
        return false;
    };
    if n.attr(atoms::DISABLED).is_some() {
        return true;
    }
    let mut child = n;
    for a in super::ancestors(doc, node).skip(1) {
        if a.is_html(atoms::FIELDSET) && a.attr(atoms::DISABLED).is_some() {
            let first_legend = a.children().find(|c| c.is_html(atoms::LEGEND));
            let in_legend = first_legend.is_some_and(|l| l.id() == child.id());
            if !in_legend {
                return true;
            }
        }
        child = a;
    }
    false
}

/// Form owner of control `node`: the `<form>` named by its `form` attribute, else the
/// nearest ancestor `<form>`.
pub(crate) fn form_owner(doc: &Document, node: NodeId) -> Option<NodeId> {
    let n = doc.get(node)?;
    if let Some(id) = n.attr(atoms::FORM) {
        let root = doc.get(doc.root())?;
        return root
            .descendants()
            .find(|d| d.attr(atoms::ID) == Some(id))
            .filter(|d| d.is_html(atoms::FORM))
            .map(|d| d.id());
    }
    super::ancestors(doc, node)
        .skip(1)
        .find(|a| a.is_html(atoms::FORM))
        .map(|a| a.id())
}

impl FormsState {
    /// Index of the control of `node`.
    pub fn index(&self, node: NodeId) -> Option<usize> {
        self.by_node.get(&node).copied()
    }

    pub fn get(&self, node: NodeId) -> Option<&Control> {
        self.controls.get(self.index(node)?)
    }

    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut Control> {
        let i = self.index(node)?;
        self.controls.get_mut(i)
    }

    /// Live checkedness of checkboxes, radios and options (for `:checked`).
    pub fn checked_states(&self, _doc: &Document) -> Vec<(NodeId, bool)> {
        let mut out = Vec::new();
        for c in &self.controls {
            match c.kind {
                Kind::Checkbox | Kind::Radio => out.push((c.node, c.checked)),
                Kind::Select { .. } => out.extend(c.options.iter().copied()),
                _ => {}
            }
        }
        out
    }
}

/// Scan the document's controls.
fn scan(doc: &Document) -> FormsState {
    let mut st = FormsState {
        scanned: true,
        ..FormsState::default()
    };
    let Some(root) = doc.get(doc.root()) else {
        return st;
    };
    for n in root.descendants() {
        if st.controls.len() >= MAX_CONTROLS {
            break;
        }
        let Some(kind) = kind_of(n) else {
            continue;
        };
        let mut c = Control {
            node: n.id(),
            kind,
            edit: EditBuffer::default(),
            default_value: String::new(),
            checked: false,
            default_checked: false,
            options: Vec::new(),
            default_options: Vec::new(),
            dirty: false,
        };
        match kind {
            Kind::Textarea => {
                let mut v = text_content(n);
                // A single leading newline is dropped by the parser for <textarea>; values
                // use LF newlines.
                v = v.replace("\r\n", "\n").replace('\r', "\n");
                c.default_value = v;
            }
            Kind::Checkbox | Kind::Radio => {
                c.default_checked = n.attr(atoms::CHECKED).is_some();
                c.checked = c.default_checked;
                c.default_value = n.attr(atoms::VALUE).unwrap_or("on").to_owned();
            }
            Kind::Select { multiple } => {
                for o in n.descendants().filter(|d| d.is_html(atoms::OPTION)) {
                    c.options.push((o.id(), o.attr(atoms::SELECTED).is_some()));
                }
                if !multiple {
                    // Single select: the last selected option wins; with none, the first.
                    let last = c.options.iter().rposition(|o| o.1);
                    for (i, o) in c.options.iter_mut().enumerate() {
                        o.1 = Some(i) == last || (last.is_none() && i == 0);
                    }
                }
                c.default_options = c.options.iter().map(|o| o.1).collect();
            }
            _ => {
                let v = n.attr(atoms::VALUE).unwrap_or("");
                c.default_value = if kind.is_text() || kind == Kind::Hidden {
                    strip_newlines(v)
                } else {
                    v.to_owned()
                };
            }
        }
        if c.default_value.len() > MAX_VALUE {
            c.default_value
                .truncate(floor_char(&c.default_value, MAX_VALUE));
        }
        c.edit.set_value(&c.default_value);
        st.by_node.insert(n.id(), st.controls.len());
        st.controls.push(c);
    }
    st
}

/// Largest char boundary of `s` at or below `i`.
pub(crate) fn floor_char(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// CR, LF and CR LF as CR LF (HTML "convert to a list of name-value pairs").
fn normalize_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            c => out.push(c),
        }
    }
    out
}

/// A submission the page asks the host to perform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Submission {
    pub url: String,
    pub method: NavMethod,
    pub body: Option<Vec<u8>>,
    pub disposition: Disposition,
}

impl Page {
    /// Make sure the controls are scanned.
    pub(crate) fn ensure_controls(&mut self) {
        if !self.interact.forms.scanned {
            self.interact.forms = scan(&self.doc);
        }
    }

    /// The current value of control `node` (text-like controls, textarea; the selected
    /// option's value for a single select), or `None` if `node` is not a control.
    pub fn control_value(&mut self, node: NodeId) -> Option<String> {
        self.ensure_controls();
        let c = self.interact.forms.get(node)?;
        Some(match c.kind {
            Kind::Select { .. } => c
                .options
                .iter()
                .find(|o| o.1)
                .and_then(|o| self.doc.get(o.0))
                .map(option_value)
                .unwrap_or_default(),
            _ => c.edit.value().to_owned(),
        })
    }

    /// Whether checkbox or radio `node` is checked (`None` if it is not one).
    pub fn control_checked(&mut self, node: NodeId) -> Option<bool> {
        self.ensure_controls();
        let c = self.interact.forms.get(node)?;
        matches!(c.kind, Kind::Checkbox | Kind::Radio).then_some(c.checked)
    }

    /// Every checkbox and radio with its checkedness and whether it is a radio.
    pub fn checkable_controls(&mut self) -> Vec<(NodeId, bool, bool)> {
        self.ensure_controls();
        self.interact
            .forms
            .controls
            .iter()
            .filter_map(|c| match c.kind {
                Kind::Checkbox => Some((c.node, c.checked, false)),
                Kind::Radio => Some((c.node, c.checked, true)),
                _ => None,
            })
            .collect()
    }

    /// Whether control `node` is a `<select>`.
    pub fn is_select(&mut self, node: NodeId) -> bool {
        self.ensure_controls();
        self.interact
            .forms
            .get(node)
            .is_some_and(|c| matches!(c.kind, Kind::Select { .. }))
    }

    /// The focused element (`resincore_dom::NodeId`), if any.
    pub fn focused(&self) -> Option<NodeId> {
        self.interact.focus
    }

    /// Write a textarea's value into its text child and lay the page out again.
    pub(crate) fn sync_textarea(&mut self, node: NodeId) {
        let Some(c) = self.interact.forms.get(node) else {
            return;
        };
        if c.kind != Kind::Textarea {
            return;
        }
        let value = c.edit.value().to_owned();
        let child = self
            .doc
            .get(node)
            .and_then(|n| n.children().find(|c| c.kind() == NodeKind::Text))
            .map(|c| c.id());
        let ok = match child {
            Some(t) => self.doc.set_text(t, &value).is_ok(),
            None => match self.doc.create_text(&value) {
                Ok(t) => self.doc.append_child(node, t).is_ok(),
                Err(_) => false,
            },
        };
        if ok {
            self.restyle();
        }
    }

    /// Toggle a checkbox / check a radio (unchecking the rest of its group).
    pub(crate) fn activate_check(&mut self, node: NodeId) -> bool {
        self.ensure_controls();
        if is_disabled_node(&self.doc, node) {
            return false;
        }
        let Some(c) = self.interact.forms.get(node) else {
            return false;
        };
        match c.kind {
            Kind::Checkbox => {
                if let Some(c) = self.interact.forms.get_mut(node) {
                    c.checked = !c.checked;
                    c.dirty = true;
                }
            }
            Kind::Radio => {
                let name = self
                    .doc
                    .get(node)
                    .and_then(|n| n.attr(atoms::NAME))
                    .unwrap_or("");
                let owner = form_owner(&self.doc, node);
                let group: Vec<NodeId> = if name.is_empty() {
                    vec![node]
                } else {
                    self.interact
                        .forms
                        .controls
                        .iter()
                        .filter(|o| o.kind == Kind::Radio)
                        .filter(|o| {
                            self.doc.get(o.node).and_then(|n| n.attr(atoms::NAME)) == Some(name)
                                && form_owner(&self.doc, o.node) == owner
                        })
                        .map(|o| o.node)
                        .collect()
                };
                for g in group {
                    if let Some(o) = self.interact.forms.get_mut(g) {
                        o.checked = g == node;
                        o.dirty = true;
                    }
                }
            }
            _ => return false,
        }
        self.update_css_state(resincore_css::dynamic::CHECKED);
        true
    }

    /// Select option `index` of single select `node` (keyboard).
    pub(crate) fn select_option(&mut self, node: NodeId, index: usize) -> bool {
        let Some(c) = self.interact.forms.get_mut(node) else {
            return false;
        };
        if index >= c.options.len() {
            return false;
        }
        for (i, o) in c.options.iter_mut().enumerate() {
            o.1 = i == index;
        }
        c.dirty = true;
        self.update_css_state(resincore_css::dynamic::CHECKED);
        true
    }

    /// The DOM changed under script: scan the controls again, keeping the state of the ones
    /// that are still there (and of the same kind).
    pub(crate) fn rescan_controls(&mut self) {
        if !self.interact.forms.scanned {
            return;
        }
        let old = std::mem::take(&mut self.interact.forms);
        let mut new = scan(&self.doc);
        for c in new.controls.iter_mut() {
            if let Some(o) = old.get(c.node).filter(|o| o.kind == c.kind && o.dirty) {
                *c = o.clone();
            }
        }
        new.focus_visible = old.focus_visible;
        new.last_cut = old.last_cut;
        self.interact.forms = new;
    }

    /// Script set the state of control `node` (`None`: back to its default). Returns whether
    /// anything changed.
    pub fn apply_script_control(
        &mut self,
        node: NodeId,
        value: Option<&str>,
        checked: Option<bool>,
    ) -> bool {
        self.ensure_controls();
        let Some(c) = self.interact.forms.get(node) else {
            return false;
        };
        let kind = c.kind;
        if value.is_none() && checked.is_none() {
            let Some(c) = self.interact.forms.get_mut(node) else {
                return false;
            };
            let dv = c.default_value.clone();
            c.edit.set_value(&dv);
            c.checked = c.default_checked;
            for (o, d) in c.options.iter_mut().zip(c.default_options.iter()) {
                o.1 = *d;
            }
            c.dirty = false;
            self.sync_textarea(node);
            self.update_css_state(resincore_css::dynamic::CHECKED);
            return true;
        }
        if let Some(v) = value {
            match kind {
                Kind::Select { .. } => {
                    let doc = &self.doc;
                    let index = c
                        .options
                        .iter()
                        .position(|o| doc.get(o.0).is_some_and(|n| option_value(n) == v));
                    match index {
                        Some(i) => {
                            self.select_option(node, i);
                        }
                        None => {
                            if let Some(c) = self.interact.forms.get_mut(node) {
                                for o in c.options.iter_mut() {
                                    o.1 = false;
                                }
                                c.dirty = true;
                            }
                        }
                    }
                }
                _ => {
                    let mut v = v.to_owned();
                    if v.len() > MAX_VALUE {
                        v.truncate(floor_char(&v, MAX_VALUE));
                    }
                    if let Some(c) = self.interact.forms.get_mut(node) {
                        if c.edit.value() != v {
                            c.edit.set_value(&v);
                            c.dirty = true;
                        }
                    }
                    self.sync_textarea(node);
                }
            }
        }
        if let Some(on) = checked {
            if let Some(c) = self.interact.forms.get_mut(node) {
                if matches!(c.kind, Kind::Checkbox | Kind::Radio) && c.checked != on {
                    c.checked = on;
                    c.dirty = true;
                }
            }
            self.update_css_state(resincore_css::dynamic::CHECKED);
        }
        true
    }

    /// Run the activation behaviour script asked for (`click()` on a link or a submit or
    /// reset button, `form.submit()`).
    pub fn activate_from_script(&mut self, node: NodeId) -> Vec<PageOutput> {
        self.ensure_controls();
        let Some(n) = self.doc.get(node) else {
            return Vec::new();
        };
        if (n.is_html(atoms::A) || n.is_html(atoms::AREA)) && n.attr(atoms::HREF).is_some() {
            let href = n.attr(atoms::HREF).unwrap_or("").to_owned();
            return match self.resolve_url(&href) {
                Some(url) => vec![self.link_navigation(node, url, false)],
                None => Vec::new(),
            };
        }
        if n.is_html(atoms::FORM) {
            return self.submit_form(node, None);
        }
        self.activate(node)
    }

    /// Script moved the focus (`focus()`, `blur()`).
    pub fn focus_from_script(&mut self, node: Option<NodeId>) -> Vec<PageOutput> {
        self.set_focus(node, false)
    }

    /// Restore every control of form `form` to its default (reset button).
    pub(crate) fn reset_form(&mut self, form: NodeId) {
        let nodes: Vec<NodeId> = self
            .interact
            .forms
            .controls
            .iter()
            .map(|c| c.node)
            .filter(|&n| form_owner(&self.doc, n) == Some(form))
            .collect();
        let mut textareas = Vec::new();
        for n in nodes {
            if let Some(c) = self.interact.forms.get_mut(n) {
                let dv = c.default_value.clone();
                c.edit.set_value(&dv);
                c.checked = c.default_checked;
                for (o, d) in c.options.iter_mut().zip(c.default_options.iter()) {
                    o.1 = *d;
                }
                c.dirty = false;
                if c.kind == Kind::Textarea {
                    textareas.push(n);
                }
            }
        }
        for t in textareas {
            self.sync_textarea(t);
        }
        self.update_css_state(resincore_css::dynamic::CHECKED);
    }

    /// The entry list of `form` with `submitter` (HTML "constructing the entry list").
    fn entry_list(
        &self,
        form: NodeId,
        submitter: Option<NodeId>,
        charset: &str,
    ) -> Vec<(String, String)> {
        let doc = &self.doc;
        let mut out = Vec::new();
        for c in &self.interact.forms.controls {
            if form_owner(doc, c.node) != Some(form) {
                continue;
            }
            let Some(n) = doc.get(c.node) else {
                continue;
            };
            if super::ancestors(doc, c.node).any(|a| a.is_html(atoms::DATALIST))
                || is_disabled_node(doc, c.node)
            {
                continue;
            }
            let is_button = matches!(c.kind, Kind::Submit | Kind::Reset | Kind::Button);
            if is_button && Some(c.node) != submitter {
                continue;
            }
            if matches!(c.kind, Kind::Checkbox | Kind::Radio) && !c.checked {
                continue;
            }
            if c.kind == Kind::Unsupported {
                continue;
            }
            let Some(name) = n.attr(atoms::NAME).filter(|s| !s.is_empty()) else {
                continue;
            };
            match c.kind {
                Kind::Select { .. } => {
                    for &(o, sel) in &c.options {
                        let Some(on) = doc.get(o) else {
                            continue;
                        };
                        if sel && !is_disabled_node(doc, o) {
                            out.push((name.to_owned(), option_value(on)));
                        }
                    }
                }
                Kind::Checkbox | Kind::Radio => {
                    out.push((name.to_owned(), c.default_value.clone()));
                }
                Kind::Hidden if name.eq_ignore_ascii_case("_charset_") => {
                    out.push((name.to_owned(), charset.to_owned()));
                }
                Kind::Hidden | Kind::Submit | Kind::Reset | Kind::Button => {
                    out.push((name.to_owned(), c.default_value.clone()));
                }
                _ => out.push((name.to_owned(), c.edit.value().to_owned())),
            }
        }
        out
    }

    /// Build the submission of `form` by `submitter` (HTML "form submission algorithm",
    /// urlencoded only). `None` when nothing should navigate.
    pub(crate) fn build_submission(
        &self,
        form: NodeId,
        submitter: Option<NodeId>,
    ) -> Option<Submission> {
        let doc = &self.doc;
        let f = doc.get(form)?;
        let sub = submitter.and_then(|s| doc.get(s));
        let attr =
            |name: resincore_common::Atom, sub_name: resincore_common::Atom| -> Option<&str> {
                sub.and_then(|s| s.attr(sub_name)).or_else(|| f.attr(name))
            };
        let method = match attr(atoms::METHOD, atoms::FORMMETHOD)
            .map(|m| m.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("post") => NavMethod::PostUrlEncoded,
            Some("dialog") => return None,
            _ => NavMethod::Get,
        };
        let action = attr(atoms::ACTION, atoms::FORMACTION).unwrap_or("");
        let action_url = if action.trim().is_empty() {
            self.interact.url.clone()?
        } else {
            match self.base_url() {
                Some(b) => b.join(action.trim()).ok()?,
                None => resincore_url::Url::parse(action.trim()).ok()?,
            }
        };
        let target = attr(atoms::TARGET, atoms::FORMTARGET).unwrap_or("");
        let disposition = if target.trim().eq_ignore_ascii_case("_blank") {
            Disposition::NewTab
        } else {
            Disposition::CurrentTab
        };
        // Encoding: the first accept-charset label that names an encoding, else the
        // document's; then its output encoding.
        let encoding = f
            .attr(atoms::ACCEPT_CHARSET)
            .and_then(|a| {
                a.split(|c: char| c.is_ascii_whitespace())
                    .filter(|l| !l.is_empty())
                    .find_map(|l| resincore_encoding::Encoding::for_label(l.as_bytes()))
            })
            .unwrap_or_else(|| self.document_encoding())
            .output_encoding();
        let entries = self.entry_list(form, submitter, encoding.name());
        let normalized: Vec<(String, String)> = entries
            .iter()
            .map(|(n, v)| (normalize_newlines(n), normalize_newlines(v)))
            .collect();
        let query = resincore_encoding::urlencoded_serialize(
            normalized.iter().map(|(n, v)| (n.as_str(), v.as_str())),
            encoding,
        );
        let scheme = action_url.scheme().to_owned();
        match (method, scheme.as_str()) {
            (NavMethod::Get, "http" | "https" | "file" | "ftp") => {
                // Mutate the action URL: replace its query, keep its fragment.
                let base = action_url.as_str_without_fragment();
                let base = base.split_once('?').map_or(base, |(b, _)| b);
                let mut url = format!("{base}?{query}");
                if let Some(frag) = action_url.fragment() {
                    url.push('#');
                    url.push_str(frag);
                }
                let url = resincore_url::Url::parse(&url).ok()?;
                let url = url.as_str().to_owned();
                (url.len() <= MAX_URL).then_some(Submission {
                    url,
                    method,
                    body: None,
                    disposition,
                })
            }
            (NavMethod::PostUrlEncoded, "http" | "https") => {
                let url = action_url.as_str().to_owned();
                let body = query.into_bytes();
                (url.len() <= MAX_URL && body.len() <= MAX_FORM_BODY).then_some(Submission {
                    url,
                    method,
                    body: Some(body),
                    disposition,
                })
            }
            _ => None,
        }
    }

    /// The user submits `form` (with `submitter`): the navigation, or on a page with script a
    /// [`PageOutput::Submit`] for the host to fire `submit` first.
    pub(crate) fn submit(&mut self, form: NodeId, submitter: Option<NodeId>) -> Vec<PageOutput> {
        if self.interact.scripted_submit {
            return vec![PageOutput::Submit { form, submitter }];
        }
        self.submit_form(form, submitter)
    }

    /// Hand user submissions to the host as [`PageOutput::Submit`] (it fires `submit`).
    pub fn set_scripted_submit(&mut self, on: bool) {
        self.interact.scripted_submit = on;
    }

    /// Submit `form` (with `submitter`) and return the navigation, if any; no event fires.
    pub fn submit_form(&mut self, form: NodeId, submitter: Option<NodeId>) -> Vec<PageOutput> {
        self.ensure_controls();
        match self.build_submission(form, submitter) {
            Some(s) => vec![PageOutput::Navigate {
                url: s.url,
                method: s.method,
                body: s.body,
                disposition: s.disposition,
                user_gesture: true,
            }],
            None => Vec::new(),
        }
    }

    /// Implicit submission from a text field of `form` (Enter): through the default button,
    /// or directly when the form has at most one field that blocks implicit submission.
    pub(crate) fn implicit_submit(&mut self, form: NodeId) -> Vec<PageOutput> {
        self.ensure_controls();
        let doc = &self.doc;
        let mine: Vec<&Control> = self
            .interact
            .forms
            .controls
            .iter()
            .filter(|c| form_owner(doc, c.node) == Some(form))
            .collect();
        if let Some(b) = mine.iter().find(|c| c.kind == Kind::Submit) {
            if is_disabled_node(doc, b.node) {
                return Vec::new();
            }
            let b = b.node;
            return self.submit(form, Some(b));
        }
        let blocking = mine.iter().filter(|c| c.kind.blocks_implicit()).count();
        if blocking > 1 {
            return Vec::new();
        }
        self.submit(form, None)
    }

    /// Encoded form state for the session journal; never contains password fields (or
    /// hidden fields and buttons, which the markup restores by itself). At most
    /// [`MAX_FORM_STATE`] bytes.
    pub fn form_state(&self) -> Vec<u8> {
        let st = &self.interact.forms;
        let mut out = b"PFS1".to_vec();
        let mut entries = Vec::new();
        let mut count = 0u32;
        for (i, c) in st.controls.iter().enumerate() {
            let mut e = Vec::new();
            match c.kind {
                Kind::Text | Kind::Number | Kind::Textarea => {
                    let v = c.edit.value().as_bytes();
                    e.extend_from_slice(&(v.len() as u32).to_le_bytes());
                    e.extend_from_slice(v);
                }
                Kind::Checkbox | Kind::Radio => e.push(u8::from(c.checked)),
                Kind::Select { .. } => {
                    e.extend_from_slice(&(c.options.len() as u32).to_le_bytes());
                    e.extend(c.options.iter().map(|o| u8::from(o.1)));
                }
                // Password, hidden, buttons, unsupported: never saved.
                _ => continue,
            }
            let mut rec = Vec::with_capacity(e.len() + 5);
            rec.extend_from_slice(&(i as u32).to_le_bytes());
            rec.push(c.kind.tag());
            rec.extend_from_slice(&e);
            if out.len() + 4 + entries.len() + rec.len() > MAX_FORM_STATE {
                break;
            }
            entries.extend_from_slice(&rec);
            count += 1;
        }
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&entries);
        out
    }

    /// Restore form state saved by [`Page::form_state`]. Unknown or malformed data is ignored
    /// (from the first bad record on).
    pub fn restore_form_state(&mut self, data: &[u8]) {
        self.ensure_controls();
        if data.len() > MAX_FORM_STATE || data.get(..4) != Some(b"PFS1") {
            return;
        }
        let mut r = Reader { b: data, at: 4 };
        let Some(count) = r.u32() else {
            return;
        };
        let mut textareas = Vec::new();
        for _ in 0..count.min(MAX_CONTROLS as u32) {
            let (Some(i), Some(tag)) = (r.u32(), r.u8()) else {
                break;
            };
            let Some(c) = self.interact.forms.controls.get_mut(i as usize) else {
                break;
            };
            if c.kind.tag() != tag {
                break;
            }
            match c.kind {
                Kind::Text | Kind::Number | Kind::Textarea => {
                    let Some(len) = r.u32() else { break };
                    let Some(bytes) = r.take(len as usize) else {
                        break;
                    };
                    let Ok(s) = std::str::from_utf8(bytes) else {
                        break;
                    };
                    if s.len() > MAX_VALUE {
                        break;
                    }
                    let v = if c.kind == Kind::Textarea {
                        s.to_owned()
                    } else {
                        strip_newlines(s)
                    };
                    c.edit.set_value(&v);
                    c.dirty = true;
                    if c.kind == Kind::Textarea {
                        textareas.push(c.node);
                    }
                }
                Kind::Checkbox | Kind::Radio => {
                    let Some(b) = r.u8() else { break };
                    c.checked = b != 0;
                    c.dirty = true;
                }
                Kind::Select { multiple } => {
                    let Some(n) = r.u32() else { break };
                    if n as usize != c.options.len() {
                        break;
                    }
                    let Some(flags) = r.take(n as usize) else {
                        break;
                    };
                    let mut seen = false;
                    for (o, &f) in c.options.iter_mut().zip(flags) {
                        o.1 = f != 0 && (multiple || !seen);
                        seen |= o.1;
                    }
                    c.dirty = true;
                }
                _ => break,
            }
        }
        for t in textareas {
            self.sync_textarea(t);
        }
        self.update_css_state(resincore_css::dynamic::CHECKED);
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }
    fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([
            *b.first()?,
            *b.get(1)?,
            *b.get(2)?,
            *b.get(3)?,
        ]))
    }
}

/// Intrinsic sizes of form controls for layout's `ReplacedSource` (design §6.3; WP-L1 wires
/// it into layout). Sizes follow common UA defaults scaled by the control's font size:
/// text fields `size` (20) average characters wide, checkboxes and radios 13 px, buttons
/// their label, textareas `cols` × `rows`, selects their widest option.
pub struct ControlSource<'a> {
    doc: &'a Document,
    styles: &'a Styles,
}

impl<'a> ControlSource<'a> {
    /// A source over a document and its computed styles.
    pub fn new(doc: &'a Document, styles: &'a Styles) -> Self {
        ControlSource { doc, styles }
    }
}

/// Parse a positive integer attribute.
fn int_attr(n: NodeRef<'_>, name: resincore_common::Atom, default: i64, max: i64) -> i64 {
    n.attr(name)
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(default)
        .min(max)
}

impl ReplacedSource for ControlSource<'_> {
    fn replaced(&self, node: NodeId) -> Option<ReplacedContent> {
        let n = self.doc.get(node)?;
        let kind = kind_of(n)?;
        let font = i64::from(
            self.styles
                .get(node)
                .map_or(16 * PX, |s| s.font_size)
                .max(PX),
        );
        // Average character width ≈ 0.5 em, line ≈ 1.25 em.
        let ch = font / 2;
        let line = font * 5 / 4;
        let label_w = |s: &str| -> i64 { s.chars().count().min(1000) as i64 * ch };
        let (w, h) = match kind {
            Kind::Checkbox | Kind::Radio => (13 * i64::from(PX), 13 * i64::from(PX)),
            Kind::Hidden => (0, 0),
            Kind::Text | Kind::Password | Kind::Number | Kind::Unsupported => {
                (int_attr(n, atoms::SIZE, 20, 1000) * ch, line)
            }
            Kind::Textarea => (
                int_attr(n, atoms::COLS, 20, 1000) * ch,
                int_attr(n, atoms::ROWS, 2, 1000) * line,
            ),
            Kind::Submit | Kind::Reset | Kind::Button => {
                let label = if n.is_html(atoms::BUTTON) {
                    option_label(n)
                } else {
                    n.attr(atoms::VALUE)
                        .map(str::to_owned)
                        .unwrap_or_else(|| default_label(kind).to_owned())
                };
                (label_w(&label) + 12 * i64::from(PX), line)
            }
            Kind::Select { multiple } => {
                let widest = n
                    .descendants()
                    .filter(|d| d.is_html(atoms::OPTION))
                    .take(10_000)
                    .map(|o| label_w(&option_label(o)))
                    .max()
                    .unwrap_or(0);
                let rows = if multiple {
                    int_attr(n, atoms::SIZE, 4, 1000)
                } else {
                    1
                };
                (widest + 20 * i64::from(PX), rows * line)
            }
        };
        let c = |v: i64| v.clamp(0, i64::from(resincore_layout::MAX_COORD)) as i32;
        Some(ReplacedContent {
            intrinsic: Some((c(w), c(h))),
            ratio: None,
        })
    }
}

/// Label of a button without a value.
pub(crate) fn default_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Submit => "Submit",
        Kind::Reset => "Reset",
        _ => "",
    }
}
