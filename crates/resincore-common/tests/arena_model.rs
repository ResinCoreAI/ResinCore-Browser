//! `SlotArena` against a `HashMap` model: 100,000 random inserts and removes with a fixed seed
//! (phase-1 design §14.3 A).

use std::collections::HashMap;
use std::num::NonZeroU32;

use resincore_common::arena::{NO_INDEX, Slot};
use resincore_common::{Id, SlotArena};

struct Item {
    value: u64,
    next: u32,
    generation: NonZeroU32,
    vacant: bool,
}

impl Slot for Item {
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

/// SplitMix64: small, fixed-seed PRNG for reproducible tests.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn random_ops_match_hashmap_model() {
    let mut rng = Rng(0x5eed_0001);
    let mut arena: SlotArena<Item> = SlotArena::new();
    let mut model: HashMap<Id<Item>, u64> = HashMap::new();
    let mut live: Vec<Id<Item>> = Vec::new();
    let mut dead: Vec<Id<Item>> = Vec::new();
    for step in 0..100_000u64 {
        let roll = rng.below(100);
        if roll < 55 || live.is_empty() {
            let value = rng.next();
            let id = arena
                .insert_with(|generation| Item {
                    value,
                    next: NO_INDEX,
                    generation,
                    vacant: false,
                })
                .expect("insert");
            assert!(
                model.insert(id, value).is_none(),
                "step {step}: id reissued"
            );
            live.push(id);
        } else if roll < 90 {
            let k = rng.below(live.len());
            let id = live.swap_remove(k);
            assert!(arena.remove(id), "step {step}");
            assert!(model.remove(&id).is_some());
            dead.push(id);
        } else if !dead.is_empty() {
            // Stale ids stay dead, even after their slot was reused.
            let id = dead[rng.below(dead.len())];
            assert!(arena.get(id).is_none(), "step {step}: stale id resolved");
            assert!(!arena.remove(id), "step {step}: stale id removed");
        }
        if step % 1000 == 0 || step == 99_999 {
            assert_eq!(arena.live() as usize, model.len());
            for (id, value) in &model {
                assert_eq!(arena.get(*id).map(|i| i.value), Some(*value));
                assert_eq!(arena.id_of_index(id.index()), Some(*id));
            }
            assert_eq!(arena.iter().count(), model.len());
        }
    }
    assert!(arena.slot_count() < 100_000, "vacant slots are reused");
    for id in &dead {
        assert!(arena.get(*id).is_none());
    }
}
