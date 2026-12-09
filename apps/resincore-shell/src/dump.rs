//! `resincore dump`: fetch or read a page, sniff and decode it, build the DOM and print it as
//! text or as an html5lib-format tree (phase-1 design §9.4).
//!
//! ```text
//! resincore dump <url|path> [--tree] [--width <n>] [--no-links] [--charset <label>]
//!                           [--locale <tag>] [-o <file>] [--stats] [--force-html]
//!                           [--color-scheme light|dark]
//! ```
//!
//! The pipeline is fetch (`resincore-net`) or read (local path, at most 64 MiB) → content type →
//! `resincore_html::parse_bytes` (scripting off) → `resincore_dump::render_text` or
//! `resincore_dump::write_tree`. `text/plain` responses are decoded and printed as they are.
//!
//! Exit codes follow the phase-0 table plus 8 for an unsupported content type: 0 success
//! (also for HTTP status ≥ 400, with a warning), 1 general error, 2 bad arguments, 3 bad URL
//! or unsupported scheme, 4 DNS or connect failure, 5 TLS failure, 6 malformed or incomplete
//! response, 7 a limit was exceeded (size, redirects, timeout), 8 unsupported content type.

use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::time::Instant;

use resincore_encoding::{Encoding, Source, WINDOWS_1252};
use resincore_html::{ByteInput, ParseOptions};
use resincore_net::mime::parse_content_type;

/// Largest local file `dump` reads (the same as `resincore_net::Limits::max_body_bytes`).
const MAX_FILE_BYTES: u64 = 64 << 20;

/// Output buffer size.
const OUT_BUFFER: usize = 64 << 10;

/// Usage text of `dump` (the same lines are in the top-level usage of `main.rs`).
pub const USAGE: &str = "\
  resincore dump <url|path> [--tree] [--width <n>] [--no-links] [--charset <label>]
                 [--locale <tag>] [-o|--output <file>] [--stats] [--force-html]
                 [--color-scheme light|dark]
      print a page as text (or as a DOM tree with --tree); a path is read from disk;
      --color-scheme: the prefers-color-scheme the page is read with (default light;
      the text and tree come from the DOM, which styles do not change)
";

/// A failed `dump`: the process exit code and a one-line message.
#[derive(Debug)]
pub struct Failure {
    /// Process exit code (§9.4 and the phase-0 table).
    pub code: u8,
    /// Message, printed after `resincore: `.
    pub message: String,
}

impl Failure {
    pub(crate) fn new(code: u8, message: impl Into<String>) -> Self {
        Failure {
            code,
            message: message.into(),
        }
    }
}

/// Exit code: general or internal error.
pub const EXIT_GENERAL: u8 = 1;
/// Exit code: bad arguments.
pub const EXIT_USAGE: u8 = 2;
/// Exit code: invalid URL or unsupported scheme.
pub const EXIT_URL: u8 = 3;
/// Exit code: name resolution or connection failure.
pub const EXIT_CONNECT: u8 = 4;
/// Exit code: TLS or certificate failure.
pub const EXIT_TLS: u8 = 5;
/// Exit code: malformed or incomplete response.
pub const EXIT_RESPONSE: u8 = 6;
/// Exit code: a limit was exceeded (size, redirects, timeout).
pub const EXIT_LIMIT: u8 = 7;
/// Exit code: unsupported content type.
pub const EXIT_CONTENT_TYPE: u8 = 8;

/// Parsed command line of `dump`.
#[derive(Debug, Default)]
struct Args {
    target: String,
    tree: bool,
    width: u16,
    no_links: bool,
    charset: Option<String>,
    locale: Option<String>,
    output: Option<String>,
    stats: bool,
    force_html: bool,
}

fn parse_args(args: &[String]) -> Result<Args, Failure> {
    let usage = |m: String| Failure::new(EXIT_USAGE, format!("{m}\n\nusage:\n{USAGE}"));
    let mut a = Args {
        width: 80,
        ..Args::default()
    };
    let mut target: Option<String> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{name} needs a value")))
        };
        match arg.as_str() {
            "--tree" => a.tree = true,
            "--no-links" => a.no_links = true,
            "--stats" => a.stats = true,
            "--force-html" => a.force_html = true,
            "--width" => {
                let v = value("--width")?;
                a.width = v
                    .parse()
                    .map_err(|_| usage(format!("--width needs a number 0-65535, not '{v}'")))?;
            }
            "--charset" => {
                let v = value("--charset")?;
                if Encoding::for_label(v.as_bytes()).is_none() {
                    return Err(usage(format!("unknown encoding label '{v}'")));
                }
                a.charset = Some(v);
            }
            "--locale" => a.locale = Some(value("--locale")?),
            "--color-scheme" => {
                // Accepted like `render`'s, so one command line serves both; the text and
                // the tree come from the DOM, which no style (and no media query) changes.
                let v = value("--color-scheme")?;
                if !v.eq_ignore_ascii_case("light") && !v.eq_ignore_ascii_case("dark") {
                    return Err(usage(format!(
                        "--color-scheme needs light or dark, not '{v}'"
                    )));
                }
            }
            "-o" | "--output" => a.output = Some(value(arg)?),
            "-" => {
                return Err(usage("reading from standard input is not supported".into()));
            }
            flag if flag.starts_with('-') => return Err(usage(format!("unknown option '{flag}'"))),
            positional => {
                if target.is_some() {
                    return Err(usage(format!("unexpected argument '{positional}'")));
                }
                target = Some(positional.to_owned());
            }
        }
    }
    a.target = target.ok_or_else(|| usage("dump needs a URL or a path".into()))?;
    Ok(a)
}

/// What the input is, as far as the parser is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Html,
    Plain,
}

/// The document bytes and what is known about them.
pub(crate) struct Loaded {
    pub(crate) bytes: Vec<u8>,
    pub(crate) kind: Kind,
    /// `charset` of `Content-Type`.
    pub(crate) transport_label: Option<String>,
    /// Final URL (after redirects) for network input.
    pub(crate) url: Option<resincore_url::Url>,
}

/// Run `resincore dump` with the arguments after `dump`.
pub fn run(args: &[String]) -> Result<(), Failure> {
    let args = parse_args(args)?;
    let started = Instant::now();
    let loaded = load(&args.target, args.force_html)?;
    let fetch_us = started.elapsed().as_micros();

    let locale = locale(args.locale.as_deref());
    let host = loaded
        .url
        .as_ref()
        .and_then(|u| u.host_str())
        .map(str::to_owned);
    let mut stats = Stats {
        bytes_in: loaded.bytes.len() as u64,
        fetch_us,
        ..Stats::default()
    };

    let mut sink = open_output(args.output.as_deref())?;
    let result = match loaded.kind {
        Kind::Plain => {
            let t = Instant::now();
            let (encoding, source) = plain_encoding(
                &loaded.bytes,
                args.charset.as_deref(),
                loaded.transport_label.as_deref(),
                host.as_deref(),
                locale.as_deref(),
            );
            let used = if encoding.has_decoder() {
                encoding
            } else {
                warn(&format!(
                    "no decoder for {} in this version; decoded as windows-1252",
                    encoding.name()
                ));
                &WINDOWS_1252
            };
            let (text, _) = used.decode(&loaded.bytes);
            stats.encoding = used.name();
            stats.encoding_source = source;
            stats.text_bytes = text.len() as u64;
            stats.parse_us = t.elapsed().as_micros();
            let t = Instant::now();
            let r = sink.write_all(text.as_bytes()).and_then(|()| {
                if text.is_empty() || text.ends_with('\n') {
                    Ok(())
                } else {
                    sink.write_all(b"\n")
                }
            });
            stats.render_us = t.elapsed().as_micros();
            r
        }
        Kind::Html => {
            let t = Instant::now();
            let options = ParseOptions::default();
            let parsed = resincore_html::parse_bytes(
                &ByteInput {
                    bytes: &loaded.bytes,
                    override_label: args.charset.as_deref().map(str::as_bytes),
                    transport_label: loaded.transport_label.as_deref().map(str::as_bytes),
                    host: host.as_deref(),
                    locale: locale.as_deref(),
                },
                &options,
            );
            stats.parse_us = t.elapsed().as_micros();
            // The input bytes are no longer needed: free them before rendering.
            drop(loaded.bytes);
            if let Some(e) = parsed.encoding_unsupported {
                warn(&format!(
                    "no decoder for {} in this version; decoded as windows-1252",
                    e.name()
                ));
            }
            if parsed.truncated {
                warn("the document hit a parser limit and is incomplete");
            }
            let usage = parsed.document.memory_usage();
            stats.encoding = parsed.encoding.name();
            stats.encoding_source = parsed.encoding_source;
            stats.restarted = parsed.restarted;
            stats.nodes = u64::from(parsed.document.node_count());
            stats.dom_structural_bytes = usage.structural() as u64;
            stats.text_bytes = usage.text_bytes as u64;
            stats.parse_errors = u64::from(parsed.error_count);
            stats.truncated = parsed.truncated;

            let t = Instant::now();
            let r = if args.tree {
                sink.write_all(b"#document\n")
                    .and_then(|()| resincore_dump::write_tree(&parsed.document, &mut sink))
            } else {
                let text_options = resincore_dump::TextOptions {
                    width: args.width,
                    links: if args.no_links {
                        resincore_dump::LinkMode::None
                    } else {
                        resincore_dump::LinkMode::Numbered
                    },
                    base_url: loaded.url.clone(),
                    scripting: options.scripting,
                    ..resincore_dump::TextOptions::default()
                };
                resincore_dump::render_text(&parsed.document, &text_options, &mut sink).map(|r| {
                    if r.truncated {
                        warn("the text output hit a renderer limit and is incomplete");
                        stats.truncated = true;
                    }
                })
            };
            stats.render_us = t.elapsed().as_micros();
            r
        }
    };
    let result = result.and_then(|()| sink.flush());
    match result {
        Ok(()) => {}
        // `resincore dump … | head`: the reader went away; not an error.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
        Err(e) => {
            return Err(Failure::new(
                EXIT_GENERAL,
                format!("cannot write output: {e}"),
            ));
        }
    }
    drop(sink);
    if args.stats {
        eprintln!("{}", stats.to_json());
    }
    bench_report();
    Ok(())
}

/// Print a one-line warning on stderr.
pub(crate) fn warn(message: &str) {
    eprintln!("resincore: warning: {message}");
}

/// Read the local file or fetch the URL `target`.
pub(crate) fn load(target: &str, force_html: bool) -> Result<Loaded, Failure> {
    match scheme(target) {
        Some(s) if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https") => {
            fetch(target, force_html)
        }
        Some(s) if s.eq_ignore_ascii_case("file") => Err(Failure::new(
            EXIT_URL,
            "file: URLs are not supported yet; pass the path instead (resincore dump page.html)",
        )),
        Some(s) if looks_like_url(target, s) => Err(Failure::new(
            EXIT_URL,
            format!("unsupported URL scheme {s}: (only http and https)"),
        )),
        _ => read_file(target),
    }
}

/// The URL scheme of `s` if it has one of at least two characters (so `C:\page.html` stays
/// a path).
pub(crate) fn scheme(s: &str) -> Option<&str> {
    let colon = s.find(':')?;
    let scheme = s.get(..colon)?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (scheme.len() >= 2
        && first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then_some(scheme)
}

/// Whether `target`, which starts with `scheme:`, is meant as a URL rather than a path
/// that happens to contain a colon: `scheme://…`, or a scheme that never names a file.
fn looks_like_url(target: &str, scheme: &str) -> bool {
    const NON_FILE: &[&str] = &["about", "blob", "data", "javascript", "mailto"];
    target[scheme.len() + 1..].starts_with("//")
        || NON_FILE.iter().any(|n| n.eq_ignore_ascii_case(scheme))
}

fn read_file(path: &str) -> Result<Loaded, Failure> {
    let file = std::fs::File::open(path)
        .map_err(|e| Failure::new(EXIT_GENERAL, format!("{path}: {e}")))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Failure::new(EXIT_GENERAL, format!("{path}: {e}")))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(Failure::new(
            EXIT_LIMIT,
            format!("{path}: larger than the {} MiB limit", MAX_FILE_BYTES >> 20),
        ));
    }
    Ok(Loaded {
        bytes,
        kind: Kind::Html,
        transport_label: None,
        url: None,
    })
}

fn fetch(url: &str, force_html: bool) -> Result<Loaded, Failure> {
    let response = resincore_net::Client::new()
        .get(url)
        .map_err(|e| Failure::new(net_exit_code(&e), e.to_string()))?;
    // A redirect from https to http downgrades the transport.
    let mut chain = response
        .redirects
        .iter()
        .chain(std::iter::once(&response.url));
    let mut prev = chain.next();
    for next in chain {
        if prev.is_some_and(|p| p.scheme() == "https") && next.scheme() == "http" {
            warn(&format!("redirected from https to http: {next}"));
        }
        prev = Some(next);
    }
    if response.status >= 400 {
        warn(&format!("HTTP {} {}", response.status, response.reason));
    }
    let content_type = response
        .headers
        .get("content-type")
        .and_then(parse_content_type);
    let kind = match content_type.as_ref().map(|c| c.essence.as_str()) {
        _ if force_html => Kind::Html,
        None | Some("text/html" | "application/xhtml+xml") => Kind::Html,
        Some("text/plain") => Kind::Plain,
        Some(other) => {
            return Err(Failure::new(
                EXIT_CONTENT_TYPE,
                format!("unsupported content type {other} (use --force-html to parse it as HTML)"),
            ));
        }
    };
    Ok(Loaded {
        bytes: response.body,
        kind,
        transport_label: content_type.and_then(|c| c.charset),
        url: Some(response.url),
    })
}

/// Exit code for a network error (phase-0 table).
pub(crate) fn net_exit_code(e: &resincore_net::Error) -> u8 {
    use resincore_net::Error as E;
    match e {
        E::InvalidUrl(_) | E::UnsupportedScheme(_) | E::InsecureScheme => EXIT_URL,
        E::Dns(_) | E::Connect(_) => EXIT_CONNECT,
        E::Tls(_) => EXIT_TLS,
        E::Io(io) => match io.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => EXIT_LIMIT,
            // rustls reports alerts and certificate errors as InvalidData.
            io::ErrorKind::InvalidData => EXIT_TLS,
            _ => EXIT_RESPONSE,
        },
        E::Protocol(_) | E::BadRedirect => EXIT_RESPONSE,
        E::BodyTooLarge | E::TooManyRedirects | E::DecompressionLimit => EXIT_LIMIT,
        _ => EXIT_GENERAL,
    }
}

/// The locale for the encoding default: `--locale`, then `RESINCORE_LOCALE`, then the first
/// non-empty of `LC_ALL`, `LC_CTYPE`, `LANG` (design §5.3). The OS locale of Windows is not
/// read in phase 1.
pub(crate) fn locale(flag: Option<&str>) -> Option<String> {
    if let Some(l) = flag {
        return Some(l.to_owned());
    }
    ["RESINCORE_LOCALE", "LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|v| !v.trim().is_empty())
}

/// Encoding of a `text/plain` body: BOM, override, transport label, UTF-8 if valid, TLD
/// default, locale default, windows-1252 (the HTML sniffing order without the `<meta>`
/// prescan).
fn plain_encoding(
    bytes: &[u8],
    override_label: Option<&str>,
    transport_label: Option<&str>,
    host: Option<&str>,
    locale: Option<&str>,
) -> (&'static Encoding, Source) {
    use resincore_encoding::{UTF_8, default_for_locale, default_for_tld};
    if let Some((e, _)) = Encoding::for_bom(bytes) {
        return (e, Source::Bom);
    }
    if let Some(e) = override_label.and_then(|l| Encoding::for_label(l.as_bytes())) {
        return (e, Source::Override);
    }
    if let Some(e) = transport_label.and_then(|l| Encoding::for_label(l.as_bytes())) {
        return (e, Source::Transport);
    }
    if std::str::from_utf8(bytes).is_ok() {
        return (&UTF_8, Source::Utf8Heuristic);
    }
    if let Some(e) = host.and_then(default_for_tld) {
        return (e, Source::TldDefault);
    }
    if let Some(e) = locale.and_then(default_for_locale) {
        return (e, Source::LocaleDefault);
    }
    (&WINDOWS_1252, Source::Fallback)
}

/// Buffered standard output or `-o` file.
fn open_output(path: Option<&str>) -> Result<io::BufWriter<Box<dyn Write>>, Failure> {
    let inner: Box<dyn Write> = match path {
        Some(p) => Box::new(
            std::fs::File::create(p)
                .map_err(|e| Failure::new(EXIT_GENERAL, format!("{p}: {e}")))?,
        ),
        None => Box::new(io::stdout().lock()),
    };
    Ok(io::BufWriter::with_capacity(OUT_BUFFER, inner))
}

/// `--stats` (design §9.4): one JSON line on stderr, formatted here without a JSON library.
#[derive(Debug)]
struct Stats {
    bytes_in: u64,
    encoding: &'static str,
    encoding_source: Source,
    restarted: bool,
    nodes: u64,
    dom_structural_bytes: u64,
    text_bytes: u64,
    parse_errors: u64,
    truncated: bool,
    fetch_us: u128,
    parse_us: u128,
    render_us: u128,
}

impl Default for Stats {
    fn default() -> Self {
        Stats {
            bytes_in: 0,
            encoding: "",
            encoding_source: Source::Fallback,
            restarted: false,
            nodes: 0,
            dom_structural_bytes: 0,
            text_bytes: 0,
            parse_errors: 0,
            truncated: false,
            fetch_us: 0,
            parse_us: 0,
            render_us: 0,
        }
    }
}

impl Stats {
    fn to_json(&self) -> String {
        let mut s = String::with_capacity(320);
        let _ = write!(
            s,
            "{{\"bytes_in\":{},\"encoding\":\"{}\",\"encoding_source\":\"{}\",\"restarted\":{},\
             \"nodes\":{},\"dom_structural_bytes\":{},\"text_bytes\":{},\"parse_errors\":{},\
             \"truncated\":{},\"fetch_us\":{},\"parse_us\":{},\"render_us\":{}}}",
            self.bytes_in,
            json_escape(self.encoding),
            source_name(self.encoding_source),
            self.restarted,
            self.nodes,
            self.dom_structural_bytes,
            self.text_bytes,
            self.parse_errors,
            self.truncated,
            self.fetch_us,
            self.parse_us,
            self.render_us,
        );
        s
    }
}

/// Stable names of the sniffing steps (the `MANIFEST.toml` spelling).
fn source_name(s: Source) -> &'static str {
    match s {
        Source::Override => "Override",
        Source::Bom => "Bom",
        Source::Transport => "Transport",
        Source::MetaPrescan => "MetaPrescan",
        Source::Utf8Heuristic => "Utf8Heuristic",
        Source::TldDefault => "TldDefault",
        Source::LocaleDefault => "LocaleDefault",
        Source::Fallback => "Fallback",
    }
}

/// Escape a string for a JSON string literal.
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Benchmark hook (phase-1 design §12.2 `dump.rss_peak_bytes`; `render` calls it too for the
/// phase-2 `mem.*` metrics). Only when `RESINCORE_BENCH_REPORT` is set: write `<path>` with the
/// peak resident set size on Linux (`VmHWM` of
/// `/proc/self/status`, read as an ordinary file) or `done` elsewhere. With
/// `RESINCORE_BENCH_HOLD` also set, wait for standard input to close before exiting so that the
/// parent can read the peak working set of this still-running process (Windows).
pub(crate) fn bench_report() {
    let Some(path) = std::env::var_os("RESINCORE_BENCH_REPORT") else {
        return;
    };
    let vmhwm = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().strip_suffix("kB"))
                .and_then(|v| v.trim().parse::<u64>().ok())
        });
    let text = match vmhwm {
        Some(kb) => format!("vmhwm_bytes {}\n", kb * 1024),
        None => "done\n".to_owned(),
    };
    let path = std::path::PathBuf::from(path);
    let mut tmp = path.clone().into_os_string();
    tmp.push(".tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    if std::env::var_os("RESINCORE_BENCH_HOLD").is_some() {
        let mut sink = Vec::new();
        let _ = io::stdin().lock().take(1 << 16).read_to_end(&mut sink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_every_flag() {
        let a = parse_args(&args(&[
            "--tree",
            "--width",
            "100",
            "--no-links",
            "--charset",
            "tis-620",
            "--locale",
            "th",
            "-o",
            "out.txt",
            "--stats",
            "--force-html",
            "--color-scheme",
            "dark",
            "page.html",
        ]))
        .expect("valid");
        assert!(a.tree && a.no_links && a.stats && a.force_html);
        assert!(parse_args(&args(&["--color-scheme", "LIGHT", "page.html"])).is_ok());
        assert_eq!(a.width, 100);
        assert_eq!(a.charset.as_deref(), Some("tis-620"));
        assert_eq!(a.locale.as_deref(), Some("th"));
        assert_eq!(a.output.as_deref(), Some("out.txt"));
        assert_eq!(a.target, "page.html");
    }

    #[test]
    fn bad_arguments_exit_2() {
        for bad in [
            &[][..],
            &["--width"][..],
            &["--width", "x", "a.html"][..],
            &["--width", "70000", "a.html"][..],
            &["--charset", "no-such-label", "a.html"][..],
            &["--bogus", "a.html"][..],
            &["--color-scheme", "blue", "a.html"][..],
            &["a.html", "--color-scheme"][..],
            &["a.html", "b.html"][..],
        ] {
            let e = parse_args(&args(bad)).expect_err("must fail");
            assert_eq!(e.code, EXIT_USAGE, "{bad:?}");
        }
    }

    #[test]
    fn schemes_and_paths() {
        assert_eq!(scheme("https://example.com/"), Some("https"));
        assert_eq!(scheme("HTTP://example.com/"), Some("HTTP"));
        assert_eq!(scheme("file:///tmp/a.html"), Some("file"));
        assert_eq!(scheme("C:\\pages\\a.html"), None);
        assert_eq!(scheme("c:/pages/a.html"), None);
        assert_eq!(scheme("pages/a.html"), None);
        assert_eq!(scheme("a b:c"), None);
        assert!(looks_like_url("ftp://example.com/", "ftp"));
        assert!(looks_like_url("data:text/html,x", "data"));
        assert!(!looks_like_url("notes:draft.html", "notes"));
    }

    #[test]
    fn plain_text_encoding_order() {
        let thai = [0xB7, 0xB4, 0xCA, 0xCD, 0xBA]; // "ทดสอบ" in windows-874
        assert_eq!(
            plain_encoding(&thai, None, Some("tis-620"), None, None),
            (&resincore_encoding::WINDOWS_874, Source::Transport)
        );
        assert_eq!(
            plain_encoding(&thai, None, None, Some("example.co.th"), None),
            (&resincore_encoding::WINDOWS_874, Source::TldDefault)
        );
        assert_eq!(
            plain_encoding(&thai, None, None, None, Some("th_TH.UTF-8")),
            (&resincore_encoding::WINDOWS_874, Source::LocaleDefault)
        );
        assert_eq!(
            plain_encoding(&thai, None, None, None, None),
            (&WINDOWS_1252, Source::Fallback)
        );
        assert_eq!(
            plain_encoding("ทดสอบ".as_bytes(), None, None, Some("example.co.th"), None),
            (&resincore_encoding::UTF_8, Source::Utf8Heuristic)
        );
        assert_eq!(
            plain_encoding(b"<meta charset=koi8-r>", Some("utf-8"), None, None, None).1,
            Source::Override
        );
    }

    #[test]
    fn stats_json_shape() {
        let s = Stats {
            encoding: "windows-874",
            encoding_source: Source::MetaPrescan,
            ..Stats::default()
        }
        .to_json();
        assert!(
            s.starts_with("{\"bytes_in\":0,\"encoding\":\"windows-874\""),
            "{s}"
        );
        assert!(s.contains("\"encoding_source\":\"MetaPrescan\""), "{s}");
        assert!(s.ends_with('}') && !s.contains('\n'), "{s}");
        assert_eq!(json_escape("a\"b\\c\u{1}"), "a\\\"b\\\\c\\u0001");
    }

    #[test]
    fn network_errors_map_to_exit_codes() {
        use resincore_net::Error as E;
        let io = |k| E::Io(io::Error::new(k, "x"));
        assert_eq!(net_exit_code(&E::UnsupportedScheme("ftp".into())), EXIT_URL);
        assert_eq!(
            net_exit_code(&E::Connect(io::Error::other("refused"))),
            EXIT_CONNECT
        );
        assert_eq!(net_exit_code(&E::Tls("bad".into())), EXIT_TLS);
        assert_eq!(net_exit_code(&io(io::ErrorKind::TimedOut)), EXIT_LIMIT);
        assert_eq!(net_exit_code(&io(io::ErrorKind::InvalidData)), EXIT_TLS);
        assert_eq!(
            net_exit_code(&io(io::ErrorKind::UnexpectedEof)),
            EXIT_RESPONSE
        );
        assert_eq!(net_exit_code(&E::Protocol("bad")), EXIT_RESPONSE);
        assert_eq!(net_exit_code(&E::BodyTooLarge), EXIT_LIMIT);
        assert_eq!(net_exit_code(&E::TooManyRedirects), EXIT_LIMIT);
        assert_eq!(net_exit_code(&E::DecompressionLimit), EXIT_LIMIT);
    }
}
