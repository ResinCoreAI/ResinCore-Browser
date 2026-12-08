//! Parsing and timing-function tests of [`crate::anim`].

use super::*;
use crate::syntax::tokenize_items;

fn motion(decls: &[(PropId, &str)]) -> Option<Motion> {
    let mut m = Motion::default();
    for (p, v) in decls {
        let (items, _) = tokenize_items(v, 4096, 16);
        if !apply_longhand(&mut m, *p, &items, 0, items.len()) {
            return None;
        }
    }
    Some(m)
}

fn shorthand(sh: Sh, v: &str) -> Option<Motion> {
    let (items, _) = tokenize_items(v, 4096, 16);
    let lists = split_shorthand(sh, &items, 0, items.len())?;
    let mut m = Motion::default();
    for (&p, list) in crate::generated::shorthand_longhands(sh).iter().zip(lists) {
        if !apply_longhand(&mut m, p, &list, 0, list.len()) {
            return None;
        }
    }
    Some(m)
}

#[test]
fn longhands() {
    let m = motion(&[
        (PropId::AnimationName, "rise, none, \"spin\""),
        (PropId::AnimationDuration, ".8s, 250ms"),
        (
            PropId::AnimationTimingFunction,
            "cubic-bezier(.2, .8, .2, 1), steps(4, jump-none)",
        ),
        (PropId::AnimationIterationCount, "infinite, 2.5"),
        (PropId::AnimationDirection, "alternate-reverse"),
        (PropId::AnimationFillMode, "both, forwards"),
        (PropId::AnimationPlayState, "paused, running"),
        (PropId::AnimationDelay, "-1s"),
    ])
    .unwrap();
    assert_eq!(
        &*m.animation_name,
        &[Some("rise".into()), None, Some("spin".into())]
    );
    assert_eq!(&*m.animation_duration, &[800_000, 250_000]);
    assert_eq!(
        m.animation_timing_function[1],
        Easing::Steps(4, StepPosition::JumpNone)
    );
    assert_eq!(&*m.animation_iteration_count, &[INFINITE, 2500]);
    assert_eq!(&*m.animation_delay, &[-1_000_000]);
    let all: Vec<_> = m.animations().collect();
    assert_eq!(all.len(), 3);
    // Lists repeat to the length of `animation-name`.
    assert_eq!(all[2].0, Some("spin"));
    assert_eq!(all[2].1.duration, 800_000);
    assert_eq!(all[2].1.fill, FillMode::Both);
    assert!(all[0].1.paused && !all[1].1.paused);
    assert!(m.has_animations());

    // Invalid values.
    for (p, v) in [
        (PropId::AnimationDuration, "-1s"),
        (PropId::AnimationDuration, "1"),
        (PropId::AnimationTimingFunction, "cubic-bezier(2, 0, 1, 1)"),
        (PropId::AnimationTimingFunction, "steps(0)"),
        (PropId::AnimationTimingFunction, "steps(1, jump-none)"),
        (PropId::AnimationIterationCount, "-1"),
        (PropId::AnimationName, "initial, a"),
        (PropId::AnimationName, "a,,b"),
        (PropId::TransitionProperty, "none, color"),
    ] {
        assert!(motion(&[(p, v)]).is_none(), "{v}");
    }
}

#[test]
fn transition_lists() {
    let m = motion(&[
        (
            PropId::TransitionProperty,
            "opacity, transform, border-color, wobble",
        ),
        (PropId::TransitionDuration, ".3s, 1s"),
        (PropId::TransitionDelay, "0s"),
    ])
    .unwrap();
    assert!(m.has_transitions());
    assert_eq!(m.transition_for(PropId::Opacity).unwrap().duration, 300_000);
    assert_eq!(
        m.transition_for(PropId::Transform).unwrap().duration,
        1_000_000
    );
    assert_eq!(
        m.transition_for(PropId::BorderLeftColor).unwrap().duration,
        300_000
    );
    assert!(m.transition_for(PropId::Color).is_none());
    // `all` then a later specific entry: the later one wins for that property.
    let m = motion(&[
        (PropId::TransitionProperty, "all, color"),
        (PropId::TransitionDuration, "1s, 2s"),
    ])
    .unwrap();
    assert_eq!(
        m.transition_for(PropId::Opacity).unwrap().duration,
        1_000_000
    );
    assert_eq!(m.transition_for(PropId::Color).unwrap().duration, 2_000_000);
    // Zero duration and delay: nothing runs.
    assert!(!Motion::default().has_transitions());
}

#[test]
fn shorthands() {
    let m = shorthand(
        Sh::Animation,
        "rise .8s cubic-bezier(.2,.8,.2,1) .2s both, spin 12s linear infinite reverse paused",
    )
    .unwrap();
    assert_eq!(
        &*m.animation_name,
        &[Some("rise".into()), Some("spin".into())]
    );
    assert_eq!(&*m.animation_duration, &[800_000, 12_000_000]);
    assert_eq!(&*m.animation_delay, &[200_000, 0]);
    assert_eq!(&*m.animation_fill_mode, &[FillMode::Both, FillMode::None]);
    assert_eq!(&*m.animation_iteration_count, &[1000, INFINITE]);
    assert_eq!(
        &*m.animation_direction,
        &[Direction::Normal, Direction::Reverse]
    );
    assert_eq!(&*m.animation_paused, &[false, true]);
    assert_eq!(m.animation_timing_function[1], Easing::Linear);
    // A keyword that names a slot already filled is the name.
    let m = shorthand(Sh::Animation, "1s linear ease").unwrap();
    assert_eq!(&*m.animation_name, &[Some("ease".into())]);
    // `none` alone keeps the initial values.
    assert_eq!(shorthand(Sh::Animation, "none").unwrap(), Motion::default());
    assert!(shorthand(Sh::Animation, "a 1s 2s 3s").is_none());

    let m = shorthand(Sh::Transition, "opacity .3s ease-out, transform .5s .1s").unwrap();
    assert_eq!(
        m.transition_for(PropId::Opacity).unwrap().easing,
        Easing::EASE_OUT
    );
    let t = m.transition_for(PropId::Transform).unwrap();
    assert_eq!((t.duration, t.delay), (500_000, 100_000));
    let m = shorthand(Sh::Transition, "all .2s").unwrap();
    assert_eq!(m.transition_for(PropId::Width).unwrap().duration, 200_000);
    assert!(shorthand(Sh::Transition, "none, opacity 1s").is_none());
}

#[test]
fn keyframe_selectors_and_names() {
    let (items, _) = tokenize_items("from, 50%,to", 4096, 16);
    assert_eq!(
        keyframe_selectors(&items, 0, items.len()),
        Some(vec![0.0, 0.5, 1.0])
    );
    let (items, _) = tokenize_items("120%", 4096, 16);
    assert_eq!(keyframe_selectors(&items, 0, items.len()), None);
    let (items, _) = tokenize_items(" rise ", 4096, 16);
    assert_eq!(
        keyframes_name(&items, 0, items.len()).as_deref(),
        Some("rise")
    );
    let (items, _) = tokenize_items("none", 4096, 16);
    assert_eq!(keyframes_name(&items, 0, items.len()), None);
}

#[test]
fn timing_functions() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-4;
    assert_eq!(Easing::Linear.apply(0.3, false), 0.3);
    // `ease` at its control points' known values.
    assert!(close(Easing::EASE.apply(0.0, false), 0.0));
    assert!(close(Easing::EASE.apply(1.0, false), 1.0));
    assert!(close(Easing::EASE.apply(0.5, false), 0.8024));
    assert!(close(Easing::EASE_IN_OUT.apply(0.5, false), 0.5));
    assert!(Easing::EASE_IN.apply(0.25, false) < 0.25);
    assert!(Easing::EASE_OUT.apply(0.25, false) > 0.25);
    // Monotone and bounded.
    let mut prev = -1.0;
    for i in 0..=100 {
        let v = Easing::EASE.apply(f64::from(i) / 100.0, false);
        assert!(v >= prev - 1e-9 && (0.0..=1.0 + 1e-9).contains(&v));
        prev = v;
    }
    // Overshooting curves extrapolate past the ends.
    let back = Easing::CubicBezier([
        (0.34 * 65536.0) as i32,
        (1.56 * 65536.0) as i32,
        (0.64 * 65536.0) as i32,
        65536,
    ]);
    assert!(back.apply(0.6, false) > 1.0);
    assert!(close(back.apply(1.0, false), 1.0));
    // steps()
    let s = |n, p| Easing::Steps(n, p);
    assert_eq!(s(4, StepPosition::JumpEnd).apply(0.3, false), 0.25);
    assert_eq!(s(4, StepPosition::JumpStart).apply(0.3, false), 0.5);
    assert_eq!(s(4, StepPosition::JumpEnd).apply(1.0, false), 1.0);
    assert_eq!(s(1, StepPosition::JumpStart).apply(0.0, false), 1.0);
    assert_eq!(s(1, StepPosition::JumpStart).apply(0.0, true), 0.0);
    assert!((s(3, StepPosition::JumpNone).apply(0.5, false) - 0.5).abs() < 1e-12);
    assert_eq!(s(3, StepPosition::JumpBoth).apply(0.0, false), 0.25);
    assert_eq!(Easing::Linear.apply(f64::NAN, false), 0.0);
}
