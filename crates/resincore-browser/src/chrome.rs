//! The browser's own UI (design §5): geometry, hit testing and drawing of the toolbar (back,
//! forward, reload/stop, the address field with its bookmark star, settings), the tab strip under it, the
//! loading indicators, the open-as-https question, the address-bar suggestions, the bars at the
//! bottom (downloads, update), and the pages the browser draws itself ([`PageView`]: new tab,
//! error, crashed, `resincore://` pages).
//!
//! The look is the "fusion" design (`docs/design/ui-rework/`, tabs on top): an amber toolbar
//! with a centred address pill, then a warm tab strip where each tab is a station on a transit
//! line, the active one a white card.
//!
//! Everything is a `DisplayList` of rectangles plus [`UiText`] glyphs, rastered by the same
//! rasterizer as pages, and anti-aliased shapes (rounded rectangles, dots, icons) filled with
//! [`fill_path`]. Geometry is in whole window pixels; outlines in 1/64 px. No floating point
//! decides a pixel.

use resincore_gfx::{Canvas, DisplayList, Item, Path, Rgba, fill_path};
use resincore_render::{PxRect, UiText};

use crate::address::AddressBar;

/// Height of the toolbar at the top of the window (navigation buttons and address pill).
pub const TOOLBAR_H: u32 = 48;
/// Height of the tab strip under the toolbar.
const TABS_H: u32 = 48;
/// Height of all chrome above the page.
pub const CHROME_H: u32 = TOOLBAR_H + TABS_H;
/// Rows to repaint when a tab's loading animation moves: the tabs sit under the toolbar, so
/// this is all of the chrome.
pub const TAB_STRIP_H: u32 = CHROME_H;

const MARGIN: i32 = 8;
const NEW_TAB_W: u32 = 96;
const PINNED_W: u32 = 40;
const MAX_TAB_W: u32 = 220;
const MIN_TAB_W: u32 = 40;
const TAB_Y: i32 = TOOLBAR_H as i32 + 6;
const TAB_H: u32 = 32;
/// Centre row of the transit line under the tabs.
const LINE_Y: i32 = TAB_Y + TAB_H as i32 + 4;
const BUTTON: u32 = 32;
const BUTTON_Y: i32 = 8;
const PILL_H: u32 = 32;
const PILL_MAX_W: u32 = 680;
const PILL_LEFT: i32 = MARGIN + 116;
/// Width of one window button (minimise, maximise, close) at the right end of the toolbar.
pub const WINDOW_BUTTON_W: u32 = 46;

/// The close button's red under the pointer (Windows' own), in both themes.
const CLOSE_RED: Rgba = Rgba::rgb(0xC4, 0x2B, 0x1C);
const AMBER: Rgba = Rgba::rgb(0x8F, 0x4F, 0x0B);
const LINE_GREEN: Rgba = Rgba::rgb(0x1F, 0x7A, 0x35);
const LINE_BLUE: Rgba = Rgba::rgb(0x1F, 0x5F, 0xAE);
const NAVY: Rgba = Rgba::rgb(0x10, 0x30, 0x5A);
const FAVICONS: [Rgba; 6] = [
    AMBER,
    LINE_GREEN,
    LINE_BLUE,
    NAVY,
    Rgba::rgb(0x8A, 0x2C, 0x4A),
    Rgba::rgb(0x5B, 0x4A, 0x9E),
];

/// Light or dark chrome (the window follows the system's setting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    /// White surfaces, dark text, amber accent.
    #[default]
    Light,
    /// Charcoal surfaces, light text, gold accent.
    Dark,
}

impl Theme {
    /// The colours of this theme.
    pub fn palette(self) -> &'static Palette {
        match self {
            Theme::Light => &LIGHT,
            Theme::Dark => &DARK,
        }
    }
}

/// The colours of one theme, by role. Text colours are at least 4.5:1 on the surfaces they
/// sit on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// The toolbar (header row).
    pub toolbar: Rgba,
    /// Icons and text on the toolbar and in the pill.
    pub on_bar: Rgba,
    /// Secondary text on the toolbar and in the pill (the address path, the placeholder).
    pub on_bar_dim: Rgba,
    /// Disabled icons on the toolbar.
    pub on_bar_off: Rgba,
    /// The address pill while not edited.
    pub pill: Rgba,
    /// The "Secure" chip and its text.
    pub chip: Rgba,
    /// Text of the "Secure" chip.
    pub chip_text: Rgba,
    /// The "Not secure" chip.
    pub chip_warn: Rgba,
    /// Text of the "Not secure" chip.
    pub chip_warn_text: Rgba,
    /// Focus ring, progress line, the bookmarked star.
    pub focus: Rgba,
    /// Window buttons under the pointer (not close).
    pub button_hover: Rgba,
    /// The tab strip.
    pub strip: Rgba,
    /// The line under the strip, the top line of bars.
    pub strip_line: Rgba,
    /// Cards: the active tab, the field being edited, panels.
    pub card: Rgba,
    /// Borders of cards.
    pub border: Rgba,
    /// The new-tab button.
    pub new_tab: Rgba,
    /// Text on cards and the strip.
    pub text: Rgba,
    /// Secondary text.
    pub text_dim: Rgba,
    /// Selected text in the address field.
    pub selection: Rgba,
    /// The highlighted suggestion.
    pub highlight: Rgba,
    /// Transit line under unpinned tabs.
    pub line_green: Rgba,
    /// Transit line under pinned tabs.
    pub line_blue: Rgba,
    /// Links and suggestion addresses.
    pub link: Rgba,
    /// Buttons (Open, Retry, Restart) and the loading throbber.
    pub accent: Rgba,
    /// Text on accent buttons.
    pub on_accent: Rgba,
    /// Unlit dots of the throbber.
    pub throbber_off: Rgba,
    /// Resin pouring through a loading tab.
    pub pour: Rgba,
    /// Background of browser pages (new tab, errors).
    pub page: Rgba,
    /// The download bar.
    pub bar: Rgba,
    /// The update bar.
    pub update: Rgba,
    /// Text on the update bar.
    pub on_update: Rgba,
    /// The update bar's button.
    pub update_button: Rgba,
}

/// The light theme: white toolbar, soft grey strip, amber accent.
pub const LIGHT: Palette = Palette {
    toolbar: Rgba::rgb(0xFF, 0xFF, 0xFF),
    on_bar: Rgba::rgb(0x2B, 0x2B, 0x30),
    on_bar_dim: Rgba::rgb(0x62, 0x62, 0x6A),
    on_bar_off: Rgba::rgb(0xB8, 0xB8, 0xBE),
    pill: Rgba::rgb(0xF0, 0xF0, 0xF3),
    chip: Rgba::rgb(0xE3, 0xF2, 0xE6),
    chip_text: Rgba::rgb(0x1A, 0x6B, 0x2E),
    chip_warn: Rgba::rgb(0xFC, 0xE8, 0xE6),
    chip_warn_text: Rgba::rgb(0xA8, 0x23, 0x1A),
    focus: Rgba::rgb(0xC2, 0x6A, 0x0A),
    button_hover: Rgba::rgb(0xEB, 0xEB, 0xEF),
    strip: Rgba::rgb(0xF6, 0xF6, 0xF8),
    strip_line: Rgba::rgb(0xE4, 0xE4, 0xE9),
    card: Rgba::rgb(0xFF, 0xFF, 0xFF),
    border: Rgba::rgb(0xDE, 0xDE, 0xE4),
    new_tab: Rgba::rgb(0xEC, 0xEC, 0xF0),
    text: Rgba::rgb(0x1C, 0x1C, 0x21),
    text_dim: Rgba::rgb(0x5C, 0x5C, 0x64),
    selection: Rgba::rgb(0xFF, 0xE1, 0xB5),
    highlight: Rgba::rgb(0xF2, 0xF2, 0xF5),
    line_green: LINE_GREEN,
    line_blue: LINE_BLUE,
    link: Rgba::rgb(0x1F, 0x5F, 0xAE),
    accent: Rgba::rgb(0xA8, 0x5A, 0x06),
    on_accent: Rgba::rgb(0xFF, 0xFF, 0xFF),
    throbber_off: Rgba::rgb(0xE8, 0xDD, 0xD0),
    pour: Rgba::new(0xC2, 0x6A, 0x0A, 0x22),
    page: Rgba::rgb(0xFA, 0xFA, 0xFB),
    bar: Rgba::rgb(0xF6, 0xF6, 0xF8),
    update: NAVY,
    on_update: Rgba::rgb(0xFF, 0xFF, 0xFF),
    update_button: Rgba::rgb(0xFF, 0xC9, 0x70),
};

/// The dark theme: charcoal surfaces, gold accent.
pub const DARK: Palette = Palette {
    toolbar: Rgba::rgb(0x1F, 0x1F, 0x23),
    on_bar: Rgba::rgb(0xEC, 0xEC, 0xF0),
    on_bar_dim: Rgba::rgb(0xA6, 0xA6, 0xB0),
    on_bar_off: Rgba::rgb(0x5E, 0x5E, 0x66),
    pill: Rgba::rgb(0x2E, 0x2E, 0x34),
    chip: Rgba::rgb(0x1C, 0x3A, 0x25),
    chip_text: Rgba::rgb(0x86, 0xDB, 0x98),
    chip_warn: Rgba::rgb(0x48, 0x1E, 0x1B),
    chip_warn_text: Rgba::rgb(0xFF, 0xB4, 0xAB),
    focus: Rgba::rgb(0xFF, 0xC9, 0x70),
    button_hover: Rgba::rgb(0x36, 0x36, 0x3D),
    strip: Rgba::rgb(0x17, 0x17, 0x1A),
    strip_line: Rgba::rgb(0x2E, 0x2E, 0x34),
    card: Rgba::rgb(0x2C, 0x2C, 0x32),
    border: Rgba::rgb(0x3D, 0x3D, 0x45),
    new_tab: Rgba::rgb(0x26, 0x26, 0x2C),
    text: Rgba::rgb(0xEE, 0xEE, 0xF2),
    text_dim: Rgba::rgb(0xA8, 0xA8, 0xB2),
    selection: Rgba::rgb(0x6E, 0x4B, 0x12),
    highlight: Rgba::rgb(0x38, 0x38, 0x40),
    line_green: Rgba::rgb(0x4C, 0xC3, 0x6C),
    line_blue: Rgba::rgb(0x6F, 0xA8, 0xF0),
    link: Rgba::rgb(0x8C, 0xBA, 0xF7),
    accent: Rgba::rgb(0xFF, 0xC9, 0x70),
    on_accent: Rgba::rgb(0x2A, 0x1E, 0x14),
    throbber_off: Rgba::rgb(0x3D, 0x3D, 0x45),
    pour: Rgba::new(0xFF, 0xC9, 0x70, 0x1E),
    page: Rgba::rgb(0x17, 0x17, 0x1A),
    bar: Rgba::rgb(0x1F, 0x1F, 0x23),
    update: Rgba::rgb(0x17, 0x32, 0x5C),
    on_update: Rgba::rgb(0xFF, 0xFF, 0xFF),
    update_button: Rgba::rgb(0xFF, 0xC9, 0x70),
};

/// Height of one bar at the bottom of the window (downloads, update).
pub const BAR_H: u32 = 40;
/// Height of one row of the address-bar suggestions.
pub const SUGGESTION_H: u32 = 32;

/// Who draws the window's controls, and where the header row must leave room for them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptionStyle {
    /// The OS draws a title bar above the chrome (no window controls in the chrome).
    #[default]
    Native,
    /// No OS title bar: the chrome draws minimise, maximise/restore and close at the right
    /// end of the toolbar, and its empty space moves the window (Windows, Linux).
    Drawn,
    /// No OS title bar, but the OS draws its own buttons over the left end of the toolbar
    /// (macOS traffic lights): keep this many px free there.
    LeftInset(u32),
}

/// The window's header as the OS hit tester needs it (window px): see
/// `Browser::caption_regions`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptionRegions {
    /// The header: the chrome rows at the top of the window.
    pub header: PxRect,
    /// Parts of the header (or hanging below it) that take clicks.
    pub controls: Vec<PxRect>,
    /// Minimise, maximise and close (empty unless the chrome draws them).
    pub buttons: [PxRect; 3],
}

/// One of the window buttons drawn with [`CaptionStyle::Drawn`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowButton {
    /// Minimise.
    Minimize,
    /// Maximise, or restore when maximised.
    Maximize,
    /// Close the window.
    Close,
}

/// One tab as the strip shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabView {
    /// Title (or address) to show.
    pub title: String,
    /// Pinned (narrow, no close button).
    pub pinned: bool,
    /// Loading (throbber instead of the page icon).
    pub loading: bool,
    /// The tab has a page (or error/crash page), not the new-tab page.
    pub has_page: bool,
}

/// What the chrome shows.
#[derive(Clone, Debug)]
pub struct ChromeView<'a> {
    /// Tabs in strip order.
    pub tabs: &'a [TabView],
    /// Index of the active tab.
    pub active: usize,
    /// Back is possible.
    pub can_back: bool,
    /// Forward is possible.
    pub can_forward: bool,
    /// The active tab is loading (stop instead of reload, progress line).
    pub loading: bool,
    /// The address field.
    pub address: &'a AddressBar,
    /// The open-as-https question, as the URL it would open.
    pub prompt: Option<&'a str>,
    /// The line under the question.
    pub prompt_note: &'a str,
    /// The bookmark star: `Some(bookmarked)` when shown.
    pub star: Option<bool>,
    /// Address-bar suggestions `(title, url)` under the field.
    pub suggestions: &'a [(String, String)],
    /// The highlighted suggestion.
    pub suggestion_selected: Option<usize>,
    /// Clock (ms), for the loading animation.
    pub now: u64,
    /// Who draws the window controls.
    pub caption: CaptionStyle,
    /// The window is maximised (the maximise button shows "restore").
    pub maximized: bool,
    /// The window button under the pointer.
    pub hover: Option<WindowButton>,
    /// Light or dark.
    pub theme: Theme,
}

/// Where a point in the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// A tab.
    Tab(usize),
    /// A tab's close button.
    TabClose(usize),
    /// The new-tab button.
    NewTab,
    /// Back.
    Back,
    /// Forward.
    Forward,
    /// Reload or stop.
    Reload,
    /// The address field.
    Address,
    /// The bookmark star at the right end of the address field.
    Star,
    /// The settings button at the right end of the toolbar (`resincore://settings`).
    Settings,
    /// "Open" in the question.
    PromptOpen,
    /// "Cancel" in the question.
    PromptCancel,
    /// Elsewhere on the question box.
    Prompt,
    /// Minimise the window.
    Minimize,
    /// Maximise or restore the window.
    Maximize,
    /// Close the window.
    CloseWindow,
    /// Empty space in the chrome: dragging it moves the window, a double click maximises.
    Caption,
    /// The page area.
    Content,
}

/// Geometry of the chrome for one window width and tab list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Window width.
    pub width: u32,
    /// Tab rectangles in strip order (side by side; each is drawn 2 px in from its edges).
    pub tabs: Vec<PxRect>,
    /// New-tab button.
    pub new_tab: PxRect,
    /// Back button.
    pub back: PxRect,
    /// Forward button.
    pub forward: PxRect,
    /// Reload / stop button.
    pub reload: PxRect,
    /// Address field (the pill).
    pub address: PxRect,
    /// Bookmark star (inside the right end of the address field).
    pub star: PxRect,
    /// Settings button, right of the address field.
    pub settings: PxRect,
    /// Who draws the window controls.
    pub caption: CaptionStyle,
    /// Minimise, maximise and close, at the right end of the toolbar (empty rectangles unless
    /// the caption is [`CaptionStyle::Drawn`]).
    pub window_buttons: [PxRect; 3],
}

fn sat(v: u32) -> i32 {
    v.min(i32::MAX as u32) as i32
}

impl Layout {
    /// Lay out `pinned.len()` tabs (`pinned[i]`: tab `i` is pinned) in a window `width` wide
    /// that has an OS title bar ([`CaptionStyle::Native`]).
    pub fn new(width: u32, pinned: &[bool]) -> Layout {
        Layout::with_caption(width, pinned, CaptionStyle::Native)
    }

    /// As [`Layout::new`], with the window controls of `caption` in the toolbar.
    pub fn with_caption(width: u32, pinned: &[bool], caption: CaptionStyle) -> Layout {
        let n_pinned = pinned.iter().filter(|p| **p).count() as u32;
        let n_normal = pinned.len() as u32 - n_pinned;
        let avail = width
            .saturating_sub(3 * MARGIN as u32 + NEW_TAB_W)
            .saturating_sub(n_pinned.saturating_mul(PINNED_W));
        let normal_w = avail
            .checked_div(n_normal)
            .map_or(MAX_TAB_W, |w| w.clamp(MIN_TAB_W, MAX_TAB_W));
        let mut x = MARGIN;
        let mut tabs = Vec::with_capacity(pinned.len());
        for &p in pinned {
            let w = if p { PINNED_W } else { normal_w };
            tabs.push(PxRect::new(x, TAB_Y, w, TAB_H));
            x = x.saturating_add(sat(w));
        }
        let new_tab = PxRect::new(x.saturating_add(6), TAB_Y + 2, NEW_TAB_W, TAB_H - 4);
        let left = match caption {
            CaptionStyle::LeftInset(n) => sat(n.min(4096)),
            _ => 0,
        };
        let back = PxRect::new(left + MARGIN, BUTTON_Y, BUTTON, BUTTON);
        let forward = PxRect::new(left + MARGIN + 36, BUTTON_Y, BUTTON, BUTTON);
        let reload = PxRect::new(left + MARGIN + 72, BUTTON_Y, BUTTON, BUTTON);
        let mut window_buttons = [PxRect::default(); 3];
        let mut right = sat(width);
        if caption == CaptionStyle::Drawn {
            right = right.saturating_sub(3 * WINDOW_BUTTON_W as i32);
            for (i, b) in window_buttons.iter_mut().enumerate() {
                let x = right + i as i32 * WINDOW_BUTTON_W as i32;
                *b = PxRect::new(x, 0, WINDOW_BUTTON_W, TOOLBAR_H);
            }
        }
        let settings = PxRect::new(right - MARGIN - sat(BUTTON), BUTTON_Y, BUTTON, BUTTON);
        // The pill is centred in the window when it fits, else it fills the room between the
        // navigation buttons and the settings button.
        let (lo, hi) = (left + PILL_LEFT, settings.x - MARGIN);
        let pill_w = ((hi - lo).max(1) as u32).min(PILL_MAX_W);
        let centred = sat(width.saturating_sub(pill_w) / 2);
        let x = centred.min(hi - sat(pill_w)).max(lo);
        let address = PxRect::new(x, BUTTON_Y, pill_w, PILL_H);
        let star = PxRect::new(
            address.x + sat(address.width) - 30,
            BUTTON_Y + 2,
            28,
            PILL_H - 4,
        );
        Layout {
            width,
            tabs,
            new_tab,
            back,
            forward,
            reload,
            address,
            star,
            settings,
            caption,
            window_buttons,
        }
    }

    /// The window button at (`x`, `y`), if any.
    pub fn window_button(&self, x: i32, y: i32) -> Option<WindowButton> {
        const ALL: [WindowButton; 3] = [
            WindowButton::Minimize,
            WindowButton::Maximize,
            WindowButton::Close,
        ];
        let i = self.window_buttons.iter().position(|b| b.contains(x, y))?;
        Some(ALL[i])
    }

    /// The parts of the chrome that take clicks, without the window buttons: tabs, the
    /// new-tab button, navigation, the address field, settings. The rest of the top [`CHROME_H`] rows
    /// moves the window.
    pub fn controls(&self) -> Vec<PxRect> {
        let mut v = self.tabs.clone();
        v.extend([
            self.new_tab,
            self.back,
            self.forward,
            self.reload,
            self.address,
            self.settings,
        ]);
        v
    }

    /// Rows of `n` address-bar suggestions, in a panel hanging just below the pill.
    pub fn suggestion_rows(&self, n: usize) -> Vec<PxRect> {
        let w = self.address.width;
        (0..n)
            .map(|i| {
                let y = TOOLBAR_H as i32 - 4 + (i as i32).saturating_mul(SUGGESTION_H as i32);
                PxRect::new(self.address.x, y, w, SUGGESTION_H)
            })
            .collect()
    }

    /// Close button of tab `i` (`None` for pinned or narrow inactive tabs).
    pub fn close_button(&self, i: usize, pinned: bool, active: bool) -> Option<PxRect> {
        let t = self.tabs.get(i)?;
        if pinned || (t.width < 72 && !active) {
            return None;
        }
        Some(PxRect::new(t.x + sat(t.width) - 26, t.y + 8, 16, 16))
    }

    /// The question box and its two buttons: `(box, open, cancel)`.
    pub fn prompt(&self) -> (PxRect, PxRect, PxRect) {
        let w = self.address.width.min(560);
        let b = PxRect::new(self.address.x, TOOLBAR_H as i32 - 4, w, 84);
        let right = b.x + sat(b.width) - 12;
        let cancel = PxRect::new(right - 80, b.y + 46, 80, 28);
        let open = PxRect::new(right - 80 - 8 - 80, b.y + 46, 80, 28);
        (b, open, cancel)
    }

    /// What is at window point (`x`, `y`) px. `pinned` and `active` as for [`Layout::new`].
    pub fn hit(&self, x: i32, y: i32, pinned: &[bool], active: usize, prompt: bool) -> Hit {
        if prompt {
            let (b, open, cancel) = self.prompt();
            if open.contains(x, y) {
                return Hit::PromptOpen;
            }
            if cancel.contains(x, y) {
                return Hit::PromptCancel;
            }
            if b.contains(x, y) {
                return Hit::Prompt;
            }
        }
        if y >= CHROME_H as i32 {
            return Hit::Content;
        }
        match self.window_button(x, y) {
            Some(WindowButton::Minimize) => return Hit::Minimize,
            Some(WindowButton::Maximize) => return Hit::Maximize,
            Some(WindowButton::Close) => return Hit::CloseWindow,
            None => {}
        }
        for (i, t) in self.tabs.iter().enumerate() {
            let p = pinned.get(i).copied().unwrap_or(false);
            if self
                .close_button(i, p, i == active)
                .is_some_and(|c| c.contains(x, y))
            {
                return Hit::TabClose(i);
            }
            if t.contains(x, y) {
                return Hit::Tab(i);
            }
        }
        let checks = [
            (self.new_tab, Hit::NewTab),
            (self.back, Hit::Back),
            (self.forward, Hit::Forward),
            (self.reload, Hit::Reload),
            (self.star, Hit::Star),
            (self.address, Hit::Address),
            (self.settings, Hit::Settings),
        ];
        checks
            .iter()
            .find(|(r, _)| r.contains(x, y))
            .map_or(Hit::Caption, |(_, h)| *h)
    }

    /// Index a dragged tab should move to when the pointer is at `x`.
    pub fn slot_at(&self, x: i32) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| x >= t.x && x < t.x + sat(t.width))
    }
}

/// The text drawers of the chrome.
pub struct Fonts {
    /// 12 px: chips, notes.
    pub small: UiText,
    /// 13 px: tab titles, buttons.
    pub tab: UiText,
    /// 14 px: address field, body text of browser pages.
    pub text: UiText,
    /// 20 px: headings of browser pages.
    pub big: UiText,
}

impl std::fmt::Debug for Fonts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Fonts")
    }
}

impl Fonts {
    /// The chrome's four sizes.
    pub fn new() -> Fonts {
        Fonts {
            small: UiText::new(12),
            tab: UiText::new(13),
            text: UiText::new(14),
            big: UiText::new(20),
        }
    }
}

impl Default for Fonts {
    fn default() -> Self {
        Fonts::new()
    }
}

fn fill(list: &mut DisplayList, r: PxRect, color: Rgba) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    list.items.push(Item::FillRect {
        rect: r.to_units(),
        color,
    });
}

fn inset(r: PxRect, d: i32) -> PxRect {
    let d2 = (2 * d).max(0) as u32;
    PxRect::new(
        r.x + d,
        r.y + d,
        r.width.saturating_sub(d2),
        r.height.saturating_sub(d2),
    )
}

/// Top of a line of `text` centred vertically in `r`.
fn line_top(text: &UiText, r: PxRect) -> i32 {
    r.y + (r.height.saturating_sub(text.line_height()) / 2) as i32
}

/// Draw `s` centred in `r`.
fn centred_text(list: &mut DisplayList, font: &UiText, r: PxRect, s: &str, color: Rgba) {
    let w = sat(font.advance(s));
    let x = r.x + (sat(r.width) - w) / 2;
    font.draw(list, x, line_top(font, r), s, color);
}

/// `(cos, sin) × 1024` of 16 angles, 22.5° apart (y down: index 4 points down).
const CIRCLE: [(i32, i32); 16] = [
    (1024, 0),
    (946, 392),
    (724, 724),
    (392, 946),
    (0, 1024),
    (-392, 946),
    (-724, 724),
    (-946, 392),
    (-1024, 0),
    (-946, -392),
    (-724, -724),
    (-392, -946),
    (0, -1024),
    (392, -946),
    (724, -724),
    (946, -392),
];

/// A polygon around (`cx`, `cy`) px with points in 1/64 px offsets.
fn polygon(cx: i32, cy: i32, pts: &[(i32, i32)]) -> Path {
    let mut p = Path::new();
    let (ox, oy) = (cx.saturating_mul(64), cy.saturating_mul(64));
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i == 0 {
            p.move_to(ox + x, oy + y);
        } else {
            p.line_to(ox + x, oy + y);
        }
    }
    p.close();
    p
}

/// A rectangle with corners rounded to `radius` px (at most half the shorter side).
fn round_rect(canvas: &mut Canvas, r: PxRect, radius: u32, color: Rgba, clip: resincore_gfx::Rect) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    let (x0, y0) = (r.x.saturating_mul(64), r.y.saturating_mul(64));
    let x1 = x0.saturating_add(sat(r.width).saturating_mul(64));
    let y1 = y0.saturating_add(sat(r.height).saturating_mul(64));
    let k = sat(radius.min(r.width / 2).min(r.height / 2)).saturating_mul(64);
    let mut p = Path::new();
    p.move_to(x0 + k, y0);
    p.line_to(x1 - k, y0);
    p.quad_to(x1, y0, x1, y0 + k);
    p.line_to(x1, y1 - k);
    p.quad_to(x1, y1, x1 - k, y1);
    p.line_to(x0 + k, y1);
    p.quad_to(x0, y1, x0, y1 - k);
    p.line_to(x0, y0 + k);
    p.quad_to(x0, y0, x0 + k, y0);
    p.close();
    fill_path(canvas, &p, color, clip);
}

/// A filled circle of radius `r` (1/64 px) around (`cx`, `cy`) px.
fn disc(canvas: &mut Canvas, cx: i32, cy: i32, r: i32, color: Rgba, clip: resincore_gfx::Rect) {
    let pts: Vec<(i32, i32)> = CIRCLE
        .iter()
        .map(|&(c, s)| (c * r / 1024, s * r / 1024))
        .collect();
    fill_path(canvas, &polygon(cx, cy, &pts), color, clip);
}

fn centre(r: PxRect) -> (i32, i32) {
    (r.x + sat(r.width) / 2, r.y + sat(r.height) / 2)
}

/// A left (`dir = -1`) or right (`dir = 1`) arrow centred in `r`.
fn arrow(canvas: &mut Canvas, r: PxRect, dir: i32, color: Rgba, clip: resincore_gfx::Rect) {
    let (cx, cy) = centre(r);
    let pts: Vec<(i32, i32)> = [
        (-448, 0),
        (-64, -384),
        (-64, -96),
        (448, -96),
        (448, 96),
        (-64, 96),
        (-64, 384),
    ]
    .iter()
    .map(|&(x, y)| (x * -dir, y))
    .collect();
    fill_path(canvas, &polygon(cx, cy, &pts), color, clip);
}

/// An × of half-size `half` (1/64 px) and stroke half-width `w` centred in `r`.
fn cross(
    canvas: &mut Canvas,
    r: PxRect,
    half: i32,
    w: i32,
    color: Rgba,
    clip: resincore_gfx::Rect,
) {
    let (cx, cy) = centre(r);
    let a = [
        (-half - w, -half + w),
        (-half + w, -half - w),
        (half + w, half - w),
        (half - w, half + w),
    ];
    let b: Vec<(i32, i32)> = a.iter().map(|&(x, y)| (-x, y)).collect();
    fill_path(canvas, &polygon(cx, cy, &a), color, clip);
    fill_path(canvas, &polygon(cx, cy, &b), color, clip);
}

/// A circular arrow (reload) centred in `r`.
fn reload_icon(canvas: &mut Canvas, r: PxRect, color: Rgba, clip: resincore_gfx::Rect) {
    let (cx, cy) = centre(r);
    let (outer, inner) = (7 * 64, 5 * 64);
    let mut pts = Vec::with_capacity(32);
    // Arc from 45° round to 360° (gap at the upper right), outer edge then inner edge back.
    for &(c, s) in CIRCLE.iter().skip(2) {
        pts.push((c * outer / 1024, s * outer / 1024));
    }
    pts.push((outer, 0));
    pts.push((inner, 0));
    for &(c, s) in CIRCLE.iter().skip(2).rev() {
        pts.push((c * inner / 1024, s * inner / 1024));
    }
    fill_path(canvas, &polygon(cx, cy, &pts), color, clip);
    // Arrow head at the gap's upper end (angle 0 = right), pointing up.
    let head = [(4 * 64, 64), (8 * 64 + 32, 64), (6 * 64 + 16, -4 * 64)];
    fill_path(canvas, &polygon(cx, cy, &head), color, clip);
}

/// The loading throbber: 8 dots on a circle, three lit, turning with `now`.
fn throbber(list: &mut DisplayList, cx: i32, cy: i32, now: u64, p: &Palette) {
    let phase = ((now / 100) % 8) as usize;
    for i in 0..8usize {
        let (c, s) = CIRCLE[i * 2];
        let x = cx + c * 6 / 1024;
        let y = cy + s * 6 / 1024;
        let lit = (phase + 8 - i) % 8 < 3;
        fill(
            list,
            PxRect::new(x - 1, y - 1, 3, 3),
            if lit { p.accent } else { p.throbber_off },
        );
    }
}

/// An indeterminate sweep: the part `[x0, x1)` of `0..span` lit at time `now`.
fn sweep(now: u64, span: u32, per_px_ms: u64) -> Option<(i32, i32)> {
    let w = i64::from(span.max(1));
    let seg = (w / 3).max(1);
    let pos = (now / per_px_ms.max(1)) as i64 % (w + seg) - seg;
    let (x0, x1) = (pos.max(0), (pos + seg).min(w));
    (x1 > x0).then_some((x0 as i32, x1 as i32))
}

/// Leading Thai vowels, written before the consonant they follow in speech.
const LEADING_VOWELS: [char; 5] = ['เ', 'แ', 'โ', 'ใ', 'ไ'];

/// The letter on a tab's icon: the first letter of its title (of the host for an address).
fn initial(title: &str) -> Option<char> {
    let t = title.trim();
    let t = t.split_once("://").map_or(t, |(_, rest)| rest);
    let t = t.strip_prefix("www.").unwrap_or(t);
    t.chars()
        .find(|c| c.is_alphanumeric() && !LEADING_VOWELS.contains(c))
        .map(|c| c.to_uppercase().next().unwrap_or(c))
}

/// A steady colour for a tab's icon, from its title.
fn icon_color(title: &str) -> Rgba {
    let h = title
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    FAVICONS[(h % FAVICONS.len() as u32) as usize]
}

/// Where a tab is drawn: its slot, 2 px in from each side.
fn tab_card(r: PxRect) -> PxRect {
    PxRect::new(r.x + 2, r.y, r.width.saturating_sub(4), r.height)
}

/// The 16 px icon square of a tab.
fn tab_icon(r: PxRect, pinned: bool) -> PxRect {
    let card = tab_card(r);
    let x = if pinned {
        card.x + (sat(card.width) - 16) / 2
    } else {
        card.x + 10
    };
    PxRect::new(x, card.y + (sat(card.height) - 16) / 2, 16, 16)
}

/// The address split for showing while not edited: `(security, host, rest)`. Security is
/// `Some(true)` for https, `Some(false)` for plain http, `None` for anything else.
fn address_parts(text: &str) -> (Option<bool>, &str, &str) {
    let (secure, rest) = if let Some(r) = text.strip_prefix("https://") {
        (Some(true), r)
    } else if let Some(r) = text.strip_prefix("http://") {
        (Some(false), r)
    } else {
        return (None, text, "");
    };
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    (secure, host, if path == "/" { "" } else { path })
}

/// The security chip at the left of the pill while not edited: rectangle and label.
fn security_chip(field: PxRect, secure: bool, font: &UiText) -> (PxRect, &'static str) {
    let label = if secure { "Secure" } else { "Not secure" };
    let lock = if secure { 14 } else { 0 };
    let w = font.advance(label).saturating_add(20 + lock);
    (
        PxRect::new(field.x + 5, field.y + 5, w, field.height - 10),
        label,
    )
}

/// Draw the chrome (the top [`CHROME_H`] rows, plus the question box or suggestions if shown)
/// into `canvas`, only inside `clip`.
pub fn draw_chrome(canvas: &mut Canvas, view: &ChromeView<'_>, fonts: &mut Fonts, clip: PxRect) {
    let p = view.theme.palette();
    let width = canvas.width;
    let pinned: Vec<bool> = view.tabs.iter().map(|t| t.pinned).collect();
    let layout = Layout::with_caption(width, &pinned, view.caption);
    let units = clip.to_units();
    let a = view.address;
    let star = view.star.filter(|_| !a.focused);
    let parts = (!a.focused && !a.text.is_empty()).then(|| address_parts(&a.text));
    let chip = parts
        .and_then(|(s, _, _)| s)
        .map(|s| security_chip(layout.address, s, &fonts.small));

    // 1. Flat backgrounds: toolbar, strip, the transit line.
    let mut list = DisplayList::default();
    fill(&mut list, PxRect::new(0, 0, width, TOOLBAR_H), p.toolbar);
    fill(
        &mut list,
        PxRect::new(0, TOOLBAR_H as i32, width, TABS_H - 1),
        p.strip,
    );
    fill(
        &mut list,
        PxRect::new(0, CHROME_H as i32 - 1, width, 1),
        p.strip_line,
    );
    if view.loading {
        // An indeterminate accent line sweeping along the bottom of the toolbar.
        if let Some((x0, x1)) = sweep(view.now, width, 4) {
            fill(
                &mut list,
                PxRect::new(x0, TOOLBAR_H as i32 - 3, (x1 - x0) as u32, 3),
                p.focus,
            );
        }
    }
    if let Some(h) = view.hover {
        let (i, color) = match h {
            WindowButton::Minimize => (0, p.button_hover),
            WindowButton::Maximize => (1, p.button_hover),
            WindowButton::Close => (2, CLOSE_RED),
        };
        fill(&mut list, layout.window_buttons[i], color);
    }
    let stations: Vec<i32> = layout
        .tabs
        .iter()
        .zip(&pinned)
        .map(|(r, &p)| centre(tab_icon(*r, p)).0)
        .collect();
    if let (Some(&first), Some(_)) = (stations.first(), stations.last()) {
        let end = centre(layout.new_tab).0.min(sat(width) - MARGIN);
        let split = pinned
            .iter()
            .rposition(|p| *p)
            .map_or(first, |i| stations.get(i + 1).copied().unwrap_or(end));
        fill(
            &mut list,
            PxRect::new(first, LINE_Y - 1, (split - first).max(0) as u32, 2),
            p.line_blue,
        );
        fill(
            &mut list,
            PxRect::new(split, LINE_Y - 1, (end - split).max(0) as u32, 2),
            p.line_green,
        );
    }
    fonts.small.raster(&list, canvas, clip);

    // 2. Shapes: the pill, the tab cards, icon squares, the new-tab button, stations.
    let field = layout.address;
    if a.focused {
        round_rect(canvas, field, PILL_H / 2, p.focus, units);
        round_rect(canvas, inset(field, 2), PILL_H / 2 - 2, p.card, units);
    } else {
        round_rect(canvas, field, PILL_H / 2, p.pill, units);
    }
    if let Some((c, label)) = chip {
        let bg = if label == "Secure" {
            p.chip
        } else {
            p.chip_warn
        };
        round_rect(canvas, c, c.height / 2, bg, units);
    }
    for (i, (tab, r)) in view.tabs.iter().zip(&layout.tabs).enumerate() {
        if i == view.active {
            let card = tab_card(*r);
            round_rect(canvas, card, 8, p.border, units);
            round_rect(canvas, inset(card, 1), 7, p.card, units);
        }
        if !tab.loading {
            let icon = tab_icon(*r, tab.pinned);
            let color = if tab.has_page {
                icon_color(&tab.title)
            } else {
                p.accent
            };
            round_rect(canvas, icon, 4, color, units);
        }
    }
    round_rect(canvas, layout.new_tab, 8, p.new_tab, units);
    for (i, (&x, &pin)) in stations.iter().zip(&pinned).enumerate() {
        let color = if pin { p.line_blue } else { p.line_green };
        if i == view.active {
            disc(canvas, x, LINE_Y, 5 * 64, color, units);
            disc(canvas, x, LINE_Y, 5 * 32, p.card, units);
        } else {
            disc(canvas, x, LINE_Y, 3 * 64, color, units);
        }
    }

    // 3. Text and small flat marks.
    let mut list = DisplayList::default();
    for (i, (tab, r)) in view.tabs.iter().zip(&layout.tabs).enumerate() {
        let active = i == view.active;
        let card = tab_card(*r);
        let icon = tab_icon(*r, tab.pinned);
        if tab.loading {
            // Resin pouring through the tab, and a throbber in place of the icon.
            let inner = PxRect::new(card.x + 4, card.y + 4, card.width.saturating_sub(8), 24);
            if let Some((x0, x1)) = sweep(view.now, inner.width, 3) {
                fill(
                    &mut list,
                    PxRect::new(inner.x + x0, inner.y, (x1 - x0) as u32, inner.height),
                    p.pour,
                );
            }
            let (cx, cy) = centre(icon);
            throbber(&mut list, cx, cy, view.now, p);
        } else if !tab.has_page {
            let (cx, cy) = centre(icon);
            fill(&mut list, PxRect::new(cx - 4, cy - 1, 8, 2), p.on_accent);
            fill(&mut list, PxRect::new(cx - 1, cy - 4, 2, 8), p.on_accent);
        } else if let Some(c) = initial(&tab.title) {
            let mut buf = [0u8; 4];
            centred_text(
                &mut list,
                &fonts.small,
                icon,
                c.encode_utf8(&mut buf),
                Rgba::WHITE,
            );
        }
        if !tab.pinned {
            let close = layout.close_button(i, false, active);
            let right = close.map_or(card.x + sat(card.width) - 8, |c| c.x - 4);
            let text_x = icon.x + 16 + 8;
            let text_box = PxRect::new(text_x, card.y, (right - text_x).max(0) as u32, card.height);
            list.items.push(Item::PushClip {
                rect: text_box.to_units(),
            });
            let color = if active { p.text } else { p.text_dim };
            let top = line_top(&fonts.tab, card);
            fonts.tab.draw(&mut list, text_x, top, &tab.title, color);
            list.items.push(Item::PopClip);
        }
    }
    // New-tab button: a plus and its label.
    let nt = layout.new_tab;
    let (px, py) = (nt.x + 16, centre(nt).1);
    fill(&mut list, PxRect::new(px - 5, py - 1, 10, 2), p.text);
    fill(&mut list, PxRect::new(px - 1, py - 5, 2, 10), p.text);
    let label_box = PxRect::new(nt.x + 28, nt.y, nt.width.saturating_sub(34), nt.height);
    list.items.push(Item::PushClip {
        rect: label_box.to_units(),
    });
    let top = line_top(&fonts.tab, nt);
    fonts
        .tab
        .draw(&mut list, label_box.x, top, "New tab", p.text);
    list.items.push(Item::PopClip);
    draw_address(&mut list, &layout, view, parts, chip, fonts, p);
    window_glyphs(&mut list, &layout, view.maximized, p);
    fonts.small.raster(&list, canvas, clip);

    // 4. Icons on top.
    let on = |enabled: bool| if enabled { p.on_bar } else { p.on_bar_off };
    arrow(canvas, layout.back, -1, on(view.can_back), units);
    arrow(canvas, layout.forward, 1, on(view.can_forward), units);
    if view.loading {
        cross(canvas, layout.reload, 5 * 64, 64, p.on_bar, units);
    } else {
        reload_icon(canvas, layout.reload, p.on_bar, units);
    }
    for (i, tab) in view.tabs.iter().enumerate() {
        if let Some(c) = layout.close_button(i, tab.pinned, i == view.active) {
            cross(canvas, c, 4 * 64, 48, p.text_dim, units);
        }
    }
    if let Some(on) = star {
        star_icon(canvas, layout.star, on, units, p);
    }
    settings_icon(canvas, layout.settings, p.on_bar, units);
    let close = layout.window_buttons[2];
    if close.width > 0 {
        // White on the red of the close button under the pointer.
        let glyph = if view.hover == Some(WindowButton::Close) {
            Rgba::WHITE
        } else {
            p.on_bar
        };
        cross(canvas, close, 5 * 64, 40, glyph, units);
    }

    if let Some(url) = view.prompt {
        draw_prompt(canvas, &layout, url, view.prompt_note, fonts, clip, p);
    } else if !view.suggestions.is_empty() && a.focused {
        draw_suggestions(canvas, &layout, view, fonts, clip);
    }
}

/// The settings button: three sliders (a line with a knob each), 16 px wide.
fn settings_icon(canvas: &mut Canvas, r: PxRect, color: Rgba, clip: resincore_gfx::Rect) {
    let (cx, cy) = centre(r);
    for (dy, knob) in [(-5, 4), (0, -3), (5, 1)] {
        round_rect(
            canvas,
            PxRect::new(cx - 8, cy + dy - 1, 16, 2),
            1,
            color,
            clip,
        );
        disc(canvas, cx + knob, cy + dy, 3 * 64, color, clip);
    }
}

/// Minimise (a dash) and maximise (a square) or restore (two squares), 10 px, 1 px lines.
fn window_glyphs(list: &mut DisplayList, layout: &Layout, maximized: bool, p: &Palette) {
    let [min, max, _] = layout.window_buttons;
    if min.width == 0 {
        return;
    }
    let (cx, cy) = centre(min);
    fill(list, PxRect::new(cx - 5, cy, 10, 1), p.on_bar);
    let (cx, cy) = centre(max);
    let square = |list: &mut DisplayList, x: i32, y: i32, s: u32| {
        fill(list, PxRect::new(x, y, s, 1), p.on_bar);
        fill(list, PxRect::new(x, y + sat(s) - 1, s, 1), p.on_bar);
        fill(list, PxRect::new(x, y, 1, s), p.on_bar);
        fill(list, PxRect::new(x + sat(s) - 1, y, 1, s), p.on_bar);
    };
    if maximized {
        // The back square shows only above and right of the front one.
        fill(list, PxRect::new(cx - 3, cy - 5, 8, 1), p.on_bar);
        fill(list, PxRect::new(cx + 4, cy - 5, 1, 8), p.on_bar);
        square(list, cx - 5, cy - 3, 8);
    } else {
        square(list, cx - 5, cy - 5, 10);
    }
}

/// `(cos, sin) × 1024` of the ten points of a star, from the top, clockwise (y down).
const STAR: [(i32, i32); 10] = [
    (0, -1024),
    (602, -828),
    (974, -316),
    (974, 316),
    (602, 828),
    (0, 1024),
    (-602, 828),
    (-974, 316),
    (-974, -316),
    (-602, -828),
];

/// Star points around the centre: outer radius `r` (1/64 px), inner radius 40% of it.
fn star_points(r: i32) -> Vec<(i32, i32)> {
    STAR.iter()
        .enumerate()
        .map(|(i, &(c, s))| {
            let rr = if i % 2 == 0 { r } else { r * 2 / 5 };
            (c * rr / 1024, s * rr / 1024)
        })
        .collect()
}

/// The bookmark star centred in `r`: filled gold when `on`, an outline otherwise.
fn star_icon(canvas: &mut Canvas, r: PxRect, on: bool, clip: resincore_gfx::Rect, p: &Palette) {
    let (cx, cy) = centre(r);
    if on {
        fill_path(
            canvas,
            &polygon(cx, cy, &star_points(8 * 64)),
            p.focus,
            clip,
        );
    } else {
        fill_path(
            canvas,
            &polygon(cx, cy, &star_points(8 * 64)),
            p.on_bar,
            clip,
        );
        fill_path(canvas, &polygon(cx, cy, &star_points(5 * 64)), p.pill, clip);
    }
}

fn draw_suggestions(
    canvas: &mut Canvas,
    layout: &Layout,
    view: &ChromeView<'_>,
    fonts: &mut Fonts,
    clip: PxRect,
) {
    let p = view.theme.palette();
    let rows = layout.suggestion_rows(view.suggestions.len());
    let units = clip.to_units();
    if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        let all = PxRect::new(
            first.x,
            first.y,
            first.width,
            (last.y + sat(last.height) - first.y).max(0) as u32,
        );
        round_rect(canvas, all, 10, p.border, units);
        round_rect(canvas, inset(all, 1), 9, p.card, units);
    }
    if let Some(r) = view.suggestion_selected.and_then(|i| rows.get(i)) {
        round_rect(canvas, inset(*r, 4), 6, p.highlight, units);
    }
    let mut list = DisplayList::default();
    for (r, (title, url)) in rows.iter().zip(view.suggestions) {
        let text_box = PxRect::new(r.x + 16, r.y, r.width.saturating_sub(32), r.height);
        list.items.push(Item::PushClip {
            rect: text_box.to_units(),
        });
        let top = line_top(&fonts.text, *r);
        let mut x = text_box.x;
        if !title.is_empty() {
            fonts.text.draw(&mut list, x, top, title, p.text);
            x = x.saturating_add(sat(fonts.text.advance(title)) + 12);
        }
        fonts.text.draw(&mut list, x, top, url, p.link);
        list.items.push(Item::PopClip);
    }
    fonts.small.raster(&list, canvas, clip);
}

/// The text inside the pill. Being edited: the whole address, left-aligned, with caret and
/// selection. Otherwise: the security chip, then the host bright and the rest dim, centred
/// when it fits.
fn draw_address(
    list: &mut DisplayList,
    layout: &Layout,
    view: &ChromeView<'_>,
    parts: Option<(Option<bool>, &str, &str)>,
    chip: Option<(PxRect, &'static str)>,
    fonts: &Fonts,
    p: &Palette,
) {
    let a = view.address;
    let star = view.star.is_some() && !a.focused;
    let field = layout.address;
    let text = &fonts.text;
    let star_w = if star { 30 } else { 0 };
    let top = line_top(text, field);
    if let Some((c, label)) = chip {
        let secure = label == "Secure";
        let (lx, ly) = (c.x + 10, c.y + sat(c.height) / 2 - 5);
        if secure {
            // A padlock: shackle over a body.
            fill(list, PxRect::new(lx + 2, ly, 4, 1), p.chip_text);
            fill(list, PxRect::new(lx + 1, ly + 1, 1, 3), p.chip_text);
            fill(list, PxRect::new(lx + 6, ly + 1, 1, 3), p.chip_text);
            fill(list, PxRect::new(lx, ly + 4, 8, 6), p.chip_text);
        }
        let tx = c.x + 10 + if secure { 14 } else { 0 };
        let color = if secure {
            p.chip_text
        } else {
            p.chip_warn_text
        };
        fonts
            .small
            .draw(list, tx, line_top(&fonts.small, c), label, color);
    }
    let left = chip.map_or(field.x + 16, |(c, _)| c.x + sat(c.width) + 10);
    let right = field.x + sat(field.width) - 16 - star_w;
    let text_box = PxRect::new(left, field.y, (right - left).max(0) as u32, field.height);
    list.items.push(Item::PushClip {
        rect: text_box.to_units(),
    });
    match parts {
        Some((_, host, rest)) => {
            let (hw, rw) = (text.advance(host), text.advance(rest));
            let total = sat(hw.saturating_add(rw));
            let centred = field.x + (sat(field.width) - total) / 2;
            let x = if centred >= left && centred + total <= right {
                centred
            } else {
                left
            };
            text.draw(list, x, top, host, p.on_bar);
            text.draw(list, x + sat(hw), top, rest, p.on_bar_dim);
        }
        None if !a.focused => {
            text.draw(
                list,
                left,
                top,
                "Type a web address · พิมพ์ที่อยู่เว็บ",
                p.on_bar_dim,
            );
        }
        None => {
            let caret_x = text.advance(a.text.get(..a.cursor).unwrap_or(&a.text));
            let shift = caret_x.saturating_sub(text_box.width.saturating_sub(2));
            let x = left.saturating_sub(sat(shift));
            let lh = text.line_height();
            if a.all_selected && !a.text.is_empty() {
                fill(
                    list,
                    PxRect::new(x, top, text.advance(&a.text), lh),
                    p.selection,
                );
            }
            text.draw(list, x, top, &a.text, p.text);
            fill(list, PxRect::new(x + sat(caret_x), top, 1, lh), p.text);
        }
    }
    list.items.push(Item::PopClip);
}

fn draw_prompt(
    canvas: &mut Canvas,
    layout: &Layout,
    url: &str,
    note: &str,
    fonts: &mut Fonts,
    clip: PxRect,
    p: &Palette,
) {
    let (b, open, cancel) = layout.prompt();
    let units = clip.to_units();
    round_rect(canvas, b, 10, p.border, units);
    round_rect(canvas, inset(b, 1), 9, p.card, units);
    round_rect(canvas, open, 6, p.accent, units);
    round_rect(canvas, cancel, 6, p.border, units);
    round_rect(canvas, inset(cancel, 1), 5, p.card, units);
    let mut list = DisplayList::default();
    let inner = PxRect::new(b.x + 16, b.y + 10, b.width.saturating_sub(32), 40);
    list.items.push(Item::PushClip {
        rect: inner.to_units(),
    });
    let question = format!("Open {url} ?");
    fonts
        .text
        .draw(&mut list, inner.x, inner.y, &question, p.text);
    fonts
        .small
        .draw(&mut list, inner.x, inner.y + 20, note, p.text_dim);
    list.items.push(Item::PopClip);
    centred_text(&mut list, &fonts.tab, open, "Open", p.on_accent);
    centred_text(&mut list, &fonts.tab, cancel, "Cancel", p.text);
    fonts.small.raster(&list, canvas, clip);
}

/// How a line of a browser page looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineStyle {
    /// The heading (20 px).
    Heading,
    /// Body text.
    Text,
    /// Secondary text.
    Dim,
    /// A link (blue, clickable).
    Link,
    /// A button.
    Button,
}

/// What clicking a line of a browser page does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageAction {
    /// Open this URL in the tab.
    Open(String),
    /// Reload the tab.
    Reload,
    /// Show the downloads folder (a system request).
    OpenDownloadsFolder,
    /// Use the search engine with this id (`resincore://settings`).
    SetSearchEngine(String),
    /// Type a custom search engine in the address bar (`resincore://settings`).
    EnterCustomSearch,
}

/// One line of a browser page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLine {
    /// Text.
    pub text: String,
    /// Look.
    pub style: LineStyle,
    /// What a click does.
    pub action: Option<PageAction>,
}

impl PageLine {
    /// A line without an action.
    pub fn new(style: LineStyle, text: &str) -> PageLine {
        PageLine {
            text: text.to_owned(),
            style,
            action: None,
        }
    }

    /// A clickable line.
    pub fn action(style: LineStyle, text: &str, action: PageAction) -> PageLine {
        PageLine {
            text: text.to_owned(),
            style,
            action: Some(action),
        }
    }
}

/// A page the browser draws itself in the content area (new tab, error, crash, `resincore://`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageView {
    /// White background (`about:blank`, a tab waiting for its page) instead of grey.
    pub white: bool,
    /// Lines from the top.
    pub lines: Vec<PageLine>,
    /// The line with the keyboard focus ring (one with an action).
    pub focused: Option<usize>,
}

/// Where each line of `page` goes in content area `area` (in order).
pub fn page_rects(fonts: &Fonts, area: PxRect, page: &PageView) -> Vec<PxRect> {
    let x = area.x + 48;
    let mut y = area.y + 48;
    let mut out = Vec::with_capacity(page.lines.len());
    for l in &page.lines {
        let (font, gap) = match l.style {
            LineStyle::Heading => (&fonts.big, 12),
            LineStyle::Button => (&fonts.text, 10),
            _ => (&fonts.text, 6),
        };
        let w = font.advance(&l.text);
        let r = if l.style == LineStyle::Button {
            PxRect::new(x, y, w.saturating_add(32), 34)
        } else {
            PxRect::new(x, y, w, font.line_height())
        };
        y = y.saturating_add(sat(r.height)).saturating_add(gap);
        out.push(r);
    }
    out
}

/// Draw a browser page into `area` of `canvas`, only inside `clip`.
pub fn draw_page(
    canvas: &mut Canvas,
    area: PxRect,
    page: &PageView,
    fonts: &mut Fonts,
    clip: PxRect,
    theme: Theme,
) {
    let p = theme.palette();
    let mut list = DisplayList::default();
    fill(
        &mut list,
        area,
        if page.white { Rgba::WHITE } else { p.page },
    );
    fonts.small.raster(&list, canvas, clip);
    let rects = page_rects(fonts, area, page);
    let units = clip.to_units();
    if let Some(r) = page.focused.and_then(|i| rects.get(i)) {
        // The focus ring: 2 px of the focus colour around the line.
        let ring = PxRect::new(r.x - 6, r.y - 4, r.width.saturating_add(12), r.height + 8);
        if ring.y + sat(ring.height) <= area.y + sat(area.height) {
            round_rect(canvas, ring, 8, p.focus, units);
            let bg = if page.white { Rgba::WHITE } else { p.page };
            round_rect(canvas, inset(ring, 2), 6, bg, units);
        }
    }
    for (l, r) in page.lines.iter().zip(&rects) {
        if l.style == LineStyle::Button && r.y + sat(r.height) <= area.y + sat(area.height) {
            round_rect(canvas, *r, 8, p.accent, units);
        }
    }
    let mut list = DisplayList::default();
    list.items.push(Item::PushClip {
        rect: area.to_units(),
    });
    for (l, r) in page.lines.iter().zip(&rects) {
        match l.style {
            LineStyle::Heading => fonts.big.draw(&mut list, r.x, r.y, &l.text, p.text),
            LineStyle::Text => fonts.text.draw(&mut list, r.x, r.y, &l.text, p.text),
            LineStyle::Dim => fonts.text.draw(&mut list, r.x, r.y, &l.text, p.text_dim),
            LineStyle::Link => fonts.text.draw(&mut list, r.x, r.y, &l.text, p.link),
            LineStyle::Button => {
                let top = line_top(&fonts.text, *r);
                fonts
                    .text
                    .draw(&mut list, r.x + 16, top, &l.text, p.on_accent);
            }
        }
    }
    list.items.push(Item::PopClip);
    fonts.small.raster(&list, canvas, clip);
}

/// What clicking a bar item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarAction {
    /// Open `resincore://downloads`.
    ShowDownloads,
    /// Show the downloads folder.
    OpenDownloadsFolder,
    /// Hide the download bar.
    CloseDownloads,
    /// Restart into the staged update.
    Restart,
    /// Hide the update bar.
    CloseUpdate,
    /// Stop the script of the page that does not respond (phase-4 design §10.4).
    StopScript,
    /// Hide the "page is not responding" bar.
    CloseHang,
}

/// One item of a bar, left to right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarItem {
    /// Text.
    pub text: String,
    /// Drawn as a button.
    pub button: bool,
    /// What a click does.
    pub action: Option<BarAction>,
}

/// A bar at the bottom of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarView {
    /// Items from the left.
    pub items: Vec<BarItem>,
    /// The close button at the right end.
    pub close: BarAction,
}

/// Where each item of `bar` goes in bar rectangle `r`, then the close button (last).
pub fn bar_rects(fonts: &Fonts, r: PxRect, bar: &BarView) -> Vec<PxRect> {
    let mut x = r.x + 16;
    let mut out = Vec::with_capacity(bar.items.len() + 1);
    for it in &bar.items {
        let w = fonts.text.advance(&it.text);
        let item = if it.button {
            PxRect::new(
                x,
                r.y + 6,
                w.saturating_add(28),
                r.height.saturating_sub(12),
            )
        } else {
            PxRect::new(x, r.y, w, r.height)
        };
        x = x.saturating_add(sat(item.width)).saturating_add(16);
        out.push(item);
    }
    out.push(PxRect::new(
        r.x + sat(r.width) - 40,
        r.y + 6,
        28,
        r.height.saturating_sub(12),
    ));
    out
}

/// Draw `bar` into rectangle `r`, only inside `clip`. The update bar is navy, so it reads as
/// news from the browser rather than from the page; the download bar is warm paper.
pub fn draw_bar(
    canvas: &mut Canvas,
    r: PxRect,
    bar: &BarView,
    fonts: &mut Fonts,
    clip: PxRect,
    theme: Theme,
) {
    let p = theme.palette();
    let update = bar.close == BarAction::CloseUpdate;
    let (bg, text, dim, button, on_button) = if update {
        (
            p.update,
            p.on_update,
            Rgba::rgb(0xC9, 0xD6, 0xE8),
            p.update_button,
            NAVY,
        )
    } else {
        (p.bar, p.text, p.text_dim, p.accent, p.on_accent)
    };
    let mut list = DisplayList::default();
    fill(&mut list, r, bg);
    if !update {
        fill(&mut list, PxRect::new(r.x, r.y, r.width, 1), p.strip_line);
    }
    fonts.small.raster(&list, canvas, clip);
    let rects = bar_rects(fonts, r, bar);
    let close = rects.last().copied().unwrap_or_default();
    let units = clip.to_units();
    for (it, b) in bar.items.iter().zip(&rects) {
        if it.button {
            round_rect(canvas, *b, 6, button, units);
        }
    }
    let mut list = DisplayList::default();
    list.items.push(Item::PushClip {
        rect: PxRect::new(r.x, r.y, (close.x - r.x).max(0) as u32, r.height).to_units(),
    });
    for (it, b) in bar.items.iter().zip(&rects) {
        let top = line_top(&fonts.text, *b);
        if it.button {
            fonts
                .text
                .draw(&mut list, b.x + 14, top, &it.text, on_button);
        } else {
            fonts.text.draw(&mut list, b.x, top, &it.text, text);
        }
    }
    list.items.push(Item::PopClip);
    fonts.small.raster(&list, canvas, clip);
    cross(canvas, close, 4 * 64, 48, dim, units);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_hits() {
        let pinned = [true, false, false];
        let l = Layout::new(800, &pinned);
        assert_eq!(l.tabs[0].width, PINNED_W);
        assert_eq!(l.tabs[1].width, MAX_TAB_W);
        assert_eq!(l.tabs[1].x, MARGIN + PINNED_W as i32);
        // The tabs are under the toolbar, inside the chrome.
        assert!(l.tabs[0].y >= TOOLBAR_H as i32);
        assert!(l.tabs[0].y + l.tabs[0].height as i32 <= CHROME_H as i32);
        let y = l.tabs[0].y + 5;
        assert_eq!(l.hit(l.tabs[0].x + 5, y, &pinned, 1, false), Hit::Tab(0));
        let close = l.close_button(2, false, false).expect("close");
        assert_eq!(
            l.hit(close.x + 8, close.y + 8, &pinned, 1, false),
            Hit::TabClose(2)
        );
        assert_eq!(l.close_button(0, true, true), None);
        assert_eq!(
            l.hit(l.back.x + 3, l.back.y + 3, &pinned, 1, false),
            Hit::Back
        );
        assert_eq!(
            l.hit(l.address.x + 30, l.address.y + 3, &pinned, 1, false),
            Hit::Address
        );
        assert_eq!(
            l.hit(l.star.x + 3, l.star.y + 3, &pinned, 1, false),
            Hit::Star
        );
        assert_eq!(
            l.hit(l.new_tab.x + 3, l.new_tab.y + 3, &pinned, 1, false),
            Hit::NewTab
        );
        assert_eq!(l.hit(10, CHROME_H as i32, &pinned, 1, false), Hit::Content);
        let (_, open, cancel) = l.prompt();
        assert_eq!(
            l.hit(open.x + 1, open.y + 1, &pinned, 1, true),
            Hit::PromptOpen
        );
        assert_eq!(
            l.hit(cancel.x + 1, cancel.y + 1, &pinned, 1, true),
            Hit::PromptCancel
        );
        assert_eq!(l.slot_at(l.tabs[2].x), Some(2));
        // The pill is centred in a wide window and clear of the buttons in a narrow one.
        let wide = Layout::new(1600, &pinned);
        assert_eq!(wide.address.width, PILL_MAX_W);
        assert_eq!(wide.address.x, (1600 - PILL_MAX_W as i32) / 2);
        assert!(l.address.x > l.reload.x + l.reload.width as i32);
        // Many tabs shrink to the minimum and run past the window.
        let many = vec![false; 100];
        let l = Layout::new(400, &many);
        assert!(l.tabs.iter().all(|t| t.width == MIN_TAB_W));
        // A zero-width window does not panic.
        let l = Layout::new(0, &many);
        let _ = l.hit(0, 0, &many, 0, true);
    }

    #[test]
    fn tab_initials_and_address_parts() {
        assert_eq!(initial("Fixture page"), Some('F'));
        assert_eq!(initial("https://www.example.com/"), Some('E'));
        // A leading Thai vowel is skipped for the consonant after it.
        assert_eq!(initial("เว็บไทย"), Some('ว'));
        assert_eq!(initial("  "), None);
        assert_eq!(
            address_parts("https://example.com/a?b"),
            (Some(true), "example.com", "/a?b")
        );
        assert_eq!(
            address_parts("http://example.com/"),
            (Some(false), "example.com", "")
        );
        assert_eq!(
            address_parts("resincore://history"),
            (None, "resincore://history", "")
        );
    }
}
