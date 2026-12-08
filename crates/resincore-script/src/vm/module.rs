//! ES modules (phase-4 design §22, WP-B3): the module map, loading through the host hook,
//! linking, evaluation, namespace objects, `import()` and `import.meta`.
//!
//! Loading is asynchronous like the WP-W0 contract: the engine asks the host to resolve a
//! specifier ([`HostState::resolve_module`]) and to load a module
//! ([`HostState::load_module`]); the host answers at once or later through
//! [`Runtime::provide_module`]. The engine never touches the filesystem.
//!
//! Each module body is one code object run in an environment the record owns: once with a
//! true `new.target` to instantiate (hoisted functions, `var`s), once with a false one to
//! evaluate. An import binding's slot holds an import cell (module and slot of the
//! exported binding) that `GetImport` reads through, so imports are live.
//!
//! Top-level `await` is not supported (the parser rejects it).

use std::collections::HashMap;
use std::rc::Rc;

use super::bytecode::{CodeKind, Flavor, NONE};
use super::compile::module::{ModuleInfo, compile_module};
use super::heap::{Env, ObjClass, Prop, PropKey, ScopeDescRef};
use super::host::HostState;
use super::interp::Frame;
use super::object::{Desc, same_value};
use super::ops::ErrorType;
use super::runtime::{Abrupt, EvalError, Job, JsResult, Runtime};
use super::value::{CodeRef, EnvRef, ObjRef, StrRef, Value};

/// Most modules one runtime keeps.
const MAX_MODULES: usize = 10_000;
/// Deepest `export *` chain followed while resolving an export (the walks over the module
/// graph use work lists on the heap, never native recursion).
const MAX_MODULE_DEPTH: u32 = 1_000;

/// The host's answer to [`HostState::load_module`].
#[derive(Debug, Clone)]
pub enum ModuleSource {
    /// The host delivers the source later with [`Runtime::provide_module`].
    Pending,
    /// The module source text.
    Ready(String),
    /// The module cannot be loaded (the message becomes a `TypeError`).
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Fetching,
    Unlinked,
    Linking,
    Linked,
    Evaluating,
    Evaluated,
}

/// What an exported name resolves to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Resolution {
    Binding(u32, u16),
    Namespace(u32),
    Null,
    Ambiguous,
}

/// A binding of a namespace object.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NsBinding {
    Slot(u32, u16),
    Namespace(u32),
}

pub(crate) struct ModuleRecord {
    key: String,
    state: State,
    code: Option<CodeRef>,
    info: Rc<ModuleInfo>,
    /// Module of each request ([`NONE`] until resolved).
    resolved: Vec<u32>,
    /// Why the module (or one of its requests) cannot be loaded.
    load_error: Option<(ErrorType, String)>,
    env: Option<EnvRef>,
    namespace: Option<ObjRef>,
    ns_names: Vec<StrRef>,
    ns_bindings: Vec<NsBinding>,
    meta: Option<ObjRef>,
    error: Option<Value>,
    dfs_index: u32,
    dfs_anc: u32,
}

enum LoaderKind {
    Top,
    Dynamic(ObjRef),
}

struct Loader {
    root: u32,
    kind: LoaderKind,
}

enum GraphStatus {
    Pending,
    Failed(u32),
    Ready,
}

/// The module map of a runtime.
#[derive(Default)]
pub(crate) struct Modules {
    records: Vec<ModuleRecord>,
    by_key: HashMap<String, u32>,
    loaders: Vec<Loader>,
    /// Sources that arrived and wait to be compiled.
    arrived: Vec<(u32, Result<String, String>)>,
    pumping: bool,
    /// Errors of top-level module graphs, for the embedder call that is running.
    top_errors: Vec<Value>,
}

impl Modules {
    /// Visit every value the module map keeps alive.
    #[allow(clippy::type_complexity)]
    pub(crate) fn roots(&self) -> (Vec<CodeRef>, Vec<EnvRef>, Vec<Value>, Vec<StrRef>) {
        let (mut codes, mut envs, mut values, mut strings) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut code = |c| codes.push(c);
        let mut env = |e| envs.push(e);
        let mut value = |v| values.push(v);
        let mut string = |s| strings.push(s);
        for r in &self.records {
            if let Some(c) = r.code {
                code(c);
            }
            if let Some(e) = r.env {
                env(e);
            }
            for o in [r.namespace, r.meta].into_iter().flatten() {
                value(Value::object(o));
            }
            if let Some(e) = r.error {
                value(e);
            }
            for &s in &r.ns_names {
                string(s);
            }
        }
        for l in &self.loaders {
            if let LoaderKind::Dynamic(p) = l.kind {
                value(Value::object(p));
            }
        }
        for &v in &self.top_errors {
            value(v);
        }
        (codes, envs, values, strings)
    }
}

impl Runtime {
    // ---- embedder API ----

    /// Load `src` as the module `key` and evaluate it once its imports are available
    /// (at once when the host answers every load synchronously, otherwise on a later
    /// [`Runtime::provide_module`]). Returns the first error of a module graph that
    /// finished during the call.
    pub fn eval_module(&mut self, key: &str, src: &str) -> Result<(), EvalError> {
        self.interrupt
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.steps = 0;
        let r = self.eval_module_inner(key, src);
        self.scope_roots.clear();
        self.finish_modules(r)
    }

    /// Deliver the source (or the load failure) of module `key` that the host started
    /// loading with [`HostState::load_module`].
    pub fn provide_module(
        &mut self,
        key: &str,
        source: Result<&str, &str>,
    ) -> Result<(), EvalError> {
        self.interrupt
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.steps = 0;
        let r = self.provide_module_inner(key, source);
        self.scope_roots.clear();
        self.finish_modules(r)
    }

    fn finish_modules(&mut self, r: JsResult<()>) -> Result<(), EvalError> {
        let r = match r {
            Ok(()) => match self.modules.top_errors.first() {
                Some(&e) => Err(Abrupt::Throw(e)),
                None => Ok(()),
            },
            Err(e) => Err(e),
        };
        let r = match r {
            Err(Abrupt::Throw(v)) => {
                self.scope_roots.push(v);
                let message = self.describe_exception(v);
                Err(EvalError::Thrown { value: v, message })
            }
            Err(Abrupt::Terminate(t)) => {
                self.jobs.clear();
                Err(EvalError::Terminated(t))
            }
            Ok(()) => Ok(()),
        };
        self.modules.top_errors.clear();
        r
    }

    fn eval_module_inner(&mut self, key: &str, src: &str) -> JsResult<()> {
        let id = match self.modules.by_key.get(key) {
            Some(&id) => id,
            None => {
                let Some(id) = self.new_module_record(key) else {
                    return Err(self.range_error("Too many modules"));
                };
                id
            }
        };
        if self.modules.records[id as usize].state == State::Fetching {
            self.modules.arrived.push((id, Ok(src.to_string())));
        }
        self.modules.loaders.push(Loader {
            root: id,
            kind: LoaderKind::Top,
        });
        self.pump_modules()?;
        self.run_jobs_inner()
    }

    fn provide_module_inner(&mut self, key: &str, source: Result<&str, &str>) -> JsResult<()> {
        let Some(&id) = self.modules.by_key.get(key) else {
            return Ok(());
        };
        if self.modules.records[id as usize].state != State::Fetching
            || self.modules.arrived.iter().any(|(m, _)| *m == id)
        {
            return Ok(());
        }
        self.modules
            .arrived
            .push((id, source.map(str::to_string).map_err(str::to_string)));
        self.pump_modules()?;
        self.run_jobs_inner()
    }

    // ---- loading ----

    fn new_module_record(&mut self, key: &str) -> Option<u32> {
        if self.modules.records.len() >= MAX_MODULES {
            return None;
        }
        let id = self.modules.records.len() as u32;
        self.modules.records.push(ModuleRecord {
            key: key.to_string(),
            state: State::Fetching,
            code: None,
            info: Rc::new(ModuleInfo::default()),
            resolved: Vec::new(),
            load_error: None,
            env: None,
            namespace: None,
            ns_names: Vec::new(),
            ns_bindings: Vec::new(),
            meta: None,
            error: None,
            dfs_index: 0,
            dfs_anc: 0,
        });
        self.modules.by_key.insert(key.to_string(), id);
        Some(id)
    }

    fn host(&mut self) -> Option<&mut Box<dyn HostState>> {
        self.host.state.as_mut()
    }

    /// The module for `key`, asking the host to load it when it is new.
    fn request_module(&mut self, key: &str) -> Option<u32> {
        if let Some(&id) = self.modules.by_key.get(key) {
            return Some(id);
        }
        let id = self.new_module_record(key)?;
        let src = match self.host() {
            Some(h) => h.load_module(key),
            None => ModuleSource::Failed("module loading is not supported".to_string()),
        };
        match src {
            ModuleSource::Pending => {}
            ModuleSource::Ready(s) => self.modules.arrived.push((id, Ok(s))),
            ModuleSource::Failed(m) => self.modules.arrived.push((id, Err(m))),
        }
        Some(id)
    }

    fn resolve_specifier(
        &mut self,
        specifier: &str,
        referrer: Option<&str>,
    ) -> Result<String, String> {
        match self.host() {
            Some(h) => h.resolve_module(specifier, referrer),
            None => Err("module loading is not supported".to_string()),
        }
    }

    /// Compile the sources that arrived and request their imports.
    fn drain_arrived(&mut self) {
        let mut guard = 0usize;
        while let Some((id, src)) = self.modules.arrived.pop() {
            guard += 1;
            if guard > MAX_MODULES * 4 {
                break;
            }
            let i = id as usize;
            if self.modules.records[i].state != State::Fetching {
                continue;
            }
            let key = self.modules.records[i].key.clone();
            let src = match src {
                Ok(s) => s,
                Err(m) => {
                    let r = &mut self.modules.records[i];
                    r.state = State::Unlinked;
                    r.load_error =
                        Some((ErrorType::Type, format!("Cannot load module '{key}': {m}")));
                    continue;
                }
            };
            match compile_module(self, &src, id) {
                Ok((code, info)) => {
                    let requests = info.requests.clone();
                    {
                        let r = &mut self.modules.records[i];
                        r.code = Some(code);
                        r.info = Rc::new(info);
                        r.state = State::Unlinked;
                        r.resolved = vec![NONE; requests.len()];
                    }
                    for (k, spec) in requests.iter().enumerate() {
                        let dep = match self.resolve_specifier(spec, Some(&key)) {
                            Ok(dk) => self
                                .request_module(&dk)
                                .ok_or((ErrorType::Range, "Too many modules".to_string())),
                            Err(m) => Err((
                                ErrorType::Type,
                                format!("Cannot resolve module '{spec}' from '{key}': {m}"),
                            )),
                        };
                        let r = &mut self.modules.records[i];
                        match dep {
                            Ok(d) => r.resolved[k] = d,
                            Err(e) => {
                                if r.load_error.is_none() {
                                    r.load_error = Some(e);
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    let r = &mut self.modules.records[i];
                    r.state = State::Unlinked;
                    r.load_error = Some((ErrorType::Syntax, e.message.to_string()));
                }
            }
        }
    }
}

impl Runtime {
    // ---- graphs ----

    /// Whether every module reachable from `root` is loaded.
    fn graph_status(&self, root: u32) -> GraphStatus {
        let recs = &self.modules.records;
        let mut seen = vec![false; recs.len()];
        let mut stack = vec![root];
        let mut pending = false;
        while let Some(m) = stack.pop() {
            let Some(r) = recs.get(m as usize) else {
                continue;
            };
            if std::mem::replace(&mut seen[m as usize], true) {
                continue;
            }
            if r.state == State::Fetching {
                pending = true;
                continue;
            }
            if r.load_error.is_some() {
                return GraphStatus::Failed(m);
            }
            stack.extend(r.resolved.iter().copied().filter(|&d| d != NONE));
        }
        if pending {
            GraphStatus::Pending
        } else {
            GraphStatus::Ready
        }
    }

    /// Compile arrived sources and finish every loader whose graph is complete.
    pub(crate) fn pump_modules(&mut self) -> JsResult<()> {
        if self.modules.pumping {
            return Ok(());
        }
        self.modules.pumping = true;
        let r = self.pump_inner();
        self.modules.pumping = false;
        r
    }

    fn pump_inner(&mut self) -> JsResult<()> {
        let mut guard = 0usize;
        loop {
            guard += 1;
            if guard > MAX_MODULES * 4 {
                return Ok(());
            }
            self.drain_arrived();
            let mut found = None;
            for (i, l) in self.modules.loaders.iter().enumerate() {
                match self.graph_status(l.root) {
                    GraphStatus::Pending => {}
                    st => {
                        found = Some((i, st));
                        break;
                    }
                }
            }
            let Some((i, st)) = found else {
                return Ok(());
            };
            let l = self.modules.loaders.remove(i);
            if let LoaderKind::Dynamic(p) = l.kind {
                self.scope_roots.push(Value::object(p));
            }
            let r = match st {
                GraphStatus::Failed(m) => {
                    let (ty, msg) = self.modules.records[m as usize]
                        .load_error
                        .clone()
                        .unwrap_or((ErrorType::Type, String::new()));
                    Err(self.throw(ty, &msg))
                }
                _ => self.link_and_evaluate(l.root),
            };
            let r = match r {
                Ok(()) => Ok(()),
                Err(Abrupt::Throw(e)) => Err(e),
                Err(t) => return Err(t),
            };
            match (l.kind, r) {
                (LoaderKind::Top, Ok(())) => {}
                (LoaderKind::Top, Err(e)) => self.modules.top_errors.push(e),
                (LoaderKind::Dynamic(p), Ok(())) => {
                    let ns = self.module_namespace(l.root)?;
                    self.resolve_promise(p, Value::object(ns))?;
                }
                (LoaderKind::Dynamic(p), Err(e)) => self.reject_promise(p, e),
            }
        }
    }

    fn link_and_evaluate(&mut self, root: u32) -> JsResult<()> {
        self.link(root)?;
        self.evaluate(root)
    }

    // ---- linking ----

    /// Modules reachable from `root` in state `Unlinked`, dependencies first.
    fn unlinked_batch(&self, root: u32) -> Vec<u32> {
        let recs = &self.modules.records;
        let mut seen = vec![false; recs.len()];
        let mut out = Vec::new();
        // (module, next request index)
        let mut stack: Vec<(u32, usize)> = vec![(root, 0)];
        seen[root as usize] = true;
        while let Some(&mut (m, ref mut next)) = stack.last_mut() {
            let r = &recs[m as usize];
            if r.state != State::Unlinked {
                stack.pop();
                continue;
            }
            if *next < r.resolved.len() {
                let d = r.resolved[*next];
                *next += 1;
                if d != NONE && !seen[d as usize] {
                    seen[d as usize] = true;
                    stack.push((d, 0));
                }
                continue;
            }
            out.push(m);
            stack.pop();
        }
        out
    }

    fn link(&mut self, root: u32) -> JsResult<()> {
        let batch = self.unlinked_batch(root);
        for &m in &batch {
            let r = &self.modules.records[m as usize];
            let (code, desc, nslots) = (r.code, r.info.desc, r.info.nslots);
            let env = self.heap.alloc_env(Env::Decl {
                parent: None,
                slots: vec![Value::EMPTY; nslots as usize],
                desc: match (code, desc) {
                    (Some(code), d) if d != NONE => Some(ScopeDescRef { code, index: d }),
                    _ => None,
                },
                extra: Vec::new(),
            });
            let r = &mut self.modules.records[m as usize];
            r.env = Some(env);
            r.state = State::Linking;
        }
        let mut res = Ok(());
        for &m in &batch {
            res = self.initialize_environment(m);
            if res.is_err() {
                break;
            }
        }
        if res.is_ok() {
            for &m in &batch {
                res = self.run_module_code(m, true).map(|_| ());
                if res.is_err() {
                    break;
                }
            }
        }
        for &m in &batch {
            let r = &mut self.modules.records[m as usize];
            if res.is_ok() {
                r.state = State::Linked;
            } else {
                r.state = State::Unlinked;
                r.env = None;
                r.namespace = None;
                r.ns_names.clear();
                r.ns_bindings.clear();
            }
        }
        res
    }

    fn resolution_error(&mut self, m: u32, req: u32, name: &str, res: Resolution) -> Abrupt {
        let spec = self.modules.records[m as usize]
            .info
            .requests
            .get(req as usize)
            .cloned()
            .unwrap_or_default();
        let msg = if res == Resolution::Ambiguous {
            format!(
                "The requested module '{spec}' contains conflicting star exports for name '{name}'"
            )
        } else {
            format!("The requested module '{spec}' does not provide an export named '{name}'")
        };
        self.throw(ErrorType::Syntax, &msg)
    }

    fn initialize_environment(&mut self, m: u32) -> JsResult<()> {
        let info = self.modules.records[m as usize].info.clone();
        for ie in &info.indirect_exports {
            let res = self.resolve_export(m, &ie.export)?;
            if matches!(res, Resolution::Null | Resolution::Ambiguous) {
                let name = ie.import.clone().unwrap_or_else(|| ie.export.clone());
                return Err(self.resolution_error(m, ie.req, &name, res));
            }
        }
        for ie in &info.imports {
            let target = self.modules.records[m as usize]
                .resolved
                .get(ie.req as usize)
                .copied()
                .unwrap_or(NONE);
            if target == NONE {
                return Err(self.type_error("unresolved module request"));
            }
            let v = match &ie.name {
                None => Value::object(self.module_namespace(target)?),
                Some(name) => match self.resolve_export(target, name)? {
                    Resolution::Binding(t, slot) => {
                        let cell = self.alloc_obj(None, ObjClass::ImportCell { module: t, slot });
                        Value::object(cell)
                    }
                    Resolution::Namespace(t) => Value::object(self.module_namespace(t)?),
                    res => return Err(self.resolution_error(m, ie.req, name, res)),
                },
            };
            let env = self.modules.records[m as usize].env;
            if let Some(Env::Decl { slots, .. }) = env.and_then(|e| self.heap.env_mut(e)) {
                if let Some(s) = slots.get_mut(ie.slot as usize) {
                    *s = v;
                }
            }
        }
        Ok(())
    }

    /// `ResolveExport`, without native recursion: a chain of indirect exports is followed in
    /// a loop and `export *` fans out through an explicit stack of frames (at most
    /// [`MAX_MODULE_DEPTH`] deep), so a hostile module graph costs heap, not native stack.
    fn resolve_export(&mut self, m: u32, name: &str) -> JsResult<Resolution> {
        struct Star {
            name: String,
            targets: Vec<u32>,
            next: usize,
            found: Resolution,
        }
        let mut set: Vec<(u32, String)> = Vec::new();
        let mut frames: Vec<Star> = Vec::new();
        let mut pending = Some((m, name.to_string()));
        loop {
            // The answer for the request just made, or `None` when it opened a frame.
            let mut answer = match pending.take() {
                Some((m, name)) => match self.resolve_head(m, name, &mut set) {
                    Ok(r) => Some(r),
                    Err((name, targets)) => {
                        if frames.len() >= MAX_MODULE_DEPTH as usize {
                            return Err(self.range_error("Module export resolution too deep"));
                        }
                        frames.push(Star {
                            name,
                            targets,
                            next: 0,
                            found: Resolution::Null,
                        });
                        None
                    }
                },
                None => None,
            };
            loop {
                let Some(top) = frames.last_mut() else {
                    return Ok(answer.unwrap_or(Resolution::Null));
                };
                match answer.take() {
                    Some(Resolution::Ambiguous) => {
                        frames.pop();
                        answer = Some(Resolution::Ambiguous);
                        continue;
                    }
                    Some(Resolution::Null) | None => {}
                    Some(res) => {
                        if top.found == Resolution::Null {
                            top.found = res;
                        } else if top.found != res {
                            frames.pop();
                            answer = Some(Resolution::Ambiguous);
                            continue;
                        }
                    }
                }
                if let Some(&t) = top.targets.get(top.next) {
                    top.next += 1;
                    pending = Some((t, top.name.clone()));
                    break;
                }
                let done = frames.pop().map(|f| f.found);
                answer = done;
            }
        }
    }

    /// One step of `ResolveExport` for (`m`, `name`): the resolution, or the name and the
    /// `export *` targets still to search.
    fn resolve_head(
        &self,
        m: u32,
        name: String,
        set: &mut Vec<(u32, String)>,
    ) -> Result<Resolution, (String, Vec<u32>)> {
        let mut m = m;
        let mut name = name;
        loop {
            if set.iter().any(|(x, n)| *x == m && *n == name) {
                return Ok(Resolution::Null);
            }
            set.push((m, name.clone()));
            let r = &self.modules.records[m as usize];
            if let Some(&(_, slot)) = r.info.local_exports.iter().find(|(e, _)| *e == name) {
                return Ok(Resolution::Binding(m, slot));
            }
            if let Some(ie) = r.info.indirect_exports.iter().find(|ie| ie.export == name) {
                let t = r.resolved.get(ie.req as usize).copied().unwrap_or(NONE);
                if t == NONE {
                    return Ok(Resolution::Null);
                }
                match &ie.import {
                    None => return Ok(Resolution::Namespace(t)),
                    Some(imp) => {
                        name = imp.clone();
                        m = t;
                        continue;
                    }
                }
            }
            if name == "default" {
                return Ok(Resolution::Null);
            }
            let targets = self.star_targets(m);
            return Err((name, targets));
        }
    }

    /// The modules that `m` re-exports with `export *`, in request order.
    fn star_targets(&self, m: u32) -> Vec<u32> {
        let r = &self.modules.records[m as usize];
        r.info
            .star_exports
            .iter()
            .filter_map(|&req| r.resolved.get(req as usize).copied())
            .filter(|&t| t != NONE)
            .collect()
    }

    /// `GetExportedNames`, walking `export *` with a work list. The order of the names does
    /// not matter: the namespace sorts them.
    fn exported_names(&self, m: u32) -> Vec<String> {
        let r = &self.modules.records[m as usize];
        let mut names: Vec<String> = r
            .info
            .local_exports
            .iter()
            .map(|(e, _)| e.clone())
            .collect();
        names.extend(r.info.indirect_exports.iter().map(|ie| ie.export.clone()));
        let mut seen = vec![m];
        let mut work = self.star_targets(m);
        while let Some(t) = work.pop() {
            if seen.contains(&t) {
                continue;
            }
            seen.push(t);
            let r = &self.modules.records[t as usize];
            let own = r.info.local_exports.iter().map(|(e, _)| e);
            let indirect = r.info.indirect_exports.iter().map(|ie| &ie.export);
            for n in own.chain(indirect) {
                if n != "default" && !names.contains(n) {
                    names.push(n.clone());
                }
            }
            work.extend(self.star_targets(t));
        }
        names
    }

    /// `GetModuleNamespace`.
    pub(crate) fn module_namespace(&mut self, m: u32) -> JsResult<ObjRef> {
        if let Some(ns) = self.modules.records[m as usize].namespace {
            return Ok(ns);
        }
        let names = self.exported_names(m);
        let mut entries: Vec<(Vec<u16>, NsBinding)> = Vec::new();
        for n in names {
            let b = match self.resolve_export(m, &n)? {
                Resolution::Binding(t, slot) => NsBinding::Slot(t, slot),
                Resolution::Namespace(t) => NsBinding::Namespace(t),
                _ => continue,
            };
            entries.push((n.encode_utf16().collect(), b));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut ns_names = Vec::with_capacity(entries.len());
        let mut ns_bindings = Vec::with_capacity(entries.len());
        for (n, b) in entries {
            ns_names.push(self.heap.intern(&n));
            ns_bindings.push(b);
        }
        let ns = self.alloc_obj(None, ObjClass::ModuleNamespace(m));
        let tag = Value::string(self.intern("Module"));
        let key = PropKey::Sym(self.names.sym_to_string_tag);
        self.put(ns, key, tag, 0);
        if let Some(o) = self.heap.obj_mut(ns) {
            o.extensible = false;
        }
        let r = &mut self.modules.records[m as usize];
        r.namespace = Some(ns);
        r.ns_names = ns_names;
        r.ns_bindings = ns_bindings;
        Ok(ns)
    }

    // ---- evaluation ----

    fn evaluate(&mut self, root: u32) -> JsResult<()> {
        let mut stack = Vec::new();
        match self.inner_evaluate(root, &mut stack) {
            Ok(()) => Ok(()),
            Err(Abrupt::Throw(e)) => {
                for m in stack {
                    let r = &mut self.modules.records[m as usize];
                    r.state = State::Evaluated;
                    r.error = Some(e);
                }
                Err(Abrupt::Throw(e))
            }
            Err(t) => Err(t),
        }
    }

    /// `InnerModuleEvaluation` (Tarjan's strongly connected components) with an explicit
    /// work list instead of recursion, so a long import chain costs heap, not native stack.
    /// `stack` is the spec's stack: on a throw, the caller marks every module on it.
    fn inner_evaluate(&mut self, root: u32, stack: &mut Vec<u32>) -> JsResult<()> {
        // (module, its resolved requests, the next request to visit)
        let mut work: Vec<(u32, Vec<u32>, usize)> = Vec::new();
        let mut index = 0u32;
        match self.visit_state(root)? {
            Some(()) => self.enter_module(root, &mut index, stack, &mut work),
            None => return Ok(()),
        }
        while let Some(top) = work.last_mut() {
            let m = top.0;
            if let Some(&d) = top.1.get(top.2) {
                top.2 += 1;
                if d == NONE {
                    continue;
                }
                match self.visit_state(d)? {
                    Some(()) => self.enter_module(d, &mut index, stack, &mut work),
                    None => self.after_dependency(m, d),
                }
                continue;
            }
            work.pop();
            self.run_module_code(m, false)?;
            let r = &self.modules.records[m as usize];
            if r.dfs_anc == r.dfs_index {
                while let Some(x) = stack.pop() {
                    self.modules.records[x as usize].state = State::Evaluated;
                    if x == m {
                        break;
                    }
                }
            }
            if let Some(parent) = work.last() {
                let p = parent.0;
                self.after_dependency(p, m);
            }
        }
        Ok(())
    }

    /// `Some(())` when `m` still has to be visited, `None` when it is done or on the stack,
    /// the cached error when it failed before.
    fn visit_state(&mut self, m: u32) -> JsResult<Option<()>> {
        match self.modules.records[m as usize].state {
            State::Evaluated => match self.modules.records[m as usize].error {
                Some(e) => Err(Abrupt::Throw(e)),
                None => Ok(None),
            },
            State::Evaluating => Ok(None),
            State::Linked => Ok(Some(())),
            _ => Err(self.type_error("module is not linked")),
        }
    }

    fn enter_module(
        &mut self,
        m: u32,
        index: &mut u32,
        stack: &mut Vec<u32>,
        work: &mut Vec<(u32, Vec<u32>, usize)>,
    ) {
        let r = &mut self.modules.records[m as usize];
        r.state = State::Evaluating;
        r.dfs_index = *index;
        r.dfs_anc = *index;
        *index += 1;
        stack.push(m);
        work.push((m, r.resolved.clone(), 0));
    }

    /// After visiting dependency `d` of `m`: a dependency still on the stack is in the same
    /// component, so `m`'s ancestor index takes its own.
    fn after_dependency(&mut self, m: u32, d: u32) {
        let dr = &self.modules.records[d as usize];
        if dr.state == State::Evaluating {
            let a = dr.dfs_anc;
            let r = &mut self.modules.records[m as usize];
            r.dfs_anc = r.dfs_anc.min(a);
        }
    }

    /// Run the body of module `m`: instantiation when `instantiate`, else evaluation.
    fn run_module_code(&mut self, m: u32, instantiate: bool) -> JsResult<Value> {
        let r = &self.modules.records[m as usize];
        let (Some(code), env) = (r.code, r.env) else {
            return Err(self.type_error("invalid module"));
        };
        if self.native_depth >= self.limits.max_native_depth {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let Some(c) = self.heap.code(code) else {
            return Err(self.type_error("invalid module"));
        };
        let nregs = c.nregs as usize;
        let ops = c.ops.clone();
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
            this: Value::UNDEFINED,
            new_target: Value::bool(instantiate),
            callee: Value::UNDEFINED,
            ret: 0,
            construct: false,
            entry: true,
            kind: CodeKind::Module,
            strict: true,
            flavor: Flavor::Normal,
            owner: None,
        });
        self.native_depth += 1;
        let r = self.run();
        self.suspended = None;
        self.native_depth -= 1;
        self.stack.truncate(base);
        r
    }

    // ---- bytecode support ----

    /// The module of the running code, if any.
    fn active_module(&self) -> Option<u32> {
        let code = self.frames.last()?.code;
        let m = self.heap.code(code)?.module;
        (m != NONE && (m as usize) < self.modules.records.len()).then_some(m)
    }

    /// `import(specifier)`.
    pub(crate) fn import_call(&mut self, specifier: Value) -> JsResult<Value> {
        let p = self.new_promise();
        self.scope_roots.push(Value::object(p));
        let s = match self.to_string(specifier) {
            Ok(s) => self.rust_string(s),
            Err(Abrupt::Throw(e)) => {
                self.reject_promise(p, e);
                return Ok(Value::object(p));
            }
            Err(t) => return Err(t),
        };
        let referrer = self
            .active_module()
            .map(|m| self.modules.records[m as usize].key.clone());
        let key = match self.resolve_specifier(&s, referrer.as_deref()) {
            Ok(k) => k,
            Err(msg) => {
                let e = self.make_error(
                    ErrorType::Type,
                    &format!("Cannot resolve module '{s}': {msg}"),
                );
                self.reject_promise(p, e);
                return Ok(Value::object(p));
            }
        };
        let Some(id) = self.request_module(&key) else {
            let e = self.make_error(ErrorType::Range, "Too many modules");
            self.reject_promise(p, e);
            return Ok(Value::object(p));
        };
        self.modules.loaders.push(Loader {
            root: id,
            kind: LoaderKind::Dynamic(p),
        });
        self.enqueue(Job::Modules);
        Ok(Value::object(p))
    }

    /// `import.meta`.
    pub(crate) fn import_meta(&mut self) -> JsResult<Value> {
        let Some(m) = self.active_module() else {
            return Err(self.type_error("import.meta outside a module"));
        };
        if let Some(o) = self.modules.records[m as usize].meta {
            return Ok(Value::object(o));
        }
        let o = self.alloc_obj(None, ObjClass::Ordinary);
        self.modules.records[m as usize].meta = Some(o);
        let key = self.modules.records[m as usize].key.clone();
        let props = match self.host() {
            Some(h) => h.import_meta(&key),
            None => Vec::new(),
        };
        for (k, v) in props {
            let key = self.key(&k);
            let v = self.new_str(&v);
            self.put(o, key, v, super::heap::WEC);
        }
        Ok(Value::object(o))
    }

    /// The value of an import binding slot: an import cell reads through to the
    /// exported binding (`Err(())`: still uninitialized).
    pub(crate) fn import_value(&self, v: Value) -> Result<Value, ()> {
        let Some(o) = v.as_object() else {
            return Ok(v);
        };
        let Some(ObjClass::ImportCell { module, slot }) = self.heap.obj(o).map(|x| &x.class) else {
            return Ok(v);
        };
        let r = self.modules.records.get(*module as usize).ok_or(())?;
        let Some(Env::Decl { slots, .. }) = r.env.and_then(|e| self.heap.env(e)) else {
            return Err(());
        };
        match slots.get(*slot as usize) {
            Some(v) if !v.is_empty() => Ok(*v),
            _ => Err(()),
        }
    }

    // ---- namespace objects (ECMA-262 §10.4.6) ----

    /// For a namespace object and a string key: the export index, or `Some(None)` when
    /// the key is not exported. `None`: not a namespace or a symbol key (ordinary).
    pub(crate) fn ns_key(&self, o: ObjRef, key: PropKey) -> Option<Option<usize>> {
        let Some(ObjClass::ModuleNamespace(m)) = self.heap.obj(o).map(|x| &x.class) else {
            return None;
        };
        let r = self.modules.records.get(*m as usize)?;
        match key {
            PropKey::Sym(_) => None,
            PropKey::Str(s) => Some(r.ns_names.iter().position(|&n| n == s)),
            PropKey::Index(_) => Some(None),
        }
    }

    /// The value of export `i` of namespace `o`.
    pub(crate) fn ns_get(&mut self, o: ObjRef, i: usize) -> JsResult<Value> {
        let Some(ObjClass::ModuleNamespace(m)) = self.heap.obj(o).map(|x| &x.class) else {
            return Ok(Value::UNDEFINED);
        };
        let m = *m;
        let r = &self.modules.records[m as usize];
        let (Some(&b), Some(&name)) = (r.ns_bindings.get(i), r.ns_names.get(i)) else {
            return Ok(Value::UNDEFINED);
        };
        match b {
            NsBinding::Namespace(t) => Ok(Value::object(self.module_namespace(t)?)),
            NsBinding::Slot(t, slot) => {
                let env = self.modules.records.get(t as usize).and_then(|r| r.env);
                let v = match env.and_then(|e| self.heap.env(e)) {
                    Some(Env::Decl { slots, .. }) => slots.get(slot as usize).copied(),
                    _ => None,
                };
                // An exported import binding (`import { a } ...; export { a }` keeps the
                // cell local when it re-exports a namespace) reads through its cell.
                match v.map(|v| self.import_value(v)) {
                    Some(Ok(v)) if !v.is_empty() => Ok(v),
                    _ => {
                        let n = self.rust_string(name);
                        Err(self
                            .reference_error(&format!("Cannot access '{n}' before initialization")))
                    }
                }
            }
        }
    }

    /// `[[GetOwnProperty]]` of a namespace for a string key.
    pub(crate) fn ns_get_own(&mut self, o: ObjRef, i: Option<usize>) -> JsResult<Option<Prop>> {
        match i {
            None => Ok(None),
            Some(i) => {
                let v = self.ns_get(o, i)?;
                Ok(Some(Prop::data(
                    v,
                    super::heap::WRITABLE | super::heap::ENUMERABLE,
                )))
            }
        }
    }

    /// `[[DefineOwnProperty]]` of a namespace for a string key.
    pub(crate) fn ns_define(&mut self, o: ObjRef, i: Option<usize>, d: &Desc) -> JsResult<bool> {
        let Some(cur) = self.ns_get_own(o, i)? else {
            return Ok(false);
        };
        if d.configurable == Some(true)
            || d.enumerable == Some(false)
            || d.is_accessor()
            || d.writable == Some(false)
        {
            return Ok(false);
        }
        match (d.value, cur.slot) {
            (Some(v), super::heap::Slot::Data(c)) => Ok(same_value(v, c)),
            _ => Ok(true),
        }
    }

    /// The exported names of namespace `o`, in order.
    pub(crate) fn ns_keys(&self, o: ObjRef) -> Vec<PropKey> {
        let Some(ObjClass::ModuleNamespace(m)) = self.heap.obj(o).map(|x| &x.class) else {
            return Vec::new();
        };
        self.modules
            .records
            .get(*m as usize)
            .map(|r| r.ns_names.iter().map(|&s| PropKey::Str(s)).collect())
            .unwrap_or_default()
    }
}
