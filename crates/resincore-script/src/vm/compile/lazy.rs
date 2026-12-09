//! Lazy compilation of function bodies (phase-4 design §5.3, WP-VM2).
//!
//! The whole script is parsed (every early error is reported then) and analysed once; the
//! top-level code is emitted, while each nested function becomes a stub [`Code`] that has
//! everything needed to create a closure (name, length, kind, flavor, strictness, eval
//! context, source span) but no bytecode. The stub keeps a [`LazyFn`]: the function's node
//! and a shared [`LazyScript`] holding the tree and the scope analysis. The first call
//! emits the body with the same analysis eager compilation would use and replaces the
//! stub in place, so every closure of it sees the bytecode.
//!
//! The tree and analysis live as long as some stub of the script does: once every stub is
//! compiled or collected the last `Rc` goes and they are dropped. While alive their size
//! counts as heap bytes (once per script) so heap limits and GC pacing see them.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use super::scope::{Analysis, FuncId};
use super::{Fs, Unit};
use crate::ast::{Ast, NodeId, NodeKind};
use crate::vm::bytecode::CodeKind;
use crate::vm::runtime::Runtime;
use crate::vm::value::CodeRef;

/// Scope analysis and per-script emitter state that later compilations continue from.
pub(crate) struct Parked {
    pub(crate) an: Analysis,
    pub(crate) derived: HashSet<FuncId>,
}

/// One parsed script, module, eval or `Function` body whose functions compile lazily.
pub(crate) struct LazyScript {
    pub(crate) ast: Ast,
    pub(crate) source: Rc<str>,
    pub(crate) module: u32,
    /// `None` while a compilation of this script runs (it holds the state).
    pub(crate) state: RefCell<Option<Parked>>,
    /// Estimated bytes of the tree and the analysis (set when parked).
    pub(crate) bytes: Cell<usize>,
}

impl LazyScript {
    pub(crate) fn new(mut ast: Ast, source: Rc<str>, module: u32) -> LazyScript {
        // The tree may outlive the compilation: give back the parser's spare capacity.
        ast.shrink_to_fit();
        LazyScript {
            ast,
            source,
            module,
            state: RefCell::new(None),
            bytes: Cell::new(0),
        }
    }

    /// Store the analysis for later compilations when some stub refers to this script, and
    /// charge the heap for what stays alive.
    pub(crate) fn park(
        self: &Rc<Self>,
        rt: &mut Runtime,
        mut an: Analysis,
        derived: HashSet<FuncId>,
    ) {
        if Rc::strong_count(self) > 1 {
            an.shrink_to_fit();
            let bytes = self.ast.approx_bytes() + an.approx_bytes();
            self.bytes.set(bytes);
            self.state.replace(Some(Parked { an, derived }));
            rt.heap.charge(bytes);
        }
    }
}

/// What a stub needs to compile its body later.
pub(crate) struct LazyFn {
    pub(crate) script: Rc<LazyScript>,
    pub(crate) node: NodeId,
    pub(crate) func: FuncId,
    /// Emitter recursion depth where the function's body starts.
    pub(crate) depth: u32,
    /// Name for an anonymous function that is the whole expression body (class fields).
    pub(crate) body_hint: Option<Vec<u16>>,
}

/// Compile the body of stub `c` if it is one. `Err` carries a `SyntaxError` message (an
/// implementation limit the body exceeds); the code then stays uncallable.
pub(crate) fn ensure_compiled(rt: &mut Runtime, c: CodeRef) -> Result<(), String> {
    let Some(code) = rt.heap.codes.get_mut(c.0) else {
        return Ok(());
    };
    let Some(lazy) = code.lazy.take() else {
        return Ok(());
    };
    let (kind, flavor, strict, eval_ctx, name, length) = (
        code.kind,
        code.flavor,
        code.strict,
        code.eval_ctx,
        code.name,
        code.length,
    );
    let LazyFn {
        script,
        node,
        func,
        depth,
        body_hint,
    } = *lazy;
    let parked = script.state.borrow_mut().take();
    let Some(Parked { an, derived }) = parked else {
        mark_unsupported(rt, c);
        return Err("function could not be compiled".into());
    };
    let NodeKind::Function(f) = script.ast.node(node).kind else {
        script.state.replace(Some(Parked { an, derived }));
        mark_unsupported(rt, c);
        return Err("function could not be compiled".into());
    };
    let mut u = Unit {
        rt,
        ast: &script.ast,
        an,
        source: Rc::clone(&script.source),
        fs: Fs::new(0, kind, strict, 0),
        err: None,
        depth,
        derived,
        body_hint,
        synth_init: false,
        module: script.module,
        script: Some(Rc::clone(&script)),
    };
    let built = u.function_code(node, &f, func, kind, flavor, strict, eval_ctx, name, length);
    let err = u.err.take();
    let Unit {
        rt, an, derived, ..
    } = u;
    script.state.replace(Some(Parked { an, derived }));
    if let Some(e) = err {
        mark_unsupported(rt, c);
        return Err(e.message.to_string());
    }
    rt.heap.charge(built.approx_bytes());
    if let Some(slot) = rt.heap.codes.get_mut(c.0) {
        let source = slot.source.take();
        *slot = built;
        slot.source = source;
    }
    Ok(())
}

fn mark_unsupported(rt: &mut Runtime, c: CodeRef) {
    if let Some(code) = rt.heap.codes.get_mut(c.0) {
        code.kind = CodeKind::Unsupported;
    }
}
