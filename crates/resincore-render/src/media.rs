//! Documents that are not HTML: a navigation to an image is shown as a synthesized document
//! that centres the image in the tab, the way other browsers do.
//!
//! The synthesized document is ordinary HTML: one `<img>` whose source is the document's own
//! URL. The host hands the body it already received to the page
//! ([`crate::Page::provide_image`]), so the image is decoded once and never fetched again;
//! the usual image limits apply (`resincore_image::Limits`, the page decode budget).
//!
//! An SVG document (`image/svg+xml`) is shown the same way, as a static image drawn by
//! `resincore_svg` (no script, no external references), on white like SVG documents in other
//! browsers.

use resincore_image::{Format, probe};
use resincore_url::Url;

/// MIME types shown as an image document (the formats `resincore_image` and `resincore_svg`
/// decode).
const IMAGE_TYPES: [&str; 6] = [
    "image/svg+xml",
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/apng",
];

/// Whether a document of type `mime` is shown as an image document.
pub fn is_image_document(mime: &str) -> bool {
    IMAGE_TYPES.iter().any(|t| mime.eq_ignore_ascii_case(t))
}

/// Longest file name put in a title.
const MAX_NAME: usize = 200;

/// The HTML of the image document for `bytes` fetched from `url`. The title names the file,
/// format and size when the headers can be read ("cat.png (PNG image, 640 × 480 pixels)").
pub fn image_document(bytes: &[u8], url: Option<&Url>) -> String {
    let name = url.map(file_name).unwrap_or_default();
    let svg = resincore_svg::sniff(bytes)
        .then(|| resincore_svg::Svg::parse(bytes, &resincore_svg::Limits::default()).ok())
        .flatten();
    let title = match (&svg, probe(bytes)) {
        (Some(svg), _) => match svg.title() {
            Some(t) => t.to_owned(),
            None => {
                let (w, h) = svg.size();
                format!(
                    "{name} (SVG image, {} \u{d7} {} pixels)",
                    w.round(),
                    h.round()
                )
            }
        },
        (None, Ok(info)) => format!(
            "{name} ({} image, {} \u{d7} {} pixels)",
            format_name(info.format),
            info.width,
            info.height
        ),
        (None, Err(_)) => name.clone(),
    };
    let background = if svg.is_some() { "#fff" } else { "#222" };
    let src = url.map(|u| u.as_str()).unwrap_or("");
    format!(
        "<!DOCTYPE html><html><head><title>{}</title><style>\
         html{{background:{}}}\
         body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center}}\
         img{{display:block;max-width:100vw;max-height:100vh}}\
         </style></head><body><img src=\"{}\" alt=\"{}\"></body></html>",
        escape(title.trim()),
        background,
        escape(src),
        escape(&name)
    )
}

fn format_name(f: Format) -> &'static str {
    match f {
        Format::Png => "PNG",
        Format::Jpeg => "JPEG",
        Format::WebP => "WebP",
        Format::Gif => "GIF",
    }
}

/// The last path segment of `url`, percent-decoded where that gives UTF-8, at most
/// [`MAX_NAME`] bytes; the host for a URL without one.
pub(crate) fn file_name(url: &Url) -> String {
    let path = url.path();
    let seg = path.rsplit('/').next().unwrap_or("");
    let name = if seg.is_empty() {
        url.host_str().unwrap_or("").to_owned()
    } else {
        percent_decode(seg)
    };
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

/// Text made safe for HTML text and double-quoted attribute values.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_types() {
        assert!(is_image_document("image/png"));
        assert!(is_image_document("IMAGE/JPEG"));
        assert!(is_image_document("image/webp"));
        assert!(is_image_document("image/svg+xml"));
        assert!(!is_image_document("image/x-icon"));
        assert!(!is_image_document("text/html"));
    }

    #[test]
    fn svg_titles() {
        let u = Url::parse("https://example.com/logo.svg").unwrap();
        let html = image_document(b"<svg width='20' height='10.4'/>", Some(&u));
        assert!(
            html.contains("<title>logo.svg (SVG image, 20 \u{d7} 10 pixels)</title>"),
            "{html}"
        );
        assert!(html.contains("background:#fff"));
        let html = image_document(b"<svg><title>A &amp; B</title></svg>", Some(&u));
        assert!(html.contains("<title>A &amp; B</title>"), "{html}");
    }

    #[test]
    fn names_and_escapes() {
        let u = Url::parse("https://example.com/a/my%20cat%22%3C.gif?x=1#f").unwrap();
        let html = image_document(b"not an image", Some(&u));
        assert!(
            html.contains("<title>my cat&quot;&lt;.gif</title>"),
            "{html}"
        );
        assert!(html.contains("src=\"https://example.com/a/my%20cat%22%3C.gif?x=1#f\""));
        let root = Url::parse("https://example.com/").unwrap();
        assert!(image_document(b"", Some(&root)).contains("<title>example.com</title>"));
        assert!(image_document(b"", None).contains("<title></title>"));
    }

    #[test]
    fn bad_percent_escapes_are_kept() {
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("%zz%41"), "%zzA");
        assert_eq!(percent_decode("%ff"), "%ff");
    }
}
