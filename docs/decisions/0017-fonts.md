# 0017 — ฟอนต์ที่ฝังใน binary และฟอนต์อ้างอิงของ reftest

- **Status:** Proposed (license และขนาด **ต้องตรวจ** ก่อนเปลี่ยนเป็น Accepted — [design/phase-2.md §17](../design/phase-2.md#17-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน))
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team

## Context

Shell ต้องวาด UI ได้ก่อนรู้จักฟอนต์ระบบ (cold start < 300 ms) และต้องมีฟอนต์ไทยเป็นทางสุดท้ายเพื่อไม่ให้มีกรณี "สี่เหลี่ยม" ([ARCHITECTURE §10.2](../ARCHITECTURE.md#102-font-shaping-mark-positioning)) · reftest ที่ gate CI ต้องใช้ฟอนต์ที่แจกต่อได้และให้ผลเหมือนกันทุก OS · ROADMAP M2.2 อ้าง "ฟอนต์ไทยของ Windows" ซึ่งแจกต่อไม่ได้

## Decision

1. **ฟอนต์ฝัง (ค่าเริ่มต้น):** Noto Sans Thai + Noto Sans (ละติน) รูปแบบ TTF (`glyf`) — SIL Open Font License 1.1 ตามที่โปรเจกต์ Noto ประกาศ · **ต้องตรวจ:** ไฟล์ license ที่มากับ release ที่เลือก, version, SHA-256, และขนาด; subset ฝั่งละตินถ้าจำเป็นเพื่อให้ binary < 9 MB (subset ทำด้วย `xtask` ของเราเอง — OFL อนุญาตการแก้ไขโดยต้องเปลี่ยนชื่อถ้าใช้ Reserved Font Name: ตรวจข้อนี้ด้วย)
2. ไฟล์ฟอนต์ที่ฝังถูก commit ใน `crates/patina-text/data/fonts/` พร้อม `LICENSE`, `SOURCE.md`, `MANIFEST.sha256` ตาม [ADR 0015](0015-external-data-and-test-crates.md)
3. **ฟอนต์อ้างอิงของ reftest ที่ gate CI:** ฟอนต์ฝัง + ฟอนต์ไทยเปิดอีก 1–2 ตัวที่ license อนุญาตให้แจกจ่าย (เลือกและตรวจใน WP-T)
4. **ฟอนต์ไทยของ Windows** (Leelawadee UI, Tahoma): test มือบน Windows เท่านั้น ไม่ commit ไฟล์ฟอนต์ ไม่ gate CI

## Consequences

- (+) UI ไม่พึ่งฟอนต์ระบบ; reftest deterministic ทุก OS
- (−) binary ใหญ่ขึ้นตามขนาดฟอนต์ — วัดและ gate (`binary.size` < 9 MB)

## Alternatives

- **ใช้ฟอนต์ระบบอย่างเดียว** — cold start ต้องรอ enumerate และ Linux บางเครื่องไม่มีฟอนต์ไทย
- **ฟอนต์ไทยอื่นที่เล็กกว่า** — พิจารณาได้ถ้าขนาด Noto เกิน budget
