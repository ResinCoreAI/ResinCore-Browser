# 0035 — BN4: วัด engine JavaScript (`js.*`), ชุด js-light-10 และการเทียบกับ QuickJS

- **Status:** Accepted
- **Date:** 2026-12-09
- **Deciders:** ResinCore core team
- **สืบจาก:** [design/phase-4.md §16, §17, §21 ข้อ 2, 7, 8](../design/phase-4.md), [ADR 0012](0012-measurement-definitions.md), [ADR 0023](0023-phase-4-test-data.md)

## Context

M4.5 มี gate ด้านความเร็วและหน่วยความจำของ engine (§16): `js.realm_bytes` ≤ 1.5 MiB, `mem.jslight10_tab_mean` < 60 MB, `js.interp_ratio` ≤ 3.0 เทียบ QuickJS, `js.parse_compile_1mb_ms` < 60 ms และ `js.gc_pause_ms_p99` < 20 ms บน heap 32 MiB · ก่อน WP นี้ไม่มีอะไรวัดตัวเลขเหล่านี้ และ WP-VM2 (shape, inline cache, string แบบ Latin-1/rope, lazy compile) ต้องมีตัววัดก่อนจึงจะบอกได้ว่าดีขึ้นเท่าไร · §21 ข้อ 8 ตัดสินให้ build engine ด้วย `opt-level = "s"` โดยรู้ว่าช้าลงราว 12% และให้ BN4 วัดผลต่อ gate

เครื่องนักพัฒนาไม่มี QuickJS (และไม่มี C compiler) และยังไม่ได้อนุญาตให้ดาวน์โหลด Octane หรือบันทึกสำเนาเว็บจริงของเจ้าของ (§21 ข้อ 7)

## Decision

1. **scenario `js` ใน `resincore-bench`** (`crates/resincore-bench/src/scenarios/js.rs`) วัด:
   - `js.realm_bytes` (det) = `Runtime::new(..).heap_bytes()`
   - `js.parse_compile_1mb_ms` (wall) = `eval_script` ของสำเนา bundle Vite + React 19 (`resincore-browser/tests/data/vite-react`) ที่ห่อด้วย `void function () {...};` จนถึง 1 MiB (parse + compile, ไม่รัน) ใน runtime ใหม่ทุกรอบ
   - `js.gc_pause_ms_p99` (wall) = pause ที่นานที่สุดของ `collect_garbage` 20 ครั้งบน heap ราว 32 MiB (นานสุดของ 20 ≥ p95 — ใช้แทน p99 ซึ่งต้องใช้ตัวอย่างมากกว่านี้)
   - `js.bench.<name>_ms` (wall, ข้อมูล) ของชุด `benches/js`
   - ใน debug build วัดแค่สองตัวแรก ที่เหลือประกาศ unavailable (นานหลายนาทีและไม่บอกอะไรเกี่ยวกับ R1)
2. **ชุด `benches/js` เขียนขึ้นเอง** (9 ไฟล์: fib, objects, classes, closures, arrays, strings, regexp, json, collections) แทน Octane ที่ §16 เสนอ จนกว่าจะได้รับอนุญาตให้นำเข้า · ทุกไฟล์มี `bench()` ที่คืน checksum และ `driver.js` รัน warm-up 1 รอบ + 5 รอบ, ตรวจ checksum ทุกรอบ แล้วคืนเวลาที่ดีที่สุด · ไฟล์เดียวกันรันได้ทั้งใน engine ของเราและ `qjs` (ตรวจกับ Node แล้วว่า checksum ตรง)
3. **`cargo xtask bench-js [--qjs <path>] [--opt3] [--runs N]`** build `resincore-bench` แบบ release, รัน scenario `js`, รัน `qjs` บนไฟล์เดียวกัน (path จาก `--qjs` หรือ `RESINCORE_QJS`) แล้วรายงาน `js.interp_ratio` = geomean ของ (เวลาเรา / เวลา QuickJS) และล้มเมื่อเกิน 3.0 · ไม่มี QuickJS ก็ยังรายงานส่วนที่เหลือ · `--opt3` build engine ด้วย `opt-level = 3` ใน target dir แยก (`--config profile.release.package.*`) เพื่อวัดราคาของ §21 ข้อ 8 · ไม่อยู่ใน CI (§16)
4. **js-light-10** (`benches/data/js-light-10/`, `pages.txt`): แอป Vite + React ของ repo + 9 หน้าที่เขียนขึ้นเอง (localStorage/sessionStorage, cookie, timer, `fetch` ไฟล์ JSON และ POST, `innerHTML`, event, form) ไม่มีเครือข่ายภายนอก, script แต่ละหน้า ≤ 300 KB · test `memory_of_js_light_10` ใน `apps/resincore-shell/tests/memory.rs` เปิด 10 หน้า หน้าละแท็บ ผ่าน server loopback เดิม รอ script 1.5 s แล้ววัดด้วยวิธีเดียวกับ `mem.static10_tab_mean` (renderer + tile ที่เพิ่มจากหน้า blank หาร 10) · `xtask bench` อ่านบรรทัด `mem.jslight10_tab_mean` แล้ว · หน้าจากเว็บของเจ้าของแทนที่หน้าที่เขียนเองได้ภายหลังเมื่อได้รับอนุญาต (§21 ข้อ 7)
5. **budget** ใน `benches/budgets.toml` `[max]`: `js.realm_bytes` 1,572,864 (det, ล้มทันที), `mem.jslight10_tab_mean` 60 MB, และ wall ที่ 2 เท่าของเป้า R1 ตามแบบเดิม (`js.parse_compile_1mb_ms` 120, `js.gc_pause_ms_p99` 40)
6. **§21 ข้อ 8 (`opt-level = "s"`) คงไว้** ดูผลวัดด้านล่าง: ราคาจริงบนชุดนี้คือช้าลง ≈ 9% (geomean) และ parse/GC ไม่เปลี่ยน · gate เดียวที่ opt-level มีผลคือ `js.interp_ratio` ซึ่งยังวัดไม่ได้ · กติกา: เมื่อวัด ratio ได้ ถ้า ratio ของ build `"s"` เกิน 3.0 แต่ ratio ของ `--opt3` ไม่เกิน ให้ย้าย `resincore-script` กลับเป็น `opt-level = 3` (ภายใต้ gate binary 14 MiB) · ถ้าเกินทั้งคู่ ปัญหาอยู่ที่ interpreter ไม่ใช่ opt-level

## ผลวัด (Windows x64, release + fat LTO, main ที่ 5c3b2cd3 ก่อน VM2)

| Metric | ค่า | เป้า | ผล |
|---|---|---|---|
| `js.realm_bytes` | 239,492 | ≤ 1,572,864 | ผ่าน |
| `js.parse_compile_1mb_ms` | 130–135 | < 60 (R1) | **ไม่ผ่าน** (≈ 2.2 เท่า) — opt-level ไม่มีผล (131.6 กับ 130.1) |
| `js.gc_pause_ms_p99` | 9–12 (heap 33.3 MB) | < 20 | ผ่าน |
| `mem.jslight10_tab_mean` | 9.4 MB (debug, in-process harness) | < 60 MB | ผ่าน |
| `js.interp_ratio` | — | ≤ 3.0 | ยังไม่วัด (ไม่มี QuickJS บนเครื่อง) |

เวลา `benches/js` (ms, ดีที่สุดของ 2 รอบ build × 5 รอบวัด) — `"s"` / `3`: fib 25/24, objects 330/298, classes 102/97, closures 166/148, arrays 77/70, strings 167/157, regexp 75/69, json 118/109, collections 148/129 · geomean ช้าลง 8.9% (closures +12%, collections +15%, objects +11%)

## Consequences

- VM2 และ WP ถัดไปวัดตัวเองได้ด้วย `cargo run --release -p resincore-bench -- js` หรือ `cargo xtask bench-js`
- `js.parse_compile_1mb_ms` ไม่ผ่านเป้า — lazy compile ของ VM2 คือทางแก้หลัก (bundle ส่วนใหญ่เป็นฟังก์ชันที่ยังไม่ถูกเรียก) · ถ้ายังไม่ผ่านต้องดู parser
- ชุด benchmark ที่เขียนเองวัด interpreter ได้กว้างพอสำหรับเทียบ แต่ไม่ใช่ Octane: ratio ที่ได้อาจต่างจาก ratio บน Octane — เมื่อได้รับอนุญาตให้นำเข้า Octane (BSD) ให้เพิ่มไฟล์ลง `benches/js` พร้อม LICENSE และเพิ่มชื่อใน `BENCHES`
- js-light-10 ตอนนี้เป็นหน้าที่เขียนเองเกือบทั้งหมด จึงเบากว่าเว็บจริง — ตัวเลข 9.4 MB เป็นขอบล่าง

## ยังไม่ทำ

- `js.interp_ratio` จริง: ต้องมี `qjs` ที่ pin เวอร์ชัน (`--qjs <path>`)
- Octane (`richards`, `deltablue`, `navier-stokes`, `crypto`) และ `dom-free-react-render` ของ §16
- สำเนา `resincore.ai` / `rscraft.resincore.tech` ใน js-light-10
- p99 ของ GC ที่แท้จริง (ต้องใช้ตัวอย่าง ≥ 100 ครั้ง)
- `mem.jslight10_tab_mean` บน R1 ด้วย release build (`cargo xtask bench`)

## ภาคผนวก (2026-12-09): QuickJS, Octane และสำเนาเว็บ — เจ้าของโปรเจกต์อนุญาตแล้ว

- **QuickJS ที่ pin ไว้:** `quickjs-win-x86_64-2025-04-26.zip` จาก bellard.org (zip sha256 `093e0ea8f38c38600dfe251dad82eb9097e3a67e7e56a23b5099ae3fb6a3bf06`, `qjs.exe` sha256 `110369a7a4746712a084ca3141fd08157330db4dfa84cce03cda1138b16c415a`) · ไม่อยู่ใน git · ใช้ผ่าน `cargo xtask bench-js --qjs <path>`
- **Octane:** `base.js`, `richards.js`, `deltablue.js`, `navier-stokes.js`, `crypto.js` จาก chromium/octane commit `570ad1cc` (BSD-3-Clause, ไม่แก้ไข) ใน `benches/js/octane/` + `adapter.js` ที่เขียนเอง (รันแต่ละ benchmark จำนวนรอบคงที่, Octane ตรวจผลเอง) · ชื่อ `octane-<x>` ใน `BENCHES`
- **สำเนา `rscraft.resincore.tech`:** `benches/data/sites/rscraft/` (ไม่แก้ไข, JavaScript ≈ 610 KB เกินเพดาน 300 KB ของ js-light-10 จึงไม่แทนหน้าใน js-light-10) · test `memory_of_site_snapshots` (`mem.rscraft_tab`, ข้อมูลเท่านั้น): 41.2 MB บน main, 33.7 MB หลัง VM2 (debug) · `resincore.ai` ยังตอบ 502
- **`js.interp_ratio` (13 benchmark, Windows x64, release):**

| build | ratio | Octane 4 ตัวอย่างเดียว |
|---|---|---|
| main, `opt-level = "s"` | 2.63 | ≈ 3.5 |
| VM2, `opt-level = "s"` | **2.22** (ผ่าน ≤ 3.0) | ≈ 3.0 |
| VM2, `opt-level = 3` | 2.06 | ≈ 2.8 |

- ตามกติกาข้อ 6: ratio ของ build `"s"` ไม่เกิน 3.0 จึง**คง `opt-level = "s"`** (ราคา ≈ 7% ของ ratio) · ตัวที่ไกลเป้าที่สุดคืองานตัวเลขล้วน (`navier-stokes` 4.1, `crypto` 3.9, `closures` 3.3) — งานถัดไปของ interpreter ควรเริ่มที่ number ใน register และ array ของ double
