//! `cargo xtask c-free`: no C, C++ or assembler is compiled into ResinCore Browser (ADR 0023).
//!
//! For each release target, resolves the dependency graph of the shipped binary
//! (`resincore-shell`, normal and build dependencies) and of the whole workspace (also dev
//! dependencies, so tests and tools build without a C compiler too) and fails when a crate
//! that drives a C toolchain from a build script (`cc`, `cmake`, ...) is in it, or a crate
//! known to bundle C or assembler. Crates that depend on `cc` but only call it behind a
//! feature we keep off are listed in [`FEATURE_GATED`] and checked for that feature.
//!
//! Only resolution is needed (`cargo tree --target`), so every target is checked from any
//! host. The fuzz workspace (`fuzz/`) is outside this check: `libfuzzer-sys` is libFuzzer,
//! a C++ library, and fuzzing is a nightly developer tool that never ships.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use crate::Result;

/// The six targets `release.yml` builds.
pub const RELEASE_TARGETS: &[&str] = &[
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
];

/// Build-script helpers that run a C/C++ compiler, assembler or a C build system.
const C_BUILDERS: &[&str] = &[
    "cc",
    "cmake",
    "cxx-build",
    "nasm-rs",
    "autotools",
    "bindgen",
];

/// Crates that compile bundled C, C++ or assembler (some through private build logic).
const C_CRATES: &[&str] = &[
    "aws-lc-sys",
    "aws-lc-fips-sys",
    "ring",
    "openssl-sys",
    "openssl-src",
    "boring-sys",
    "libz-sys",
    "zstd-sys",
    "bzip2-sys",
    "lzma-sys",
    "libsqlite3-sys",
    "mimalloc",
    "libmimalloc-sys",
    "tikv-jemalloc-sys",
];

/// `(crate, feature)`: the crate depends on a C builder but uses it only with `feature`,
/// which must stay off.
const FEATURE_GATED: &[(&str, &str)] = &[
    // Its build script compiles two C log shims only with the `log` feature (Linux).
    ("wayland-backend", "log"),
];

pub fn run(cargo: &str, root: &Path) -> Result<()> {
    let scopes: [(&str, &[&str]); 2] = [
        (
            "resincore-shell",
            &["-p", "resincore-shell", "-e", "normal,build"],
        ),
        ("workspace", &["--workspace", "-e", "normal,build,dev"]),
    ];
    let mut problems = Vec::new();
    for target in RELEASE_TARGETS {
        for (scope, args) in &scopes {
            let packages = tree(cargo, root, args, target, None)?;
            for name in packages.keys() {
                if C_CRATES.contains(&name.as_str()) {
                    problems.push(format!(
                        "{target} ({scope}): {name} compiles bundled C/assembler"
                    ));
                }
            }
            for builder in C_BUILDERS {
                if !packages.contains_key(*builder) {
                    continue;
                }
                let users = tree(cargo, root, args, target, Some(builder))?;
                for (user, features) in users {
                    if user == *builder {
                        continue;
                    }
                    let gated = FEATURE_GATED
                        .iter()
                        .find(|(name, _)| *name == user)
                        .map(|(_, feature)| *feature);
                    match gated {
                        Some(feature) if !features.iter().any(|f| f == feature) => {}
                        Some(feature) => problems.push(format!(
                            "{target} ({scope}): {user} has feature `{feature}`, which runs {builder}"
                        )),
                        None => problems.push(format!(
                            "{target} ({scope}): {user} uses {builder} in its build script"
                        )),
                    }
                }
            }
        }
    }
    if problems.is_empty() {
        println!(
            "ok: no C toolchain in the build graph of {} target(s)",
            RELEASE_TARGETS.len()
        );
        Ok(())
    } else {
        Err(format!(
            "C code in the build graph (ADR 0023: ResinCore Browser is pure Rust):\n  {}",
            problems.join("\n  ")
        ))
    }
}

/// Package name -> enabled features, for the graph (or, with `invert`, the direct users of
/// that package; the package itself is included).
fn tree(
    cargo: &str,
    root: &Path,
    scope: &[&str],
    target: &str,
    invert: Option<&str>,
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut cmd = Command::new(cargo);
    cmd.arg("tree")
        .args(scope)
        .args(["--target", target, "--prefix", "none", "-f", "{p}|{f}"])
        .current_dir(root);
    if let Some(name) = invert {
        cmd.args(["-i", name, "--depth", "1"]);
    }
    let out = cmd.output().map_err(|e| format!("cargo tree: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo tree failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(parse(&String::from_utf8_lossy(&out.stdout)))
}

fn parse(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut packages = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('[') {
            continue; // `[build-dependencies]` section headers
        }
        let (package, features) = line.split_once('|').unwrap_or((line, ""));
        let Some(name) = package.split_whitespace().next() else {
            continue;
        };
        let features = features
            .trim_end_matches(" (*)")
            .split(',')
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .map(str::to_owned)
            .collect();
        packages.insert(name.to_owned(), features);
    }
    packages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cargo_tree_lines() {
        let p = parse(
            "cc v1.13.0\n[build-dependencies]\nwayland-backend v0.3.17|client_system,dlopen\n\
             softbuffer v0.4.8 (*)|x11\nresincore-net v0.2.0 (D:\\x\\crates\\resincore-net)|\n",
        );
        assert_eq!(p["wayland-backend"], ["client_system", "dlopen"]);
        assert_eq!(p["softbuffer"], ["x11"]);
        assert!(p["cc"].is_empty() && p["resincore-net"].is_empty());
        assert!(!p.contains_key("[build-dependencies]"));
    }
}
