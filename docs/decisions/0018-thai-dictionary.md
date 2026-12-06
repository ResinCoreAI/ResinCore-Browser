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

## Verified

ตรวจเมื่อ 2026-12-07 โดยผู้ทำ work package S (phase 2) — ข้อ 1 ของ Decision ผ่านการตรวจ จึงใช้รายการคำของ ICU เป็นค่าเริ่มต้น และไม่ต้องใช้รายการคำเล็กชั่วคราวของข้อ 2 แล้ว

**ไฟล์ที่ใช้**

- `thaidict.txt` ของ ICU tag `release-79.1`:
  `https://raw.githubusercontent.com/unicode-org/icu/release-79.1/icu4c/source/data/brkitr/dictionaries/thaidict.txt`
- SHA-256 `3166abde40c0f44ab91c28f5ce96d7d1472cb7882e1c0bda0a72f8f69dba4274` (493,054 byte, มี BOM, 26,390 บรรทัด, คำไม่ซ้ำ 26,383 คำ) — pin ใน `xtask/data-sources.lock` แบบ trust-on-first-use ผ่าน HTTPS (ICU ไม่ได้ประกาศ hash ไว้ให้เทียบ)
- header ของไฟล์ (คัดตรงตัว รวมช่องว่างและ tab นำหน้า):

  ```text
    # Copyright (C) 2016 and later: Unicode, Inc. and others.
  # License & terms of use: http://www.unicode.org/copyright.html
  #  	Copyright (c) 2006-2015 International Business Machines Corporation,
    #  	Apple Inc., and others. All Rights Reserved.
  ```

**License**

- `LICENSE` ของ ICU ที่ tag เดียวกัน SHA-256 `e09827667e0bb3c808b2a463548ba814a5e6249b67353234d70c8dfc2bcc417d`: ส่วนแรกคือ Unicode License v3 (SPDX `Unicode-3.0`) ตามด้วยส่วน ICU 1.8.1–57.1 (ลิขสิทธิ์ IBM ตรงกับบรรทัด IBM 2006–2015 ใน header) — ทั้งสองเป็น license แบบ permissive ที่เข้ากับ AGPL-3.0 และแจกจ่ายใน binary ได้ โดยต้องแนบข้อความ copyright และ license
- ส่วน third-party ใน `LICENSE` ของ ICU มีเฉพาะ cjdict, laodict, burmesedict, tz, double-conversion, nlohmann, aclocal, config.guess, install-sh และ sorttable — **ไม่มีส่วนเฉพาะของ thaidict** จึงอยู่ใต้ license ของ ICU เอง
- ข้อความ license ทั้งสองส่วน (88 บรรทัดแรกของ `LICENSE`) เก็บที่ `crates/patina-text/data/thai-words/LICENSE-ICU` — **ต้องแจกพร้อม binary** ในหน้า notices เพราะ trie ที่สร้างจากรายการคำฝังอยู่ใน binary

**ผลที่ได้**

- รายการเสริมที่ทีมเขียนเอง `crates/patina-text/data/thai-words/supplement.txt` (76 คำที่ ICU ไม่มี, license ของ repo) รวมกับ ICU ได้ 26,459 คำ
- trie (`cargo xtask gen thaidict` → `crates/patina-text/src/segment/dict_table.rs`) ขนาด 290,684 byte (~284 KiB) จาก gate 600 KiB · ไม่ใช้ heap
- F1 บนชุดทอง 3,117 คำ: **0.9479** (ICU + รายการเสริม) และ **0.9445** (ICU อย่างเดียว) — ผ่าน gate 0.93 ทั้งสองแบบ · รายการเสริมมีบางคำที่อยู่ในชุดทองด้วย ตัวเลขของ ICU อย่างเดียวจึงเป็นตัวเลขที่ไม่เอนเอียง · ชุดทองตัดคำโดยผู้ตัดคนเดียว ควรให้ผู้อ่านไทยอีกคนตรวจ
