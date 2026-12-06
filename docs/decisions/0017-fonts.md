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

## Verified

Checked by WP-T on 2026-12-07 against the files actually downloaded (not against project pages). Files and license texts: `crates/patina-text/data/fonts/` (`SOURCE.md`, `LICENSE`, `MANIFEST.sha256`).

| Font | Role | Version (`name` ID 5 / `head.fontRevision`) | Bytes | SHA-256 | Source |
|---|---|---|---|---|---|
| Noto Sans Thai Regular, unhinted TTF | embedded (Thai, last fallback) | Version 2.002 / 2.002 | 20,960 | `d4303fe9c63ebb72759ca8b6d2040c8ae81689f7d08d7b91c656154382b49313` | GitHub release `notofonts/thai` tag `NotoSansThai-v2.002` (zip SHA-256 `af889cc6…a22da485`) |
| Noto Sans Regular, unhinted TTF | embedded (Latin UI face) | Version 2.015 / 2.015 | 431,364 | `f3961a9cde016d41a4879aecda1474d3a36d6bf54fa0e4643de029cc2248b0e8` | GitHub release `notofonts/latin-greek-cyrillic` tag `NotoSans-v2.015` (zip SHA-256 `0c34df07…89b958f5`) |
| Sarabun Regular, TTF | second Thai reference font, tests only (not embedded) | Version 1.000; ttfautohint (v1.6) / 1.000 | 90,220 | `226d4f368fbc0457990ddef2692679badfd2c1a4e89e5ac4d43c10ba7743b2f1` | `google/fonts` commit `0e4aaa3b703482fef38ee7385c92084070befd99`, `ofl/sarabun/` (upstream `cadsondemak/Sarabun` has no tagged release) |

- **License:** all three ship an `OFL.txt` that is the unmodified SIL Open Font License 1.1 text (26 February 2007) under a one-line copyright notice: "Copyright 2022 The Noto Project Authors (…/notofonts/thai)", "Copyright 2022 The Noto Project Authors (…/notofonts/latin-greek-cyrillic)", "Copyright 2018 The Sarabun Project Authors (…/cadsondemak/Sarabun)". The license body of the three files is identical except that Sarabun's links the FAQ over `http`. `name` ID 13/14 of each font state the same license.
- **Reserved Font Name:** none. OFL §3 applies only to names declared "with Reserved Font Name …" after the copyright notice, and none of the three notices declares one. A subset that we build later may therefore keep the family name, but OFL §2/§4 still require the license text and copyright notice to travel with it (they are in `data/fonts/`), and the font may not be sold by itself.
- **Size:** embedded faces 452,324 bytes (Noto Sans 431,364 is 95% of it); all committed fonts 542,544 bytes. Noto Sans is the full Latin-Greek-Cyrillic build (3,884 glyphs). No subsetter yet: if `binary.size` gets close to 9 MB, subsetting Noto Sans to Latin is the first lever.
- **Coverage:** the unhinted Noto Sans Thai build has 140 glyphs and covers Thai only (plus space, hyphen, ZWSP/ZWNJ/ZWJ, U+25CC); Latin comes from Noto Sans.
- **Layout data in the fonts** (shapes what the shaper has to support): Noto Sans Thai uses GSUB `ccmp` (types 1, 2, 5, 6), `liga` (type 4) and GPOS `mark` (4), `mkmk` (6), `kern` (2), `dist` (8) with mark filtering sets; Noto Sans uses `kern` (2, 8), `mark` (4, 5), `mkmk` (6); Sarabun uses `ccmp` (2, 4, 6), `locl`, `liga`, `kern` (2), `mark` (4), `mkmk` (6) with mark attachment classes. None has the Thai PUA alternates (U+F700–F71A), so the PUA fallback is tested with a font built in the test.
- **Not chosen as second reference:** Noto Serif Thai (same foundry and same GSUB/GPOS design as the embedded face, so it adds little coverage). Windows Thai fonts (Tahoma, Leelawadee UI) stay a manual test; on the development machine checked, neither has the PUA alternates either.

## Consequences

- (+) UI ไม่พึ่งฟอนต์ระบบ; reftest deterministic ทุก OS
- (−) binary ใหญ่ขึ้นตามขนาดฟอนต์ — วัดและ gate (`binary.size` < 9 MB)

## Alternatives

- **ใช้ฟอนต์ระบบอย่างเดียว** — cold start ต้องรอ enumerate และ Linux บางเครื่องไม่มีฟอนต์ไทย
- **ฟอนต์ไทยอื่นที่เล็กกว่า** — พิจารณาได้ถ้าขนาด Noto เกิน budget
