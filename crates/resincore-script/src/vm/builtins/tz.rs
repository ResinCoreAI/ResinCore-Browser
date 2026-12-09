//! The local time zone `Date` and `Intl.DateTimeFormat` use (`LocalTZA`, ECMA-262 §21.4.1.25).
//!
//! The engine has no time zone database. The embedder describes the local zone as a
//! [`TimeZone`] spec string (see [`TimeZone::parse`]) and installs it process-wide with
//! [`set_local_time_zone`]; until then local time is UTC. The browser process builds the spec
//! from the OS (`resincore_platform::timezone`) or from `RESINCORE_TZ`, and hands it to its
//! renderers, which never read OS settings themselves.

use std::sync::RwLock;

const MS_PER_DAY: i64 = 86_400_000;

/// The day a DST transition falls on in its year (POSIX `TZ` rule forms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RuleDay {
    /// `Mm.w.d`: day `d` (0 = Sunday) of week `w` (1–4, 5 = last) of month `m` (1–12).
    Month { month: u8, week: u8, weekday: u8 },
    /// `Jn`: day `n` (1–365) of the year, February 29 never counted.
    Julian(u16),
    /// `n`: day `n` (0–365) of the year, February 29 counted.
    Zero(u16),
}

/// A DST transition: a day and the local wall-clock time (seconds, may exceed a day) at
/// which it happens, in the time in effect just before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Transition {
    day: RuleDay,
    secs: i32,
}

/// Daylight saving time of a rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Dst {
    /// Offset east of UTC during DST, in seconds.
    offset: i32,
    start: Transition,
    end: Transition,
}

/// The rule in force from `from_year` until the next rule's year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rule {
    from_year: i32,
    /// Standard offset east of UTC, in seconds.
    std: i32,
    dst: Option<Dst>,
}

/// A local time zone: a name and the rules for its offset from UTC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeZone {
    /// Empty for "UTC".
    name: String,
    /// Sorted by `from_year`; empty means UTC. The first rule also covers earlier years.
    rules: Vec<Rule>,
}

impl Default for TimeZone {
    fn default() -> Self {
        TimeZone::UTC
    }
}

impl TimeZone {
    /// UTC.
    pub const UTC: TimeZone = TimeZone {
        name: String::new(),
        rules: Vec::new(),
    };

    /// A fixed offset east of UTC, in minutes; named like `+07:00` (UTC for 0).
    pub fn fixed(minutes: i32) -> TimeZone {
        if minutes == 0 {
            return TimeZone::UTC;
        }
        let sign = if minutes < 0 { '-' } else { '+' };
        let a = minutes.unsigned_abs();
        TimeZone {
            name: format!("{sign}{:02}:{:02}", a / 60, a % 60),
            rules: vec![Rule {
                from_year: i32::MIN,
                std: minutes * 60,
                dst: None,
            }],
        }
    }

    /// Parses a time zone spec (the `RESINCORE_TZ` syntax):
    ///
    /// - `UTC`, `GMT` or `Z`;
    /// - a fixed offset `±hh`, `±hhmm` or `±hh:mm` (east of UTC, as in ISO 8601);
    /// - `<name>|<rule>|<rule>...`, where `<name>` is the IANA name `Intl` reports (empty:
    ///   `UTC`) and each `<rule>` is `[<year>:]<POSIX TZ string>` (e.g. `STD5DST,M3.2.0,M11.1.0`),
    ///   in force from that year (the first rule also before it);
    /// - a bare POSIX TZ string such as `ICT-7` (named `UTC`, as nothing names the zone).
    ///
    /// `None` if the spec is none of these.
    pub fn parse(spec: &str) -> Option<TimeZone> {
        let s = spec.trim();
        if s.is_empty() {
            return None;
        }
        if s.eq_ignore_ascii_case("utc") || s.eq_ignore_ascii_case("gmt") || s == "Z" {
            return Some(TimeZone::UTC);
        }
        if s.starts_with(['+', '-']) {
            return parse_iso_offset(s).map(TimeZone::fixed);
        }
        let Some((name, rest)) = s.split_once('|') else {
            let rule = parse_posix(s, i32::MIN)?;
            return Some(TimeZone::from_rules(String::new(), vec![rule]));
        };
        let name = name.trim();
        let name = if name.eq_ignore_ascii_case("utc") {
            ""
        } else {
            name
        };
        if !valid_name(name) {
            return None;
        }
        let mut rules = Vec::new();
        for part in rest.split('|') {
            let part = part.trim();
            let (year, posix) = match part.split_once(':') {
                Some((y, p)) if !y.is_empty() && y.bytes().all(|b| b.is_ascii_digit()) => {
                    (y.parse().ok()?, p)
                }
                _ => (i32::MIN, part),
            };
            rules.push(parse_posix(posix, year)?);
        }
        if rules.is_empty() {
            return None;
        }
        rules.sort_by_key(|r| r.from_year);
        Some(TimeZone::from_rules(name.to_owned(), rules))
    }

    fn from_rules(name: String, rules: Vec<Rule>) -> TimeZone {
        if rules.iter().all(|r| r.std == 0 && r.dst.is_none()) && name.is_empty() {
            return TimeZone::UTC;
        }
        TimeZone { name, rules }
    }

    /// The name `Intl.DateTimeFormat().resolvedOptions().timeZone` reports.
    pub fn name(&self) -> &str {
        if self.name.is_empty() {
            "UTC"
        } else {
            &self.name
        }
    }

    /// Offset of local time from UTC at UTC time value `t_ms`, in milliseconds.
    pub fn offset_ms(&self, t_ms: f64) -> f64 {
        if self.rules.is_empty() || !t_ms.is_finite() {
            return 0.0;
        }
        // Time values are within ±8.64e15 ms, well inside i64.
        let t = t_ms.floor() as i64;
        let first = &self.rules[0];
        let year = year_of(t + i64::from(first.std) * 1000);
        let rule = self
            .rules
            .iter()
            .rev()
            .find(|r| r.from_year <= year)
            .unwrap_or(first);
        let year = year_of(t + i64::from(rule.std) * 1000);
        let secs = match rule.dst {
            Some(d) if dst_in_effect(t, year, rule.std, &d) => d.offset,
            _ => rule.std,
        };
        f64::from(secs) * 1000.0
    }
}

/// Whether DST rule `d` is in effect at UTC time `t` (ms) in local year `year`.
fn dst_in_effect(t: i64, year: i32, std: i32, d: &Dst) -> bool {
    let start = day_of(year, d.start.day) * MS_PER_DAY + i64::from(d.start.secs - std) * 1000;
    let end = day_of(year, d.end.day) * MS_PER_DAY + i64::from(d.end.secs - d.offset) * 1000;
    if start < end {
        start <= t && t < end
    } else {
        // Southern hemisphere: DST spans the turn of the year.
        !(end <= t && t < start)
    }
}

/// Days since the epoch of the transition day in `year`.
fn day_of(year: i32, day: RuleDay) -> i64 {
    match day {
        RuleDay::Month {
            month,
            week,
            weekday,
        } => {
            let first = days_from_civil(year, u32::from(month), 1);
            let wd_first = (first + 4).rem_euclid(7);
            let mut d = first
                + (i64::from(weekday) - wd_first).rem_euclid(7)
                + 7 * (i64::from(week.clamp(1, 5)) - 1);
            if d - first >= days_in_month(year, month) {
                d -= 7;
            }
            d
        }
        RuleDay::Julian(n) => {
            let jan1 = days_from_civil(year, 1, 1);
            let leap_skip = i64::from(is_leap(year) && n >= 60);
            jan1 + i64::from(n) - 1 + leap_skip
        }
        RuleDay::Zero(n) => days_from_civil(year, 1, 1) + i64::from(n),
    }
}

fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i32, m: u8) -> i64 {
    match m {
        2 if is_leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The proleptic Gregorian year of time `t` (ms since the epoch).
fn year_of(t: i64) -> i32 {
    let z = t.div_euclid(MS_PER_DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let y = yoe + era * 400 + i64::from(mp >= 10);
    y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// `±hh`, `±hhmm` or `±hh:mm` to minutes east of UTC.
fn parse_iso_offset(s: &str) -> Option<i32> {
    let (sign, r) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        _ => return None,
    };
    let digits: String = match r.split_once(':') {
        Some((h, m)) if h.len() == 2 && m.len() == 2 => format!("{h}{m}"),
        Some(_) => return None,
        None => r.to_owned(),
    };
    if !(digits.len() == 2 || digits.len() == 4) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i32 = digits[..2].parse().ok()?;
    let m: i32 = if digits.len() == 4 {
        digits[2..].parse().ok()?
    } else {
        0
    };
    (h <= 23 && m <= 59).then_some(sign * (h * 60 + m))
}

/// An IANA-like zone name (`Asia/Bangkok`, `Etc/GMT-7`).
fn valid_name(s: &str) -> bool {
    s.is_empty()
        || (s.len() <= 64
            && s.split('/').all(|p| {
                !p.is_empty()
                    && p.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
            }))
}

/// A POSIX `TZ` string (POSIX.1-2017 §8.3, with the RFC 8536 extensions for hours).
fn parse_posix(s: &str, from_year: i32) -> Option<Rule> {
    let mut p = Posix {
        s: s.trim().as_bytes(),
        i: 0,
    };
    p.name()?;
    // POSIX offsets are west of UTC.
    let std = -p.offset()?;
    let dst = if p.done() {
        None
    } else {
        p.name()?;
        let offset = if p.peek().is_some_and(|c| c != b',') {
            -p.offset()?
        } else {
            std + 3600
        };
        let (start, end) = if p.eat(b',') {
            let start = p.transition()?;
            if !p.eat(b',') {
                return None;
            }
            (start, p.transition()?)
        } else {
            // The US rule, as glibc assumes when only the names are given.
            let at2 = 2 * 3600;
            (
                Transition {
                    day: RuleDay::Month {
                        month: 3,
                        week: 2,
                        weekday: 0,
                    },
                    secs: at2,
                },
                Transition {
                    day: RuleDay::Month {
                        month: 11,
                        week: 1,
                        weekday: 0,
                    },
                    secs: at2,
                },
            )
        };
        Some(Dst { offset, start, end })
    };
    if !p.done() {
        return None;
    }
    Some(Rule {
        from_year,
        std,
        dst,
    })
}

struct Posix<'a> {
    s: &'a [u8],
    i: usize,
}

impl Posix<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn done(&self) -> bool {
        self.i >= self.s.len()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    /// `std`/`dst` names: three or more letters, or `<...>` quoted.
    fn name(&mut self) -> Option<()> {
        let start = self.i;
        if self.eat(b'<') {
            while let Some(c) = self.peek() {
                self.i += 1;
                if c == b'>' {
                    return (self.i - start >= 5).then_some(());
                }
                if !(c.is_ascii_alphanumeric() || c == b'+' || c == b'-') {
                    return None;
                }
            }
            return None;
        }
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.i += 1;
        }
        (self.i - start >= 3).then_some(())
    }

    fn number(&mut self, max_digits: usize) -> Option<i32> {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) && self.i - start < max_digits {
            self.i += 1;
        }
        if self.i == start {
            return None;
        }
        std::str::from_utf8(&self.s[start..self.i])
            .ok()?
            .parse()
            .ok()
    }

    /// `[+-]hh[:mm[:ss]]` in seconds.
    fn time(&mut self) -> Option<i32> {
        let sign = if self.eat(b'-') {
            -1
        } else {
            self.eat(b'+');
            1
        };
        let h = self.number(3)?;
        if h > 167 {
            return None;
        }
        let mut secs = h * 3600;
        if self.eat(b':') {
            let m = self.number(2)?;
            secs += m.min(59) * 60;
            if self.eat(b':') {
                secs += self.number(2)?.min(59);
            }
        }
        Some(sign * secs)
    }

    /// An offset west of UTC, in seconds (at most 24:59:59).
    fn offset(&mut self) -> Option<i32> {
        self.time().filter(|s| s.abs() < 25 * 3600)
    }

    /// `date[/time]`.
    fn transition(&mut self) -> Option<Transition> {
        let day = if self.eat(b'M') {
            let month = self.number(2)?;
            if !self.eat(b'.') {
                return None;
            }
            let week = self.number(1)?;
            if !self.eat(b'.') {
                return None;
            }
            let weekday = self.number(1)?;
            if !(1..=12).contains(&month) || !(1..=5).contains(&week) || weekday > 6 {
                return None;
            }
            RuleDay::Month {
                month: month as u8,
                week: week as u8,
                weekday: weekday as u8,
            }
        } else if self.eat(b'J') {
            let n = self.number(3)?;
            if !(1..=365).contains(&n) {
                return None;
            }
            RuleDay::Julian(n as u16)
        } else {
            let n = self.number(3)?;
            if n > 365 {
                return None;
            }
            RuleDay::Zero(n as u16)
        };
        let secs = if self.eat(b'/') {
            self.time()?
        } else {
            2 * 3600
        };
        Some(Transition { day, secs })
    }
}

/// The process-wide local time zone.
static LOCAL: RwLock<TimeZone> = RwLock::new(TimeZone::UTC);

/// Makes `tz` the local time zone of every runtime in this process whose
/// [`DateHost`](super::date::DateHost) follows the process (as
/// [`SystemDateHost`](super::date::SystemDateHost) does).
pub fn set_local_time_zone(tz: TimeZone) {
    *LOCAL.write().unwrap_or_else(|e| e.into_inner()) = tz;
}

/// Runs `f` with the process-wide local time zone (UTC until [`set_local_time_zone`]).
pub fn with_local_time_zone<R>(f: impl FnOnce(&TimeZone) -> R) -> R {
    f(&LOCAL.read().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: f64 = 3_600_000.0;

    fn utc(y: i32, m: u32, d: u32, h: i64, min: i64) -> f64 {
        (days_from_civil(y, m, d) * MS_PER_DAY + h * 3_600_000 + min * 60_000) as f64
    }

    #[test]
    fn civil() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(year_of(0), 1970);
        assert_eq!(year_of(-1), 1969);
        assert_eq!(year_of(utc(2024, 12, 31, 23, 59) as i64), 2024);
        assert_eq!(year_of(utc(-5, 6, 1, 0, 0) as i64), -5);
    }

    #[test]
    fn fixed_offsets() {
        for (spec, name, off) in [
            ("+07:00", "+07:00", 7.0),
            ("+0700", "+07:00", 7.0),
            ("+07", "+07:00", 7.0),
            ("-05:30", "-05:30", -5.5),
            ("UTC", "UTC", 0.0),
            ("z", "", 0.0),
            ("+00:00", "UTC", 0.0),
        ] {
            let Some(tz) = TimeZone::parse(spec) else {
                assert_eq!(name, "", "{spec}");
                continue;
            };
            assert_eq!(tz.name(), name, "{spec}");
            assert_eq!(tz.offset_ms(1e12), off * H, "{spec}");
        }
        for bad in [
            "",
            "+24:00",
            "+7",
            "+07:0",
            "Asia/Bangkok",
            "UTC|x",
            "|",
            "a/b|",
            "a|b|",
        ] {
            assert_eq!(TimeZone::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn named_zone_without_dst() {
        let tz = TimeZone::parse("Asia/Bangkok|STD-7").unwrap();
        assert_eq!(tz.name(), "Asia/Bangkok");
        // 2026-10-29T18:30Z is 30 October in Bangkok.
        assert_eq!(tz.offset_ms(utc(2026, 10, 29, 18, 30)), 7.0 * H);
        let bare = TimeZone::parse("ICT-7").unwrap();
        assert_eq!(bare.name(), "UTC");
        assert_eq!(bare.offset_ms(0.0), 7.0 * H);
        assert_eq!(
            TimeZone::parse("<+0530>-5:30").unwrap().offset_ms(0.0),
            5.5 * H
        );
        assert_eq!(TimeZone::parse("UTC|STD0"), Some(TimeZone::UTC));
    }

    #[test]
    fn northern_dst() {
        // New York since 2007, and the 1987-2006 rule before it.
        let tz = TimeZone::parse(
            "America/New_York|1987:EST5EDT,M4.1.0,M10.5.0|2007:EST5EDT,M3.2.0/2,M11.1.0/2:00",
        )
        .unwrap();
        // 2026: DST from 8 March 07:00Z to 1 November 06:00Z.
        assert_eq!(tz.offset_ms(utc(2026, 3, 8, 6, 59)), -5.0 * H);
        assert_eq!(tz.offset_ms(utc(2026, 3, 8, 7, 0)), -4.0 * H);
        assert_eq!(tz.offset_ms(utc(2026, 11, 1, 5, 59)), -4.0 * H);
        assert_eq!(tz.offset_ms(utc(2026, 11, 1, 6, 0)), -5.0 * H);
        assert_eq!(tz.offset_ms(utc(2026, 7, 1, 0, 0)), -4.0 * H);
        // 2000 uses the older rule: DST from 2 April, so 20 March is standard time.
        assert_eq!(tz.offset_ms(utc(2000, 3, 20, 12, 0)), -5.0 * H);
        assert_eq!(tz.offset_ms(utc(2000, 4, 2, 7, 0)), -4.0 * H);
        // Years before the first rule use it.
        assert_eq!(tz.offset_ms(utc(1950, 7, 1, 0, 0)), -4.0 * H);
        // Names only: the US rule.
        let us = TimeZone::parse("EST5EDT").unwrap();
        assert_eq!(us.offset_ms(utc(2026, 7, 1, 0, 0)), -4.0 * H);
        assert_eq!(us.offset_ms(utc(2026, 1, 1, 0, 0)), -5.0 * H);
    }

    #[test]
    fn last_week_and_southern_dst() {
        let london = TimeZone::parse("Europe/London|GMT0BST,M3.5.0/1,M10.5.0").unwrap();
        // 2026: last Sunday of March is the 29th, of October the 25th.
        assert_eq!(london.offset_ms(utc(2026, 3, 29, 0, 59)), 0.0);
        assert_eq!(london.offset_ms(utc(2026, 3, 29, 1, 0)), H);
        assert_eq!(london.offset_ms(utc(2026, 10, 25, 0, 59)), H);
        assert_eq!(london.offset_ms(utc(2026, 10, 25, 1, 0)), 0.0);
        let sydney = TimeZone::parse("Australia/Sydney|AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        assert_eq!(sydney.offset_ms(utc(2026, 1, 15, 0, 0)), 11.0 * H);
        assert_eq!(sydney.offset_ms(utc(2026, 6, 15, 0, 0)), 10.0 * H);
        assert_eq!(sydney.offset_ms(utc(2026, 12, 15, 0, 0)), 11.0 * H);
        // Julian days: J60 is 1 March even in a leap year.
        let j = TimeZone::parse("x/y|AAA0BBB,J60/0,300/0").unwrap();
        assert_eq!(j.offset_ms(utc(2024, 2, 29, 12, 0)), 0.0);
        assert_eq!(j.offset_ms(utc(2024, 3, 1, 0, 0)), H);
        assert_eq!(j.offset_ms(utc(2024, 10, 27, 23, 0)), 0.0);
    }

    #[test]
    fn process_zone_defaults_to_utc() {
        with_local_time_zone(|tz| assert_eq!(tz.name(), "UTC"));
    }
}
