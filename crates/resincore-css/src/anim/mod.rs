//! CSS animations and transitions (css-animations design §2–§5).
//!
//! - Values: the `animation-*` and `transition-*` longhands are kept in the sheet as items
//!   ([`crate::sheet::Value::Tokens`]) and computed into [`Motion`] (one list per longhand);
//!   the `animation` and `transition` shorthands are split into one list per longhand when
//!   parsed ([`split_shorthand`]).
//! - `@keyframes` rules are parsed by the stylesheet parser; the cascade computes one style per
//!   keyframe for each animated element ([`Keyframes`]).
//! - [`Easing`] evaluates timing functions; [`interp`] interpolates computed values;
//!   [`Animations`] is the runtime that starts, samples and ends animations and transitions.
//!
//! Times are integers (µs); progress and easing are `f64`, and every value that reaches a
//! pixel is rounded to fixed point first.

pub(crate) mod interp;
mod runtime;

use std::sync::Arc;

use crate::computed::ComputedStyle;
use crate::generated::{PROP_COUNT, PropId, Sh};
use crate::syntax::{BlockKind, Item, Token, block_contents, next_sibling, siblings};

pub use runtime::{Animations, SampleStats};

/// Most entries kept in one `animation-*` or `transition-*` list (more make the value invalid).
pub const MAX_LIST: usize = 32;
/// Most keyframe selectors kept in one `@keyframes` rule.
pub const MAX_KEYFRAMES: usize = 256;
/// Most `@keyframes` rules kept per style sheet.
pub const MAX_KEYFRAMES_RULES: usize = 1024;
/// Largest time kept (µs): one day.
pub const MAX_TIME_US: i64 = 86_400_000_000;
/// `animation-iteration-count: infinite`.
pub const INFINITE: u32 = u32::MAX;
/// Scale of iteration counts (`1000` = one iteration).
pub const ITERATION_SCALE: u32 = 1000;
/// Scale of `cubic-bezier()` control points (`65536` = 1.0).
const BEZIER_ONE: f64 = 65536.0;

/// A set of longhands (bit `p` = `PropId` number `p`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PropSet([u128; 2]);

const _: () = assert!(PROP_COUNT <= 256);

impl PropSet {
    /// Every longhand.
    pub(crate) const ALL: PropSet = PropSet([u128::MAX; 2]);

    pub(crate) fn insert(&mut self, p: PropId) {
        let n = p as usize;
        self.0[n / 128] |= 1u128 << (n % 128);
    }

    pub(crate) fn contains(&self, p: PropId) -> bool {
        let n = p as usize;
        self.0[n / 128] & (1u128 << (n % 128)) != 0
    }

    /// `true` when no longhand is in the set.
    pub fn is_empty(&self) -> bool {
        self.0 == [0; 2]
    }

    pub(crate) fn union(self, o: PropSet) -> PropSet {
        PropSet([self.0[0] | o.0[0], self.0[1] | o.0[1]])
    }

    /// The longhands in the set, in `PropId` order.
    pub(crate) fn iter(self) -> impl Iterator<Item = PropId> {
        crate::generated::ALL_PROPS
            .iter()
            .copied()
            .filter(move |p| self.contains(*p))
    }
}

/// `<step-position>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepPosition {
    /// `jump-start` / `start`.
    JumpStart,
    /// `jump-end` / `end`.
    JumpEnd,
    /// `jump-none`.
    JumpNone,
    /// `jump-both`.
    JumpBoth,
}

/// An `<easing-function>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Easing {
    /// `linear`.
    Linear,
    /// `cubic-bezier(x1, y1, x2, y2)` (and the `ease*` keywords), control points in 1/65536.
    CubicBezier([i32; 4]),
    /// `steps(n, position)` (and `step-start`/`step-end`).
    Steps(u32, StepPosition),
}

impl Default for Easing {
    fn default() -> Self {
        Easing::EASE
    }
}

const fn bz(x1: f64, y1: f64, x2: f64, y2: f64) -> Easing {
    Easing::CubicBezier([
        (x1 * BEZIER_ONE) as i32,
        (y1 * BEZIER_ONE) as i32,
        (x2 * BEZIER_ONE) as i32,
        (y2 * BEZIER_ONE) as i32,
    ])
}

impl Easing {
    /// `ease`.
    pub const EASE: Easing = bz(0.25, 0.1, 0.25, 1.0);
    /// `ease-in`.
    pub const EASE_IN: Easing = bz(0.42, 0.0, 1.0, 1.0);
    /// `ease-out`.
    pub const EASE_OUT: Easing = bz(0.0, 0.0, 0.58, 1.0);
    /// `ease-in-out`.
    pub const EASE_IN_OUT: Easing = bz(0.42, 0.0, 0.58, 1.0);

    /// The output progress for input progress `x` (CSS Easing 1 §2–§4). `before` is the
    /// "before flag" of `steps()` (the animation is in its before phase).
    pub fn apply(self, x: f64, before: bool) -> f64 {
        if !x.is_finite() {
            return 0.0;
        }
        match self {
            Easing::Linear => x,
            Easing::CubicBezier(p) => {
                let [x1, y1, x2, y2] = p.map(|v| f64::from(v) / BEZIER_ONE);
                cubic_bezier(x1, y1, x2, y2, x)
            }
            Easing::Steps(n, pos) => steps(n, pos, x, before),
        }
    }
}

/// `cubic-bezier()` at `x` (outside `[0, 1]` it continues along the end tangents).
fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    if x <= 0.0 {
        let slope = if x1 > 0.0 {
            y1 / x1
        } else if y1 == 0.0 && x2 > 0.0 {
            y2 / x2
        } else {
            0.0
        };
        return slope * x;
    }
    if x >= 1.0 {
        let slope = if x2 < 1.0 {
            (y2 - 1.0) / (x2 - 1.0)
        } else if y2 == 1.0 && x1 < 1.0 {
            (y1 - 1.0) / (x1 - 1.0)
        } else {
            0.0
        };
        return 1.0 + slope * (x - 1.0);
    }
    // B(t) = 3(1-t)²t·p1 + 3(1-t)t²·p2 + t³, as a·t³ + b·t² + c·t.
    let coef = |p1: f64, p2: f64| {
        let c = 3.0 * p1;
        let b = 3.0 * (p2 - p1) - c;
        let a = 1.0 - c - b;
        (a, b, c)
    };
    let (ax, bx, cx) = coef(x1, x2);
    let (ay, by, cy) = coef(y1, y2);
    let sx = |t: f64| ((ax * t + bx) * t + cx) * t;
    let dx = |t: f64| (3.0 * ax * t + 2.0 * bx) * t + cx;
    // Newton first, bisection when the slope is flat; both bounded. Only +, −, ×, ÷: the
    // result is the same on every platform.
    let mut t = x;
    let mut solved = false;
    for _ in 0..8 {
        let err = sx(t) - x;
        if err.abs() < 1e-7 {
            solved = true;
            break;
        }
        let d = dx(t);
        if d.abs() < 1e-6 {
            break;
        }
        t -= err / d;
    }
    if !solved || !(0.0..=1.0).contains(&t) {
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        t = x;
        for _ in 0..48 {
            let v = sx(t);
            if (v - x).abs() < 1e-7 {
                break;
            }
            if v < x {
                lo = t;
            } else {
                hi = t;
            }
            t = (lo + hi) / 2.0;
        }
    }
    ((ay * t + by) * t + cy) * t
}

/// `steps()` at `x` (CSS Easing 1 §4.1).
fn steps(n: u32, pos: StepPosition, x: f64, before: bool) -> f64 {
    let n = n.max(1);
    let nf = f64::from(n);
    let mut step = (x * nf).floor();
    if matches!(pos, StepPosition::JumpStart | StepPosition::JumpBoth) {
        step += 1.0;
    }
    if before && (x * nf).fract() == 0.0 {
        step -= 1.0;
    }
    if x >= 0.0 && step < 0.0 {
        step = 0.0;
    }
    let jumps = match pos {
        StepPosition::JumpStart | StepPosition::JumpEnd => nf,
        StepPosition::JumpNone => (nf - 1.0).max(1.0),
        StepPosition::JumpBoth => nf + 1.0,
    };
    if x <= 1.0 && step > jumps {
        step = jumps;
    }
    step / jumps
}

/// `animation-direction`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Direction {
    /// `normal`.
    #[default]
    Normal,
    /// `reverse`.
    Reverse,
    /// `alternate`.
    Alternate,
    /// `alternate-reverse`.
    AlternateReverse,
}

/// `animation-fill-mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillMode {
    /// `none`.
    #[default]
    None,
    /// `forwards`.
    Forwards,
    /// `backwards`.
    Backwards,
    /// `both`.
    Both,
}

impl FillMode {
    fn backwards(self) -> bool {
        matches!(self, FillMode::Backwards | FillMode::Both)
    }

    fn forwards(self) -> bool {
        matches!(self, FillMode::Forwards | FillMode::Both)
    }
}

/// One entry of `transition-property`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransitionTarget {
    /// `all`.
    All,
    /// `none` (only valid alone).
    None,
    /// A property (its longhands); an unknown name is an empty set.
    Props(PropSet),
}

/// Computed `animation-*` and `transition-*` values: one list per longhand, as declared
/// (lists are matched up when read, CSS Animations 1 §4.2). Not inherited.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Motion {
    /// `animation-name` (`None` = `none`).
    pub animation_name: Box<[Option<Box<str>>]>,
    /// `animation-duration` (µs; `auto` = 0).
    pub animation_duration: Box<[i64]>,
    /// `animation-timing-function`.
    pub animation_timing_function: Box<[Easing]>,
    /// `animation-delay` (µs, may be negative).
    pub animation_delay: Box<[i64]>,
    /// `animation-iteration-count` (in 1/[`ITERATION_SCALE`]; [`INFINITE`]).
    pub animation_iteration_count: Box<[u32]>,
    /// `animation-direction`.
    pub animation_direction: Box<[Direction]>,
    /// `animation-fill-mode`.
    pub animation_fill_mode: Box<[FillMode]>,
    /// `animation-play-state` (`true` = `paused`).
    pub animation_paused: Box<[bool]>,
    /// `transition-property`.
    pub transition_property: Box<[TransitionTarget]>,
    /// `transition-duration` (µs).
    pub transition_duration: Box<[i64]>,
    /// `transition-timing-function`.
    pub transition_timing_function: Box<[Easing]>,
    /// `transition-delay` (µs, may be negative).
    pub transition_delay: Box<[i64]>,
}

impl Default for Motion {
    fn default() -> Self {
        Motion {
            animation_name: Box::new([None]),
            animation_duration: Box::new([0]),
            animation_timing_function: Box::new([Easing::EASE]),
            animation_delay: Box::new([0]),
            animation_iteration_count: Box::new([ITERATION_SCALE]),
            animation_direction: Box::new([Direction::Normal]),
            animation_fill_mode: Box::new([FillMode::None]),
            animation_paused: Box::new([false]),
            transition_property: Box::new([TransitionTarget::All]),
            transition_duration: Box::new([0]),
            transition_timing_function: Box::new([Easing::EASE]),
            transition_delay: Box::new([0]),
        }
    }
}

/// The timing of one animation of an element (its lists matched up).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnimationTiming {
    /// Duration of one iteration, µs.
    pub duration: i64,
    /// Timing function of each keyframe interval without its own.
    pub easing: Easing,
    /// Delay, µs.
    pub delay: i64,
    /// Iterations in 1/[`ITERATION_SCALE`] ([`INFINITE`]).
    pub iterations: u32,
    /// Direction.
    pub direction: Direction,
    /// Fill mode.
    pub fill: FillMode,
    /// `animation-play-state: paused`.
    pub paused: bool,
}

/// The timing of a transition of one property.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TransitionTiming {
    /// Duration, µs.
    pub duration: i64,
    /// Timing function.
    pub easing: Easing,
    /// Delay, µs.
    pub delay: i64,
}

fn cyc<T: Copy>(list: &[T], i: usize, default: T) -> T {
    if list.is_empty() {
        default
    } else {
        list[i % list.len()]
    }
}

impl Motion {
    /// `true` if some `animation-name` is not `none`.
    pub fn has_animations(&self) -> bool {
        self.animation_name.iter().any(Option::is_some)
    }

    /// `true` if some transition could run (a property other than `none` with a positive
    /// combined duration).
    pub fn has_transitions(&self) -> bool {
        (0..self.transition_property.len()).any(|i| {
            !matches!(self.transition_property[i], TransitionTarget::None)
                && self.transition_timing(i).is_some()
        })
    }

    /// The animations: name (`None` = `none`) and timing, in `animation-name` order.
    pub fn animations(&self) -> impl Iterator<Item = (Option<&str>, AnimationTiming)> {
        (0..self.animation_name.len()).map(move |i| {
            let timing = AnimationTiming {
                duration: cyc(&self.animation_duration, i, 0),
                easing: cyc(&self.animation_timing_function, i, Easing::EASE),
                delay: cyc(&self.animation_delay, i, 0),
                iterations: cyc(&self.animation_iteration_count, i, ITERATION_SCALE),
                direction: cyc(&self.animation_direction, i, Direction::Normal),
                fill: cyc(&self.animation_fill_mode, i, FillMode::None),
                paused: cyc(&self.animation_paused, i, false),
            };
            (self.animation_name[i].as_deref(), timing)
        })
    }

    fn transition_timing(&self, i: usize) -> Option<TransitionTiming> {
        let t = TransitionTiming {
            duration: cyc(&self.transition_duration, i, 0).max(0),
            easing: cyc(&self.transition_timing_function, i, Easing::EASE),
            delay: cyc(&self.transition_delay, i, 0),
        };
        (t.duration.saturating_add(t.delay) > 0).then_some(t)
    }

    /// The transition of longhand `p`, if one could run: the last entry of
    /// `transition-property` that names it (CSS Transitions 1 §2).
    pub(crate) fn transition_for(&self, p: PropId) -> Option<TransitionTiming> {
        let i = self.transition_property.iter().rposition(|t| match t {
            TransitionTarget::All => true,
            TransitionTarget::None => false,
            TransitionTarget::Props(s) => s.contains(p),
        })?;
        self.transition_timing(i)
    }

    /// Every longhand some entry of `transition-property` names.
    pub(crate) fn transition_props(&self) -> PropSet {
        let mut s = PropSet::default();
        for t in self.transition_property.iter() {
            match t {
                TransitionTarget::All => return PropSet::ALL,
                TransitionTarget::None => {}
                TransitionTarget::Props(p) => s = s.union(*p),
            }
        }
        s
    }
}

/// One keyframe of an element's animation: its computed style (the element's cascade with the
/// keyframe's declarations added), the longhands it declares, and its own timing function.
#[derive(Clone, Debug)]
pub struct Keyframe {
    /// Offset, `0.0..=1.0`.
    pub offset: f64,
    /// Computed style at this keyframe.
    pub style: Arc<ComputedStyle>,
    /// Longhands the keyframe declares.
    pub props: PropSet,
    /// `animation-timing-function` declared in the keyframe (for the interval it starts).
    pub easing: Option<Easing>,
}

/// The keyframes of one `@keyframes` rule as computed for one element, by offset.
#[derive(Clone, Debug, Default)]
pub struct Keyframes {
    /// Keyframes sorted by offset (stable: equal offsets keep source order).
    pub frames: Vec<Keyframe>,
    /// Union of the keyframes' longhands.
    pub props: PropSet,
}

/// Animation data of one element after the cascade: per `animation-name` entry, the computed
/// keyframes (`None`: `none`, or no `@keyframes` rule of that name).
pub type ElementKeyframes = Arc<[Option<Arc<Keyframes>>]>;

/// Longhands that cannot be animated or transitioned (CSS Animations 1 §2: `animation-*` in a
/// keyframe are ignored; `display` is not transitioned without `allow-discrete`).
pub(crate) fn is_motion_prop(p: PropId) -> bool {
    use PropId as P;
    matches!(
        p,
        P::AnimationName
            | P::AnimationDuration
            | P::AnimationTimingFunction
            | P::AnimationDelay
            | P::AnimationIterationCount
            | P::AnimationDirection
            | P::AnimationFillMode
            | P::AnimationPlayState
            | P::TransitionProperty
            | P::TransitionDuration
            | P::TransitionTimingFunction
            | P::TransitionDelay
    )
}

// ------------------------------------------------------------------ parsing

/// Non-whitespace sibling indices of `s..e`.
fn comps(items: &[Item], s: usize, e: usize) -> Vec<usize> {
    siblings(items, s, e)
        .filter(|&k| !items[k].is_ws())
        .collect()
}

/// Split the components of `s..e` at top-level commas: `None` if an entry is empty or there
/// are more than [`MAX_LIST`] entries.
fn entries(items: &[Item], s: usize, e: usize) -> Option<Vec<Vec<usize>>> {
    let mut out = vec![Vec::new()];
    for k in comps(items, s, e) {
        if matches!(items[k], Item::Token(Token::Comma)) {
            if out.len() >= MAX_LIST {
                return None;
            }
            out.push(Vec::new());
        } else {
            out.last_mut()?.push(k);
        }
    }
    if out.iter().any(Vec::is_empty) {
        return None;
    }
    Some(out)
}

fn ident(it: &Item) -> Option<&str> {
    match it {
        Item::Token(Token::Ident(i)) => Some(i),
        _ => None,
    }
}

fn is_kw(it: &Item, kw: &str) -> bool {
    ident(it).is_some_and(|i| i.eq_ignore_ascii_case(kw))
}

/// A `<time>` in µs.
fn time(it: &Item) -> Option<i64> {
    let Item::Token(Token::Dimension(n, unit)) = it else {
        return None;
    };
    let f = if unit.eq_ignore_ascii_case("s") {
        1_000_000.0
    } else if unit.eq_ignore_ascii_case("ms") {
        1_000.0
    } else {
        return None;
    };
    let v = n.value * f;
    if !v.is_finite() {
        return None;
    }
    let m = MAX_TIME_US as f64;
    Some(v.clamp(-m, m).round() as i64)
}

/// An `<easing-function>` at component `k`.
fn easing(items: &[Item], k: usize) -> Option<Easing> {
    match items.get(k)? {
        Item::Token(Token::Ident(i)) => Some(match i.to_ascii_lowercase().as_str() {
            "linear" => Easing::Linear,
            "ease" => Easing::EASE,
            "ease-in" => Easing::EASE_IN,
            "ease-out" => Easing::EASE_OUT,
            "ease-in-out" => Easing::EASE_IN_OUT,
            "step-start" => Easing::Steps(1, StepPosition::JumpStart),
            "step-end" => Easing::Steps(1, StepPosition::JumpEnd),
            _ => return None,
        }),
        Item::Block {
            kind: BlockKind::Function(name),
            ..
        } => {
            let (s, e) = block_contents(items, k);
            let args: Vec<usize> = comps(items, s, e)
                .into_iter()
                .filter(|&a| !matches!(items[a], Item::Token(Token::Comma)))
                .collect();
            let commas = comps(items, s, e)
                .into_iter()
                .filter(|&a| matches!(items[a], Item::Token(Token::Comma)))
                .count();
            if commas + 1 != args.len() {
                return None;
            }
            match name.to_ascii_lowercase().as_str() {
                "cubic-bezier" if args.len() == 4 => {
                    let mut p = [0i32; 4];
                    for (i, &a) in args.iter().enumerate() {
                        let Item::Token(Token::Number(n)) = &items[a] else {
                            return None;
                        };
                        let v = n.value;
                        if !v.is_finite() || ((i == 0 || i == 2) && !(0.0..=1.0).contains(&v)) {
                            return None;
                        }
                        p[i] = (v.clamp(-1000.0, 1000.0) * BEZIER_ONE).round() as i32;
                    }
                    Some(Easing::CubicBezier(p))
                }
                "steps" if (1..=2).contains(&args.len()) => {
                    let Item::Token(Token::Number(n)) = &items[args[0]] else {
                        return None;
                    };
                    let count = n.int_value()?;
                    let pos = match args.get(1) {
                        None => StepPosition::JumpEnd,
                        Some(&a) => match ident(&items[a])?.to_ascii_lowercase().as_str() {
                            "jump-start" | "start" => StepPosition::JumpStart,
                            "jump-end" | "end" => StepPosition::JumpEnd,
                            "jump-none" => StepPosition::JumpNone,
                            "jump-both" => StepPosition::JumpBoth,
                            _ => return None,
                        },
                    };
                    let min = if pos == StepPosition::JumpNone { 2 } else { 1 };
                    if count < min {
                        return None;
                    }
                    Some(Easing::Steps(count as u32, pos))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn iteration_count(it: &Item) -> Option<u32> {
    if is_kw(it, "infinite") {
        return Some(INFINITE);
    }
    let Item::Token(Token::Number(n)) = it else {
        return None;
    };
    if !n.value.is_finite() || n.value < 0.0 {
        return None;
    }
    let max = f64::from(INFINITE - 1);
    Some((n.value * f64::from(ITERATION_SCALE)).round().min(max) as u32)
}

fn direction(it: &Item) -> Option<Direction> {
    Some(match ident(it)?.to_ascii_lowercase().as_str() {
        "normal" => Direction::Normal,
        "reverse" => Direction::Reverse,
        "alternate" => Direction::Alternate,
        "alternate-reverse" => Direction::AlternateReverse,
        _ => return None,
    })
}

fn fill_mode(it: &Item) -> Option<FillMode> {
    Some(match ident(it)?.to_ascii_lowercase().as_str() {
        "none" => FillMode::None,
        "forwards" => FillMode::Forwards,
        "backwards" => FillMode::Backwards,
        "both" => FillMode::Both,
        _ => return None,
    })
}

fn play_state(it: &Item) -> Option<bool> {
    Some(match ident(it)?.to_ascii_lowercase().as_str() {
        "running" => false,
        "paused" => true,
        _ => return None,
    })
}

/// An `animation-name` entry: `none` (→ `None`), a `<custom-ident>` or a `<string>`.
fn animation_name(it: &Item) -> Option<Option<Box<str>>> {
    match it {
        Item::Token(Token::Ident(i)) => {
            let l = i.to_ascii_lowercase();
            if l == "none" {
                return Some(None);
            }
            if matches!(
                l.as_str(),
                "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
            ) {
                return None;
            }
            Some(Some(i.clone()))
        }
        Item::Token(Token::String(s)) if !s.is_empty() => Some(Some(s.clone())),
        _ => None,
    }
}

/// A `transition-property` entry.
fn transition_target(it: &Item) -> Option<TransitionTarget> {
    let name = ident(it)?;
    let l = name.to_ascii_lowercase();
    match l.as_str() {
        "all" => return Some(TransitionTarget::All),
        "none" => return Some(TransitionTarget::None),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default" => return None,
        _ => {}
    }
    let mut set = PropSet::default();
    match crate::props::lookup_property(&l) {
        Some(crate::generated::PropName::Long(p)) => set.insert(p),
        Some(crate::generated::PropName::Short(sh)) => {
            for &p in crate::generated::shorthand_longhands(sh) {
                set.insert(p);
            }
        }
        None => {}
    }
    for p in set.iter() {
        if is_motion_prop(p) {
            return Some(TransitionTarget::Props(PropSet::default()));
        }
    }
    Some(TransitionTarget::Props(set))
}

/// Parse a list of single-component entries with `one`.
fn list<T>(items: &[Item], s: usize, e: usize, one: impl Fn(usize) -> Option<T>) -> Option<Vec<T>> {
    entries(items, s, e)?
        .into_iter()
        .map(|c| match c.as_slice() {
            [k] => one(*k),
            _ => None,
        })
        .collect()
}

/// Parse the value `s..e` of motion longhand `p` into `m`. Returns `false` (and leaves `m`
/// alone) if it is invalid.
pub(crate) fn apply_longhand(
    m: &mut Motion,
    p: PropId,
    items: &[Item],
    s: usize,
    e: usize,
) -> bool {
    use PropId as P;
    let times = |nonneg: bool| {
        list(items, s, e, |k| {
            if nonneg && is_kw(&items[k], "auto") {
                return Some(0);
            }
            time(&items[k]).filter(|t| !nonneg || *t >= 0)
        })
    };
    let ease = || list(items, s, e, |k| easing(items, k));
    macro_rules! set {
        ($field:ident, $v:expr) => {
            match $v {
                Some(v) => {
                    m.$field = v.into_boxed_slice();
                    true
                }
                None => false,
            }
        };
    }
    match p {
        P::AnimationName => set!(
            animation_name,
            list(items, s, e, |k| animation_name(&items[k]))
        ),
        P::AnimationDuration => set!(animation_duration, times(true)),
        P::AnimationTimingFunction => set!(animation_timing_function, ease()),
        P::AnimationDelay => set!(animation_delay, times(false)),
        P::AnimationIterationCount => set!(
            animation_iteration_count,
            list(items, s, e, |k| iteration_count(&items[k]))
        ),
        P::AnimationDirection => {
            set!(
                animation_direction,
                list(items, s, e, |k| direction(&items[k]))
            )
        }
        P::AnimationFillMode => {
            set!(
                animation_fill_mode,
                list(items, s, e, |k| fill_mode(&items[k]))
            )
        }
        P::AnimationPlayState => {
            set!(
                animation_paused,
                list(items, s, e, |k| play_state(&items[k]))
            )
        }
        P::TransitionProperty => {
            let Some(v) = list(items, s, e, |k| transition_target(&items[k])) else {
                return false;
            };
            // `none` is only valid alone.
            if v.len() > 1 && v.contains(&TransitionTarget::None) {
                return false;
            }
            m.transition_property = v.into_boxed_slice();
            true
        }
        P::TransitionDuration => set!(transition_duration, times(true)),
        P::TransitionTimingFunction => set!(transition_timing_function, ease()),
        P::TransitionDelay => set!(transition_delay, times(false)),
        _ => false,
    }
}

/// `true` if `s..e` is a valid value of motion longhand `p`.
pub(crate) fn valid_longhand(p: PropId, items: &[Item], s: usize, e: usize) -> bool {
    apply_longhand(&mut Motion::default(), p, items, s, e)
}

/// Copy items `k..next_sibling(k)` onto `out` (block ends rebased).
fn copy_component(items: &[Item], k: usize, out: &mut Vec<Item>) {
    let end = next_sibling(items, k).min(items.len());
    let base = out.len();
    for it in &items[k..end] {
        out.push(match it {
            Item::Block { kind, end: be } => Item::Block {
                kind: kind.clone(),
                end: ((*be as usize).clamp(k, end) - k + base) as u32,
            },
            t => t.clone(),
        });
    }
}

fn num_token(v: f64) -> Token {
    Token::Number(crate::syntax::Num {
        value: v,
        is_integer: v.fract() == 0.0,
        signed: false,
        repr: (0, 0),
    })
}

/// Split shorthand `animation` or `transition` into one item list per longhand (in
/// [`crate::generated::shorthand_longhands`] order), defaults filled in. `None` if invalid.
pub(crate) fn split_shorthand(
    sh: Sh,
    items: &[Item],
    s: usize,
    e: usize,
) -> Option<Vec<Vec<Item>>> {
    let list = entries(items, s, e)?;
    let n_longs = crate::generated::shorthand_longhands(sh).len();
    let mut out: Vec<Vec<Item>> = vec![Vec::new(); n_longs];
    let ident_tok = |s: &str| Item::Token(Token::Ident(s.into()));
    let zero_s = || {
        Item::Token(Token::Dimension(
            crate::syntax::Num {
                value: 0.0,
                is_integer: true,
                signed: false,
                repr: (0, 0),
            },
            "s".into(),
        ))
    };
    let n_entries = list.len();
    for (ei, entry) in list.into_iter().enumerate() {
        // Slot of each longhand: the component index, or `None` for the initial value.
        let mut slot: Vec<Option<usize>> = vec![None; n_longs];
        let mut times = 0;
        for k in entry {
            let it = &items[k];
            let placed = if sh == Sh::Animation {
                // name, duration, timing, delay, iterations, direction, fill, play-state.
                if let Some(_t) = time(it) {
                    let i = if times == 0 { 1 } else { 3 };
                    times += 1;
                    (times <= 2 && slot[i].is_none()).then_some(i)
                } else if slot[2].is_none() && easing(items, k).is_some() {
                    Some(2)
                } else if slot[4].is_none() && iteration_count(it).is_some() {
                    Some(4)
                } else if slot[5].is_none() && direction(it).is_some() {
                    Some(5)
                } else if slot[6].is_none() && fill_mode(it).is_some() {
                    Some(6)
                } else if slot[7].is_none() && play_state(it).is_some() {
                    Some(7)
                } else if slot[0].is_none() && animation_name(it).is_some() {
                    Some(0)
                } else {
                    None
                }
            } else {
                // property, duration, timing, delay.
                if let Some(_t) = time(it) {
                    let i = if times == 0 { 1 } else { 3 };
                    times += 1;
                    (times <= 2 && slot[i].is_none()).then_some(i)
                } else if slot[2].is_none() && easing(items, k).is_some() {
                    Some(2)
                } else if slot[0].is_none() && transition_target(it).is_some() {
                    // `none` only as the only entry.
                    if is_kw(it, "none") && n_entries > 1 {
                        None
                    } else {
                        Some(0)
                    }
                } else {
                    None
                }
            };
            let i = placed?;
            slot[i] = Some(k);
        }
        if sh == Sh::Animation && slot[1].is_some_and(|k| time(&items[k]).is_some_and(|t| t < 0)) {
            return None;
        }
        if sh == Sh::Transition && slot[1].is_some_and(|k| time(&items[k]).is_some_and(|t| t < 0)) {
            return None;
        }
        for (li, dst) in out.iter_mut().enumerate() {
            if ei > 0 {
                dst.push(Item::Token(Token::Comma));
            }
            match slot[li] {
                Some(k) => copy_component(items, k, dst),
                None => dst.push(match (sh, li) {
                    (Sh::Animation, 0) => ident_tok("none"),
                    (Sh::Animation, 1 | 3) | (Sh::Transition, 1 | 3) => zero_s(),
                    (_, 2) => ident_tok("ease"),
                    (Sh::Animation, 4) => Item::Token(num_token(1.0)),
                    (Sh::Animation, 5) => ident_tok("normal"),
                    (Sh::Animation, 6) => ident_tok("none"),
                    (Sh::Animation, 7) => ident_tok("running"),
                    _ => ident_tok("all"),
                }),
            }
        }
    }
    Some(out)
}

/// A keyframe selector list (`from`, `to`, `<percentage>`, comma-separated) as offsets.
pub(crate) fn keyframe_selectors(items: &[Item], s: usize, e: usize) -> Option<Vec<f64>> {
    let mut out = Vec::new();
    for entry in entries(items, s, e)? {
        let [k] = entry.as_slice() else {
            return None;
        };
        let v = match &items[*k] {
            Item::Token(Token::Ident(i)) if i.eq_ignore_ascii_case("from") => 0.0,
            Item::Token(Token::Ident(i)) if i.eq_ignore_ascii_case("to") => 1.0,
            Item::Token(Token::Percentage(n)) if (0.0..=100.0).contains(&n.value) => {
                n.value / 100.0
            }
            _ => return None,
        };
        out.push(v);
    }
    Some(out)
}

/// The name of a `@keyframes` prelude (`<custom-ident>` or `<string>`).
pub(crate) fn keyframes_name(items: &[Item], s: usize, e: usize) -> Option<Box<str>> {
    let c = comps(items, s, e);
    let [k] = c.as_slice() else {
        return None;
    };
    // `none` names no keyframes.
    animation_name(&items[*k]).flatten()
}

/// The timing function of a keyframe's `animation-timing-function` items.
pub(crate) fn keyframe_easing(items: &[Item]) -> Option<Easing> {
    let c = comps(items, 0, items.len());
    match c.as_slice() {
        [k] => easing(items, *k),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
