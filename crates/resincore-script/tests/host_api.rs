//! The embedder API (`vm/host.rs`): host functions, host objects and slots, persistent
//! roots and the weak wrapper table kept by `HostGroup` (phase-4 design §7.4).

use std::any::Any;
use std::collections::HashMap;

use resincore_script::vm::{
    ATTR_CONFIGURABLE, ATTR_WRITABLE, EvalError, Exception, HostCall, HostGroup, HostId, HostState,
    Runtime, RuntimeLimits, Value,
};

/// Groups by a table the test edits; records collected ids.
#[derive(Default)]
struct Toy {
    groups: HashMap<HostId, HostGroup>,
    collected: Vec<HostId>,
}

impl HostState for Toy {
    fn group(&self, id: HostId) -> HostGroup {
        self.groups.get(&id).copied().unwrap_or(HostGroup::Free)
    }
    fn collected(&mut self, ids: &[HostId]) {
        self.collected.extend_from_slice(ids);
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

const TAG: u32 = 7;

/// `wrap(id)`: the wrapper of `id`.
fn wrap(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let id = rt.convert_to_number(call.arg(0))? as HostId;
    let proto = rt.object_prototype();
    Ok(Value::object(rt.create_wrapper(Some(proto), TAG, id)))
}

/// `idOf(o)`: the host id of a wrapper, or throws.
fn id_of(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    match rt.host_info(call.arg(0)) {
        Some((TAG, id)) => Ok(Value::number(id as f64)),
        _ => Err(rt.throw_type_error("not a wrapper")),
    }
}

/// `stash(o, v)`: slot 0 of a host object.
fn stash(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let Some(o) = call.arg(0).as_object() else {
        return Err(rt.throw_type_error("object expected"));
    };
    Ok(Value::bool(rt.set_host_slot(o, 0, call.arg(1))))
}

fn unstash(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    Ok(call
        .arg(0)
        .as_object()
        .map_or(Value::UNDEFINED, |o| rt.host_slot(o, 0)))
}

/// `data()`: the function's data word.
fn data(_rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    Ok(Value::number(f64::from(call.data)))
}

fn setup(gc_stress: bool) -> Runtime {
    let mut rt = Runtime::new(RuntimeLimits {
        gc_stress,
        ..RuntimeLimits::default()
    });
    rt.set_host_state(Box::new(Toy::default()));
    let g = rt.global_object();
    for (name, f, d) in [
        ("wrap", wrap as resincore_script::vm::HostFn, 0),
        ("idOf", id_of, 0),
        ("stash", stash, 0),
        ("unstash", unstash, 0),
        ("data", data, 99),
    ] {
        let fobj = rt.create_host_function(name, 1, f, d, false).unwrap();
        rt.define_value(
            g,
            name,
            Value::object(fobj),
            ATTR_WRITABLE | ATTR_CONFIGURABLE,
        );
    }
    rt.release_temporaries();
    rt
}

fn eval(rt: &mut Runtime, src: &str) -> String {
    match rt.eval_script(src) {
        Ok(v) => rt.display(v),
        Err(EvalError::Thrown { message, .. }) => format!("threw {message}"),
        Err(e) => format!("{e:?}"),
    }
}

fn toy(rt: &mut Runtime) -> &mut Toy {
    rt.host_state_mut::<Toy>().unwrap()
}

#[test]
fn host_functions_and_objects() {
    let mut rt = setup(false);
    assert_eq!(eval(&mut rt, "data()"), "99");
    assert_eq!(
        eval(&mut rt, "wrap(5) === wrap(5) && wrap(5) !== wrap(6)"),
        "true"
    );
    assert_eq!(eval(&mut rt, "idOf(wrap(5))"), "5");
    assert_eq!(eval(&mut rt, "idOf({})"), "threw TypeError: not a wrapper");
    assert_eq!(eval(&mut rt, "stash({}, 1)"), "false");
    assert_eq!(eval(&mut rt, "typeof wrap"), "function");
    assert!(rt.host_state::<Toy>().is_some());
}

#[test]
fn free_wrappers_die_with_their_last_reference() {
    let mut rt = setup(false);
    eval(&mut rt, "var keep = wrap(1); wrap(2).x = 1;");
    rt.collect_garbage();
    assert_eq!(rt.wrapper_count(), 1);
    assert_eq!(toy(&mut rt).collected, [2]);
    assert!(rt.wrapper(1).is_some() && rt.wrapper(2).is_none());
    // A new wrapper for a collected id is a fresh object.
    assert_eq!(eval(&mut rt, "wrap(2).x"), "undefined");
}

#[test]
fn retained_and_grouped_wrappers() {
    let mut rt = setup(false);
    {
        let t = toy(&mut rt);
        t.groups.insert(10, HostGroup::Retained);
        t.groups.insert(20, HostGroup::Tree(1));
        t.groups.insert(21, HostGroup::Tree(1));
        t.groups.insert(30, HostGroup::Tree(2));
    }
    eval(
        &mut rt,
        "wrap(10).r = 'retained'; wrap(20).g = 'group'; var hold = wrap(21);\
         wrap(30).dead = 1;",
    );
    rt.collect_garbage();
    assert_eq!(eval(&mut rt, "wrap(10).r"), "retained");
    // 20 lives because 21 (same tree) is reachable.
    assert_eq!(eval(&mut rt, "wrap(20).g"), "group");
    assert_eq!(toy(&mut rt).collected, [30]);
    // Drop the group's last reference: both go.
    eval(&mut rt, "hold = null;");
    rt.collect_garbage();
    let mut got = toy(&mut rt).collected.clone();
    got.sort_unstable();
    assert_eq!(got, [20, 21, 30]);
}

#[test]
fn group_reached_only_through_a_slot() {
    // Wrapper 40 is reachable only from the slot of wrapper 50 (a JS ↔ host chain that the
    // collector follows through host slots and group membership).
    let mut rt = setup(true);
    {
        let t = toy(&mut rt);
        t.groups.insert(40, HostGroup::Tree(4));
        t.groups.insert(41, HostGroup::Tree(4));
    }
    eval(
        &mut rt,
        "var root = wrap(50); stash(root, wrap(40)); wrap(41).tag = 'kept';",
    );
    rt.collect_garbage();
    assert_eq!(
        eval(&mut rt, "wrap(41).tag + ' ' + idOf(unstash(root))"),
        "kept 40"
    );
    eval(&mut rt, "root = null;");
    rt.collect_garbage();
    assert_eq!(rt.wrapper_count(), 0);
}

#[test]
fn persistent_roots() {
    let mut rt = setup(false);
    let v = rt.eval_script("({ answer: 42 })").unwrap();
    let r = rt.add_root(v).unwrap();
    rt.collect_garbage();
    rt.collect_garbage();
    let o = rt.root_value(r).as_object().unwrap();
    let answer = rt
        .get_property(o, "answer")
        .ok()
        .and_then(|v| v.as_number());
    assert_eq!(answer, Some(42.0));
    rt.remove_root(r);
    assert!(rt.root_value(r).is_undefined());
    rt.remove_root(r); // twice is harmless
    let r2 = rt.add_root(Value::number(1.0)).unwrap();
    assert_eq!(r2, r, "freed slots are reused");
}

#[test]
fn host_function_exceptions_propagate() {
    let mut rt = setup(false);
    assert_eq!(
        eval(
            &mut rt,
            "try { idOf(1); 'no' } catch (e) { e instanceof TypeError }"
        ),
        "true"
    );
    let e = rt.throw_type_error("x");
    assert!(e.thrown().is_some());
    match rt.describe(e) {
        EvalError::Thrown { message, .. } => assert_eq!(message, "TypeError: x"),
        other => panic!("{other:?}"),
    }
}
