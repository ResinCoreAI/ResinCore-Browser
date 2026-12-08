//! Syntax tree → backtracking program.

use super::charset::{self, CharSet};
use super::parse::Node;
use super::{Flags, MAX_INSNS};

/// One instruction. `back` instructions read the character before the position and move
/// left (lookbehind bodies are compiled right to left).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Insn {
    /// One character equal to `c` (after `Canonicalize` when `icase`).
    Char {
        c: u32,
        icase: bool,
        back: bool,
    },
    /// One character in set `set` (inverted when `invert`).
    Set {
        set: u32,
        invert: bool,
        back: bool,
    },
    /// Any character but a line terminator.
    Dot {
        back: bool,
    },
    /// Any character.
    Any {
        back: bool,
    },
    Start,
    End,
    WordBoundary {
        negate: bool,
    },
    /// Try `next` first; on failure continue at `alt`.
    Split {
        next: u32,
        alt: u32,
    },
    Jmp(u32),
    /// Capture slot `slot` = position.
    Save(u32),
    /// Clear capture slots `from..to`.
    Reset {
        from: u32,
        to: u32,
    },
    BackRef {
        group: u32,
        back: bool,
    },
    /// Loop counter `reg` = 0.
    LoopInit(u32),
    /// Loop head: enter the body at `pc + 1` or leave at `exit`.
    LoopHead {
        reg: u32,
        min: u32,
        max: u32,
        greedy: bool,
        exit: u32,
    },
    /// Remember the position at the start of an iteration.
    LoopPos(u32),
    /// End of an iteration: fail if it matched nothing once `min` was reached, else count it
    /// and jump to the head at `head`.
    LoopTail {
        reg: u32,
        min: u32,
        head: u32,
    },
    /// Greedy or lazy repetition of one single-character instruction at `pc + 1`, then
    /// continue at `pc + 2`.
    Star {
        min: u32,
        max: u32,
        greedy: bool,
    },
    /// Lookaround: body at `pc + 1` ending in `LookEnd`, continuation at `next`.
    Look {
        negate: bool,
        next: u32,
    },
    LookEnd,
    Match,
}

pub(crate) struct Program {
    pub(crate) insns: Vec<Insn>,
    pub(crate) sets: Vec<CharSet>,
    /// Capture slots: 2 per group, group 0 included.
    pub(crate) slots: u32,
    /// Loop registers.
    pub(crate) regs: u32,
    pub(crate) flags: Flags,
    /// First character of every match, when known (for a quick scan).
    pub(crate) first_char: Option<u32>,
}

struct Compiler {
    insns: Vec<Insn>,
    sets: Vec<CharSet>,
    regs: u32,
    flags: Flags,
}

pub(crate) fn compile(node: &Node, groups: u32, flags: Flags) -> Result<Program, String> {
    let mut c = Compiler {
        insns: Vec::new(),
        sets: Vec::new(),
        regs: 0,
        flags,
    };
    c.emit(Insn::Save(0))?;
    c.node(node, false)?;
    c.emit(Insn::Save(1))?;
    c.emit(Insn::Match)?;
    let first_char = if flags.ignore_case {
        None
    } else {
        first_char(node)
    };
    Ok(Program {
        insns: c.insns,
        sets: c.sets,
        slots: (groups + 1) * 2,
        regs: c.regs,
        flags,
        first_char,
    })
}

fn first_char(node: &Node) -> Option<u32> {
    match node {
        Node::Char(c) => Some(*c),
        Node::Seq(v) => v.first().and_then(first_char),
        Node::Group(_, b) => first_char(b),
        Node::Repeat { body, min, .. } if *min > 0 => first_char(body),
        _ => None,
    }
}

impl Compiler {
    fn emit(&mut self, i: Insn) -> Result<u32, String> {
        if self.insns.len() >= MAX_INSNS {
            return Err("regular expression too large".into());
        }
        self.insns.push(i);
        Ok((self.insns.len() - 1) as u32)
    }

    fn pc(&self) -> u32 {
        self.insns.len() as u32
    }

    fn patch(&mut self, at: u32, target: u32) {
        match &mut self.insns[at as usize] {
            Insn::Split { alt, .. } => *alt = target,
            Insn::Jmp(t) => *t = target,
            Insn::LoopHead { exit, .. } => *exit = target,
            Insn::Look { next, .. } => *next = target,
            _ => {}
        }
    }

    fn add_set(&mut self, s: CharSet) -> u32 {
        self.sets.push(s);
        (self.sets.len() - 1) as u32
    }

    fn node(&mut self, n: &Node, back: bool) -> Result<(), String> {
        let icase = self.flags.ignore_case;
        let unicode = self.flags.unicode;
        match n {
            Node::Empty => {}
            Node::Char(c) => {
                let c = if icase {
                    charset::canonicalize(*c, unicode)
                } else {
                    *c
                };
                self.emit(Insn::Char { c, icase, back })?;
            }
            Node::Dot => {
                if self.flags.dot_all {
                    self.emit(Insn::Any { back })?;
                } else {
                    self.emit(Insn::Dot { back })?;
                }
            }
            Node::Class(set, invert) => {
                let s = if icase {
                    set.canonicalize(unicode)
                } else {
                    set.clone()
                };
                let set = self.add_set(s);
                self.emit(Insn::Set {
                    set,
                    invert: *invert,
                    back,
                })?;
            }
            Node::Seq(v) => {
                if back {
                    for x in v.iter().rev() {
                        self.node(x, back)?;
                    }
                } else {
                    for x in v {
                        self.node(x, back)?;
                    }
                }
            }
            Node::Alt(v) => {
                let mut jumps = Vec::new();
                for (i, x) in v.iter().enumerate() {
                    if i + 1 < v.len() {
                        let split = self.emit(Insn::Split { next: 0, alt: 0 })?;
                        if let Insn::Split { next, .. } = &mut self.insns[split as usize] {
                            *next = split + 1;
                        }
                        self.node(x, back)?;
                        jumps.push(self.emit(Insn::Jmp(0))?);
                        let here = self.pc();
                        self.patch(split, here);
                    } else {
                        self.node(x, back)?;
                    }
                }
                let end = self.pc();
                for j in jumps {
                    self.patch(j, end);
                }
            }
            Node::Group(cap, body) => match cap {
                Some(g) => {
                    let (open, close) = if back {
                        (g * 2 + 1, g * 2)
                    } else {
                        (g * 2, g * 2 + 1)
                    };
                    self.emit(Insn::Save(open))?;
                    self.node(body, back)?;
                    self.emit(Insn::Save(close))?;
                }
                None => self.node(body, back)?,
            },
            Node::Start => {
                self.emit(Insn::Start)?;
            }
            Node::End => {
                self.emit(Insn::End)?;
            }
            Node::WordBoundary(negate) => {
                self.emit(Insn::WordBoundary { negate: *negate })?;
            }
            Node::BackRef(g) => {
                self.emit(Insn::BackRef { group: *g, back })?;
            }
            Node::NamedRef(_) => return Err("unresolved named reference".into()),
            Node::Look {
                ahead,
                negate,
                body,
            } => {
                let at = self.emit(Insn::Look {
                    negate: *negate,
                    next: 0,
                })?;
                self.node(body, !*ahead)?;
                self.emit(Insn::LookEnd)?;
                let here = self.pc();
                self.patch(at, here);
            }
            Node::Repeat {
                body,
                min,
                max,
                greedy,
                first_cap,
                end_cap,
            } => {
                let max = max.unwrap_or(u32::MAX);
                if max == 0 {
                    return Ok(());
                }
                if *min == 1 && max == 1 {
                    return self.node(body, back);
                }
                if first_cap == end_cap && is_single(body) {
                    self.emit(Insn::Star {
                        min: *min,
                        max,
                        greedy: *greedy,
                    })?;
                    let before = self.insns.len();
                    self.node(body, back)?;
                    if self.insns.len() != before + 1 {
                        return Err("internal: single-character body".into());
                    }
                    return Ok(());
                }
                let reg = self.regs;
                self.regs += 1;
                self.emit(Insn::LoopInit(reg))?;
                let head = self.emit(Insn::LoopHead {
                    reg,
                    min: *min,
                    max,
                    greedy: *greedy,
                    exit: 0,
                })?;
                self.emit(Insn::LoopPos(reg))?;
                if first_cap < end_cap {
                    self.emit(Insn::Reset {
                        from: first_cap * 2,
                        to: end_cap * 2,
                    })?;
                }
                self.node(body, back)?;
                self.emit(Insn::LoopTail {
                    reg,
                    min: *min,
                    head,
                })?;
                let here = self.pc();
                self.patch(head, here);
            }
        }
        Ok(())
    }
}

/// Whether `n` compiles to one single-character instruction.
fn is_single(n: &Node) -> bool {
    match n {
        Node::Char(_) | Node::Dot | Node::Class(..) => true,
        Node::Group(None, b) => is_single(b),
        _ => false,
    }
}
