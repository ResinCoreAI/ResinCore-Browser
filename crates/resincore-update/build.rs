//! Records the target triple so the updater can pick the matching release asset.
fn main() {
    let target = std::env::var("TARGET").expect("cargo sets TARGET for build scripts");
    println!("cargo:rustc-env=RESINCORE_TARGET={target}");
    println!("cargo:rerun-if-changed=build.rs");
}
