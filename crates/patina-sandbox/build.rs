//! Windows (MSVC): the test binaries of this crate load every UI library on first use
//! (`/DELAYLOAD`) instead of at start-up, so a test child can start with win32k lockdown
//! (phase-3 design §14.2 spike). `user32.dll` makes win32k system calls as it loads; a process
//! that may not make them cannot load it at start-up.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    for dll in [
        "user32", "gdi32", "imm32", "uxtheme", "dwmapi", "shell32", "ole32", "oleaut32",
        "comctl32", "userenv",
    ] {
        println!("cargo:rustc-link-arg-tests=/DELAYLOAD:{dll}.dll");
    }
    println!("cargo:rustc-link-arg-tests=delayimp.lib");
    // LNK4199: a listed library is not imported by this binary.
    println!("cargo:rustc-link-arg-tests=/IGNORE:4199");
}
