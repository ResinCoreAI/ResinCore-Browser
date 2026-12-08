//! Insertion modes other than "in body" (§13.2.6.4) and the rules for parsing tokens in
//! foreign content (§13.2.6.5).

use resincore_common::atoms as a;
use resincore_dom::{Namespace, QuirksMode};

use crate::tokenizer::State;

use super::tags::{Scope, adjust_svg_tag_name, all_ws, breaks_out_of_foreign, is_ws, split_ws};
use super::{AttrSrc, Mode, Open, Step, TagTok, Tok, TreeBuilder, meta, quirks};

/// Keep only the whitespace characters of `s` (frameset modes ignore the others).
fn only_ws(s: &str) -> std::borrow::Cow<'_, str> {
    if all_ws(s) {
        std::borrow::Cow::Borrowed(s)
    } else {
        std::borrow::Cow::Owned(
            s.chars()
                .filter(|&c| c.is_ascii() && is_ws(c as u8))
                .collect(),
        )
    }
}

impl TreeBuilder {
    // ------------------------------------------------------------ before the body

    pub(super) fn initial<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                let (_, rest) = split_ws(s);
                if rest.is_empty() {
                    return Step::Done;
                }
                self.err();
                self.doc.set_quirks_mode(QuirksMode::Quirks);
                self.mode = Mode::BeforeHtml;
                Step::Again(Tok::Chars(rest))
            }
            Tok::Comment(c) => {
                self.insert_comment_in_document(c);
                Step::Done
            }
            Tok::Doctype(d) => {
                if !quirks::doctype_is_conforming(&d) {
                    self.err();
                }
                let r = self.doc.create_doctype(
                    d.name.unwrap_or(""),
                    d.public_id.unwrap_or(""),
                    d.system_id.unwrap_or(""),
                );
                if let Some(dt) = self.check(r) {
                    let root = self.doc.root();
                    let r = self.doc.append_child(root, dt);
                    self.check(r);
                }
                self.doc.set_quirks_mode(quirks::quirks_mode_for(&d));
                self.mode = Mode::BeforeHtml;
                Step::Done
            }
            _ => {
                self.err();
                self.doc.set_quirks_mode(QuirksMode::Quirks);
                self.mode = Mode::BeforeHtml;
                Step::Again(tok)
            }
        }
    }

    /// Create the `html` element, append it to the Document and push it.
    fn insert_root(&mut self, src: AttrSrc<'_>) {
        if let Some(el) = self.create_element(Namespace::Html, a::HTML, src) {
            let root = self.doc.root();
            let r = self.doc.append_child(root, el);
            self.check(r);
            self.stack.push(Open {
                node: el,
                name: a::HTML,
                ns: Namespace::Html,
                html_ip: false,
            });
        }
        self.mode = Mode::BeforeHead;
    }

    pub(super) fn before_html<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Comment(c) => {
                self.insert_comment_in_document(c);
                Step::Done
            }
            Tok::Chars(s) => {
                let (_, rest) = split_ws(s);
                if rest.is_empty() {
                    return Step::Done;
                }
                self.insert_root(AttrSrc::None);
                Step::Again(Tok::Chars(rest))
            }
            Tok::Start(t) if t.name == a::HTML => {
                let src = t.tag.map_or(AttrSrc::None, AttrSrc::Token);
                self.insert_root(src);
                Step::Done
            }
            Tok::End(t) if !matches!(t.name, a::HEAD | a::BODY | a::HTML | a::BR) => {
                self.err();
                Step::Done
            }
            _ => {
                self.insert_root(AttrSrc::None);
                Step::Again(tok)
            }
        }
    }

    pub(super) fn before_head<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                let (_, rest) = split_ws(s);
                if rest.is_empty() {
                    return Step::Done;
                }
                self.head = self.insert_html_named(a::HEAD);
                self.mode = Mode::InHead;
                Step::Again(Tok::Chars(rest))
            }
            Tok::Comment(c) => {
                self.insert_comment(c, None);
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) if t.name == a::HTML => self.in_body(tok),
            Tok::Start(t) if t.name == a::HEAD => {
                self.head = self.insert_html(&t);
                self.mode = Mode::InHead;
                Step::Done
            }
            Tok::End(t) if !matches!(t.name, a::HEAD | a::BODY | a::HTML | a::BR) => {
                self.err();
                Step::Done
            }
            _ => {
                self.head = self.insert_html_named(a::HEAD);
                self.mode = Mode::InHead;
                Step::Again(tok)
            }
        }
    }

    pub(super) fn in_head<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                let (ws, rest) = split_ws(s);
                self.insert_chars(ws);
                if rest.is_empty() {
                    return Step::Done;
                }
                self.pop();
                self.mode = Mode::AfterHead;
                Step::Again(Tok::Chars(rest))
            }
            Tok::Comment(c) => {
                self.insert_comment(c, None);
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) => match t.name {
                a::HTML => self.in_body(tok),
                a::BASE | a::BASEFONT | a::BGSOUND | a::LINK => {
                    self.insert_void(&t);
                    Step::Done
                }
                a::META => {
                    self.insert_void(&t);
                    if self.watch_meta {
                        if let Some(e) = t.tag.as_ref().and_then(meta::declared_encoding) {
                            self.meta_encoding = Some(e);
                            self.watch_meta = false;
                        }
                    }
                    Step::Done
                }
                a::TITLE => {
                    self.generic_text(&t, State::Rcdata);
                    Step::Done
                }
                a::NOSCRIPT if self.scripting => {
                    self.generic_text(&t, State::Rawtext);
                    Step::Done
                }
                a::NOFRAMES | a::STYLE => {
                    self.generic_text(&t, State::Rawtext);
                    Step::Done
                }
                a::NOSCRIPT => {
                    self.insert_html(&t);
                    self.mode = Mode::InHeadNoscript;
                    Step::Done
                }
                a::SCRIPT => {
                    self.generic_text(&t, State::ScriptData);
                    Step::Done
                }
                a::TEMPLATE => {
                    self.insert_html(&t);
                    self.afe_push_marker();
                    self.frameset_ok = false;
                    self.mode = Mode::InTemplate;
                    self.template_modes.push(Mode::InTemplate);
                    Step::Done
                }
                a::HEAD => {
                    self.err();
                    Step::Done
                }
                _ => self.in_head_anything_else(tok),
            },
            Tok::End(t) => match t.name {
                a::HEAD => {
                    self.pop();
                    self.mode = Mode::AfterHead;
                    Step::Done
                }
                a::BODY | a::HTML | a::BR => self.in_head_anything_else(tok),
                a::TEMPLATE => {
                    if !self.template_on_stack() {
                        self.err();
                        return Step::Done;
                    }
                    self.generate_implied_end_tags_thoroughly();
                    if !self.current_is(a::TEMPLATE) {
                        self.err();
                    }
                    self.pop_until_named(a::TEMPLATE);
                    self.afe_clear_to_marker();
                    self.template_modes.pop();
                    self.reset_insertion_mode();
                    Step::Done
                }
                _ => {
                    self.err();
                    Step::Done
                }
            },
            Tok::Eof => self.in_head_anything_else(tok),
        }
    }

    fn in_head_anything_else<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        self.pop();
        self.mode = Mode::AfterHead;
        Step::Again(tok)
    }

    pub(super) fn in_head_noscript<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        let anything_else = |b: &mut Self, tok| {
            b.err();
            b.pop();
            b.mode = Mode::InHead;
            Step::Again(tok)
        };
        match tok {
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) if t.name == a::HTML => self.in_body(tok),
            Tok::End(t) if t.name == a::NOSCRIPT => {
                self.pop();
                self.mode = Mode::InHead;
                Step::Done
            }
            Tok::Chars(s) => {
                let (ws, rest) = split_ws(s);
                self.insert_chars(ws);
                if rest.is_empty() {
                    return Step::Done;
                }
                anything_else(self, Tok::Chars(rest))
            }
            Tok::Comment(_) => self.in_head(tok),
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::BASEFONT | a::BGSOUND | a::LINK | a::META | a::NOFRAMES | a::STYLE
                ) =>
            {
                self.in_head(tok)
            }
            Tok::End(t) if t.name == a::BR => anything_else(self, tok),
            Tok::Start(t) if matches!(t.name, a::HEAD | a::NOSCRIPT) => {
                self.err();
                Step::Done
            }
            Tok::End(_) => {
                self.err();
                Step::Done
            }
            _ => anything_else(self, tok),
        }
    }

    pub(super) fn after_head<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        let anything_else = |b: &mut Self, tok| {
            b.insert_html_named(a::BODY);
            b.mode = Mode::InBody;
            Step::Again(tok)
        };
        match tok {
            Tok::Chars(s) => {
                let (ws, rest) = split_ws(s);
                self.insert_chars(ws);
                if rest.is_empty() {
                    return Step::Done;
                }
                anything_else(self, Tok::Chars(rest))
            }
            Tok::Comment(c) => {
                self.insert_comment(c, None);
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) => match t.name {
                a::HTML => self.in_body(tok),
                a::BODY => {
                    self.insert_html(&t);
                    self.frameset_ok = false;
                    self.mode = Mode::InBody;
                    Step::Done
                }
                a::FRAMESET => {
                    self.insert_html(&t);
                    self.mode = Mode::InFrameset;
                    Step::Done
                }
                a::BASE
                | a::BASEFONT
                | a::BGSOUND
                | a::LINK
                | a::META
                | a::NOFRAMES
                | a::SCRIPT
                | a::STYLE
                | a::TEMPLATE
                | a::TITLE => {
                    self.err();
                    let Some(head) = self.head else {
                        return self.in_head(tok);
                    };
                    self.stack.push(Open {
                        node: head,
                        name: a::HEAD,
                        ns: Namespace::Html,
                        html_ip: false,
                    });
                    let step = self.in_head(tok);
                    self.remove_from_stack(head);
                    step
                }
                a::HEAD => {
                    self.err();
                    Step::Done
                }
                _ => anything_else(self, tok),
            },
            Tok::End(t) => match t.name {
                a::TEMPLATE => self.in_head(tok),
                a::BODY | a::HTML | a::BR => anything_else(self, tok),
                _ => {
                    self.err();
                    Step::Done
                }
            },
            Tok::Eof => anything_else(self, tok),
        }
    }

    // ------------------------------------------------------------ text

    pub(super) fn text<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                self.insert_chars(s);
                Step::Done
            }
            Tok::Eof => {
                self.err();
                self.pop();
                self.mode = self.original_mode;
                Step::Again(tok)
            }
            Tok::End(t) => {
                // A parser-inserted `<script>` is complete: the caller may run it before
                // parsing goes on ([`crate::DocumentParser`]).
                if let Some(o) = self.pop() {
                    if t.name == a::SCRIPT && o.is(a::SCRIPT) {
                        self.pending_script = Some(o.node);
                    }
                }
                self.mode = self.original_mode;
                Step::Done
            }
            // Cannot happen: the tokenizer is in a text state.
            _ => Step::Done,
        }
    }

    // ------------------------------------------------------------ tables

    pub(super) fn in_table<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(_)
                if self.current().is_some_and(|o| {
                    o.is_one_of(&[a::TABLE, a::TBODY, a::TEMPLATE, a::TFOOT, a::THEAD, a::TR])
                }) =>
            {
                self.pending_text.clear();
                self.original_mode = self.mode;
                self.mode = Mode::InTableText;
                Step::Again(tok)
            }
            Tok::Comment(c) => {
                self.insert_comment(c, None);
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) => match t.name {
                a::CAPTION => {
                    self.clear_to_table_context();
                    self.afe_push_marker();
                    self.insert_html(&t);
                    self.mode = Mode::InCaption;
                    Step::Done
                }
                a::COLGROUP => {
                    self.clear_to_table_context();
                    self.insert_html(&t);
                    self.mode = Mode::InColumnGroup;
                    Step::Done
                }
                a::COL => {
                    self.clear_to_table_context();
                    self.insert_html_named(a::COLGROUP);
                    self.mode = Mode::InColumnGroup;
                    Step::Again(tok)
                }
                a::TBODY | a::TFOOT | a::THEAD => {
                    self.clear_to_table_context();
                    self.insert_html(&t);
                    self.mode = Mode::InTableBody;
                    Step::Done
                }
                a::TD | a::TH | a::TR => {
                    self.clear_to_table_context();
                    self.insert_html_named(a::TBODY);
                    self.mode = Mode::InTableBody;
                    Step::Again(tok)
                }
                a::TABLE => {
                    self.err();
                    if !self.in_scope(a::TABLE, Scope::Table) {
                        return Step::Done;
                    }
                    self.pop_until_named(a::TABLE);
                    self.reset_insertion_mode();
                    Step::Again(tok)
                }
                a::STYLE | a::SCRIPT | a::TEMPLATE => self.in_head(tok),
                a::INPUT
                    if t.attr("type")
                        .is_some_and(|v| v.eq_ignore_ascii_case("hidden")) =>
                {
                    self.err();
                    self.insert_void(&t);
                    Step::Done
                }
                a::FORM => {
                    self.err();
                    if self.template_on_stack() || self.form.is_some() {
                        return Step::Done;
                    }
                    self.form = self.insert_void(&t);
                    Step::Done
                }
                _ => self.in_table_anything_else(tok),
            },
            Tok::End(t) => match t.name {
                a::TABLE => {
                    if !self.in_scope(a::TABLE, Scope::Table) {
                        self.err();
                        return Step::Done;
                    }
                    self.pop_until_named(a::TABLE);
                    self.reset_insertion_mode();
                    Step::Done
                }
                a::BODY
                | a::CAPTION
                | a::COL
                | a::COLGROUP
                | a::HTML
                | a::TBODY
                | a::TD
                | a::TFOOT
                | a::TH
                | a::THEAD
                | a::TR => {
                    self.err();
                    Step::Done
                }
                a::TEMPLATE => self.in_head(tok),
                _ => self.in_table_anything_else(tok),
            },
            Tok::Eof => self.in_body(tok),
            Tok::Chars(_) => self.in_table_anything_else(tok),
        }
    }

    /// "Anything else" of "in table": "in body" with foster parenting.
    fn in_table_anything_else<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        self.err();
        self.foster = true;
        let step = self.in_body(tok);
        self.foster = false;
        step
    }

    pub(super) fn in_table_text<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        if let Tok::Chars(s) = tok {
            if s == "\0" {
                self.err();
            } else {
                self.pending_text.push_str(s);
            }
            return Step::Done;
        }
        let text = std::mem::take(&mut self.pending_text);
        if !all_ws(&text) {
            self.err();
            self.foster = true;
            self.in_body(Tok::Chars(&text));
            self.foster = false;
        } else {
            self.insert_chars(&text);
        }
        self.pending_text = text;
        self.pending_text.clear();
        self.mode = self.original_mode;
        Step::Again(tok)
    }

    /// Close the caption (shared by "in caption" entries). Returns `false` if there is none.
    fn close_caption(&mut self) -> bool {
        if !self.in_scope(a::CAPTION, Scope::Table) {
            self.err();
            return false;
        }
        self.generate_implied_end_tags(None);
        if !self.current_is(a::CAPTION) {
            self.err();
        }
        self.pop_until_named(a::CAPTION);
        self.afe_clear_to_marker();
        self.mode = Mode::InTable;
        true
    }

    pub(super) fn in_caption<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::End(t) if t.name == a::CAPTION => {
                self.close_caption();
                Step::Done
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::CAPTION
                        | a::COL
                        | a::COLGROUP
                        | a::TBODY
                        | a::TD
                        | a::TFOOT
                        | a::TH
                        | a::THEAD
                        | a::TR
                ) =>
            {
                if self.close_caption() {
                    Step::Again(tok)
                } else {
                    Step::Done
                }
            }
            Tok::End(t) if t.name == a::TABLE => {
                if self.close_caption() {
                    Step::Again(tok)
                } else {
                    Step::Done
                }
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY
                        | a::COL
                        | a::COLGROUP
                        | a::HTML
                        | a::TBODY
                        | a::TD
                        | a::TFOOT
                        | a::TH
                        | a::THEAD
                        | a::TR
                ) =>
            {
                self.err();
                Step::Done
            }
            _ => self.in_body(tok),
        }
    }

    pub(super) fn in_column_group<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        let anything_else = |b: &mut Self, tok| {
            if !b.current_is(a::COLGROUP) {
                b.err();
                return Step::Done;
            }
            b.pop();
            b.mode = Mode::InTable;
            Step::Again(tok)
        };
        match tok {
            Tok::Chars(s) => {
                let (ws, rest) = split_ws(s);
                self.insert_chars(ws);
                if rest.is_empty() {
                    return Step::Done;
                }
                anything_else(self, Tok::Chars(rest))
            }
            Tok::Comment(c) => {
                self.insert_comment(c, None);
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) if t.name == a::HTML => self.in_body(tok),
            Tok::Start(t) if t.name == a::COL => {
                self.insert_void(&t);
                Step::Done
            }
            Tok::End(t) if t.name == a::COLGROUP => {
                if !self.current_is(a::COLGROUP) {
                    self.err();
                    return Step::Done;
                }
                self.pop();
                self.mode = Mode::InTable;
                Step::Done
            }
            Tok::End(t) if t.name == a::COL => {
                self.err();
                Step::Done
            }
            Tok::Start(t) if t.name == a::TEMPLATE => self.in_head(tok),
            Tok::End(t) if t.name == a::TEMPLATE => self.in_head(tok),
            Tok::Eof => self.in_body(tok),
            _ => anything_else(self, tok),
        }
    }

    pub(super) fn in_table_body<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Start(t) if t.name == a::TR => {
                self.clear_to_table_body_context();
                self.insert_html(&t);
                self.mode = Mode::InRow;
                Step::Done
            }
            Tok::Start(t) if matches!(t.name, a::TH | a::TD) => {
                self.err();
                self.clear_to_table_body_context();
                self.insert_html_named(a::TR);
                self.mode = Mode::InRow;
                Step::Again(tok)
            }
            Tok::End(t) if matches!(t.name, a::TBODY | a::TFOOT | a::THEAD) => {
                if !self.in_scope(t.name, Scope::Table) {
                    self.err();
                    return Step::Done;
                }
                self.clear_to_table_body_context();
                self.pop();
                self.mode = Mode::InTable;
                Step::Done
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::CAPTION | a::COL | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD
                ) =>
            {
                self.leave_table_body(tok)
            }
            Tok::End(t) if t.name == a::TABLE => self.leave_table_body(tok),
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML | a::TD | a::TH | a::TR
                ) =>
            {
                self.err();
                Step::Done
            }
            _ => self.in_table(tok),
        }
    }

    fn leave_table_body<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        if !self.any_in_table_scope(&[a::TBODY, a::THEAD, a::TFOOT]) {
            self.err();
            return Step::Done;
        }
        self.clear_to_table_body_context();
        self.pop();
        self.mode = Mode::InTable;
        Step::Again(tok)
    }

    /// Close the row: back to "in table body". Returns `false` if there is no `tr` in table
    /// scope.
    fn close_row(&mut self) -> bool {
        if !self.in_scope(a::TR, Scope::Table) {
            self.err();
            return false;
        }
        self.clear_to_row_context();
        self.pop();
        self.mode = Mode::InTableBody;
        true
    }

    pub(super) fn in_row<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Start(t) if matches!(t.name, a::TH | a::TD) => {
                self.clear_to_row_context();
                self.insert_html(&t);
                self.mode = Mode::InCell;
                self.afe_push_marker();
                Step::Done
            }
            Tok::End(t) if t.name == a::TR => {
                self.close_row();
                Step::Done
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::CAPTION | a::COL | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD | a::TR
                ) =>
            {
                if self.close_row() {
                    Step::Again(tok)
                } else {
                    Step::Done
                }
            }
            Tok::End(t) if t.name == a::TABLE => {
                if self.close_row() {
                    Step::Again(tok)
                } else {
                    Step::Done
                }
            }
            Tok::End(t) if matches!(t.name, a::TBODY | a::TFOOT | a::THEAD) => {
                if !self.in_scope(t.name, Scope::Table) {
                    self.err();
                    return Step::Done;
                }
                if self.close_row() {
                    Step::Again(tok)
                } else {
                    Step::Done
                }
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML | a::TD | a::TH
                ) =>
            {
                self.err();
                Step::Done
            }
            _ => self.in_table(tok),
        }
    }

    /// "Close the cell".
    fn close_cell(&mut self) {
        self.generate_implied_end_tags(None);
        if !self.current_is(a::TD) && !self.current_is(a::TH) {
            self.err();
        }
        self.pop_until(|o| o.is_one_of(&[a::TD, a::TH]));
        self.afe_clear_to_marker();
        self.mode = Mode::InRow;
    }

    pub(super) fn in_cell<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::End(t) if matches!(t.name, a::TD | a::TH) => {
                if !self.in_scope(t.name, Scope::Table) {
                    self.err();
                    return Step::Done;
                }
                self.generate_implied_end_tags(None);
                if !self.current_is(t.name) {
                    self.err();
                }
                self.pop_until_named(t.name);
                self.afe_clear_to_marker();
                self.mode = Mode::InRow;
                Step::Done
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::CAPTION
                        | a::COL
                        | a::COLGROUP
                        | a::TBODY
                        | a::TD
                        | a::TFOOT
                        | a::TH
                        | a::THEAD
                        | a::TR
                ) =>
            {
                if !self.any_in_table_scope(&[a::TD, a::TH]) {
                    self.err();
                    return Step::Done;
                }
                self.close_cell();
                Step::Again(tok)
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML
                ) =>
            {
                self.err();
                Step::Done
            }
            Tok::End(t) if matches!(t.name, a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR) => {
                if !self.in_scope(t.name, Scope::Table) {
                    self.err();
                    return Step::Done;
                }
                self.close_cell();
                Step::Again(tok)
            }
            _ => self.in_body(tok),
        }
    }

    // ------------------------------------------------------------ template

    pub(super) fn in_template<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        let switch = |b: &mut Self, mode: Mode, tok| {
            b.template_modes.pop();
            b.template_modes.push(mode);
            b.mode = mode;
            Step::Again(tok)
        };
        match tok {
            Tok::Chars(_) | Tok::Comment(_) | Tok::Doctype(_) => self.in_body(tok),
            Tok::Start(t) => match t.name {
                a::BASE
                | a::BASEFONT
                | a::BGSOUND
                | a::LINK
                | a::META
                | a::NOFRAMES
                | a::SCRIPT
                | a::STYLE
                | a::TEMPLATE
                | a::TITLE => self.in_head(tok),
                a::CAPTION | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD => {
                    switch(self, Mode::InTable, tok)
                }
                a::COL => switch(self, Mode::InColumnGroup, tok),
                a::TR => switch(self, Mode::InTableBody, tok),
                a::TD | a::TH => switch(self, Mode::InRow, tok),
                _ => switch(self, Mode::InBody, tok),
            },
            Tok::End(t) if t.name == a::TEMPLATE => self.in_head(tok),
            Tok::End(_) => {
                self.err();
                Step::Done
            }
            Tok::Eof => {
                if !self.template_on_stack() {
                    self.stop_parsing();
                    return Step::Done;
                }
                self.err();
                self.pop_until_named(a::TEMPLATE);
                self.afe_clear_to_marker();
                self.template_modes.pop();
                self.reset_insertion_mode();
                Step::Again(tok)
            }
        }
    }

    // ------------------------------------------------------------ after the body

    pub(super) fn after_body<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                let (ws, rest) = split_ws(s);
                if !ws.is_empty() {
                    self.in_body(Tok::Chars(ws));
                }
                if rest.is_empty() {
                    return Step::Done;
                }
                self.err();
                self.mode = Mode::InBody;
                Step::Again(Tok::Chars(rest))
            }
            Tok::Comment(c) => {
                if let Some(html) = self.stack.first().map(|o| o.node) {
                    self.insert_comment(
                        c,
                        Some(super::Loc {
                            parent: html,
                            before: None,
                        }),
                    );
                }
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) if t.name == a::HTML => self.in_body(tok),
            Tok::End(t) if t.name == a::HTML => {
                if self.context.is_some() {
                    self.err();
                    return Step::Done;
                }
                self.mode = Mode::AfterAfterBody;
                Step::Done
            }
            Tok::Eof => {
                self.stop_parsing();
                Step::Done
            }
            _ => {
                self.err();
                self.mode = Mode::InBody;
                Step::Again(tok)
            }
        }
    }

    pub(super) fn in_frameset<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                let ws = only_ws(s);
                if ws.len() != s.len() {
                    self.err();
                }
                self.insert_chars(&ws);
                Step::Done
            }
            Tok::Comment(c) => {
                self.insert_comment(c, None);
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) => match t.name {
                a::HTML => self.in_body(tok),
                a::FRAMESET => {
                    self.insert_html(&t);
                    Step::Done
                }
                a::FRAME => {
                    self.insert_void(&t);
                    Step::Done
                }
                a::NOFRAMES => self.in_head(tok),
                _ => {
                    self.err();
                    Step::Done
                }
            },
            Tok::End(t) if t.name == a::FRAMESET => {
                if self.stack.len() <= 1 {
                    self.err();
                    return Step::Done;
                }
                self.pop();
                if self.context.is_none() && !self.current_is(a::FRAMESET) {
                    self.mode = Mode::AfterFrameset;
                }
                Step::Done
            }
            Tok::Eof => {
                if self.stack.len() > 1 {
                    self.err();
                }
                self.stop_parsing();
                Step::Done
            }
            Tok::End(_) => {
                self.err();
                Step::Done
            }
        }
    }

    pub(super) fn after_frameset<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                let ws = only_ws(s);
                if ws.len() != s.len() {
                    self.err();
                }
                self.insert_chars(&ws);
                Step::Done
            }
            Tok::Comment(c) => {
                self.insert_comment(c, None);
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) if t.name == a::HTML => self.in_body(tok),
            Tok::End(t) if t.name == a::HTML => {
                self.mode = Mode::AfterAfterFrameset;
                Step::Done
            }
            Tok::Start(t) if t.name == a::NOFRAMES => self.in_head(tok),
            Tok::Eof => {
                self.stop_parsing();
                Step::Done
            }
            _ => {
                self.err();
                Step::Done
            }
        }
    }

    pub(super) fn after_after_body<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Comment(c) => {
                self.insert_comment_in_document(c);
                Step::Done
            }
            Tok::Doctype(_) => self.in_body(tok),
            Tok::Start(t) if t.name == a::HTML => self.in_body(tok),
            Tok::Chars(s) => {
                let (ws, rest) = split_ws(s);
                if !ws.is_empty() {
                    self.in_body(Tok::Chars(ws));
                }
                if rest.is_empty() {
                    return Step::Done;
                }
                self.err();
                self.mode = Mode::InBody;
                Step::Again(Tok::Chars(rest))
            }
            Tok::Eof => {
                self.stop_parsing();
                Step::Done
            }
            _ => {
                self.err();
                self.mode = Mode::InBody;
                Step::Again(tok)
            }
        }
    }

    pub(super) fn after_after_frameset<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Comment(c) => {
                self.insert_comment_in_document(c);
                Step::Done
            }
            Tok::Doctype(_) => self.in_body(tok),
            Tok::Start(t) if t.name == a::HTML => self.in_body(tok),
            Tok::Chars(s) => {
                let ws = only_ws(s);
                if ws.len() != s.len() {
                    self.err();
                }
                if !ws.is_empty() {
                    self.in_body(Tok::Chars(&ws));
                }
                Step::Done
            }
            Tok::Eof => {
                self.stop_parsing();
                Step::Done
            }
            Tok::Start(t) if t.name == a::NOFRAMES => self.in_head(tok),
            _ => {
                self.err();
                Step::Done
            }
        }
    }

    // ------------------------------------------------------------ foreign content

    /// Does this token break out of foreign content?
    fn breaks_out(t: &TagTok<'_>) -> bool {
        breaks_out_of_foreign(t.name)
            || (t.name == a::FONT
                && (t.attr("color").is_some()
                    || t.attr("face").is_some()
                    || t.attr("size").is_some()))
    }

    pub(super) fn foreign<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                if s == "\0" {
                    self.err();
                    self.insert_chars("\u{FFFD}");
                } else {
                    self.insert_chars(s);
                    if !all_ws(s) {
                        self.frameset_ok = false;
                    }
                }
                Step::Done
            }
            Tok::Comment(c) => {
                self.insert_comment(c, None);
                Step::Done
            }
            Tok::Doctype(_) => {
                self.err();
                Step::Done
            }
            Tok::Start(t) if Self::breaks_out(&t) => self.break_out(tok),
            Tok::End(t) if matches!(t.name, a::BR | a::P) => self.break_out(tok),
            Tok::Start(t) => {
                let Some(acn) = self.adjusted_current() else {
                    return Step::Done;
                };
                let ns = acn.ns;
                let name = if ns == Namespace::Svg {
                    adjust_svg_tag_name(t.name)
                } else {
                    t.name
                };
                self.insert_foreign(&t, ns, name);
                if t.self_closing {
                    self.pop();
                }
                Step::Done
            }
            Tok::End(t) => self.foreign_end(t),
            Tok::Eof => self.step_mode(self.mode, tok),
        }
    }

    fn break_out<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        self.err();
        while let Some(o) = self.current() {
            if o.is_mathml_text_ip() || o.html_ip || o.ns == Namespace::Html {
                break;
            }
            self.pop();
        }
        // "Reprocess the token according to the rules given in the section corresponding to
        // the current insertion mode in HTML content": not through the dispatcher, whose
        // adjusted current node is still the foreign context element in the fragment case.
        self.step_mode(self.mode, tok)
    }

    /// Is the (possibly camelCase) name of `o` the token's lowercase name?
    fn name_matches(&self, o: &Open, raw: &str) -> bool {
        self.doc.atoms().resolve(o.name).eq_ignore_ascii_case(raw)
    }

    fn foreign_end<'a>(&mut self, t: TagTok<'a>) -> Step<'a> {
        let Some(mut i) = self.stack.len().checked_sub(1) else {
            return Step::Done;
        };
        if self
            .stack
            .get(i)
            .is_some_and(|o| !self.name_matches(o, t.raw))
        {
            self.err();
        }
        // `i` decreases every iteration; index 0 (the topmost element) ends the loop.
        loop {
            if i == 0 {
                return Step::Done;
            }
            let Some(node) = self.stack.get(i).copied() else {
                return Step::Done;
            };
            if self.name_matches(&node, t.raw) {
                while self.stack.len() > i {
                    self.pop();
                }
                return Step::Done;
            }
            i -= 1;
            if self.stack.get(i).is_some_and(|o| o.ns == Namespace::Html) {
                return self.step_mode(self.mode, Tok::End(t));
            }
        }
    }
}
