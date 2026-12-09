//! Compiling module code (phase-4 design §22, WP-B3): the module body becomes one code
//! object that runs in an environment the module record supplies. Called with a true
//! `new.target` it instantiates (hoisted functions, `var`s); called with a false one it
//! evaluates the body. The static import/export entries go to the [`ModuleInfo`].

use std::collections::HashSet;
use std::rc::Rc;

use super::lazy::LazyScript;
use super::scope::{self, Analysis, BKind, BName, Mode};
use super::{Fs, Unit};
use crate::ast::{Ast, NodeId, NodeKind};
use crate::vm::bytecode::{CodeKind, Op};
use crate::vm::runtime::Runtime;
use crate::vm::value::{CodeRef, Value};
use crate::{ErrorKind, SyntaxError};

/// One import binding: `import { name as local }`, `import local`, `import * as local`.
#[derive(Clone, Debug)]
pub(crate) struct ImportEntry {
    /// Index into [`ModuleInfo::requests`].
    pub(crate) req: u32,
    /// Imported name; `None` for a namespace import.
    pub(crate) name: Option<String>,
    /// Environment slot of the local binding.
    pub(crate) slot: u16,
}

/// `export { name as export } from "m"` (`import` `None`: `export * as export from "m"`).
#[derive(Clone, Debug)]
pub(crate) struct IndirectExport {
    pub(crate) export: String,
    pub(crate) req: u32,
    pub(crate) import: Option<String>,
}

/// The static shape of a module.
#[derive(Clone, Debug, Default)]
pub(crate) struct ModuleInfo {
    /// Requested specifiers, in source order, without duplicates.
    pub(crate) requests: Vec<String>,
    pub(crate) imports: Vec<ImportEntry>,
    /// Exported name and the environment slot of the local binding.
    pub(crate) local_exports: Vec<(String, u16)>,
    pub(crate) indirect_exports: Vec<IndirectExport>,
    /// `export * from "m"`: request indices.
    pub(crate) star_exports: Vec<u32>,
    /// Environment slots of the module scope.
    pub(crate) nslots: u16,
    /// Scope descriptor of the module environment in the code.
    pub(crate) desc: u32,
}

/// Parse and compile module source text; the code belongs to module `module`.
pub(crate) fn compile_module(
    rt: &mut Runtime,
    src: &str,
    module: u32,
) -> Result<(CodeRef, ModuleInfo), SyntaxError> {
    let limits = rt.limits.parse;
    let ast = crate::parse_module(src, &limits)?;
    let an = scope::analyze(&ast, Mode::Module);
    let mut info = module_info(&ast, &an);
    let source: Rc<str> = Rc::from(src);
    let script = Rc::new(LazyScript::new(ast, Rc::clone(&source), module));
    let mut u = Unit {
        rt,
        ast: &script.ast,
        an,
        source,
        fs: Fs::new(0, CodeKind::Module, true, 0),
        err: None,
        depth: 0,
        derived: HashSet::new(),
        body_hint: None,
        synth_init: false,
        module,
        script: Some(Rc::clone(&script)),
    };
    info.desc = u.module_top_level();
    info.nslots = u.scope(0).nslots;
    if let Some(e) = u.err.take() {
        return Err(e);
    }
    let code = u.finish_code(Value::UNDEFINED, 0, 0, false, None);
    if let Some(e) = u.err.take() {
        return Err(e);
    }
    let Unit {
        rt, an, derived, ..
    } = u;
    script.park(rt, an, derived);
    Ok((code, info))
}

fn string_of(ast: &Ast, n: NodeId) -> String {
    match ast.node(n).kind {
        NodeKind::String(s) => String::from_utf16_lossy(ast.string(s)),
        _ => String::new(),
    }
}

fn slot_of(an: &Analysis, name: BName) -> Option<u16> {
    let sc = an.scopes.first()?;
    let i = sc.find(name)?;
    Some(sc.bindings[i as usize].slot)
}

/// Names bound by a declaration pattern.
fn bound_names(ast: &Ast, target: NodeId, out: &mut Vec<crate::ast::Name>) {
    let mut stack = vec![target];
    while let Some(t) = stack.pop() {
        match ast.node(t).kind {
            NodeKind::Identifier { name } => out.push(name),
            NodeKind::ArrayPattern { elements } => stack.extend(ast.list(elements).iter().rev()),
            NodeKind::ObjectPattern { properties } => {
                stack.extend(ast.list(properties).iter().rev())
            }
            NodeKind::Property { value, .. } => stack.push(value),
            NodeKind::AssignPattern { target, .. } => stack.push(target),
            NodeKind::Rest { argument } => stack.push(argument),
            _ => {}
        }
    }
}

fn module_info(ast: &Ast, an: &Analysis) -> ModuleInfo {
    let mut info = ModuleInfo::default();
    let NodeKind::Program { body } = ast.node(ast.root()).kind else {
        return info;
    };
    let req = |info: &mut ModuleInfo, src: NodeId| -> u32 {
        let s = string_of(ast, src);
        match info.requests.iter().position(|r| *r == s) {
            Some(i) => i as u32,
            None => {
                info.requests.push(s);
                (info.requests.len() - 1) as u32
            }
        }
    };
    // Import entries first: local re-exports of imports need them.
    let mut import_locals: Vec<(crate::ast::Name, usize)> = Vec::new();
    for &st in ast.list(body) {
        if let NodeKind::Import { specifiers, source } = ast.node(st).kind {
            let r = req(&mut info, source);
            for &sp in ast.list(specifiers) {
                let (local, name) = match ast.node(sp).kind {
                    NodeKind::ImportSpecifier { imported, local } => {
                        (local, Some(ast.name(imported).to_string()))
                    }
                    NodeKind::ImportDefault { local } => (local, Some("default".to_string())),
                    NodeKind::ImportNamespace { local } => (local, None),
                    _ => continue,
                };
                let NodeKind::Identifier { name: ln } = ast.node(local).kind else {
                    continue;
                };
                let Some(slot) = slot_of(an, BName::Id(ln)) else {
                    continue;
                };
                import_locals.push((ln, info.imports.len()));
                info.imports.push(ImportEntry { req: r, name, slot });
            }
        } else if let NodeKind::ExportNamed {
            source: Some(source),
            ..
        }
        | NodeKind::ExportAll { source, .. } = ast.node(st).kind
        {
            // Requests keep source order across imports and re-exports.
            req(&mut info, source);
        }
    }
    for &st in ast.list(body) {
        match ast.node(st).kind {
            NodeKind::ExportNamed {
                declaration: Some(d),
                ..
            } => {
                let mut names = Vec::new();
                match ast.node(d).kind {
                    NodeKind::VarDecl { declarators, .. } => {
                        for &dc in ast.list(declarators) {
                            if let NodeKind::Declarator { target, .. } = ast.node(dc).kind {
                                bound_names(ast, target, &mut names);
                            }
                        }
                    }
                    NodeKind::Function(f) => {
                        if let Some(id) = f.id {
                            bound_names(ast, id, &mut names);
                        }
                    }
                    NodeKind::Class(c) => {
                        if let Some(id) = c.id {
                            bound_names(ast, id, &mut names);
                        }
                    }
                    _ => {}
                }
                for n in names {
                    if let Some(slot) = slot_of(an, BName::Id(n)) {
                        info.local_exports.push((ast.name(n).to_string(), slot));
                    }
                }
            }
            NodeKind::ExportNamed {
                declaration: None,
                specifiers,
                source,
            } => {
                let r = source.map(|s| req(&mut info, s));
                for &sp in ast.list(specifiers) {
                    let NodeKind::ExportSpecifier { local, exported } = ast.node(sp).kind else {
                        continue;
                    };
                    let export = ast.name(exported).to_string();
                    if let Some(r) = r {
                        info.indirect_exports.push(IndirectExport {
                            export,
                            req: r,
                            import: Some(ast.name(local).to_string()),
                        });
                        continue;
                    }
                    let imported = import_locals
                        .iter()
                        .find(|(n, _)| *n == local)
                        .map(|&(_, i)| info.imports[i].clone());
                    match imported {
                        // A re-exported import (a namespace import re-exports like
                        // `export * as name from`).
                        Some(ImportEntry { req, name, .. }) => {
                            info.indirect_exports.push(IndirectExport {
                                export,
                                req,
                                import: name,
                            })
                        }
                        _ => {
                            if let Some(slot) = slot_of(an, BName::Id(local)) {
                                info.local_exports.push((export, slot));
                            }
                        }
                    }
                }
            }
            NodeKind::ExportDefault { value } => {
                let slot = match scope::default_binding_kind(ast, value) {
                    Some(_) => slot_of(an, BName::Default),
                    None => {
                        let id = match ast.node(value).kind {
                            NodeKind::Function(f) => f.id,
                            NodeKind::Class(c) => c.id,
                            _ => None,
                        };
                        match id.map(|i| ast.node(i).kind) {
                            Some(NodeKind::Identifier { name }) => slot_of(an, BName::Id(name)),
                            _ => None,
                        }
                    }
                };
                if let Some(slot) = slot {
                    info.local_exports.push(("default".to_string(), slot));
                }
            }
            NodeKind::ExportAll { exported, source } => {
                let r = req(&mut info, source);
                match exported {
                    Some(e) => info.indirect_exports.push(IndirectExport {
                        export: ast.name(e).to_string(),
                        req: r,
                        import: None,
                    }),
                    None => info.star_exports.push(r),
                }
            }
            _ => {}
        }
    }
    info
}

impl Unit<'_> {
    /// Emit the module body; returns the descriptor index of the module scope.
    fn module_top_level(&mut self) -> u32 {
        let root = self.ast.root();
        let NodeKind::Program { body } = self.ast.node(root).kind else {
            self.fail(ErrorKind::Syntax, "invalid module");
            return 0;
        };
        let body: Vec<NodeId> = self.ast.list(body).to_vec();
        // The environment comes from the module record: no `PushEnv`.
        self.fs.cur_scope = 0;
        let desc = self.desc_index(0);
        let m = self.mark();
        let t = self.reg();
        self.emit(Op::NewTarget { dst: t });
        let body_l = self.label();
        self.jmp_false(t, body_l);
        // Instantiation.
        self.init_pseudo(0, false);
        self.init_vars(0);
        self.hoist_functions(&body);
        for &st in &body {
            let NodeKind::ExportDefault { value } = self.ast.node(st).kind else {
                continue;
            };
            if scope::default_binding_kind(self.ast, value) != Some(BKind::Func) {
                continue;
            }
            let Some(i) = self.scope(0).find(BName::Default) else {
                continue;
            };
            self.fs.hoisted.insert(value);
            let name: Vec<u16> = "default".encode_utf16().collect();
            let idx = self.function_child(value, None, Some(name));
            self.emit(Op::Closure { dst: t, idx });
            self.write_binding(0, i, None, t, true);
        }
        self.emit(Op::Undef { dst: t });
        self.emit(Op::Ret { src: t });
        // Evaluation.
        self.place(body_l);
        self.release(m);
        for &s in &body {
            self.stmt(s);
        }
        let m = self.mark();
        let r = self.reg();
        self.emit(Op::Undef { dst: r });
        self.emit(Op::Ret { src: r });
        self.release(m);
        desc
    }

    /// `export default <value>` in the body.
    pub(super) fn export_default(&mut self, value: NodeId) {
        match scope::default_binding_kind(self.ast, value) {
            None => self.stmt(value),
            Some(BKind::Func) => {}
            Some(_) => {
                let Some(i) = self.scope(0).find(BName::Default) else {
                    return;
                };
                let m = self.mark();
                let t = self.reg();
                let name: Vec<u16> = "default".encode_utf16().collect();
                self.expr_named(value, t, Some(&name));
                self.write_binding(0, i, Some(value), t, true);
                self.release(m);
            }
        }
    }
}
