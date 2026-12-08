# 0023 — ข้อมูลทดสอบของเฟส 4

- **Status:** Proposed (ส่วน test262 ของ WP-VM1 vendor แล้ว; ชุดอื่นยืนยัน license เมื่อ WP vendor จริง)
- **Date:** 2026-12-08
- **Deciders:** ResinCore core team
- **สืบจาก:** [ADR 0015](0015-external-data-and-test-crates.md), [ADR 0019](0019-phase-2-test-data.md), [ADR 0022](0022-phase-3-test-data.md), [design/phase-4.md §13, §17](../design/phase-4.md#17-ข้อมูลทดสอบ)

## Context

เฟส 4 วัด engine ด้วย test262 แบบรันจริง (ไม่ใช่ parse อย่างเดียว) ซึ่งต้องใช้ `harness/*.js` และ `test/built-ins/**` ของ builtin ที่ทำแล้ว · ชุด built-ins ทั้งหมดของ ES2020 ใหญ่เกินกว่าจะ vendor ทั้งหมด (เฉพาะ builtin ของ WP-VM1 ก็ ~7.4 MiB)

## Decision

| ชุด | ที่อยู่ | WP | License |
|---|---|---|---|
| test262 `harness/*.js` ที่ test ใช้ + subset ของ `test/built-ins/**` และ `test/annexB/built-ins/**` | `crates/resincore-script/tests/data/test262/` (ไดเรกทอรีเดิมของเฟส 2, commit ต้นทางเดียวกัน `b0f0d09`) | VM1 แล้วเพิ่มทีละ WP builtin | BSD (อ่านไฟล์ `LICENSE` จริงแล้ว: ข้อความ BSD 3 ข้อของ Ecma International, ไบต์ตรงกับ `LICENSE` ของต้นทางที่ commit นี้) |
| WPT `dom/`, `html/syntax/` | ตาม design §13.2 | WPT-1 | BSD-3-Clause (ต้องอ่านไฟล์จริงตอน vendor) |

1. ไฟล์ถูกคัดลอกไบต์ต่อไบต์จาก `git archive` ของ commit ต้นทาง (ไม่ผ่านการแปลง CRLF ของ checkout บน Windows) · `MANIFEST.sha256` เขียนด้วย `cargo xtask vendor-check --write`
2. การเพิ่มแต่ละครั้ง ≤ ~4 MiB (กติกาเดียวกับ ADR 0022) · เกณฑ์เลือก subset อยู่ใน `SOURCE.md` และต้อง deterministic (ทำซ้ำได้จาก checkout ของต้นทาง)
3. ชุดที่ vendor เป็น gate แบบ ratchet ใน CI (`tests/test262-run-expectations.txt`: ล้มใหม่ = fail, ผ่านแล้วแต่ยังอยู่ในรายการ = fail) · ตัวเลขที่รายงานต่อเฟส (เกณฑ์ M4.1) มาจากชุดเต็มที่รันจาก checkout ของต้นทาง (`full_checkout`, ไม่อยู่ใน CI)
4. Test ที่มี `features` ใหม่กว่า ES2020 ไม่ถูก vendor และไม่นับในตัวหาร (รายการเดียวกับ runner ของเฟส 2: `tests/common/post_es2020.rs`)

## Consequences

- (+) Gate ของ engine รัน offline บนทั้ง 3 OS และตรวจที่มาได้
- (+) Subset ของ built-ins ครอบคลุมทุกไดเรกทอรีย่อย (เลือกทุกไฟล์ที่ 3 ต่อไดเรกทอรีในชุดใหญ่) จึงจับการถดถอยได้ทุก method
- (−) Repo โตขึ้น ~3.5 MiB ต่อ WP builtin · เมื่อรวมเกิน ~20 MiB ต้องทบทวน (เช่นย้ายไป data crate ตาม ADR 0015)
