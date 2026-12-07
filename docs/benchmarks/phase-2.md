# Phase 2 benchmark results

Results of `cargo xtask bench --check` (design `docs/design/phase-2.md` §12; the command was
`bench-phase1`, which remains an alias).

> **These are not the R1 numbers that close phase 2.** They come from the developer's Windows
> laptop while other work packages were building and testing in other worktrees on the same
> machine. Power state and background load were not controlled as ADR 0012 asks. Wall-clock
> values (`*_ms`, `*_mb_s`) and OS values (`mem.*`, `dump.rss_peak_bytes`) are noisy:
> `layout.static10_ms` moved between 17.9 and 22.2 ms over three runs of the same commit.
> Deterministic values (counts, bytes, groups per element) depend only on the code, the `rustc`
> version and the pointer width. Every metric marked **R1-pending** must be measured again on
> R1 (release build, mains power, idle) with the same command before its milestone closes.

| | |
|---|---|
| Commit | `b8fa6c9f8e2b9f7232c1ab4bc158ab33a73f1249` |
| rustc | `rustc 1.99.1 (58cf8f9c3 2026-10-13)` (clippy gate: 1.100.0) |
| Build | release profile (`opt-level = 3`, fat LTO, one codegen unit, `+crt-static`), the profile `release.yml` ships |
| Pointer width | 64 |
| Corpus SHA-256 | `d80cbff62ab2448f56918e87f7fb038539efafb00e25fa4f3103e1ee65844850` (1 MiB, `resincore_testutil::corpus`) |
| Machine | 12th Gen Intel Core i9-12900H (14 cores, 20 threads), 31.7 GB RAM, Windows 11 Home 10.0.26300; not idle |
| Runs | resincore-bench: 2 warm-up + 9 measured runs per scenario; startup: 1 + 30 runs |
| Result | all gates passed |

Wall-clock gates use the **best** run against a budget of twice the R1 target (as in phase 1)
and only warn in `cargo xtask ci`; the median is next to it. Deterministic gates fail.

## §12 metrics

| Milestone | Metric | Kind | Value (gated) | Median | Gate in `xtask bench` | Target | Status |
|---|---|---|---|---|---|---|---|
| M2.1 | `css.parse_mb_s` | wall | 18.8 MB/s | 18.1 | info | — | info (noisy) |
| M2.1 | `style.groups_per_element` | det | 0.0325 | - | <= 0.10 | <= 0.10 | ok |
| M2.1 | `style.ua_parse_at_startup` | det | 0 | - | = 0 | = 0 | ok |
| M2.2 | `text.font_index_load_ms` | wall | 0.499 ms | 0.577 | < 5 | < 5 ms | ok (noisy) |
| M2.3 | `text.thai_segment_1m_ms` | wall | 20.0 ms | 20.6 | < 100 | < 50 ms (R1) | ok here; R1-pending |
| M2.3 | `text.thaidict_bytes` | det | 290,684 bytes | - | <= 600 KiB | <= 600 KiB | ok |
| M2.3 | `text.thaidict_heap` | det | 0 allocations | - | = 0 | = 0 | ok |
| M2.4 | `layout.static10_ms` (slowest page) | wall | 22.2 ms | 28.1 | < 60 | < 30 ms (R1) | ok here; R1-pending |
| M2.4 | `layout.relayout_ms` (slowest page) | wall | 2.46 ms | 2.53 | < 30 | < 15 ms (R1) | ok here; R1-pending |
| M2.5 | `paint.scroll_frame_ms` (p95) | wall | 1.10 ms | 0.56 | < 33.4 | < 16.7 ms (R1) | ok here; R1-pending |
| M2.5 | `startup.first_frame_cold_ms` | wall | **not measured** | - | skip | < 300 ms (R1) | not measured |
| M2.5 | `startup.first_frame_warm_ms` | wall | **not measured** | - | skip | < 100 ms (R1) | not measured |
| M2.5 | `mem.blank_rss` | os | 20,799,488 bytes (19.8 MiB) | - | Linux < 25 MB; Windows: report | < 25 MB | info (noisy; see note) |
| M2.5 | `mem.static10_rss_mean` | os | 24,141,824 bytes (23.0 MiB) | - | Linux < 30 MB; Windows: report | < 30 MB | info (noisy; see note) |
| M2.5 | `binary.size` | det | 4,854,784 bytes (4.63 MiB) | - | <= 9,437,184 | < 9 MB | ok |
| §15 | `idna.ascii_fast_path_allocs` | det | 75 (8 URLs) | - | <= baseline | — | ok (was 122) |

Notes:

- **Layout timing** runs the real adapters: resincore-css computed styles, the resincore-text shaper
  over the embedded fonts and the line breaker with its Thai dictionary. It times the first
  layout (style conversion, shaping, line breaking, box and fragment trees) of each page at
  1280 x 800; styling is not included. No page truncated its shaping
  (`ShapeStats::truncated`). The duplicated geometry types are converted in the adapters; the
  copy cost stays well inside the budget, so layout does not re-export resincore-text's types.
- **`paint.scroll_frame_ms`** is one 100 px wheel step: blit the rows that stay visible and
  paint the exposed strip, 40 steps per page over all ten pages. The window present
  (softbuffer) is not included: that needs a window.
- **First frame** opens a real window (`resincore open --exit-after-first-frame`), so neither
  `bench` nor `ci` runs it. Measure it by hand with `cargo xtask bench-startup --first-frame`
  on R1.
- **`mem.*`** are the peak working set (Windows) of `resincore render <page> --png`, the
  offscreen pipeline at 1280 x 800, not of the `open` window, which adds winit and the
  softbuffer surface. They are a gate on Linux only (`VmHWM`), like `dump.rss_peak_bytes`.
  `xtask` renders the static-10 files by path, so pages whose charset comes from the HTTP
  header in `MANIFEST.toml` are decoded by sniffing; the memory figure barely depends on it.
- **`binary.size`** is the release `resincore.exe` with both embedded fonts, the Thai
  dictionary and the `--licenses` notices linked in.

### Per page

| Page | `layout.static10_ms` | `style.groups_per_element` |
|---|---|---|
| `th-news` | 17.4 | 0.0297 |
| `th-gov-874` | 15.8 | 0.0119 |
| `th-wiki` | 16.9 | 0.0403 |
| `th-literature` | 8.8 | 0.0538 |
| `th-blog-874-nometa` | 22.2 | 0.0444 |
| `th-docs` | 17.7 | 0.0359 |
| `en-article` | 20.7 | 0.1181 |
| `en-reference` | 17.6 | 0.0107 |
| `en-legacy-1252` | 17.5 | 0.0298 |
| `en-forms-misc` | 10.4 | 0.0417 |

`style.groups_per_element` is gated over all elements of the ten pages together (0.0325);
`en-article` alone is 0.118, above 0.10, which the corpus-wide gate allows. The pages' linked
style sheets are not in the repository, so only their `<style>` elements are counted.

## Phase 1 metrics at this commit

| Metric | Phase 1 record | Now | Note |
|---|---|---|---|
| `tok.mb_s` | 235.9 MB/s | 290.9 MB/s | noisy |
| `tree.parse_1m_ms` | 14.7 ms | 11.6 ms | noisy |
| `dump.total_1m_ms` | 27.8 ms | 23.0 ms | noisy |
| `dump.allocs` | 118,156 | 115,177 | fewer URL allocations |
| `idna.ascii_fast_path_allocs` | 122 | 75 | §15: fewer reallocations in `Url::parse` |
| `idna.thai_host_allocs` | 48 | 34 | same change |
| `dump.rss_peak_bytes` | 10,948,608 | 13,590,528 | noisy (Windows peak working set) |
| `startup.version_ms` | 7.3 ms | 9.8 ms | noisy |

All other deterministic phase-1 metrics are unchanged; `benches/baselines/phase-2.json` now
holds the baseline for both phases (`phase-1.json` stays as the phase-1 record).

## Not measured or not verified here

- `startup.first_frame_cold_ms` / `_warm_ms`: not measured (needs a window).
- Every wall-clock and OS value above: measured on a loaded laptop, R1-pending.
- Cross-OS determinism of the pixels: argued, not observed. Only Windows was run. The
  pixels-10 hashes are equal in debug and release builds. The only floating-point steps on the
  way to a pixel are `size * 64` rounded once (exact for sizes in 1/64 px) and the rounding of
  glyph outline coordinates, which are integers in TrueType and otherwise come from IEEE
  add/multiply (no FMA contraction, no libm calls), the same on every OS.
- Fuzzing: `cargo fuzz` is not installed on this machine, so the phase-2 targets were
  compile-checked only (`cargo check --manifest-path fuzz/Cargo.toml`). CI runs each for 60
  seconds.
