//! Opaque Response Blocking, basic version (phase-3 design §11.5).
//!
//! Enforced in the network service, never in the renderer. Applies to subresources a page
//! cannot read directly (`Image`, `Font`, `Stylesheet`); documents and downloads pass. The
//! order follows the ORB proposal (whatwg/fetch#1442) without its JavaScript step, since
//! phase 3 has no scripts:
//!
//! 1. Safelisted MIME types (images, audio/video, fonts, CSS, JavaScript, …) pass.
//! 2. Types never sniffed (PDF, ZIP, office documents, `text/csv`, …) are blocked.
//! 3. A `206` that does not sniff as media is blocked.
//! 4. `nosniff` with HTML, JSON, XML (or `text/plain` for images and fonts) is blocked.
//! 5. A body that sniffs as an image, audio or video passes.
//! 6. HTML, JSON, XML and `text/plain` responses that did not sniff as media are blocked,
//!    as are bodies that look like HTML, XML or JSON whatever their declared type.
//! 7. Anything else passes (the image or font decoder rejects it on its own).
//!
//! A blocked response reaches the renderer with an empty body (`orb_blocked = true`).

use resincore_ipc::net::Destination;

use crate::Headers;
use crate::mime::parse_content_type;

/// Bytes of the body looked at when sniffing.
pub const SNIFF_LEN: usize = 1445;

/// The decision for one response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrbDecision {
    /// Deliver the body.
    Allow,
    /// Deliver an empty body instead.
    Block,
}

/// Whether ORB applies to requests for `destination`.
pub fn applies_to(destination: Destination) -> bool {
    matches!(
        destination,
        Destination::Image | Destination::Font | Destination::Stylesheet | Destination::Script
    )
}

fn is_javascript_mime(m: &str) -> bool {
    matches!(
        m,
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

fn is_safelisted(m: &str) -> bool {
    m.starts_with("image/")
        || m.starts_with("audio/")
        || m.starts_with("video/")
        || m.starts_with("font/")
        || m.starts_with("application/font-")
        || m.starts_with("application/x-font-")
        || is_javascript_mime(m)
        || matches!(
            m,
            "text/css"
                | "text/vtt"
                | "application/dash+xml"
                | "application/vnd.apple.mpegurl"
                | "audio/mpegurl"
                | "application/vnd.ms-fontobject"
        )
}

fn is_never_sniffed(m: &str) -> bool {
    m.starts_with("application/vnd.openxmlformats-officedocument.")
        || matches!(
            m,
            "application/gzip"
                | "application/msexcel"
                | "application/mspowerpoint"
                | "application/msword"
                | "application/msword-template"
                | "application/pdf"
                | "application/vnd.ces-quickpoint"
                | "application/vnd.ces-quicksheet"
                | "application/vnd.ces-quickword"
                | "application/vnd.ms-excel"
                | "application/vnd.ms-excel.sheet.macroenabled.12"
                | "application/vnd.ms-powerpoint"
                | "application/vnd.ms-powerpoint.presentation.macroenabled.12"
                | "application/vnd.ms-word"
                | "application/vnd.ms-word.document.12"
                | "application/vnd.ms-word.document.macroenabled.12"
                | "application/vnd.msword"
                | "application/vnd.presentation-openxml"
                | "application/vnd.presentation-openxmlm"
                | "application/vnd.spreadsheet-openxml"
                | "application/vnd.wordprocessing-openxml"
                | "application/x-gzip"
                | "application/x-protobuf"
                | "application/x-protobuffer"
                | "application/zip"
                | "multipart/byteranges"
                | "multipart/signed"
                | "text/event-stream"
                | "text/csv"
        )
}

fn is_html_json_xml(m: &str) -> bool {
    m == "text/html"
        || m == "text/json"
        || m == "application/json"
        || m.ends_with("+json")
        || m == "text/xml"
        || m == "application/xml"
        || (m.ends_with("+xml") && m != "image/svg+xml")
}

/// Whether `body` starts with an image, audio or video signature (MIME Sniffing §6.1–§6.2).
pub fn sniffs_as_media(body: &[u8]) -> bool {
    let starts = |sig: &[u8]| body.starts_with(sig);
    starts(b"\x89PNG\r\n\x1a\n")
        || starts(&[0xFF, 0xD8, 0xFF])
        || starts(b"GIF87a")
        || starts(b"GIF89a")
        || starts(b"BM")
        || starts(&[0, 0, 1, 0])
        || starts(&[0, 0, 2, 0])
        || (body.len() >= 14 && body.starts_with(b"RIFF") && &body[8..14] == b"WEBPVP")
        || (body.len() >= 12 && body.starts_with(b"RIFF") && &body[8..12] == b"WAVE")
        || (body.len() >= 12 && &body[4..8] == b"ftyp")
        || starts(&[0x1A, 0x45, 0xDF, 0xA3])
        || starts(b"OggS\0")
        || starts(b"ID3")
        || starts(b"fLaC")
}

fn skip_whitespace(body: &[u8]) -> &[u8] {
    let body = body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(body);
    let n = body
        .iter()
        .take_while(|b| matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' '))
        .count();
    &body[n..]
}

/// Whether `body` looks like HTML, XML or JSON (MIME Sniffing §7.1 HTML patterns, the XML
/// declaration, a JSON object or the `)]}'` XSSI prefix).
pub fn sniffs_as_html_xml_json(body: &[u8]) -> bool {
    let b = skip_whitespace(body);
    const TAGS: &[&[u8]] = &[
        b"<!doctype html",
        b"<html",
        b"<head",
        b"<script",
        b"<iframe",
        b"<h1",
        b"<div",
        b"<font",
        b"<table",
        b"<a",
        b"<style",
        b"<title",
        b"<b",
        b"<body",
        b"<br",
        b"<p",
        b"<!--",
    ];
    for tag in TAGS {
        if b.len() > tag.len()
            && b[..tag.len()].eq_ignore_ascii_case(tag)
            && (*tag == b"<!--" || matches!(b[tag.len()], b' ' | b'>'))
        {
            return true;
        }
    }
    if b.starts_with(b"<?xml") || b.starts_with(b")]}'") {
        return true;
    }
    if let Some(rest) = b.strip_prefix(b"{") {
        return skip_whitespace(rest).first() == Some(&b'"');
    }
    false
}

/// Decide whether a response to a request for `destination` may reach the renderer.
/// `body` is the start of the body (at least [`SNIFF_LEN`] bytes when available).
pub fn check(destination: Destination, status: u16, headers: &Headers, body: &[u8]) -> OrbDecision {
    if !applies_to(destination) {
        return OrbDecision::Allow;
    }
    let body = body.get(..SNIFF_LEN).unwrap_or(body);
    let mime = headers
        .get("content-type")
        .and_then(parse_content_type)
        .map(|c| c.essence)
        .unwrap_or_default();
    let nosniff = headers.get("x-content-type-options").is_some_and(|v| {
        v.split(',')
            .next()
            .is_some_and(|f| f.trim().eq_ignore_ascii_case("nosniff"))
    });
    if destination == Destination::Script {
        // Fetch "should response to request be blocked due to its MIME type?" and the
        // `nosniff` check for scripts: media and CSV are never scripts, and with `nosniff`
        // only a JavaScript MIME type is.
        let media = ["image/", "audio/", "video/"]
            .iter()
            .any(|p| mime.starts_with(p))
            || mime == "text/csv";
        if media || (nosniff && !is_javascript_mime(&mime)) {
            return OrbDecision::Block;
        }
    }
    let text_plain_blocks = matches!(destination, Destination::Image | Destination::Font);
    let blocklisted = is_html_json_xml(&mime) || (text_plain_blocks && mime == "text/plain");

    if is_safelisted(&mime) {
        return OrbDecision::Allow;
    }
    if is_never_sniffed(&mime) {
        return OrbDecision::Block;
    }
    let media = sniffs_as_media(body);
    if status == 206 && !media {
        return OrbDecision::Block;
    }
    if nosniff && blocklisted {
        return OrbDecision::Block;
    }
    if media {
        return OrbDecision::Allow;
    }
    if blocklisted || sniffs_as_html_xml_json(body) {
        return OrbDecision::Block;
    }
    OrbDecision::Allow
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ct(v: &str) -> Headers {
        let mut h = Headers::new();
        h.push("Content-Type", v).unwrap();
        h
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn html_requested_as_image_is_blocked() {
        let html = b"<!DOCTYPE html><html><body>secret</body></html>";
        assert_eq!(
            check(Destination::Image, 200, &ct("text/html"), html),
            OrbDecision::Block
        );
        // Mislabelled as an image type: the safelist trusts the type (the decoder fails).
        assert_eq!(
            check(Destination::Image, 200, &ct("image/png"), html),
            OrbDecision::Allow
        );
        // Unlabelled HTML is sniffed and blocked.
        assert_eq!(
            check(Destination::Image, 200, &Headers::new(), html),
            OrbDecision::Block
        );
        assert_eq!(
            check(
                Destination::Image,
                200,
                &ct("application/octet-stream"),
                b"  <html>x"
            ),
            OrbDecision::Block
        );
        // JSON, XML and text/plain too.
        assert_eq!(
            check(
                Destination::Image,
                200,
                &ct("application/json"),
                b"{\"a\":1}"
            ),
            OrbDecision::Block
        );
        assert_eq!(
            check(Destination::Image, 200, &ct("text/plain"), b"hello"),
            OrbDecision::Block
        );
        assert_eq!(
            check(
                Destination::Font,
                200,
                &ct("application/xml"),
                b"<?xml version"
            ),
            OrbDecision::Block
        );
    }

    #[test]
    fn scripts() {
        let js = b"self.x = 1;";
        for t in [
            "text/javascript",
            "application/javascript",
            "text/ecmascript",
        ] {
            assert_eq!(
                check(Destination::Script, 200, &ct(t), js),
                OrbDecision::Allow
            );
        }
        // Media and CSV are never scripts.
        for t in ["image/png", "video/mp4", "text/csv"] {
            assert_eq!(
                check(Destination::Script, 200, &ct(t), js),
                OrbDecision::Block
            );
        }
        // Cross-site HTML or JSON is not readable as a script.
        assert_eq!(
            check(
                Destination::Script,
                200,
                &ct("text/html"),
                b"<!doctype html><p>secret"
            ),
            OrbDecision::Block
        );
        // With nosniff only a JavaScript type runs.
        let mut h = ct("text/plain");
        h.push("X-Content-Type-Options", "nosniff").unwrap();
        assert_eq!(check(Destination::Script, 200, &h, js), OrbDecision::Block);
        let mut h = ct("text/javascript; charset=utf-8");
        h.push("X-Content-Type-Options", "nosniff").unwrap();
        assert_eq!(check(Destination::Script, 200, &h, js), OrbDecision::Allow);
    }

    #[test]
    fn real_images_pass() {
        assert_eq!(
            check(Destination::Image, 200, &ct("image/png"), PNG),
            OrbDecision::Allow
        );
        // Wrong label, but the body is an image.
        assert_eq!(
            check(Destination::Image, 200, &ct("text/html"), PNG),
            OrbDecision::Allow
        );
        assert_eq!(
            check(Destination::Image, 200, &ct("text/plain"), PNG),
            OrbDecision::Allow
        );
        // nosniff makes the label win.
        let mut h = ct("text/html");
        h.push("X-Content-Type-Options", "nosniff").unwrap();
        assert_eq!(check(Destination::Image, 200, &h, PNG), OrbDecision::Block);
        assert_eq!(
            check(
                Destination::Image,
                200,
                &ct("application/octet-stream"),
                b"\0\x01junk"
            ),
            OrbDecision::Allow
        );
    }

    #[test]
    fn never_sniffed_partial_and_other_destinations() {
        assert_eq!(
            check(Destination::Image, 200, &ct("application/pdf"), PNG),
            OrbDecision::Block
        );
        assert_eq!(
            check(Destination::Image, 206, &Headers::new(), b"abc"),
            OrbDecision::Block
        );
        assert_eq!(
            check(Destination::Stylesheet, 200, &ct("text/css"), b"a{}"),
            OrbDecision::Allow
        );
        assert_eq!(
            check(Destination::Stylesheet, 200, &ct("text/plain"), b"a{}"),
            OrbDecision::Allow
        );
        assert_eq!(
            check(Destination::Stylesheet, 200, &ct("text/html"), b"<html>"),
            OrbDecision::Block
        );
        assert_eq!(
            check(Destination::Document, 200, &ct("text/html"), b"<html>"),
            OrbDecision::Allow
        );
        assert_eq!(
            check(Destination::Download, 200, &ct("application/zip"), b"PK"),
            OrbDecision::Allow
        );
    }
}
