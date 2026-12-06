# 0018 — ที่มาของ dictionary ตัดคำไทยและชุดทดสอบ

- **Status:** Proposed (ที่มาของรายการคำ **ต้องตรวจ** license — [design/phase-2.md §17](../design/phase-2.md#17-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน))
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team

## Context

Segmenter ไทย ([ARCHITECTURE §10.1](../ARCHITECTURE.md#101-ตัดคำและ-line-breaking)) ต้องมีรายการคำ ~40–60k คำ ฝังเป็น trie static ≤ 600 KiB · รายการคำต้องมี license ที่เข้ากับ AGPL-3.0 และแจกจ่ายใน binary ได้ · การวัด F1 ต้องมีชุดทองที่ตัดคำแล้ว — corpus ไทยที่รู้จักกันหลายชุดมีเงื่อนไขห้ามใช้เชิงพาณิชย์

## Decision

1. **รายการคำ (ค่าเริ่มต้น):** รายการคำไทยของ ICU (Unicode License) — **ต้องตรวจ** header/license ของไฟล์ที่ใช้จริงก่อนเพิ่มลง `xtask/data-sources.lock` · ทางเลือกถัดไป: รายการคำ CC0 ของชุมชน NLP ไทย (ตรวจ license เช่นกัน)
2. ระหว่างที่ยังไม่ได้ตรวจ ใช้รายการคำเล็กที่ทีมเขียนเอง (commit ใน repo) เพื่อให้ trie generator, gate ขนาด/heap/ความเร็ว และ test โครงสร้างทำงานได้ — F1 gate วัดจริงเมื่อได้รายการคำที่ตรวจแล้ว
3. รายการคำถูก fetch ผ่าน `cargo xtask fetch-data` (pin SHA-256) และแปลงเป็น trie ด้วย `cargo xtask gen thaidict`; ไฟล์ trie ที่สร้างถูก commit พร้อม hash ของต้นทาง
4. **ชุดทอง:** ทีมเขียนและตัดคำเองทั้งหมด (`crates/patina-text/tests/data/thai-gold/`) — ไม่ใช้ corpus ที่มีเงื่อนไข non-commercial

## Consequences

- (+) ไม่มีความเสี่ยงด้าน license ใน binary; วัดผลได้โดยไม่พึ่ง corpus ที่จำกัดการใช้
- (−) ชุดทองที่เขียนเองเล็กกว่า corpus สาธารณะ — F1 มีความแปรปรวนมากกว่า

## Alternatives

- **ใช้ corpus สาธารณะเป็นชุดทอง** — เสี่ยงเงื่อนไข non-commercial
- **ไม่ใช้ dictionary (TCC อย่างเดียว)** — ตัดบรรทัดได้แต่ไม่ตรงขอบคำ ไม่ผ่านเป้า F1
