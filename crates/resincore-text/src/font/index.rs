//! Font index cache for system fonts (phase-2 design §5, metric `text.font_index_load_ms`).
//!
//! Two halves:
//! - **Pure:** [`FontIndex`] (family, style, script coverage, path, mtime per face) with a compact
//!   binary encoding. [`FontIndex::decode`] treats the cache file as untrusted input (bounds
//!   checks, limits) and is what the shell calls at startup; it must stay under 5 ms.
//! - **Platform (`std::fs`, no `unsafe`):** [`default_font_dirs`], [`scan_dirs`],
//!   [`refresh`], [`load_cache`], [`save_cache`], [`read_font_file`]. The shell runs
//!   `scan_dirs`/`refresh` on a background thread on first start or when the cache is stale,
//!   and passes the font bytes it reads to [`super::Font::parse`]. `resincore-text` itself never
//!   opens files during layout.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use super::{Font, FontLimits};
use crate::shape::Script;

/// Magic and version of the cache encoding.
const MAGIC: [u8; 4] = *b"PTFI";
const VERSION: u16 = 1;
/// Most faces in one index.
pub const MAX_INDEX_ENTRIES: usize = 65_536;
/// Longest family name or path stored (bytes of UTF-8).
pub const MAX_INDEX_STRING: usize = 4096;
/// Largest accepted cache file.
pub const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
/// Most files visited by one scan, and deepest directory nesting walked.
pub const MAX_SCAN_FILES: usize = 100_000;
/// Deepest directory nesting walked by [`scan_dirs`].
pub const MAX_SCAN_DEPTH: usize = 8;

/// Scripts a face covers, as a bit set (probe characters per script).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ScriptCoverage(pub u32);

impl ScriptCoverage {
    const LATIN: u32 = 1 << 0;
    const GREEK: u32 = 1 << 1;
    const CYRILLIC: u32 = 1 << 2;
    const THAI: u32 = 1 << 3;

    /// True if the face covers `script` (Common/Other: always true).
    pub fn contains(&self, script: Script) -> bool {
        match script {
            Script::Latin => self.0 & Self::LATIN != 0,
            Script::Greek => self.0 & Self::GREEK != 0,
            Script::Cyrillic => self.0 & Self::CYRILLIC != 0,
            Script::Thai => self.0 & Self::THAI != 0,
            Script::Common | Script::Other => true,
        }
    }

    /// Probes `font`'s `cmap` with a few characters per script.
    pub fn of_font(font: &Font) -> ScriptCoverage {
        let all = |s: &str| s.chars().all(|c| font.has_glyph(c));
        let mut bits = 0;
        if all("AZaz") {
            bits |= Self::LATIN;
        }
        if all("ΑΩαω") {
            bits |= Self::GREEK;
        }
        if all("АЯая") {
            bits |= Self::CYRILLIC;
        }
        if all("กฮ่ำ") {
            bits |= Self::THAI;
        }
        ScriptCoverage(bits)
    }
}

/// One face of one font file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontIndexEntry {
    /// Family name (`name` ID 16, else 1).
    pub family: String,
    /// `OS/2.usWeightClass`.
    pub weight: u16,
    /// Italic or oblique.
    pub italic: bool,
    /// Scripts covered.
    pub coverage: ScriptCoverage,
    /// File path (UTF-8; files whose path is not UTF-8 are skipped by the scan).
    pub path: String,
    /// Face index inside a collection (0 for single fonts).
    pub face_index: u32,
    /// File modification time, seconds since the Unix epoch.
    pub mtime: u64,
    /// File length in bytes.
    pub file_len: u64,
}

/// Why a cache file was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontIndexError {
    /// Not a cache file of this version.
    BadHeader,
    /// Truncated or inconsistent data.
    Malformed,
    /// More than [`MAX_INDEX_ENTRIES`] entries, a string over [`MAX_INDEX_STRING`] or a file over
    /// [`MAX_INDEX_BYTES`].
    Limit,
}

impl fmt::Display for FontIndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FontIndexError::BadHeader => write!(f, "not a font index of this version"),
            FontIndexError::Malformed => write!(f, "malformed font index"),
            FontIndexError::Limit => write!(f, "font index over its limits"),
        }
    }
}

impl std::error::Error for FontIndexError {}

/// The index: faces in scan order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontIndex {
    /// All indexed faces.
    pub entries: Vec<FontIndexEntry>,
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], FontIndexError> {
        let end = self.at.checked_add(n).ok_or(FontIndexError::Malformed)?;
        let s = self
            .data
            .get(self.at..end)
            .ok_or(FontIndexError::Malformed)?;
        self.at = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, FontIndexError> {
        Ok(*self.take(1)?.first().ok_or(FontIndexError::Malformed)?)
    }

    fn u16(&mut self) -> Result<u16, FontIndexError> {
        let mut a = [0u8; 2];
        a.copy_from_slice(self.take(2)?);
        Ok(u16::from_le_bytes(a))
    }

    fn u32(&mut self) -> Result<u32, FontIndexError> {
        let mut a = [0u8; 4];
        a.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(a))
    }

    fn u64(&mut self) -> Result<u64, FontIndexError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }

    fn string(&mut self) -> Result<String, FontIndexError> {
        let n = self.u16()? as usize;
        if n > MAX_INDEX_STRING {
            return Err(FontIndexError::Limit);
        }
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| FontIndexError::Malformed)
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    // Truncate at a char boundary to the stored limit.
    let mut end = s.len().min(MAX_INDEX_STRING);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let b = s.as_bytes().get(..end).unwrap_or(&[]);
    out.extend_from_slice(&(b.len() as u16).to_le_bytes());
    out.extend_from_slice(b);
}

impl FontIndex {
    /// Encodes the index (little-endian; layout documented in [`FontIndex::decode`]). Entries
    /// beyond [`MAX_INDEX_ENTRIES`] are dropped.
    pub fn encode(&self) -> Vec<u8> {
        let n = self.entries.len().min(MAX_INDEX_ENTRIES);
        let mut out = Vec::with_capacity(16 + n * 64);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(n as u32).to_le_bytes());
        for e in self.entries.iter().take(n) {
            put_str(&mut out, &e.family);
            out.extend_from_slice(&e.weight.to_le_bytes());
            out.push(u8::from(e.italic));
            out.extend_from_slice(&e.coverage.0.to_le_bytes());
            put_str(&mut out, &e.path);
            out.extend_from_slice(&e.face_index.to_le_bytes());
            out.extend_from_slice(&e.mtime.to_le_bytes());
            out.extend_from_slice(&e.file_len.to_le_bytes());
        }
        out
    }

    /// Decodes a cache file. Layout: `"PTFI"`, `u16` version, `u32` count, then per entry:
    /// family (`u16` length + UTF-8), `u16` weight, `u8` italic, `u32` coverage, path (`u16`
    /// length + UTF-8), `u32` face index, `u64` mtime, `u64` file length. Trailing bytes are an
    /// error.
    pub fn decode(bytes: &[u8]) -> Result<FontIndex, FontIndexError> {
        if bytes.len() > MAX_INDEX_BYTES {
            return Err(FontIndexError::Limit);
        }
        let mut c = Cursor { data: bytes, at: 0 };
        if c.take(4).map_err(|_| FontIndexError::BadHeader)? != MAGIC
            || c.u16().map_err(|_| FontIndexError::BadHeader)? != VERSION
        {
            return Err(FontIndexError::BadHeader);
        }
        let n = c.u32()? as usize;
        if n > MAX_INDEX_ENTRIES {
            return Err(FontIndexError::Limit);
        }
        // Every entry takes at least 31 bytes: do not trust `n` for the allocation.
        let remaining = bytes.len().saturating_sub(c.at);
        if n > remaining / 31 {
            return Err(FontIndexError::Malformed);
        }
        let mut entries = Vec::with_capacity(n);
        for _ in 0..n {
            let family = c.string()?;
            let weight = c.u16()?;
            let italic = match c.u8()? {
                0 => false,
                1 => true,
                _ => return Err(FontIndexError::Malformed),
            };
            let coverage = ScriptCoverage(c.u32()?);
            let path = c.string()?;
            let face_index = c.u32()?;
            let mtime = c.u64()?;
            let file_len = c.u64()?;
            entries.push(FontIndexEntry {
                family,
                weight,
                italic,
                coverage,
                path,
                face_index,
                mtime,
                file_len,
            });
        }
        if c.at != bytes.len() {
            return Err(FontIndexError::Malformed);
        }
        Ok(FontIndex { entries })
    }

    /// Builds the entry for one parsed face.
    pub fn entry_for(
        font: &Font,
        path: &str,
        face_index: u32,
        mtime: u64,
        file_len: u64,
    ) -> FontIndexEntry {
        FontIndexEntry {
            family: font.family_name().unwrap_or_default(),
            weight: font.weight(),
            italic: font.is_italic(),
            coverage: ScriptCoverage::of_font(font),
            path: path.to_string(),
            face_index,
            mtime,
            file_len,
        }
    }

    /// Best face of `family` (ASCII case-insensitive): exact italic match first, then the
    /// closest weight.
    pub fn find(&self, family: &str, weight: u16, italic: bool) -> Option<&FontIndexEntry> {
        self.entries
            .iter()
            .filter(|e| e.family.eq_ignore_ascii_case(family))
            .min_by_key(|e| (e.italic != italic, e.weight.abs_diff(weight)))
    }

    /// Faces covering `script`, in index order.
    pub fn covering(&self, script: Script) -> impl Iterator<Item = &FontIndexEntry> {
        self.entries
            .iter()
            .filter(move |e| e.coverage.contains(script))
    }
}

/// System font directories for the current OS (existing or not).
pub fn default_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(windows) {
        let windir = std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        dirs.push(windir.join("Fonts"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(
                PathBuf::from(local)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
    } else if cfg!(target_os = "macos") {
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
        if let Some(h) = home {
            dirs.push(h.join("Library").join("Fonts"));
        }
    } else {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(h) = home {
            dirs.push(h.join(".local").join("share").join("fonts"));
            dirs.push(h.join(".fonts"));
        }
    }
    dirs
}

fn is_font_file(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "ttc" | "otf"))
}

fn file_stamp(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Font files under `dirs` (iterative walk, at most [`MAX_SCAN_DEPTH`] levels and
/// [`MAX_SCAN_FILES`] files), sorted for a stable order.
pub(crate) fn font_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = dirs.iter().map(|d| (d.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if files.len() >= MAX_SCAN_FILES {
                return files;
            }
            let p = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if depth + 1 < MAX_SCAN_DEPTH {
                    stack.push((p, depth + 1));
                }
            } else if is_font_file(&p) {
                files.push(p);
            }
        }
    }
    files.sort();
    files
}

/// Indexes one file: every face that parses as a TrueType (`glyf`) font.
fn index_file(
    path: &Path,
    mtime: u64,
    file_len: u64,
    limits: &FontLimits,
    out: &mut Vec<FontIndexEntry>,
) {
    let Some(path_str) = path.to_str() else {
        return;
    };
    let Ok(data) = read_font_file(path, limits) else {
        return;
    };
    let faces = Font::face_count(&data);
    for face in 0..faces {
        if let Ok(font) = Font::parse(data.clone(), face, limits) {
            out.push(FontIndex::entry_for(&font, path_str, face, mtime, file_len));
        }
    }
}

/// Scans `dirs` and indexes every face (blocking; run it off the UI thread).
pub fn scan_dirs(dirs: &[PathBuf], limits: &FontLimits) -> FontIndex {
    refresh(&FontIndex::default(), dirs, limits)
}

/// Rescans `dirs`, reusing entries of files whose length and mtime are unchanged.
pub fn refresh(old: &FontIndex, dirs: &[PathBuf], limits: &FontLimits) -> FontIndex {
    let mut by_path: std::collections::HashMap<&str, Vec<&FontIndexEntry>> =
        std::collections::HashMap::new();
    for e in &old.entries {
        by_path.entry(e.path.as_str()).or_default().push(e);
    }
    let mut entries = Vec::new();
    for path in font_files(dirs) {
        if entries.len() >= MAX_INDEX_ENTRIES {
            break;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let (mtime, len) = (file_stamp(&meta), meta.len());
        let Some(p) = path.to_str() else { continue };
        let reused: Vec<&FontIndexEntry> = by_path
            .get(p)
            .map(|v| {
                v.iter()
                    .copied()
                    .filter(|e| e.mtime == mtime && e.file_len == len)
                    .collect()
            })
            .unwrap_or_default();
        if reused.is_empty() {
            index_file(&path, mtime, len, limits, &mut entries);
        } else {
            entries.extend(reused.into_iter().cloned());
        }
    }
    entries.truncate(MAX_INDEX_ENTRIES);
    FontIndex { entries }
}

/// Reads and decodes a cache file; `None` if it is missing or rejected (then rescan).
pub fn load_cache(path: &Path) -> Option<FontIndex> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_INDEX_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    FontIndex::decode(&bytes).ok()
}

/// Writes the cache file (via a temporary file and rename, so readers never see half a file).
pub fn save_cache(path: &Path, index: &FontIndex) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, index.encode())?;
    std::fs::rename(&tmp, path)
}

/// Reads a font file into shared bytes for [`Font::parse`], refusing files over
/// [`FontLimits::max_file_bytes`].
pub fn read_font_file(path: &Path, limits: &FontLimits) -> std::io::Result<Arc<[u8]>> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > limits.max_file_bytes as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "font file over FontLimits::max_file_bytes",
        ));
    }
    Ok(Arc::from(std::fs::read(path)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize) -> FontIndex {
        FontIndex {
            entries: (0..n)
                .map(|i| FontIndexEntry {
                    family: format!("Family {}", i % 300),
                    weight: 100 * (1 + (i % 9) as u16),
                    italic: i % 2 == 0,
                    coverage: ScriptCoverage((i % 16) as u32),
                    path: format!("C:/Windows/Fonts/font-{i:05}.ttf"),
                    face_index: (i % 3) as u32,
                    mtime: 1_700_000_000 + i as u64,
                    file_len: 10_000 + i as u64,
                })
                .collect(),
        }
    }

    #[test]
    fn round_trip() {
        let idx = sample(50);
        let bytes = idx.encode();
        assert_eq!(FontIndex::decode(&bytes).unwrap(), idx);
    }

    #[test]
    fn rejects_bad_input_without_panicking() {
        let bytes = sample(5).encode();
        for cut in 0..bytes.len() {
            assert!(FontIndex::decode(&bytes[..cut]).is_err(), "cut {cut}");
        }
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(FontIndex::decode(&extra), Err(FontIndexError::Malformed));
        let mut huge = bytes.clone();
        huge[6..10].copy_from_slice(&(u32::MAX).to_le_bytes());
        assert_eq!(FontIndex::decode(&huge), Err(FontIndexError::Limit));
        assert_eq!(FontIndex::decode(b"nope"), Err(FontIndexError::BadHeader));
    }

    #[test]
    fn find_prefers_style_match() {
        let idx = sample(40);
        let e = idx.find("family 3", 400, false).unwrap();
        assert_eq!(e.family, "Family 3");
        assert!(!e.italic);
    }

    #[test]
    fn indexes_embedded_fonts() {
        let l = FontLimits::default();
        let th = Font::parse_static(super::super::embedded_thai_font(), 0, &l).unwrap();
        let e = FontIndex::entry_for(&th, "x.ttf", 0, 1, 2);
        assert_eq!(e.family, "Noto Sans Thai");
        assert!(e.coverage.contains(Script::Thai));
        assert!(!e.coverage.contains(Script::Latin));
        let ui = Font::parse_static(super::super::embedded_ui_font(), 0, &l).unwrap();
        let e = FontIndex::entry_for(&ui, "y.ttf", 0, 1, 2);
        assert!(e.coverage.contains(Script::Latin));
        assert!(e.coverage.contains(Script::Cyrillic));
        assert!(!e.coverage.contains(Script::Thai));
    }
}
