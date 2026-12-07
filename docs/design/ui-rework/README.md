# Browser chrome rework: five mockups

Branch `ui-rework`, cut from `main` at `5b3fc71`. No chrome code has changed yet. Pick one
direction (or a mix, e.g. 4 on top of 1 or 3), then the work starts in
`crates/resincore-browser/src/chrome.rs`.

Open [`index.html`](index.html) to see them side by side. Each mockup is a 1280×800 window
(`N-name.png`, made from `N-name.html` by `python docs/design/ui-rework/build.py --png`, which
serves the repo over local HTTP so the vendored fonts load; opened straight from disk the HTML
may fall back to system fonts, so the PNGs are the reference). All five show the same page, a
pinned tab, a loading tab and Thai + English text, so only the chrome differs.

Today, for comparison: OS title bar (about 32 px) + tab strip 36 px + toolbar 40 px = 76 px of
our chrome, Google-like grey and blue (`#DEE1E6`, `#1A73E8`), flat rectangles, Noto Sans 12/14/20 px,
download/update bar 36 px at the bottom (`tests/data/composite-basic.png`).

What the mockups only use: the fonts already in `crates/resincore-text/data/fonts`
(Noto Sans, Noto Sans Thai, Sarabun, all Regular; bold is synthetic as in the engine), flat
fills, 1 px borders, straight-alpha fills, rounded corners (anti-aliased `fill_path` shapes, as
the icons already are). No shadows, no gradients, no blur: the display list has none of them.

## 1 · Refined (evolution of today)

![1](1-refined.png)

- **Layout**: tabs move into the window caption (own minimise / maximise / close), active tab
  joined to the toolbar; toolbar with a pill-shaped address field, domain in dark text and the
  rest dimmed; download button with a dot; download bar as chips with progress.
- **Sizes**: caption + tab strip 42 px, toolbar 44 px → 86 px in all, about 22 px more page
  than today (no separate OS caption). Tabs 220 px max, pinned 44 px, buttons 32 px, field 34 px.
- **Colours**: warm grey strip `#E7E2DA`, toolbar `#FCFBF9`, resin amber accent `#C9782A`,
  text `#1F1D1A`, dim `#8A8378`.
- **Cost: medium (3–5 days)**. Drawing is cheap: a `round_rect` helper on `fill_path`, a
  second text run for the dimmed path. The real cost is the custom caption: `with_decorations(false)`,
  drag via `Window::drag_window`, edges via `drag_resize_window`, double-click to maximise.
  Windows Snap Layouts on the maximise button needs `WM_NCHITTEST` → `HTMAXBUTTON`, which
  winit does not expose: a small Win32 subclass or no snap flyout. Keeping the OS caption
  instead makes it 1–2 days.

## 2 · Compact (one row)

![2](2-compact.png)

- **Layout**: back / forward / reload, then the tabs; the active tab *is* the address field
  (it grows, the others are 150 px); tab count chip, downloads, menu. Downloads become a small
  panel over the page, bottom right; no bottom bar.
- **Sizes**: one 40 px row (+ OS caption): 36 px more page than today. Tabs 28 px high,
  buttons 28 px.
- **Colours**: neutral `#F3F4F6`, field white with `#C8CDD3` border, blue accent `#2F6FD6`.
- **Cost: low–medium (2–3 days)**. Little new drawing, but `Layout` changes most: the address
  field's place depends on the active tab, so switching tabs moves the field (focus, IME,
  suggestion position). Narrow windows must collapse other tabs to icons. The download panel is
  drawn over page tiles: the compositor needs an overlay layer and damage over the page
  (today bars shrink the page instead). Weakest for Thai: 150 px holds about 12 Thai characters.

## 3 · Vertical tabs

![3](3-vertical-tabs.png)

- **Layout**: left sidebar with pinned tabs as a 4-wide tile grid, a tab group (colour dot +
  name), full-width tab rows, new tab, and the downloads panel at the bottom of the sidebar.
  The toolbar sits above the page only, with a button to collapse the sidebar to a 56 px icon
  rail. Update bar under the page.
- **Sizes**: sidebar 264 px (resizable 200–360), pinned tiles 40 px, tab rows 34 px, toolbar
  44 px; the page is 32 px taller than today but 264 px narrower.
- **Colours**: cool grey `#EEF1F4`, white rows, slate accent `#3C6E8F`, update bar `#E8F0F6`.
- **Cost: medium–high (4–6 days, without groups)**. The page no longer starts at x = 0:
  tile placement, input coordinates, damage and the IME rectangle all need the offset. The tab
  list scrolls (`PushScroll` exists), drag reordering becomes vertical. Tab groups are new state
  in the browser model (`browser.rs`, where wave C is working), so they would come later.
  Best for long Thai titles: a row shows about 26 characters.

## 4 · Thai-first typography

![4](4-thai-first.png)

- **Layout**: like today's structure, but every row is taller so stacked Thai marks
  (ปุ่ม ญี่ปุ่น ก็ได้ น้ำ) never touch the edges; labelled buttons (Thai label, English under it);
  the address shows a Thai domain decoded (เที่ยวไทย.ตัวอย่าง.ไทย) with a "ปลอดภัย" note; a
  status bubble; update bar with Thai digits and a Buddhist-era date.
- **Sizes**: tab strip 48 px, toolbar 52 px, bars 52 px; UI text 15 px (address 16 px), line
  height ≥ 1.7. The page gets about 24 px less than today.
- **Colours**: paper `#FFFDF8`, warm strip `#E9E4DC`, accent `#B5651D`.
- **Font**: Sarabun (looped Thai, easier at small sizes for most Thai readers) as the UI face;
  it is already vendored (90 KB) but only tests load it today; Latin stays Noto Sans.
- **Cost: low–medium (2–3 days)**. Sizes are constants; Sarabun needs embedding (+90 KB) and an
  ADR note next to ADR 0017. Row height must come from the font's ascender/descender so marks are
  not clipped. Showing IDN hosts in Unicode uses the existing `resincore-url` IDNA code but needs
  a mixed-script spoofing rule first. Thai digits and the BE date are a setting. This is a
  typography layer: it combines with 1, 3 or 5.

## 5 · Dark command bar

![5](5-dark-command.png)

- **Layout**: dark chrome; tabs as 30 px pills in the caption; a centred 640 px command field.
  When focused it opens a panel over the page (page dimmed): results (search, history,
  bookmarks) and commands (`resincore://history`, downloads, clear data) with shortcuts.
  Web pages keep their own colours.
- **Sizes**: caption + tabs 40 px, toolbar 42 px, panel rows 36 px, download bar 38 px.
- **Colours**: `#17191D` / `#23272D` / `#2A2E35`, text `#E6E8EB`, dim `#7C828A`, amber accent
  `#E9A23B`, scrim black at 55 %.
- **Cost: medium–high (4–6 days)**. A `Theme` struct instead of the 16 colour constants
  (≈1 day, also gives a light/dark switch that can follow the OS). The panel grows out of the
  existing address suggestions (`draw_suggestions`) with sections and a command list (≈2 days).
  The scrim and the panel are drawn over page tiles: the same overlay layer as 2. Custom caption
  as 1. Light text on dark backgrounds looks thin without gamma-aware glyph blending: check the
  rasterizer before committing to dark.

## Summary

| | Page height vs today | Thai titles | New engine work | Estimate |
|---|---|---|---|---|
| 1 Refined | +22 px | 220 px tabs | custom caption | 3–5 d (1–2 d with OS caption) |
| 2 Compact | +36 px | 150 px, weakest | overlay layer, moving field | 2–3 d |
| 3 Vertical | +32 px, but 264 px narrower | full rows, best | page x offset, scrolling list | 4–6 d |
| 4 Thai-first | −24 px | tall rows, looped face | embed Sarabun, IDN display | 2–3 d |
| 5 Dark command | +26 px | 200 px tabs | theme, overlay, custom caption | 4–6 d |

Estimates are for the chrome alone, with tests and golden images updated; none touch page
rendering.
