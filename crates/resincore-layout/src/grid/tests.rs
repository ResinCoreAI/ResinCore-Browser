//! Unit tests of grid placement and track sizing.

use super::*;
use spec::GridAreas;

const PX: i32 = 64;

fn px(n: i32) -> TrackSize {
    let b = TrackBreadth::Length(Length::Px(n * PX));
    TrackSize { min: b, max: b }
}

fn fr(n: u32) -> TrackSize {
    TrackSize {
        min: TrackBreadth::Auto,
        max: TrackBreadth::Fr(n * 1024),
    }
}

#[test]
fn auto_fill_counts_repetitions() {
    let list = vec![TrackEntry::Repeat(RepeatCount::AutoFill, vec![px(100)])];
    let (t, fit, _) = expand(&list, Some(350 * PX), 10 * PX);
    assert_eq!(t.len(), 3);
    assert!(fit.iter().all(|f| !f));
    let (t, _, _) = expand(&list, None, 0);
    assert_eq!(t.len(), 1);
}

#[test]
fn fr_tracks_share_free_space() {
    let mut t = tracks(&[px(100), fr(1), fr(2)], &[true; 3], &[]);
    size_tracks(&mut t, &[], Some(400 * PX), 0, true, None);
    let sizes: Vec<i32> = t.iter().map(|x| x.base / PX).collect();
    assert_eq!(sizes, vec![100, 100, 200]);
}

#[test]
fn fr_track_keeps_min_content() {
    let mut t = tracks(&[fr(1), fr(1)], &[true; 2], &[]);
    let c = [Contrib {
        span: (0, 1),
        min: 300 * PX,
        max: 400 * PX,
    }];
    size_tracks(&mut t, &c, Some(400 * PX), 0, true, None);
    assert_eq!(t[0].base, 300 * PX);
    assert_eq!(t[1].base, 100 * PX);
}

#[test]
fn auto_placement_wraps_rows() {
    let spec = GridSpec {
        columns: vec![TrackEntry::Repeat(RepeatCount::Count(3), vec![fr(1)])],
        ..GridSpec::default()
    };
    let a = GridLine::Auto;
    let s2 = GridLine::Span(2);
    let lines = vec![
        (&a, &a, &a, &a),
        (&a, &a, &s2, &a),
        (&a, &a, &s2, &a),
        (&a, &a, &a, &a),
    ];
    let p = place_items(&spec, &lines, Some(300 * PX), None, 0, 0);
    assert_eq!(p.areas[0], ((0, 1), (0, 1)));
    assert_eq!(p.areas[1], ((1, 3), (0, 1)));
    assert_eq!(p.areas[2], ((0, 2), (1, 2)));
    assert_eq!(p.areas[3], ((2, 3), (1, 2)));
    assert_eq!(p.rows.len(), 2);
}

#[test]
fn negative_lines_and_areas() {
    let spec = GridSpec {
        columns: vec![TrackEntry::Single(px(10)), TrackEntry::Single(px(20))],
        areas: Some(GridAreas {
            rows: 2,
            columns: 2,
            areas: vec![("main".into(), [1, 2, 0, 2])],
        }),
        ..GridSpec::default()
    };
    let a = GridLine::Auto;
    let last = GridLine::Line(-1);
    let one = GridLine::Line(1);
    let main = GridLine::Area("main".into());
    let lines = vec![(&a, &a, &one, &last), (&main, &main, &main, &main)];
    let p = place_items(&spec, &lines, Some(100 * PX), None, 0, 0);
    assert_eq!(p.areas[0], ((0, 2), (0, 1)));
    assert_eq!(p.areas[1], ((0, 2), (1, 2)));
}

#[test]
fn huge_spans_stay_bounded() {
    let spec = GridSpec::default();
    let s = GridLine::Span(u16::MAX);
    let l = GridLine::Line(i32::MAX);
    let lines = vec![(&s, &s, &s, &s); 50];
    let p = place_items(&spec, &lines, Some(100), None, 0, 0);
    assert!(p.cols.len() <= 3 * MAX_LINE as usize);
    let lines = vec![(&l, &s, &l, &s); 5];
    let p = place_items(&spec, &lines, Some(100), None, 0, 0);
    assert!(p.cols.len() <= 3 * MAX_LINE as usize);
}

fn names(n: &[&str]) -> TrackEntry {
    TrackEntry::Names(n.iter().map(|&s| Arc::from(s)).collect())
}

#[test]
fn named_lines_place_items() {
    // [full-start] 10px [content-start] 20px [content-end] 10px [full-end]
    let spec = GridSpec {
        columns: vec![
            names(&["full-start"]),
            TrackEntry::Single(px(10)),
            names(&["content-start"]),
            TrackEntry::Single(px(20)),
            names(&["content-end"]),
            TrackEntry::Single(px(10)),
            names(&["full-end"]),
        ],
        ..GridSpec::default()
    };
    let a = GridLine::Auto;
    let content = GridLine::Area("content".into());
    let full = GridLine::Area("full".into());
    let fs = GridLine::Area("full-start".into());
    let ce = GridLine::Area("content-end".into());
    let missing = GridLine::Area("nowhere".into());
    let lines = vec![
        (&a, &a, &content, &content),
        (&a, &a, &full, &full),
        (&a, &a, &fs, &ce),
        (&a, &a, &missing, &a),
    ];
    let p = place_items(&spec, &lines, Some(100 * PX), None, 0, 0);
    assert_eq!(p.areas[0].0, (1, 2));
    assert_eq!(p.areas[1].0, (0, 3));
    assert_eq!(p.areas[2].0, (0, 2));
    // An unknown name is the first implicit line after the explicit grid.
    assert_eq!(p.areas[3].0, (4, 5));
}

#[test]
fn nth_named_lines_and_named_spans() {
    // repeat(3, [c] 10px) [end]
    let spec = GridSpec {
        columns: vec![
            TrackEntry::NamedRepeat(
                RepeatCount::Count(3),
                vec![px(10)],
                vec![vec![Arc::from("c")], Vec::new()],
            ),
            names(&["end"]),
        ],
        ..GridSpec::default()
    };
    let a = GridLine::Auto;
    let c2 = GridLine::Named("c".into(), 2);
    let c_last = GridLine::Named("c".into(), -1);
    let c5 = GridLine::Named("c".into(), 5);
    let one = GridLine::Line(1);
    let span_c2 = GridLine::SpanNamed("c".into(), 2);
    let end = GridLine::Area("end".into());
    let span_c = GridLine::SpanNamed("c".into(), 1);
    let lines = vec![
        (&a, &a, &c2, &a),
        (&a, &a, &c_last, &a),
        (&a, &a, &c5, &a),
        (&a, &a, &one, &span_c2),
        (&a, &a, &span_c, &end),
    ];
    let p = place_items(&spec, &lines, Some(100 * PX), None, 0, 0);
    assert_eq!(p.areas[0].0, (1, 2));
    assert_eq!(p.areas[1].0, (2, 3));
    // Only 3 lines are named `c`: the 5th is the 2nd implicit line after the grid.
    assert_eq!(p.areas[2].0, (5, 6));
    assert_eq!(p.areas[3].0, (0, 2));
    // `span c` back from line `end` (3) reaches the last `c` line (2).
    assert_eq!(p.areas[4].0, (2, 3));
}
