# 0022 — ข้อมูลทดสอบของเฟส 3

- **Status:** Proposed (แต่ละชุดยืนยัน license เมื่อ WP vendor จริง)
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team
- **สืบจาก:** [ADR 0015](0015-external-data-and-test-crates.md), [ADR 0019](0019-phase-2-test-data.md), [design/phase-3.md §19](../design/phase-3.md#19-ข้อมูลทดสอบ)

## Context

เฟส 3 วัด layout รอบสองด้วย WPT, รูปภาพด้วยไฟล์ตัวอย่างของแต่ละ format, และ cookie/site ด้วย Public Suffix List

## Decision

| ชุด | ที่อยู่ | WP | License ที่คาด (ต้องอ่านไฟล์จริง) |
|---|---|---|---|
| WPT `css/css-position`, `css/css-overflow` ที่เลือก | `crates/resincore-layout/tests/data/wpt-position` | L1 | BSD-3-Clause |
| WPT `css/css-flexbox` reftest ที่ไม่ใช้ JS | `crates/resincore-layout/tests/data/wpt-flexbox` | L2 | BSD-3-Clause |
| WPT `css/css-tables` ที่เลือก | `crates/resincore-layout/tests/data/wpt-tables` | L3 | BSD-3-Clause |
| ฟอนต์ Ahem ของ WPT | `crates/resincore-text/data/test-fonts` | FT | ตรวจไฟล์ใน WPT `fonts/` |
| PngSuite + ตัวอย่าง JPEG/WebP/GIF ขนาดเล็ก | `crates/resincore-image/tests/data/images` | IM | ตรวจราย ชุด หรือสร้างเองด้วย xtask |
| `public_suffix_list.dat` | `xtask/data-sources.lock` → `gen psl` | NE | MPL-2.0 (ข้อมูล) |

1. ไดเรกทอรี vendor ทั้งห้าถูกสร้างใน P0 พร้อม `MANIFEST.sha256` ว่าง และอยู่ใน `xtask/src/vendor.rs` แล้ว — WP เติมไฟล์, `LICENSE`, `SOURCE.md` (commit ของต้นทาง, เกณฑ์การเลือก) แล้วรัน `cargo xtask vendor-check --write`
2. Vendor เฉพาะไฟล์ที่ runner ใช้ (test + ref + resource ที่อ้างถึง) · ถ้าชุดใดเกิน ~4 MiB ให้เลือก subset และเขียนเกณฑ์ใน `SOURCE.md`
3. ผล WPT ที่ไม่ผ่านอยู่ในรายการ skip ที่มีเหตุผลต่อไฟล์ (กติกาเดียวกับเฟส 1–2) · ตัวหารของเกณฑ์ % คือไฟล์ที่ vendor หักไฟล์ที่ต้องใช้ฟีเจอร์ที่อยู่นอกเฟส 3 (writing-mode, JS) ซึ่งต้องระบุใน `SOURCE.md`
4. ข้อมูล MPL-2.0 ของ PSL ถูกฝังใน binary เป็นตาราง → แสดงใน `resincore --licenses` และ `LICENSE.md`

## Consequences

- (+) ทุก gate รัน offline และตรวจที่มาได้
- (−) WPT บางไฟล์อ้าง resource ร่วม (`/fonts`, `/css/support`) ต้อง vendor ตามไปด้วย
