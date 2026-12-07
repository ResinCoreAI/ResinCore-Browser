# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Both everyday Thai users and power users, equally. The default experience is for everyday
people on home and office Windows PCs and laptops (1366 to 1920 px wide) reading Thai news,
shopping and using government sites. Power users (developers, many tabs, keyboard-heavy, large
monitors) get an option for a denser, faster layout rather than a separate product.

## Product Purpose

ResinCore Browser is a web browser written from scratch in Rust: its own HTML, CSS, layout,
paint, DOM and JavaScript engine, with no third-party engine or webview. It exists to be fast,
light, safe and excellent at Thai. Success means people choose it as their daily browser.

## Positioning

The only browser whose whole stack, down to text shaping and the rasterizer, is its own and is
built Thai-first: correct Thai word breaking, mark placement and line breaking everywhere,
including the browser's own interface. Hard goals: cold start under 300 ms, an empty tab under
50 MB across all processes, memory safety, process isolation and a sandboxed renderer.

## Operating Context

A desktop window on Windows first (Linux and macOS later). Tabs (with pinned tabs), back,
forward, reload, an address field with suggestions and a bookmark star, a download bar and an
update bar at the bottom, and browser-drawn pages: new tab, error, crashed, and `resincore://`
pages (history, bookmarks, downloads). Updates come from GitHub Releases with signed manifests.

## Capabilities and Constraints

- The browser chrome is drawn by the engine itself (`crates/resincore-browser/src/chrome.rs`):
  no native widgets, no webview, no GPU yet. Mockups are HTML only as a stand-in.
- The rasterizer draws filled rectangles, 1 px borders, straight-alpha fills, group opacity,
  anti-aliased paths (so rounded shapes), glyphs and images. It has no shadows, gradients or blur.
- Fonts on hand: Noto Sans, Noto Sans Thai, Sarabun, Regular weight only; bold is synthetic.
  Adding faces is possible but grows the binary and needs an ADR.
- The OS title bar is native today; a custom title bar is possible but costs platform work.
- Thai and English UI text; Thai must never be clipped (stacked vowels and tone marks).
- Undecided: tab groups, theming (light/dark), sidebar vs top tabs.

## Brand Commitments

The name ResinCore Browser. Windows-native feel; it must not look like a macOS app (user
instruction, 2026-12-07). Thai-first.

## Evidence on Hand

No logo, icon set, screenshots or user research yet. Current look: the golden image
`crates/resincore-browser/tests/data/composite-basic.png`. Do not invent user numbers,
benchmarks beyond those in README.md, or partner names.

## Product Principles

- Thai is a first-class script in every pixel of the interface, not a fallback.
- Fast and light beats ornate: every visual choice must be cheap to draw on the CPU.
- Familiar for everyday users, with an opt-in for power users.
- Honest security cues: show what is safe or not plainly, never alarm for show.

## Accessibility & Inclusion

Readable Thai at UI sizes (no clipped marks), contrast at least 4.5:1 for text, full keyboard
use (address field, tabs, bars), visible focus.
