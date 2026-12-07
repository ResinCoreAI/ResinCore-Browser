//! Terminal column width (phase-1 design §9.3).

use crate::width_table::WIDTH_RANGES;

/// Number of terminal columns `s` takes: per code point 0 for General_Category `Mn`, `Me`
/// and `Cf` (Thai vowels above and below and the tone marks, U+0E31, U+0E34–U+0E3A,
/// U+0E47–U+0E4E, are `Mn`), 2 for East_Asian_Width `W` and `F`, and 1 for everything else.
///
/// ```
/// assert_eq!(resincore_dump::display_width("ที่นั่น"), 3);
/// assert_eq!(resincore_dump::display_width("日本"), 4);
/// ```
pub fn display_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// Columns of one code point (see [`display_width`]).
pub(crate) fn char_width(c: char) -> usize {
    let cp = c as u32;
    // Below U+0300 only U+00AD SOFT HYPHEN (Cf) is not 1 column; a unit test checks this
    // against the table.
    if cp < 0x300 {
        return usize::from(cp != 0xAD);
    }
    let key = (cp << 2) | 3;
    let i = WIDTH_RANGES.partition_point(|&e| e <= key);
    match i.checked_sub(1).and_then(|i| WIDTH_RANGES.get(i)) {
        Some(e) => (e & 3) as usize,
        None => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::width_table::UNICODE_VERSION;

    fn table_width(cp: u32) -> usize {
        let key = (cp << 2) | 3;
        let i = WIDTH_RANGES.partition_point(|&e| e <= key);
        (WIDTH_RANGES[i - 1] & 3) as usize
    }

    #[test]
    fn table_shape() {
        assert_eq!(UNICODE_VERSION, (18, 0, 0));
        assert_eq!(WIDTH_RANGES[0] >> 2, 0);
        assert!(WIDTH_RANGES.windows(2).all(|w| w[0] >> 2 < w[1] >> 2));
        assert!(WIDTH_RANGES.windows(2).all(|w| w[0] & 3 != w[1] & 3));
        assert!(WIDTH_RANGES.iter().all(|e| e & 3 <= 2));
    }

    #[test]
    fn fast_path_matches_table() {
        for cp in 0..0x300u32 {
            let c = char::from_u32(cp).unwrap();
            assert_eq!(char_width(c), table_width(cp), "U+{cp:04X}");
        }
    }

    #[test]
    fn thai_marks_are_zero_width() {
        for cp in [0x0E31u32]
            .into_iter()
            .chain(0x0E34..=0x0E3A)
            .chain(0x0E47..=0x0E4E)
        {
            assert_eq!(char_width(char::from_u32(cp).unwrap()), 0, "U+{cp:04X}");
        }
        // Consonants, leading vowels, SARA AA / SARA AM and digits are one column.
        for c in ['ก', 'ฮ', 'เ', 'แ', 'โ', 'า', 'ำ', '๑', '฿'] {
            assert_eq!(char_width(c), 1, "{c}");
        }
    }

    #[test]
    fn thai_words() {
        // ท + ี (above) + ่ (tone) + น + ี + ่: two consonants, so two columns. (Design
        // §14.3 row J gives this word as 3 columns; by the §9.3 rule it is 2.)
        assert_eq!(display_width("ที่นี่"), 2);
        // ท ี ่ | น ั ่ | น
        assert_eq!(display_width("ที่นั่น"), 3);
        // น + ้ (tone) + ำ: SARA AM takes a column.
        assert_eq!(display_width("น้ำ"), 2);
        // ป + ู (below) + ่ (tone)
        assert_eq!(display_width("ปู่"), 1);
        // ก + ั (MAI HAN-AKAT) + ้ + ง → กั้ง
        assert_eq!(display_width("กั้ง"), 2);
        // เ + ก + ็ (MAITAIKHU) + ต: เก็ต
        assert_eq!(display_width("เก็ต"), 3);
        // ส + ุ (below) + ข: สุข
        assert_eq!(display_width("สุข"), 2);
        // Thanthakhat (U+0E4C) and Phinthu (U+0E3A).
        assert_eq!(display_width("จันทร์"), 4);
        assert_eq!(display_width("พฺ"), 1);
        assert_eq!(display_width("ภาษาไทย ทดสอบ"), 13);
    }

    #[test]
    fn other_scripts() {
        assert_eq!(display_width(""), 0);
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("e\u{301}"), 1);
        assert_eq!(display_width("日本語"), 6);
        assert_eq!(display_width("한국"), 4);
        assert_eq!(display_width("ＡＢ"), 4);
        assert_eq!(display_width("ｱ"), 1);
        assert_eq!(display_width("a\u{200B}b"), 2);
        assert_eq!(display_width("soft\u{AD}hyphen"), 10);
        assert_eq!(display_width("\u{1F600}"), 2);
        assert_eq!(display_width("\u{A0}"), 1);
        assert_eq!(display_width("\u{10FFFF}"), 1);
    }
}
