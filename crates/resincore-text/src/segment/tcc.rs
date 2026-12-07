//! Thai Character Clusters (TCC, ARCHITECTURE §10.1): the smallest units of Thai text that a
//! line or word boundary may never split.
//!
//! A cluster is: leading vowels (`เ แ โ ใ ไ`), then one base character, then every following
//! mark (vowels above and below, tone marks, `็ ์ ํ ๎`), following vowel (`ะ า ำ ๅ`) and
//! non-Thai combining mark. On top of that, a cluster takes in:
//!
//! - the final consonant that a vowel cannot stand without: after `ั` (`กัน`, `ตัว`), after
//!   `เ◌ิ` (`เกิด`) and after `เ◌็`/`แ◌็` (`เก็บ`, `แข็ง`);
//! - the `ย`/`อ` (and a following `ะ`) of the vowels `เ◌ีย` and `เ◌ือ`;
//! - a following consonant silenced by `์`, alone or after `ิ`/`ุ` (`ทร์` in `จันทร์`, `ดิ์`);
//! - `ลฯ` after `ฯ` (`ฯลฯ`).
//!
//! So no cluster boundary ever falls before a mark or a following vowel, or after a leading
//! vowel. The rules only ever make clusters longer than the minimal TCC of the literature,
//! never shorter.

use crate::linebreak::props::{Lb, props};

/// Thai character category for clustering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cat {
    /// Consonants ก..ฮ (including ฤ, ฦ).
    Cons,
    /// Leading vowels เ แ โ ใ ไ.
    Lead,
    /// Following vowels ะ า ำ ๅ.
    Follow,
    /// Vowels above and below: ั ิ ี ึ ื ุ ู ฺ.
    Vowel,
    /// Tone marks ่ ้ ๊ ๋.
    Tone,
    /// Other marks ็ ์ ํ ๎.
    Mark,
    /// ๆ (MAIYAMOK).
    Yamok,
    /// ฯ (PAIYANNOI).
    Paiyan,
    /// A non-Thai combining mark or ZWJ (attaches to the cluster before it).
    Attach,
    /// Anything else.
    Other,
}

/// Category of `c`.
#[inline]
pub(crate) fn cat(c: char) -> Cat {
    match c as u32 {
        0x0E01..=0x0E2E => Cat::Cons,
        0x0E2F => Cat::Paiyan,
        0x0E30 | 0x0E32 | 0x0E33 | 0x0E45 => Cat::Follow,
        0x0E31 | 0x0E34..=0x0E3A => Cat::Vowel,
        0x0E40..=0x0E44 => Cat::Lead,
        0x0E46 => Cat::Yamok,
        0x0E47 | 0x0E4C..=0x0E4E => Cat::Mark,
        0x0E48..=0x0E4B => Cat::Tone,
        0x0E00..=0x0E7F => Cat::Other,
        _ => {
            let p = props(c);
            match p.lb() {
                Lb::CM | Lb::ZWJ => Cat::Attach,
                Lb::SA if p.mark() => Cat::Attach,
                _ => Cat::Other,
            }
        }
    }
}

/// Is `c` a Thai character of line-break class SA (letters, vowels, marks, ๆ, ฯ)?
#[inline]
pub(crate) fn is_thai_sa(c: char) -> bool {
    matches!(c, '\u{0E01}'..='\u{0E3A}' | '\u{0E40}'..='\u{0E4E}')
}

#[inline]
fn char_at(s: &str, i: usize) -> Option<char> {
    s.get(i..)?.chars().next()
}

const SARA_I: char = '\u{0E34}';
const SARA_II: char = '\u{0E35}';
const SARA_UEE: char = '\u{0E37}';
const SARA_U: char = '\u{0E38}';
const MAI_HAN_AKAT: char = '\u{0E31}';
const MAITAIKHU: char = '\u{0E47}';
const THANTHAKHAT: char = '\u{0E4C}';

/// Length in bytes of a consonant silenced by `์` at `i` (`C ์` or `C ิ ์` / `C ุ ์`), or 0.
fn silenced_len(s: &str, i: usize) -> usize {
    let Some(c) = char_at(s, i) else { return 0 };
    if cat(c) != Cat::Cons {
        return 0;
    }
    let j = i + c.len_utf8();
    match char_at(s, j) {
        Some(THANTHAKHAT) => j + THANTHAKHAT.len_utf8() - i,
        Some(v @ (SARA_I | SARA_U)) => {
            let k = j + v.len_utf8();
            if char_at(s, k) == Some(THANTHAKHAT) {
                k + THANTHAKHAT.len_utf8() - i
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// End (exclusive byte offset) of the cluster that starts at `i`. Always greater than `i` when
/// `i < s.len()`; `s.len()` when `i` is at or past the end or not a character boundary.
pub(crate) fn cluster_end(s: &str, i: usize) -> usize {
    let mut j = i;
    let mut lead = None;
    while let Some(c) = char_at(s, j) {
        if cat(c) != Cat::Lead {
            break;
        }
        lead = Some(c);
        j += c.len_utf8();
    }
    let Some(base) = char_at(s, j) else {
        return if j > i { j } else { s.len() };
    };
    j += base.len_utf8();
    if base == 'ฯ' && lead.is_none() && s.get(j..).is_some_and(|r| r.starts_with("ลฯ")) {
        j += "ลฯ".len();
        while let Some(c) = char_at(s, j).filter(|&c| trailing(c)) {
            j += c.len_utf8();
        }
        return j;
    }

    let (mut han, mut sara_i, mut tk, mut ii, mut uee) = (false, false, false, false, false);
    while let Some(c) = char_at(s, j) {
        if !trailing(c) {
            break;
        }
        match c {
            MAI_HAN_AKAT => han = true,
            SARA_I => sara_i = true,
            MAITAIKHU => tk = true,
            SARA_II => ii = true,
            SARA_UEE => uee = true,
            _ => {}
        }
        j += c.len_utf8();
    }
    if cat(base) != Cat::Cons {
        return j;
    }

    if lead == Some('เ') && (ii || uee) {
        let want = if ii { 'ย' } else { 'อ' };
        if char_at(s, j) == Some(want) {
            j += want.len_utf8();
            if char_at(s, j) == Some('ะ') {
                j += 'ะ'.len_utf8();
            }
        }
    } else if han || (lead == Some('เ') && sara_i) || (matches!(lead, Some('เ' | 'แ')) && tk)
    {
        // The vowel needs a final consonant: take it unless it starts a syllable of its own.
        if let Some(c) = char_at(s, j).filter(|c| cat(*c) == Cat::Cons) {
            let k = j + c.len_utf8();
            let own_vowel = char_at(s, k)
                .is_some_and(|n| matches!(cat(n), Cat::Vowel | Cat::Follow | Cat::Tone))
                && silenced_len(s, j) == 0;
            if !own_vowel {
                let silenced = silenced_len(s, j);
                j = if silenced > 0 { j + silenced } else { k };
            }
        }
    }
    // Silenced consonants, and any mark or following vowel after what was taken in (so no
    // boundary ever falls before a mark, even in malformed text such as `ฃ์ำ`).
    loop {
        let n = silenced_len(s, j);
        if n > 0 {
            j += n;
            continue;
        }
        match char_at(s, j) {
            Some(c) if trailing(c) => j += c.len_utf8(),
            _ => break,
        }
    }
    j
}

/// Marks and following vowels: never the start of a cluster.
#[inline]
fn trailing(c: char) -> bool {
    matches!(
        cat(c),
        Cat::Vowel | Cat::Tone | Cat::Mark | Cat::Follow | Cat::Attach
    )
}

/// Calls `emit` with the end of every cluster of `s` after `from`, ending with `s.len()`.
#[cfg(test)]
pub(crate) fn clusters(s: &str, mut emit: impl FnMut(usize)) {
    let mut pos = 0;
    while pos < s.len() {
        let end = cluster_end(s, pos);
        if end <= pos {
            break;
        }
        emit(end);
        pos = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(s: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut start = 0;
        clusters(s, |e| {
            out.push(&s[start..e]);
            start = e;
        });
        out
    }

    #[test]
    fn basic_clusters() {
        assert_eq!(split("กิน"), ["กิ", "น"]);
        assert_eq!(split("น้ำ"), ["น้ำ"]);
        assert_eq!(split("กัน"), ["กัน"]);
        assert_eq!(split("ตัว"), ["ตัว"]);
        assert_eq!(split("เกิด"), ["เกิด"]);
        assert_eq!(split("เก็บ"), ["เก็บ"]);
        assert_eq!(split("แข็ง"), ["แข็ง"]);
        assert_eq!(split("เมือง"), ["เมือ", "ง"]);
        assert_eq!(split("เปลี่ยน"), ["เป", "ลี่", "ย", "น"]);
        assert_eq!(split("เกาะ"), ["เกาะ"]);
        assert_eq!(split("จันทร์"), ["จัน", "ทร์"]);
        assert_eq!(split("ศักดิ์"), ["ศักดิ์"]);
        assert_eq!(split("ฯลฯ"), ["ฯลฯ"]);
        assert_eq!(split("ดีๆ"), ["ดี", "ๆ"]);
        assert_eq!(split("ฤๅ"), ["ฤๅ"]);
        assert_eq!(split("ไป"), ["ไป"]);
        assert_eq!(split("สัญญา"), ["สัญ", "ญา"]);
    }

    #[test]
    fn stray_marks_and_leads() {
        assert_eq!(split("\u{0E48}\u{0E49}ก"), ["\u{0E48}\u{0E49}", "ก"]);
        assert_eq!(split("เ"), ["เ"]);
        assert_eq!(split("เเก"), ["เเก"]);
        assert_eq!(split("ก\u{0301}ข"), ["ก\u{0301}", "ข"]);
        assert_eq!(split(""), Vec::<&str>::new());
        assert_eq!(cluster_end("ก", 5), 3);
        // Marks after a silenced consonant or after ฯลฯ stay in the cluster (found by the
        // random property test).
        assert_eq!(split("ฅฃ\u{0E4C}ำก"), ["ฅฃ\u{0E4C}ำ", "ก"]);
        assert_eq!(split("ฯลฯะก"), ["ฯลฯะ", "ก"]);
        assert_eq!(split("กัน\u{0E47}ข"), ["กัน\u{0E47}", "ข"]);
    }
}
