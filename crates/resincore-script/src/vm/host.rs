//! The test262 host (INTERPRETING.md): `$262` with `global`, `evalScript` and `gc`, and
//! `print`. Used by the conformance runner and the fuzz targets; a browser realm does not
//! install it.

use super::heap::{ObjClass, PropKey, WC};
use super::interp::CallInfo;
use super::ops::ErrorType;
use super::runtime::{JsResult, Runtime};
use super::value::Value;

impl Runtime {
    /// Define `$262` and `print` on the global object. `print` output is collected and read
    /// with [`Runtime::take_printed`].
    pub fn install_test262_host(&mut self) {
        let g = self.intr.global;
        let op = self.intr.object_proto;
        let host = self.alloc_obj(Some(op), ObjClass::Ordinary);
        self.put_str(host, "global", Value::object(g), WC);
        self.define_method(host, "evalScript", 1, eval_script_native);
        self.define_method(host, "gc", 0, gc_native);
        self.put_str(g, "$262", Value::object(host), WC);
        self.define_method(g, "print", 1, print_native);
        self.scope_roots.clear();
    }

    /// Lines written by `print` since the last call.
    pub fn take_printed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.printed)
    }

    /// `v.constructor.name`, read through data properties only (no user code runs): how a
    /// conformance runner names the type of a thrown value.
    pub fn constructor_name(&self, v: Value) -> Option<String> {
        let o = v.as_object()?;
        let c = self.get_raw_data(o, PropKey::Str(self.names.constructor))?;
        let n = self.get_raw_data(c.as_object()?, PropKey::Str(self.names.name))?;
        Some(self.rust_string(n.as_string()?))
    }
}

fn eval_script_native(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let src = rt.to_string(v)?;
    let text = rt.rust_string(src);
    match rt.compile_script(&text) {
        Ok(code) => rt.run_script_code(code),
        Err(e) => Err(rt.throw(ErrorType::Syntax, &e.message)),
    }
}

fn gc_native(rt: &mut Runtime, _ci: &CallInfo) -> JsResult<Value> {
    rt.collect_garbage();
    Ok(Value::UNDEFINED)
}

fn print_native(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let s = rt.to_string(v)?;
    let line = rt.rust_string(s);
    if rt.printed.len() < 10_000 {
        rt.printed.push(line);
    }
    Ok(Value::UNDEFINED)
}
