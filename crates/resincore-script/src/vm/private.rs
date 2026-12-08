//! Class private names and class fields (ES2022).
//!
//! A private name is a symbol flagged private, created once per class evaluation and held
//! in a class-scope binding. Private elements are own properties keyed by such symbols:
//! reflection ([`Runtime::ordinary_own_keys`]) never lists them, and private access reads
//! and writes the object's own storage directly, so proxies, prototypes and
//! extensibility do not apply (`PrivateFieldAdd`, `PrivateGet`, `PrivateSet`).
//!
//! Instance elements are kept on the class constructor as an array of `[kind, key, a, b]`
//! groups (`Op::SetFields`); `Op::InitFields` runs them on a new instance: private methods
//! and accessors first, then fields in order (`InitializeInstanceElements`).

use super::heap::{ObjClass, Prop, PropKey, Slot, WEC, WRITABLE};
use super::object::Desc;
use super::runtime::{JsResult, Runtime};
use super::value::{ObjRef, SymRef, Value};

/// A field: `a` is its initializer (or undefined).
pub(crate) const EL_FIELD: f64 = 0.0;
/// A private method: `a` is the function.
pub(crate) const EL_METHOD: f64 = 1.0;
/// A private accessor: `a` getter, `b` setter (undefined when absent).
pub(crate) const EL_ACCESSOR: f64 = 2.0;
/// A field with a computed key whose initializer is an anonymous function: the value is
/// named after the key (`NamedEvaluation`).
pub(crate) const EL_FIELD_NAMED: f64 = 3.0;

impl Runtime {
    fn private_name(&mut self, key: Value) -> JsResult<SymRef> {
        match key.as_symbol() {
            Some(s) if self.heap.is_private(s) => Ok(s),
            _ => Err(self.type_error("invalid private name")),
        }
    }

    fn private_target(&mut self, obj: Value, what: &str) -> JsResult<ObjRef> {
        match obj.as_object() {
            Some(o) => Ok(o),
            None => Err(self.type_error(&format!("Cannot {what} private member of a non-object"))),
        }
    }

    fn private_find(&self, o: ObjRef, s: SymRef) -> Option<Prop> {
        self.heap.obj(o)?.props.get(PropKey::Sym(s)).copied()
    }

    fn private_missing(&mut self, s: SymRef) -> super::runtime::Abrupt {
        let d = self.heap.symbol_description(s);
        let name = d
            .as_string()
            .map(|r| String::from_utf16_lossy(self.heap.str_units(r)))
            .unwrap_or_default();
        self.type_error(&format!(
            "Cannot access private member {name} from an object whose class did not declare it"
        ))
    }

    /// `obj.#x`.
    pub(crate) fn private_get(&mut self, obj: Value, key: Value) -> JsResult<Value> {
        let s = self.private_name(key)?;
        let o = self.private_target(obj, "read")?;
        let Some(p) = self.private_find(o, s) else {
            return Err(self.private_missing(s));
        };
        match p.slot {
            Slot::Data(v) => Ok(v),
            Slot::Accessor(get, _) => {
                if get.is_undefined() {
                    return Err(self.type_error("'#x' was defined without a getter"));
                }
                self.call(get, obj, &[])
            }
        }
    }

    /// `obj.#x = v`.
    pub(crate) fn private_set(&mut self, obj: Value, key: Value, v: Value) -> JsResult<()> {
        let s = self.private_name(key)?;
        let o = self.private_target(obj, "write")?;
        let Some(p) = self.private_find(o, s) else {
            return Err(self.private_missing(s));
        };
        match p.slot {
            Slot::Data(_) => {
                if p.flags & WRITABLE == 0 {
                    return Err(self.type_error("Private method is not writable"));
                }
                if let Some(ob) = self.heap.obj_mut(o) {
                    ob.props.set(PropKey::Sym(s), Prop::data(v, p.flags));
                }
                Ok(())
            }
            Slot::Accessor(_, set) => {
                if set.is_undefined() {
                    return Err(self.type_error("'#x' was defined without a setter"));
                }
                self.call(set, obj, &[v])?;
                Ok(())
            }
        }
    }

    /// `#x in obj`.
    pub(crate) fn private_in(&mut self, key: Value, obj: Value) -> JsResult<bool> {
        let s = self.private_name(key)?;
        let Some(o) = obj.as_object() else {
            return Err(self.type_error(
                "Cannot use 'in' operator to search for a private name in a non-object",
            ));
        };
        Ok(self.private_find(o, s).is_some())
    }

    /// `PrivateFieldAdd` / `PrivateMethodOrAccessorAdd`.
    fn private_add(&mut self, o: ObjRef, s: SymRef, p: Prop) -> JsResult<()> {
        if self.private_find(o, s).is_some() {
            return Err(
                self.type_error("Cannot initialize a private member twice on the same object")
            );
        }
        self.heap.charge(super::heap::PROP_BYTES);
        if let Some(ob) = self.heap.obj_mut(o) {
            ob.props.set(PropKey::Sym(s), p);
        }
        Ok(())
    }

    /// Define field `key` on `obj` (`DefineField`).
    pub(crate) fn define_field(&mut self, obj: Value, key: Value, v: Value) -> JsResult<()> {
        let o = self.private_target(obj, "define")?;
        if let Some(s) = key.as_symbol().filter(|&s| self.heap.is_private(s)) {
            return self.private_add(o, s, Prop::data(v, WRITABLE));
        }
        let k = self.to_property_key(key)?;
        let d = Desc::data(v, WEC);
        self.define_or_throw(o, k, d)
    }

    /// Add a private method (`accessor` false: `get` is the method) or accessor pair.
    pub(crate) fn private_method(
        &mut self,
        obj: Value,
        key: Value,
        get: Value,
        set: Value,
        accessor: bool,
    ) -> JsResult<()> {
        let s = self.private_name(key)?;
        let o = self.private_target(obj, "define")?;
        let p = if accessor {
            Prop {
                slot: Slot::Accessor(get, set),
                flags: 0,
            }
        } else {
            Prop::data(get, 0)
        };
        self.private_add(o, s, p)
    }

    /// Store the instance element list on a class constructor.
    pub(crate) fn set_fields(&mut self, ctor: Value, list: Value) {
        if let Some(ob) = ctor.as_object().and_then(|o| self.heap.obj_mut(o)) {
            if let ObjClass::Closure(c) = &mut ob.class {
                c.fields = list;
            }
        }
    }

    /// `InitializeInstanceElements(this, F)` where F is the active class constructor
    /// ([`Runtime::function_frame`]'s callee).
    pub(crate) fn init_fields(&mut self, this: Value) -> JsResult<()> {
        let callee = self
            .function_frame()
            .and_then(|i| self.frames.get(i))
            .map_or(Value::UNDEFINED, |f| f.callee);
        let list = match callee.as_object().and_then(|o| self.heap.obj(o)) {
            Some(ob) => match &ob.class {
                ObjClass::Closure(c) => c.fields,
                _ => return Ok(()),
            },
            None => return Ok(()),
        };
        if list.is_undefined() {
            return Ok(());
        }
        // The list is reachable only from the constructor, which the frame keeps alive, and
        // nothing can change it.
        let items = self.dense_values(list);
        for pass in [false, true] {
            for g in items.chunks_exact(4) {
                let (kind, key, a, b) = (g[0].as_number().unwrap_or(-1.0), g[1], g[2], g[3]);
                let is_field = kind == EL_FIELD || kind == EL_FIELD_NAMED;
                if is_field != pass {
                    continue;
                }
                if is_field {
                    let v = if a.is_undefined() {
                        Value::UNDEFINED
                    } else {
                        self.call(a, this, &[])?
                    };
                    if kind == EL_FIELD_NAMED {
                        self.set_function_name(v, key, 0)?;
                    }
                    self.define_field(this, key, v)?;
                } else if kind == EL_METHOD {
                    self.private_method(this, key, a, Value::UNDEFINED, false)?;
                } else if kind == EL_ACCESSOR {
                    self.private_method(this, key, a, b, true)?;
                }
            }
        }
        Ok(())
    }
}
