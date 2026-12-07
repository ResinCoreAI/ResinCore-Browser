//! `gen psl`: Public Suffix List table for `resincore-url` (phase-3 design §11.1).
//!
//! Input: `publicsuffix-52b56c3b/public_suffix_list.dat` from `xtask/data-sources.lock`
//! (MPL-2.0 data), fetched by `cargo xtask fetch-data`.
//!
//! Output: `crates/resincore-url/src/psl_table.rs` with
//!
//! - `RULES`: every distinct rule name, sorted by bytes, one per line (`\n` after each). The
//!   name is the rule without its `*.` or `!` prefix, in ASCII: non-ASCII rules go through
//!   the URL parser of `resincore-url` so they are stored as the A-labels `Host::Domain` holds.
//! - `STARTS`: byte offset of each name in `RULES`, plus one past the end.
//! - `FLAGS`: per name, 1 = normal rule, 2 = wildcard (`*.name`), 4 = exception (`!name`),
//!   8 = from the private section.
//!
//! Three upstream private-section rules are left out by owner decision (2026-12-07, the
//! repository's naming rule): [`EXCLUDED_SHA256`] holds the SHA-256 of each rule name. Hosts
//! under them are treated as ordinary registrable domains.
//!
//! Without the cache, `--check` verifies that the source hash recorded in the table matches
//! the lock.

use std::collections::BTreeMap;
use std::path::Path;

use super::{Generated, Output, header, sha256_hex};
use crate::Result;
use crate::data;

const PSL: &str = "publicsuffix-52b56c3b/public_suffix_list.dat";
const TABLE_PATH: &str = "crates/resincore-url/src/psl_table.rs";

/// SHA-256 (hex) of the ASCII rule names left out of the table (see the module docs).
const EXCLUDED_SHA256: [&str; 3] = [
    "3c3a75765581d11a5560c86d323518bfb9445a912d5d72f5f99f00affe998d1d",
    "62e4eb098950852ac5d6cf966ef77cafe3e1a9ca70194f9844ab5a817435a66d",
    "f6a50bd0088439ac355f14415b5519e821a7a421b22acdea437acd89a243adae",
];

const NORMAL: u8 = 1;
const WILDCARD: u8 = 2;
const EXCEPTION: u8 = 4;
const PRIVATE: u8 = 8;

/// Produce the generated files for `psl`.
pub fn generate(root: &Path) -> Result<Generated> {
    let Some(bytes) = data::read_cached(root, PSL)? else {
        return offline_check(root);
    };
    let text = std::str::from_utf8(&bytes).map_err(|e| format!("{PSL}: {e}"))?;
    let rules = parse(text)?;
    if rules.len() < 5000 {
        return Err(format!("{PSL}: only {} rules; refusing", rules.len()));
    }

    let mut blob = String::new();
    let mut starts = Vec::with_capacity(rules.len() + 1);
    let mut flags = Vec::with_capacity(rules.len());
    for (name, f) in &rules {
        starts.push(u32::try_from(blob.len()).map_err(|_| "table too large")?);
        blob.push_str(name);
        blob.push('\n');
        flags.push(*f);
    }
    starts.push(u32::try_from(blob.len()).map_err(|_| "table too large")?);
    let bytes_total = blob.len() + starts.len() * 4 + flags.len();
    eprintln!(
        "gen psl: {} rules, {} bytes of names, {bytes_total} bytes in all",
        rules.len(),
        blob.len()
    );

    let mut out = header("psl", &[(PSL, &bytes)]);
    out.push_str(
        "//! Public Suffix List (phase-3 design §11.1). Data: publicsuffix.org, MPL-2.0\n\
         //! (https://mozilla.org/MPL/2.0/). Format: see `xtask/src/gen/psl.rs`.\n\n",
    );
    out.push_str(&format!(
        "/// Number of rule names.\npub(crate) const RULE_COUNT: usize = {};\n\n",
        rules.len()
    ));
    out.push_str("/// Rule names, sorted by bytes, each followed by `\\n`.\n");
    out.push_str("pub(crate) static RULES: &str = \"\\\n");
    for name in rules.keys() {
        // `\n` then a line continuation: the source keeps one rule per line.
        out.push_str(name);
        out.push_str("\\n\\\n");
    }
    out.push_str("\";\n\n");
    push_array(
        &mut out,
        "Start of each name in `RULES`, then the end of `RULES`.",
        "STARTS",
        "u32",
        &starts,
    );
    push_array(
        &mut out,
        "Per name: 1 normal, 2 wildcard, 4 exception, 8 private section.",
        "FLAGS",
        "u8",
        &flags,
    );
    Ok(Generated::Files(vec![Output {
        path: TABLE_PATH.into(),
        contents: out,
    }]))
}

fn push_array<T: std::fmt::Display>(out: &mut String, doc: &str, name: &str, ty: &str, v: &[T]) {
    out.push_str(&format!(
        "/// {doc}\n#[rustfmt::skip]\npub(crate) static {name}: [{ty}; {}] = [\n",
        v.len()
    ));
    for chunk in v.chunks(16) {
        out.push_str("   ");
        for x in chunk {
            out.push_str(&format!(" {x},"));
        }
        out.push('\n');
    }
    out.push_str("];\n\n");
    if name == "FLAGS" {
        // No blank line at the end of the file.
        out.pop();
    }
}

/// Parse the list into `name → flags`.
fn parse(text: &str) -> Result<BTreeMap<String, u8>> {
    let mut rules: BTreeMap<String, u8> = BTreeMap::new();
    let mut private = false;
    let mut excluded = 0usize;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.contains("===BEGIN PRIVATE DOMAINS===") {
            private = true;
        }
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        // A rule ends at the first whitespace.
        let rule = line.split_whitespace().next().unwrap_or(line);
        let (body, kind) = if let Some(rest) = rule.strip_prefix('!') {
            (rest, EXCEPTION)
        } else if let Some(rest) = rule.strip_prefix("*.") {
            (rest, WILDCARD)
        } else {
            (rule, NORMAL)
        };
        if body.contains('*') || body.contains('!') {
            return Err(format!("{PSL}:{}: unsupported rule `{rule}`", n + 1));
        }
        let name = to_ascii(body).ok_or_else(|| format!("{PSL}:{}: bad rule `{rule}`", n + 1))?;
        if EXCLUDED_SHA256.contains(&sha256_hex(name.as_bytes()).as_str()) {
            excluded += 1;
            continue;
        }
        let f = rules.entry(name).or_insert(0);
        *f |= kind | if private { PRIVATE } else { 0 };
    }
    if excluded != EXCLUDED_SHA256.len() {
        return Err(format!(
            "{PSL}: excluded {excluded} rules, expected {}; update EXCLUDED_SHA256",
            EXCLUDED_SHA256.len()
        ));
    }
    Ok(rules)
}

/// The rule name as `resincore-url` stores a domain (lower case, A-labels).
fn to_ascii(name: &str) -> Option<String> {
    if name.is_ascii() {
        let lower = name.to_ascii_lowercase();
        let ok = !lower.is_empty()
            && lower.split('.').all(|l| {
                !l.is_empty()
                    && l.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            });
        return ok.then_some(lower);
    }
    let url = resincore_url::Url::parse(&format!("http://{name}/")).ok()?;
    match url.host()? {
        resincore_url::Host::Domain(d) => Some(d.clone()),
        _ => None,
    }
}

fn offline_check(root: &Path) -> Result<Generated> {
    let src = data::source(root, PSL)?;
    let text = std::fs::read_to_string(root.join(TABLE_PATH)).map_err(|e| {
        format!("{TABLE_PATH}: {e} (run `cargo xtask fetch-data` and `cargo xtask gen psl`)")
    })?;
    let recorded = text
        .lines()
        .take_while(|l| l.starts_with("//"))
        .filter_map(|l| l.split_once("source: ")?.1.split_once(" sha256="))
        .find(|(name, _)| *name == PSL)
        .map(|(_, hash)| hash.trim().to_owned());
    if recorded.as_deref() != Some(src.sha256.as_str()) {
        return Err(format!(
            "{TABLE_PATH}: source hash of {PSL} does not match {} (run `cargo xtask fetch-data` and `cargo xtask gen psl`)",
            data::LOCK_FILE
        ));
    }
    Ok(Generated::Skipped(
        "source hash matches the lock; run cargo xtask fetch-data for a full check".into(),
    ))
}
