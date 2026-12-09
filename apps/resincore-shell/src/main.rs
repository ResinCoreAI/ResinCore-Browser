//! `resincore` — ResinCore Browser.
//!
//! The browser (`open`), the phase-2 single-page window (`view`) and a command-line front end:
//!
//! ```text
//! resincore open [--exit-after-first-frame] [--single-process] [--no-sandbox]
//!                [--profile <dir>] [<url|path>]
//!                                          open the browser
//! resincore view [--exit-after-first-frame] [<url|path>]
//!                                          open the single-page window of phase 2
//! resincore render <url|path> --png <file> [--width <n>] [--height <n> | --full]
//!                  [--scripts [--wait <ms>] [--console]]
//!                                          draw a page offscreen into a PNG
//! resincore dump <url|path> [--tree] [--width <n>] [--no-links] [--charset <label>]
//!                [--locale <tag>] [-o <file>] [--stats] [--force-html]
//!                                          print a page as text or as a DOM tree
//! resincore fetch <url> [-i] [-o <file>] [--raw]
//!                                          download a URL (HTTP/1.1, HTTPS via rustls);
//!                                          --raw: do not request or decode content
//!                                          codings (gzip/deflate), body as sent
//! resincore update check [--channel beta]  look for a newer signed release on GitHub
//! resincore update apply [--channel beta] [--yes]
//! resincore --version
//! resincore --licenses                     license and third-party notices
//! ```
//!
//! Only `open` and `view` create a window (`winit` is used in `open.rs` and `window/` alone);
//! every other command runs without a display (phase-2 design §3 rule 2). There is deliberately no
//! `windows_subsystem` attribute: it would hide the output of the CLI.
//!
//! Exit codes of `open`, `render`, `dump` and `fetch`: 0 success (also for an HTTP status
//! of 400 or more, with a warning), 1 general error, 2 bad arguments, 3 bad URL or
//! unsupported scheme, 4 DNS or connect failure, 5 TLS failure, 6 malformed or incomplete
//! response, 7 a limit was exceeded, 8 unsupported content type (`dump`), 9 no display or
//! the window could not be created (`open`, `view`).

use std::io::{self, BufRead, Write};
use std::process::ExitCode;
use std::time::Instant;

use resincore_update::{Channel, Updater};

use crate::dump::{EXIT_GENERAL, EXIT_USAGE, Failure};

mod dump;
mod licenses;
mod open;
mod render;
mod role;
mod scripted;
mod timezone;
mod window;

const USAGE: &str = "\
ResinCore Browser

usage:
  resincore open [--exit-after-first-frame] [--single-process] [--no-sandbox]
                 [--profile <dir>] [<url|path>]
      open the browser (1280x800); --single-process runs pages and the network in this
      process; --no-sandbox runs the child processes without a sandbox (debugging only);
      --profile keeps history, bookmarks, the session and cookies in <dir> instead of the
      user's profile
  resincore view [--exit-after-first-frame] [<url|path>]
      open the single-page window of phase 2
  resincore render <url|path> --png <file> [--width <n>] [--height <n> | --full]
                   [--scripts [--wait <ms>] [--console]]
      draw the page offscreen into a PNG (no window, no display needed); --scripts
      runs the page's scripts first, as a tab does
  resincore dump <url|path> [--tree] [--width <n>] [--no-links] [--charset <label>]
                 [--locale <tag>] [-o|--output <file>] [--stats] [--force-html]
      print a page as text (or as a DOM tree with --tree); a path is read from disk
  resincore fetch <url> [-i|--include] [-o|--output <file>] [--raw]
      --raw   do not request or decode content codings; write the body as sent
  resincore update check [--channel stable|beta]
  resincore update apply [--channel stable|beta] [--yes]
  resincore --version
  resincore --licenses
      the license of ResinCore Browser and the notices of the fonts and data it contains
";

fn main() -> ExitCode {
    // First statement: `open --exit-after-first-frame` measures from here (design §9).
    let started = Instant::now();
    // Child processes (design §13.2): before anything else, no window, no profile.
    if let Some(code) = role::dispatch() {
        return code;
    }
    // Remove the backup left by a previous self-update (cheap no-op otherwise).
    if let Ok(exe) = std::env::current_exe() {
        resincore_update::install::cleanup_previous(&exe);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Commands with their own exit codes (phase-1 design §9.4 and the phase-0 table).
    // The local time zone of `Date`, for the commands that run scripts.
    if matches!(
        args.first().map(String::as_str),
        Some("render" | "open" | "view")
    ) {
        timezone::init(false);
    }
    let coded = match args.first().map(String::as_str) {
        Some("dump") => Some(dump::run(&args[1..])),
        Some("fetch") => Some(fetch(&args[1..])),
        Some("render") => Some(render::run(&args[1..])),
        Some("open") => Some(open::run(&args[1..], started)),
        Some("view") => Some(open::run_view(&args[1..], started)),
        _ => None,
    };
    if let Some(result) = coded {
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("resincore: {}", e.message);
                ExitCode::from(e.code)
            }
        };
    }
    let result = match args.first().map(String::as_str) {
        Some("update") => update(&args[1..]),
        Some("-V" | "--version" | "version") => {
            println!(
                "resincore {} ({})",
                resincore_update::CURRENT_VERSION,
                resincore_update::TARGET
            );
            Ok(())
        }
        Some("--licenses" | "licenses") => {
            print!("{}", licenses::notices());
            Ok(())
        }
        Some("-h" | "--help" | "help") | None => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(format!("unknown command '{other}'\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("resincore: {e}");
            ExitCode::FAILURE
        }
    }
}

fn flag(args: &[String], names: &[&str]) -> bool {
    args.iter().any(|a| names.contains(&a.as_str()))
}

fn value<'a>(args: &'a [String], names: &[&str]) -> Option<&'a str> {
    args.iter()
        .position(|a| names.contains(&a.as_str()))
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

/// Parsed command line of `fetch`.
#[derive(Debug, Default, PartialEq, Eq)]
struct FetchArgs {
    url: String,
    output: Option<String>,
    include: bool,
    raw: bool,
}

fn parse_fetch_args(args: &[String]) -> Result<FetchArgs, Failure> {
    let usage = |m: String| {
        Failure::new(
            EXIT_USAGE,
            format!(
                "{m}\n\nusage:\n  resincore fetch <url> [-i|--include] [-o|--output <file>] [--raw]"
            ),
        )
    };
    let mut a = FetchArgs::default();
    let mut url = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-i" | "--include" => a.include = true,
            "--raw" => a.raw = true,
            "-o" | "--output" => {
                a.output = Some(
                    it.next()
                        .cloned()
                        .ok_or_else(|| usage(format!("{arg} needs a file")))?,
                );
            }
            flag if flag.starts_with('-') => return Err(usage(format!("unknown option '{flag}'"))),
            positional => {
                if url.is_some() {
                    return Err(usage(format!("unexpected argument '{positional}'")));
                }
                url = Some(positional.to_owned());
            }
        }
    }
    a.url = url.ok_or_else(|| usage("fetch needs a URL".into()))?;
    Ok(a)
}

/// `resincore fetch`, with the exit codes of `dump` (phase-0 table): an HTTP status of 400 or
/// more is still a success (the body is written) with a warning on stderr.
fn fetch(args: &[String]) -> Result<(), Failure> {
    let args = parse_fetch_args(args)?;
    // `--raw`: send `Accept-Encoding: identity` and write the body exactly
    // as the server sent it (no gzip/deflate decoding).
    let response = resincore_net::Client::new()
        .accept_compressed(!args.raw)
        .get(&args.url)
        .map_err(|e| Failure::new(dump::net_exit_code(&e), e.to_string()))?;
    if args.include {
        let mut err = io::stderr().lock();
        for r in &response.redirects {
            let _ = writeln!(err, "> redirected from {r}");
        }
        let _ = writeln!(err, "HTTP/1.1 {} {}", response.status, response.reason);
        for (n, v) in response.headers.iter() {
            let _ = writeln!(err, "{n}: {v}");
        }
        let _ = writeln!(err);
    }
    let written = match &args.output {
        Some(path) => std::fs::write(path, &response.body).map_err(|e| format!("{path}: {e}")),
        None => {
            let mut out = io::stdout().lock();
            match out.write_all(&response.body).and_then(|()| out.flush()) {
                // `resincore fetch … | head`: the reader went away; not an error.
                Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
                    Err(format!("cannot write output: {e}"))
                }
                _ => Ok(()),
            }
        }
    };
    written.map_err(|m| Failure::new(EXIT_GENERAL, m))?;
    if response.status >= 400 {
        dump::warn(&format!("HTTP {} {}", response.status, response.reason));
    }
    Ok(())
}

fn update(args: &[String]) -> Result<(), String> {
    let channel = match value(args, &["--channel"]) {
        None => Channel::Stable,
        Some(c) => Channel::parse(c).ok_or("channel must be stable or beta")?,
    };
    let updater = Updater::new(channel);
    match args.first().map(String::as_str) {
        Some("check") => {
            println!(
                "current: {} ({} channel)",
                updater.current_version(),
                channel.as_str()
            );
            match updater.check().map_err(|e| e.to_string())? {
                None => println!("ResinCore Browser is up to date."),
                Some(u) => {
                    println!("update available: {} — {}", u.version, u.release.html_url);
                    println!("run `resincore update apply` to install it");
                }
            }
            Ok(())
        }
        Some("apply") => {
            let Some(update) = updater.check().map_err(|e| e.to_string())? else {
                println!(
                    "ResinCore Browser is up to date ({}).",
                    updater.current_version()
                );
                return Ok(());
            };
            println!(
                "update {} -> {} ({} bytes, signature verified)",
                updater.current_version(),
                update.version,
                update.asset.size
            );
            if !flag(args, &["--yes", "-y"]) && !confirm("install now? [y/N] ") {
                println!("cancelled");
                return Ok(());
            }
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            updater.install(&update, &exe).map_err(|e| e.to_string())?;
            println!(
                "installed {}; it takes effect the next time ResinCore Browser starts.",
                update.version
            );
            Ok(())
        }
        _ => Err(format!("update needs 'check' or 'apply'\n\n{USAGE}")),
    }
}

fn confirm(prompt: &str) -> bool {
    print!("{prompt}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}
