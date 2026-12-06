//! `resincore` — ResinCore Browser.
//!
//! A command-line front end (phases 0 and 1):
//!
//! ```text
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
//! ```

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use patina_update::{Channel, Updater};

mod dump;

const USAGE: &str = "\
ResinCore Browser

usage:
  resincore dump <url|path> [--tree] [--width <n>] [--no-links] [--charset <label>]
                 [--locale <tag>] [-o|--output <file>] [--stats] [--force-html]
      print a page as text (or as a DOM tree with --tree); a path is read from disk
  resincore fetch <url> [-i|--include] [-o|--output <file>] [--raw]
      --raw   do not request or decode content codings; write the body as sent
  resincore update check [--channel stable|beta]
  resincore update apply [--channel stable|beta] [--yes]
  resincore --version
";

fn main() -> ExitCode {
    // Remove the backup left by a previous self-update (cheap no-op otherwise).
    if let Ok(exe) = std::env::current_exe() {
        patina_update::install::cleanup_previous(&exe);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("dump") {
        // `dump` has its own exit codes (design §9.4).
        return match dump::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("resincore: {}", e.message);
                ExitCode::from(e.code)
            }
        };
    }
    let result = match args.first().map(String::as_str) {
        Some("fetch") => fetch(&args[1..]),
        Some("update") => update(&args[1..]),
        Some("-V" | "--version" | "version") => {
            println!(
                "resincore {} ({})",
                patina_update::CURRENT_VERSION,
                patina_update::TARGET
            );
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

fn fetch(args: &[String]) -> Result<(), String> {
    let output = value(args, &["-o", "--output"]);
    let url = args
        .iter()
        .enumerate()
        .find(|(i, a)| {
            !a.starts_with('-') && !(*i > 0 && matches!(args[i - 1].as_str(), "-o" | "--output"))
        })
        .map(|(_, a)| a.as_str())
        .ok_or("fetch needs a URL")?;
    // `--raw`: send `Accept-Encoding: identity` and write the body exactly
    // as the server sent it (no gzip/deflate decoding).
    let raw = flag(args, &["--raw"]);
    let response = patina_net::Client::new()
        .accept_compressed(!raw)
        .get(url)
        .map_err(|e| e.to_string())?;
    if flag(args, &["-i", "--include"]) {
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
    match output {
        Some(path) => std::fs::write(path, &response.body).map_err(|e| format!("{path}: {e}"))?,
        None => {
            let mut out = io::stdout().lock();
            out.write_all(&response.body).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
        }
    }
    if response.is_success() {
        Ok(())
    } else {
        Err(format!("HTTP {} {}", response.status, response.reason))
    }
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
