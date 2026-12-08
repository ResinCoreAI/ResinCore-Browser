//! The window's own title bar under Windows (the custom caption of the UI rework, phase 2).
//!
//! The browser draws its chrome and the window buttons in one header row; there is no OS
//! title bar. Windows still has to know which parts of that row act as a title bar, so that
//! dragging, double-click to maximise, Aero snap, the system menu and the snap-layouts flyout
//! over the maximise button keep working. [`CaptionHook::install`] subclasses the window:
//!
//! - `WM_NCCALCSIZE` keeps the standard frame on the left, right and bottom (Windows' own,
//!   invisible resize borders) and removes only the caption and the top border; a maximised
//!   window is left to winit, which fits it to the monitor's work area.
//! - `WM_NCHITTEST` answers from the [`CaptionMap`] the browser last gave ([`classify`]): the
//!   top edge resizes, the maximise button is `HTMAXBUTTON`, empty header space is
//!   `HTCAPTION`, everything else stays the client's.
//! - The maximise button, now the OS's, is pressed and hovered through the non-client mouse
//!   messages; the hook turns them into [`CaptionNotice`]s and wakes the window's event loop.
//!
//! Elsewhere (Linux, macOS) the hook is [`std::io::ErrorKind::Unsupported`]: the window moves
//! and resizes through winit there.

use std::io;
use std::sync::{Arc, Mutex};

/// A rectangle in window client pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptionRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl CaptionRect {
    /// `CaptionRect { x, y, width, height }`.
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> CaptionRect {
        CaptionRect {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether (`x`, `y`) is inside.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        let (x, y) = (i64::from(x), i64::from(y));
        let (x0, y0) = (i64::from(self.x), i64::from(self.y));
        x >= x0 && y >= y0 && x < x0 + i64::from(self.width) && y < y0 + i64::from(self.height)
    }
}

/// Where the parts of the header row are (client px), as the browser lays them out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptionMap {
    /// The header row(s) at the top of the window.
    pub header: CaptionRect,
    /// Parts that take clicks (tabs, buttons, the address field, panels hanging below it).
    pub controls: Vec<CaptionRect>,
    /// Minimise, maximise and close, drawn by the browser.
    pub buttons: [CaptionRect; 3],
}

/// What a point of the window is, for the OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NcHit {
    /// The browser handles it.
    Client,
    /// Title bar: drag, double-click, system menu.
    Caption,
    /// The maximise button (snap layouts).
    Maximize,
    /// Resize from the top edge.
    Top,
    /// Resize from the top-left corner.
    TopLeft,
    /// Resize from the top-right corner.
    TopRight,
}

/// What point (`x`, `y`) of a client area `width` wide is. `border` is the resize border
/// thickness (px at the window's DPI); a maximised window has no resize border. Only the top
/// edge is ours to classify: the other edges are the standard frame, outside the client.
pub fn classify(
    map: &CaptionMap,
    x: i32,
    y: i32,
    width: u32,
    border: u32,
    maximized: bool,
) -> NcHit {
    if !maximized && y < border.min(64) as i32 {
        let corner = border.saturating_mul(2).min(128) as i32;
        let w = width.min(i32::MAX as u32) as i32;
        return if x < corner {
            NcHit::TopLeft
        } else if x >= w.saturating_sub(corner) {
            NcHit::TopRight
        } else {
            NcHit::Top
        };
    }
    if map.buttons[1].contains(x, y) {
        return NcHit::Maximize;
    }
    if map.buttons[0].contains(x, y) || map.buttons[2].contains(x, y) {
        return NcHit::Client;
    }
    if map.header.contains(x, y) && !map.controls.iter().any(|r| r.contains(x, y)) {
        return NcHit::Caption;
    }
    NcHit::Client
}

/// Something the OS did with the maximise button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionNotice {
    /// The pointer moved onto (`true`) or off (`false`) the maximise button.
    MaximizeHover(bool),
    /// The maximise button was clicked: maximise or restore the window.
    MaximizeClick,
}

/// State shared between the window's message handler and [`CaptionHook`].
pub(crate) struct CaptionShared {
    map: Mutex<CaptionMap>,
    notices: Mutex<Vec<CaptionNotice>>,
    hover: Mutex<bool>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl CaptionShared {
    /// What client point (`x`, `y`) is (see [`classify`]). A map that is being replaced
    /// (locked) counts as all client.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn hit(&self, x: i32, y: i32, width: u32, border: u32, maximized: bool) -> NcHit {
        match self.map.try_lock() {
            Ok(map) => classify(&map, x, y, width, border, maximized),
            Err(_) => NcHit::Client,
        }
    }

    /// Record a notice and wake the event loop.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn notify(&self, n: CaptionNotice) {
        if let CaptionNotice::MaximizeHover(on) = n {
            match self.hover.lock() {
                Ok(mut h) if *h != on => *h = on,
                _ => return,
            }
        }
        if let Ok(mut v) = self.notices.lock() {
            if v.len() < 64 {
                v.push(n);
            }
        }
        (self.wake)();
    }
}

/// The custom caption of one window (see the module docs).
pub struct CaptionHook {
    shared: Arc<CaptionShared>,
}

impl std::fmt::Debug for CaptionHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CaptionHook")
    }
}

impl CaptionHook {
    /// Take over the title bar of window `hwnd` (a Win32 `HWND` as an integer, from the
    /// window's raw handle). Must be called on the thread that created the window; `wake` is
    /// called (on that thread) after each new [`CaptionNotice`]. The hook lives until the
    /// window is destroyed. Fails for a window of another thread or process and on other
    /// systems ([`io::ErrorKind::Unsupported`]).
    pub fn install(hwnd: isize, wake: Box<dyn Fn() + Send + Sync>) -> io::Result<CaptionHook> {
        let shared = Arc::new(CaptionShared {
            map: Mutex::new(CaptionMap::default()),
            notices: Mutex::new(Vec::new()),
            hover: Mutex::new(false),
            wake,
        });
        install_os(hwnd, shared.clone())?;
        Ok(CaptionHook { shared })
    }

    /// Replace the header map (after the chrome's layout changed).
    pub fn set_map(&self, map: CaptionMap) {
        if let Ok(mut m) = self.shared.map.lock() {
            if *m != map {
                *m = map;
            }
        }
    }

    /// The notices since the last call.
    pub fn take_notices(&self) -> Vec<CaptionNotice> {
        self.shared
            .notices
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }
}

#[cfg(windows)]
fn install_os(hwnd: isize, shared: Arc<CaptionShared>) -> io::Result<()> {
    crate::ffi::caption_install(hwnd, shared)
}

#[cfg(not(windows))]
fn install_os(_hwnd: isize, _shared: Arc<CaptionShared>) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the custom caption hook is Windows only",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> CaptionMap {
        CaptionMap {
            header: CaptionRect::new(0, 0, 800, 96),
            controls: vec![CaptionRect::new(300, 8, 200, 32)],
            buttons: [
                CaptionRect::new(662, 0, 46, 48),
                CaptionRect::new(708, 0, 46, 48),
                CaptionRect::new(754, 0, 46, 48),
            ],
        }
    }

    #[test]
    fn header_points_are_classified() {
        let m = map();
        assert_eq!(classify(&m, 100, 20, 800, 8, false), NcHit::Caption);
        assert_eq!(classify(&m, 350, 20, 800, 8, false), NcHit::Client);
        assert_eq!(classify(&m, 720, 20, 800, 8, false), NcHit::Maximize);
        assert_eq!(classify(&m, 670, 20, 800, 8, false), NcHit::Client);
        assert_eq!(classify(&m, 780, 20, 800, 8, false), NcHit::Client);
        assert_eq!(classify(&m, 100, 200, 800, 8, false), NcHit::Client);
        // The top edge resizes, corners included, unless the window is maximised.
        assert_eq!(classify(&m, 400, 2, 800, 8, false), NcHit::Top);
        assert_eq!(classify(&m, 3, 2, 800, 8, false), NcHit::TopLeft);
        assert_eq!(classify(&m, 795, 2, 800, 8, false), NcHit::TopRight);
        assert_eq!(classify(&m, 720, 2, 800, 8, true), NcHit::Maximize);
        assert_eq!(classify(&m, 400, 2, 800, 8, true), NcHit::Caption);
        // An empty map (before the first layout) is all client.
        let empty = CaptionMap::default();
        assert_eq!(classify(&empty, 100, 20, 800, 8, true), NcHit::Client);
    }

    #[test]
    fn hover_notices_only_on_change() {
        let woke = Arc::new(Mutex::new(0));
        let w = woke.clone();
        let shared = CaptionShared {
            map: Mutex::new(map()),
            notices: Mutex::new(Vec::new()),
            hover: Mutex::new(false),
            wake: Box::new(move || *w.lock().unwrap() += 1),
        };
        shared.notify(CaptionNotice::MaximizeHover(true));
        shared.notify(CaptionNotice::MaximizeHover(true));
        shared.notify(CaptionNotice::MaximizeHover(false));
        shared.notify(CaptionNotice::MaximizeClick);
        assert_eq!(*woke.lock().unwrap(), 3);
        assert_eq!(
            *shared.notices.lock().unwrap(),
            vec![
                CaptionNotice::MaximizeHover(true),
                CaptionNotice::MaximizeHover(false),
                CaptionNotice::MaximizeClick
            ]
        );
        assert_eq!(shared.hit(720, 20, 800, 8, false), NcHit::Maximize);
    }
}
