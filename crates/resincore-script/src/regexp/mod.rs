//! The RegExp engine (phase-4 design WP-B2): pattern parser with the ECMA-262 early errors
//! (Annex B grammar without the `u` flag), a compiler to a small backtracking program, and a
//! matcher with an explicit backtrack stack, an undo trail and a step budget, so a match
//! never recurses and always ends.
//!
//! Positions are UTF-16 code-unit indices; with the `u` flag characters are code points.

mod charset;
mod compile;
mod exec;
mod parse;
#[allow(clippy::all)]
#[rustfmt::skip]
mod tables;

pub(crate) use exec::advance;

/// Deepest group nesting accepted in a pattern.
pub(crate) const MAX_DEPTH: u32 = 256;
/// Most capturing groups in a pattern.
pub(crate) const MAX_GROUPS: u32 = 65_535;
/// Largest compiled program.
pub(crate) const MAX_INSNS: usize = 1 << 20;
/// Steps one `exec` may take (phase-4 design §14.1).
pub const STEP_BUDGET: u64 = 10_000_000;
/// Largest backtrack stack.
const MAX_BACKTRACK: usize = 1 << 21;
/// Largest undo trail.
const MAX_TRAIL: usize = 1 << 22;

/// Flags that change matching.
#[derive(Clone, Copy, Debug, Default)]
pub struct Flags {
    /// `g`
    pub global: bool,
    /// `i`
    pub ignore_case: bool,
    /// `m`
    pub multiline: bool,
    /// `s`
    pub dot_all: bool,
    /// `u`
    pub unicode: bool,
    /// `y`
    pub sticky: bool,
    /// `d`
    pub has_indices: bool,
}

impl Flags {
    /// Parse a flags string; `None` for an unknown or repeated flag.
    pub fn parse(units: &[u16]) -> Option<Flags> {
        let mut f = Flags::default();
        for &u in units {
            let slot = match u {
                0x64 => &mut f.has_indices,
                0x67 => &mut f.global,
                0x69 => &mut f.ignore_case,
                0x6D => &mut f.multiline,
                0x73 => &mut f.dot_all,
                0x75 => &mut f.unicode,
                0x79 => &mut f.sticky,
                _ => return None,
            };
            if *slot {
                return None;
            }
            *slot = true;
        }
        Some(f)
    }
}

/// Why a match stopped without an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchError {
    /// More than [`STEP_BUDGET`] steps.
    StepBudget,
    /// The backtrack stack or undo trail hit its cap.
    TooComplex,
}

/// A compiled regular expression.
pub struct Regex {
    prog: compile::Program,
    groups: u32,
    names: Vec<(Vec<u16>, u32)>,
}

/// A successful match: capture positions, group 0 first.
pub struct Match {
    slots: Vec<usize>,
}

impl Match {
    /// Start and end of group `g`, if it participated.
    pub fn group(&self, g: usize) -> Option<(usize, usize)> {
        let s = *self.slots.get(g * 2)?;
        let e = *self.slots.get(g * 2 + 1)?;
        (s != usize::MAX && e != usize::MAX).then(|| (s.min(e), s.max(e)))
    }
}

impl Regex {
    /// Compile `pattern` (UTF-16); the error is the SyntaxError message.
    pub fn new(pattern: &[u16], flags: Flags) -> Result<Regex, String> {
        let parsed = parse::parse(pattern, flags)?;
        let prog = compile::compile(&parsed.node, parsed.groups, flags)?;
        Ok(Regex {
            prog,
            groups: parsed.groups,
            names: parsed.names,
        })
    }

    /// Only the early errors of `pattern` (no compilation).
    pub fn check(pattern: &[u16], flags: Flags) -> Result<(), String> {
        parse::parse(pattern, flags).map(|_| ())
    }

    /// Number of capturing groups (without group 0).
    pub fn groups(&self) -> u32 {
        self.groups
    }

    /// Group names in pattern order with their group numbers.
    pub fn names(&self) -> &[(Vec<u16>, u32)] {
        &self.names
    }

    /// The flags it was compiled with.
    pub fn flags(&self) -> Flags {
        self.prog.flags
    }

    /// The first match at or after `start` (only at `start` when sticky).
    pub fn exec(&self, input: &[u16], start: usize) -> Result<Option<Match>, MatchError> {
        if start > input.len() {
            return Ok(None);
        }
        Ok(exec::exec(&self.prog, input, start, STEP_BUDGET)?.map(|slots| Match { slots }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn m(p: &str, f: &str, s: &str) -> Option<Vec<Option<String>>> {
        let re = Regex::new(&u(p), Flags::parse(&u(f)).unwrap_or_default())
            .unwrap_or_else(|e| panic!("{p}: {e}"));
        let input = u(s);
        let mt = re.exec(&input, 0).unwrap_or(None)?;
        Some(
            (0..=re.groups() as usize)
                .map(|g| {
                    mt.group(g)
                        .map(|(a, b)| String::from_utf16_lossy(&input[a..b]))
                })
                .collect(),
        )
    }

    fn g0(p: &str, f: &str, s: &str) -> Option<String> {
        m(p, f, s).and_then(|v| v[0].clone())
    }

    #[test]
    fn basics() {
        assert_eq!(g0("abc", "", "xxabcx").as_deref(), Some("abc"));
        assert_eq!(g0("a.c", "", "a\nc abc").as_deref(), Some("abc"));
        assert_eq!(g0("a.c", "s", "a\nc").as_deref(), Some("a\nc"));
        assert_eq!(g0("a+", "", "baaab").as_deref(), Some("aaa"));
        assert_eq!(g0("a+?", "", "baaab").as_deref(), Some("a"));
        assert_eq!(g0("a{2,3}", "", "aaaa").as_deref(), Some("aaa"));
        assert_eq!(g0("(?:ab)+", "", "ababx").as_deref(), Some("abab"));
        assert_eq!(g0("^b", "m", "a\nb").as_deref(), Some("b"));
        assert_eq!(g0("\\bfoo\\b", "", "a foo b").as_deref(), Some("foo"));
        assert_eq!(g0("[a-c]+", "", "xxbcay").as_deref(), Some("bca"));
        assert_eq!(g0("[^a-c]+", "", "abxyc").as_deref(), Some("xy"));
        assert_eq!(g0("ABC", "i", "xabc").as_deref(), Some("abc"));
        assert_eq!(g0("\\d+", "", "ab123").as_deref(), Some("123"));
        assert_eq!(g0("x*", "", "abc").as_deref(), Some(""));
        assert_eq!(g0("a|ab|abc", "", "abc").as_deref(), Some("a"));
    }

    #[test]
    fn captures_and_backrefs() {
        let r = m("(a)|(b)", "", "b").unwrap_or_default();
        assert_eq!(r, vec![Some("b".into()), None, Some("b".into())]);
        let r = m("(z)((a+)?(b+)?(c))*", "", "zaacbbbcac").unwrap_or_default();
        assert_eq!(
            r,
            vec![
                Some("zaacbbbcac".into()),
                Some("z".into()),
                Some("ac".into()),
                Some("a".into()),
                None,
                Some("c".into())
            ]
        );
        assert_eq!(g0("(a)\\1", "", "xaa").as_deref(), Some("aa"));
        assert_eq!(g0("(?<x>a)\\k<x>", "", "aa").as_deref(), Some("aa"));
        let r = m("(a*)*", "", "b").unwrap_or_default();
        assert_eq!(r, vec![Some("".into()), None]);
        let r = m("(a*)+", "", "b").unwrap_or_default();
        assert_eq!(r, vec![Some("".into()), Some("".into())]);
        let r = m("(.*?)a(?!(a+)b\\2c)\\2(.*)", "", "baaabaac").unwrap_or_default();
        assert_eq!(
            r,
            vec![
                Some("baaabaac".into()),
                Some("ba".into()),
                None,
                Some("abaac".into())
            ]
        );
    }

    #[test]
    fn lookaround() {
        assert_eq!(g0("a(?=b)", "", "acab").as_deref(), Some("a"));
        assert_eq!(g0("a(?!b)", "", "abac").as_deref(), Some("a"));
        assert_eq!(g0("(?<=\\$)\\d+", "", "x $42").as_deref(), Some("42"));
        assert_eq!(g0("(?<!\\$)\\b\\d+", "", "$4 5").as_deref(), Some("5"));
        let r = m("(?<=(\\d+)(\\d+))$", "", "1053").unwrap_or_default();
        assert_eq!(
            r,
            vec![Some("".into()), Some("1".into()), Some("053".into())]
        );
        let r = m("(?<=\\1(a))b", "", "aab").unwrap_or_default();
        assert_eq!(r[0].as_deref(), Some("b"));
    }

    #[test]
    fn unicode() {
        assert_eq!(g0("^.$", "u", "😀").as_deref(), Some("😀"));
        assert_eq!(g0("^.$", "", "😀"), None);
        assert_eq!(g0("\\u{1F600}", "u", "x😀").as_deref(), Some("😀"));
        assert_eq!(g0("\\p{Script=Thai}+", "u", "abกขc").as_deref(), Some("กข"));
        assert_eq!(g0("\\p{Lu}", "u", "abC").as_deref(), Some("C"));
        assert_eq!(g0("\u{212A}", "iu", "k").as_deref(), Some("k"));
        assert_eq!(g0("\u{212A}", "i", "k"), None);
        assert_eq!(g0("[😀-😂]", "u", "😁").as_deref(), Some("😁"));
    }

    #[test]
    fn syntax_errors() {
        for (p, f) in [
            ("(", ""),
            ("a**", ""),
            ("[b-a]", ""),
            ("\\u{110000}", "u"),
            ("\\p{Nope}", "u"),
            ("(?<a>x)(?<a>y)", ""),
            ("\\k<a>(?<b>x)", ""),
            ("a{2,1}", ""),
            ("(?<=a)*", ""),
            ("{", "u"),
            ("\\1", "u"),
            ("\\c", "u"),
        ] {
            assert!(
                Regex::new(&u(p), Flags::parse(&u(f)).unwrap_or_default()).is_err(),
                "{p}"
            );
        }
        for p in [
            "{", "a{", "]", "\\c", "\\1", "\\8", "[\\d-z]", "(?=a)*", "\\k",
        ] {
            assert!(Regex::new(&u(p), Flags::default()).is_ok(), "{p}");
        }
    }

    #[test]
    fn budget() {
        let re = Regex::new(&u("(a+)+b"), Flags::default()).unwrap_or_else(|e| panic!("{e}"));
        let input = u(&"a".repeat(40));
        assert_eq!(re.exec(&input, 0).err(), Some(MatchError::StepBudget));
    }
}
