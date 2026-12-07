//! Shared engine primitives for ResinCore: atoms, generational arenas, bounded buffers.
//!
//! Design: `docs/design/phase-1.md` §4.
//!
//! - [`atom`]: [`Atom`], the generated [`atoms`] constants and the per-document [`AtomTable`].
//! - [`arena`]: [`SlotArena`] with generational [`Id`]s.
//! - [`strbuf`]: append-only [`StrBuf`] addressed by [`StrRange`].
//! - [`bounded`]: [`BoundedVec`] and [`CapacityError`].
//! - [`hash`]: deterministic hashing shared with `cargo xtask gen atoms`.
//! - [`ascii`]: ASCII helpers with HTML semantics.

pub mod arena;
pub mod ascii;
pub mod atom;
pub mod bounded;
pub mod hash;
pub mod strbuf;

pub use arena::{Id, Slot, SlotArena};
pub use atom::{Atom, AtomTable, atoms};
pub use bounded::{BoundedVec, CapacityError};
pub use strbuf::{StrBuf, StrRange};
