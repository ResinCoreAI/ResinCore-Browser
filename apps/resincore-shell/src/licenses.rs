//! `resincore --licenses`: the license of ResinCore Browser and the notices of the third-party
//! material compiled into this binary (fonts, word list, Unicode and WHATWG data). The texts
//! are embedded with `include_str!` from the files that ship next to the data in the source
//! tree, so the binary carries the notices its embedded data requires. The Sarabun font is
//! used by tests only and is not in the binary.

const OFL_NOTO_SANS: &str =
    include_str!("../../../crates/resincore-text/data/fonts/OFL-NotoSans.txt");
const OFL_NOTO_SANS_THAI: &str =
    include_str!("../../../crates/resincore-text/data/fonts/OFL-NotoSansThai.txt");
const UNICODE_LICENSE: &str =
    include_str!("../../../crates/resincore-text/data/thai-words/LICENSE-ICU");
const WHATWG: &str = include_str!("../../../crates/resincore-html/data/LICENSE-WHATWG.md");

/// Everything `--licenses` prints.
pub fn notices() -> String {
    let rule = "=".repeat(72);
    let mut out = String::new();
    let mut section = |title: &str, body: &str| {
        out.push_str(&rule);
        out.push('\n');
        out.push_str(title);
        out.push('\n');
        out.push_str(&rule);
        out.push_str("\n\n");
        out.push_str(body.trim_end());
        out.push_str("\n\n");
    };
    section(
        "ResinCore Browser",
        &format!(
            "ResinCore Browser {} is free software under {}:\n\
             the GNU Affero General Public License, version 3. The full text is in the\n\
             LICENSE file of the source repository: {}\n\n\
             This binary also contains the third-party material below, each under its own\n\
             license. Rust libraries compiled into the binary keep their own licenses, listed\n\
             in the source repository (Cargo.lock, deny.toml).",
            env!("CARGO_PKG_VERSION"),
            env!("CARGO_PKG_LICENSE"),
            env!("CARGO_PKG_REPOSITORY"),
        ),
    );
    section(
        "Noto Sans (user interface and Latin text)\n\
         Copyright 2022 The Noto Project Authors. SIL Open Font License, Version 1.1.\n\
         The font file is embedded unmodified.",
        OFL_NOTO_SANS,
    );
    section(
        "Noto Sans Thai (Thai text)\n\
         Copyright 2022 The Noto Project Authors. SIL Open Font License, Version 1.1.\n\
         The font file is embedded unmodified.",
        OFL_NOTO_SANS_THAI,
    );
    section(
        "Thai word list (ICU 79.1 thaidict.txt) and tables generated from Unicode data\n\
         (Unicode Character Database 18.0: line breaking, grapheme clusters; UTS #46 IDNA)\n\
         Unicode License V3; the word list also falls under the ICU License (ICU 1.8.1 to\n\
         ICU 57.1). Both texts follow, as ICU ships them.",
        UNICODE_LICENSE,
    );
    section(
        "WHATWG data (Encoding Standard indexes, HTML named character references)",
        WHATWG,
    );
    section(
        "Public Suffix List (publicsuffix.org)",
        "The table of public suffixes is generated from the Public Suffix List, which is
         subject to the Mozilla Public License, v. 2.0 (https://mozilla.org/MPL/2.0/).
         Source Code Form: https://publicsuffix.org/list/ (the commit used is recorded in
         xtask/data-sources.lock of the source repository). Three private-section rules are
         left out of the table.",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_cover_the_embedded_data() {
        let n = notices();
        assert_eq!(
            n.matches("SIL OPEN FONT LICENSE Version 1.1").count(),
            2,
            "{n}"
        );
        assert!(n.contains("UNICODE LICENSE V3"));
        assert!(n.contains("ICU License - ICU 1.8.1 to ICU 57.1"));
        assert!(n.contains("WHATWG"));
        assert!(n.contains("Mozilla Public License, v. 2.0"));
        assert!(n.contains("GNU Affero"));
        // Test-only font: not in the binary, not in its notices.
        assert!(!n.contains("Sarabun"));
    }
}
