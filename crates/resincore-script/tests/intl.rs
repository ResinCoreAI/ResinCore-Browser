//! `Intl.DateTimeFormat`, `Intl.NumberFormat` and the locale-sensitive `toLocale*String`
//! methods. The expected strings are what Chrome (ICU) produces for the same calls; the
//! runtime's local time zone is UTC, so the tests read like `timeZone: 'UTC'`.
//!
//! Each case runs a script and reads the global `out` when the case defines it, otherwise
//! the script's completion value.

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits};

fn run(src: &str, gc_stress: bool) -> String {
    let mut rt = Runtime::new(RuntimeLimits {
        gc_stress,
        ..RuntimeLimits::default()
    });
    let prelude = "var out; var d = new Date(Date.UTC(2026, 11, 3, 13, 5, 9, 45)); \
                   var am = new Date(Date.UTC(2026, 10, 29, 0, 7, 0)); \
                   var t = new Date(Date.UTC(2026, 11, 3, 15, 4, 5));";
    let r = rt.eval_script(&format!("{prelude} {src}"));
    let completion = match r {
        Ok(v) => rt.display(v),
        Err(EvalError::Thrown { message, .. }) => return format!("throws {message}"),
        Err(EvalError::Syntax(e)) => return format!("early {}", e.message),
        Err(EvalError::Terminated(t)) => return format!("terminated {t:?}"),
    };
    match rt.eval_script("out === undefined ? undefined : String(out)") {
        Ok(v) if !v.is_undefined() => rt.display(v),
        _ => completion,
    }
}

#[track_caller]
fn check_with(cases: &[(&str, &str)], gc_stress: bool) {
    let mut failures = Vec::new();
    for (src, want) in cases {
        let got = run(src, gc_stress);
        if !(got == *want || want.ends_with('*') && got.starts_with(&want[..want.len() - 1])) {
            failures.push(format!("  {src}\n    want: {want}\n    got:  {got}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The calls rscraft.resincore.tech makes, and the en-GB patterns around them.
const EN_GB: &[(&str, &str)] = &[
    (
        "out = d.toLocaleDateString('en-GB', {day: 'numeric', month: 'long', year: 'numeric'})",
        "3 December 2026",
    ),
    (
        "out = new Date('2026-11-29T18:30:00Z').toLocaleDateString('en-GB', \
         {day: 'numeric', month: 'long', year: 'numeric'})",
        "29 November 2026",
    ),
    ("out = d.toLocaleDateString('en-GB')", "03/12/2026"),
    ("out = d.toLocaleTimeString('en-GB')", "13:05:09"),
    ("out = am.toLocaleTimeString('en-GB')", "00:07:00"),
    ("out = d.toLocaleString('en-GB')", "03/12/2026, 13:05:09"),
    (
        "out = d.toLocaleDateString('en-GB', {day: 'numeric', month: 'short', year: 'numeric'})",
        "3 Dec 2026",
    ),
    (
        "out = d.toLocaleDateString('en-GB', {day: 'numeric', month: 'long'})",
        "3 December",
    ),
    (
        "out = d.toLocaleDateString('en-GB', {month: 'long', year: 'numeric'})",
        "December 2026",
    ),
    (
        "out = d.toLocaleDateString('en-GB', {dateStyle: 'long'})",
        "3 December 2026",
    ),
    (
        "out = d.toLocaleDateString('en-GB', {dateStyle: 'medium'})",
        "3 Dec 2026",
    ),
    (
        "out = d.toLocaleDateString('en-GB', {dateStyle: 'short'})",
        "03/12/2026",
    ),
    (
        "out = d.toLocaleTimeString('en-GB', {timeStyle: 'short'})",
        "13:05",
    ),
    (
        "out = d.toLocaleTimeString('en-GB', {hour12: true})",
        "1:05:09\u{202f}pm",
    ),
    (
        "out = d.toLocaleString('en-GB', {dateStyle: 'long', timeStyle: 'short'})",
        "3 December 2026 at 13:05",
    ),
    (
        "out = d.toLocaleString('en-GB', {dateStyle: 'medium', timeStyle: 'medium'})",
        "3 Dec 2026, 13:05:09",
    ),
    (
        "out = t.toLocaleDateString('en-GB', {weekday: 'long', day: 'numeric', month: 'long', \
         year: 'numeric'})",
        "Thursday, 3 December 2026",
    ),
    (
        "out = t.toLocaleDateString('en-GB', {dateStyle: 'full'})",
        "Thursday, 3 December 2026",
    ),
    (
        "out = t.toLocaleDateString('en-GB', {weekday: 'short', day: 'numeric', month: 'short'})",
        "Thu, 3 Dec",
    ),
    (
        "out = t.toLocaleTimeString('en-GB', {hour12: true})",
        "3:04:05\u{202f}pm",
    ),
    ("out = t.toLocaleString('en-GB')", "03/12/2026, 15:04:05"),
    (
        "out = t.toLocaleString('en-US')",
        "12/3/2026, 3:04:05\u{202f}PM",
    ),
    ("out = d.toLocaleDateString('en-gb')", "03/12/2026"),
    ("out = d.toLocaleDateString(['xx', 'en-GB'])", "03/12/2026"),
];

const EN_US: &[(&str, &str)] = &[
    ("out = d.toLocaleDateString()", "12/3/2026"),
    ("out = d.toLocaleDateString('en-US')", "12/3/2026"),
    ("out = d.toLocaleDateString('en')", "12/3/2026"),
    ("out = d.toLocaleTimeString()", "1:05:09\u{202f}PM"),
    ("out = am.toLocaleTimeString('en-US')", "12:07:00\u{202f}AM"),
    ("out = d.toLocaleString()", "12/3/2026, 1:05:09\u{202f}PM"),
    (
        "out = d.toLocaleDateString('en-US', {day: 'numeric', month: 'long', year: 'numeric'})",
        "December 3, 2026",
    ),
    (
        "out = d.toLocaleDateString('en-US', {month: 'short', day: 'numeric'})",
        "Dec 3",
    ),
    (
        "out = d.toLocaleDateString('en-US', {weekday: 'long', year: 'numeric', month: 'long', \
         day: 'numeric'})",
        "Thursday, December 3, 2026",
    ),
    (
        "out = d.toLocaleDateString('en-US', {month: 'long', year: 'numeric'})",
        "December 2026",
    ),
    (
        "out = d.toLocaleDateString('en-US', {month: '2-digit', day: '2-digit', year: 'numeric'})",
        "12/03/2026",
    ),
    (
        "out = d.toLocaleDateString('en-US', {weekday: 'short'})",
        "Thu",
    ),
    (
        "out = d.toLocaleDateString('en-US', {month: 'narrow'})",
        "D",
    ),
    (
        "out = d.toLocaleDateString('en-US', {year: '2-digit'})",
        "26",
    ),
    (
        "out = d.toLocaleDateString('en-US', {dateStyle: 'full'})",
        "Thursday, December 3, 2026",
    ),
    (
        "out = d.toLocaleDateString('en-US', {dateStyle: 'long'})",
        "December 3, 2026",
    ),
    (
        "out = d.toLocaleDateString('en-US', {dateStyle: 'medium'})",
        "Dec 3, 2026",
    ),
    (
        "out = d.toLocaleDateString('en-US', {dateStyle: 'short'})",
        "12/3/26",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {timeStyle: 'short'})",
        "1:05\u{202f}PM",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {timeStyle: 'long'})",
        "1:05:09\u{202f}PM UTC",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {timeStyle: 'full'})",
        "1:05:09\u{202f}PM Coordinated Universal Time",
    ),
    (
        "out = d.toLocaleString('en-US', {dateStyle: 'medium', timeStyle: 'short'})",
        "Dec 3, 2026, 1:05\u{202f}PM",
    ),
    (
        "out = d.toLocaleString('en-US', {dateStyle: 'long', timeStyle: 'short'})",
        "December 3, 2026 at 1:05\u{202f}PM",
    ),
    (
        "out = d.toLocaleString('en-US', {month: 'long', day: 'numeric', hour: 'numeric', \
         minute: '2-digit'})",
        "December 3 at 1:05\u{202f}PM",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {hour: '2-digit', minute: '2-digit'})",
        "01:05\u{202f}PM",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {hour: 'numeric'})",
        "1\u{202f}PM",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {hour12: false})",
        "13:05:09",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {hourCycle: 'h23', hour: 'numeric', minute: 'numeric'})",
        "13:05",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {minute: '2-digit', second: '2-digit'})",
        "05:09",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {hour: 'numeric', minute: 'numeric', second: \
         'numeric', fractionalSecondDigits: 2, hour12: false})",
        "13:05:09.04",
    ),
    (
        "out = d.toLocaleString('en-US', {timeZone: 'UTC', timeZoneName: 'short'})",
        "12/3/2026, 1:05:09\u{202f}PM UTC",
    ),
    (
        "out = d.toLocaleTimeString('en-US', {timeZone: '+07:00', hour: 'numeric'})",
        "8\u{202f}PM",
    ),
    (
        "out = d.toLocaleDateString('en-US', {timeZone: '-14:00'})",
        "12/2/2026",
    ),
    // Locales without built-in data use the default locale.
    ("out = d.toLocaleDateString('de-DE')", "12/3/2026"),
    (
        "out = new Date(NaN).toLocaleDateString('en-GB')",
        "Invalid Date",
    ),
    ("out = new Date(NaN).toLocaleString()", "Invalid Date"),
];

const DATE_TIME_FORMAT: &[(&str, &str)] = &[
    (
        "out = new Intl.DateTimeFormat('en-GB', {day: 'numeric', month: 'long', year: \
         'numeric'}).format(d)",
        "3 December 2026",
    ),
    ("out = new Intl.DateTimeFormat().format(d)", "12/3/2026"),
    ("out = Intl.DateTimeFormat('en-GB').format(d)", "03/12/2026"),
    (
        "var f = new Intl.DateTimeFormat('en-US'); out = [f.format === f.format, \
         f.format.length, f.format.name === ''].join()",
        "true,1,true",
    ),
    (
        "out = ['2026-12-03', '2026-11-29'].map(s => new Date(s)).map(new Intl.DateTimeFormat('en-GB', {dateStyle: \
         'long', timeZone: 'UTC'}).format).join('; ')",
        "3 December 2026; 29 November 2026",
    ),
    (
        "out = new Intl.DateTimeFormat('en-GB', {day: 'numeric', month: 'long', year: \
         'numeric'}).formatToParts(d).map(p => p.type + '=' + p.value).join('|')",
        "day=3|literal= |month=December|literal= |year=2026",
    ),
    (
        "out = new Intl.DateTimeFormat('en-US', {hour: 'numeric', minute: '2-digit'})\
         .formatToParts(d).map(p => p.type).join()",
        "hour,literal,minute,literal,dayPeriod",
    ),
    (
        "var o = new Intl.DateTimeFormat('en-GB', {day: 'numeric', month: 'long', year: \
         'numeric'}).resolvedOptions(); out = [o.locale, o.calendar, o.numberingSystem, \
         o.timeZone, o.year, o.month, o.day, o.hour, 'hourCycle' in o].join()",
        "en-GB,gregory,latn,UTC,numeric,long,numeric,,false",
    ),
    (
        "var o = new Intl.DateTimeFormat('en-US', {timeStyle: 'short'}).resolvedOptions(); \
         out = [o.hourCycle, o.hour12, o.timeStyle, 'hour' in o].join()",
        "h12,true,short,false",
    ),
    (
        "out = new Intl.DateTimeFormat('fr').resolvedOptions().locale",
        "en-US",
    ),
    (
        "out = new Intl.DateTimeFormat('en', {timeZone: 'Europe/London'}).resolvedOptions()\
         .timeZone",
        "Europe/London",
    ),
    (
        "try { new Intl.DateTimeFormat('en', {timeZone: 'nowhere'}); } catch (e) { out = \
         e.name }",
        "RangeError",
    ),
    (
        "try { new Intl.DateTimeFormat('en', {month: 'longest'}); } catch (e) { out = e.name }",
        "RangeError",
    ),
    (
        "try { new Intl.DateTimeFormat('en', {dateStyle: 'long', hour: 'numeric'}); } catch \
         (e) { out = e.name }",
        "TypeError",
    ),
    (
        "try { d.toLocaleDateString('en', {timeStyle: 'short'}); } catch (e) { out = e.name }",
        "TypeError",
    ),
    (
        "try { new Intl.DateTimeFormat('en').format(NaN); } catch (e) { out = e.name }",
        "RangeError",
    ),
    (
        "try { d.toLocaleDateString(''); } catch (e) { out = e.name }",
        "RangeError",
    ),
    (
        "try { Intl.DateTimeFormat.prototype.formatToParts.call({}, 0); } catch (e) { out = \
         e.name }",
        "TypeError",
    ),
    (
        "out = Object.prototype.toString.call(new Intl.DateTimeFormat())",
        "[object Intl.DateTimeFormat]",
    ),
    (
        "out = Object.prototype.toString.call(Intl)",
        "[object Intl]",
    ),
    (
        "out = Intl.getCanonicalLocales(['EN-gb', 'en-GB', 'zh-hant-tw']).join()",
        "en-GB,zh-Hant-TW",
    ),
    (
        "out = Intl.DateTimeFormat.supportedLocalesOf(['en-GB', 'de', 'en-US']).join()",
        "en-GB,en-US",
    ),
    (
        "out = [Date.prototype.toLocaleDateString.length, Date.prototype.toLocaleString.length, \
         Number.prototype.toLocaleString.length, Intl.DateTimeFormat.length].join()",
        "0,0,0,0",
    ),
];

const NUMBER_FORMAT: &[(&str, &str)] = &[
    ("out = (1234567.891).toLocaleString()", "1,234,567.891"),
    ("out = (1234.5).toLocaleString('en-GB')", "1,234.5"),
    ("out = (0.1 + 0.2).toLocaleString()", "0.3"),
    ("out = (-1234.5678).toLocaleString('en-US')", "-1,234.568"),
    ("out = (12).toLocaleString()", "12"),
    ("out = (NaN).toLocaleString()", "NaN"),
    ("out = (-Infinity).toLocaleString()", "-∞"),
    (
        "out = (13107200 / 1048576).toLocaleString('en-US', {maximumFractionDigits: 1})",
        "12.5",
    ),
    (
        "out = (1234).toLocaleString('en-US', {minimumFractionDigits: 2})",
        "1,234.00",
    ),
    (
        "out = (1234.5).toLocaleString('en-US', {style: 'currency', currency: 'USD'})",
        "$1,234.50",
    ),
    (
        "out = (5).toLocaleString('en-GB', {style: 'currency', currency: 'gbp'})",
        "£5.00",
    ),
    (
        "out = (1234).toLocaleString('en-US', {style: 'currency', currency: 'JPY'})",
        "¥1,234",
    ),
    (
        "out = (0.256).toLocaleString('en-US', {style: 'percent'})",
        "26%",
    ),
    (
        "out = (1234567).toLocaleString('en-US', {useGrouping: false})",
        "1234567",
    ),
    (
        "out = (5).toLocaleString('en-US', {minimumIntegerDigits: 2})",
        "05",
    ),
    (
        "out = (123456).toLocaleString('en-US', {maximumSignificantDigits: 2})",
        "120,000",
    ),
    (
        "out = new Intl.NumberFormat('en-US', {maximumFractionDigits: 1}).format(12.46)",
        "12.5",
    ),
    (
        "out = new Intl.NumberFormat().formatToParts(-1234.5).map(p => p.type).join()",
        "minusSign,integer,group,integer,decimal,fraction",
    ),
    (
        "var o = new Intl.NumberFormat('en-GB', {style: 'currency', currency: 'EUR'})\
         .resolvedOptions(); out = [o.locale, o.style, o.currency, o.minimumFractionDigits, \
         o.maximumFractionDigits].join()",
        "en-GB,currency,EUR,2,2",
    ),
    (
        "try { (1).toLocaleString('en', {style: 'currency'}); } catch (e) { out = e.name }",
        "TypeError",
    ),
    (
        "try { (1).toLocaleString('en', {maximumFractionDigits: 101}); } catch (e) { out = \
         e.name }",
        "RangeError",
    ),
    (
        "try { (1).toLocaleString('en', {minimumFractionDigits: 3, maximumFractionDigits: 1}); \
         } catch (e) { out = e.name }",
        "RangeError",
    ),
];

#[test]
fn en_gb() {
    check_with(EN_GB, false);
}

#[test]
fn en_us() {
    check_with(EN_US, false);
}

#[test]
fn date_time_format() {
    check_with(DATE_TIME_FORMAT, false);
}

#[test]
fn number_format() {
    check_with(NUMBER_FORMAT, false);
}

#[test]
fn gc_stress() {
    check_with(DATE_TIME_FORMAT, true);
    check_with(NUMBER_FORMAT, true);
}
