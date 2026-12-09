//! `Date` and `Intl` in a local time zone other than UTC. Each runtime gets a `DateHost` with
//! its own [`TimeZone`], so nothing depends on the machine's zone or on the process-wide one.
//! The expected values are what Chrome gives with `TZ` set to the same zone.

use resincore_script::vm::{DateHost, EvalError, Runtime, RuntimeLimits, TimeZone};

struct Zone(TimeZone);

impl DateHost for Zone {
    fn now_ms(&self) -> f64 {
        0.0
    }

    fn local_offset_ms(&self, t_ms: f64) -> f64 {
        self.0.offset_ms(t_ms)
    }

    fn time_zone_name(&self) -> String {
        self.0.name().to_owned()
    }
}

fn run(spec: &str, src: &str) -> String {
    let mut rt = Runtime::new(RuntimeLimits::default());
    let tz = TimeZone::parse(spec).expect("a valid spec");
    rt.set_date_host(Box::new(Zone(tz)));
    match rt.eval_script(src) {
        Ok(v) => rt.display(v),
        Err(EvalError::Thrown { message, .. }) => format!("throws {message}"),
        Err(EvalError::Syntax(e)) => format!("early {}", e.message),
        Err(EvalError::Terminated(t)) => format!("terminated {t:?}"),
    }
}

#[track_caller]
fn check(spec: &str, cases: &[(&str, &str)]) {
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|(src, want)| {
            let got = run(spec, src);
            (got != *want).then(|| format!("  {src}\n    want: {want}\n    got:  {got}"))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{spec}: {} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

const BANGKOK: &str = "Asia/Bangkok|STD-7";

#[test]
fn bangkok() {
    check(
        BANGKOK,
        &[
            ("new Date(0).getTimezoneOffset()", "-420"),
            ("new Date('2026-10-29T18:30:00Z').getDate()", "30"),
            ("new Date('2026-10-29T18:30:00Z').getHours()", "1"),
            ("new Date('2026-10-29T18:30:00Z').getUTCDate()", "29"),
            (
                "new Date('2026-10-29T18:30:00Z').toString()",
                "Fri Oct 30 2026 01:30:00 GMT+0700",
            ),
            (
                "new Date('2026-10-29T18:30:00Z').toLocaleDateString('en-GB', \
                 {day: 'numeric', month: 'long', year: 'numeric'})",
                "30 October 2026",
            ),
            (
                "new Date('2026-10-29T18:30:00Z').toLocaleString('en-US')",
                "10/30/2026, 1:30:00\u{202F}AM",
            ),
            (
                "new Date('2026-10-29T18:30:00Z').toLocaleTimeString('en-GB', \
                 {timeZone: 'UTC'})",
                "18:30:00",
            ),
            (
                "new Intl.DateTimeFormat().resolvedOptions().timeZone",
                "Asia/Bangkok",
            ),
            (
                "new Intl.DateTimeFormat('en-US', {timeZone: 'asia/bangkok'}) \
                 .resolvedOptions().timeZone",
                "Asia/Bangkok",
            ),
            (
                "new Date('2026-10-29T18:30:00Z').toLocaleTimeString('en-GB', \
                 {timeZone: 'Etc/GMT+5'})",
                "13:30:00",
            ),
            // Local fields are read and written in local time.
            (
                "new Date(2026, 9, 30).toISOString()",
                "2026-10-29T17:00:00.000Z",
            ),
            (
                "var d = new Date('2026-10-29T18:30:00Z'); d.setHours(0); d.toISOString()",
                "2026-10-29T17:30:00.000Z",
            ),
            (
                "new Date('2026-10-30T00:00:00').toISOString()",
                "2026-10-29T17:00:00.000Z",
            ),
            (
                "new Date('2026-10-30').toISOString()",
                "2026-10-30T00:00:00.000Z",
            ),
        ],
    );
}

#[test]
fn new_york_dst() {
    let ny = "America/New_York|STD5DST,M3.2.0,M11.1.0";
    check(
        ny,
        &[
            (
                "new Date('2026-01-15T12:00:00Z').getTimezoneOffset()",
                "300",
            ),
            (
                "new Date('2026-07-15T12:00:00Z').getTimezoneOffset()",
                "240",
            ),
            (
                "new Date('2026-07-15T02:00:00Z').toString()",
                "Tue Jul 14 2026 22:00:00 GMT-0400",
            ),
            // The hour before the spring-forward gap and the first hour after it.
            (
                "new Date(2026, 2, 8, 1, 30).toISOString()",
                "2026-03-08T06:30:00.000Z",
            ),
            (
                "new Date(2026, 2, 8, 3, 30).toISOString()",
                "2026-03-08T07:30:00.000Z",
            ),
            // Around falling back: 01:30 twice, first in daylight time.
            ("new Date('2026-11-01T05:30:00Z').getHours()", "1"),
            (
                "new Date('2026-11-01T05:30:00Z').getTimezoneOffset()",
                "240",
            ),
            ("new Date('2026-11-01T06:30:00Z').getHours()", "1"),
            (
                "new Date('2026-11-01T06:30:00Z').getTimezoneOffset()",
                "300",
            ),
        ],
    );
}

#[test]
fn fixed_offset_override() {
    check(
        "+07:00",
        &[
            ("new Date(0).getTimezoneOffset()", "-420"),
            (
                "new Intl.DateTimeFormat().resolvedOptions().timeZone",
                "+07:00",
            ),
        ],
    );
    check(
        "UTC",
        &[
            ("new Date(0).getTimezoneOffset()", "0"),
            (
                "new Intl.DateTimeFormat().resolvedOptions().timeZone",
                "UTC",
            ),
        ],
    );
}
