//! The browser's own UI (design §5): geometry, hit testing and drawing of the tab strip, the
//! toolbar (back, forward, reload/stop, address field), the loading indicator, the
//! open-as-https question, and the pages the browser draws itself (new tab, error, crashed).
//!
//! Everything is a `DisplayList` of rectangles plus [`UiText`] glyphs, rastered by the same
//! rasterizer as pages, and a few anti-aliased icons filled with [`fill_path`]. Geometry is in
//! whole window pixels; icon outlines in 1/64 px. No floating point decides a pixel.

use patina_gfx::{Canvas, DisplayList, Item, Path, Rgba, fill_path};
use patina_render::{PxRect, UiText};

use crate::address::AddressBar;

/// Height of the tab strip.
pub const TAB_STRIP_H: u32 = 36;
/// Height of the toolbar under the tab strip.
pub const TOOLBAR_H: u32 = 40;
/// Height of all chrome above the page.
pub const CHROME_H: u32 = TAB_STRIP_H + TOOLBAR_H;

const MARGIN: i32 = 8;
const NEW_TAB_W: u32 = 28;
const PINNED_W: u32 = 40;
const MAX_TAB_W: u32 = 220;
const MIN_TAB_W: u32 = 40;
const TAB_Y: i32 = 4;
const TAB_H: u32 = TAB_STRIP_H - TAB_Y as u32;
const BUTTON: u32 = 28;
const BUTTON_Y: i32 = TAB_STRIP_H as i32 + 6;

// Colours.
const STRIP_BG: Rgba = Rgba::rgb(0xDE, 0xE1, 0xE6);
const TOOLBAR_BG: Rgba = Rgba::WHITE;
const LINE: Rgba = Rgba::rgb(0xDA, 0xDC, 0xE0);
const SEPARATOR: Rgba = Rgba::rgb(0xB8, 0xBC, 0xC2);
const FIELD_BG: Rgba = Rgba::rgb(0xF1, 0xF3, 0xF4);
const FOCUS: Rgba = Rgba::rgb(0x1A, 0x73, 0xE8);
const SELECTION: Rgba = Rgba::rgb(0xC6, 0xDA, 0xFC);
const TEXT: Rgba = Rgba::rgb(0x20, 0x21, 0x24);
const TEXT_DIM: Rgba = Rgba::rgb(0x5F, 0x63, 0x68);
const ICON: Rgba = Rgba::rgb(0x3C, 0x40, 0x43);
const ICON_OFF: Rgba = Rgba::rgb(0xBD, 0xC1, 0xC6);
const THROBBER_OFF: Rgba = Rgba::rgb(0xD2, 0xE3, 0xFC);
const PAGE_BG: Rgba = Rgba::rgb(0xF8, 0xF9, 0xFA);
const BUTTON_BLUE: Rgba = Rgba::rgb(0x1A, 0x73, 0xE8);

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
    /// Clock (ms), for the loading animation.
    pub now: u64,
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
    /// "Open" in the question.
    PromptOpen,
    /// "Cancel" in the question.
    PromptCancel,
    /// Elsewhere on the question box.
    Prompt,
    /// Elsewhere in the chrome.
    Chrome,
    /// The page area.
    Content,
}

/// Geometry of the chrome for one window width and tab list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Window width.
    pub width: u32,
    /// Tab rectangles in strip order.
    pub tabs: Vec<PxRect>,
    /// New-tab button.
    pub new_tab: PxRect,
    /// Back button.
    pub back: PxRect,
    /// Forward button.
    pub forward: PxRect,
    /// Reload / stop button.
    pub reload: PxRect,
    /// Address field.
    pub address: PxRect,
}

fn sat(v: u32) -> i32 {
    v.min(i32::MAX as u32) as i32
}

impl Layout {
    /// Lay out `pinned.len()` tabs (`pinned[i]`: tab `i` is pinned) in a window `width` wide.
    pub fn new(width: u32, pinned: &[bool]) -> Layout {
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
        let new_tab = PxRect::new(x.saturating_add(4), TAB_Y + 2, NEW_TAB_W, NEW_TAB_W);
        let back = PxRect::new(MARGIN, BUTTON_Y, BUTTON, BUTTON);
        let forward = PxRect::new(MARGIN + 32, BUTTON_Y, BUTTON, BUTTON);
        let reload = PxRect::new(MARGIN + 64, BUTTON_Y, BUTTON, BUTTON);
        let ax = MARGIN + 100;
        let address = PxRect::new(
            ax,
            BUTTON_Y,
            width.saturating_sub(ax as u32 + MARGIN as u32).max(1),
            BUTTON,
        );
        Layout {
            width,
            tabs,
            new_tab,
            back,
            forward,
            reload,
            address,
        }
    }

    /// Close button of tab `i` (`None` for pinned or narrow inactive tabs).
    pub fn close_button(&self, i: usize, pinned: bool, active: bool) -> Option<PxRect> {
        let t = self.tabs.get(i)?;
        if pinned || (t.width < 72 && !active) {
            return None;
        }
        Some(PxRect::new(t.x + sat(t.width) - 24, t.y + 8, 16, 16))
    }

    /// The question box and its two buttons: `(box, open, cancel)`.
    pub fn prompt(&self) -> (PxRect, PxRect, PxRect) {
        let w = self.address.width.min(560);
        let b = PxRect::new(self.address.x, CHROME_H as i32 - 4, w, 76);
        let right = b.x + sat(b.width) - 12;
        let cancel = PxRect::new(right - 72, b.y + 42, 72, 26);
        let open = PxRect::new(right - 72 - 8 - 72, b.y + 42, 72, 26);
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
            (self.address, Hit::Address),
        ];
        checks
            .iter()
            .find(|(r, _)| r.contains(x, y))
            .map_or(Hit::Chrome, |(_, h)| *h)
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
    /// 12 px: tab titles, notes.
    pub small: UiText,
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
    /// The chrome's three sizes.
    pub fn new() -> Fonts {
        Fonts {
            small: UiText::new(12),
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

fn centre(r: PxRect) -> (i32, i32) {
    (r.x + sat(r.width) / 2, r.y + sat(r.height) / 2)
}

/// A left (`dir = -1`) or right (`dir = 1`) arrow centred in `r`.
fn arrow(canvas: &mut Canvas, r: PxRect, dir: i32, color: Rgba, clip: patina_gfx::Rect) {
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
fn cross(canvas: &mut Canvas, r: PxRect, half: i32, w: i32, color: Rgba, clip: patina_gfx::Rect) {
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
fn reload_icon(canvas: &mut Canvas, r: PxRect, color: Rgba, clip: patina_gfx::Rect) {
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
fn throbber(list: &mut DisplayList, cx: i32, cy: i32, now: u64) {
    let phase = ((now / 100) % 8) as usize;
    for i in 0..8usize {
        let (c, s) = CIRCLE[i * 2];
        let x = cx + c * 5 / 1024;
        let y = cy + s * 5 / 1024;
        let lit = (phase + 8 - i) % 8 < 3;
        fill(
            list,
            PxRect::new(x - 1, y - 1, 3, 3),
            if lit { FOCUS } else { THROBBER_OFF },
        );
    }
}

/// Draw the chrome (the top [`CHROME_H`] rows, plus the question box if shown) into
/// `canvas`, only inside `clip`.
pub fn draw_chrome(canvas: &mut Canvas, view: &ChromeView<'_>, fonts: &mut Fonts, clip: PxRect) {
    let width = canvas.width;
    let pinned: Vec<bool> = view.tabs.iter().map(|t| t.pinned).collect();
    let layout = Layout::new(width, &pinned);
    let units = clip.to_units();
    let mut list = DisplayList::default();

    // Tab strip.
    fill(&mut list, PxRect::new(0, 0, width, TAB_STRIP_H), STRIP_BG);
    for (i, (tab, r)) in view.tabs.iter().zip(&layout.tabs).enumerate() {
        let active = i == view.active;
        if active {
            fill(&mut list, *r, TOOLBAR_BG);
        } else if i + 1 != view.active {
            fill(
                &mut list,
                PxRect::new(r.x + sat(r.width) - 1, r.y + 8, 1, r.height - 14),
                SEPARATOR,
            );
        }
        let (icon_x, icon_y) = (r.x + 12, r.y + sat(r.height) / 2);
        if tab.loading {
            throbber(&mut list, icon_x + 4, icon_y, view.now);
        } else if tab.has_page {
            fill(&mut list, PxRect::new(icon_x, icon_y - 4, 9, 9), TEXT_DIM);
            fill(
                &mut list,
                PxRect::new(icon_x + 2, icon_y - 2, 5, 5),
                TOOLBAR_BG,
            );
        }
        if !tab.pinned {
            let close = layout.close_button(i, false, active);
            let right = close.map_or(r.x + sat(r.width) - 8, |c| c.x - 4);
            let text_x = r.x + 30;
            let text_box = PxRect::new(text_x, r.y, (right - text_x).max(0) as u32, r.height);
            list.items.push(Item::PushClip {
                rect: text_box.to_units(),
            });
            let top = line_top(&fonts.small, *r);
            fonts.small.draw(&mut list, text_x, top, &tab.title, TEXT);
            list.items.push(Item::PopClip);
        }
    }
    // New-tab button: a plus.
    let (px, py) = centre(layout.new_tab);
    fill(&mut list, PxRect::new(px - 6, py - 1, 12, 2), ICON);
    fill(&mut list, PxRect::new(px - 1, py - 6, 2, 12), ICON);

    // Toolbar.
    fill(
        &mut list,
        PxRect::new(0, TAB_STRIP_H as i32, width, TOOLBAR_H - 1),
        TOOLBAR_BG,
    );
    fill(
        &mut list,
        PxRect::new(0, CHROME_H as i32 - 1, width, 1),
        LINE,
    );
    draw_address(&mut list, &layout, view.address, &fonts.text);
    if view.loading {
        // An indeterminate progress line sweeping along the bottom of the toolbar.
        let w = i64::from(width.max(1));
        let seg = (w / 4).max(1);
        let pos = (view.now as i64 / 4) % (w + seg) - seg;
        let x0 = pos.max(0);
        let x1 = (pos + seg).min(w);
        if x1 > x0 {
            fill(
                &mut list,
                PxRect::new(x0 as i32, CHROME_H as i32 - 2, (x1 - x0) as u32, 2),
                FOCUS,
            );
        }
    }
    fonts.small.raster(&list, canvas, clip);

    // Icons.
    arrow(
        canvas,
        layout.back,
        -1,
        if view.can_back { ICON } else { ICON_OFF },
        units,
    );
    arrow(
        canvas,
        layout.forward,
        1,
        if view.can_forward { ICON } else { ICON_OFF },
        units,
    );
    if view.loading {
        cross(canvas, layout.reload, 5 * 64, 64, ICON, units);
    } else {
        reload_icon(canvas, layout.reload, ICON, units);
    }
    for (i, tab) in view.tabs.iter().enumerate() {
        if let Some(c) = layout.close_button(i, tab.pinned, i == view.active) {
            cross(canvas, c, 4 * 64, 48, TEXT_DIM, units);
        }
    }

    if let Some(url) = view.prompt {
        draw_prompt(canvas, &layout, url, fonts, clip);
    }
}

fn draw_address(list: &mut DisplayList, layout: &Layout, a: &AddressBar, text: &UiText) {
    let field = layout.address;
    fill(list, field, if a.focused { FOCUS } else { FIELD_BG });
    let inner = inset(field, if a.focused { 2 } else { 0 });
    fill(list, inner, if a.focused { TOOLBAR_BG } else { FIELD_BG });
    let text_box = PxRect::new(
        field.x + 12,
        field.y,
        field.width.saturating_sub(24),
        field.height,
    );
    let caret_x = text.advance(a.text.get(..a.cursor).unwrap_or(&a.text));
    let shift = caret_x.saturating_sub(text_box.width.saturating_sub(2));
    let x = text_box.x.saturating_sub(sat(shift));
    let lh = text.line_height();
    let top = line_top(text, field);
    list.items.push(Item::PushClip {
        rect: text_box.to_units(),
    });
    if a.text.is_empty() && !a.focused {
        text.draw(list, x, top, "Type a web address", TEXT_DIM);
    }
    if a.focused && a.all_selected && !a.text.is_empty() {
        fill(
            list,
            PxRect::new(x, top, text.advance(&a.text), lh),
            SELECTION,
        );
    }
    text.draw(list, x, top, &a.text, TEXT);
    if a.focused {
        fill(list, PxRect::new(x + sat(caret_x), top, 1, lh), TEXT);
    }
    list.items.push(Item::PopClip);
}

fn draw_prompt(canvas: &mut Canvas, layout: &Layout, url: &str, fonts: &mut Fonts, clip: PxRect) {
    let (b, open, cancel) = layout.prompt();
    let mut list = DisplayList::default();
    fill(&mut list, b, LINE);
    fill(&mut list, inset(b, 1), TOOLBAR_BG);
    let inner = PxRect::new(b.x + 12, b.y + 8, b.width.saturating_sub(24), 40);
    list.items.push(Item::PushClip {
        rect: inner.to_units(),
    });
    let question = format!("Open {url} ?");
    fonts
        .text
        .draw(&mut list, inner.x, inner.y, &question, TEXT);
    fonts.small.draw(
        &mut list,
        inner.x,
        inner.y + 20,
        "This is not a web address and no search engine is set.",
        TEXT_DIM,
    );
    list.items.push(Item::PopClip);
    fill(&mut list, open, BUTTON_BLUE);
    fill(&mut list, cancel, LINE);
    fill(&mut list, inset(cancel, 1), TOOLBAR_BG);
    for (r, label, color) in [(open, "Open", TOOLBAR_BG), (cancel, "Cancel", TEXT)] {
        let w = sat(fonts.small.advance(label));
        let x = r.x + (sat(r.width) - w) / 2;
        fonts
            .small
            .draw(&mut list, x, line_top(&fonts.small, r), label, color);
    }
    fonts.small.raster(&list, canvas, clip);
}

/// A page the browser draws itself in the content area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserPage<'a> {
    /// The new-tab page.
    NewTab,
    /// `about:blank`: white.
    Blank,
    /// A navigation failed.
    Error {
        /// The address that failed.
        url: &'a str,
        /// Why, in words.
        reason: &'a str,
    },
    /// The tab's renderer died or was stopped for a bad message.
    Crashed,
}

/// Draw a browser page into `area` of `canvas`, only inside `clip`.
pub fn draw_page(
    canvas: &mut Canvas,
    area: PxRect,
    page: &BrowserPage<'_>,
    fonts: &mut Fonts,
    clip: PxRect,
) {
    let mut list = DisplayList::default();
    let bg = if matches!(page, BrowserPage::Blank) {
        Rgba::WHITE
    } else {
        PAGE_BG
    };
    fill(&mut list, area, bg);
    list.items.push(Item::PushClip {
        rect: area.to_units(),
    });
    let (x, mut y) = (area.x + 48, area.y + 48);
    let mut line = |list: &mut DisplayList, t: &UiText, s: &str, c: Rgba, gap: i32| {
        t.draw(list, x, y, s, c);
        y += sat(t.line_height()) + gap;
    };
    match page {
        BrowserPage::Blank => {}
        BrowserPage::NewTab => {
            line(&mut list, &fonts.big, "New tab", TEXT, 12);
            line(
                &mut list,
                &fonts.text,
                "Type a web address in the bar above.",
                TEXT_DIM,
                0,
            );
        }
        BrowserPage::Error { url, reason } => {
            line(
                &mut list,
                &fonts.big,
                "This page could not be opened",
                TEXT,
                12,
            );
            line(&mut list, &fonts.text, url, TEXT_DIM, 6);
            line(&mut list, &fonts.text, reason, TEXT_DIM, 0);
        }
        BrowserPage::Crashed => {
            line(&mut list, &fonts.big, "This page stopped working", TEXT, 12);
            line(&mut list, &fonts.text, "Reload to try again.", TEXT_DIM, 0);
        }
    }
    list.items.push(Item::PopClip);
    fonts.small.raster(&list, canvas, clip);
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
        assert_eq!(l.hit(l.tabs[0].x + 5, 20, &pinned, 1, false), Hit::Tab(0));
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
        // Many tabs shrink to the minimum and run past the window.
        let many = vec![false; 100];
        let l = Layout::new(400, &many);
        assert!(l.tabs.iter().all(|t| t.width == MIN_TAB_W));
        // A zero-width window does not panic.
        let l = Layout::new(0, &many);
        let _ = l.hit(0, 0, &many, 0, true);
    }
}
