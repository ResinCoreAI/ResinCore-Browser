//! The arithmetic of the flex layout algorithm that needs no layout: resolving flexible lengths
//! (CSS Flexbox 1 §9.7) and distributing free space (§9.5 step 12, §9.6 step 15, §8).
//!
//! Sizes are 1/64 px, flex factors are 1/1024 ([`crate::style::FLEX_FACTOR_SCALE`]); products
//! are taken in `i128`, so no input overflows.

use crate::geom::clamp;
use crate::style::FLEX_FACTOR_SCALE;

/// One item of a flex line, as §9.7 sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Flexible {
    /// Flex base size (inner).
    pub base: i32,
    /// Hypothetical main size: `base` clamped by `min` and `max` (inner).
    pub hypo: i32,
    /// Used min / max main size (inner); `min` wins over `max`.
    pub min: i32,
    pub max: i32,
    /// Margins, border and padding in the main axis.
    pub extra: i32,
    /// `flex-grow` / `flex-shrink` in 1/1024.
    pub grow: i32,
    pub shrink: i32,
}

fn clamp_min_max(v: i32, min: i32, max: i32) -> i32 {
    v.min(max).max(min).max(0)
}

/// Resolve the flexible lengths of one line whose items fill `avail` (inner main size of the
/// container minus the gaps): the target main size of each item (inner).
pub(crate) fn resolve(items: &[Flexible], avail: i32) -> Vec<i32> {
    let n = items.len();
    let mut target: Vec<i32> = items.iter().map(|i| i.hypo).collect();
    let mut frozen = vec![false; n];
    let outer_hypo: i64 = items
        .iter()
        .map(|i| i64::from(i.hypo) + i64::from(i.extra))
        .sum();
    let grow = outer_hypo < i64::from(avail);
    let factor = |i: &Flexible| -> i64 { i64::from(if grow { i.grow } else { i.shrink }.max(0)) };
    // Step 2: inflexible items.
    for (k, it) in items.iter().enumerate() {
        if factor(it) == 0 || (grow && it.base > it.hypo) || (!grow && it.base < it.hypo) {
            frozen[k] = true;
            target[k] = it.hypo;
        }
    }
    let free_now = |target: &[i32], frozen: &[bool]| -> i64 {
        let used: i64 = items
            .iter()
            .enumerate()
            .map(|(k, it)| {
                let size = if frozen[k] { target[k] } else { it.base };
                i64::from(size) + i64::from(it.extra)
            })
            .sum();
        i64::from(avail) - used
    };
    // Step 3.
    let initial = free_now(&target, &frozen);
    // Step 4: each round freezes at least one item.
    for _ in 0..=n {
        if frozen.iter().all(|&f| f) {
            break;
        }
        let mut remaining = free_now(&target, &frozen);
        let sum: i64 = items
            .iter()
            .enumerate()
            .filter(|(k, _)| !frozen[*k])
            .map(|(_, it)| factor(it))
            .sum();
        let scale = i64::from(FLEX_FACTOR_SCALE);
        if sum < scale {
            let scaled = (i128::from(initial) * i128::from(sum) / i128::from(scale)) as i64;
            if scaled.abs() < remaining.abs() {
                remaining = scaled;
            }
        }
        // Distribute.
        if remaining != 0 && sum > 0 {
            if grow {
                for (k, it) in items.iter().enumerate() {
                    if !frozen[k] {
                        let share =
                            i128::from(remaining) * i128::from(factor(it)) / i128::from(sum);
                        target[k] = clamp(i64::from(it.base).saturating_add(share as i64));
                    }
                }
            } else {
                let scaled =
                    |it: &Flexible| -> i128 { i128::from(factor(it)) * i128::from(it.base.max(0)) };
                let total: i128 = items
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| !frozen[*k])
                    .map(|(_, it)| scaled(it))
                    .sum();
                for (k, it) in items.iter().enumerate() {
                    if !frozen[k] {
                        let share = if total > 0 {
                            i128::from(remaining) * scaled(it) / total
                        } else {
                            0
                        };
                        target[k] = clamp(i64::from(it.base).saturating_add(share as i64));
                    }
                }
            }
        } else {
            for (k, it) in items.iter().enumerate() {
                if !frozen[k] {
                    target[k] = it.base;
                }
            }
        }
        // Fix min/max violations.
        let mut total_violation: i64 = 0;
        let mut violation = vec![0i64; n];
        for (k, it) in items.iter().enumerate() {
            if frozen[k] {
                continue;
            }
            let c = clamp_min_max(target[k], it.min, it.max);
            violation[k] = i64::from(c) - i64::from(target[k]);
            total_violation += violation[k];
            target[k] = c;
        }
        for k in 0..n {
            if frozen[k] {
                continue;
            }
            let freeze = match total_violation.signum() {
                0 => true,
                1 => violation[k] > 0,
                _ => violation[k] < 0,
            };
            if freeze {
                frozen[k] = true;
            }
        }
    }
    target
}

/// Where the free space of a line or a container goes: the offset before the first box and
/// the extra space between two boxes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Distribute {
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// `(offset of the first box, space added between boxes)` for `n` boxes and `free` space.
/// Space-* values fall back as CSS Flexbox 1 §8.2 (current text) says when `free` is
/// negative: `space-between` to `flex-start`, `space-around` / `space-evenly` to
/// `safe center`, which is the start when the boxes overflow.
pub(crate) fn distribute(how: Distribute, free: i32, n: usize) -> (i32, i32) {
    let n32 = i32::try_from(n).unwrap_or(i32::MAX).max(1);
    match how {
        Distribute::Start => (0, 0),
        Distribute::End => (free, 0),
        Distribute::Center => (free / 2, 0),
        Distribute::SpaceBetween => {
            if free <= 0 || n <= 1 {
                (0, 0)
            } else {
                (0, free / (n32 - 1))
            }
        }
        Distribute::SpaceAround => {
            if free <= 0 {
                // `safe center`: overflow goes to the end side.
                (0, 0)
            } else {
                let each = free / n32;
                (each / 2, each)
            }
        }
        Distribute::SpaceEvenly => {
            if free <= 0 {
                // `safe center`: overflow goes to the end side.
                (0, 0)
            } else {
                let each = free / (n32 + 1);
                (each, each)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PX: i32 = 64;

    fn item(base: i32, grow: i32, shrink: i32) -> Flexible {
        Flexible {
            base: base * PX,
            hypo: base * PX,
            min: 0,
            max: i32::MAX,
            extra: 0,
            grow: grow * 1024,
            shrink: shrink * 1024,
        }
    }

    #[test]
    fn grow_splits_free_space_by_factor() {
        let t = resolve(&[item(0, 1, 1), item(0, 3, 1)], 400 * PX);
        assert_eq!(t, vec![100 * PX, 300 * PX]);
    }

    #[test]
    fn shrink_is_weighted_by_base_size() {
        // 300 px over 200 px: shrink 100 in the ratio 100:200.
        let t = resolve(&[item(100, 0, 1), item(200, 0, 1)], 200 * PX);
        // Shares are truncated toward zero: at most one unit per item stays undistributed.
        assert!((t[0] + t[1] - 200 * PX).abs() <= 2, "{t:?}");
        assert_eq!(t[0], 100 * PX - 100 * PX / 3);
    }

    #[test]
    fn min_violation_freezes_and_redistributes() {
        let mut a = item(100, 0, 1);
        a.min = 90 * PX;
        let t = resolve(&[a, item(100, 0, 1)], 100 * PX);
        assert_eq!(t, vec![90 * PX, 10 * PX]);
    }

    #[test]
    fn factors_below_one_leave_free_space() {
        let half = Flexible {
            grow: 512,
            ..item(0, 0, 1)
        };
        let t = resolve(&[half], 100 * PX);
        assert_eq!(t, vec![50 * PX]);
    }

    #[test]
    fn inflexible_items_keep_their_hypothetical_size() {
        let t = resolve(&[item(50, 0, 0), item(10, 1, 1)], 100 * PX);
        assert_eq!(t, vec![50 * PX, 50 * PX]);
        let t = resolve(&[item(80, 0, 0), item(80, 0, 0)], 100 * PX);
        assert_eq!(t, vec![80 * PX, 80 * PX]);
    }

    #[test]
    fn huge_factors_do_not_overflow() {
        let big = Flexible {
            base: crate::geom::MAX_COORD,
            hypo: crate::geom::MAX_COORD,
            min: 0,
            max: i32::MAX,
            extra: crate::geom::MAX_COORD,
            grow: 1 << 24,
            shrink: 1 << 24,
        };
        let t = resolve(&[big, big, big], 0);
        assert!(t.iter().all(|&v| v >= 0));
        let t = resolve(&[item(0, 1 << 14, 1)], crate::geom::MAX_COORD);
        assert_eq!(t, vec![crate::geom::MAX_COORD]);
    }

    #[test]
    fn distribution_fallbacks() {
        assert_eq!(distribute(Distribute::SpaceBetween, 90, 4), (0, 30));
        assert_eq!(distribute(Distribute::SpaceBetween, -10, 4), (0, 0));
        assert_eq!(distribute(Distribute::SpaceAround, 80, 4), (10, 20));
        assert_eq!(distribute(Distribute::SpaceAround, -10, 4), (0, 0));
        assert_eq!(distribute(Distribute::SpaceEvenly, -10, 4), (0, 0));
        assert_eq!(distribute(Distribute::SpaceEvenly, 100, 4), (20, 20));
        assert_eq!(distribute(Distribute::Center, 10, 1), (5, 0));
    }
}
