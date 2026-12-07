//! OpenType layout common tables: ScriptList, FeatureList, LookupList, Coverage, ClassDef, and
//! `GDEF`. Shared by `GSUB` and `GPOS`; the shaper applies lookups (`crate::shape`).

use super::read::Bytes;

/// Lookup flag bits.
pub(crate) const IGNORE_BASE: u16 = 0x0002;
pub(crate) const IGNORE_LIGATURES: u16 = 0x0004;
pub(crate) const IGNORE_MARKS: u16 = 0x0008;
pub(crate) const USE_MARK_FILTERING_SET: u16 = 0x0010;

/// Most script / feature / lookup records scanned in one list.
const MAX_RECORDS: usize = 8192;

/// A `GSUB` or `GPOS` table.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayoutTable<'a> {
    data: Bytes<'a>,
    /// Lookup type of the extension wrapper (7 in GSUB, 9 in GPOS).
    extension_type: u16,
}

/// One lookup with its subtables resolved through extension wrappers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lookup<'a> {
    pub(crate) kind: u16,
    pub(crate) flag: u16,
    pub(crate) mark_set: Option<u16>,
    data: Bytes<'a>,
    count: u16,
    extension: bool,
}

impl<'a> Lookup<'a> {
    pub(crate) fn subtable_count(&self) -> u16 {
        self.count
    }

    pub(crate) fn subtable(&self, i: u16) -> Option<Bytes<'a>> {
        if i >= self.count {
            return None;
        }
        let st = self.data.offset16(6 + i as usize * 2)?;
        if self.extension {
            // ExtensionFormat1: format, extensionLookupType, extensionOffset32.
            if st.u16(0)? != 1 {
                return None;
            }
            st.offset32(4)
        } else {
            Some(st)
        }
    }
}

impl<'a> LayoutTable<'a> {
    pub(crate) fn new(data: Bytes<'a>, is_gpos: bool) -> Option<LayoutTable<'a>> {
        let major = data.u16(0)?;
        if major != 1 || data.len() < 10 {
            return None;
        }
        Some(LayoutTable {
            data,
            extension_type: if is_gpos { 9 } else { 7 },
        })
    }

    fn script_list(&self) -> Option<Bytes<'a>> {
        self.data.offset16(4)
    }

    fn feature_list(&self) -> Option<Bytes<'a>> {
        self.data.offset16(6)
    }

    fn lookup_list(&self) -> Option<Bytes<'a>> {
        self.data.offset16(8)
    }

    /// Script tags in the ScriptList (for validation and probing).
    pub(crate) fn script_tags(&self, out: &mut Vec<[u8; 4]>) {
        let Some(sl) = self.script_list() else { return };
        let n = sl.u16(0).unwrap_or(0) as usize;
        for i in 0..n.min(MAX_RECORDS) {
            match sl.tag(2 + i * 6) {
                Some(t) => out.push(t),
                None => return,
            }
        }
    }

    /// Default LangSys of the first script in `tags` that the table has.
    pub(crate) fn langsys(&self, tags: &[[u8; 4]]) -> Option<Bytes<'a>> {
        let sl = self.script_list()?;
        let n = (sl.u16(0)? as usize).min(MAX_RECORDS);
        for want in tags {
            for i in 0..n {
                let at = 2 + i * 6;
                if sl.tag(at)? != *want {
                    continue;
                }
                let script = sl.from(sl.u16(at + 4)? as usize)?;
                return script.offset16(0);
            }
        }
        None
    }

    /// Lookup indices of feature `tag` in `langsys` (appends; may repeat).
    pub(crate) fn feature_lookups(&self, langsys: Bytes<'a>, tag: [u8; 4], out: &mut Vec<u16>) {
        let Some(fl) = self.feature_list() else {
            return;
        };
        let nf = fl.u16(0).unwrap_or(0);
        let count = langsys.u16(4).unwrap_or(0) as usize;
        let mut indices: Vec<u16> = Vec::new();
        if let Some(req) = langsys.u16(2) {
            if req != 0xFFFF {
                indices.push(req);
            }
        }
        for i in 0..count.min(MAX_RECORDS) {
            match langsys.u16(6 + i * 2) {
                Some(fi) => indices.push(fi),
                None => break,
            }
        }
        for fi in indices {
            if fi >= nf {
                continue;
            }
            let at = 2 + fi as usize * 6;
            if fl.tag(at) != Some(tag) {
                continue;
            }
            let Some(feat) = fl.u16(at + 4).and_then(|o| fl.from(o as usize)) else {
                continue;
            };
            let lc = feat.u16(2).unwrap_or(0) as usize;
            for k in 0..lc.min(MAX_RECORDS) {
                match feat.u16(4 + k * 2) {
                    Some(li) => out.push(li),
                    None => break,
                }
            }
        }
    }

    pub(crate) fn lookup_count(&self) -> u16 {
        self.lookup_list().and_then(|l| l.u16(0)).unwrap_or(0)
    }

    pub(crate) fn lookup(&self, index: u16) -> Option<Lookup<'a>> {
        let ll = self.lookup_list()?;
        if index >= ll.u16(0)? {
            return None;
        }
        let lk = ll.offset16(2 + index as usize * 2)?;
        let mut kind = lk.u16(0)?;
        let flag = lk.u16(2)?;
        let count = lk.u16(4)?;
        let mark_set = if flag & USE_MARK_FILTERING_SET != 0 {
            Some(lk.u16(6 + count as usize * 2)?)
        } else {
            None
        };
        let mut extension = false;
        if kind == self.extension_type {
            extension = true;
            let first = lk.offset16(6)?;
            kind = first.u16(2)?;
            if kind == self.extension_type {
                return None;
            }
        }
        Some(Lookup {
            kind,
            flag,
            mark_set,
            data: lk,
            count,
            extension,
        })
    }
}

/// Coverage index of `glyph`, if covered.
pub(crate) fn coverage(cov: Bytes<'_>, glyph: u16) -> Option<u16> {
    match cov.u16(0)? {
        1 => {
            let n = cov.u16(2)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let g = cov.u16(4 + mid * 2)?;
                match g.cmp(&glyph) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => return u16::try_from(mid).ok(),
                }
            }
            None
        }
        2 => {
            let n = cov.u16(2)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let at = 4 + mid * 6;
                let start = cov.u16(at)?;
                let end = cov.u16(at + 2)?;
                if glyph < start {
                    hi = mid;
                } else if glyph > end {
                    lo = mid + 1;
                } else {
                    let base = cov.u16(at + 4)?;
                    return base.checked_add(glyph - start);
                }
            }
            None
        }
        _ => None,
    }
}

/// Class of `glyph` in a ClassDef (0 if not listed or the table is broken).
pub(crate) fn class_def(cd: Bytes<'_>, glyph: u16) -> u16 {
    class_def_opt(cd, glyph).unwrap_or(0)
}

fn class_def_opt(cd: Bytes<'_>, glyph: u16) -> Option<u16> {
    match cd.u16(0)? {
        1 => {
            let start = cd.u16(2)?;
            let n = cd.u16(4)?;
            if glyph < start || glyph - start >= n {
                return Some(0);
            }
            cd.u16(6 + (glyph - start) as usize * 2)
        }
        2 => {
            let n = cd.u16(2)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let at = 4 + mid * 6;
                let start = cd.u16(at)?;
                let end = cd.u16(at + 2)?;
                if glyph < start {
                    hi = mid;
                } else if glyph > end {
                    lo = mid + 1;
                } else {
                    return cd.u16(at + 4);
                }
            }
            Some(0)
        }
        _ => None,
    }
}

/// Glyph classes in `GDEF.GlyphClassDef`.
pub(crate) const CLASS_BASE: u8 = 1;
pub(crate) const CLASS_LIGATURE: u8 = 2;
pub(crate) const CLASS_MARK: u8 = 3;

/// `GDEF` versions 1.0–1.3 (variation store ignored).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Gdef<'a> {
    glyph_class: Option<Bytes<'a>>,
    mark_attach: Option<Bytes<'a>>,
    mark_sets: Option<Bytes<'a>>,
}

impl<'a> Gdef<'a> {
    pub(crate) fn new(data: Bytes<'a>) -> Option<Gdef<'a>> {
        if data.u16(0)? != 1 {
            return None;
        }
        let minor = data.u16(2)?;
        Some(Gdef {
            glyph_class: data.offset16(4),
            mark_attach: data.offset16(10),
            mark_sets: if minor >= 2 { data.offset16(12) } else { None },
        })
    }

    pub(crate) fn has_glyph_classes(&self) -> bool {
        self.glyph_class.is_some()
    }

    pub(crate) fn glyph_class(&self, glyph: u16) -> u8 {
        self.glyph_class
            .map(|cd| class_def(cd, glyph).min(4) as u8)
            .unwrap_or(0)
    }

    pub(crate) fn mark_attach_class(&self, glyph: u16) -> u16 {
        self.mark_attach.map(|cd| class_def(cd, glyph)).unwrap_or(0)
    }

    pub(crate) fn in_mark_set(&self, set: u16, glyph: u16) -> bool {
        let Some(ms) = self.mark_sets else {
            return false;
        };
        if ms.u16(0) != Some(1) {
            return false;
        }
        let n = ms.u16(2).unwrap_or(0);
        if set >= n {
            return false;
        }
        ms.offset32(4 + set as usize * 4)
            .and_then(|cov| coverage(cov, glyph))
            .is_some()
    }
}
