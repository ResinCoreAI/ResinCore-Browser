//! static-10 goldens and encoding paths (phase-1 design §9.5, §11.5, §14.3 row L).
//!
//! - `resincore dump tests/data/static-10/<name>.html` must equal `expected/<name>.txt`, and
//!   `--tree` must equal `expected/<name>.tree`.
//! - Every page sniffs to its manifest `expected_encoding` / `expected_source` given the
//!   manifest's simulated `Content-Type` and host, and still renders to its golden.
//! - The two windows-874 pages decode correctly through `<meta>`, a transport label, the
//!   locale (`--locale th`, `RESINCORE_LOCALE`) and a `.th` host.
//!
//! `th-blog-874-nometa.html` has no `<meta>` and no BOM; a local file has no `Content-Type`
//! and no host, so its golden is made with `--locale th` (without it the page falls back to
//! windows-1252, wrong on purpose, as the manifest notes). Every other page is dumped with
//! no options.
//!
//! Goldens are (re)written with `RESINCORE_BLESS=1 cargo test -p resincore-shell --test static10`
//! and must then be reviewed as `tests/data/static-10/README.md` describes.

mod common;

use common::{before_links, check_golden, code, field, manifest, run, static10, stats};
use resincore_html::{ByteInput, ParseOptions};

fn blessing() -> bool {
    std::env::var_os("RESINCORE_BLESS").is_some_and(|v| v == "1")
}

fn path_of(file: &str) -> String {
    static10(file).to_str().expect("UTF-8 path").to_owned()
}

/// Options a page is dumped with for its goldens (see the module comment).
fn page_args(file: &str) -> &'static [&'static str] {
    if file == "th-blog-874-nometa.html" {
        &["--locale", "th"]
    } else {
        &[]
    }
}

/// `resincore dump <page options> [extra] <path>`.
fn dump_page(file: &str, extra: &[&str]) -> std::process::Output {
    let path = path_of(file);
    let mut args = vec!["dump"];
    args.extend_from_slice(page_args(file));
    args.extend_from_slice(extra);
    args.push(&path);
    run(&args)
}

/// The text golden of `stem`. While blessing, the goldens are being rewritten by another
/// test, so the CLI output is used instead of the file.
fn golden_text(stem: &str) -> String {
    if blessing() {
        let o = dump_page(&format!("{stem}.html"), &[]);
        return String::from_utf8(o.stdout).expect("UTF-8 output");
    }
    std::fs::read_to_string(static10(&format!("expected/{stem}.txt")))
        .unwrap_or_else(|e| panic!("expected/{stem}.txt: {e} (bless and review the goldens)"))
}

/// Parse `bytes` through `parse_bytes` with the given sniffing inputs and render it as
/// `resincore dump` does for a local file (width 80, numbered links, no base URL).
fn render(
    bytes: &[u8],
    transport_label: Option<&str>,
    host: Option<&str>,
    locale: Option<&str>,
) -> (String, String, String) {
    let out = resincore_html::parse_bytes(
        &ByteInput {
            bytes,
            override_label: None,
            transport_label: transport_label.map(str::as_bytes),
            host,
            locale,
        },
        &ParseOptions::default(),
    );
    let mut text = Vec::new();
    resincore_dump::render_text(
        &out.document,
        &resincore_dump::TextOptions::default(),
        &mut text,
    )
    .expect("render into a Vec");
    (
        String::from_utf8(text).expect("UTF-8 output"),
        out.encoding.name().to_owned(),
        format!("{:?}", out.encoding_source),
    )
}

/// `charset` of a manifest `content_type` ("" = no header).
fn charset_of(content_type: &str) -> Option<String> {
    resincore_net::mime::parse_content_type(content_type).and_then(|c| c.charset)
}

#[test]
fn text_goldens() {
    for page in manifest() {
        let o = dump_page(&page.file, &[]);
        assert_eq!(
            code(&o),
            0,
            "{}: {}",
            page.file,
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(
            o.stderr.is_empty(),
            "{}: unexpected stderr: {}",
            page.file,
            String::from_utf8_lossy(&o.stderr)
        );
        check_golden(&format!("{}.txt", page.stem()), &o.stdout);
    }
}

#[test]
fn tree_goldens() {
    for page in manifest() {
        let o = dump_page(&page.file, &["--tree"]);
        assert_eq!(
            code(&o),
            0,
            "{}: {}",
            page.file,
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(o.stdout.starts_with(b"#document\n| "), "{}", page.file);
        check_golden(&format!("{}.tree", page.stem()), &o.stdout);
    }
}

#[test]
fn local_files_sniff_without_transport_or_host() {
    // A local file has no Content-Type and no host: only the BOM, <meta>, the UTF-8
    // heuristic and the locale can decide. With no locale the blog page falls back to
    // windows-1252 (covered in `windows_874_paths`).
    let expected = [
        ("th-news.html", "UTF-8", "MetaPrescan"),
        ("th-gov-874.html", "windows-874", "MetaPrescan"),
        ("th-wiki.html", "UTF-8", "Bom"),
        ("th-literature.html", "UTF-8", "Utf8Heuristic"),
        ("th-docs.html", "UTF-8", "MetaPrescan"),
        ("en-article.html", "UTF-8", "MetaPrescan"),
        ("en-reference.html", "UTF-8", "MetaPrescan"),
        ("en-legacy-1252.html", "windows-1252", "Fallback"),
        ("en-forms-misc.html", "UTF-8", "MetaPrescan"),
    ];
    for (file, encoding, source) in expected {
        let o = run(&["dump", "--stats", &path_of(file)]);
        assert_eq!(code(&o), 0, "{file}");
        let s = stats(&o);
        assert_eq!(field(&s, "encoding"), encoding, "{file}");
        assert_eq!(field(&s, "encoding_source"), source, "{file}");
    }
}

#[test]
fn manifest_sniffing_paths_render_the_golden() {
    for page in manifest() {
        let bytes = std::fs::read(static10(&page.file)).expect("page");
        let label = charset_of(&page.content_type);
        let (text, encoding, source) =
            render(&bytes, label.as_deref(), Some(page.host.as_str()), None);
        assert_eq!(encoding, page.expected_encoding, "{}", page.file);
        assert_eq!(source, page.expected_source, "{}", page.file);
        assert_eq!(encoding, page.encoding, "{}: bytes on disk", page.file);
        assert!(
            text == golden_text(page.stem()),
            "{}: rendering through the manifest's sniffing path differs from the golden",
            page.file
        );
    }
}

/// (name, bytes, transport label, host, locale, expected encoding, expected source).
type Case<'a> = (
    &'a str,
    &'a [u8],
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    &'a str,
    &'a str,
);

#[test]
fn windows_874_paths() {
    let blog = std::fs::read(static10("th-blog-874-nometa.html")).expect("blog page");
    let gov = std::fs::read(static10("th-gov-874.html")).expect("gov page");
    let blog_golden = golden_text("th-blog-874-nometa");
    let gov_golden = golden_text("th-gov-874");

    // Library paths (`parse_bytes` + `render_text`, exactly what `dump` runs):
    // (bytes, transport label, host, locale) → (encoding, source).
    let cases: [Case<'_>; 9] = [
        // th-gov-874: <meta http-equiv … charset=TIS-620>.
        (
            "gov meta",
            &gov,
            None,
            None,
            None,
            "windows-874",
            "MetaPrescan",
        ),
        (
            "gov header",
            &gov,
            Some("tis-620"),
            None,
            None,
            "windows-874",
            "Transport",
        ),
        // The <meta> outranks the TLD and locale defaults.
        (
            "gov .th host",
            &gov,
            None,
            Some("www.example.go.th"),
            None,
            "windows-874",
            "MetaPrescan",
        ),
        (
            "gov locale",
            &gov,
            None,
            Some("www.example.com"),
            Some("th"),
            "windows-874",
            "MetaPrescan",
        ),
        // th-blog-874-nometa: no meta, no BOM.
        (
            "blog header",
            &blog,
            Some("windows-874"),
            Some("blog.example.com"),
            None,
            "windows-874",
            "Transport",
        ),
        (
            "blog tis-620 header",
            &blog,
            Some("TIS-620"),
            None,
            None,
            "windows-874",
            "Transport",
        ),
        (
            "blog .th host",
            &blog,
            None,
            Some("example.co.th"),
            None,
            "windows-874",
            "TldDefault",
        ),
        (
            "blog locale",
            &blog,
            None,
            Some("example.com"),
            Some("th-TH"),
            "windows-874",
            "LocaleDefault",
        ),
        (
            "blog nothing",
            &blog,
            None,
            Some("example.com"),
            None,
            "windows-1252",
            "Fallback",
        ),
    ];
    for (name, bytes, label, host, locale, encoding, source) in cases {
        let (text, got_encoding, got_source) = render(bytes, label, host, locale);
        assert_eq!(got_encoding, encoding, "{name}");
        assert_eq!(got_source, source, "{name}");
        let golden = if std::ptr::eq(bytes, gov.as_slice()) {
            &gov_golden
        } else {
            &blog_golden
        };
        if encoding == "windows-874" {
            assert!(&text == golden, "{name}: differs from the golden");
        } else {
            // Decoded as windows-1252 on purpose: no Thai letters survive.
            assert!(&text != golden, "{name}");
            assert!(!text.contains('ก') && !text.contains('ร'), "{name}");
        }
    }

    // Through the binary: the locale flag and variable decide for the blog page.
    let blog_path = path_of("th-blog-874-nometa.html");
    let o = run(&["dump", "--stats", "--locale", "th", &blog_path]);
    assert_eq!(code(&o), 0);
    assert_eq!(field(&stats(&o), "encoding"), "windows-874");
    assert_eq!(field(&stats(&o), "encoding_source"), "LocaleDefault");
    assert!(
        String::from_utf8_lossy(&o.stdout) == blog_golden,
        "--locale th"
    );

    let o = common::resincore()
        .args(["dump", "--stats", &blog_path])
        .env("RESINCORE_LOCALE", "th_TH.UTF-8")
        .output()
        .expect("run");
    assert_eq!(field(&stats(&o), "encoding_source"), "LocaleDefault");
    assert!(
        String::from_utf8_lossy(&o.stdout) == blog_golden,
        "RESINCORE_LOCALE"
    );

    // `--charset` overrides everything, even the <meta> of the gov page.
    let o = run(&["dump", "--stats", "--charset", "windows-874", &blog_path]);
    assert_eq!(field(&stats(&o), "encoding_source"), "Override");
    assert!(
        String::from_utf8_lossy(&o.stdout) == blog_golden,
        "--charset"
    );

    // No locale, no host: windows-1252 (wrong on purpose, as the manifest notes).
    let o = run(&["dump", "--stats", &blog_path]);
    assert_eq!(field(&stats(&o), "encoding"), "windows-1252");
    assert!(before_links(&String::from_utf8_lossy(&o.stdout)) != before_links(&blog_golden));
}

#[test]
fn goldens_have_no_leaked_markup_or_mojibake() {
    if blessing() {
        return;
    }
    for page in manifest() {
        let text = golden_text(page.stem());
        assert!(
            !text.contains('\u{FFFD}'),
            "{}: U+FFFD in output",
            page.file
        );
        // Typical windows-874 / UTF-8 mix-ups: Latin-1 letters where Thai should be.
        if page.file.starts_with("th-") {
            for bad in ["Ã", "à¸", "¡Ò", "Ê¶"] {
                assert!(!text.contains(bad), "{}: mojibake {bad:?}", page.file);
            }
        }
        // Markup may appear only where the page shows it as text (`&lt;div …` in a code
        // sample of th-docs.html).
        let source = String::from_utf8_lossy(&std::fs::read(static10(&page.file)).expect("page"))
            .into_owned();
        for leak in ["<div", "<span", "<script", "<style", "</p>", "<!--"] {
            let escaped = format!("&lt;{}", leak[1..].trim_end_matches('>'));
            assert!(
                !text.contains(leak) || source.contains(&escaped),
                "{}: leaked {leak:?}",
                page.file
            );
        }
        assert!(!text.contains("@context"), "{}: JSON-LD leaked", page.file);
        assert!(text.ends_with('\n'), "{}", page.file);
    }
}
