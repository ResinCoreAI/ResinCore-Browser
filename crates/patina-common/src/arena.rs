//! Generational arena: [`SlotArena`], [`Id`] and the [`Slot`] trait (phase-1 design §4.2).
//!
//! An [`Id`] is an index plus the generation the slot had when the item was inserted. Removing
//! an item bumps the slot's generation, so every old id for that slot stops resolving even after
//! the slot is reused. A slot whose generation reaches `u32::MAX` is retired (never reused), so
//! an old id can never alias a newer item.

use core::fmt;
use core::hash::{Hash, Hasher};
use core::marker::PhantomData;
use core::num::NonZeroU32;

use crate::CapacityError;

/// Sentinel index meaning "no slot" (end of the free list, or an absent link).
pub const NO_INDEX: u32 = u32::MAX;

/// Typed handle into a [`SlotArena<T>`]: 8 bytes, and `Option<Id<T>>` is 8 bytes too.
pub struct Id<T> {
    index: u32,
    generation: NonZeroU32,
    _marker: PhantomData<fn() -> T>,
}

impl<T> Id<T> {
    /// Build an id from raw parts. The id is only a claim: every arena lookup checks it, so a
    /// forged or stale id resolves to nothing rather than to the wrong item.
    pub const fn from_raw_parts(index: u32, generation: NonZeroU32) -> Self {
        Self {
            index,
            generation,
            _marker: PhantomData,
        }
    }

    /// Slot index.
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Generation of the slot when this id was issued.
    pub const fn generation(self) -> NonZeroU32 {
        self.generation
    }
}

impl<T> Clone for Id<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Id<T> {}

impl<T> PartialEq for Id<T> {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.generation == other.generation
    }
}

impl<T> Eq for Id<T> {}

impl<T> Hash for Id<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64((u64::from(self.generation.get()) << 32) | u64::from(self.index));
    }
}

impl<T> PartialOrd for Id<T> {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Id<T> {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        (self.index, self.generation).cmp(&(other.index, other.generation))
    }
}

impl<T> fmt::Debug for Id<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id({}v{})", self.index, self.generation)
    }
}

/// A type that stores its own generation and free-list link, so the arena needs no wrapper
/// (and no extra bytes) per slot.
pub trait Slot: Sized {
    /// Generation of this slot (current item's generation, or the next one if vacant).
    fn generation(&self) -> NonZeroU32;
    /// `true` if the slot holds no item.
    fn is_vacant(&self) -> bool;
    /// Next vacant slot index ([`NO_INDEX`] = none). Only meaningful when vacant.
    fn next_free(&self) -> u32;
    /// Turn this slot into a vacant one with the given free-list link and generation.
    /// Implementations must drop or clear any data the item owned.
    fn vacate(&mut self, next_free: u32, generation: NonZeroU32);
}

/// Arena of `T` slots addressed by [`Id<T>`].
#[derive(Clone, Debug)]
pub struct SlotArena<T: Slot> {
    slots: Vec<T>,
    free_head: u32,
    live: u32,
    retired: u32,
    max_slots: u32,
}

impl<T: Slot> Default for SlotArena<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Slot> SlotArena<T> {
    /// An empty arena (up to `u32::MAX - 1` slots). Does not allocate.
    pub const fn new() -> Self {
        Self::with_max_slots(NO_INDEX - 1)
    }

    /// An empty arena that never grows beyond `max` slots (live + vacant + retired).
    pub const fn with_max_slots(max: u32) -> Self {
        let max = if max > NO_INDEX - 1 {
            NO_INDEX - 1
        } else {
            max
        };
        Self {
            slots: Vec::new(),
            free_head: NO_INDEX,
            live: 0,
            retired: 0,
            max_slots: max,
        }
    }

    /// Insert the item built by `make`, which receives the generation the item must report
    /// from [`Slot::generation`]. Reuses a vacant slot if there is one.
    pub fn insert_with(
        &mut self,
        make: impl FnOnce(NonZeroU32) -> T,
    ) -> Result<Id<T>, CapacityError> {
        if self.free_head != NO_INDEX {
            let index = self.free_head;
            let slot = self.slots.get_mut(index as usize).ok_or(CapacityError)?;
            if !slot.is_vacant() {
                // Corrupted free list; refuse rather than overwrite a live item.
                return Err(CapacityError);
            }
            let generation = slot.generation();
            let next = slot.next_free();
            *slot = make(generation);
            self.free_head = next;
            self.live += 1;
            return Ok(Id::from_raw_parts(index, generation));
        }
        let index = u32::try_from(self.slots.len()).map_err(|_| CapacityError)?;
        if index >= self.max_slots {
            return Err(CapacityError);
        }
        let generation = NonZeroU32::MIN;
        self.slots.push(make(generation));
        self.live += 1;
        Ok(Id::from_raw_parts(index, generation))
    }

    /// The item for `id`; `None` if the slot is vacant or its generation differs.
    pub fn get(&self, id: Id<T>) -> Option<&T> {
        self.slots
            .get(id.index as usize)
            .filter(|s| !s.is_vacant() && s.generation() == id.generation)
    }

    /// Mutable access to the item for `id`.
    pub fn get_mut(&mut self, id: Id<T>) -> Option<&mut T> {
        self.slots
            .get_mut(id.index as usize)
            .filter(|s| !s.is_vacant() && s.generation() == id.generation)
    }

    /// The live item at `index` (for internal links that store only an index).
    pub fn get_by_index(&self, index: u32) -> Option<&T> {
        self.slots.get(index as usize).filter(|s| !s.is_vacant())
    }

    /// Mutable access to the live item at `index`.
    pub fn get_by_index_mut(&mut self, index: u32) -> Option<&mut T> {
        self.slots
            .get_mut(index as usize)
            .filter(|s| !s.is_vacant())
    }

    /// The current id of the live item at `index`.
    pub fn id_of_index(&self, index: u32) -> Option<Id<T>> {
        self.get_by_index(index)
            .map(|s| Id::from_raw_parts(index, s.generation()))
    }

    /// Remove the item for `id`. Returns `false` if `id` is stale. The slot's generation is
    /// bumped; at `u32::MAX` the slot is retired instead of returning to the free list.
    pub fn remove(&mut self, id: Id<T>) -> bool {
        let free_head = self.free_head;
        let Some(slot) = self.get_mut(id) else {
            return false;
        };
        match id.generation.checked_add(1) {
            Some(next_gen) => {
                slot.vacate(free_head, next_gen);
                self.free_head = id.index;
            }
            None => {
                // Generation exhausted: keep the slot vacant forever, off the free list.
                slot.vacate(NO_INDEX, id.generation);
                self.retired += 1;
            }
        }
        self.live -= 1;
        true
    }

    /// Number of live items.
    pub const fn live(&self) -> u32 {
        self.live
    }

    /// Number of retired slots (generation exhausted, never reused).
    pub const fn retired(&self) -> u32 {
        self.retired
    }

    /// Number of slots ever created (live + vacant + retired); valid indices are below this.
    pub fn slot_count(&self) -> u32 {
        self.slots.len() as u32
    }

    /// Iterate over live items with their ids, in index order.
    pub fn iter(&self) -> impl Iterator<Item = (Id<T>, &T)> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.is_vacant())
            .map(|(i, s)| (Id::from_raw_parts(i as u32, s.generation()), s))
    }

    /// Iterate mutably over live items with their indices, in index order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (u32, &mut T)> + '_ {
        self.slots
            .iter_mut()
            .enumerate()
            .filter(|(_, s)| !s.is_vacant())
            .map(|(i, s)| (i as u32, s))
    }

    /// Bytes reserved on the heap.
    pub fn heap_bytes(&self) -> usize {
        self.slots.capacity() * core::mem::size_of::<T>()
    }

    /// Release unused capacity. Vacant slots are kept (they carry generations that must not
    /// be forgotten, or old ids could become valid again).
    pub fn shrink_to_fit(&mut self) {
        self.slots.shrink_to_fit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct S {
        value: u64,
        vacant: bool,
        next: u32,
        generation: NonZeroU32,
    }

    impl Slot for S {
        fn generation(&self) -> NonZeroU32 {
            self.generation
        }
        fn is_vacant(&self) -> bool {
            self.vacant
        }
        fn next_free(&self) -> u32 {
            self.next
        }
        fn vacate(&mut self, next_free: u32, generation: NonZeroU32) {
            self.vacant = true;
            self.next = next_free;
            self.generation = generation;
            self.value = 0;
        }
    }

    fn item(value: u64) -> impl FnOnce(NonZeroU32) -> S {
        move |generation| S {
            value,
            vacant: false,
            next: NO_INDEX,
            generation,
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(core::mem::size_of::<Id<S>>(), 8);
        assert_eq!(core::mem::size_of::<Option<Id<S>>>(), 8);
    }

    #[test]
    fn stale_id_rejected_after_reuse() {
        let mut a = SlotArena::new();
        let x = a.insert_with(item(1)).unwrap();
        assert_eq!(a.get(x).map(|s| s.value), Some(1));
        assert!(a.remove(x));
        assert!(!a.remove(x));
        assert!(a.get(x).is_none());
        assert!(a.get_by_index(x.index()).is_none());
        let y = a.insert_with(item(2)).unwrap();
        assert_eq!(y.index(), x.index(), "slot reused");
        assert_ne!(y.generation(), x.generation());
        assert!(a.get(x).is_none());
        assert!(a.get_mut(x).is_none());
        assert_eq!(a.get(y).map(|s| s.value), Some(2));
        assert_eq!(a.id_of_index(y.index()), Some(y));
        assert_eq!(a.live(), 1);
    }

    #[test]
    fn exhausted_generation_is_retired() {
        let mut a: SlotArena<S> = SlotArena::new();
        // Seed slot 0 as vacant with a generation close to the maximum.
        a.slots.push(S {
            value: 0,
            vacant: true,
            next: NO_INDEX,
            generation: NonZeroU32::new(u32::MAX - 1).unwrap(),
        });
        a.free_head = 0;
        let x = a.insert_with(item(1)).unwrap();
        assert_eq!(x.generation().get(), u32::MAX - 1);
        assert!(a.remove(x));
        let y = a.insert_with(item(2)).unwrap();
        assert_eq!((y.index(), y.generation().get()), (0, u32::MAX));
        assert!(a.remove(y));
        assert_eq!(a.retired(), 1);
        // Slot 0 is never handed out again; a new slot is appended.
        let z = a.insert_with(item(3)).unwrap();
        assert_eq!(z.index(), 1);
        assert!(a.get(x).is_none());
        assert!(a.get(y).is_none());
        assert_eq!(a.slot_count(), 2);
        assert_eq!(a.iter().count(), 1);
    }

    #[test]
    fn max_slots() {
        let mut a = SlotArena::with_max_slots(2);
        let x = a.insert_with(item(1)).unwrap();
        let _ = a.insert_with(item(2)).unwrap();
        assert_eq!(a.insert_with(item(3)).err(), Some(CapacityError));
        assert!(a.remove(x));
        assert!(a.insert_with(item(4)).is_ok());
    }

    #[test]
    fn forged_ids() {
        let mut a = SlotArena::new();
        let x = a.insert_with(item(1)).unwrap();
        let forged = Id::<S>::from_raw_parts(5, NonZeroU32::MIN);
        assert!(a.get(forged).is_none());
        let wrong_gen = Id::<S>::from_raw_parts(x.index(), NonZeroU32::new(9).unwrap());
        assert!(a.get(wrong_gen).is_none());
        assert!(!a.remove(wrong_gen));
        assert!(a.get_by_index(NO_INDEX).is_none());
    }

    #[test]
    fn iteration_and_heap() {
        let mut a = SlotArena::new();
        let ids: Vec<_> = (0..10).map(|v| a.insert_with(item(v)).unwrap()).collect();
        for id in ids.iter().step_by(2) {
            a.remove(*id);
        }
        let values: Vec<u64> = a.iter().map(|(_, s)| s.value).collect();
        assert_eq!(values, vec![1, 3, 5, 7, 9]);
        for (_, s) in a.iter_mut() {
            s.value += 100;
        }
        assert!(a.get_by_index_mut(1).is_some_and(|s| s.value == 101));
        assert!(a.heap_bytes() >= 10 * core::mem::size_of::<S>());
        a.shrink_to_fit();
        assert_eq!(a.slot_count(), 10);
        assert_eq!(format!("{:?}", ids[0]), "Id(0v1)");
    }
}
