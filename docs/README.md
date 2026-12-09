# เอกสารของ ResinCore Browser

ResinCore Browser คือ web browser ที่เขียนใหม่ทั้งหมดด้วย Rust: engine ของเราเอง, เปิดเร็ว, กินแรมน้อย, ปลอดภัย, และรองรับภาษาไทยดีเยี่ยม
เจ้าของโปรเจกต์: Mrgunshi (ResinCore / Mrgunshi Studio) · ผู้ดูแลเอกสาร: ResinCore core team

> **ชื่อ:** ผลิตภัณฑ์ชื่อ **ResinCore Browser** (binary `resincore`, repo `ResinCoreAI/ResinCore-Browser`) · **ResinCore** คือชื่อรหัสของ engine และ codebase — crate ทั้งหมดยังขึ้นต้นด้วย `resincore-` และ JavaScript engine ชื่อ ResinCoreScript · เอกสารที่เขียนก่อน 2026-12-06 อาจเรียกผลิตภัณฑ์ว่า ResinCore

## เริ่มอ่านที่ไหน

| ถ้าต้องการ | อ่าน |
|---|---|
| เข้าใจระบบทั้งหมดและเหตุผลของการออกแบบ | [ARCHITECTURE.md](ARCHITECTURE.md) |
| รู้ว่าตอนนี้ทำอะไร ต่อไปทำอะไร และ "เสร็จ" วัดอย่างไร | [ROADMAP.md](ROADMAP.md) |
| รู้ว่า browser จะมีฟีเจอร์อะไร เมื่อไร | [FEATURES.md](FEATURES.md) |
| รู้ว่าอะไรอาจทำให้โปรเจกต์พลาด และรับมืออย่างไร | [RISKS.md](RISKS.md) |
| เขียนโค้ดของเฟสปัจจุบัน | [design/phase-3.md](design/phase-3.md) (เฟส 2: [design/phase-2.md](design/phase-2.md), เฟส 1: [design/phase-1.md](design/phase-1.md), เฟส 0: [design/phase-0.md](design/phase-0.md), [design/auto-update.md](design/auto-update.md)) |
| รู้ว่าทำไมตัดสินใจแบบนี้ | [decisions/](decisions/) |

## เป้าหมายที่ห้ามละเมิด

1. Engine ของเราเอง (HTML, CSS, layout, paint, JS, DOM)
2. Cold start < 300 ms, warm start < 100 ms
3. แท็บเปล่า < 50 MB รวมทุก process, หน้า static < 30 MB ต่อแท็บ
4. Memory-safe, แยก process, sandbox ตัว renderer, fuzz ทุก parser
5. ภาษาไทย: ตัดคำ, วางสระ/วรรณยุกต์, line breaking ถูกต้อง

นิยามการวัดของข้อ 2–3 อยู่ใน [ADR 0012](decisions/0012-measurement-definitions.md)

## Design docs (`design/`)

เขียนก่อนเริ่มโค้ดของแต่ละเฟสเสมอ

| เอกสาร | ขอบเขต | สถานะ |
|---|---|---|
| [phase-0.md](design/phase-0.md) | URL parser, HTTP/1.1 client บน rustls, CLI `resincore fetch`, CI, fuzzing, startup benchmark | ใช้งาน |
| [auto-update.md](design/auto-update.md) | `resincore-update`: GitHub Releases, manifest ลงนาม ed25519, การติดตั้งและ rollback | ใช้งาน (มีคำถามเปิดใน §10) |
| [phase-1.md](design/phase-1.md) | Text Browser: atom/arena, Encoding Standard, HTML tokenizer + tree builder, arena DOM, `resincore dump`, gzip/deflate, connection pool, UTS #46, work package | ใช้งาน |
| [phase-2.md](design/phase-2.md) | First Pixels: CSS, font + shaping ไทย, ตัดคำไทย + UAX #14, layout block/inline, display list, rasterizer, หน้าต่าง `winit`, ResinCoreScript front-end, work package | ใช้งาน |
| [phase-3.md](design/phase-3.md) | Usable: สัญญา browser ↔ renderer, shell core แบบ headless, layout รอบสอง (flex/table/position/overflow), รูปภาพ, การโต้ตอบ + ฟอร์ม, storage, cookie/cache/HSTS, IPC, multi-process, sandbox, work package | ใช้งาน (wave B/C ระดับ interface) |
| [layout-m5.md](design/layout-m5.md) | M5.1 layout ที่เหลือ: ชื่อเส้นและ shorthand `grid`, `border-style: hidden` ในตาราง, multi-column (`column-count`/`column-width`/`columns`/`column-fill`) | ใช้งาน |

## Architecture Decision Records (`decisions/`)

รูปแบบ: `NNNN-title.md` มีหัวข้อ Status / Context / Decision / Consequences / Alternatives · ADR ที่ถูกแทนที่ไม่ถูกลบ แต่เปลี่ยน Status เป็น "Superseded by NNNN"

| # | เรื่อง | Status |
|---|---|---|
| [0001](decisions/0001-workspace-layout.md) | Workspace layout: สร้าง crate เมื่อเฟสของมันเริ่ม | Accepted |
| [0002](decisions/0002-tls-rustls-aws-lc-rs.md) | TLS และ crypto: rustls + aws-lc-rs, root store จาก webpki-roots | Accepted |
| [0003](decisions/0003-blocking-networking-phase-0.md) | เครือข่ายเฟส 0: blocking `std::net`, ไม่มี async runtime | Accepted |
| [0004](decisions/0004-auto-update-github-releases.md) | Auto-update ผ่าน GitHub Releases + manifest ลงนาม ed25519 | Accepted |
| [0005](decisions/0005-serde-json-scope.md) | ขอบเขตการใช้ `serde_json` | Accepted |
| [0006](decisions/0006-allocator.md) | Allocator: system เป็นค่าเริ่มต้น, ตัดสินใหม่ด้วยผลวัด | Accepted (เฟส 0–1) |
| [0007](decisions/0007-idna-uts46-scope.md) | ขอบเขต IDNA/UTS #46 ใน `resincore-url` | Accepted |
| [0008](decisions/0008-lean-process-model-and-software-first-rendering.md) | Lean process model และ software-first rendering | **Proposed** |
| [0009](decisions/0009-compression-codecs.md) | Compression codec (เหลือเฉพาะ zstd) | **Proposed** |
| [0010](decisions/0010-resincorescript-constraints.md) | ข้อจำกัดเชิงออกแบบของ ResinCoreScript | **Proposed** |
| [0011](decisions/0011-dependency-and-unsafe-policy.md) | นโยบาย dependency และ `unsafe` | Accepted |
| [0012](decisions/0012-measurement-definitions.md) | นิยามการวัด startup และ RAM | **Proposed** |
| [0013](decisions/0013-inflate-in-house.md) | gzip/deflate: เขียน inflate เองในเฟส 1 | Accepted |
| [0014](decisions/0014-atom-table-per-document.md) | Dynamic atom อยู่ใน `AtomTable` ของเอกสาร | Accepted |
| [0015](decisions/0015-external-data-and-test-crates.md) | ข้อมูลภายนอก (vendor/lock) และ crate สำหรับ test/วัดผล | Accepted |
| [0016](decisions/0016-window-and-present.md) | หน้าต่างและการ present: `winit` + `softbuffer` | Proposed |
| [0017](decisions/0017-fonts.md) | ฟอนต์ที่ฝังใน binary และฟอนต์อ้างอิงของ reftest | Proposed |
| [0018](decisions/0018-thai-dictionary.md) | ที่มาของ dictionary ตัดคำไทยและชุดทดสอบ | Accepted |
| [0019](decisions/0019-phase-2-test-data.md) | ข้อมูลทดสอบของเฟส 2 และ reftest | Proposed |
| [0020](decisions/0020-phase-3-dependencies.md) | Dependency ภายนอกของเฟส 3 | Proposed |
| [0021](decisions/0021-browser-renderer-contract.md) | สัญญา browser ↔ renderer และ shell core แบบ headless | Accepted |
| [0022](decisions/0022-phase-3-test-data.md) | ข้อมูลทดสอบของเฟส 3 | Proposed |
| [0027](decisions/0027-brotli-in-house.md) | brotli: เขียน decoder เอง สำหรับ WOFF2 และ `Content-Encoding: br` | Accepted |
| [0031](decisions/0031-multicol-by-cutting.md) | Multi-column: วาง layout เป็นคอลัมน์เดียวแล้วตัด แทน fragmentation engine | Accepted |
| [0037](decisions/0037-search-engine-choice.md) | Search engine ที่ผู้ใช้เลือกได้ (`resincore://settings`), ค่าเริ่มต้น "ไม่มี" | Accepted |

ADR ที่เป็น **Proposed** รอการยืนยันจากเจ้าของโปรเจกต์ เพราะเปลี่ยนจากร่างแรกของแผนหรือเป็นการตีความ non-negotiable

## กติกาของเอกสาร

- ภาษาไทย คงศัพท์เทคนิคเป็นภาษาอังกฤษ
- การตัดสินใจเชิงสถาปัตยกรรมทุกครั้งต้องมี ADR; โค้ดที่ขัดกับเอกสารต้องแก้เอกสารใน PR เดียวกัน
- ตัวเลข budget ในเอกสารคือเป้าออกแบบ; ผลวัดจริงบันทึกใน `docs/benchmarks/` เมื่อปิดแต่ละ milestone
- ถ้าเอกสารใดขัดกับ non-negotiables ให้ยึด non-negotiables
