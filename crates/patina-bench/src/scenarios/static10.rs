//! The static-10 pages with the encoding `MANIFEST.toml` declares for each.

use patina_encoding::Encoding;

use crate::harness::Data;

/// One static-10 page.
pub struct Page {
    /// File name, e.g. `th-news.html`.
    pub file: String,
    /// Encoding of the bytes on disk (the manifest's `encoding` field).
    pub encoding: &'static Encoding,
    /// Bytes on disk.
    pub bytes: Vec<u8>,
}

impl Page {
    /// File name without `.html`, used in metric keys.
    pub fn stem(&self) -> &str {
        self.file.strip_suffix(".html").unwrap_or(&self.file)
    }

    /// The page decoded to UTF-8 (a leading BOM of its own encoding removed).
    pub fn decode(&self) -> Result<String, String> {
        let mut decoder = self.encoding.new_decoder_with_bom_removal();
        let mut out = String::with_capacity(decoder.max_utf8_len(self.bytes.len()));
        if decoder.decode_to_string(&self.bytes, &mut out, true) {
            return Err(format!(
                "{} has bytes that are malformed in {}",
                self.file,
                self.encoding.name()
            ));
        }
        Ok(out)
    }
}

/// All pages listed in `tests/data/static-10/MANIFEST.toml`, in manifest order.
pub fn pages(data: &Data) -> Result<Vec<Page>, String> {
    let manifest = data.read("tests/data/static-10/MANIFEST.toml")?;
    let manifest = String::from_utf8(manifest).map_err(|_| "MANIFEST.toml is not UTF-8")?;
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut file: Option<String> = None;
    let mut encoding: Option<String> = None;
    let mut flush = |file: &mut Option<String>, encoding: &mut Option<String>| {
        if let (Some(f), Some(e)) = (file.take(), encoding.take()) {
            entries.push((f, e));
        }
    };
    for line in manifest.lines().map(str::trim) {
        if line == "[[page]]" {
            flush(&mut file, &mut encoding);
        } else if let Some(v) = string_value(line, "file") {
            file = Some(v.to_owned());
        } else if let Some(v) = string_value(line, "encoding") {
            encoding = Some(v.to_owned());
        }
    }
    flush(&mut file, &mut encoding);
    if entries.is_empty() {
        return Err("MANIFEST.toml lists no pages".into());
    }
    let mut pages = Vec::with_capacity(entries.len());
    for (file, label) in entries {
        let encoding = Encoding::for_label(label.as_bytes())
            .ok_or_else(|| format!("{file}: unknown encoding {label:?}"))?;
        let bytes = data.read(&format!("tests/data/static-10/{file}"))?;
        pages.push(Page {
            file,
            encoding,
            bytes,
        });
    }
    Ok(pages)
}

/// `key = "value"` → `value`.
fn string_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    rest.strip_prefix('"')?.strip_suffix('"')
}

#[cfg(test)]
mod tests {
    use super::string_value;

    #[test]
    fn manifest_lines() {
        assert_eq!(string_value("file = \"a.html\"", "file"), Some("a.html"));
        assert_eq!(
            string_value("encoding=\"UTF-8\"", "encoding"),
            Some("UTF-8")
        );
        assert_eq!(string_value("expected_encoding = \"x\"", "encoding"), None);
        assert_eq!(string_value("file = 3", "file"), None);
    }
}
