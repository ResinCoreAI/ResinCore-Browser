//! The UAX #14 rule engine (Unicode 18.0.0).
//!
//! The text is read as a sequence of *units*: a base character plus the CM/ZWJ characters
//! attached to it by LB9. The break decision between two units follows the rules of
//! `LineBreakTest.html` in numeric order (the comments give the rule numbers). Rules that
//! look further back use a small [`State`]; rules that look ahead (LB15b, LB15c, LB19a, LB25,
//! LB28a) decode the next one or two units again. Nothing is allocated.

use super::props::{Lb, Props, props};
use super::{BreakKind, LineBreakOptions, LineBreakStrictness, WordBreak};
use crate::segment::{next_grapheme_boundary, tcc, thai, thai_run_end};

/// Script of a unit whose base character has class SA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sa {
    No,
    Thai,
    Other,
}

/// A base character with its attached marks.
#[derive(Clone, Copy, Debug)]
struct Unit {
    /// Class after LB1 resolution, CSS tailoring and LB10.
    cls: Lb,
    /// East_Asian_Width F/W/H of the base.
    ea: bool,
    /// General_Category Pi / Pf of the base (for QU).
    pi: bool,
    pf: bool,
    /// Base is U+25CC DOTTED CIRCLE.
    dotted: bool,
    /// Base is an unassigned Extended_Pictographic code point.
    pict_cn: bool,
    sa: Sa,
    /// The last character of the unit is ZWJ (LB8a).
    last_zwj: bool,
    start: usize,
    end: usize,
}

const ITERATION_MARKS: [char; 6] = [
    '\u{3005}', '\u{303B}', '\u{309D}', '\u{309E}', '\u{30FD}', '\u{30FE}',
];

/// LB1 resolution plus the CSS `line-break` / `word-break` tailoring.
fn resolve(c: char, p: Props, opts: &LineBreakOptions) -> Lb {
    let mut cls = match p.lb() {
        Lb::AI | Lb::SG | Lb::XX => Lb::AL,
        Lb::SA => {
            if p.mark() {
                Lb::CM
            } else {
                Lb::AL
            }
        }
        Lb::CJ => {
            if opts.line_break == LineBreakStrictness::Strict {
                Lb::NS
            } else {
                Lb::ID
            }
        }
        other => other,
    };
    if opts.line_break == LineBreakStrictness::Loose
        && cls == Lb::NS
        && ITERATION_MARKS.contains(&c)
    {
        cls = Lb::ID;
    }
    match opts.word_break {
        WordBreak::Normal => {}
        WordBreak::BreakAll => {
            if matches!(cls, Lb::AL | Lb::HL | Lb::NU) {
                cls = Lb::ID;
            }
        }
        WordBreak::KeepAll => {
            if matches!(cls, Lb::ID | Lb::H2 | Lb::H3 | Lb::JL | Lb::JV | Lb::JT) && !p.ext_pict() {
                cls = Lb::AL;
            }
        }
    }
    cls
}

#[inline]
fn char_at(text: &str, i: usize) -> Option<char> {
    text.get(i..)?.chars().next()
}

/// The unit starting at `pos`, or `None` at the end of the text.
fn read_unit(text: &str, pos: usize, opts: &LineBreakOptions) -> Option<Unit> {
    let c = char_at(text, pos)?;
    let p = props(c);
    let mut cls = resolve(c, p, opts);
    let mut end = pos + c.len_utf8();
    let sa = if p.lb() == Lb::SA {
        if tcc::is_thai_sa(c) {
            Sa::Thai
        } else {
            Sa::Other
        }
    } else {
        Sa::No
    };
    let mut last_zwj = cls == Lb::ZWJ;
    // LB9: X (CM | ZWJ)* -> X, for X not BK, CR, LF, NL, SP, ZW.
    if !matches!(cls, Lb::BK | Lb::CR | Lb::LF | Lb::NL | Lb::SP | Lb::ZW) {
        while let Some(n) = char_at(text, end) {
            let nc = resolve(n, props(n), opts);
            if nc != Lb::CM && nc != Lb::ZWJ {
                break;
            }
            last_zwj = nc == Lb::ZWJ;
            end += n.len_utf8();
        }
    }
    // LB10: remaining CM and ZWJ are AL.
    if matches!(cls, Lb::CM | Lb::ZWJ) {
        cls = Lb::AL;
    }
    Some(Unit {
        cls,
        ea: p.east_asian(),
        pi: p.pi(),
        pf: p.pf(),
        dotted: c == '\u{25CC}',
        pict_cn: p.ext_pict() && p.unassigned(),
        sa,
        last_zwj,
        start: pos,
        end,
    })
}

/// AK, DottedCircle or AS (LB28a).
#[inline]
fn akdc(u: &Unit) -> bool {
    u.dotted || matches!(u.cls, Lb::AK | Lb::AS)
}

/// The last non-SP unit (for the `X SP*` rules).
#[derive(Clone, Copy, Debug)]
struct NonSpace {
    cls: Lb,
    /// QU with General_Category Pi.
    qu_pi: bool,
    /// Class of the unit before it (`None` = start of text).
    pred: Option<Lb>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Num {
    No,
    /// The current unit ends `NU (SY | IS)*`.
    In,
    /// The current unit ends `NU (SY | IS)* (CL | CP)`.
    Closed,
}

/// What the rules need to know about the text before the current unit A.
#[derive(Clone, Copy, Debug)]
struct State {
    /// The unit before A: class and East_Asian_Width (`None` = start of text).
    pred: Option<(Lb, bool)>,
    /// The unit before A is AK, DottedCircle or AS.
    pred_akdc: bool,
    /// The last non-SP unit up to and including A (`None` = only SP since the start).
    ns: Option<NonSpace>,
    num: Num,
    /// A ends an odd number of consecutive RI units.
    ri_odd: bool,
}

impl State {
    fn start(a: &Unit) -> Self {
        State {
            pred: None,
            pred_akdc: false,
            ns: (a.cls != Lb::SP).then_some(NonSpace {
                cls: a.cls,
                qu_pi: a.cls == Lb::QU && a.pi,
                pred: None,
            }),
            num: if a.cls == Lb::NU { Num::In } else { Num::No },
            ri_odd: a.cls == Lb::RI,
        }
    }

    /// The state once `b` (which follows `a`) is the current unit.
    fn advance(&self, a: &Unit, b: &Unit) -> Self {
        State {
            pred: Some((a.cls, a.ea)),
            pred_akdc: akdc(a),
            ns: if b.cls == Lb::SP {
                self.ns
            } else {
                Some(NonSpace {
                    cls: b.cls,
                    qu_pi: b.cls == Lb::QU && b.pi,
                    pred: Some(a.cls),
                })
            },
            num: match b.cls {
                Lb::NU => Num::In,
                Lb::SY | Lb::IS if self.num == Num::In => Num::In,
                Lb::CL | Lb::CP if self.num == Num::In => Num::Closed,
                _ => Num::No,
            },
            ri_odd: b.cls == Lb::RI && !(a.cls == Lb::RI && self.ri_odd),
        }
    }
}

/// Break decision between units `a` and `b`; `None` = no break.
fn decide(
    st: &State,
    a: &Unit,
    b: &Unit,
    text: &str,
    opts: &LineBreakOptions,
) -> Option<BreakKind> {
    use Lb::*;
    const ALLOW: Option<BreakKind> = Some(BreakKind::Allowed);
    const MUST: Option<BreakKind> = Some(BreakKind::Mandatory);
    let (ac, bc) = (a.cls, b.cls);
    let next = || read_unit(text, b.end, opts);

    // LB4, LB5
    if ac == BK {
        return MUST;
    }
    if ac == CR && bc == LF {
        return None;
    }
    if matches!(ac, CR | LF | NL) {
        return MUST;
    }
    // LB6, LB7
    if matches!(bc, BK | CR | LF | NL | SP | ZW) {
        return None;
    }
    let ns = st.ns;
    let ns_cls = ns.map(|n| n.cls);
    // LB8: ZW SP* ÷
    if ns_cls == Some(ZW) {
        return ALLOW;
    }
    // LB8a: ZWJ ×
    if a.last_zwj {
        return None;
    }
    // LB11
    if bc == WJ || ac == WJ {
        return None;
    }
    // LB12, LB12a
    if ac == GL || (bc == GL && !matches!(ac, SP | HY | HH)) {
        return None;
    }
    // LB13
    if matches!(bc, EX | CL | CP | SY) {
        return None;
    }
    // LB14: OP SP* ×
    if ns_cls == Some(OP) {
        return None;
    }
    // LB15a: (sot | BK | CR | LF | NL | OP | QU | GL | SP | ZW) QU_Pi SP* ×
    if ns.is_some_and(|n| {
        n.qu_pi
            && n.pred
                .is_none_or(|p| matches!(p, BK | CR | LF | NL | OP | QU | GL | SP | ZW))
    }) {
        return None;
    }
    // LB15b: × QU_Pf (SP | GL | WJ | CL | QU | CP | EX | IS | SY | BK | CR | LF | NL | ZW | eot)
    if bc == QU
        && b.pf
        && next().is_none_or(|n| {
            matches!(
                n.cls,
                SP | GL | WJ | CL | QU | CP | EX | IS | SY | BK | CR | LF | NL | ZW
            )
        })
    {
        return None;
    }
    // LB15c: SP ÷ IS NU
    if ac == SP && bc == IS && next().is_some_and(|n| n.cls == NU) {
        return ALLOW;
    }
    // LB15d: × IS
    if bc == IS {
        return None;
    }
    // LB16: (CL | CP) SP* × NS
    if matches!(ns_cls, Some(CL | CP)) && bc == NS {
        return None;
    }
    // LB17: B2 SP* × B2
    if ns_cls == Some(B2) && bc == B2 {
        return None;
    }
    // LB18
    if ac == SP {
        return ALLOW;
    }
    // LB19, LB19a
    if bc == QU && !b.pi {
        return None;
    }
    if ac == QU && !a.pf {
        return None;
    }
    if bc == QU && (!a.ea || next().is_none_or(|n| !n.ea)) {
        return None;
    }
    if ac == QU && (!b.ea || st.pred.is_none_or(|(_, ea)| !ea)) {
        return None;
    }
    // LB20
    if bc == CB || ac == CB {
        return ALLOW;
    }
    // LB20a: (sot | BK | CR | LF | NL | SP | ZW | CB | GL) (HY | HH) × (AL | HL)
    if matches!(ac, HY | HH)
        && matches!(bc, AL | HL)
        && st
            .pred
            .is_none_or(|(p, _)| matches!(p, BK | CR | LF | NL | SP | ZW | CB | GL))
    {
        return None;
    }
    // LB21
    if matches!(bc, BA | HH | HY | NS) || ac == BB {
        return None;
    }
    // LB21a: HL (HY | HH) × [^HL]
    if matches!(ac, HY | HH) && bc != HL && st.pred.is_some_and(|(p, _)| p == HL) {
        return None;
    }
    // LB21b
    if ac == SY && bc == HL {
        return None;
    }
    // LB22
    if bc == IN {
        return None;
    }
    // LB23, LB23a
    if (matches!(ac, AL | HL) && bc == NU) || (ac == NU && matches!(bc, AL | HL)) {
        return None;
    }
    if (ac == PR && matches!(bc, ID | EB | EM)) || (matches!(ac, ID | EB | EM) && bc == PO) {
        return None;
    }
    // LB24
    if (matches!(ac, PR | PO) && matches!(bc, AL | HL))
        || (matches!(ac, AL | HL) && matches!(bc, PR | PO))
    {
        return None;
    }
    // LB25
    if matches!(bc, PO | PR) && matches!(st.num, Num::In | Num::Closed) {
        return None;
    }
    if matches!(ac, PO | PR) && bc == OP {
        let n1 = next();
        if n1.is_some_and(|n| n.cls == NU) {
            return None;
        }
        if n1.is_some_and(|n| n.cls == IS)
            && n1
                .and_then(|n| read_unit(text, n.end, opts))
                .is_some_and(|n| n.cls == NU)
        {
            return None;
        }
    }
    if bc == NU && (matches!(ac, PO | PR | HY | IS) || st.num == Num::In) {
        return None;
    }
    // LB26, LB27
    if ac == JL && matches!(bc, JL | JV | H2 | H3) {
        return None;
    }
    if matches!(ac, JV | H2) && matches!(bc, JV | JT) {
        return None;
    }
    if matches!(ac, JT | H3) && bc == JT {
        return None;
    }
    if matches!(ac, JL | JV | JT | H2 | H3) && bc == PO {
        return None;
    }
    if ac == PR && matches!(bc, JL | JV | JT | H2 | H3) {
        return None;
    }
    // LB28
    if matches!(ac, AL | HL) && matches!(bc, AL | HL) {
        return None;
    }
    // LB28a
    if ac == AP && akdc(b) {
        return None;
    }
    if akdc(a) && matches!(bc, VF | VI) {
        return None;
    }
    if ac == VI && st.pred_akdc && (b.dotted || bc == AK) {
        return None;
    }
    if akdc(a) && akdc(b) && next().is_some_and(|n| n.cls == VF) {
        return None;
    }
    // LB29
    if ac == IS && matches!(bc, AL | HL) {
        return None;
    }
    // LB30
    if matches!(ac, AL | HL | NU) && bc == OP && !b.ea {
        return None;
    }
    if ac == CP && !a.ea && matches!(bc, AL | HL | NU) {
        return None;
    }
    // LB30a
    if ac == RI && bc == RI {
        return if st.ri_odd { None } else { ALLOW };
    }
    // LB30b
    if bc == EM && (ac == EB || a.pict_cn) {
        return None;
    }
    // LB31
    ALLOW
}

/// Breaks inside an SA run: dictionary words (Thai) or grapheme clusters (other scripts).
/// Lives on the stack; boxing the Thai variant would put a heap allocation in every call.
#[allow(clippy::large_enum_variant)]
enum RunBreaks<'a> {
    Thai(thai::Breaks<'a>),
    Graphemes {
        text: &'a str,
        pos: usize,
        end: usize,
    },
}

impl Iterator for RunBreaks<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        match self {
            RunBreaks::Thai(it) => it.next(),
            RunBreaks::Graphemes { text, pos, end } => {
                let e = next_grapheme_boundary(text, *pos);
                if e <= *pos || e >= *end {
                    *pos = *end;
                    return None;
                }
                *pos = e;
                Some(e)
            }
        }
    }
}

/// An SA run being traversed.
struct Run<'a> {
    end: usize,
    iter: RunBreaks<'a>,
    next: Option<usize>,
}

impl<'a> Run<'a> {
    fn new(text: &'a str, first: &Unit, opts: &LineBreakOptions) -> Self {
        let start = first.start;
        let (end, mut iter) = if first.sa == Sa::Thai {
            let end = thai_run_end(text, start).max(first.end);
            let mode = if opts.word_break == WordBreak::BreakAll {
                thai::Mode::Clusters
            } else {
                thai::Mode::Words
            };
            let run = text.get(start..end).unwrap_or("");
            (end, RunBreaks::Thai(thai::Breaks::new(run, start, mode)))
        } else {
            let mut end = first.end;
            while let Some(u) = read_unit(text, end, opts) {
                if u.sa != Sa::Other {
                    break;
                }
                end = u.end;
            }
            (
                end,
                RunBreaks::Graphemes {
                    text,
                    pos: start,
                    end,
                },
            )
        };
        let next = iter.next();
        Run { end, iter, next }
    }

    /// Is `p` (a unit start inside the run) a break? Calls must have increasing `p`.
    fn is_break(&mut self, p: usize) -> bool {
        while let Some(n) = self.next {
            if n >= p {
                break;
            }
            self.next = self.iter.next();
        }
        self.next == Some(p)
    }
}

/// UAX #14 with Thai segmentation and CSS tailoring. `text` is non-empty.
pub(super) fn breaks(text: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
    let Some(mut a) = read_unit(text, 0, opts) else {
        return;
    };
    let mut st = State::start(&a);
    let mut run = (a.sa != Sa::No).then(|| Run::new(text, &a, opts));
    while let Some(b) = read_unit(text, a.end, opts) {
        let kind = match run.as_mut() {
            Some(r) if b.start < r.end => {
                if !a.last_zwj && r.is_break(b.start) {
                    Some(BreakKind::Allowed)
                } else {
                    None
                }
            }
            _ => {
                run = (b.sa != Sa::No).then(|| Run::new(text, &b, opts));
                if glued_follow(text, b.start) {
                    None
                } else {
                    decide(&st, &a, &b, text, opts)
                }
            }
        };
        if let Some(k) = kind {
            out.push((b.start as u32, k));
        }
        st = st.advance(&a, &b);
        a = b;
    }
    out.push((text.len() as u32, BreakKind::Mandatory));
}

/// Does a following vowel (`ะ า ำ ๅ`) at `at` continue the Thai mark or ZWJ before it? A Thai
/// mark can close a unit of another script (LB9, `🏽ั`), and the vowel then starts a new run;
/// a break there would still split a Thai cluster.
fn glued_follow(text: &str, at: usize) -> bool {
    let follows = char_at(text, at).is_some_and(|c| tcc::cat(c) == tcc::Cat::Follow);
    follows
        && text
            .get(..at)
            .and_then(|s| s.chars().next_back())
            .is_some_and(|p| tcc::is_thai_sa(p) || p == '\u{200D}')
}

/// Is `c` a mandatory break character (BK, CR, LF, NL)?
fn hard(c: char) -> bool {
    matches!(props(c).lb(), Lb::BK | Lb::CR | Lb::LF | Lb::NL)
}

/// Kind of the break at `b` for `line-break: anywhere`.
fn anywhere_kind(text: &str, b: usize) -> BreakKind {
    let before = text.get(..b).and_then(|s| s.chars().next_back());
    if before.is_some_and(hard) || b >= text.len() {
        BreakKind::Mandatory
    } else {
        BreakKind::Allowed
    }
}

/// `line-break: anywhere`: every grapheme cluster boundary, Thai cluster boundaries inside
/// Thai runs. `text` is non-empty.
pub(super) fn anywhere(text: &str, out: &mut Vec<(u32, BreakKind)>) {
    let mut pos = 0;
    while pos < text.len() {
        let starts_thai = char_at(text, pos).is_some_and(tcc::is_thai_sa);
        let end = if starts_thai {
            let run_end = thai_run_end(text, pos);
            let run = text.get(pos..run_end).unwrap_or("");
            let mut last = pos;
            for b in thai::Breaks::new(run, pos, thai::Mode::Clusters) {
                out.push((b as u32, BreakKind::Allowed));
                last = b;
            }
            // The grapheme cluster that holds the end of the run may go on past it.
            let mut g = last;
            while g < run_end {
                let n = next_grapheme_boundary(text, g);
                if n <= g {
                    break;
                }
                g = n;
            }
            g.max(run_end)
        } else {
            next_grapheme_boundary(text, pos)
        };
        if end <= pos {
            break;
        }
        if !glued_follow(text, end) {
            out.push((end as u32, anywhere_kind(text, end)));
        }
        pos = end;
    }
}
