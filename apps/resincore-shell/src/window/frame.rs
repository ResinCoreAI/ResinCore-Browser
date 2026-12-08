//! The window's frame: one header row, no OS title bar (UI rework, the custom caption).
//!
//! - Windows: winit's undecorated window plus `resincore_platform::CaptionHook`, which keeps
//!   the standard resize borders and answers the OS's hit tests from the chrome's layout, so
//!   dragging, double-click, Aero snap, the system menu and the snap-layouts flyout over the
//!   maximise button are the system's own. The chrome draws minimise, maximise and close.
//!   If the hook cannot be installed the window falls back to the OS title bar.
//! - Linux (Wayland and X11): no decorations; the chrome draws the buttons, empty chrome
//!   moves the window ([`resincore_browser::WindowOp::Drag`]) and the window's edges resize
//!   it ([`resize_direction`]). A compositor that insists on server-side decorations keeps
//!   them, and the chrome's buttons then repeat its own.
//! - macOS: a transparent, hidden title bar over a full-size content view; the system's
//!   traffic lights stay, over the left end of the toolbar, which leaves room for them.

use resincore_browser::CaptionStyle;
use resincore_platform::{CaptionHook, CaptionMap, CaptionRect};
use resincore_render::PxRect;
use winit::window::{CursorIcon, ResizeDirection, Window, WindowAttributes};

/// Width of the macOS traffic lights and their margins, in points.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_PT: f64 = 78.0;

/// The resize border inside the window's edges where the window draws its own frame (Linux),
/// in logical px.
const EDGE_PT: f64 = 6.0;

/// The window's attributes for a frame without an OS title bar.
pub(crate) fn attributes(a: WindowAttributes) -> WindowAttributes {
    #[cfg(windows)]
    {
        // Shown once the hook has recomputed the frame (no flash of the old title bar).
        a.with_decorations(false).with_visible(false)
    }
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::WindowAttributesExtMacOS;
        a.with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        a.with_decorations(false)
    }
}

/// The frame of one window: who draws its controls, and the Windows hook.
pub(crate) struct Frame {
    /// What the chrome draws.
    pub(crate) caption: CaptionStyle,
    /// The Windows caption hook.
    pub(crate) hook: Option<CaptionHook>,
}

impl Frame {
    /// Set up the frame of the new `window`; `wake` wakes the event loop (Windows hook).
    pub(crate) fn install(window: &Window, wake: Box<dyn Fn() + Send + Sync>) -> Frame {
        #[cfg(windows)]
        {
            let hook = hwnd(window)
                .ok_or_else(|| std::io::Error::other("no Win32 window handle"))
                .and_then(|h| CaptionHook::install(h, wake));
            window.set_visible(true);
            match hook {
                Ok(hook) => Frame {
                    caption: CaptionStyle::Drawn,
                    hook: Some(hook),
                },
                Err(e) => {
                    eprintln!("resincore: no custom title bar, using the system's: {e}");
                    window.set_decorations(true);
                    Frame {
                        caption: CaptionStyle::Native,
                        hook: None,
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            drop(wake);
            let mut f = Frame {
                caption: CaptionStyle::Drawn,
                hook: None,
            };
            f.rescale(window);
            f
        }
    }

    /// The scale factor changed (the macOS inset is in points).
    pub(crate) fn rescale(&mut self, window: &Window) {
        #[cfg(target_os = "macos")]
        {
            let px = (TRAFFIC_LIGHTS_PT * window.scale_factor()).round();
            self.caption = CaptionStyle::LeftInset(px.clamp(0.0, 1024.0) as u32);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = window;
    }

    /// Whether the window's edges resize it from inside the client area (Linux).
    pub(crate) fn own_edges(&self) -> bool {
        self.caption == CaptionStyle::Drawn && self.hook.is_none() && cfg!(not(windows))
    }

    /// Give the hook the chrome's current header.
    pub(crate) fn set_regions(&self, r: &resincore_browser::CaptionRegions) {
        if let Some(h) = &self.hook {
            h.set_map(caption_map(r));
        }
    }
}

/// The window's `HWND` as an integer.
#[cfg(windows)]
fn hwnd(window: &Window) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

fn rect(r: PxRect) -> CaptionRect {
    CaptionRect::new(r.x, r.y, r.width, r.height)
}

/// The browser's header regions for the platform hook.
pub(crate) fn caption_map(r: &resincore_browser::CaptionRegions) -> CaptionMap {
    CaptionMap {
        header: rect(r.header),
        controls: r.controls.iter().map(|c| rect(*c)).collect(),
        buttons: r.buttons.map(rect),
    }
}

/// The resize border at `scale` (physical px).
pub(crate) fn edge_px(scale: f64) -> u32 {
    (EDGE_PT * scale).round().clamp(1.0, 64.0) as u32
}

/// Which edge or corner of a `width` × `height` window point (`x`, `y`) is on, within
/// `border` px.
pub(crate) fn resize_direction(
    x: f64,
    y: f64,
    width: u32,
    height: u32,
    border: u32,
) -> Option<ResizeDirection> {
    let b = f64::from(border);
    let (w, h) = (f64::from(width), f64::from(height));
    let (west, east) = (x < b, x >= w - b);
    let (north, south) = (y < b, y >= h - b);
    Some(match (north, south, west, east) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (true, _, _, true) => ResizeDirection::NorthEast,
        (_, true, true, _) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::North,
        (_, true, ..) => ResizeDirection::South,
        (_, _, true, _) => ResizeDirection::West,
        (_, _, _, true) => ResizeDirection::East,
        _ => return None,
    })
}

/// The cursor over a resize edge.
pub(crate) fn resize_cursor(d: ResizeDirection) -> CursorIcon {
    match d {
        ResizeDirection::North => CursorIcon::NResize,
        ResizeDirection::South => CursorIcon::SResize,
        ResizeDirection::West => CursorIcon::WResize,
        ResizeDirection::East => CursorIcon::EResize,
        ResizeDirection::NorthWest => CursorIcon::NwResize,
        ResizeDirection::NorthEast => CursorIcon::NeResize,
        ResizeDirection::SouthWest => CursorIcon::SwResize,
        ResizeDirection::SouthEast => CursorIcon::SeResize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_and_corners() {
        let d = |x, y| resize_direction(x, y, 800, 600, 6);
        assert_eq!(d(400.0, 300.0), None);
        assert_eq!(d(2.0, 300.0), Some(ResizeDirection::West));
        assert_eq!(d(797.0, 300.0), Some(ResizeDirection::East));
        assert_eq!(d(400.0, 1.0), Some(ResizeDirection::North));
        assert_eq!(d(400.0, 599.0), Some(ResizeDirection::South));
        assert_eq!(d(1.0, 1.0), Some(ResizeDirection::NorthWest));
        assert_eq!(d(799.0, 599.0), Some(ResizeDirection::SouthEast));
        assert_eq!(edge_px(1.0), 6);
        assert_eq!(edge_px(2.0), 12);
    }

    #[test]
    fn regions_carry_over() {
        let r = resincore_browser::CaptionRegions {
            header: PxRect::new(0, 0, 800, 96),
            controls: vec![PxRect::new(10, 8, 32, 32)],
            buttons: [PxRect::new(662, 0, 46, 48); 3],
        };
        let m = caption_map(&r);
        assert_eq!(m.header, CaptionRect::new(0, 0, 800, 96));
        assert_eq!(m.controls, vec![CaptionRect::new(10, 8, 32, 32)]);
        assert_eq!(m.buttons[2], CaptionRect::new(662, 0, 46, 48));
    }
}
