//! Compiling and running source text at run time: scripts, direct and indirect `eval`,
//! and the `Function` constructor.

use super::bytecode::CodeKind;
use super::compile::{self, Mode};
use super::heap::Env;
use super::interp::Frame;
use super::ops::ErrorType;
use super::runtime::{JsResult, Runtime};
use super::value::{CodeRef, EnvRef, Value};
use crate::SyntaxError;

impl Runtime {
    /// Compile a classic script.
    pub(crate) fn compile_script(&mut self, src: &str) -> Result<CodeRef, SyntaxError> {
        compile::compile(self, src, Mode::Script)
    }

    /// Compile eval code; its private names must be declared by a class around `env`.
    fn compile_eval(
        &mut self,
        src: Value,
        strict: bool,
        ctx: u8,
        env: Option<EnvRef>,
    ) -> JsResult<Option<CodeRef>> {
        let Some(s) = src.as_string() else {
            return Ok(None);
        };
        self.ensure_can_compile_strings()?;
        let text = self.rust_string(s);
        match compile::compile_with_privates(self, &text, Mode::Eval { strict, ctx }) {
            Ok((c, privates)) => {
                for p in privates {
                    let n = self.heap.intern_str(&p);
                    if self.lookup_pseudo(env, n).is_none() {
                        return Err(self.throw(
                            ErrorType::Syntax,
                            &format!("Private field '{p}' must be declared in an enclosing class"),
                        ));
                    }
                }
                Ok(Some(c))
            }
            Err(e) => Err(self.throw(ErrorType::Syntax, &e.message)),
        }
    }

    /// Direct `eval(src)` from the current frame.
    pub(crate) fn direct_eval(&mut self, src: Value) -> JsResult<Value> {
        let Some(caller) = self.frames.last() else {
            return Ok(src);
        };
        let (strict, env, kind, this, nt, callee, caller_code) = (
            caller.strict,
            caller.env,
            caller.kind,
            caller.this,
            caller.new_target,
            caller.callee,
            caller.code,
        );
        let ctx = self.heap.code(caller_code).map_or(0, |c| c.eval_ctx);
        let Some(code) = self.compile_eval(src, strict, ctx, env)? else {
            return Ok(src);
        };
        let (this, nt) = if kind == CodeKind::Arrow {
            let this = match self.lookup_pseudo(env, self.names.this_) {
                Some(v) => v,
                None => Value::object(self.intr.global),
            };
            let nt = self
                .lookup_pseudo(env, self.names.new_target)
                .unwrap_or(Value::UNDEFINED);
            (this, nt)
        } else {
            (this, nt)
        };
        self.run_eval_code(code, env, this, nt, callee)
    }

    /// Indirect (global) eval.
    pub(crate) fn indirect_eval(&mut self, src: Value) -> JsResult<Value> {
        let Some(code) = self.compile_eval(src, false, 0, None)? else {
            return Ok(src);
        };
        let g = Value::object(self.intr.global);
        self.run_eval_code(code, None, g, Value::UNDEFINED, Value::UNDEFINED)
    }

    /// The value of a pseudo-binding (`this`, `new.target`) visible from `env`.
    fn lookup_pseudo(&self, env: Option<EnvRef>, name: super::value::StrRef) -> Option<Value> {
        let mut e = env;
        let mut guard = 0;
        while let Some(r) = e {
            guard += 1;
            if guard > 1_000_000 {
                return None;
            }
            match self.heap.env(r)? {
                Env::Decl {
                    parent,
                    slots,
                    desc,
                    ..
                } => {
                    if let Some(d) = desc {
                        let sd = self.heap.code(d.code)?.scopes.get(d.index as usize)?;
                        if let Some(i) = sd.slots.iter().position(|s| s.name == name) {
                            return slots.get(i).copied();
                        }
                    }
                    e = *parent;
                }
                Env::Object { parent, .. } => e = *parent,
            }
        }
        None
    }

    fn run_eval_code(
        &mut self,
        code: CodeRef,
        env: Option<EnvRef>,
        this: Value,
        new_target: Value,
        callee: Value,
    ) -> JsResult<Value> {
        if self.native_depth >= self.limits.max_native_depth {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let Some(c) = self.heap.code(code) else {
            return Err(self.type_error("invalid eval code"));
        };
        let nregs = c.nregs as usize;
        let ops = c.ops.clone();
        let strict = c.strict;
        if self.frames.len() >= self.limits.max_frames
            || self.stack.len() + nregs > self.limits.max_registers
        {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let base = self.stack.len();
        self.stack.resize(base + nregs, Value::UNDEFINED);
        self.frames.push(Frame {
            code,
            ops,
            pc: 0,
            base: base as u32,
            floor: base as u32,
            args_at: base as u32,
            argc: 0,
            env,
            env_depth: 0,
            this,
            new_target,
            callee,
            ret: 0,
            construct: false,
            entry: true,
            kind: CodeKind::Eval,
            strict,
            flavor: super::bytecode::Flavor::Normal,
            owner: None,
        });
        self.native_depth += 1;
        let r = self.run();
        self.suspended = None;
        self.native_depth -= 1;
        self.stack.truncate(base);
        r.map(|v| self.root(v))
    }

    /// Throw an `EvalError` if the host refuses compiling strings (CSP without
    /// `'unsafe-eval'`).
    fn ensure_can_compile_strings(&mut self) -> JsResult<()> {
        let allowed = self
            .host
            .state
            .as_mut()
            .is_none_or(|h| h.can_compile_strings());
        if allowed {
            Ok(())
        } else {
            Err(self.throw(
                ErrorType::Eval,
                "Refused to evaluate a string as JavaScript because 'unsafe-eval' is not an                  allowed source of script in the Content Security Policy",
            ))
        }
    }

    /// `CreateDynamicFunction` for `Function(...)`: parameters and body source.
    pub(crate) fn create_dynamic_function(
        &mut self,
        params: &str,
        body: &str,
        flavor: super::bytecode::Flavor,
    ) -> JsResult<Value> {
        self.ensure_can_compile_strings()?;
        let prefix = match flavor {
            super::bytecode::Flavor::Normal => "function",
            super::bytecode::Flavor::Generator => "function*",
            super::bytecode::Flavor::Async => "async function",
            super::bytecode::Flavor::AsyncGenerator => "async function*",
        };
        let src = format!(
            "({prefix} anonymous({params}
) {{
{body}
}})"
        );
        let limits = self.limits.parse;
        let ast = match crate::parse_script(&src, &limits) {
            Ok(a) => a,
            Err(e) => return Err(self.throw(ErrorType::Syntax, &e.message)),
        };
        // The source must be exactly one parenthesised function expression, so text in the
        // parameters or body cannot close the wrapper early.
        let ok = match ast.node(ast.root()).kind {
            crate::NodeKind::Program { body } => {
                let list = ast.list(body);
                list.len() == 1
                    && matches!(ast.node(list[0]).kind,
                        crate::NodeKind::ExpressionStatement { expr, .. }
                            if matches!(ast.node(expr).kind, crate::NodeKind::Function(_))
                                && ast.node(expr).span.start == 1
                                && ast.node(expr).span.end as usize == src.len() - 1)
            }
            _ => false,
        };
        if !ok {
            return Err(self.throw(ErrorType::Syntax, "Invalid function source"));
        }
        let code = match compile::compile_ast(self, &ast, &src, Mode::Script) {
            Ok(c) => c,
            Err(e) => return Err(self.throw(ErrorType::Syntax, &e.message)),
        };
        let v = self.run_script_code(code)?;
        Ok(self.root(v))
    }
}
