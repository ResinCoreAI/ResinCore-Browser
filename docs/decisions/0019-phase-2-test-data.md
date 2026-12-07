# 0019 — ข้อมูลทดสอบของเฟส 2 และ reftest

- **Status:** Proposed (ขนาด test262 ที่ vendor — [design/phase-2.md §17](../design/phase-2.md#17-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน))
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team
- **สืบจาก:** [ADR 0015](0015-external-data-and-test-crates.md)

## Context

เฟส 2 เพิ่มชุดทดสอบภายนอก (css-parsing-tests, test262, ไฟล์ทดสอบของ Unicode) และ reftest ที่ต้องมีภาพอ้างอิง ซึ่งความถูกต้องของภาพตัดสินได้ด้วยคนเท่านั้น

## Decision

1. **css-parsing-tests และ test262:** vendor ตาม ADR 0015 (LICENSE, SOURCE.md ที่ระบุ commit, MANIFEST.sha256) — ผู้ทำ WP ต้อง **อ่านไฟล์ LICENSE จริง** และคัดลอกลงใน SOURCE.md ก่อน commit · test262 vendor เฉพาะไฟล์ที่ runner แบบ parse-only ใช้ และบันทึกขนาดรวม; ถ้าเกิน ~8 MiB ให้เลือก subset และเขียนเกณฑ์ไว้ใน SOURCE.md
2. **`LineBreakTest.txt`, `GraphemeBreakTest.txt`:** fetch ผ่าน `fetch-data` ที่ Unicode 18.0.0 เหมือนข้อมูลของเฟส 1; test ที่ gate อ่านจาก cache ถ้ามี และ vendor สำเนาเล็กที่จำเป็นสำหรับ `cargo xtask ci` แบบ offline (ไฟล์ทดสอบของ Unicode อยู่ใต้ Unicode License)
3. **Reftest:** `name.html` + `name-ref.html` เป็นรูปแบบหลัก (ไม่ต้องตรวจภาพ) · กรณีที่ต้องใช้ภาพ (`name.png`) สร้างด้วย `RESINCORE_BLESS=1` และต้องมีคนตรวจก่อนนับเป็นผ่าน: บันทึกใน `tests/reftest/REVIEWED.md`; ภาพที่ยังไม่ตรวจอยู่ใน `pending/`
4. ภาพ PNG ของเราเขียนด้วย encoder แบบ stored (ไม่บีบอัด) ใน `resincore-gfx` และ commit ตรงตาม byte (`*.png binary` มีอยู่แล้วใน `.gitattributes`)

## Consequences

- (+) ทุก gate รัน offline; ความถูกต้องของภาพมีผู้รับผิดชอบที่ตรวจสอบย้อนได้
- (−) PNG แบบไม่บีบอัดใหญ่กว่า — จำกัดขนาด viewport ของ reftest (ค่าเริ่มต้น 400×300) และใช้ `-ref.html` ให้มากที่สุด
