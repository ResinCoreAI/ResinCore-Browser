//! WHATWG Encoding Standard: labels, decoders and HTML encoding sniffing.
//!
//! Design: `docs/design/phase-1.md` §5.
//!
//! - [`Encoding::for_label`] implements "get an encoding" for every label of the standard.
//! - Decoders exist for UTF-8, UTF-16LE/BE, all 28 single-byte encodings, replacement and
//!   x-user-defined. The CJK multi-byte encodings are recognised but have no decoder
//!   ([`Encoding::has_decoder`] is `false`).
//! - [`sniff`] implements the HTML Standard encoding sniffing algorithm with the fixed order of
//!   the design document; [`prescan_meta`] is "prescan a byte stream to determine its encoding".
//!
//! Nothing in this crate panics on any input.

use std::borrow::Cow;
use std::fmt;
use std::hash::{Hash, Hasher};

mod decoder;
// Encoders for form submission (phase-3 design §9.2, WP-IX).
mod encoder;
#[rustfmt::skip]
mod generated;
mod sniff;

pub use decoder::Decoder;
pub use encoder::urlencoded_serialize;
pub use sniff::{
    Confidence, PRESCAN_LIMIT, SniffInput, Sniffed, Source, default_for_locale, default_for_tld,
    prescan_meta, sniff,
};

/// How an encoding decodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Utf8,
    Utf16Le,
    Utf16Be,
    /// Bytes 0x00..=0x7F are ASCII; 0x80..=0xFF are looked up in the table.
    SingleByte(&'static [u16; 128]),
    Replacement,
    XUserDefined,
    /// Recognised (CJK multi-byte) but not decodable in this phase.
    NoDecoder,
}

/// An encoding of the Encoding Standard. Only the `static` items of this crate exist; compare
/// them with `==` (by canonical name) or [`std::ptr::eq`].
pub struct Encoding {
    name: &'static str,
    pub(crate) kind: Kind,
}

impl PartialEq for Encoding {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for Encoding {}

impl Hash for Encoding {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

impl fmt::Debug for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Encoding({})", self.name)
    }
}

impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

macro_rules! encodings {
    ($($(#[$doc:meta])* $ident:ident = $name:literal, $kind:expr;)*) => {
        $(
            $(#[$doc])*
            pub static $ident: Encoding = Encoding { name: $name, kind: $kind };
        )*
    };
}

use generated as g;

encodings! {
    /// UTF-8.
    UTF_8 = "UTF-8", Kind::Utf8;
    /// UTF-16LE (also the target of the labels `utf-16` and `unicode`).
    UTF_16LE = "UTF-16LE", Kind::Utf16Le;
    /// UTF-16BE.
    UTF_16BE = "UTF-16BE", Kind::Utf16Be;
    /// The replacement encoding: any non-empty input decodes to a single U+FFFD.
    REPLACEMENT = "replacement", Kind::Replacement;
    /// x-user-defined: bytes 0x80..=0xFF map to U+F780..=U+F7FF.
    X_USER_DEFINED = "x-user-defined", Kind::XUserDefined;

    /// IBM866.
    IBM866 = "IBM866", Kind::SingleByte(&g::INDEX_IBM866);
    /// ISO-8859-2.
    ISO_8859_2 = "ISO-8859-2", Kind::SingleByte(&g::INDEX_ISO_8859_2);
    /// ISO-8859-3.
    ISO_8859_3 = "ISO-8859-3", Kind::SingleByte(&g::INDEX_ISO_8859_3);
    /// ISO-8859-4.
    ISO_8859_4 = "ISO-8859-4", Kind::SingleByte(&g::INDEX_ISO_8859_4);
    /// ISO-8859-5.
    ISO_8859_5 = "ISO-8859-5", Kind::SingleByte(&g::INDEX_ISO_8859_5);
    /// ISO-8859-6.
    ISO_8859_6 = "ISO-8859-6", Kind::SingleByte(&g::INDEX_ISO_8859_6);
    /// ISO-8859-7.
    ISO_8859_7 = "ISO-8859-7", Kind::SingleByte(&g::INDEX_ISO_8859_7);
    /// ISO-8859-8 (visual Hebrew).
    ISO_8859_8 = "ISO-8859-8", Kind::SingleByte(&g::INDEX_ISO_8859_8);
    /// ISO-8859-8-I (logical Hebrew; same index as ISO-8859-8).
    ISO_8859_8_I = "ISO-8859-8-I", Kind::SingleByte(&g::INDEX_ISO_8859_8);
    /// ISO-8859-10.
    ISO_8859_10 = "ISO-8859-10", Kind::SingleByte(&g::INDEX_ISO_8859_10);
    /// ISO-8859-13.
    ISO_8859_13 = "ISO-8859-13", Kind::SingleByte(&g::INDEX_ISO_8859_13);
    /// ISO-8859-14.
    ISO_8859_14 = "ISO-8859-14", Kind::SingleByte(&g::INDEX_ISO_8859_14);
    /// ISO-8859-15.
    ISO_8859_15 = "ISO-8859-15", Kind::SingleByte(&g::INDEX_ISO_8859_15);
    /// ISO-8859-16.
    ISO_8859_16 = "ISO-8859-16", Kind::SingleByte(&g::INDEX_ISO_8859_16);
    /// KOI8-R.
    KOI8_R = "KOI8-R", Kind::SingleByte(&g::INDEX_KOI8_R);
    /// KOI8-U.
    KOI8_U = "KOI8-U", Kind::SingleByte(&g::INDEX_KOI8_U);
    /// macintosh.
    MACINTOSH = "macintosh", Kind::SingleByte(&g::INDEX_MACINTOSH);
    /// windows-874 (Thai; the target of the labels `tis-620` and `iso-8859-11`).
    WINDOWS_874 = "windows-874", Kind::SingleByte(&g::INDEX_WINDOWS_874);
    /// windows-1250.
    WINDOWS_1250 = "windows-1250", Kind::SingleByte(&g::INDEX_WINDOWS_1250);
    /// windows-1251.
    WINDOWS_1251 = "windows-1251", Kind::SingleByte(&g::INDEX_WINDOWS_1251);
    /// windows-1252 (the target of the labels `iso-8859-1`, `latin1` and `ascii`).
    WINDOWS_1252 = "windows-1252", Kind::SingleByte(&g::INDEX_WINDOWS_1252);
    /// windows-1253.
    WINDOWS_1253 = "windows-1253", Kind::SingleByte(&g::INDEX_WINDOWS_1253);
    /// windows-1254.
    WINDOWS_1254 = "windows-1254", Kind::SingleByte(&g::INDEX_WINDOWS_1254);
    /// windows-1255.
    WINDOWS_1255 = "windows-1255", Kind::SingleByte(&g::INDEX_WINDOWS_1255);
    /// windows-1256.
    WINDOWS_1256 = "windows-1256", Kind::SingleByte(&g::INDEX_WINDOWS_1256);
    /// windows-1257.
    WINDOWS_1257 = "windows-1257", Kind::SingleByte(&g::INDEX_WINDOWS_1257);
    /// windows-1258.
    WINDOWS_1258 = "windows-1258", Kind::SingleByte(&g::INDEX_WINDOWS_1258);
    /// x-mac-cyrillic.
    X_MAC_CYRILLIC = "x-mac-cyrillic", Kind::SingleByte(&g::INDEX_X_MAC_CYRILLIC);

    /// GBK (no decoder in phase 1).
    GBK = "GBK", Kind::NoDecoder;
    /// gb18030 (no decoder in phase 1).
    GB18030 = "gb18030", Kind::NoDecoder;
    /// Big5 (no decoder in phase 1).
    BIG5 = "Big5", Kind::NoDecoder;
    /// EUC-JP (no decoder in phase 1).
    EUC_JP = "EUC-JP", Kind::NoDecoder;
    /// ISO-2022-JP (no decoder in phase 1).
    ISO_2022_JP = "ISO-2022-JP", Kind::NoDecoder;
    /// Shift_JIS (no decoder in phase 1).
    SHIFT_JIS = "Shift_JIS", Kind::NoDecoder;
    /// EUC-KR (no decoder in phase 1).
    EUC_KR = "EUC-KR", Kind::NoDecoder;
}

/// ASCII whitespace as the Encoding Standard trims it from labels.
pub(crate) fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

impl Encoding {
    /// "Get an encoding": strip leading and trailing ASCII whitespace from `label`, then match
    /// it ASCII case-insensitively against every label of the Encoding Standard.
    pub fn for_label(label: &[u8]) -> Option<&'static Encoding> {
        let start = label.iter().position(|&b| !is_ascii_ws(b))?;
        let end = label.iter().rposition(|&b| !is_ascii_ws(b))? + 1;
        let label = label.get(start..end)?;
        if label.len() > g::MAX_LABEL_LEN {
            return None;
        }
        let mut buf = [0u8; g::MAX_LABEL_LEN];
        let lower = buf.get_mut(..label.len())?;
        lower.copy_from_slice(label);
        lower.make_ascii_lowercase();
        let lower: &[u8] = lower;
        g::LABELS
            .binary_search_by(|(l, _)| l.as_bytes().cmp(lower))
            .ok()
            .and_then(|i| g::LABELS.get(i))
            .map(|&(_, e)| e)
    }

    /// BOM sniffing: `EF BB BF` → UTF-8, `FE FF` → UTF-16BE, `FF FE` → UTF-16LE.
    /// Returns the encoding and the BOM length in bytes.
    pub fn for_bom(head: &[u8]) -> Option<(&'static Encoding, usize)> {
        match head {
            [0xEF, 0xBB, 0xBF, ..] => Some((&UTF_8, 3)),
            [0xFE, 0xFF, ..] => Some((&UTF_16BE, 2)),
            [0xFF, 0xFE, ..] => Some((&UTF_16LE, 2)),
            _ => None,
        }
    }

    /// The canonical name, e.g. `"windows-874"` or `"UTF-8"`.
    pub fn name(&'static self) -> &'static str {
        self.name
    }

    /// Whether this crate can decode the encoding (false for the CJK multi-byte encodings).
    pub fn has_decoder(&'static self) -> bool {
        self.kind != Kind::NoDecoder
    }

    /// Every encoding of the Encoding Standard, in the order of `encodings.json`.
    pub fn all() -> &'static [&'static Encoding] {
        &g::ALL
    }

    /// A streaming decoder that does not remove a byte order mark.
    ///
    /// For an encoding without a decoder ([`Encoding::has_decoder`] is false) the decoder
    /// passes ASCII bytes through and turns every other byte into U+FFFD (reported as
    /// malformed); callers are expected to pick another encoding instead.
    pub fn new_decoder(&'static self) -> Decoder {
        Decoder::new(self, false)
    }

    /// A streaming decoder that removes this encoding's own BOM (UTF-8 `EF BB BF`,
    /// UTF-16LE `FF FE`, UTF-16BE `FE FF`) if it is at the start of the stream.
    pub fn new_decoder_with_bom_removal(&'static self) -> Decoder {
        Decoder::new(self, true)
    }

    /// Decode a whole input at once (no BOM removal; same output as one
    /// [`Decoder::decode_to_string`] call with `last = true` on [`Encoding::new_decoder`]).
    /// The `bool` is true if any malformed input was replaced by U+FFFD.
    ///
    /// Valid UTF-8 (and pure ASCII in an ASCII-compatible single-byte encoding) is returned as
    /// [`Cow::Borrowed`] without copying.
    pub fn decode<'a>(&'static self, bytes: &'a [u8]) -> (Cow<'a, str>, bool) {
        let borrowable = match self.kind {
            Kind::Utf8 => std::str::from_utf8(bytes).ok(),
            Kind::SingleByte(_) | Kind::XUserDefined | Kind::NoDecoder if bytes.is_ascii() => {
                std::str::from_utf8(bytes).ok()
            }
            Kind::Replacement if bytes.is_empty() => Some(""),
            _ => None,
        };
        if let Some(s) = borrowable {
            return (Cow::Borrowed(s), false);
        }
        let mut decoder = self.new_decoder();
        let mut out = String::with_capacity(decoder.max_utf8_len(bytes.len()).min(1 << 20));
        let had_errors = decoder.decode_to_string(bytes, &mut out, true);
        (Cow::Owned(out), had_errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_lookup_basics() {
        assert_eq!(Encoding::for_label(b"utf-8"), Some(&UTF_8));
        assert_eq!(Encoding::for_label(b"  TIS-620\t"), Some(&WINDOWS_874));
        assert_eq!(Encoding::for_label(b"Latin1"), Some(&WINDOWS_1252));
        assert_eq!(Encoding::for_label(b""), None);
        assert_eq!(Encoding::for_label(b"   "), None);
        assert_eq!(Encoding::for_label(b"utf-8x"), None);
        assert_eq!(Encoding::for_label(&[b'a'; 300]), None);
        assert_eq!(Encoding::for_label(b"utf\x008"), None);
        assert_eq!(Encoding::for_label("utf-8\u{A0}".as_bytes()), None);
    }

    #[test]
    fn bom() {
        assert_eq!(Encoding::for_bom(b"\xEF\xBB\xBFx"), Some((&UTF_8, 3)));
        assert_eq!(Encoding::for_bom(b"\xFE\xFF"), Some((&UTF_16BE, 2)));
        assert_eq!(Encoding::for_bom(b"\xFF\xFE\x00"), Some((&UTF_16LE, 2)));
        assert_eq!(Encoding::for_bom(b"\xEF\xBB"), None);
        assert_eq!(Encoding::for_bom(b""), None);
    }

    #[test]
    fn decode_borrows_valid_utf8_and_ascii() {
        assert!(matches!(
            UTF_8.decode("ไทย".as_bytes()),
            (Cow::Borrowed("ไทย"), false)
        ));
        assert!(matches!(
            WINDOWS_874.decode(b"abc"),
            (Cow::Borrowed("abc"), false)
        ));
        assert!(matches!(
            REPLACEMENT.decode(b""),
            (Cow::Borrowed(""), false)
        ));
        let (s, err) = REPLACEMENT.decode(b"abc");
        assert_eq!((s.as_ref(), err), ("\u{FFFD}", true));
        let (s, err) = UTF_8.decode(b"a\xFFb");
        assert_eq!((s.as_ref(), err), ("a\u{FFFD}b", true));
    }
}
