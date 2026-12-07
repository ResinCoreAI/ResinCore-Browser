//! Downloads (phase-3 design §11.5): `Content-Disposition` (RFC 6266 with RFC 8187
//! `filename*`), a file name that is safe on Windows, Linux and macOS, and writing through
//! `<name>.part` with a rename at the end. On Windows the finished file gets a
//! Mark-of-the-Web (`Zone.Identifier` alternate data stream).
//!
//! The browser asks the user before a download starts; this module only decides names and
//! writes bytes it is given.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use resincore_url::Url;

/// Longest file name produced, in bytes (design §11.5).
pub const MAX_FILENAME_BYTES: usize = 200;
/// Name used when nothing better is available.
pub const FALLBACK_NAME: &str = "download";
/// Longest `Content-Disposition` value parsed.
const MAX_HEADER_LEN: usize = 8192;

/// A parsed `Content-Disposition`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentDisposition {
    /// The disposition type is `attachment` (anything but `inline` is treated as such,
    /// RFC 6266 §4.2).
    pub attachment: bool,
    /// The file name: `filename*` when present and decodable, else `filename`. Not yet
    /// sanitized.
    pub filename: Option<String>,
}

/// Parse a `Content-Disposition` value. `None` if it has no disposition type.
pub fn parse_content_disposition(value: &str) -> Option<ContentDisposition> {
    if value.len() > MAX_HEADER_LEN {
        return None;
    }
    let mut parts = split_params(value).into_iter();
    let kind = parts.next()?.trim();
    if kind.is_empty() || !kind.bytes().all(crate::http1::is_tchar) {
        return None;
    }
    let mut filename = None;
    let mut filename_ext = None;
    for p in parts {
        let Some((name, val)) = p.split_once('=') else {
            continue;
        };
        let (name, val) = (name.trim(), val.trim());
        if name.eq_ignore_ascii_case("filename*") {
            if filename_ext.is_none() {
                filename_ext = decode_ext_value(val);
            }
        } else if name.eq_ignore_ascii_case("filename") && filename.is_none() {
            filename = Some(unquote(val));
        }
    }
    Some(ContentDisposition {
        attachment: !kind.eq_ignore_ascii_case("inline"),
        filename: filename_ext.or(filename),
    })
}

/// Split on `;` outside quoted strings.
fn split_params(value: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, b) in value.bytes().enumerate() {
        if quoted {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                quoted = false;
            }
        } else if b == b'"' {
            quoted = true;
        } else if b == b';' {
            out.push(&value[start..i]);
            start = i + 1;
        }
    }
    out.push(&value[start..]);
    out
}

fn unquote(v: &str) -> String {
    let Some(inner) = v.strip_prefix('"') else {
        return v.to_owned();
    };
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// RFC 8187 `ext-value`: `charset'[language]'pct-encoded`. UTF-8 and ISO-8859-1 only.
fn decode_ext_value(v: &str) -> Option<String> {
    let mut it = v.splitn(3, '\'');
    let charset = it.next()?;
    let _language = it.next()?;
    let encoded = it.next()?;
    let mut bytes = Vec::with_capacity(encoded.len());
    let raw = encoded.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = raw.get(i + 1..i + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(bytes.iter().map(|&b| char::from(b)).collect())
    } else {
        None
    }
}

/// Windows device names, refused as a file stem in any case and with any extension.
const RESERVED: &[&str] = &[
    "con",
    "prn",
    "aux",
    "nul",
    "conin$",
    "conout$",
    "clock$",
    "com0",
    "com1",
    "com2",
    "com3",
    "com4",
    "com5",
    "com6",
    "com7",
    "com8",
    "com9",
    "com\u{b9}",
    "com\u{b2}",
    "com\u{b3}",
    "lpt0",
    "lpt1",
    "lpt2",
    "lpt3",
    "lpt4",
    "lpt5",
    "lpt6",
    "lpt7",
    "lpt8",
    "lpt9",
    "lpt\u{b9}",
    "lpt\u{b2}",
    "lpt\u{b3}",
];

/// Characters replaced by `_`: path separators, characters Windows forbids, controls, and
/// bidirectional controls that can disguise an extension.
fn is_unsafe_char(c: char) -> bool {
    matches!(c, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
        || c.is_control()
        || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        || matches!(c, '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}')
}

/// Make `name` safe as a file name on Windows, Linux and macOS: no path separators or
/// forbidden characters, no leading dots (hidden files) and no trailing dots or spaces, no
/// Windows device names, at most [`MAX_FILENAME_BYTES`] bytes (the extension is kept), never
/// empty.
pub fn sanitize_filename(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if is_unsafe_char(c) { '_' } else { c })
        .collect();
    // Leading and trailing whitespace and dots.
    let trimmed = s
        .trim_matches(|c: char| c.is_whitespace() || c == '.')
        .to_owned();
    s = trimmed;
    if s.is_empty() || s.chars().all(|c| c == '_') {
        return FALLBACK_NAME.to_owned();
    }
    let stem = s.split('.').next().unwrap_or("").trim_end().to_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        s.insert(0, '_');
    }
    truncate_keeping_extension(&s, MAX_FILENAME_BYTES)
}

fn truncate_keeping_extension(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let ext = match s.rfind('.') {
        Some(i) if i > 0 && s.len() - i <= 16 => &s[i..],
        _ => "",
    };
    let mut end = max - ext.len();
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let head = s[..end].trim_end_matches(|c: char| c.is_whitespace() || c == '.');
    let out = format!("{head}{ext}");
    if out.is_empty() {
        FALLBACK_NAME.to_owned()
    } else {
        out
    }
}

/// Percent-decode a URL path segment as UTF-8 (lossy).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = b
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The extension to add for a MIME type when the name has none.
fn extension_for(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "text/html" => "html",
        "text/plain" => "txt",
        "text/css" => "css",
        "application/pdf" => "pdf",
        "application/json" => "json",
        "application/zip" => "zip",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return None,
    })
}

/// The sanitized file name for a download: the `Content-Disposition` name, else the last
/// URL path segment, else the host, else [`FALLBACK_NAME`]; an extension from `mime` is
/// added when the name has none.
pub fn suggested_filename(
    content_disposition: Option<&str>,
    url: &Url,
    mime: Option<&str>,
) -> String {
    let from_header = content_disposition
        .and_then(parse_content_disposition)
        .and_then(|cd| cd.filename)
        .filter(|f| !f.trim().is_empty());
    let from_url = || {
        url.path()
            .rsplit('/')
            .next()
            .map(percent_decode)
            .filter(|s| !s.trim().is_empty())
    };
    let named = from_header.or_else(from_url);
    // A host name's dots are not an extension.
    let from_host = named.is_none();
    let raw = named
        .or_else(|| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| FALLBACK_NAME.to_owned());
    // Only the last component of a name that carries a path.
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(&raw).to_owned();
    let mut name = sanitize_filename(&base);
    if from_host || !name.contains('.') {
        if let Some(ext) = mime.and_then(extension_for) {
            name = truncate_keeping_extension(&format!("{name}.{ext}"), MAX_FILENAME_BYTES);
        }
    }
    name
}

/// Extensions that run code when opened; the browser warns before opening them.
const EXECUTABLE: &[&str] = &[
    "exe", "msi", "msix", "appx", "bat", "cmd", "com", "scr", "pif", "cpl", "ps1", "psm1", "vbs",
    "vbe", "js", "jse", "wsf", "wsh", "hta", "lnk", "reg", "jar", "dll", "sys", "app", "dmg",
    "pkg", "command", "sh", "run", "bin", "appimage", "deb", "rpm", "py", "pl",
];

/// Whether opening `name` may run code.
pub fn is_executable(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        EXECUTABLE
            .iter()
            .any(|e| e.eq_ignore_ascii_case(ext.trim()))
    })
}

/// A path in `dir` for `name` that does not exist yet: `name`, else `name (1).ext`, … up to
/// 999.
pub fn unique_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let first = dir.join(name);
    if !first.exists() && !part_path(&first).exists() {
        return Some(first);
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..1000)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists() && !part_path(p).exists())
}

/// `<path>.part`.
pub fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// A download being written: bytes go to `<final>.part`, renamed on [`finish`](Self::finish).
#[derive(Debug)]
pub struct DownloadFile {
    final_path: PathBuf,
    part: PathBuf,
    file: Option<File>,
    written: u64,
}

impl DownloadFile {
    /// Create `<dir>/<name>.part` for a new download (`name` must come from
    /// [`suggested_filename`] or [`sanitize_filename`]; it is sanitized again).
    pub fn create(dir: &Path, name: &str) -> io::Result<DownloadFile> {
        let name = sanitize_filename(name);
        let final_path = unique_path(dir, &name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::AlreadyExists, "no free file name"))?;
        let part = part_path(&final_path);
        let file = File::options().write(true).create_new(true).open(&part)?;
        Ok(DownloadFile {
            final_path,
            part,
            file: Some(file),
            written: 0,
        })
    }

    /// Where the finished file will be.
    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    /// Bytes written so far.
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Append bytes.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let f = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("download already finished"))?;
        f.write_all(bytes)?;
        self.written += bytes.len() as u64;
        Ok(())
    }

    /// Flush, rename `.part` to the final name and (Windows) mark it as downloaded from
    /// `source`. Returns the final path.
    pub fn finish(mut self, source: &Url) -> io::Result<PathBuf> {
        if let Some(f) = self.file.take() {
            f.sync_all()?;
        }
        std::fs::rename(&self.part, &self.final_path)?;
        mark_of_the_web(&self.final_path, source);
        Ok(self.final_path.clone())
    }

    /// Stop and delete the partial file.
    pub fn cancel(mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.part);
    }
}

/// The `Zone.Identifier` contents for a file from `source` (zone 3 = Internet). User name
/// and password are never written.
pub fn zone_identifier(source: &Url) -> String {
    let host_url = match (source.scheme(), source.host_str()) {
        ("http" | "https", Some(host)) => {
            let port = source.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!(
                "{}://{host}{port}{}",
                source.scheme(),
                source.path_and_query()
            )
        }
        _ => String::new(),
    };
    let host_url = host_url.replace(['\r', '\n'], "");
    format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={host_url}\r\n")
}

#[cfg(windows)]
fn mark_of_the_web(path: &Path, source: &Url) {
    let mut ads = path.as_os_str().to_owned();
    ads.push(":Zone.Identifier");
    // Best effort: FAT volumes have no alternate data streams.
    let _ = std::fs::write(PathBuf::from(ads), zone_identifier(source));
}

#[cfg(not(windows))]
fn mark_of_the_web(_path: &Path, _source: &Url) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_disposition_forms() {
        let cd = |v: &str| parse_content_disposition(v);
        assert_eq!(
            cd("attachment; filename=\"a b.txt\""),
            Some(ContentDisposition {
                attachment: true,
                filename: Some("a b.txt".into())
            })
        );
        assert_eq!(cd("INLINE").map(|c| c.attachment), Some(false));
        assert_eq!(
            cd("attachment; filename=plain.txt")
                .unwrap()
                .filename
                .as_deref(),
            Some("plain.txt")
        );
        // RFC 6266 §5 example: filename* wins over filename.
        assert_eq!(
            cd("attachment; filename=\"EURO rates\"; filename*=utf-8''%e2%82%ac%20rates")
                .unwrap()
                .filename
                .as_deref(),
            Some("\u{20ac} rates")
        );
        assert_eq!(
            cd("attachment; filename*=iso-8859-1'en'%A3%20rates")
                .unwrap()
                .filename
                .as_deref(),
            Some("\u{a3} rates")
        );
        // Undecodable filename* falls back to filename.
        assert_eq!(
            cd("attachment; filename*=koi8-r''%C1; filename=x.bin")
                .unwrap()
                .filename
                .as_deref(),
            Some("x.bin")
        );
        assert_eq!(
            cd("attachment; filename=\"semi;colon.txt\"")
                .unwrap()
                .filename
                .as_deref(),
            Some("semi;colon.txt")
        );
        assert_eq!(cd(""), None);
        assert_eq!(cd("; filename=a"), None);
    }
}
