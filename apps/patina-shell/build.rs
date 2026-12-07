//! Windows (MSVC): `resincore` loads every UI library on first use (`/DELAYLOAD`) instead of
//! at start-up, so the same binary can run as a renderer with win32k lockdown (phase-3 design
//! §14.2 spike, option (a)). `user32.dll` makes win32k system calls as it loads; a process
//! that may not make them cannot load it at start-up. The browser process loads them as
//! before, when it first needs them.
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
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}.dll");
    }
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    // LNK4199: a listed library is not imported by this binary.
    println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
}
