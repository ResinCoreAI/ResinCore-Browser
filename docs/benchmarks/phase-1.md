# Phase 1 benchmark results

Results of `cargo xtask bench-phase1 --check --json` (design `docs/design/phase-1.md` §12).

> **These are not the R1 numbers that close phase 1.** They were measured on the developer's
> Windows laptop while other work was running on the same machine: parallel builds and test runs
> of other work packages in other worktrees (five `cargo`/`clippy` processes were running
> right after this run). Power state and background load were not controlled as ADR 0012 asks.
> Wall-clock values (`*_ms`, `*_mb_s`) and the OS value (`dump.rss_peak_bytes`) are noisy and
> can be off by a wide margin either way. Deterministic values (counts, bytes, bytes/node) do not
> depend on the machine, only on the code, the `rustc` version and the pointer width. The official
> M1.x closing numbers must be recorded on R1 (release build, on mains power, idle) with the same
> command, replacing or extending this file (§12.3).

| | |
|---|---|
| Commit | `925bfa5c3dece5e4370d824f614517fe0138733f` |
| rustc | `rustc 1.99.1 (58cf8f9c3 2026-10-13)` |
| Pointer width | 64 |
| Corpus SHA-256 | `28023e1f9284a32a61690ba54a49b59f6ea75d9fe10dd24f0f59b53eaf0b161a` (1 MiB, `resincore_testutil::corpus`) |
| Machine | Intel Core i9-12900H (14 cores, 20 threads), 32 GB RAM, Windows 11 Home 10.0.26300; not idle |
| Runs | resincore-bench: 2 warm-up + 9 measured runs per scenario; startup: 1 + 30 runs |
| Result | all gates passed (`failures: []`) |

After this run, one word in `en-article.html` changed ("three columns" → "two columns"), so the corpus SHA-256 is now `d80cbff62ab2448f56918e87f7fb038539efafb00e25fa4f3103e1ee65844850` and `benches/baselines/phase-1.json` was re-recorded. The numbers below are from the run at the commit above.

Wall-clock gates use the **best** run (min time, max throughput) against a budget of twice the
R1 target; the median is reported next to it.

## §12.2 metrics

| Milestone | Metric | Kind | Value (gated) | Median | Gate in `xtask ci` | R1 target | Status |
|---|---|---|---|---|---|---|---|
| M1.1 | `atoms.static_lookup_allocs` | det | 0 count | - | = 0 | — | ok |
| M1.1 | `enc.decode_874_mb_s` | wall | 540 MB/s | 524.3 | info | — | info |
| M1.1 | `enc.decode_utf8_mb_s` | wall | 1,934.9 MB/s | 1824.8 | info | — | info |
| M1.2 | `tok.mb_s` | wall | 235.9 MB/s | 226.8 | >= 50 | >= 100 MB/s | ok |
| M1.2 | `tok.allocs` | det | 19 count | - | <= baseline +5% | — | ok |
| M1.2 | `tok.tokens` | det | 67,543 count | - | = baseline | — | ok |
| M1.3 | `tree.parse_1m_ms` | wall | 14.698 ms | 15.279 | < 60 | < 30 ms | ok |
| M1.3 | `tree.allocs` | det | 20,392 count | - | <= baseline +5% | — | ok |
| M1.3 | `tree.alloc_bytes` | det | 10,787,154 bytes | - | <= baseline +5% | — | ok |
| M1.3 | `tree.peak_live_bytes` | det | 5,048,262 bytes | - | <= baseline +5% | — | ok |
| M1.3 | `dom.bytes_per_node.mean` | det | 54.613 bytes/node | - | <= 120 and <= baseline +5% | <= 120 B/node | ok |
| M1.3 | `dom.node_size` | det | 36 bytes | - | <= 48 | <= 48 | ok |
| M1.4 | `inflate.mb_s` | wall | 326.7 MB/s | 311.9 | info (expected >= 150) | — | info |
| M1.4 | `inflate.bomb_peak_live_bytes` | det | 41,072 bytes | - | <= 2 MiB | — | ok |
| M1.4 | `idna.ascii_fast_path_allocs` | det | 122 count | - | <= baseline | — | ok |
| M1.5 | `dump.total_1m_ms` | wall | 27.806 ms | 28.796 | < 160 | < 80 ms | ok |
| M1.5 | `dump.peak_live_bytes` | det | 6,096,791 bytes | - | <= 10 MiB and <= baseline +5% | peak RSS < 20 MB | ok |
| M1.5 | `dump.rss_peak_bytes` | os | 10,948,608 bytes | - | Linux < 20 MB; Windows: report | < 20 MB | info |
| M1.5 | `startup.version_ms` | wall | 7.254 ms | 8.892 | <= 300 | no regression | ok |
| M1.5 | `binary.size` | det | 3,198,976 bytes | - | <= 5 MiB | no regression | ok |

`dom.bytes_per_node` per static-10 page (structural bytes / node after `compact()`, text content
not counted; gate <= 120 and <= baseline +5%):

| Page | bytes/node |
|---|---|
| `en-article` | 51.56 |
| `en-forms-misc` | 59.28 |
| `en-legacy-1252` | 54.214 |
| `en-reference` | 50.209 |
| `th-blog-874-nometa` | 54.796 |
| `th-docs` | 50.385 |
| `th-gov-874` | 57.995 |
| `th-literature` | 52.508 |
| `th-news` | 56.315 |
| `th-wiki` | 58.871 |

Other values recorded (information only):

- `tree.nodes`: 45,346 count
- `tree.parse_errors`: 24 count
- `dom.nodes`: 21,145 count
- `dom.text_bytes`: 278,799 bytes
- `dom.memory_usage_vs_heap_pct`: 100 %
- `dump.allocs`: 118,156 count
- `dump.alloc_bytes`: 16,691,127 bytes
- `dump.output_bytes`: 596,599 bytes
- `dump.output_lines`: 13,997 count
- `dump.links`: 640 count
- `inflate.plain_bytes`: 458,612 bytes
- `idna.thai_host_allocs`: 48 count

## Notes

- `dump.rss_peak_bytes` on Windows is the `PeakWorkingSet64` of the release `resincore dump` on the
  corpus, read through PowerShell while the process waits at its end (`RESINCORE_BENCH_HOLD`). The
  20 MB limit is a gate on Linux only, where the shell reports its own `VmHWM`; here it is
  reported. The working set includes the executable image and the C runtime, so it is not the
  same quantity as Linux `VmHWM`.
- `dump.peak_live_bytes` (heap peak of read buffer + parse + render, in-process) is the
  deterministic stand-in for RSS and is gated everywhere.
- `tree.parse_1m_ms` and `dump.total_1m_ms` are already below the R1 targets (30 ms, 80 ms) on
  this machine, but that does not close M1.3/M1.5: the R1 run does.
- Not measured here: instruction counts (`perf`, Linux only) and Linux/macOS values.

## Raw JSON

```json
{
  "bench": {
    "corpus_sha256": "28023e1f9284a32a61690ba54a49b59f6ea75d9fe10dd24f0f59b53eaf0b161a",
    "errors": {},
    "metrics": {
      "atoms.static_lookup_allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 0
      },
      "binary.size": {
        "kind": "det",
        "unit": "bytes",
        "value": 3198976
      },
      "dom.bytes_per_node.en-article": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 51.56
      },
      "dom.bytes_per_node.en-forms-misc": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 59.28
      },
      "dom.bytes_per_node.en-legacy-1252": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 54.214
      },
      "dom.bytes_per_node.en-reference": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 50.209
      },
      "dom.bytes_per_node.mean": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 54.613
      },
      "dom.bytes_per_node.th-blog-874-nometa": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 54.796
      },
      "dom.bytes_per_node.th-docs": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 50.385
      },
      "dom.bytes_per_node.th-gov-874": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 57.995
      },
      "dom.bytes_per_node.th-literature": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 52.508
      },
      "dom.bytes_per_node.th-news": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 56.315
      },
      "dom.bytes_per_node.th-wiki": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes/node",
        "value": 58.871
      },
      "dom.memory_usage_vs_heap_pct": {
        "better": "lower",
        "kind": "det",
        "unit": "%",
        "value": 100
      },
      "dom.node_size": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 36
      },
      "dom.nodes": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 21145
      },
      "dom.text_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 278799
      },
      "dump.alloc_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 16691127
      },
      "dump.allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 118156
      },
      "dump.links": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 640
      },
      "dump.output_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 596599
      },
      "dump.output_lines": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 13997
      },
      "dump.peak_live_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 6096791
      },
      "dump.rss_peak_bytes": {
        "kind": "os",
        "unit": "bytes",
        "value": 10948608
      },
      "dump.total_1m_ms": {
        "better": "lower",
        "kind": "wall",
        "median": 28.796,
        "unit": "ms",
        "value": 27.806
      },
      "enc.decode_874_allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 1
      },
      "enc.decode_874_mb_s": {
        "better": "higher",
        "kind": "wall",
        "median": 524.3,
        "unit": "MB/s",
        "value": 540
      },
      "enc.decode_utf8_allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 1
      },
      "enc.decode_utf8_mb_s": {
        "better": "higher",
        "kind": "wall",
        "median": 1824.8,
        "unit": "MB/s",
        "value": 1934.9
      },
      "idna.ascii_fast_path_allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 122
      },
      "idna.thai_host_allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 48
      },
      "inflate.bomb_allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 1
      },
      "inflate.bomb_peak_live_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 41072
      },
      "inflate.mb_s": {
        "better": "higher",
        "kind": "wall",
        "median": 311.9,
        "unit": "MB/s",
        "value": 326.7
      },
      "inflate.plain_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 458612
      },
      "startup.version_ms": {
        "kind": "wall",
        "median": 8.892,
        "unit": "ms",
        "value": 7.254
      },
      "tok.alloc_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 1545
      },
      "tok.allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 19
      },
      "tok.mb_s": {
        "better": "higher",
        "kind": "wall",
        "median": 226.8,
        "unit": "MB/s",
        "value": 235.9
      },
      "tok.parse_errors": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 3
      },
      "tok.peak_live_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 884
      },
      "tok.tokens": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 67543
      },
      "tree.alloc_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 10787154
      },
      "tree.allocs": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 20392
      },
      "tree.nodes": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 45346
      },
      "tree.parse_1m_ms": {
        "better": "lower",
        "kind": "wall",
        "median": 15.279,
        "unit": "ms",
        "value": 14.698
      },
      "tree.parse_errors": {
        "better": "lower",
        "kind": "det",
        "unit": "count",
        "value": 24
      },
      "tree.peak_live_bytes": {
        "better": "lower",
        "kind": "det",
        "unit": "bytes",
        "value": 5048262
      }
    },
    "pointer_width": 64,
    "runs": 9,
    "scenarios": [
      "atoms",
      "enc",
      "tok",
      "dom",
      "tree",
      "idna",
      "inflate",
      "dump"
    ],
    "schema": 1,
    "tool": "resincore-bench",
    "unavailable": {},
    "unstable": [],
    "warmup": 2
  },
  "commit": "925bfa5c3dece5e4370d824f614517fe0138733f",
  "failures": [],
  "gates": {
    "atoms.static_lookup_allocs": "ok",
    "binary.size": "ok",
    "dom.bytes_per_node.en-article": "ok",
    "dom.bytes_per_node.en-forms-misc": "ok",
    "dom.bytes_per_node.en-legacy-1252": "ok",
    "dom.bytes_per_node.en-reference": "ok",
    "dom.bytes_per_node.mean": "ok",
    "dom.bytes_per_node.th-blog-874-nometa": "ok",
    "dom.bytes_per_node.th-docs": "ok",
    "dom.bytes_per_node.th-gov-874": "ok",
    "dom.bytes_per_node.th-literature": "ok",
    "dom.bytes_per_node.th-news": "ok",
    "dom.bytes_per_node.th-wiki": "ok",
    "dom.node_size": "ok",
    "dump.peak_live_bytes": "ok",
    "dump.total_1m_ms": "ok",
    "idna.ascii_fast_path_allocs": "ok",
    "inflate.bomb_peak_live_bytes": "ok",
    "startup.version_ms": "ok",
    "tok.allocs": "ok",
    "tok.mb_s": "ok",
    "tok.tokens": "ok",
    "tree.alloc_bytes": "ok",
    "tree.allocs": "ok",
    "tree.parse_1m_ms": "ok",
    "tree.peak_live_bytes": "ok"
  },
  "rustc": "rustc 1.99.1 (58cf8f9c3 2026-10-13)",
  "warnings": []
}
```
