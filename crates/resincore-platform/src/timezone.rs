//! The machine's local time zone, for `Date` and `Intl` in the engine.
//!
//! [`os_time_zone_spec`] describes the zone as a spec string that
//! `resincore_script::vm::TimeZone::parse` reads: `<IANA name>|<year>:<POSIX TZ>|...`, one rule
//! per year range. Like the other OS settings it runs in the browser process; renderers get
//! the spec from it and never read the OS.
//!
//! - Windows: `GetDynamicTimeZoneInformation` for the zone and its key name (mapped to an IANA
//!   name for the common zones, as CLDR's `windowsZones` does), then
//!   `GetTimeZoneInformationForYear` for each year of its dynamic DST data, so past and future
//!   rule changes give the offsets Windows itself uses. "Adjust for daylight saving time
//!   automatically" switched off means no DST.
//! - Linux and macOS: `TZ` (a POSIX string, or `:`/a zone name read from the zoneinfo
//!   directory), else `/etc/localtime`; a zoneinfo file gives its footer, the POSIX string of
//!   its current rule (no historical offsets), and the zone name comes from the file's path.
//!
//! No `unsafe` here: the Windows calls live in `ffi`.
// The Windows rule conversion is compiled (and unit-tested) everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

/// A `SYSTEMTIME` of a `TIME_ZONE_INFORMATION` transition (Windows).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WinTransition {
    /// 0: `day` is the week of the month (1–5, 5 = last) of `weekday`; else an absolute date.
    pub year: u16,
    /// 1–12; 0 when the zone has no DST.
    pub month: u16,
    /// 0 = Sunday.
    pub weekday: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub millis: u16,
}

/// One rule of a Windows time zone (`TIME_ZONE_INFORMATION`); biases are minutes west of UTC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WinZoneRule {
    pub bias: i32,
    pub standard_bias: i32,
    pub daylight_bias: i32,
    /// When DST ends (local daylight time).
    pub standard_date: WinTransition,
    /// When DST starts (local standard time).
    pub daylight_date: WinTransition,
}

/// The Windows time zone: its registry key name, its current rule and its rule per year.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WinZone {
    pub key_name: String,
    pub dst_disabled: bool,
    pub base: WinZoneRule,
    pub years: Vec<(u16, WinZoneRule)>,
}

/// The local time zone of the machine as a time zone spec (see the module docs), `None` if
/// it cannot be read.
pub fn os_time_zone_spec() -> Option<String> {
    #[cfg(windows)]
    {
        crate::ffi::local_time_zone().map(|z| windows_spec(&z))
    }
    #[cfg(unix)]
    {
        unix_spec()
    }
}

/// The spec of a Windows zone.
pub(crate) fn windows_spec(z: &WinZone) -> String {
    let mut out = iana_for_windows(&z.key_name).unwrap_or("").to_owned();
    let mut last: Option<String> = None;
    let rules: Vec<(Option<u16>, &WinZoneRule)> = if z.years.is_empty() {
        vec![(None, &z.base)]
    } else {
        z.years.iter().map(|(y, r)| (Some(*y), r)).collect()
    };
    for (year, rule) in rules {
        let posix = posix_rule(rule, z.dst_disabled);
        if last.as_deref() == Some(posix.as_str()) {
            continue;
        }
        out.push('|');
        if let Some(y) = year {
            out.push_str(&format!("{y}:"));
        }
        out.push_str(&posix);
        last = Some(posix);
    }
    out
}

/// A Windows rule as a POSIX `TZ` string (`STD-7`, `STD5DST4,M3.2.0/2:00:00,M11.1.0/2:00:00`).
fn posix_rule(r: &WinZoneRule, dst_disabled: bool) -> String {
    // POSIX offsets are west of UTC, as Windows biases are.
    let std_west = r.bias + r.standard_bias;
    let dst_west = r.bias + r.daylight_bias;
    let mut s = format!("STD{}", posix_offset(std_west));
    let has_dst = !dst_disabled
        && r.standard_date.month != 0
        && r.daylight_date.month != 0
        && dst_west != std_west;
    if has_dst {
        s.push_str(&format!(
            "DST{},{},{}",
            posix_offset(dst_west),
            posix_date(&r.daylight_date),
            posix_date(&r.standard_date)
        ));
    }
    s
}

fn posix_offset(minutes_west: i32) -> String {
    let sign = if minutes_west < 0 { "-" } else { "" };
    let a = minutes_west.unsigned_abs();
    if a % 60 == 0 {
        format!("{sign}{}", a / 60)
    } else {
        format!("{sign}{}:{:02}", a / 60, a % 60)
    }
}

fn posix_date(t: &WinTransition) -> String {
    // 23:59:59.999 is how Windows writes "midnight at the end of the day".
    let secs = u32::from(t.hour) * 3600
        + u32::from(t.minute) * 60
        + u32::from(t.second)
        + u32::from(t.millis > 0);
    let time = format!("/{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60);
    let month = t.month.clamp(1, 12);
    if t.year == 0 {
        format!("M{month}.{}.{}{time}", t.day.clamp(1, 5), t.weekday.min(6))
    } else {
        // An absolute date: day of a 365-day year.
        const BEFORE: [u16; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        let n = BEFORE[usize::from(month - 1)] + t.day.clamp(1, 31);
        format!("J{}{time}", n.clamp(1, 365))
    }
}

/// The IANA name CLDR gives a Windows time zone key (territory "001"), for common zones.
pub(crate) fn iana_for_windows(key: &str) -> Option<&'static str> {
    WINDOWS_ZONES
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| *v)
}

const WINDOWS_ZONES: &[(&str, &str)] = &[
    ("Dateline Standard Time", "Etc/GMT+12"),
    ("UTC-11", "Etc/GMT+11"),
    ("Aleutian Standard Time", "America/Adak"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Marquesas Standard Time", "Pacific/Marquesas"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("UTC-09", "Etc/GMT+9"),
    ("Pacific Standard Time (Mexico)", "America/Tijuana"),
    ("UTC-08", "Etc/GMT+8"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Mountain Standard Time (Mexico)", "America/Mazatlan"),
    ("Mountain Standard Time", "America/Denver"),
    ("Yukon Standard Time", "America/Whitehorse"),
    ("Central America Standard Time", "America/Guatemala"),
    ("Central Standard Time", "America/Chicago"),
    ("Easter Island Standard Time", "Pacific/Easter"),
    ("Central Standard Time (Mexico)", "America/Mexico_City"),
    ("Canada Central Standard Time", "America/Regina"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("Eastern Standard Time (Mexico)", "America/Cancun"),
    ("Eastern Standard Time", "America/New_York"),
    ("Haiti Standard Time", "America/Port-au-Prince"),
    ("Cuba Standard Time", "America/Havana"),
    ("US Eastern Standard Time", "America/Indianapolis"),
    ("Turks And Caicos Standard Time", "America/Grand_Turk"),
    ("Paraguay Standard Time", "America/Asuncion"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("Venezuela Standard Time", "America/Caracas"),
    ("Central Brazilian Standard Time", "America/Cuiaba"),
    ("SA Western Standard Time", "America/La_Paz"),
    ("Pacific SA Standard Time", "America/Santiago"),
    ("Newfoundland Standard Time", "America/St_Johns"),
    ("Tocantins Standard Time", "America/Araguaina"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("SA Eastern Standard Time", "America/Cayenne"),
    ("Argentina Standard Time", "America/Buenos_Aires"),
    ("Greenland Standard Time", "America/Godthab"),
    ("Montevideo Standard Time", "America/Montevideo"),
    ("Magallanes Standard Time", "America/Punta_Arenas"),
    ("Saint Pierre Standard Time", "America/Miquelon"),
    ("Bahia Standard Time", "America/Bahia"),
    ("UTC-02", "Etc/GMT+2"),
    ("Azores Standard Time", "Atlantic/Azores"),
    ("Cape Verde Standard Time", "Atlantic/Cape_Verde"),
    ("UTC", "UTC"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("Sao Tome Standard Time", "Africa/Sao_Tome"),
    ("Morocco Standard Time", "Africa/Casablanca"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Romance Standard Time", "Europe/Paris"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("W. Central Africa Standard Time", "Africa/Lagos"),
    ("Jordan Standard Time", "Asia/Amman"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("Middle East Standard Time", "Asia/Beirut"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("Syria Standard Time", "Asia/Damascus"),
    ("West Bank Standard Time", "Asia/Hebron"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("FLE Standard Time", "Europe/Kiev"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("South Sudan Standard Time", "Africa/Juba"),
    ("Kaliningrad Standard Time", "Europe/Kaliningrad"),
    ("Sudan Standard Time", "Africa/Khartoum"),
    ("Libya Standard Time", "Africa/Tripoli"),
    ("Namibia Standard Time", "Africa/Windhoek"),
    ("Arabic Standard Time", "Asia/Baghdad"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Arab Standard Time", "Asia/Riyadh"),
    ("Belarus Standard Time", "Europe/Minsk"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("E. Africa Standard Time", "Africa/Nairobi"),
    ("Volgograd Standard Time", "Europe/Volgograd"),
    ("Iran Standard Time", "Asia/Tehran"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("Astrakhan Standard Time", "Europe/Astrakhan"),
    ("Azerbaijan Standard Time", "Asia/Baku"),
    ("Russia Time Zone 3", "Europe/Samara"),
    ("Mauritius Standard Time", "Indian/Mauritius"),
    ("Saratov Standard Time", "Europe/Saratov"),
    ("Georgian Standard Time", "Asia/Tbilisi"),
    ("Caucasus Standard Time", "Asia/Yerevan"),
    ("Afghanistan Standard Time", "Asia/Kabul"),
    ("West Asia Standard Time", "Asia/Tashkent"),
    ("Ekaterinburg Standard Time", "Asia/Yekaterinburg"),
    ("Pakistan Standard Time", "Asia/Karachi"),
    ("Qyzylorda Standard Time", "Asia/Qyzylorda"),
    ("India Standard Time", "Asia/Calcutta"),
    ("Sri Lanka Standard Time", "Asia/Colombo"),
    ("Nepal Standard Time", "Asia/Katmandu"),
    ("Central Asia Standard Time", "Asia/Almaty"),
    ("Bangladesh Standard Time", "Asia/Dhaka"),
    ("Omsk Standard Time", "Asia/Omsk"),
    ("Myanmar Standard Time", "Asia/Rangoon"),
    ("SE Asia Standard Time", "Asia/Bangkok"),
    ("Altai Standard Time", "Asia/Barnaul"),
    ("W. Mongolia Standard Time", "Asia/Hovd"),
    ("North Asia Standard Time", "Asia/Krasnoyarsk"),
    ("N. Central Asia Standard Time", "Asia/Novosibirsk"),
    ("Tomsk Standard Time", "Asia/Tomsk"),
    ("China Standard Time", "Asia/Shanghai"),
    ("North Asia East Standard Time", "Asia/Irkutsk"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("W. Australia Standard Time", "Australia/Perth"),
    ("Taipei Standard Time", "Asia/Taipei"),
    ("Ulaanbaatar Standard Time", "Asia/Ulaanbaatar"),
    ("Aus Central W. Standard Time", "Australia/Eucla"),
    ("Transbaikal Standard Time", "Asia/Chita"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("North Korea Standard Time", "Asia/Pyongyang"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("Yakutsk Standard Time", "Asia/Yakutsk"),
    ("Cen. Australia Standard Time", "Australia/Adelaide"),
    ("AUS Central Standard Time", "Australia/Darwin"),
    ("E. Australia Standard Time", "Australia/Brisbane"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("West Pacific Standard Time", "Pacific/Port_Moresby"),
    ("Tasmania Standard Time", "Australia/Hobart"),
    ("Vladivostok Standard Time", "Asia/Vladivostok"),
    ("Lord Howe Standard Time", "Australia/Lord_Howe"),
    ("Bougainville Standard Time", "Pacific/Bougainville"),
    ("Russia Time Zone 10", "Asia/Srednekolymsk"),
    ("Magadan Standard Time", "Asia/Magadan"),
    ("Norfolk Standard Time", "Pacific/Norfolk"),
    ("Sakhalin Standard Time", "Asia/Sakhalin"),
    ("Central Pacific Standard Time", "Pacific/Guadalcanal"),
    ("Russia Time Zone 11", "Asia/Kamchatka"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("UTC+12", "Etc/GMT-12"),
    ("Fiji Standard Time", "Pacific/Fiji"),
    ("Chatham Islands Standard Time", "Pacific/Chatham"),
    ("UTC+13", "Etc/GMT-13"),
    ("Tonga Standard Time", "Pacific/Tongatapu"),
    ("Samoa Standard Time", "Pacific/Apia"),
    ("Line Islands Standard Time", "Pacific/Kiritimati"),
];

/// The zone from `TZ` or `/etc/localtime` (Linux, macOS).
#[cfg(unix)]
fn unix_spec() -> Option<String> {
    use std::path::{Path, PathBuf};
    const ZONEINFO: [&str; 2] = ["/usr/share/zoneinfo", "/var/db/timezone/zoneinfo"];
    let from_file = |path: &Path, name: Option<String>| -> Option<String> {
        let bytes = std::fs::read(path).ok()?;
        let footer = tzif_footer(&bytes)?;
        let name = name.or_else(|| zone_name_of(path)).unwrap_or_default();
        Some(format!("{name}|{footer}"))
    };
    match std::env::var("TZ") {
        Ok(tz) if tz.is_empty() => Some("UTC".into()),
        Ok(tz) => {
            let t = tz.strip_prefix(':').unwrap_or(&tz);
            if t.starts_with('/') {
                return from_file(Path::new(t), None);
            }
            if tz.starts_with(':') || !t.bytes().any(|b| b.is_ascii_digit()) || t.contains('/') {
                let rel = t.trim_start_matches("posix/").trim_start_matches("right/");
                if rel.split('/').any(|p| p == ".." || p.is_empty()) {
                    return None;
                }
                return ZONEINFO
                    .iter()
                    .find_map(|d| from_file(&PathBuf::from(d).join(rel), Some(rel.to_owned())));
            }
            // A POSIX string: nothing names the zone.
            Some(format!("|{t}"))
        }
        Err(_) => from_file(Path::new("/etc/localtime"), None).or_else(|| {
            let name = std::fs::read_to_string("/etc/timezone").ok()?;
            let name = name.trim();
            if name.is_empty() || name.split('/').any(|p| p == ".." || p.is_empty()) {
                return None;
            }
            ZONEINFO
                .iter()
                .find_map(|d| from_file(&PathBuf::from(d).join(name), Some(name.to_owned())))
        }),
    }
}

/// The zone name of a zoneinfo path (`/usr/share/zoneinfo/Asia/Bangkok` → `Asia/Bangkok`),
/// following the `/etc/localtime` symlink.
#[cfg(unix)]
fn zone_name_of(path: &std::path::Path) -> Option<String> {
    let target = std::fs::canonicalize(path).ok()?;
    let s = target.to_str()?;
    let i = s.rfind("zoneinfo/")?;
    let name = &s[i + "zoneinfo/".len()..];
    let name = name
        .trim_start_matches("posix/")
        .trim_start_matches("right/");
    (!name.is_empty()).then(|| name.to_owned())
}

/// The POSIX `TZ` footer of a version 2+ TZif file (RFC 8536 §3.3), if it has one.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn tzif_footer(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 44 || &bytes[..4] != b"TZif" || bytes[4] < b'2' {
        return None;
    }
    let body = bytes.strip_suffix(b"\n")?;
    let start = body.iter().rposition(|&b| b == b'\n')? + 1;
    let footer = std::str::from_utf8(&body[start..]).ok()?;
    let ok = !footer.is_empty()
        && footer.len() <= 128
        && footer
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"<>+-,./:".contains(&b));
    ok.then(|| footer.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(bias: i32, dst: Option<(WinTransition, WinTransition)>) -> WinZoneRule {
        let (daylight_date, standard_date) = dst.unwrap_or_default();
        WinZoneRule {
            bias,
            standard_bias: 0,
            daylight_bias: if dst.is_some() { -60 } else { 0 },
            standard_date,
            daylight_date,
        }
    }

    fn at(month: u16, week: u16, hour: u16) -> WinTransition {
        WinTransition {
            month,
            day: week,
            hour,
            ..WinTransition::default()
        }
    }

    #[test]
    fn bangkok() {
        let z = WinZone {
            key_name: "SE Asia Standard Time".into(),
            base: rule(-420, None),
            ..WinZone::default()
        };
        assert_eq!(windows_spec(&z), "Asia/Bangkok|STD-7");
    }

    #[test]
    fn dynamic_years_are_merged() {
        let old = rule(300, Some((at(4, 1, 2), at(10, 5, 2))));
        let new = rule(300, Some((at(3, 2, 2), at(11, 1, 2))));
        let z = WinZone {
            key_name: "Eastern Standard Time".into(),
            base: new,
            years: vec![(2005, old), (2006, old), (2007, new), (2008, new)],
            ..WinZone::default()
        };
        assert_eq!(
            windows_spec(&z),
            "America/New_York|2005:STD5DST4,M4.1.0/2:00:00,M10.5.0/2:00:00\
             |2007:STD5DST4,M3.2.0/2:00:00,M11.1.0/2:00:00"
        );
        let off = WinZone {
            dst_disabled: true,
            ..z
        };
        assert_eq!(windows_spec(&off), "America/New_York|2005:STD5");
    }

    #[test]
    fn odd_offsets_and_end_of_day() {
        let mut r = rule(-330, None);
        assert_eq!(posix_rule(&r, false), "STD-5:30");
        r = rule(
            -120,
            Some((
                WinTransition {
                    month: 3,
                    day: 5,
                    weekday: 4,
                    hour: 23,
                    minute: 59,
                    second: 59,
                    millis: 999,
                    ..WinTransition::default()
                },
                at(10, 5, 1),
            )),
        );
        assert_eq!(
            posix_rule(&r, false),
            "STD-2DST-3,M3.5.4/24:00:00,M10.5.0/1:00:00"
        );
        let unknown = WinZone {
            key_name: "Nowhere Standard Time".into(),
            base: rule(-60, None),
            ..WinZone::default()
        };
        assert_eq!(windows_spec(&unknown), "|STD-1");
    }

    #[test]
    fn tzif_footers() {
        let mut f = b"TZif2".to_vec();
        f.resize(44, 0);
        f.extend_from_slice(b"...\n<+07>-7\n");
        assert_eq!(tzif_footer(&f).as_deref(), Some("<+07>-7"));
        let mut v1 = f.clone();
        v1[4] = 0;
        assert_eq!(tzif_footer(&v1), None);
        assert_eq!(tzif_footer(b"TZif2\n\n"), None);
    }

    #[test]
    #[cfg(windows)]
    fn reads_the_machine_zone() {
        // Whatever the machine's zone, it is readable and describes at least one rule.
        let spec = os_time_zone_spec().expect("the OS time zone");
        assert!(spec.contains("|STD"), "{spec}");
    }
}
