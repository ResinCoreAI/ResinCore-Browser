//! The custom caption (UI rework): with no OS title bar, the chrome's header row holds the
//! window buttons and moves the window.

use resincore_browser::{
    BrowserHarness, CHROME_H, CaptionStyle, FakeNet, Layout, ShellEffect, ShellEvent, Size,
    TOOLBAR_H, WINDOW_BUTTON_W, WindowButton, WindowOp, WindowState, px,
};
use resincore_ipc::types::{InputEvent, Modifiers, MouseButton};

const W: u32 = 800;
const H: u32 = 500;

fn drawn(maximized: bool) -> ShellEvent {
    ShellEvent::WindowState(WindowState {
        caption: CaptionStyle::Drawn,
        maximized,
        ..WindowState::default()
    })
}

fn harness() -> BrowserHarness {
    let net = FakeNet::new();
    net.add_html("https://a.test/", "<title>Page A</title>");
    let mut h = BrowserHarness::new(Size::new(W, H), Box::new(net));
    h.event(drawn(false));
    h
}

fn window_ops(h: &BrowserHarness) -> Vec<WindowOp> {
    h.effects()
        .iter()
        .filter_map(|e| match e {
            ShellEffect::Window(op) => Some(*op),
            _ => None,
        })
        .collect()
}

fn press(h: &mut BrowserHarness, x: i32, y: i32, clicks: u8) {
    h.event(ShellEvent::Input(InputEvent::PointerDown {
        pos: px(x, y),
        button: MouseButton::Primary,
        click_count: clicks,
        mods: Modifiers::default(),
    }));
}

#[test]
fn window_buttons_sit_at_the_right_end_of_the_toolbar() {
    let l = Layout::with_caption(W, &[false], CaptionStyle::Drawn);
    let [min, max, close] = l.window_buttons;
    assert_eq!(close.x + close.width as i32, W as i32);
    assert_eq!(max.x + max.width as i32, close.x);
    assert_eq!(min.x + min.width as i32, max.x);
    assert_eq!(
        (close.y, close.height, close.width),
        (0, TOOLBAR_H, WINDOW_BUTTON_W)
    );
    // The address field stays clear of them.
    assert!(l.address.x + (l.address.width as i32) < min.x);
    // An OS title bar means no buttons in the chrome.
    let native = Layout::new(W, &[false]);
    assert!(native.window_buttons.iter().all(|b| b.width == 0));
    // macOS: the traffic lights' room is kept free at the left.
    let mac = Layout::with_caption(W, &[false], CaptionStyle::LeftInset(78));
    assert!(mac.back.x >= 78);
    assert!(mac.window_buttons.iter().all(|b| b.width == 0));
}

#[test]
fn buttons_minimise_maximise_and_close() {
    let mut h = harness();
    let [min, max, close] = Layout::with_caption(W, &[false], CaptionStyle::Drawn).window_buttons;
    h.clear_log();
    h.click(min.x + 5, min.y + 5);
    h.click(max.x + 5, max.y + 5);
    assert_eq!(
        window_ops(&h),
        vec![WindowOp::Minimize, WindowOp::ToggleMaximize]
    );
    h.clear_log();
    h.click(close.x + 5, close.y + 5);
    assert!(h.effects().contains(&ShellEffect::Exit));
}

#[test]
fn empty_header_space_moves_and_maximises_the_window() {
    let mut h = harness();
    let l = Layout::with_caption(W, &[false], CaptionStyle::Drawn);
    // Between the reload button and the address field, and in the strip right of the tabs.
    let gap = (l.reload.x + l.reload.width as i32 + 2, 20);
    let strip = (
        l.new_tab.x + l.new_tab.width as i32 + 20,
        CHROME_H as i32 - 20,
    );
    h.clear_log();
    press(&mut h, gap.0, gap.1, 1);
    press(&mut h, strip.0, strip.1, 1);
    press(&mut h, gap.0, gap.1, 2);
    assert_eq!(
        window_ops(&h),
        vec![WindowOp::Drag, WindowOp::Drag, WindowOp::ToggleMaximize]
    );
    // Without a drawn caption the same space does nothing to the window.
    h.event(ShellEvent::WindowState(WindowState::default()));
    h.clear_log();
    press(&mut h, gap.0, gap.1, 1);
    assert!(window_ops(&h).is_empty());
}

#[test]
fn hover_lights_a_button_and_leaving_clears_it() {
    let mut h = harness();
    let close = Layout::with_caption(W, &[false], CaptionStyle::Drawn).window_buttons[2];
    let plain = h.frame();
    h.event(ShellEvent::Input(InputEvent::PointerMove {
        pos: px(close.x + 10, close.y + 10),
        buttons: 0,
        mods: Modifiers::default(),
    }));
    let lit = h.frame();
    let at = |c: &resincore_gfx::Canvas| {
        c.pixels[(close.y as usize + 2) * W as usize + close.x as usize + 2]
    };
    assert_ne!(
        at(&plain),
        at(&lit),
        "the close button turns red under the pointer"
    );
    h.event(ShellEvent::PointerLeft);
    assert_eq!(at(&plain), at(&h.frame()));
    // Under Windows the OS reports the maximise button's hover.
    let max = Layout::with_caption(W, &[false], CaptionStyle::Drawn).window_buttons[1];
    h.event(ShellEvent::CaptionHover(Some(WindowButton::Maximize)));
    let lit = h.frame();
    let at_max = |c: &resincore_gfx::Canvas| {
        c.pixels[(max.y as usize + 2) * W as usize + max.x as usize + 2]
    };
    assert_ne!(at_max(&plain), at_max(&lit));
}

#[test]
fn caption_regions_leave_controls_to_the_browser() {
    let mut h = harness();
    let r = h.browser().caption_regions();
    assert_eq!((r.header.width, r.header.height), (W, CHROME_H));
    let l = Layout::with_caption(W, &[false], CaptionStyle::Drawn);
    assert!(r.controls.contains(&l.address));
    assert!(r.controls.contains(&l.tabs[0]));
    assert_eq!(r.buttons, l.window_buttons);
    // The suggestion list hanging over the strip takes clicks too.
    h.command(resincore_browser::Command::FocusAddress);
    h.type_text("a");
    let shown = h.browser().caption_regions();
    assert!(shown.controls.len() >= r.controls.len());
    // A maximised window draws the restore glyph: the frame changes.
    let normal = h.frame();
    h.event(drawn(true));
    assert_ne!(normal.pixels, h.frame().pixels);
}
