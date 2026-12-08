# Browser chrome rework: five directions (round 2)

Branch `ui-rework`. No chrome code has changed yet. Pick one direction (or a mix), then the work
starts in `crates/resincore-browser/src/chrome.rs`.

Open [`index.html`](index.html) to compare them side by side (it embeds the pictures, so it
works in any viewer; `build.py` writes it from `index.src.html`). Each mockup is a 1440×900 Windows
window (`N-name.png`, made from `N-name.html` by `python docs/design/ui-rework/build.py --png`,
which serves the repo over local HTTP so the vendored fonts load; opened straight from disk the
HTML may fall back to system fonts, so the PNGs are the reference). The five round-1 mockups are
kept in [`round-1/`](round-1/) and shown at the bottom of the index; each round-2 direction
names the round-1 ideas it carries.

All five show the same page, two pinned tabs, a loading tab, Thai and English text, and a
download or update state, so only the chrome differs. All five are Windows, not macOS: caption
buttons on the right, 4 px control radius, 8 px flyout radius, standard Windows controls. Each
takes only colour, type, density and one signature idea from its source; the layout and controls
stay the ones people already know.

Everything shown can be drawn by our own rasterizer: flat fills, 1–2 px borders, straight alpha,
rounded shapes (anti-aliased `fill_path`), Noto Sans / Noto Sans Thai / Sarabun Regular with
synthetic bold. No shadows, no gradients, no blur. Text contrast is at least 4.5:1 everywhere
except disabled labels.

Today, for comparison: OS caption (about 32 px) + tab strip 36 + toolbar 40, grey `#DEE1E6` and
blue `#1A73E8`, download/update bar 36 px.

Default vs power users: each direction is designed for everyday users first and names its
power-user option (a denser setting of the same design, not a different product).

## Fusion: Resin + Transit + Opera + Safari (round 3)

One design with **both** tab layouts: people choose *tabs on top* or *tabs on the side* with a
switch in the window (แท็บ: ด้านบน | ด้านข้าง), and power users get a compact one-row mode.

| Frame | |
|---|---|
| ![6](6-fusion-side-tabs.png) | **Tabs on the side.** Labelled rail (workspaces, pinned sites, downloads, history, bookmarks, settings), tab list as a skytrain line with the Thai title over the host, the layout switch at the top of the panel, update sign, download toast with *เปิดไฟล์*. |
| ![7](7-fusion-top-tabs.png) | **Tabs on top.** Same rail; tabs in a row, each workspace a coloured line with a station dot under each tab; the loading tab pours amber; big *แท็บใหม่* button; the same switch; update bar under the page. |
| ![8](8-fusion-newtab.png) | **New tab.** Focused address field with a plain prompt, greeting and BE date, speed-dial tiles with big Thai initials, *เพิ่มเว็บโปรด*, a one-line hint that teaches workspaces. |
| ![9](9-fusion-compact.png) | **Compact (power users).** Rail and panel hidden; one 44 px row, workspace colour marks between tab groups, the active tab is the address field. |

- **What comes from where**: *Resin*: amber title bar (`#8F4F0B`), loading pours into the tab
  and the rail's download tile, a finished download stays lit. *Transit*: tab groups as coloured
  lines with stations, Thai above the host, navy update sign. *Opera*: a labelled left rail with
  workspaces (one per tab group) and pinned sites; a speed-dial new tab. *Safari*: one unified
  top bar, the site's name centred in the address field, the full address shown on focus.
  Window buttons, controls and shortcuts stay Windows.
- **User-friendly**: every rail icon has a Thai label; tab rows 52 px and buttons 40 px; the
  security state is the word *ปลอดภัย*; actions name what they do (*อัปเดตเลย*, *เปิดไฟล์*,
  *เพิ่มเว็บโปรด*); the new tab explains workspaces in one line; Thai initials use Sarabun's
  looped forms so they read as Thai at a glance.
- **Sizes**: top bar 52, rail 72, side panel 258 (tab rows 52), top tab strip 54 (tabs 40 high,
  ≤ 228 wide), compact row 44. Page height vs today: +56 px with side tabs, +2 px with top tabs,
  +64 px compact.
- **Colours**: amber `#8F4F0B`, walnut rail `#2A1E14`, panel `#FBF6EE`, strip `#F6ECDF`, lines
  green `#1F7A35` / blue `#1F5FAE`, sign navy `#10305A`, accent gold `#FFC970` on the bar.
- **Cost: high, about 8–12 days in all.** Custom caption (as in 1); the side panel and rail move
  the page origin (as in 2); both tab layouts share one tab model but need two `Layout`s and hit
  testing; workspaces and groups are new browser state in `browser.rs` (wave C's area), so a
  first version would ship one workspace and add more after wave C; the toast and the address
  dropdown need the overlay layer (as in 4); the new-tab page is a browser-drawn page like
  today's (`PageView`), with tiles needing favicon/image support. Sarabun must be embedded (as in 3).

### Build plan

| Phase | What | Where | State |
|---|---|---|---|
| 1 | Fusion *tabs on top* in the real chrome: amber toolbar first, centred address pill (host bright, path dim, *Secure* / *Not secure* chip, gold focus ring), warm tab strip under it with rounded cards, letter icons, the transit line (blue under pinned tabs, green after, a ring for the active station), resin pouring through loading tabs, labelled *New tab* button, rounded suggestion panel and question box, warm download bar, navy update bar, warm browser pages with amber buttons | `chrome.rs` only | **done** |
| 2 | Custom caption: no OS title bar, one header row holds the chrome and minimise / maximise-restore / close (close hover red); drag from empty header, double-click maximises, Aero snap, resize borders, snap layouts over maximise; macOS keeps its traffic lights in the row | `chrome.rs`, `browser.rs`, `resincore-platform` (`caption.rs`, `ffi/windows.rs`), shell `window/frame.rs` | **done** |
| 3 | Rail and side tabs, the *top / side* switch | `chrome.rs` plus a page x offset in `browser.rs` | after wave C |
| 4 | Workspaces and tab groups (one line colour each) | new state in `browser.rs` | after wave C |
| 5 | Speed-dial new tab, Sarabun embedded for Thai initials | browser pages, fonts (ADR) | later |
| 6 | Compact one-row mode for power users | `chrome.rs`, a setting | later |
| 7 | Light and dark themes: a modern neutral look (white or charcoal surfaces, amber or gold accent) that follows the system setting and switches live | `chrome.rs` (`Theme`, `Palette`), shell | **done** |

Phase 1 changes no `Hit` variant and no `browser.rs` code. Geometry: toolbar 48, tab strip 48
(tabs 32 high), so the chrome is 96 px (was 76); `TAB_STRIP_H` now names the whole chrome,
since `browser.rs` repaints that band for the tab loading animation. Bars are 40 px, suggestion
rows 32. Everything is rectangles, glyphs and anti-aliased paths (`round_rect`, `disc`): no
shadows, gradients or blur.

| Built (phase 1) | |
|---|---|
| ![tabs](built-phase1-tabs.png) | The golden test scene (800 × 500): pinned tab, two tabs, the active one a white card on the transit line. |
| ![suggest](built-phase1-suggest.png) | 1280 × 720: the address being edited (gold ring), a suggestion, a Thai tab title, the new-tab page. |

Phase 2, how it works per system:

- **Windows**: the window is winit's undecorated window plus a subclass in
  `resincore-platform` (`CaptionHook`). `WM_NCCALCSIZE` keeps the standard frame on the left,
  right and bottom (the system's own invisible resize borders, so Aero snap and resizing are
  native) and removes only the caption and top border; a maximised window is fitted to the work
  area. `WM_NCHITTEST` answers from the chrome's layout (`Browser::caption_regions`): empty
  header space is `HTCAPTION` (drag, double-click, system menu, snap), the maximise button is
  `HTMAXBUTTON` (snap layouts flyout on hover), the top edge `HTTOP*`, all else client. The
  resize border comes from `GetSystemMetricsForDpi` at the window's DPI. If the hook cannot be
  installed the window falls back to the system title bar.
- **Linux** (Wayland, X11): no decorations; the chrome draws the buttons, empty chrome starts
  `drag_window`, a double click maximises, the window's edges (6 logical px) start
  `drag_resize_window`. A compositor that forces server-side decorations keeps them.
- **macOS**: transparent, hidden title bar over a full-size content view; the traffic lights
  stay and the toolbar leaves 78 pt free for them; empty chrome drags the window.

| Built (phase 2, real Windows window, system in dark mode) | |
|---|---|
| ![header](built-phase2-header.png) | Normal size: one header row, the window buttons at the right end (dark theme, address field focused). |
| ![header max](built-phase2-header-max.png) | Maximised: the client fills the work area, the middle button shows *restore*. |
| ![golden](../../../crates/resincore-browser/tests/data/composite-caption.png) | Light theme (golden test image): the close button under the pointer turns red. |
| ![dark](../../../crates/resincore-browser/tests/data/composite-dark.png) | Dark theme (golden test image). |


## 1 · Resin

![1](1-resin.png)

- **Idea**: the product's name. A coloured title bar in deep resin amber, the way Office apps
  colour their caption on Windows. **Signature**: loading *pours* into the tab and into the
  download chip as a lighter amber layer (an alpha fill whose width is the progress). A finished
  download stays lit until you look at it.
- **Layout**: tabs in the caption with our own minimise / maximise / close; toolbar; address
  field with a "ปลอดภัย" site chip; download bar at the bottom.
- **Sizes**: caption + tabs 44, toolbar 48 (page +16 px vs today), bar 48. Tabs ≤ 232, pinned 42,
  buttons 36, field 36.
- **Colours**: caption `#9A560C`, text on it `#FCEBD2`, toolbar `#FFFAF3`, field border `#E4D3BC`,
  accent `#B4680F` only on things you can press or that changed.
- **Power users**: round 1's *Compact* layout in Resin colours: one 40 px row where the active tab
  is the address field, with a tab count (page +52 px).
- **From round 1**: *Refined* (tabs joined to the toolbar, host dark / path dimmed, amber accent,
  download chips) and *Compact* (as the power mode).
- **Cost: medium, 3–5 days** (+1–2 for the compact mode). The pour is one alpha `FillRect`. The
  work is the custom caption: no OS decorations, `drag_window` / `drag_resize_window`, double-click
  to maximise, and Snap Layouts on the maximise button needs a Win32 `WM_NCHITTEST` hook that
  winit does not expose.

## 2 · Transit

![2](2-transit.png)

- **Idea**: Bangkok's skytrain signage: line colours, white signs, Thai above English.
  **Signature**: vertical tabs drawn as a line with stations. Each tab group is a line in its own
  colour; the active tab is the filled station. Each row shows the Thai title with the host under
  it, like a station sign. The download progress is a train between two stations.
- **Layout**: native-looking caption; left sidebar with pinned tiles, grouped tab lines, new tab
  and downloads; toolbar over the page only; the update bar is a navy sign under the page.
- **Sizes**: sidebar 288 (resizable 220–360, collapses to a 56 px rail), rows 46, caption 36,
  toolbar 48 (page +24 px taller, 288 px narrower), update bar 56.
- **Colours**: ground `#F4F6F7`, white rows, lines green `#1F7A35`, blue `#1F5FAE`, grey
  `#5F6B73`, sign navy `#10305A`.
- **Power users**: single-line rows of 32 px with no host line, and the 56 px rail.
- **From round 1**: *Vertical tabs* (sidebar, pinned tiles, groups, downloads in the sidebar,
  collapsible rail).
- **Cost: medium–high, 4–6 days without groups**. The page no longer starts at x = 0 (tiles,
  input coordinates, damage, the IME rectangle all take the offset); the list scrolls
  (`PushScroll` exists); dragging becomes vertical. Tab groups are new browser state in
  `browser.rs`, where wave C works, so the first version would show one line. Best for long
  Thai titles (about 26 characters fit).

## 3 · Official Thai

![3](3-official-thai.png)

- **Idea**: Thai official documents, which are set in Sarabun. **Signature**: Thai-first
  typography: Sarabun as the UI face, rows tall enough for stacked marks (ปุ่ม ญี่ปุ่น ก็ได้),
  buttons with Thai labels, the security state written out in words as the first part of the
  address field, a Thai domain shown decoded, Thai digits and the Buddhist-era date.
- **Layout**: tabs in the caption; labelled toolbar buttons; address field split into an identity
  block and the address; status bubble; update bar at the bottom.
- **Sizes**: caption + tabs 50, toolbar 60 (about the same page height as today), bar 60; UI text
  15 px, address 16 px.
- **Colours**: tab strip `#E9EDF4`, ink `#13284B`, action blue `#2445A8`, secure green on
  `#EEF5EE`.
- **Power users**: icon-only buttons and a 44 px toolbar (page +16 px).
- **From round 1**: *Thai-first* (Sarabun, tall rows, labelled buttons, decoded Thai domain, status
  bubble, Thai digits and BE date in the update bar).
- **Cost: low–medium, 2–4 days**. Sizes are constants; Sarabun is already vendored (90 KB) but
  must be embedded for the UI, with a note next to ADR 0017; row heights must come from the
  font's ascender and descender. Showing IDN hosts decoded uses `resincore-url`'s IDNA code but
  needs a mixed-script spoofing rule first. Tabs in the caption cost the same as in 1. This
  typography can also be applied on top of 1, 2 or 5.

## 4 · Lacquer & gold

![4](4-lacquer.png)

- **Idea**: Thai black lacquer with gold leaf (ลายรดน้ำ): black ground, one gold.
  **Signature**: command-first. One 44 px row holds everything; the address field is a command
  field, and focusing it opens a panel over the dimmed page with results (search, history, open
  tabs, bookmarks) and commands (`resincore://` pages, clear data) with their shortcuts. Gold marks
  only the focus and the selected row.
- **Layout**: back / forward / reload, command field, compact tabs, tab count, downloads, menu and
  caption buttons all in one row; a download toast at the bottom right instead of a bar.
- **Sizes**: one 44 px row (page +64 px vs today), tabs 30 high and up to 168 wide, panel rows 38.
- **Colours**: `#121110`, panel `#1B1917`, borders `#3A352E`, text `#EDE7DC`, gold `#C9A24A` /
  `#E2BD63`; web pages keep their own colours.
- **Everyday users**: this is the power-user direction; for everyday use it would add a second row
  for the tabs.
- **From round 1**: *Dark command bar* (dark chrome, command panel with results and commands,
  dimmed page) and *Compact* (one row, tab count, download toast instead of a bar).
- **Cost: high, 5–7 days**. A `Theme` struct instead of today's 16 colour constants (≈ 1 day,
  also gives light/dark). The panel grows out of `draw_suggestions` plus a command list (≈ 2
  days). The scrim, panel and toast are drawn over page tiles, so the compositor needs an overlay
  layer. Custom caption as in 1. Light text on dark needs a check of glyph blending (gamma)
  before committing.

## 5 · Fluent

![5](5-fluent.png)

- **Idea**: Windows 11 itself, done properly (the familiar choice). **Signature**: the Windows
  parts: downloads open as a flyout from the toolbar button; the update is an InfoBar above the
  page with its actions inline; the page sits in a rounded, inset view; the text field has the
  Windows grey bottom edge (accent when focused).
- **Layout**: tabs in the caption; toolbar; InfoBar only when there is something to say; flyout
  over the page.
- **Sizes**: caption + tabs 42, toolbar 46 (page +20 px, InfoBar 48 when shown), flyout 380 wide.
- **Colours**: Mica-like `#EEF0F3`, surface `#FAFAFA`, accent `#005FB8` (would follow the
  Windows accent colour), InfoBar `#EFF4F9`.
- **Power users**: Windows compact sizing (tabs 32, toolbar 40).
- **From round 1**: *Refined* (tabs in the caption with our own window buttons) and *Compact*
  (downloads as a panel over the page instead of a bottom bar, here as a Windows flyout).
- **Cost: medium, 4–5 days**. Custom caption as in 1. The flyout is drawn over page tiles (overlay
  layer as in 4). Rounded page corners need a rounded clip, which the rasterizer lacks; corner
  masks drawn with `fill_path` over the tiles are the cheap way. Reading the Windows accent colour
  is a small Win32 call.

## Summary

| | Layout | Page height vs today | Thai titles | Main new engine work | Estimate |
|---|---|---|---|---|---|
| 1 Resin | tabs in coloured caption | +16 px | 232 px tabs | custom caption | 3–5 d |
| 2 Transit | vertical tabs | +24 px, 288 px narrower | full rows, best | page x offset, scrolling list | 4–6 d |
| 3 Official Thai | tall, labelled | ≈ same | tall rows, looped face | embed Sarabun, IDN display | 2–4 d |
| 4 Lacquer & gold | one row, command panel | +64 px | 168 px, short | theme, overlay layer, caption | 5–7 d |
| 5 Fluent | Windows 11 standard | +20 px | 228 px tabs | caption, overlay, rounded clip | 4–5 d |

Estimates are for the chrome alone, tests and golden images included; none touch page rendering.

## Round 1 (kept for comparison)

1280×800, made by the round-1 `build.py` (commit `b17bf40`). Their notes are in that commit's
README.

| Round 1 | Carried into round 2 by |
|---|---|
| [1 Refined](round-1/1-refined.png) | 1 Resin, 5 Fluent |
| [2 Compact](round-1/2-compact.png) | 1 Resin (power mode), 4 Lacquer, 5 Fluent (flyout) |
| [3 Vertical tabs](round-1/3-vertical-tabs.png) | 2 Transit |
| [4 Thai-first](round-1/4-thai-first.png) | 3 Official Thai |
| [5 Dark command bar](round-1/5-dark-command.png) | 4 Lacquer & gold |
