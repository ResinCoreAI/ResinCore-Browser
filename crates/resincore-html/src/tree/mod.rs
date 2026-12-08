//! Tree construction (HTML Standard §13.2.6): the [`TreeBuilder`] is the tokenizer's
//! [`TokenSink`] and builds a [`Document`] through the DOM's public mutation API.
//!
//! Layout:
//! - this module: the builder's state, token conversion, the dispatcher (§13.2.6 "tree
//!   construction dispatcher"), insertion helpers, the stack of open elements and its scopes;
//! - [`formatting`]: the list of active formatting elements and the adoption agency algorithm;
//! - [`body`]: the "in body" insertion mode;
//! - [`modes`]: every other insertion mode and the rules for foreign content.
//!
//! Bounds (phase-1 design §8.3, §8.5): the stack of open elements never holds more than
//! `max_depth` entries (a deeper element is inserted as a sibling at the limit); every loop
//! that the standard writes as "until …" walks the stack or the formatting list, whose lengths
//! bound it; the reprocessing loop of the dispatcher has an explicit budget. A DOM limit
//! (`LimitExceeded`) stops the builder: later tokens are ignored and the output is marked
//! truncated.

mod body;
mod formatting;
mod meta;
mod modes;
mod quirks;
mod tags;

use std::rc::Rc;

use resincore_common::Atom;
use resincore_common::atoms as a;
use resincore_dom::{Document, DomError, Namespace, NodeId, NodeKind, QuirksMode};
use resincore_encoding::Encoding;

use crate::ParseError;
use crate::tokenizer::{Doctype, SinkResult, SourcePos, State, Tag, Token, TokenSink};

use formatting::Entry;
use tags::{Scope, has_implied_end_tag, has_implied_end_tag_thorough, is_scope_boundary};

/// Insertion modes (§13.2.4.1). The reference revision of the standard has no "in select" or
/// "in select in table" modes: `select` content is parsed by "in body".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

/// A start or end tag as the tree builder sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TagTok<'a> {
    /// The name as an atom. Start tags are interned; end tags are only looked up, and a name
    /// that no element can have is [`Atom::EMPTY`] (which matches no element).
    pub name: Atom,
    /// The lowercase name as the tokenizer gave it.
    pub raw: &'a str,
    /// The self-closing flag.
    pub self_closing: bool,
    /// The attributes; `None` for tokens the builder synthesizes ("a start tag token whose tag
    /// name is …, with no attributes").
    pub tag: Option<Tag<'a>>,
}

impl<'a> TagTok<'a> {
    /// A synthesized tag token without attributes.
    pub fn synth(name: Atom, raw: &'a str) -> Self {
        TagTok {
            name,
            raw,
            self_closing: false,
            tag: None,
        }
    }

    /// The value of attribute `name` (lowercase).
    pub fn attr(&self, name: &str) -> Option<&'a str> {
        self.tag.as_ref().and_then(|t| t.attr(name))
    }
}

/// A token as the tree builder sees it. A U+0000 character token is `Chars("\0")` (the
/// tokenizer never puts U+0000 inside a character run).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Tok<'a> {
    Doctype(Doctype<'a>),
    Start(TagTok<'a>),
    End(TagTok<'a>),
    Comment(&'a str),
    Chars(&'a str),
    Eof,
}

/// What a mode handler wants next: nothing, or "reprocess the token" in the (possibly new)
/// current insertion mode.
pub(crate) enum Step<'a> {
    Done,
    Again(Tok<'a>),
}

/// An entry of the stack of open elements. The name and namespace are kept here so scope
/// checks never read the DOM.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Open {
    pub node: NodeId,
    pub name: Atom,
    pub ns: Namespace,
    /// HTML integration point (SVG `foreignObject`/`desc`/`title`, or a MathML
    /// `annotation-xml` whose start tag had `encoding` = `text/html` or
    /// `application/xhtml+xml`).
    pub html_ip: bool,
}

impl Open {
    /// An HTML element named `name`?
    pub fn is(&self, name: Atom) -> bool {
        self.ns == Namespace::Html && self.name == name
    }

    /// An HTML element whose name is one of `names`?
    pub fn is_one_of(&self, names: &[Atom]) -> bool {
        self.ns == Namespace::Html && names.contains(&self.name)
    }

    /// A MathML text integration point?
    pub fn is_mathml_text_ip(&self) -> bool {
        self.ns == Namespace::MathMl && tags::is_mathml_text_ip(self.name)
    }
}

/// An insertion location: inside `parent`, before `before` (or at the end).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Loc {
    pub parent: NodeId,
    pub before: Option<NodeId>,
}

/// Where the attributes of a new element come from.
#[derive(Clone)]
pub(crate) enum AttrSrc<'a> {
    None,
    Token(Tag<'a>),
    /// A copy kept by the list of active formatting elements (HTML namespace, no namespaced
    /// attributes).
    Saved(Rc<[(Atom, Box<str>)]>),
}

/// State kept for `selectedcontent` (customizable `select`): which `selectedcontent` mirrors
/// the selected `option` of a `select`.
#[derive(Clone, Copy, Debug)]
struct SelectInfo {
    select: NodeId,
    selectedcontent: NodeId,
    first_option: Option<NodeId>,
    has_selected: bool,
}

/// At most this many `select` elements are tracked for `selectedcontent`.
const MAX_SELECT_INFOS: usize = 256;

/// Options of a [`TreeBuilder`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct BuilderOptions {
    pub scripting: bool,
    pub max_depth: u32,
    pub collect_errors: bool,
    pub max_errors: u32,
}

/// The fragment parsing context (§13.2.9 "parsing HTML fragments").
#[derive(Clone, Copy, Debug)]
pub(crate) struct FragmentSetup<'s> {
    pub namespace: Namespace,
    pub local_name: &'s str,
    pub quirks_mode: QuirksMode,
}

/// The tree builder.
pub(crate) struct TreeBuilder {
    pub(crate) doc: Document,
    mode: Mode,
    original_mode: Mode,
    template_modes: Vec<Mode>,
    stack: Vec<Open>,
    afe: Vec<Entry>,
    head: Option<NodeId>,
    form: Option<NodeId>,
    frameset_ok: bool,
    foster: bool,
    scripting: bool,
    ignore_lf: bool,
    pending_text: String,
    /// The fragment context element (detached, destroyed at the end).
    context: Option<Open>,
    /// Tokenizer state change requested by the token being processed.
    switch_to: Option<State>,
    /// A limit was hit: every later token is ignored.
    pub(crate) stopped: bool,
    /// "Stop parsing" ran (end of input).
    done: bool,
    pub(crate) truncated: bool,
    max_depth: usize,
    pub(crate) error_count: u32,
    pub(crate) errors: Vec<(ParseError, SourcePos)>,
    collect_errors: bool,
    max_errors: usize,
    /// Report the first `<meta>` that declares an encoding (set by `parse_bytes` while the
    /// confidence is tentative).
    pub(crate) watch_meta: bool,
    pub(crate) meta_encoding: Option<&'static Encoding>,
    selects: Vec<SelectInfo>,
    /// The `<script>` whose end tag was just processed (taken by `DocumentParser`).
    pub(crate) pending_script: Option<NodeId>,
}

impl TreeBuilder {
    /// A builder for a whole document.
    pub(crate) fn new(doc: Document, opts: BuilderOptions) -> Self {
        TreeBuilder {
            doc,
            mode: Mode::Initial,
            original_mode: Mode::Initial,
            template_modes: Vec::new(),
            stack: Vec::new(),
            afe: Vec::new(),
            head: None,
            form: None,
            frameset_ok: true,
            foster: false,
            scripting: opts.scripting,
            ignore_lf: false,
            pending_text: String::new(),
            context: None,
            switch_to: None,
            stopped: false,
            done: false,
            truncated: false,
            // A handful of entries is needed for the document structure itself.
            max_depth: (opts.max_depth as usize).max(8),
            error_count: 0,
            errors: Vec::new(),
            collect_errors: opts.collect_errors,
            max_errors: opts.max_errors as usize,
            watch_meta: false,
            meta_encoding: None,
            selects: Vec::new(),
            pending_script: None,
        }
    }

    /// Set up the fragment case (§13.2.9 steps 1–12, except feeding the input). Returns the
    /// tokenizer state to start in.
    pub(crate) fn setup_fragment(&mut self, ctx: &FragmentSetup<'_>) -> State {
        self.doc.set_quirks_mode(ctx.quirks_mode);
        let name = match self.doc.intern(ctx.local_name) {
            Ok(n) => n,
            Err(_) => {
                self.limit_hit();
                return State::Data;
            }
        };
        let r = self.doc.create_element(ctx.namespace, name);
        let Some(context) = self.check(r) else {
            return State::Data;
        };
        let ctx_open = Open {
            node: context,
            name,
            ns: ctx.namespace,
            html_ip: ctx.namespace == Namespace::Svg
                && matches!(name, a::FOREIGN_OBJECT | a::DESC | a::TITLE),
        };
        self.context = Some(ctx_open);
        let state = if ctx.namespace == Namespace::Html {
            match name {
                a::TITLE | a::TEXTAREA => State::Rcdata,
                a::STYLE | a::XMP | a::IFRAME | a::NOEMBED | a::NOFRAMES => State::Rawtext,
                a::SCRIPT => State::ScriptData,
                a::NOSCRIPT if self.scripting => State::Rawtext,
                a::PLAINTEXT => State::Plaintext,
                _ => State::Data,
            }
        } else {
            State::Data
        };
        let r = self.doc.create_element(Namespace::Html, a::HTML);
        let Some(root) = self.check(r) else {
            return state;
        };
        let doc_root = self.doc.root();
        let r = self.doc.append_child(doc_root, root);
        self.check(r);
        self.stack.push(Open {
            node: root,
            name: a::HTML,
            ns: Namespace::Html,
            html_ip: false,
        });
        if ctx_open.is(a::TEMPLATE) {
            self.template_modes.push(Mode::InTemplate);
        }
        self.reset_insertion_mode();
        if ctx_open.is(a::FORM) {
            self.form = Some(context);
        }
        state
    }

    /// The document after the end of input (the fragment context element is destroyed).
    pub(crate) fn into_document(mut self) -> Document {
        if let Some(c) = self.context.take() {
            let _ = self.doc.destroy(c.node);
        }
        self.doc
    }

    // ------------------------------------------------------------ errors and limits

    /// A tree construction parse error (counted; the standard gives them no codes).
    fn err(&mut self) {
        self.error_count = self.error_count.saturating_add(1);
    }

    fn limit_hit(&mut self) {
        self.stopped = true;
        self.truncated = true;
    }

    /// Unwrap a DOM result: a limit stops the builder; any other refusal is ignored (the DOM
    /// refuses atomically, so the tree stays valid).
    fn check<T>(&mut self, r: Result<T, DomError>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(DomError::LimitExceeded) => {
                self.limit_hit();
                None
            }
            Err(_) => None,
        }
    }

    // ------------------------------------------------------------ dispatcher

    /// The adjusted current node (§13.2.4.3).
    fn adjusted_current(&self) -> Option<Open> {
        match self.context {
            Some(c) if self.stack.len() == 1 => Some(c),
            _ => self.stack.last().copied(),
        }
    }

    fn current(&self) -> Option<Open> {
        self.stack.last().copied()
    }

    fn current_is(&self, name: Atom) -> bool {
        self.stack.last().is_some_and(|o| o.is(name))
    }

    /// The tree construction dispatcher: HTML rules or the rules for foreign content?
    fn html_rules_apply(&self, tok: &Tok<'_>) -> bool {
        let Some(acn) = self.adjusted_current() else {
            return true;
        };
        if acn.ns == Namespace::Html {
            return true;
        }
        match tok {
            Tok::Eof => true,
            Tok::Start(t) => {
                (acn.is_mathml_text_ip() && t.name != a::MGLYPH && t.name != a::MALIGNMARK)
                    || (acn.ns == Namespace::MathMl
                        && acn.name == a::ANNOTATION_XML
                        && t.name == a::SVG)
                    || acn.html_ip
            }
            Tok::Chars(_) => acn.is_mathml_text_ip() || acn.html_ip,
            _ => false,
        }
    }

    fn process(&mut self, mut tok: Tok<'_>) {
        // Every reprocessing either changes the insertion mode towards one that consumes the
        // token or pops an element; the budget is a safety net on top of that.
        let mut budget = 64 + 4 * self.stack.len();
        while !self.stopped && !self.done && budget > 0 {
            budget -= 1;
            let step = if self.html_rules_apply(&tok) {
                self.step_mode(self.mode, tok)
            } else {
                self.foreign(tok)
            };
            match step {
                Step::Done => return,
                Step::Again(t) => tok = t,
            }
        }
    }

    /// Process `tok` using the rules of insertion mode `mode`.
    fn step_mode<'a>(&mut self, mode: Mode, tok: Tok<'a>) -> Step<'a> {
        match mode {
            Mode::Initial => self.initial(tok),
            Mode::BeforeHtml => self.before_html(tok),
            Mode::BeforeHead => self.before_head(tok),
            Mode::InHead => self.in_head(tok),
            Mode::InHeadNoscript => self.in_head_noscript(tok),
            Mode::AfterHead => self.after_head(tok),
            Mode::InBody => self.in_body(tok),
            Mode::Text => self.text(tok),
            Mode::InTable => self.in_table(tok),
            Mode::InTableText => self.in_table_text(tok),
            Mode::InCaption => self.in_caption(tok),
            Mode::InColumnGroup => self.in_column_group(tok),
            Mode::InTableBody => self.in_table_body(tok),
            Mode::InRow => self.in_row(tok),
            Mode::InCell => self.in_cell(tok),
            Mode::InTemplate => self.in_template(tok),
            Mode::AfterBody => self.after_body(tok),
            Mode::InFrameset => self.in_frameset(tok),
            Mode::AfterFrameset => self.after_frameset(tok),
            Mode::AfterAfterBody => self.after_after_body(tok),
            Mode::AfterAfterFrameset => self.after_after_frameset(tok),
        }
    }

    /// "Stop parsing" (§13.2.7): pop every element off the stack.
    fn stop_parsing(&mut self) {
        while self.pop().is_some() {}
        self.done = true;
    }

    // ------------------------------------------------------------ insertion

    /// "The appropriate place for inserting a node" (§13.2.6.1), with foster parenting and
    /// template contents.
    fn appropriate_place(&self, override_target: Option<Open>) -> Option<Loc> {
        let target = match override_target {
            Some(t) => t,
            None => self.current()?,
        };
        let mut loc =
            if self.foster && target.is_one_of(&[a::TABLE, a::TBODY, a::TFOOT, a::THEAD, a::TR]) {
                let last_template = self.stack.iter().rposition(|o| o.is(a::TEMPLATE));
                let last_table = self.stack.iter().rposition(|o| o.is(a::TABLE));
                match (last_template, last_table) {
                    (Some(t), lt) if lt.is_none_or(|lt| t > lt) => Loc {
                        parent: self.stack.get(t)?.node,
                        before: None,
                    },
                    (_, None) => Loc {
                        parent: self.stack.first()?.node,
                        before: None,
                    },
                    (_, Some(lt)) => {
                        let table = self.stack.get(lt)?.node;
                        match self.doc.get(table).and_then(|n| n.parent()) {
                            Some(p) => Loc {
                                parent: p.id(),
                                before: Some(table),
                            },
                            None => Loc {
                                parent: self.stack.get(lt.checked_sub(1)?)?.node,
                                before: None,
                            },
                        }
                    }
                }
            } else {
                Loc {
                    parent: target.node,
                    before: None,
                }
            };
        if let Some(contents) = self.doc.get(loc.parent).and_then(|n| n.template_contents()) {
            loc = Loc {
                parent: contents.id(),
                before: None,
            };
        }
        Some(loc)
    }

    fn insert_at(&mut self, loc: Loc, node: NodeId) {
        let r = self.doc.insert_before(loc.parent, node, loc.before);
        self.check(r);
    }

    /// Insert characters at the appropriate place, merging with a preceding Text node.
    fn insert_chars(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let Some(loc) = self.appropriate_place(None) else {
            return;
        };
        if loc.parent == self.doc.root() {
            return;
        }
        let prev = match loc.before {
            Some(b) => self.doc.get(b).and_then(|n| n.prev_sibling()),
            None => self.doc.get(loc.parent).and_then(|n| n.last_child()),
        };
        if let Some(p) = prev {
            if p.kind() == NodeKind::Text {
                let id = p.id();
                let r = self.doc.append_text(id, s);
                self.check(r);
                return;
            }
        }
        let r = self.doc.create_text(s);
        if let Some(t) = self.check(r) {
            self.insert_at(loc, t);
        }
    }

    /// Insert a comment at `loc` (the appropriate place if `None`).
    fn insert_comment(&mut self, data: &str, loc: Option<Loc>) {
        let loc = match loc {
            Some(l) => Some(l),
            None => self.appropriate_place(None),
        };
        let Some(loc) = loc else {
            return;
        };
        let r = self.doc.create_comment(data);
        if let Some(c) = self.check(r) {
            self.insert_at(loc, c);
        }
    }

    /// Append a comment to the Document node.
    fn insert_comment_in_document(&mut self, data: &str) {
        let root = self.doc.root();
        self.insert_comment(
            data,
            Some(Loc {
                parent: root,
                before: None,
            }),
        );
    }

    /// "Create an element for the token" in `ns` (attributes adjusted for the namespace).
    fn create_element(&mut self, ns: Namespace, name: Atom, src: AttrSrc<'_>) -> Option<NodeId> {
        let r = self.doc.create_element(ns, name);
        let el = self.check(r)?;
        if ns == Namespace::Html && name == a::TEMPLATE {
            let r = self.doc.create_fragment();
            if let Some(f) = self.check(r) {
                let r = self.doc.set_template_contents(el, f);
                self.check(r);
            }
        }
        match src {
            AttrSrc::None => {}
            AttrSrc::Token(tag) => self.set_token_attrs(el, ns, &tag),
            AttrSrc::Saved(attrs) => {
                let list: Vec<(Namespace, Atom, &str)> = attrs
                    .iter()
                    .map(|(n, v)| (Namespace::None, *n, &**v))
                    .collect();
                self.set_attrs(el, &list);
            }
        }
        Some(el)
    }

    /// The token's attributes with the namespace adjustments of §13.2.6.3.
    fn set_token_attrs(&mut self, el: NodeId, ns: Namespace, tag: &Tag<'_>) {
        if tag.attr_count() == 0 {
            return;
        }
        let mut list: Vec<(Namespace, Atom, &str)> = Vec::with_capacity(tag.attr_count());
        for attr in tag.attrs() {
            let adjusted = match ns {
                Namespace::Svg => tags::adjust_svg_attr(attr.name)
                    .map(|n| (Namespace::None, n))
                    .or_else(|| tags::adjust_foreign_attr(attr.name)),
                Namespace::MathMl if attr.name == "definitionurl" => {
                    Some((Namespace::None, a::DEFINITION_URL))
                }
                Namespace::MathMl => tags::adjust_foreign_attr(attr.name),
                _ => None,
            };
            let (ans, aname) = match adjusted {
                Some(x) => x,
                None => match self.doc.intern(attr.name) {
                    Ok(n) => (Namespace::None, n),
                    Err(_) => {
                        self.limit_hit();
                        return;
                    }
                },
            };
            list.push((ans, aname, attr.value));
        }
        self.set_attrs(el, &list);
    }

    /// Set attributes that are known to be distinct. Attributes beyond the per-element limit
    /// are dropped (and the output marked truncated).
    fn set_attrs(&mut self, el: NodeId, list: &[(Namespace, Atom, &str)]) {
        if list.len() <= 16 {
            for &(ns, name, value) in list {
                match self.doc.set_attribute(el, ns, name, value) {
                    Ok(()) => {}
                    Err(DomError::LimitExceeded) => self.truncated = true,
                    Err(_) => {}
                }
            }
            return;
        }
        let max = usize::from(self.doc.limits().max_attrs_per_element);
        let existing = self.doc.get(el).map_or(0, |n| n.attrs().len());
        let room = max.saturating_sub(existing);
        let list = if list.len() > room {
            self.truncated = true;
            list.get(..room).unwrap_or(&[])
        } else {
            list
        };
        match self.doc.set_attributes(el, list) {
            Ok(()) => {}
            Err(DomError::LimitExceeded) => self.truncated = true,
            Err(_) => {}
        }
    }

    /// Add the token's attributes that `el` does not have yet (`<html>`/`<body>` in body).
    fn merge_attrs(&mut self, el: NodeId, t: &TagTok<'_>) {
        let Some(tag) = t.tag else {
            return;
        };
        if tag.attr_count() == 0 {
            return;
        }
        let existing: std::collections::HashSet<Atom> = match self.doc.get(el) {
            Some(n) => n
                .attrs()
                .filter(|x| x.ns == Namespace::None)
                .map(|x| x.name)
                .collect(),
            None => return,
        };
        let mut list: Vec<(Namespace, Atom, &str)> = Vec::new();
        for attr in tag.attrs() {
            let name = match self.doc.intern(attr.name) {
                Ok(n) => n,
                Err(_) => {
                    self.limit_hit();
                    return;
                }
            };
            if !existing.contains(&name) {
                list.push((Namespace::None, name, attr.value));
            }
        }
        self.set_attrs(el, &list);
    }

    /// Keep the stack within `max_depth`: at the limit the current node is popped first, so the
    /// new element becomes its sibling (phase-1 design §8.5).
    fn make_room(&mut self) {
        if self.stack.len() >= self.max_depth {
            self.truncated = true;
            self.pop();
        }
    }

    /// Insert an element at the appropriate place and push it onto the stack.
    fn insert_element(
        &mut self,
        ns: Namespace,
        name: Atom,
        src: AttrSrc<'_>,
        html_ip: bool,
    ) -> Option<NodeId> {
        self.make_room();
        let loc = self.appropriate_place(None)?;
        let el = self.create_element(ns, name, src)?;
        self.insert_at(loc, el);
        self.stack.push(Open {
            node: el,
            name,
            ns,
            html_ip,
        });
        if ns == Namespace::Html {
            if name == a::SELECTEDCONTENT {
                self.note_selectedcontent(el);
            } else if name == a::OPTION && !self.selects.is_empty() {
                self.note_option(el);
            }
        }
        Some(el)
    }

    /// "Insert an HTML element" for a tag token.
    fn insert_html(&mut self, t: &TagTok<'_>) -> Option<NodeId> {
        let src = match t.tag {
            Some(tag) => AttrSrc::Token(tag),
            None => AttrSrc::None,
        };
        self.insert_element(Namespace::Html, t.name, src, false)
    }

    /// "Insert an HTML element" for a synthesized start tag without attributes.
    fn insert_html_named(&mut self, name: Atom) -> Option<NodeId> {
        self.insert_element(Namespace::Html, name, AttrSrc::None, false)
    }

    /// Insert an HTML element that is immediately popped (void elements).
    fn insert_void(&mut self, t: &TagTok<'_>) -> Option<NodeId> {
        let loc = self.appropriate_place(None)?;
        let src = match t.tag {
            Some(tag) => AttrSrc::Token(tag),
            None => AttrSrc::None,
        };
        let el = self.create_element(Namespace::Html, t.name, src)?;
        self.insert_at(loc, el);
        Some(el)
    }

    /// "Insert a foreign element" in `ns`, with `name` already adjusted.
    fn insert_foreign(&mut self, t: &TagTok<'_>, ns: Namespace, name: Atom) -> Option<NodeId> {
        let html_ip = match ns {
            Namespace::Svg => matches!(name, a::FOREIGN_OBJECT | a::DESC | a::TITLE),
            Namespace::MathMl => {
                name == a::ANNOTATION_XML
                    && t.attr("encoding").is_some_and(|e| {
                        e.eq_ignore_ascii_case("text/html")
                            || e.eq_ignore_ascii_case("application/xhtml+xml")
                    })
            }
            _ => false,
        };
        let src = match t.tag {
            Some(tag) => AttrSrc::Token(tag),
            None => AttrSrc::None,
        };
        self.insert_element(ns, name, src, html_ip)
    }

    /// The generic raw text / RCDATA element parsing algorithm (§13.2.6.2).
    fn generic_text(&mut self, t: &TagTok<'_>, state: State) {
        self.insert_html(t);
        self.switch_to = Some(state);
        self.original_mode = self.mode;
        self.mode = Mode::Text;
    }

    // ------------------------------------------------------------ the stack of open elements

    /// Pop the current node (with the `option` → `selectedcontent` hook).
    fn pop(&mut self) -> Option<Open> {
        let o = self.stack.pop()?;
        if o.is(a::OPTION) && !self.selects.is_empty() {
            self.option_popped(o.node);
        }
        Some(o)
    }

    /// Pop until an element matching `pred` has been popped (or the stack is empty).
    fn pop_until(&mut self, pred: impl Fn(&Open) -> bool) {
        while let Some(o) = self.pop() {
            if pred(&o) {
                return;
            }
        }
    }

    /// Pop until an HTML element named `name` has been popped.
    fn pop_until_named(&mut self, name: Atom) {
        self.pop_until(|o| o.is(name));
    }

    /// Remove `node` from the stack wherever it is.
    fn remove_from_stack(&mut self, node: NodeId) {
        if let Some(i) = self.stack.iter().rposition(|o| o.node == node) {
            self.stack.remove(i);
        }
    }

    fn in_stack(&self, node: NodeId) -> bool {
        self.stack.iter().rev().any(|o| o.node == node)
    }

    fn template_on_stack(&self) -> bool {
        self.stack.iter().any(|o| o.is(a::TEMPLATE))
    }

    /// "Has an element in … scope" for an element matching `pred`.
    fn in_scope_by(&self, scope: Scope, pred: impl Fn(&Open) -> bool) -> bool {
        for o in self.stack.iter().rev() {
            if pred(o) {
                return true;
            }
            if is_scope_boundary(scope, o.ns, o.name) {
                return false;
            }
        }
        false
    }

    /// "Has a `name` element in … scope" (HTML namespace).
    fn in_scope(&self, name: Atom, scope: Scope) -> bool {
        self.in_scope_by(scope, |o| o.is(name))
    }

    /// "Has `node` in scope".
    fn node_in_scope(&self, node: NodeId) -> bool {
        self.in_scope_by(Scope::Default, |o| o.node == node)
    }

    /// "Generate implied end tags", except for HTML elements named `except`.
    fn generate_implied_end_tags(&mut self, except: Option<Atom>) {
        while let Some(o) = self.current() {
            if o.ns == Namespace::Html && has_implied_end_tag(o.name) && Some(o.name) != except {
                self.pop();
            } else {
                return;
            }
        }
    }

    /// "Generate all implied end tags thoroughly".
    fn generate_implied_end_tags_thoroughly(&mut self) {
        while let Some(o) = self.current() {
            if o.ns == Namespace::Html && has_implied_end_tag_thorough(o.name) {
                self.pop();
            } else {
                return;
            }
        }
    }

    /// "Close a p element".
    fn close_p(&mut self) {
        self.generate_implied_end_tags(Some(a::P));
        if !self.current_is(a::P) {
            self.err();
        }
        self.pop_until_named(a::P);
    }

    fn close_p_in_button_scope(&mut self) {
        if self.in_scope(a::P, Scope::Button) {
            self.close_p();
        }
    }

    /// Pop while the current node is not one of `names` (HTML) or `html`.
    fn clear_stack_back_to(&mut self, names: &[Atom]) {
        while let Some(o) = self.current() {
            if o.is(a::HTML) || o.is_one_of(names) {
                return;
            }
            self.pop();
        }
    }

    fn clear_to_table_context(&mut self) {
        self.clear_stack_back_to(&[a::TABLE, a::TEMPLATE]);
    }

    fn clear_to_table_body_context(&mut self) {
        self.clear_stack_back_to(&[a::TBODY, a::TFOOT, a::THEAD, a::TEMPLATE]);
    }

    fn clear_to_row_context(&mut self) {
        self.clear_stack_back_to(&[a::TR, a::TEMPLATE]);
    }

    /// "Reset the insertion mode appropriately" (§13.2.4.1).
    fn reset_insertion_mode(&mut self) {
        for i in (0..self.stack.len()).rev() {
            let last = i == 0;
            let node = match (last, self.context) {
                (true, Some(c)) => c,
                _ => match self.stack.get(i) {
                    Some(o) => *o,
                    None => continue,
                },
            };
            if node.ns == Namespace::Html {
                let mode = match node.name {
                    a::TD | a::TH if !last => Some(Mode::InCell),
                    a::TR => Some(Mode::InRow),
                    a::TBODY | a::THEAD | a::TFOOT => Some(Mode::InTableBody),
                    a::CAPTION => Some(Mode::InCaption),
                    a::COLGROUP => Some(Mode::InColumnGroup),
                    a::TABLE => Some(Mode::InTable),
                    a::TEMPLATE => {
                        Some(self.template_modes.last().copied().unwrap_or(Mode::InBody))
                    }
                    a::HEAD if !last => Some(Mode::InHead),
                    a::BODY => Some(Mode::InBody),
                    a::FRAMESET => Some(Mode::InFrameset),
                    a::HTML => Some(if self.head.is_none() {
                        Mode::BeforeHead
                    } else {
                        Mode::AfterHead
                    }),
                    _ => None,
                };
                if let Some(m) = mode {
                    self.mode = m;
                    return;
                }
            }
            if last {
                self.mode = Mode::InBody;
                return;
            }
        }
        self.mode = Mode::InBody;
    }

    // ------------------------------------------------------------ selectedcontent

    /// The nearest `select` on the stack.
    fn nearest_select(&self) -> Option<NodeId> {
        self.stack
            .iter()
            .rev()
            .find(|o| o.is(a::SELECT))
            .map(|o| o.node)
    }

    fn note_selectedcontent(&mut self, el: NodeId) {
        let Some(select) = self.nearest_select() else {
            return;
        };
        if self.selects.len() >= MAX_SELECT_INFOS || self.selects.iter().any(|s| s.select == select)
        {
            return;
        }
        self.selects.push(SelectInfo {
            select,
            selectedcontent: el,
            first_option: None,
            has_selected: false,
        });
    }

    fn note_option(&mut self, option: NodeId) {
        let Some(select) = self.nearest_select() else {
            return;
        };
        let (disabled, selected) = match self.doc.get(option) {
            Some(n) => (n.attr(a::DISABLED).is_some(), n.attr(a::SELECTED).is_some()),
            None => return,
        };
        if let Some(info) = self.selects.iter_mut().find(|s| s.select == select) {
            if info.first_option.is_none() && !disabled {
                info.first_option = Some(option);
            }
            if selected {
                info.has_selected = true;
            }
        }
    }

    /// "Maybe clone an option into selectedcontent" when an `option` is popped.
    fn option_popped(&mut self, option: NodeId) {
        let Some(select) = self.nearest_select() else {
            return;
        };
        let Some(info) = self.selects.iter().find(|s| s.select == select).copied() else {
            return;
        };
        let multiple = self
            .doc
            .get(select)
            .is_some_and(|n| n.attr(a::MULTIPLE).is_some());
        let selected = self
            .doc
            .get(option)
            .is_some_and(|n| n.attr(a::SELECTED).is_some());
        if multiple
            || !(selected || (!info.has_selected && info.first_option == Some(option)))
            || !self.doc.is_alive(info.selectedcontent)
        {
            return;
        }
        self.clone_children(option, info.selectedcontent);
    }

    /// Replace the children of `to` with deep copies of the children of `from` (iterative).
    fn clone_children(&mut self, from: NodeId, to: NodeId) {
        while let Some(c) = self
            .doc
            .get(to)
            .and_then(|n| n.first_child())
            .map(|c| c.id())
        {
            let r = self.doc.destroy(c);
            if self.check(r).is_none() {
                return;
            }
        }
        let mut work: Vec<(NodeId, NodeId)> = Vec::new();
        let push_children = |doc: &Document, src: NodeId, dst: NodeId, work: &mut Vec<_>| {
            if let Some(n) = doc.get(src) {
                let kids: Vec<NodeId> = n.children().map(|c| c.id()).collect();
                work.extend(kids.into_iter().rev().map(|k| (k, dst)));
            }
        };
        push_children(&self.doc, from, to, &mut work);
        while let Some((src, dst)) = work.pop() {
            if self.stopped {
                return;
            }
            let Some(n) = self.doc.get(src) else {
                continue;
            };
            let copy = match n.kind() {
                NodeKind::Element => {
                    let (ns, name) = (n.namespace(), n.name());
                    let attrs: Vec<(Namespace, Atom, String)> = n
                        .attrs()
                        .map(|x| (x.ns, x.name, x.value.to_string()))
                        .collect();
                    let r = self.doc.create_element(ns, name);
                    let Some(el) = self.check(r) else {
                        return;
                    };
                    let list: Vec<(Namespace, Atom, &str)> =
                        attrs.iter().map(|(s, n, v)| (*s, *n, v.as_str())).collect();
                    self.set_attrs(el, &list);
                    el
                }
                NodeKind::Text => {
                    let s = n.text().unwrap_or("").to_string();
                    let r = self.doc.create_text(&s);
                    let Some(t) = self.check(r) else {
                        return;
                    };
                    t
                }
                NodeKind::Comment => {
                    let s = n.text().unwrap_or("").to_string();
                    let r = self.doc.create_comment(&s);
                    let Some(t) = self.check(r) else {
                        return;
                    };
                    t
                }
                _ => continue,
            };
            let r = self.doc.append_child(dst, copy);
            self.check(r);
            push_children(&self.doc, src, copy, &mut work);
        }
    }
}

impl TokenSink for TreeBuilder {
    fn token(&mut self, token: Token<'_>, _pos: SourcePos) -> SinkResult {
        if self.stopped || self.done {
            return SinkResult::Continue;
        }
        let ignore_lf = std::mem::take(&mut self.ignore_lf);
        let tok = match token {
            Token::Doctype(d) => Tok::Doctype(d),
            Token::StartTag(t) => match self.doc.intern(t.name) {
                Ok(name) => Tok::Start(TagTok {
                    name,
                    raw: t.name,
                    self_closing: t.self_closing,
                    tag: Some(t),
                }),
                Err(_) => {
                    self.limit_hit();
                    return SinkResult::Continue;
                }
            },
            Token::EndTag(t) => Tok::End(TagTok {
                name: self.doc.atoms().get(t.name).unwrap_or(Atom::EMPTY),
                raw: t.name,
                self_closing: t.self_closing,
                tag: Some(t),
            }),
            Token::Comment(c) => Tok::Comment(c),
            // Not produced: the tree builder leaves processing instructions disabled, so `<?`
            // is a bogus comment (the behaviour of the reference revision).
            Token::ProcessingInstruction { .. } => return SinkResult::Continue,
            Token::Characters(s) => {
                let s = if ignore_lf {
                    s.strip_prefix('\n').unwrap_or(s)
                } else {
                    s
                };
                if s.is_empty() {
                    return SinkResult::Continue;
                }
                Tok::Chars(s)
            }
            Token::NullCharacter => Tok::Chars("\0"),
            Token::Eof => Tok::Eof,
        };
        self.switch_to = None;
        self.process(tok);
        match self.switch_to.take() {
            Some(s) => SinkResult::SwitchTo(s),
            None => SinkResult::Continue,
        }
    }

    fn parse_error(&mut self, error: ParseError, pos: SourcePos) {
        self.error_count = self.error_count.saturating_add(1);
        if self.collect_errors && self.errors.len() < self.max_errors {
            self.errors.push((error, pos));
        }
    }

    fn in_html_namespace(&self) -> bool {
        self.adjusted_current()
            .is_none_or(|o| o.ns == Namespace::Html)
    }
}
