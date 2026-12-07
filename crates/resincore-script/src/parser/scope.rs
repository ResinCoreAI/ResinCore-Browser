//! Declaration tracking for the redeclaration early errors (ECMA-262 §14, §15; Annex B.3.2–B.3.5).

use std::collections::HashSet;

use super::{PResult, Parser};
use crate::ast::Name;

pub(super) const TOP: u8 = 1;
pub(super) const FUNCTION: u8 = 2;
pub(super) const SIMPLE_CATCH: u8 = 4;

/// How a name is declared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Bind {
    /// `var`, parameters, and functions where they are var-scoped.
    Var,
    /// `let`, `const`, `class`, imports, strict/generator/async block functions.
    Lexical,
    /// Sloppy-mode plain function declaration (Annex B duplicates allowed in blocks).
    Function,
    /// The single identifier of `catch (e)`.
    SimpleCatch,
}

#[derive(Debug, Default)]
pub(super) struct Scope {
    flags: u8,
    var: HashSet<Name>,
    lexical: HashSet<Name>,
    functions: HashSet<Name>,
    catch_name: Option<Name>,
}

impl Parser<'_> {
    pub(super) fn enter_scope(&mut self, flags: u8) {
        let mut s = self.scope_pool.pop().unwrap_or_default();
        s.flags = flags;
        self.scopes.push(s);
    }

    pub(super) fn exit_scope(&mut self) {
        if let Some(mut s) = self.scopes.pop() {
            s.var.clear();
            s.lexical.clear();
            s.functions.clear();
            s.catch_name = None;
            self.scope_pool.push(s);
        }
    }

    fn functions_are_var(&self, s: &Scope) -> bool {
        s.flags & FUNCTION != 0 || (!self.module && s.flags & TOP != 0)
    }

    pub(super) fn declare(&mut self, name: Name, bind: Bind, at: u32) -> PResult<()> {
        let module = self.module;
        let redeclared = match bind {
            Bind::Lexical => {
                let Some(s) = self.scopes.last_mut() else {
                    return Ok(());
                };
                let r = s.lexical.contains(&name)
                    || s.functions.contains(&name)
                    || s.var.contains(&name);
                s.lexical.insert(name);
                r
            }
            Bind::SimpleCatch => {
                if let Some(s) = self.scopes.last_mut() {
                    s.lexical.insert(name);
                    s.catch_name = Some(name);
                }
                false
            }
            Bind::Function => {
                let Some(s) = self.scopes.last() else {
                    return Ok(());
                };
                let as_var = self.functions_are_var(s);
                let r = if as_var {
                    s.lexical.contains(&name)
                } else {
                    s.lexical.contains(&name) || s.var.contains(&name)
                };
                if let Some(s) = self.scopes.last_mut() {
                    s.functions.insert(name);
                }
                r
            }
            Bind::Var => {
                let mut r = false;
                for i in (0..self.scopes.len()).rev() {
                    let s = &self.scopes[i];
                    let as_var = s.flags & FUNCTION != 0 || (!module && s.flags & TOP != 0);
                    if s.lexical.contains(&name)
                        && !(s.flags & SIMPLE_CATCH != 0 && s.catch_name == Some(name))
                    {
                        r = true;
                    }
                    if !as_var && s.functions.contains(&name) {
                        r = true;
                    }
                    let stop = s.flags & (FUNCTION | TOP) != 0;
                    self.scopes[i].var.insert(name);
                    if stop {
                        break;
                    }
                }
                r
            }
        };
        if redeclared {
            return self.err("identifier has already been declared", at);
        }
        Ok(())
    }

    /// Do function declarations in the innermost scope bind like `var`?
    pub(super) fn innermost_is_var_scope(&self) -> bool {
        self.scopes
            .last()
            .is_some_and(|s| self.functions_are_var(s))
    }

    /// Is `name` declared at the top level (module export checks)?
    pub(super) fn declared_at_top(&self, name: Name) -> bool {
        self.scopes.first().is_some_and(|s| {
            s.var.contains(&name) || s.lexical.contains(&name) || s.functions.contains(&name)
        })
    }
}
