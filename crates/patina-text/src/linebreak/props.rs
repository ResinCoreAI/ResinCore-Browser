//! Character properties from the generated tables (`cargo xtask gen linebreak`).

use super::tables::{BLOCK, STAGE1, STAGE2, VALUES};

/// Line_Break property values (UAX #14), in the order of the generator's `LB_NAMES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms, missing_docs)]
pub(crate) enum Lb {
    XX,
    AI,
    AK,
    AL,
    AP,
    AS,
    B2,
    BA,
    BB,
    BK,
    CB,
    CJ,
    CL,
    CM,
    CP,
    CR,
    EB,
    EM,
    EX,
    GL,
    H2,
    H3,
    HH,
    HL,
    HY,
    ID,
    IN,
    IS,
    JL,
    JT,
    JV,
    LF,
    NL,
    NS,
    NU,
    OP,
    PO,
    PR,
    QU,
    RI,
    SA,
    SG,
    SP,
    SY,
    VF,
    VI,
    WJ,
    ZW,
    ZWJ,
}

const LB_ALL: [Lb; 49] = [
    Lb::XX,
    Lb::AI,
    Lb::AK,
    Lb::AL,
    Lb::AP,
    Lb::AS,
    Lb::B2,
    Lb::BA,
    Lb::BB,
    Lb::BK,
    Lb::CB,
    Lb::CJ,
    Lb::CL,
    Lb::CM,
    Lb::CP,
    Lb::CR,
    Lb::EB,
    Lb::EM,
    Lb::EX,
    Lb::GL,
    Lb::H2,
    Lb::H3,
    Lb::HH,
    Lb::HL,
    Lb::HY,
    Lb::ID,
    Lb::IN,
    Lb::IS,
    Lb::JL,
    Lb::JT,
    Lb::JV,
    Lb::LF,
    Lb::NL,
    Lb::NS,
    Lb::NU,
    Lb::OP,
    Lb::PO,
    Lb::PR,
    Lb::QU,
    Lb::RI,
    Lb::SA,
    Lb::SG,
    Lb::SP,
    Lb::SY,
    Lb::VF,
    Lb::VI,
    Lb::WJ,
    Lb::ZW,
    Lb::ZWJ,
];

/// Grapheme_Cluster_Break property values (UAX #29), in the order of `GCB_NAMES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gcb {
    Other,
    Cr,
    Lf,
    Control,
    Extend,
    Zwj,
    RegionalIndicator,
    Prepend,
    SpacingMark,
    L,
    V,
    T,
    Lv,
    Lvt,
}

const GCB_ALL: [Gcb; 14] = [
    Gcb::Other,
    Gcb::Cr,
    Gcb::Lf,
    Gcb::Control,
    Gcb::Extend,
    Gcb::Zwj,
    Gcb::RegionalIndicator,
    Gcb::Prepend,
    Gcb::SpacingMark,
    Gcb::L,
    Gcb::V,
    Gcb::T,
    Gcb::Lv,
    Gcb::Lvt,
];

/// Indic_Conjunct_Break property values, in the order of `INCB_NAMES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InCb {
    None,
    Linker,
    Consonant,
    Extend,
}

const INCB_ALL: [InCb; 4] = [InCb::None, InCb::Linker, InCb::Consonant, InCb::Extend];

/// The packed properties of one code point (layout in `tables.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Props(u32);

impl Props {
    /// Line_Break.
    #[inline]
    pub(crate) fn lb(self) -> Lb {
        LB_ALL
            .get((self.0 & 0x3F) as usize)
            .copied()
            .unwrap_or(Lb::XX)
    }

    /// East_Asian_Width is F, W or H.
    #[inline]
    pub(crate) fn east_asian(self) -> bool {
        self.0 & (1 << 6) != 0
    }

    /// Extended_Pictographic.
    #[inline]
    pub(crate) fn ext_pict(self) -> bool {
        self.0 & (1 << 7) != 0
    }

    /// General_Category Cn (unassigned).
    #[inline]
    pub(crate) fn unassigned(self) -> bool {
        self.0 & (1 << 8) != 0
    }

    /// General_Category Pi.
    #[inline]
    pub(crate) fn pi(self) -> bool {
        self.0 & (1 << 9) != 0
    }

    /// General_Category Pf.
    #[inline]
    pub(crate) fn pf(self) -> bool {
        self.0 & (1 << 10) != 0
    }

    /// General_Category Mn or Mc.
    #[inline]
    pub(crate) fn mark(self) -> bool {
        self.0 & (1 << 11) != 0
    }

    /// Grapheme_Cluster_Break.
    #[inline]
    pub(crate) fn gcb(self) -> Gcb {
        GCB_ALL
            .get(((self.0 >> 12) & 0xF) as usize)
            .copied()
            .unwrap_or(Gcb::Other)
    }

    /// Indic_Conjunct_Break.
    #[inline]
    pub(crate) fn incb(self) -> InCb {
        INCB_ALL
            .get(((self.0 >> 16) & 0x3) as usize)
            .copied()
            .unwrap_or(InCb::None)
    }
}

/// Properties of `c`.
#[inline]
pub(crate) fn props(c: char) -> Props {
    let cp = c as usize;
    let block = STAGE1.get(cp / BLOCK).copied().unwrap_or(0) as usize;
    let idx = STAGE2.get(block * BLOCK + cp % BLOCK).copied().unwrap_or(0) as usize;
    Props(VALUES.get(idx).copied().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::super::tables::{GCB_NAMES, INCB_NAMES, LB_NAMES, UNICODE_VERSION};
    use super::*;

    #[test]
    fn enums_match_generated_names() {
        assert_eq!(UNICODE_VERSION, (18, 0, 0));
        assert_eq!(LB_ALL.len(), LB_NAMES.len());
        for (i, lb) in LB_ALL.iter().enumerate() {
            assert_eq!(format!("{lb:?}"), LB_NAMES[i]);
            assert_eq!(*lb as usize, i);
        }
        let gcb_names = [
            "Other",
            "CR",
            "LF",
            "Control",
            "Extend",
            "ZWJ",
            "Regional_Indicator",
            "Prepend",
            "SpacingMark",
            "L",
            "V",
            "T",
            "LV",
            "LVT",
        ];
        assert_eq!(GCB_NAMES, gcb_names);
        for (i, g) in GCB_ALL.iter().enumerate() {
            assert_eq!(*g as usize, i);
        }
        assert_eq!(INCB_NAMES, ["None", "Linker", "Consonant", "Extend"]);
        for (i, g) in INCB_ALL.iter().enumerate() {
            assert_eq!(*g as usize, i);
        }
    }

    #[test]
    fn spot_values() {
        assert_eq!(props(' ').lb(), Lb::SP);
        assert_eq!(props('ก').lb(), Lb::SA);
        assert!(!props('ก').mark());
        assert!(props('\u{0E31}').mark());
        assert_eq!(props('\u{0E33}').gcb(), Gcb::SpacingMark);
        assert_eq!(props('\u{094D}').incb(), InCb::Linker);
        assert!(props('\u{1F600}').ext_pict());
        assert!(props('\u{3000}').east_asian());
        assert!(props('\u{00AB}').pi());
        assert!(props('\u{00BB}').pf());
        assert!(props('\u{0378}').unassigned());
        assert_eq!(props('\u{10FFFF}').lb(), Lb::XX);
    }
}
