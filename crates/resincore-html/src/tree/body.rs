//! The "in body" insertion mode (§13.2.6.4.7), with the `select` parsing of the reference
//! revision (customizable `select`: no "in select" modes).

use resincore_common::Atom;
use resincore_common::atoms as a;
use resincore_dom::{Namespace, QuirksMode};

use crate::tokenizer::State;

use super::tags::{Scope, all_ws, is_heading, is_special};
use super::{Mode, Step, TagTok, Tok, TreeBuilder};

impl TreeBuilder {
    pub(super) fn in_body<'a>(&mut self, tok: Tok<'a>) -> Step<'a> {
        match tok {
            Tok::Chars(s) => {
                if s == "\0" {
                    self.err();
                    return Step::Done;
                }
                self.reconstruct();
                self.insert_chars(s);
                if !all_ws(s) {
                    self.frameset_ok = false;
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
            Tok::Start(t) => self.in_body_start(t),
            Tok::End(t) => self.in_body_end(t),
            Tok::Eof => {
                if !self.template_modes.is_empty() {
                    return self.in_template(tok);
                }
                self.stop_parsing();
                Step::Done
            }
        }
    }

    fn fragment_context_is(&self, name: Atom) -> bool {
        self.context.is_some_and(|c| c.is(name))
    }

    fn in_body_start<'a>(&mut self, t: TagTok<'a>) -> Step<'a> {
        match t.name {
            a::HTML => {
                self.err();
                if !self.template_on_stack() {
                    if let Some(top) = self.stack.first().copied() {
                        self.merge_attrs(top.node, &t);
                    }
                }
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
            | a::TITLE => return self.in_head(Tok::Start(t)),
            a::BODY => {
                self.err();
                let body = self.stack.get(1).copied();
                if let Some(body) = body {
                    if body.is(a::BODY) && !self.template_on_stack() {
                        self.frameset_ok = false;
                        self.merge_attrs(body.node, &t);
                    }
                }
            }
            a::FRAMESET => {
                self.err();
                let Some(body) = self.stack.get(1).copied() else {
                    return Step::Done;
                };
                if !body.is(a::BODY) || !self.frameset_ok {
                    return Step::Done;
                }
                let r = self.doc.detach(body.node);
                self.check(r);
                while self.stack.len() > 1 {
                    self.pop();
                }
                self.insert_html(&t);
                self.mode = Mode::InFrameset;
            }
            a::ADDRESS
            | a::ARTICLE
            | a::ASIDE
            | a::BLOCKQUOTE
            | a::CENTER
            | a::DETAILS
            | a::DIALOG
            | a::DIR
            | a::DIV
            | a::DL
            | a::FIELDSET
            | a::FIGCAPTION
            | a::FIGURE
            | a::FOOTER
            | a::HEADER
            | a::HGROUP
            | a::MAIN
            | a::MENU
            | a::NAV
            | a::OL
            | a::P
            | a::SEARCH
            | a::SECTION
            | a::SUMMARY
            | a::UL => {
                self.close_p_in_button_scope();
                self.insert_html(&t);
            }
            a::H1 | a::H2 | a::H3 | a::H4 | a::H5 | a::H6 => {
                self.close_p_in_button_scope();
                if self
                    .current()
                    .is_some_and(|o| o.ns == Namespace::Html && is_heading(o.name))
                {
                    self.err();
                    self.pop();
                }
                self.insert_html(&t);
            }
            a::PRE | a::LISTING => {
                self.close_p_in_button_scope();
                self.insert_html(&t);
                self.ignore_lf = true;
                self.frameset_ok = false;
            }
            a::FORM => {
                let template = self.template_on_stack();
                if self.form.is_some() && !template {
                    self.err();
                    return Step::Done;
                }
                self.close_p_in_button_scope();
                let el = self.insert_html(&t);
                if !template {
                    self.form = el;
                }
            }
            a::LI => {
                self.frameset_ok = false;
                self.close_list_item(&[a::LI]);
                self.close_p_in_button_scope();
                self.insert_html(&t);
            }
            a::DD | a::DT => {
                self.frameset_ok = false;
                self.close_list_item(&[a::DD, a::DT]);
                self.close_p_in_button_scope();
                self.insert_html(&t);
            }
            a::PLAINTEXT => {
                self.close_p_in_button_scope();
                self.insert_html(&t);
                self.switch_to = Some(State::Plaintext);
            }
            a::BUTTON => {
                if self.in_scope(a::BUTTON, Scope::Default) {
                    self.err();
                    self.generate_implied_end_tags(None);
                    self.pop_until_named(a::BUTTON);
                }
                self.reconstruct();
                self.insert_html(&t);
                self.frameset_ok = false;
            }
            a::A => {
                if let Some((_, node)) = self.afe_find_after_marker(a::A) {
                    self.err();
                    if !self.adoption_agency(a::A) {
                        self.any_other_end_tag(a::A);
                    }
                    if let Some(p) = self.afe_position(node) {
                        self.afe.remove(p);
                    }
                    self.remove_from_stack(node);
                }
                self.reconstruct();
                if let Some(el) = self.insert_html(&t) {
                    self.afe_push(el, &t);
                }
            }
            a::B
            | a::BIG
            | a::CODE
            | a::EM
            | a::FONT
            | a::I
            | a::S
            | a::SMALL
            | a::STRIKE
            | a::STRONG
            | a::TT
            | a::U => {
                self.reconstruct();
                if let Some(el) = self.insert_html(&t) {
                    self.afe_push(el, &t);
                }
            }
            a::NOBR => {
                self.reconstruct();
                if self.in_scope(a::NOBR, Scope::Default) {
                    self.err();
                    if !self.adoption_agency(a::NOBR) {
                        self.any_other_end_tag(a::NOBR);
                    }
                    self.reconstruct();
                }
                if let Some(el) = self.insert_html(&t) {
                    self.afe_push(el, &t);
                }
            }
            a::APPLET | a::MARQUEE | a::OBJECT => {
                self.reconstruct();
                self.insert_html(&t);
                self.afe_push_marker();
                self.frameset_ok = false;
            }
            a::TABLE => {
                if self.doc.quirks_mode() != QuirksMode::Quirks {
                    self.close_p_in_button_scope();
                }
                self.insert_html(&t);
                self.frameset_ok = false;
                self.mode = Mode::InTable;
            }
            a::AREA | a::BR | a::EMBED | a::IMG | a::KEYGEN | a::WBR => {
                self.reconstruct();
                self.insert_void(&t);
                self.frameset_ok = false;
            }
            a::INPUT => {
                if self.fragment_context_is(a::SELECT) {
                    self.err();
                    return Step::Done;
                }
                if self.in_scope(a::SELECT, Scope::Default) {
                    self.err();
                    self.pop_until_named(a::SELECT);
                }
                self.reconstruct();
                self.insert_void(&t);
                if !t
                    .attr("type")
                    .is_some_and(|v| v.eq_ignore_ascii_case("hidden"))
                {
                    self.frameset_ok = false;
                }
            }
            a::PARAM | a::SOURCE | a::TRACK => {
                self.insert_void(&t);
            }
            a::HR => {
                self.close_p_in_button_scope();
                if self.in_scope(a::SELECT, Scope::Default) {
                    self.generate_implied_end_tags(None);
                    if self.in_scope(a::OPTION, Scope::Default)
                        || self.in_scope(a::OPTGROUP, Scope::Default)
                    {
                        self.err();
                    }
                }
                self.insert_void(&t);
                self.frameset_ok = false;
            }
            a::IMAGE => {
                self.err();
                return Step::Again(Tok::Start(TagTok {
                    name: a::IMG,
                    raw: "img",
                    ..t
                }));
            }
            a::TEXTAREA => {
                self.insert_html(&t);
                self.ignore_lf = true;
                self.switch_to = Some(State::Rcdata);
                self.original_mode = self.mode;
                self.frameset_ok = false;
                self.mode = Mode::Text;
            }
            a::XMP => {
                self.close_p_in_button_scope();
                self.reconstruct();
                self.frameset_ok = false;
                self.generic_text(&t, State::Rawtext);
            }
            a::IFRAME => {
                self.frameset_ok = false;
                self.generic_text(&t, State::Rawtext);
            }
            a::NOEMBED => self.generic_text(&t, State::Rawtext),
            a::NOSCRIPT if self.scripting => self.generic_text(&t, State::Rawtext),
            a::SELECT => {
                if self.fragment_context_is(a::SELECT) {
                    self.err();
                    return Step::Done;
                }
                if self.in_scope(a::SELECT, Scope::Default) {
                    self.err();
                    self.pop_until_named(a::SELECT);
                    return Step::Done;
                }
                self.reconstruct();
                self.insert_html(&t);
                self.frameset_ok = false;
            }
            a::OPTION => {
                if self.in_scope(a::SELECT, Scope::Default) {
                    self.generate_implied_end_tags(Some(a::OPTGROUP));
                    if self.in_scope(a::OPTION, Scope::Default) {
                        self.err();
                    }
                } else if self.current_is(a::OPTION) {
                    self.pop();
                }
                self.reconstruct();
                self.insert_html(&t);
            }
            a::OPTGROUP => {
                if self.in_scope(a::SELECT, Scope::Default) {
                    self.generate_implied_end_tags(None);
                    if self.in_scope(a::OPTION, Scope::Default)
                        || self.in_scope(a::OPTGROUP, Scope::Default)
                    {
                        self.err();
                    }
                } else if self.current_is(a::OPTION) {
                    self.pop();
                }
                self.reconstruct();
                self.insert_html(&t);
            }
            a::RB | a::RTC => {
                if self.in_scope(a::RUBY, Scope::Default) {
                    self.generate_implied_end_tags(None);
                    if !self.current_is(a::RUBY) {
                        self.err();
                    }
                }
                self.insert_html(&t);
            }
            a::RP | a::RT => {
                if self.in_scope(a::RUBY, Scope::Default) {
                    self.generate_implied_end_tags(Some(a::RTC));
                    if !self.current_is(a::RUBY) && !self.current_is(a::RTC) {
                        self.err();
                    }
                }
                self.insert_html(&t);
            }
            a::MATH => {
                self.reconstruct();
                self.insert_foreign(&t, Namespace::MathMl, t.name);
                if t.self_closing {
                    self.pop();
                }
            }
            a::SVG => {
                self.reconstruct();
                self.insert_foreign(&t, Namespace::Svg, t.name);
                if t.self_closing {
                    self.pop();
                }
            }
            a::CAPTION
            | a::COL
            | a::COLGROUP
            | a::FRAME
            | a::HEAD
            | a::TBODY
            | a::TD
            | a::TFOOT
            | a::TH
            | a::THEAD
            | a::TR => {
                self.err();
            }
            _ => {
                self.reconstruct();
                self.insert_html(&t);
            }
        }
        Step::Done
    }

    /// The loop of the `li` / `dd` / `dt` start tag entries.
    fn close_list_item(&mut self, names: &[Atom]) {
        for i in (0..self.stack.len()).rev() {
            let Some(node) = self.stack.get(i).copied() else {
                return;
            };
            if node.is_one_of(names) {
                self.generate_implied_end_tags(Some(node.name));
                if !self.current_is(node.name) {
                    self.err();
                }
                self.pop_until_named(node.name);
                return;
            }
            if is_special(node.ns, node.name) && !node.is_one_of(&[a::ADDRESS, a::DIV, a::P]) {
                return;
            }
        }
    }

    fn in_body_end<'a>(&mut self, t: TagTok<'a>) -> Step<'a> {
        match t.name {
            a::TEMPLATE => return self.in_head(Tok::End(t)),
            a::BODY => {
                if !self.in_scope(a::BODY, Scope::Default) {
                    self.err();
                    return Step::Done;
                }
                self.mode = Mode::AfterBody;
            }
            a::HTML => {
                if !self.in_scope(a::BODY, Scope::Default) {
                    self.err();
                    return Step::Done;
                }
                self.mode = Mode::AfterBody;
                return Step::Again(Tok::End(t));
            }
            a::ADDRESS
            | a::ARTICLE
            | a::ASIDE
            | a::BLOCKQUOTE
            | a::BUTTON
            | a::CENTER
            | a::DETAILS
            | a::DIALOG
            | a::DIR
            | a::DIV
            | a::DL
            | a::FIELDSET
            | a::FIGCAPTION
            | a::FIGURE
            | a::FOOTER
            | a::HEADER
            | a::HGROUP
            | a::LISTING
            | a::MAIN
            | a::MENU
            | a::NAV
            | a::OL
            | a::PRE
            | a::SEARCH
            | a::SECTION
            | a::SUMMARY
            | a::UL => {
                if !self.in_scope(t.name, Scope::Default) {
                    self.err();
                    return Step::Done;
                }
                self.generate_implied_end_tags(None);
                if !self.current_is(t.name) {
                    self.err();
                }
                self.pop_until_named(t.name);
            }
            a::SELECT => {
                if !self.in_scope(a::SELECT, Scope::Default) {
                    self.err();
                    return Step::Done;
                }
                self.pop_until_named(a::SELECT);
            }
            a::FORM => {
                if !self.template_on_stack() {
                    let node = self.form.take();
                    let Some(node) = node.filter(|&n| self.node_in_scope(n)) else {
                        self.err();
                        return Step::Done;
                    };
                    self.generate_implied_end_tags(None);
                    if self.current().is_none_or(|o| o.node != node) {
                        self.err();
                    }
                    self.remove_from_stack(node);
                } else {
                    if !self.in_scope(a::FORM, Scope::Default) {
                        self.err();
                        return Step::Done;
                    }
                    self.generate_implied_end_tags(None);
                    if !self.current_is(a::FORM) {
                        self.err();
                    }
                    self.pop_until_named(a::FORM);
                }
            }
            a::P => {
                if !self.in_scope(a::P, Scope::Button) {
                    self.err();
                    self.insert_html_named(a::P);
                }
                self.close_p();
            }
            a::LI => {
                if !self.in_scope(a::LI, Scope::ListItem) {
                    self.err();
                    return Step::Done;
                }
                self.generate_implied_end_tags(Some(a::LI));
                if !self.current_is(a::LI) {
                    self.err();
                }
                self.pop_until_named(a::LI);
            }
            a::DD | a::DT => {
                if !self.in_scope(t.name, Scope::Default) {
                    self.err();
                    return Step::Done;
                }
                self.generate_implied_end_tags(Some(t.name));
                if !self.current_is(t.name) {
                    self.err();
                }
                self.pop_until_named(t.name);
            }
            a::H1 | a::H2 | a::H3 | a::H4 | a::H5 | a::H6 => {
                let heading = |o: &super::Open| o.ns == Namespace::Html && is_heading(o.name);
                if !self.in_scope_by(Scope::Default, heading) {
                    self.err();
                    return Step::Done;
                }
                self.generate_implied_end_tags(None);
                if !self.current_is(t.name) {
                    self.err();
                }
                self.pop_until(heading);
            }
            a::A
            | a::B
            | a::BIG
            | a::CODE
            | a::EM
            | a::FONT
            | a::I
            | a::NOBR
            | a::S
            | a::SMALL
            | a::STRIKE
            | a::STRONG
            | a::TT
            | a::U => {
                if !self.adoption_agency(t.name) {
                    self.any_other_end_tag(t.name);
                }
            }
            a::APPLET | a::MARQUEE | a::OBJECT => {
                if !self.in_scope(t.name, Scope::Default) {
                    self.err();
                    return Step::Done;
                }
                self.generate_implied_end_tags(None);
                if !self.current_is(t.name) {
                    self.err();
                }
                self.pop_until_named(t.name);
                self.afe_clear_to_marker();
            }
            a::BR => {
                self.err();
                self.reconstruct();
                self.insert_void(&TagTok::synth(a::BR, "br"));
                self.frameset_ok = false;
            }
            _ => self.any_other_end_tag(t.name),
        }
        Step::Done
    }

    /// "Any other end tag" of "in body".
    pub(super) fn any_other_end_tag(&mut self, name: Atom) {
        for i in (0..self.stack.len()).rev() {
            let Some(node) = self.stack.get(i).copied() else {
                return;
            };
            if node.is(name) {
                self.generate_implied_end_tags(Some(name));
                if self.current().is_none_or(|o| o.node != node.node) {
                    self.err();
                }
                while self.stack.len() > i {
                    self.pop();
                }
                return;
            }
            if is_special(node.ns, node.name) {
                self.err();
                return;
            }
        }
    }
}
