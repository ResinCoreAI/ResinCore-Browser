//! Clipboard text (phase-3 design §12.5, §23 item 11).
//!
//! Code that copies or pastes takes a `&mut dyn Clipboard`; tests use [`MemoryClipboard`] and
//! never touch the real clipboard (design §3 rule 3). [`SystemClipboard`] is the real one:
//! Windows only in wave A; on Linux and macOS it returns [`io::ErrorKind::Unsupported`] until
//! the owner decides how to reach X11/Wayland and `NSPasteboard`.
//!
//! The browser process owns the clipboard: a renderer never calls this (paste arrives as
//! `EditCommand::Paste(text)`, design §4.1).

use std::io;

/// Most UTF-16 units read from or written to the clipboard (16 MiB of text).
pub const MAX_CLIPBOARD_UNITS: usize = 8 << 20;

/// Plain-text clipboard access.
pub trait Clipboard {
    /// The clipboard's text, or `None` when it holds no text.
    fn read_text(&mut self) -> io::Result<Option<String>>;
    /// Replaces the clipboard's contents with `text`.
    fn write_text(&mut self, text: &str) -> io::Result<()>;
}

/// An in-memory clipboard for tests and headless runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryClipboard {
    /// Current text.
    pub text: Option<String>,
}

impl Clipboard for MemoryClipboard {
    fn read_text(&mut self) -> io::Result<Option<String>> {
        Ok(self.text.clone())
    }

    fn write_text(&mut self, text: &str) -> io::Result<()> {
        self.text = Some(text.to_owned());
        Ok(())
    }
}

/// The operating system's clipboard.
#[derive(Debug, Default)]
pub struct SystemClipboard {
    _private: (),
}

impl SystemClipboard {
    /// A handle to the system clipboard (opening it happens per call).
    pub fn new() -> Self {
        Self { _private: () }
    }
}

#[cfg(windows)]
impl Clipboard for SystemClipboard {
    fn read_text(&mut self) -> io::Result<Option<String>> {
        Ok(crate::ffi::clipboard_read(MAX_CLIPBOARD_UNITS)?.map(|u| decode_windows_text(&u)))
    }

    fn write_text(&mut self, text: &str) -> io::Result<()> {
        crate::ffi::clipboard_write(&encode_windows_text(text)?)
    }
}

#[cfg(not(windows))]
impl Clipboard for SystemClipboard {
    fn read_text(&mut self) -> io::Result<Option<String>> {
        Err(unsupported())
    }

    fn write_text(&mut self, _text: &str) -> io::Result<()> {
        Err(unsupported())
    }
}

#[cfg(not(windows))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "clipboard is not implemented on this OS yet (phase-3 design §23 item 11)",
    )
}

/// Text to `CF_UNICODETEXT`: UTF-16, line feeds as CR LF, NUL-terminated. Text after an
/// embedded NUL is dropped (the format ends at the first NUL). Fails beyond
/// [`MAX_CLIPBOARD_UNITS`].
pub fn encode_windows_text(text: &str) -> io::Result<Vec<u16>> {
    let text = text.split('\0').next().unwrap_or_default();
    let mut out = Vec::with_capacity(text.len() + 1);
    let mut prev = 0u16;
    for c in text.encode_utf16() {
        if c == u16::from(b'\n') && prev != u16::from(b'\r') {
            out.push(u16::from(b'\r'));
        }
        out.push(c);
        prev = c;
        if out.len() >= MAX_CLIPBOARD_UNITS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "text too large for the clipboard",
            ));
        }
    }
    out.push(0);
    Ok(out)
}

/// `CF_UNICODETEXT` to text: stops at the first NUL (or after [`MAX_CLIPBOARD_UNITS`]), turns
/// CR LF into LF, and replaces unpaired surrogates with U+FFFD.
pub fn decode_windows_text(units: &[u16]) -> String {
    let units = units.get(..MAX_CLIPBOARD_UNITS).unwrap_or(units);
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let units = units.get(..end).unwrap_or_default();
    let mut lf = Vec::with_capacity(units.len());
    let mut iter = units.iter().copied().peekable();
    while let Some(c) = iter.next() {
        if c == u16::from(b'\r') && iter.peek() == Some(&u16::from(b'\n')) {
            continue;
        }
        lf.push(c);
    }
    String::from_utf16_lossy(&lf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn encode_uses_crlf_and_terminates() {
        let mut want = u("a\r\nb\r\nc\rd");
        want.push(0);
        assert_eq!(encode_windows_text("a\nb\r\nc\rd").unwrap(), want);
        assert_eq!(encode_windows_text("").unwrap(), vec![0]);
    }

    #[test]
    fn encode_stops_at_embedded_nul() {
        let mut want = u("ok");
        want.push(0);
        assert_eq!(encode_windows_text("ok\0hidden").unwrap(), want);
    }

    #[test]
    fn encode_keeps_thai_and_astral_text() {
        let s = "ภาษาไทย 𝄞";
        let enc = encode_windows_text(s).unwrap();
        assert_eq!(decode_windows_text(&enc), s);
    }

    #[test]
    fn encode_refuses_huge_text() {
        let big = "x".repeat(MAX_CLIPBOARD_UNITS);
        assert!(encode_windows_text(&big).is_err());
    }

    #[test]
    fn decode_handles_crlf_nul_and_bad_surrogates() {
        assert_eq!(decode_windows_text(&u("a\r\nb\r\n")), "a\nb\n");
        assert_eq!(decode_windows_text(&u("lone\r")), "lone\r");
        let mut with_nul = u("visible");
        with_nul.push(0);
        with_nul.extend(u("garbage"));
        assert_eq!(decode_windows_text(&with_nul), "visible");
        assert_eq!(decode_windows_text(&[0xD800, 0x41]), "\u{FFFD}A");
        assert_eq!(decode_windows_text(&[]), "");
    }

    #[test]
    fn memory_clipboard_round_trips() {
        let mut c = MemoryClipboard::default();
        assert_eq!(c.read_text().unwrap(), None);
        c.write_text("สวัสดี\n").unwrap();
        assert_eq!(c.read_text().unwrap().as_deref(), Some("สวัสดี\n"));
        let dynamic: &mut dyn Clipboard = &mut c;
        dynamic.write_text("x").unwrap();
        assert_eq!(c.text.as_deref(), Some("x"));
    }

    #[cfg(not(windows))]
    #[test]
    fn system_clipboard_is_unsupported_off_windows() {
        let mut c = SystemClipboard::new();
        assert_eq!(
            c.read_text().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            c.write_text("x").unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }

    /// Writes and reads the REAL clipboard, overwriting whatever the user has copied. Ignored
    /// so that no automatic run touches it (design §3 rule 3); run by hand only, on a machine
    /// where losing the clipboard contents is fine:
    /// `cargo test -p resincore-platform -- --ignored real_clipboard_round_trip`
    #[cfg(windows)]
    #[test]
    #[ignore = "touches the real system clipboard"]
    fn real_clipboard_round_trip() {
        let mut c = SystemClipboard::new();
        c.write_text("resincore clipboard test\nบรรทัดสอง").unwrap();
        assert_eq!(
            c.read_text().unwrap().as_deref(),
            Some("resincore clipboard test\nบรรทัดสอง")
        );
    }
}
