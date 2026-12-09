//! The ResinCoreScript engine (phase-4 design, work package WP-VM1): a register bytecode
//! compiler, an interpreter, a tracing garbage collector over index arenas and the core
//! builtins. Everything is safe Rust; heap references are arena indices (ADR 0010).
//!
//! Entry point: [`Runtime`]. A runtime owns one heap and one realm and is single-threaded;
//! the only cross-thread handle is [`Runtime::interrupt_handle`].

// The abstract operations keep their specification names (ToNumber → `to_number`, …) and
// take `&mut Runtime` because they may run user code.
#![allow(clippy::wrong_self_convention)]

mod bignum;
mod builtins;
mod bytecode;
mod compile;
mod eval;
mod gc;
mod generator;
mod heap;
mod host;
mod ic;
mod interp;
mod jsstr;
mod module;
mod numconv;
mod object;
mod ops;
pub(crate) mod private;
mod realm;
mod runtime;
mod value;

pub use builtins::date::{DateHost, SystemDateHost};
pub use builtins::tz::{TimeZone, set_local_time_zone, with_local_time_zone};
pub use host::{
    ATTR_CONFIGURABLE, ATTR_ENUMERABLE, ATTR_WRITABLE, Exception, HostCall, HostFn, HostGroup,
    HostId, HostState, RootId,
};
pub use module::ModuleSource;
pub use runtime::{EvalError, Runtime, RuntimeLimits, Termination};
pub use value::{BigRef, Kind, ObjRef, StrRef, SymRef, Value};
