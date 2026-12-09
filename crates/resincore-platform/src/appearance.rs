//! The desktop's light or dark setting where the window system does not report it.
//!
//! On Windows (`HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\
//! AppsUseLightTheme`) and macOS (`AppleInterfaceStyle`) the shell reads the setting through
//! its window (`winit`'s `Window::theme`, which also reports changes). On Linux the window
//! system often reports nothing; [`linux_prefers_dark`] then looks at the GNOME setting
//! (`gsettings`, which the XDG desktop portal serves too), `GTK_THEME` and the GTK settings
//! files. Everything here runs in the browser process; renderers never read OS settings.
//!
//! No `unsafe`: plain `std::env`, `std::fs` and one `gsettings` child process.

use std::path::PathBuf;

/// Whether a GTK `settings.ini` asks for a dark theme: `Some(true)` for
/// `gtk-application-prefer-dark-theme = 1`/`true` or a `gtk-theme-name` ending in `-dark`
/// (or `:dark`), `Some(false)` when it names a light preference, `None` when it says nothing.
pub fn gtk_settings_prefer_dark(text: &str) -> Option<bool> {
    let mut theme = None;
    let mut prefer = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim().trim_matches('"'));
        if key.eq_ignore_ascii_case("gtk-application-prefer-dark-theme") {
            prefer = Some(matches!(value, "1" | "true" | "TRUE" | "True"));
        } else if key.eq_ignore_ascii_case("gtk-theme-name") {
            theme = Some(theme_name_is_dark(value));
        }
    }
    match (prefer, theme) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), _) | (_, Some(false)) => Some(false),
        (None, None) => None,
    }
}

/// Whether a GTK theme name (`Adwaita-dark`, `Adwaita:dark`) is a dark variant.
pub fn theme_name_is_dark(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n.ends_with("-dark") || n.ends_with(":dark") || n.ends_with("_dark")
}

/// Whether `gsettings get org.gnome.desktop.interface color-scheme` output asks for dark
/// (`'prefer-dark'`); `None` for `'default'`/`'prefer-light'` or anything else.
pub fn gnome_color_scheme_is_dark(output: &str) -> Option<bool> {
    match output.trim().trim_matches('\'') {
        "prefer-dark" => Some(true),
        "prefer-light" | "default" => Some(false),
        _ => None,
    }
}

/// The Linux desktop's dark preference: GNOME's `color-scheme`, then `GTK_THEME`, then the
/// GTK 4 and GTK 3 `settings.ini`; `false` (light) when none of them says dark.
pub fn linux_prefers_dark() -> bool {
    if let Ok(out) = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    {
        if out.status.success() {
            if let Some(dark) = gnome_color_scheme_is_dark(&String::from_utf8_lossy(&out.stdout)) {
                if dark {
                    return true;
                }
            }
        }
    }
    if std::env::var("GTK_THEME").is_ok_and(|t| theme_name_is_dark(&t)) {
        return true;
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    let Some(config) = config else {
        return false;
    };
    for dir in ["gtk-4.0", "gtk-3.0"] {
        let Ok(text) = std::fs::read_to_string(config.join(dir).join("settings.ini")) else {
            continue;
        };
        if let Some(dark) = gtk_settings_prefer_dark(&text) {
            return dark;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gtk_settings() {
        let s = "[Settings]\ngtk-application-prefer-dark-theme=1\ngtk-font-name=Cantarell 11\n";
        assert_eq!(gtk_settings_prefer_dark(s), Some(true));
        let s = "[Settings]\ngtk-theme-name = \"Adwaita-dark\"\n";
        assert_eq!(gtk_settings_prefer_dark(s), Some(true));
        let s = "[Settings]\ngtk-theme-name=Adwaita\ngtk-application-prefer-dark-theme=false\n";
        assert_eq!(gtk_settings_prefer_dark(s), Some(false));
        assert_eq!(gtk_settings_prefer_dark("[Settings]\n"), None);
        assert!(theme_name_is_dark("Adwaita:dark"));
        assert!(!theme_name_is_dark("Darkness"));
    }

    #[test]
    fn gnome_setting() {
        assert_eq!(gnome_color_scheme_is_dark("'prefer-dark'\n"), Some(true));
        assert_eq!(gnome_color_scheme_is_dark("'default'\n"), Some(false));
        assert_eq!(gnome_color_scheme_is_dark("No such key"), None);
    }
}
