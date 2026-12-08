//! The backtracking matcher: an explicit backtrack stack and an undo trail (no recursion),
//! a step budget, and caps on both stacks.

use super::charset::{self, CharSet};
use super::compile::{Insn, Program};
use super::{MAX_BACKTRACK, MAX_TRAIL, MatchError};

const UNSET: usize = usize::MAX;

enum Bt {
    /// Resume at `pc` with `pos`.
    Alt { pc: u32, pos: usize, trail: usize },
    /// A lookaround in progress.
    Look {
        negate: bool,
        next: u32,
        pos: usize,
        trail: usize,
    },
    /// A single-character repetition that can give back (greedy) or take more (lazy).
    Star {
        /// The instruction that matches one character.
        item: u32,
        cont: u32,
        /// Bound the position cannot move past when giving back (greedy).
        floor: usize,
        pos: usize,
        count: u32,
        max: u32,
        greedy: bool,
        trail: usize,
    },
}

struct Vm<'a> {
    p: &'a Program,
    input: &'a [u16],
    regs: Vec<usize>,
    trail: Vec<(u32, usize)>,
    bt: Vec<Bt>,
    steps: u64,
    word: CharSet,
}

/// Match `p` against `input` starting at `start` (and later positions unless sticky).
/// Returns capture slots (pairs of positions, `usize::MAX` when unset) of the first match.
pub(crate) fn exec(
    p: &Program,
    input: &[u16],
    start: usize,
    budget: u64,
) -> Result<Option<Vec<usize>>, MatchError> {
    let slots = p.slots as usize;
    let mut vm = Vm {
        p,
        input,
        regs: vec![UNSET; slots + 2 * p.regs as usize],
        trail: Vec::new(),
        bt: Vec::new(),
        steps: budget,
        word: charset::word_chars(p.flags.unicode && p.flags.ignore_case),
    };
    let mut s = start;
    while s <= input.len() {
        // (A low surrogate is not scanned for with `u`: it may sit inside a pair.)
        if !p.flags.sticky
            && let Some(c) = p.first_char
            && !(p.flags.unicode && (0xDC00..0xE000).contains(&c))
        {
            let unit = if c > 0xFFFF {
                (0xD800 + ((c - 0x10000) >> 10)) as u16
            } else {
                c as u16
            };
            match input[s..].iter().position(|&u| u == unit) {
                Some(k) => s += k,
                None => return Ok(None),
            }
        }
        for r in vm.regs.iter_mut() {
            *r = UNSET;
        }
        vm.trail.clear();
        vm.bt.clear();
        if vm.run(s)? {
            vm.regs.truncate(slots);
            return Ok(Some(vm.regs));
        }
        if p.flags.sticky {
            break;
        }
        s = advance(input, s, p.flags.unicode);
    }
    Ok(None)
}

/// `AdvanceStringIndex`.
pub(crate) fn advance(s: &[u16], i: usize, unicode: bool) -> usize {
    if unicode
        && i + 1 < s.len()
        && (0xD800..0xDC00).contains(&s[i])
        && (0xDC00..0xE000).contains(&s[i + 1])
    {
        i + 2
    } else {
        i + 1
    }
}

impl Vm<'_> {
    fn set(&mut self, r: usize, v: usize) -> Result<(), MatchError> {
        if self.trail.len() >= MAX_TRAIL {
            return Err(MatchError::TooComplex);
        }
        self.trail.push((r as u32, self.regs[r]));
        self.regs[r] = v;
        Ok(())
    }

    fn undo(&mut self, to: usize) {
        while self.trail.len() > to {
            if let Some((r, v)) = self.trail.pop() {
                self.regs[r as usize] = v;
            }
        }
    }

    fn push(&mut self, b: Bt) -> Result<(), MatchError> {
        if self.bt.len() >= MAX_BACKTRACK {
            return Err(MatchError::TooComplex);
        }
        self.bt.push(b);
        Ok(())
    }

    /// The character at `pos` going forward (`back` = false) or before `pos` (`back` =
    /// true), with the position after reading it.
    fn read(&self, pos: usize, back: bool) -> Option<(u32, usize)> {
        let s = self.input;
        let unicode = self.p.flags.unicode;
        if back {
            if pos == 0 {
                return None;
            }
            let lo = s[pos - 1];
            if unicode
                && pos >= 2
                && (0xDC00..0xE000).contains(&lo)
                && (0xD800..0xDC00).contains(&s[pos - 2])
            {
                let hi = s[pos - 2];
                return Some((pair(hi, lo), pos - 2));
            }
            Some((u32::from(lo), pos - 1))
        } else {
            let hi = *s.get(pos)?;
            if unicode
                && (0xD800..0xDC00).contains(&hi)
                && let Some(&lo) = s.get(pos + 1)
                && (0xDC00..0xE000).contains(&lo)
            {
                return Some((pair(hi, lo), pos + 2));
            }
            Some((u32::from(hi), pos + 1))
        }
    }

    /// Run a single-character instruction at `pos`.
    fn one(&self, insn: Insn, pos: usize) -> Option<usize> {
        let (back, _) = match insn {
            Insn::Char { back, .. }
            | Insn::Set { back, .. }
            | Insn::Dot { back }
            | Insn::Any { back } => (back, ()),
            _ => return None,
        };
        let (c, next) = self.read(pos, back)?;
        let ok = match insn {
            Insn::Char { c: want, icase, .. } => {
                if icase {
                    charset::canonicalize(c, self.p.flags.unicode) == want
                } else {
                    c == want
                }
            }
            Insn::Set { set, invert, .. } => {
                let c = if self.p.flags.ignore_case {
                    charset::canonicalize(c, self.p.flags.unicode)
                } else {
                    c
                };
                self.p.sets[set as usize].contains(c) != invert
            }
            Insn::Dot { .. } => !charset::is_line_terminator(c),
            _ => true,
        };
        ok.then_some(next)
    }

    fn is_word(&self, i: usize) -> bool {
        self.input
            .get(i)
            .is_some_and(|&u| self.word.contains(u32::from(u)))
    }

    fn tick(&mut self, n: u64) -> Result<(), MatchError> {
        if self.steps < n {
            return Err(MatchError::StepBudget);
        }
        self.steps -= n;
        Ok(())
    }

    fn run(&mut self, start: usize) -> Result<bool, MatchError> {
        let mut pc: u32 = 0;
        let mut pos = start;
        loop {
            self.tick(1)?;
            let insn = self.p.insns[pc as usize];
            let ok: bool = match insn {
                Insn::Char { .. } | Insn::Set { .. } | Insn::Dot { .. } | Insn::Any { .. } => {
                    match self.one(insn, pos) {
                        Some(p) => {
                            pos = p;
                            pc += 1;
                            true
                        }
                        None => false,
                    }
                }
                Insn::Start => {
                    let ok = pos == 0
                        || (self.p.flags.multiline
                            && charset::is_line_terminator(u32::from(self.input[pos - 1])));
                    pc += 1;
                    ok
                }
                Insn::End => {
                    let ok = pos == self.input.len()
                        || (self.p.flags.multiline
                            && charset::is_line_terminator(u32::from(self.input[pos])));
                    pc += 1;
                    ok
                }
                Insn::WordBoundary { negate } => {
                    let a = pos > 0 && self.is_word(pos - 1);
                    let b = self.is_word(pos);
                    pc += 1;
                    (a != b) != negate
                }
                Insn::Split { next, alt } => {
                    let t = self.trail.len();
                    self.push(Bt::Alt {
                        pc: alt,
                        pos,
                        trail: t,
                    })?;
                    pc = next;
                    true
                }
                Insn::Jmp(t) => {
                    pc = t;
                    true
                }
                Insn::Save(slot) => {
                    self.set(slot as usize, pos)?;
                    pc += 1;
                    true
                }
                Insn::Reset { from, to } => {
                    for r in from..to {
                        if self.regs[r as usize] != UNSET {
                            self.set(r as usize, UNSET)?;
                        }
                    }
                    pc += 1;
                    true
                }
                Insn::BackRef { group, back } => {
                    pc += 1;
                    match self.backref(group, pos, back)? {
                        Some(p) => {
                            pos = p;
                            true
                        }
                        None => false,
                    }
                }
                Insn::LoopInit(reg) => {
                    let base = self.p.slots as usize + 2 * reg as usize;
                    self.set(base, 0)?;
                    pc += 1;
                    true
                }
                Insn::LoopHead {
                    reg,
                    min,
                    max,
                    greedy,
                    exit,
                } => {
                    let count = self.regs[self.p.slots as usize + 2 * reg as usize] as u32;
                    if count < min {
                        pc += 1;
                    } else if count >= max {
                        pc = exit;
                    } else {
                        let t = self.trail.len();
                        if greedy {
                            self.push(Bt::Alt {
                                pc: exit,
                                pos,
                                trail: t,
                            })?;
                            pc += 1;
                        } else {
                            self.push(Bt::Alt {
                                pc: pc + 1,
                                pos,
                                trail: t,
                            })?;
                            pc = exit;
                        }
                    }
                    true
                }
                Insn::LoopPos(reg) => {
                    let r = self.p.slots as usize + 2 * reg as usize + 1;
                    self.set(r, pos)?;
                    pc += 1;
                    true
                }
                Insn::LoopTail { reg, min, head } => {
                    let base = self.p.slots as usize + 2 * reg as usize;
                    let count = self.regs[base] as u32;
                    if count >= min && self.regs[base + 1] == pos {
                        false
                    } else {
                        self.set(base, count as usize + 1)?;
                        pc = head;
                        true
                    }
                }
                Insn::Star { min, max, greedy } => {
                    let item = pc + 1;
                    let one = self.p.insns[item as usize];
                    let back = matches!(
                        one,
                        Insn::Char { back: true, .. }
                            | Insn::Set { back: true, .. }
                            | Insn::Dot { back: true }
                            | Insn::Any { back: true }
                    );
                    let floor = pos;
                    let mut count = 0u32;
                    let limit = if greedy { max } else { min };
                    let mut failed = false;
                    while count < limit {
                        self.tick(1)?;
                        match self.one(one, pos) {
                            Some(p) => {
                                pos = p;
                                count += 1;
                            }
                            None => {
                                failed = count < min;
                                break;
                            }
                        }
                    }
                    if failed {
                        false
                    } else {
                        let floor = if greedy {
                            // Positions after `min` characters cannot be given back.
                            self.pos_after(item, floor, min, back)
                        } else {
                            floor
                        };
                        let t = self.trail.len();
                        if greedy && count > min || !greedy && count < max {
                            self.push(Bt::Star {
                                item,
                                cont: pc + 2,
                                floor,
                                pos,
                                count,
                                max,
                                greedy,
                                trail: t,
                            })?;
                        }
                        pc += 2;
                        true
                    }
                }
                Insn::Look { negate, next } => {
                    let t = self.trail.len();
                    self.push(Bt::Look {
                        negate,
                        next,
                        pos,
                        trail: t,
                    })?;
                    pc += 1;
                    true
                }
                Insn::LookEnd => {
                    // The body matched: drop its alternatives (lookarounds are atomic).
                    let mut marker = None;
                    while let Some(b) = self.bt.pop() {
                        if let Bt::Look {
                            negate,
                            next,
                            pos,
                            trail,
                        } = b
                        {
                            marker = Some((negate, next, pos, trail));
                            break;
                        }
                    }
                    match marker {
                        Some((false, next, p, _)) => {
                            pos = p;
                            pc = next;
                            true
                        }
                        Some((true, _, _, trail)) => {
                            self.undo(trail);
                            false
                        }
                        None => false,
                    }
                }
                Insn::Match => return Ok(true),
            };
            if ok {
                continue;
            }
            // Backtrack.
            loop {
                let Some(b) = self.bt.pop() else {
                    return Ok(false);
                };
                match b {
                    Bt::Alt {
                        pc: p,
                        pos: q,
                        trail,
                    } => {
                        self.undo(trail);
                        pc = p;
                        pos = q;
                        break;
                    }
                    Bt::Look {
                        negate,
                        next,
                        pos: q,
                        trail,
                    } => {
                        self.undo(trail);
                        if negate {
                            pc = next;
                            pos = q;
                            break;
                        }
                    }
                    Bt::Star {
                        item,
                        cont,
                        floor,
                        pos: q,
                        count,
                        max,
                        greedy,
                        trail,
                    } => {
                        self.undo(trail);
                        self.tick(1)?;
                        let back = matches!(
                            self.p.insns[item as usize],
                            Insn::Char { back: true, .. }
                                | Insn::Set { back: true, .. }
                                | Insn::Dot { back: true }
                                | Insn::Any { back: true }
                        );
                        if greedy {
                            // Give back one character.
                            let p = self.step_back(q, floor, back);
                            if p != floor {
                                self.bt.push(Bt::Star {
                                    item,
                                    cont,
                                    floor,
                                    pos: p,
                                    count: count - 1,
                                    max,
                                    greedy,
                                    trail,
                                });
                            }
                            pc = cont;
                            pos = p;
                            break;
                        }
                        // Lazy: take one more.
                        if let Some(p) = self.one(self.p.insns[item as usize], q) {
                            if count + 1 < max {
                                self.bt.push(Bt::Star {
                                    item,
                                    cont,
                                    floor,
                                    pos: p,
                                    count: count + 1,
                                    max,
                                    greedy,
                                    trail,
                                });
                            }
                            pc = cont;
                            pos = p;
                            break;
                        }
                    }
                }
            }
        }
    }

    /// The position after `n` characters of `item` from `pos` (already known to match).
    fn pos_after(&self, item: u32, mut pos: usize, n: u32, _back: bool) -> usize {
        let insn = self.p.insns[item as usize];
        for _ in 0..n {
            match self.one(insn, pos) {
                Some(p) => pos = p,
                None => break,
            }
        }
        pos
    }

    /// One character back toward `floor` (forward matching gives back to the left).
    fn step_back(&self, pos: usize, floor: usize, back: bool) -> usize {
        let unicode = self.p.flags.unicode;
        let s = self.input;
        if back {
            // Matching went left; giving back moves right.
            let p = advance(s, pos, unicode);
            if p > floor { floor } else { p }
        } else {
            let mut p = pos - 1;
            if unicode
                && p > floor
                && (0xDC00..0xE000).contains(&s[p])
                && (0xD800..0xDC00).contains(&s[p - 1])
            {
                p -= 1;
            }
            p.max(floor)
        }
    }

    fn backref(&mut self, group: u32, pos: usize, back: bool) -> Result<Option<usize>, MatchError> {
        let s = self.regs[group as usize * 2];
        let e = self.regs[group as usize * 2 + 1];
        if s == UNSET || e == UNSET {
            return Ok(Some(pos));
        }
        let len = e.saturating_sub(s);
        self.tick(len as u64)?;
        let (from, to) = if back {
            if pos < len {
                return Ok(None);
            }
            (pos - len, pos)
        } else {
            if pos + len > self.input.len() {
                return Ok(None);
            }
            (pos, pos + len)
        };
        let a = &self.input[s..e];
        let b = &self.input[from..to];
        let eq = if self.p.flags.ignore_case {
            let u = self.p.flags.unicode;
            if u {
                let da = super::parse::decode_utf16(a);
                let db = super::parse::decode_utf16(b);
                da.len() == db.len()
                    && da.iter().zip(&db).all(|(&x, &y)| {
                        charset::canonicalize(x, true) == charset::canonicalize(y, true)
                    })
            } else {
                a.iter().zip(b).all(|(&x, &y)| {
                    charset::canonicalize(u32::from(x), false)
                        == charset::canonicalize(u32::from(y), false)
                })
            }
        } else {
            a == b
        };
        Ok(eq.then_some(if back { from } else { to }))
    }
}

fn pair(hi: u16, lo: u16) -> u32 {
    0x10000 + ((u32::from(hi) - 0xD800) << 10) + (u32::from(lo) - 0xDC00)
}
