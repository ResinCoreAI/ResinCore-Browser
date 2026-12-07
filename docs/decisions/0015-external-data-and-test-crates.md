# 0015 — ข้อมูลภายนอก (vendor หรือ lock) และ crate สำหรับ test/วัดผล

- **Status:** Accepted (ข้อ 1–2 มีผลต่อขนาด repo สาธารณะ — แจ้งเจ้าของโปรเจกต์ใน [design/phase-1.md §16](../design/phase-1.md#16-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน))
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team
- **แก้:** [ADR 0011](0011-dependency-and-unsafe-policy.md) ข้อ C.2 (เพิ่ม `resincore-testutil`)

## Context

เฟส 1 เป็นเฟสแรกที่พึ่งข้อมูลภายนอกจำนวนมาก: ชุดทดสอบ (html5lib-tests, ไฟล์ของ WPT), ข้อมูลของมาตรฐานที่ต้องแปลงเป็นตาราง (index ของ Encoding Standard, `entities.json`, ไฟล์ Unicode สำหรับ UTS #46/NFC) [ADR 0011](0011-dependency-and-unsafe-policy.md) ข้อ D กำหนดไว้แค่ว่า "ไม่มี `build.rs` ที่ดาวน์โหลด" และ "ตารางที่สร้างถูก commit พร้อม hash ของต้นทาง" แต่ไม่ได้บอกว่าไฟล์ต้นทางเองอยู่ที่ไหน

ข้อจำกัด: gate ประจำคือ `cargo xtask ci` บนเครื่องนักพัฒนา ซึ่งต้อง **ทำงานได้โดยไม่มีเครือข่าย** และ repo เป็นสาธารณะ (ทุกไฟล์ที่ commit ต้องมี license ที่อนุญาตให้แจกจ่ายซ้ำ)

เรื่องที่สอง: เกณฑ์ของ M1.1 ("static atom ไม่ใช้ heap — ยืนยันด้วย counting allocator") และ gate แบบ deterministic ทั้งหมดต้องใช้ `GlobalAlloc` ที่นับ allocation ([ADR 0006](0006-allocator.md) ข้อ 2) ซึ่งเขียนไม่ได้โดยไม่มี `unsafe impl` ขณะที่ workspace ตั้ง `unsafe_code = "forbid"` และรายการ crate ยกเว้นใน ADR 0011 ไม่มีที่สำหรับมัน

## Decision

### ข้อมูลภายนอก

1. **ข้อมูลที่ `cargo test` ต้องอ่าน → vendor แบบไม่แก้ไข** ใน repo: html5lib-tests (`tokenizer/`, `tree-construction/`, `encoding/`), ไฟล์ของ WPT (`urltestdata.json`, `toascii.json`, `IdnaTestV2.json`), index ของ Encoding Standard, `encodings.json`, `entities.json` · ทุกโฟลเดอร์มีไฟล์ license ของต้นทาง, `SOURCE.md` (URL, commit/เวอร์ชัน, วันที่ดึง, สิ่งที่ไม่ได้เอามา) และ hash ของทุกไฟล์ที่ตรวจใน `cargo xtask ci`
2. **ข้อมูลที่ใช้สร้างตารางอย่างเดียวและมีขนาดใหญ่ → ไม่ commit, ล็อกด้วย hash:** ไฟล์ Unicode (`UnicodeData.txt`, `IdnaMappingTable.txt`, `DerivedBidiClass.txt`, `NormalizationTest.txt` ฯลฯ) ระบุ URL + เวอร์ชัน + SHA-256 + license ใน `xtask/data-sources.lock`; `cargo xtask fetch-data` ดึงลง `target/data-cache/` และตรวจ hash · ตารางที่สร้างถูก commit พร้อม hash ของต้นทางใน header
3. ชุดทดสอบที่ใหญ่เกินจะ vendor และไม่จำเป็นทุกครั้ง (`NormalizationTest.txt` ทั้งไฟล์) รันผ่านคำสั่ง `xtask` แยกเมื่อสร้างตารางใหม่และก่อนปิด milestone; ใน repo มีตัวอย่างที่สุ่มแบบ deterministic สำหรับ `cargo test`
4. Generator อยู่ใน `xtask` (`cargo xtask gen <name> [--check]`), ผลเป็น deterministic, **ไม่มี `build.rs`** · `gen --check` อยู่ใน `cargo xtask ci`: ต้นทางที่ vendor ตรวจเต็มเสมอ; ต้นทางที่ lock ตรวจเต็มเมื่อมี cache ไม่งั้นตรวจ hash ใน header เทียบ lock file
5. `fetch-data` เป็นคำสั่งเดียวใน repo ที่ออกเครือข่าย, ไม่ถูกเรียกจาก `ci`, ดึงเฉพาะ URL `https` ใน lock file, และปฏิเสธไฟล์ที่ hash ไม่ตรง
6. Fixture ที่ทีมเขียนเอง (ชุด static-10) อยู่ใต้ license ของ repo; ข้อความจากแหล่งอื่นต้องเป็นสาธารณสมบัติหรือไม่มีลิขสิทธิ์ตามกฎหมาย และบันทึกที่มารายไฟล์ — ไม่ commit สำเนาหน้าเว็บจริง
7. `.gitattributes` ต้องกันไม่ให้ git แปลงตัวจบบรรทัดของข้อมูลทดสอบ (`-text` สำหรับโฟลเดอร์ข้อมูล)

### Crate สำหรับ test และการวัด

8. `crates/resincore-testutil`: เครื่องมือร่วมของ test (JSON reader, parser ของรูปแบบ html5lib, กลไกรายการยกเว้น, ตัวสร้าง corpus, counting allocator) · ใช้ได้เฉพาะเป็น `dev-dependency` และเป็น dependency ของ `crates/resincore-bench`/`xtask` · **ห้ามอยู่ใน dependency ปกติของ `resincore-shell`** — ตรวจด้วยเครื่องใน `cargo xtask ci`
9. `resincore-testutil` ได้รับยกเว้น `unsafe_code = "forbid"` สำหรับ **module เดียว** (`alloc`: `unsafe impl GlobalAlloc` ที่ส่งต่อไป `std::alloc::System` และนับด้วย atomic) ภายใต้เงื่อนไขของ ADR 0011 ข้อ C.3 (`// SAFETY:` ทุก block, review แยก) — รายการใน ADR 0011 ข้อ C.2 ถูกแก้ตามนี้
10. `crates/resincore-bench`: binary สำหรับวัดเท่านั้น, ไม่อยู่ใน `default-members`, ไม่ถูกแจก
11. Crate engine ยังห้ามมี `serde`/`serde_json` แม้เป็น dev-dependency ([ADR 0005](0005-serde-json-scope.md)) — test ใช้ `resincore_testutil::json`

## Consequences

- (+) `cargo test` และ `cargo xtask ci` ทำงาน offline และทำซ้ำได้; ชุดทดสอบไม่เปลี่ยนใต้เท้าโดยไม่มี PR
- (+) ทุกตารางที่ฝังใน binary ตรวจย้อนถึงไฟล์ต้นทางได้ด้วย hash
- (+) `unsafe` ของเราเองในเฟส 1 มีจุดเดียว อยู่นอก binary ที่แจก
- (−) repo โตขึ้นประมาณ 4–6 MiB (ส่วนใหญ่เป็น html5lib-tests) และโตอีกเมื่อเฟสถัดไปเพิ่มชุดทดสอบ (css-parsing-tests, LineBreakTest, test262 — อย่างหลังใหญ่เกินจะ vendor และจะใช้แนวข้อ 2)
- (−) การอัปเดตชุดทดสอบเป็นงานมือ (PR ที่เปลี่ยน commit ต้นทาง + รายการยกเว้น)
- (−) นักพัฒนาที่จะสร้างตาราง Unicode ใหม่ต้องรัน `fetch-data` หนึ่งครั้ง (ต้องมีเครือข่าย)

## Alternatives

- **git submodule สำหรับชุดทดสอบ** — ต้องมีเครือข่ายตอน checkout, เอาเฉพาะบางโฟลเดอร์ไม่ได้, และผูก repo กับความพร้อมของ repo ต้นทาง
- **ดาวน์โหลดตอน `cargo test`/`build.rs`** — ขัดกับ ADR 0011 ข้อ D และ gate ที่ต้อง offline
- **commit ไฟล์ Unicode ทั้งหมด** — เพิ่มอีก ~8 MiB โดย test ปกติไม่ได้อ่าน
- **นับ allocation โดยไม่มี `GlobalAlloc`** (ให้แต่ละโครงสร้างรายงาน `heap_bytes()` เอง) — ยืนยัน "0 allocation" ไม่ได้ และมองไม่เห็น allocation ชั่วคราว ซึ่งเป็นสิ่งที่ gate ต้องจับ
- **ใช้ crate ภายนอกสำหรับนับ allocation** — เพิ่ม dependency เพื่อโค้ด ~60 บรรทัด
