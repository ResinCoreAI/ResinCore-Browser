//! The animation runtime (css-animations design §3–§4): which animations and transitions run
//! on which element, since when, and the styles they give at a time.
//!
//! [`Animations::update`] runs after every cascade with the new base styles (and the styles
//! that were shown until then, for transitions); [`Animations::sample`] runs per frame and
//! returns the base styles with the animated elements' styles replaced. No cascade runs per
//! frame.

use std::collections::HashMap;
use std::sync::Arc;

use resincore_dom::{Document, NodeId, NodeKind};

use super::interp::{interpolate, is_interpolable, same};
use super::{
    AnimationTiming, Direction, INFINITE, ITERATION_SCALE, Keyframes, MAX_LIST, PropSet,
    TransitionTiming, is_motion_prop,
};
use crate::cascade::{Styles, copy_prop};
use crate::computed::ComputedStyle;
use crate::generated::{PROP_INHERITED, PropId};

/// Most elements with running animations or transitions; the rest keep their base style.
pub const MAX_ANIMATED_ELEMENTS: usize = 4096;
/// Most descendants that take an animated inherited value, per animated element.
pub const MAX_INHERITING_DESCENDANTS: usize = 4096;

/// One CSS animation on an element.
#[derive(Clone, Debug)]
struct RunAnim {
    name: Box<str>,
    /// `None`: no `@keyframes` of that name (the animation runs but changes nothing).
    frames: Option<Arc<Keyframes>>,
    timing: AnimationTiming,
    /// Start time (µs); `None` until the next frame time is known.
    start: Option<i64>,
    /// Local time held while paused.
    hold: Option<i64>,
}

/// One CSS transition of one property.
#[derive(Clone, Debug)]
struct RunTrans {
    prop: PropId,
    from: Arc<ComputedStyle>,
    to: Arc<ComputedStyle>,
    timing: TransitionTiming,
    start: Option<i64>,
}

#[derive(Clone, Debug, Default)]
struct Run {
    anims: Vec<RunAnim>,
    trans: Vec<RunTrans>,
}

/// What a [`Animations::sample`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SampleStats {
    /// Elements whose style an animation or transition replaced.
    pub animated: usize,
    /// The styles differ from the previous sample (layout and paint must run).
    pub changed: bool,
    /// Some animation or transition is still running: more frames are needed.
    pub active: bool,
}

/// Running animations and transitions of one document.
#[derive(Clone, Debug, Default)]
pub struct Animations {
    elements: HashMap<NodeId, Run>,
    /// The latest frame time (µs).
    now: Option<i64>,
    /// Element styles of the previous sample.
    last: Vec<(NodeId, Arc<ComputedStyle>)>,
    active: bool,
}

/// Where an animation is in its timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Before,
    Active,
    After,
}

/// The iteration progress of an animation at local time `local` (µs since its start, CSS
/// Animations 1 §4 / Web Animations 1 §4.8): `None` when it has no effect at that time, and
/// whether it is still running.
fn iteration_progress(t: &AnimationTiming, local: i64) -> (Option<(f64, bool)>, bool) {
    let dur = t.duration.max(0) as f64;
    let iters = if t.iterations == INFINITE {
        f64::INFINITY
    } else {
        f64::from(t.iterations) / f64::from(ITERATION_SCALE)
    };
    let active_dur = if dur == 0.0 || iters == 0.0 {
        0.0
    } else {
        dur * iters
    };
    let delay = t.delay as f64;
    let local = local as f64;
    let phase = if local < delay {
        Phase::Before
    } else if local >= delay + active_dur {
        Phase::After
    } else {
        Phase::Active
    };
    let running = phase != Phase::After;
    let overall = match phase {
        Phase::Before if t.fill.backwards() => 0.0,
        Phase::Active => (local - delay) / dur,
        Phase::After if t.fill.forwards() => {
            if iters.is_finite() {
                iters
            } else {
                0.0
            }
        }
        _ => return (None, running),
    };
    let mut index = overall.floor();
    let mut simple = overall - index;
    if phase == Phase::After && simple == 0.0 && iters > 0.0 {
        simple = 1.0;
        index -= 1.0;
    }
    if index < 0.0 {
        index = 0.0;
    }
    let odd = (index % 2.0) == 1.0;
    let reverse = match t.direction {
        Direction::Normal => false,
        Direction::Reverse => true,
        Direction::Alternate => odd,
        Direction::AlternateReverse => !odd,
    };
    let p = if reverse { 1.0 - simple } else { simple };
    (Some((p, phase == Phase::Before)), running)
}

/// Apply keyframes at iteration progress `p` to `s` (`base`: the element's style without
/// animations, the value of keyframes 0% and 100% where they do not declare a property).
fn apply_keyframes(
    s: &mut ComputedStyle,
    base: &ComputedStyle,
    frames: &Keyframes,
    easing: super::Easing,
    p: f64,
    before: bool,
) {
    let mut list: Vec<(f64, &ComputedStyle, Option<super::Easing>)> = Vec::new();
    for prop in frames.props.iter() {
        if is_motion_prop(prop) {
            continue;
        }
        list.clear();
        for f in &frames.frames {
            if f.props.contains(prop) {
                list.push((f.offset, &f.style, f.easing));
            }
        }
        if list.first().is_none_or(|f| f.0 > 0.0) {
            list.insert(0, (0.0, base, None));
        }
        if list.last().is_some_and(|f| f.0 < 1.0) {
            list.push((1.0, base, None));
        }
        if list.len() < 2 {
            if let Some(f) = list.first() {
                copy_prop(s, f.1, prop);
            }
            continue;
        }
        // The interval: the last keyframe at or before `p`, and the next one.
        let n = list.len();
        let i = if p < 0.0 {
            0
        } else if p >= 1.0 {
            // The last keyframe at offset 1 that has a successor... use the final interval.
            let first_one = list.iter().position(|f| f.0 >= 1.0).unwrap_or(n - 1);
            first_one.saturating_sub(1).min(n - 2)
        } else {
            list.iter().rposition(|f| f.0 <= p).unwrap_or(0).min(n - 2)
        };
        let (a, b) = (list[i], list[i + 1]);
        if b.0 <= a.0 {
            copy_prop(s, b.1, prop);
            continue;
        }
        let local = (p - a.0) / (b.0 - a.0);
        let e = a.2.unwrap_or(easing).apply(local, before);
        interpolate(s, a.1, b.1, prop, e);
    }
}

/// Point `node` and its text children (which share its style) at group `id`.
fn set_with_text(out: &mut Styles, doc: &Document, node: NodeId, id: crate::StyleId) {
    let old = out.style_id(node);
    out.set(node, id);
    let Some(n) = doc.get(node) else { return };
    let mut c = n.first_child();
    while let Some(ch) = c {
        if ch.kind() == NodeKind::Text && out.style_id(ch.id()) == old {
            out.set(ch.id(), id);
        }
        c = ch.next_sibling();
    }
}

/// Give descendants of `node` that inherited `props` from it (their value equals `old`'s) the
/// values of `new` (css-animations design §4: an approximation of inheritance that needs no
/// cascade).
fn propagate(
    out: &mut Styles,
    doc: &Document,
    node: NodeId,
    old: &ComputedStyle,
    new: &ComputedStyle,
    props: &[PropId],
) {
    let Some(n) = doc.get(node) else { return };
    let mut stack: Vec<NodeId> = Vec::new();
    let push_children = |stack: &mut Vec<NodeId>, id: NodeId| {
        let Some(n) = doc.get(id) else { return };
        let mut c = n.last_child();
        while let Some(ch) = c {
            if ch.kind() == NodeKind::Element {
                stack.push(ch.id());
            }
            c = ch.prev_sibling();
        }
    };
    push_children(&mut stack, n.id());
    let mut seen = 0usize;
    while let Some(id) = stack.pop() {
        seen += 1;
        if seen > MAX_INHERITING_DESCENDANTS {
            break;
        }
        let Some(ds) = out.get(id) else { continue };
        let mut ns: Option<ComputedStyle> = None;
        for &p in props {
            if same(ds, old, p) {
                copy_prop(ns.get_or_insert_with(|| ds.clone()), new, p);
            }
        }
        if let Some(ns) = ns {
            let gid = out.push_group(Arc::new(ns));
            set_with_text(out, doc, id, gid);
            push_children(&mut stack, id);
        }
    }
}

impl Animations {
    /// No animations.
    pub fn new() -> Animations {
        Animations::default()
    }

    /// `true` if no animation or transition is known (finished ones with a fill count).
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// Number of elements with animations or transitions.
    pub fn element_count(&self) -> usize {
        self.elements.len()
    }

    /// `true` if some animation or transition still runs (frames are needed).
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// The latest frame time (µs).
    pub fn now(&self) -> Option<i64> {
        self.now
    }

    /// Start, keep or stop animations and transitions after a cascade. `base` is the new
    /// cascade result; `shown` the styles displayed until now (`None` on the first cascade
    /// of a document: no transitions start).
    pub fn update(&mut self, base: &Styles, shown: Option<&Styles>) {
        let mut next: HashMap<NodeId, Run> = HashMap::new();
        let now = self.now;
        for (node, kfs) in base.motion_nodes() {
            if next.len() >= MAX_ANIMATED_ELEMENTS {
                break;
            }
            let (Some(bid), node) = (base.style_id(*node), *node) else {
                continue;
            };
            let Some(base_arc) = base.style_arc(bid) else {
                continue;
            };
            let Some(m) = base_arc.motion.as_deref() else {
                continue;
            };
            let mut old = self.elements.remove(&node).unwrap_or_default();
            // Animations: matched by name, in order (CSS Animations 1 §3).
            let mut anims: Vec<RunAnim> = Vec::new();
            for (i, (name, timing)) in m.animations().enumerate() {
                let Some(name) = name else { continue };
                if anims.len() >= MAX_LIST {
                    break;
                }
                let frames = kfs.as_ref().and_then(|k| k.get(i).cloned().flatten());
                match old.anims.iter().position(|a| &*a.name == name) {
                    Some(pos) => {
                        let mut a = old.anims.remove(pos);
                        if timing.paused && a.hold.is_none() {
                            let local = now.zip(a.start).map_or(0, |(n, s)| n.saturating_sub(s));
                            a.hold = Some(local);
                        } else if !timing.paused {
                            if let Some(h) = a.hold.take() {
                                a.start = now.map(|n| n.saturating_sub(h));
                            }
                        }
                        a.timing = timing;
                        a.frames = frames;
                        anims.push(a);
                    }
                    None => anims.push(RunAnim {
                        name: name.into(),
                        frames,
                        timing,
                        start: None,
                        hold: timing.paused.then_some(0),
                    }),
                }
            }
            // Properties the animations set: animations win over transitions.
            let animated = anims
                .iter()
                .filter_map(|a| a.frames.as_ref())
                .fold(PropSet::default(), |s, f| s.union(f.props));
            // Transitions (CSS Transitions 1 §3).
            let mut trans = std::mem::take(&mut old.trans);
            let declared = m.transition_props();
            trans.retain(|t| declared.contains(t.prop) && m.transition_for(t.prop).is_some());
            let shown_arc =
                shown.and_then(|s| s.style_id(node).and_then(|id| s.style_arc(id).cloned()));
            if let Some(sa) = shown_arc.filter(|sa| !Arc::ptr_eq(sa, base_arc)) {
                if *sa != **base_arc {
                    for p in declared.iter() {
                        if !is_interpolable(p) || animated.contains(p) {
                            continue;
                        }
                        let Some(timing) = m.transition_for(p) else {
                            continue;
                        };
                        if same(&sa, base_arc, p) {
                            // Unchanged: a transition towards another value is cancelled.
                            trans.retain(|t| t.prop != p || same(&t.to, base_arc, p));
                            continue;
                        }
                        if let Some(t) = trans
                            .iter_mut()
                            .find(|t| t.prop == p && same(&t.to, base_arc, p))
                        {
                            t.to = base_arc.clone();
                            continue;
                        }
                        trans.retain(|t| t.prop != p);
                        if trans.len() < MAX_LIST * 4 {
                            trans.push(RunTrans {
                                prop: p,
                                from: sa.clone(),
                                to: base_arc.clone(),
                                timing,
                                start: None,
                            });
                        }
                    }
                }
            }
            if !anims.is_empty() || !trans.is_empty() {
                next.insert(node, Run { anims, trans });
            }
        }
        self.elements = next;
        if !self.elements.is_empty() {
            // New animations need a frame to get a start time.
            self.active = true;
        }
    }

    /// The styles at time `now` (µs, the frame time; `None` keeps the last one): `base` with
    /// every animated element's style replaced. Animations and transitions that started
    /// since the last frame get `now` as their start time; with `None` they are sampled at
    /// their start.
    pub fn sample(
        &mut self,
        now: Option<i64>,
        doc: &Document,
        base: &Styles,
    ) -> (Styles, SampleStats) {
        let frame = now;
        if now.is_some() {
            self.now = now;
        }
        let now = self.now;
        let mut out = base.clone();
        let mut stats = SampleStats::default();
        let mut current: Vec<(NodeId, Arc<ComputedStyle>)> = Vec::new();
        for (node, _) in base.motion_nodes() {
            let node = *node;
            let Some(run) = self.elements.get_mut(&node) else {
                continue;
            };
            let Some(base_style) = base.style_id(node).and_then(|id| base.style_arc(id)) else {
                continue;
            };
            // Pending start times take this frame's time (none yet: sampled at their start).
            if let Some(n) = frame {
                for a in &mut run.anims {
                    if a.start.is_none() && a.hold.is_none() {
                        a.start = Some(n);
                    }
                }
                for t in &mut run.trans {
                    t.start.get_or_insert(n);
                }
            }
            // An ancestor may have changed an inherited value already.
            let Some(cur) = out.get(node).cloned() else {
                continue;
            };
            let mut s = cur.clone();
            let mut touched = PropSet::default();
            run.trans.retain(|t| {
                let local = now
                    .zip(t.start)
                    .map_or(0, |(n, st)| n.saturating_sub(st))
                    .saturating_sub(t.timing.delay);
                touched.insert(t.prop);
                if local < 0 {
                    copy_prop(&mut s, &t.from, t.prop);
                    stats.active = true;
                    true
                } else if t.timing.duration <= 0 || local >= t.timing.duration {
                    copy_prop(&mut s, &t.to, t.prop);
                    false
                } else {
                    let x = local as f64 / t.timing.duration as f64;
                    let e = t.timing.easing.apply(x, false);
                    interpolate(&mut s, &t.from, &t.to, t.prop, e);
                    stats.active = true;
                    true
                }
            });
            for a in &run.anims {
                let local = a
                    .hold
                    .unwrap_or_else(|| now.zip(a.start).map_or(0, |(n, st)| n.saturating_sub(st)));
                let (progress, running) = iteration_progress(&a.timing, local);
                if running && !a.timing.paused && a.frames.is_some() {
                    stats.active = true;
                }
                let (Some(frames), Some((p, before))) = (a.frames.as_ref(), progress) else {
                    continue;
                };
                touched = touched.union(frames.props);
                apply_keyframes(&mut s, base_style, frames, a.timing.easing, p, before);
            }
            if s == cur {
                continue;
            }
            stats.animated += 1;
            let inherited: Vec<PropId> = touched
                .iter()
                .filter(|&p| PROP_INHERITED[p as usize] && !same(&cur, &s, p))
                .collect();
            let s = Arc::new(s);
            let id = out.push_group(s.clone());
            set_with_text(&mut out, doc, node, id);
            if !inherited.is_empty() {
                propagate(&mut out, doc, node, &cur, &s, &inherited);
            }
            current.push((node, s));
        }
        stats.changed = current.len() != self.last.len()
            || current
                .iter()
                .zip(&self.last)
                .any(|(a, b)| a.0 != b.0 || (!Arc::ptr_eq(&a.1, &b.1) && *a.1 != *b.1));
        self.last = current;
        self.active = stats.active;
        (out, stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::{Easing, FillMode};

    fn timing(duration: i64, delay: i64, iterations: u32) -> AnimationTiming {
        AnimationTiming {
            duration,
            easing: Easing::Linear,
            delay,
            iterations,
            direction: Direction::Normal,
            fill: FillMode::None,
            paused: false,
        }
    }

    #[test]
    fn phases_fill_and_direction() {
        let mut t = timing(1000, 500, ITERATION_SCALE);
        assert_eq!(iteration_progress(&t, 0), (None, true));
        assert_eq!(iteration_progress(&t, 1000), (Some((0.5, false)), true));
        assert_eq!(iteration_progress(&t, 1500), (None, false));
        t.fill = FillMode::Both;
        assert_eq!(iteration_progress(&t, 0), (Some((0.0, true)), true));
        assert_eq!(iteration_progress(&t, 9999), (Some((1.0, false)), false));
        t.direction = Direction::Alternate;
        t.iterations = 2 * ITERATION_SCALE;
        t.delay = 0;
        assert_eq!(iteration_progress(&t, 250).0, Some((0.25, false)));
        assert_eq!(iteration_progress(&t, 1250).0, Some((0.75, false)));
        // Ends after the second (reversed) iteration at 0.
        assert_eq!(iteration_progress(&t, 5000).0, Some((0.0, false)));
        t.iterations = INFINITE;
        assert_eq!(
            iteration_progress(&t, 1_000_000_250),
            (Some((0.25, false)), true)
        );
        // Fractional iteration counts stop part-way.
        let mut f = timing(1000, 0, 1500);
        f.fill = FillMode::Forwards;
        assert_eq!(iteration_progress(&f, 5000).0, Some((0.5, false)));
        // A negative delay starts part-way through.
        let n = timing(1000, -250, ITERATION_SCALE);
        assert_eq!(iteration_progress(&n, 0).0, Some((0.25, false)));
    }
}
