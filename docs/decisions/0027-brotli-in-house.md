# 0027 — brotli: เขียน decoder เอง (`resincore-brotli`) สำหรับ WOFF2 และ `Content-Encoding: br`

- **Status:** Accepted (เจ้าของโปรเจกต์ต้องการ browser ที่เป็น Rust ล้วนของเราเอง: ไม่ใช้ crate สำหรับ brotli)
- **Date:** 2026-12-08
- **Deciders:** ResinCore core team, เจ้าของโปรเจกต์
- **เกี่ยวข้อง:** ตัดสินส่วน brotli ของ [ADR 0009](0009-compression-codecs.md) (ซึ่งเหลือแค่ zstd) · แบบเดียวกับ [ADR 0013](0013-inflate-in-house.md) · ข้อมูล vendor ตาม [ADR 0015](0015-external-data-and-test-crates.md)

## Context

ฟอนต์เว็บของหน้าทดสอบทั้งสองหน้า (resincore.ai ผ่าน Google Fonts, rscraft ผ่าน `next/font`) เป็น WOFF2 ซึ่งบีบอัดตารางฟอนต์ด้วย brotli เป็นความต่างที่เห็นชัดที่สุดที่เหลือใน [design/modern-css.md §2](../design/modern-css.md) (หัวเรื่อง Lexend Zetta) server จำนวนมากยังส่ง `Content-Encoding: br` ให้ browser ที่ประกาศรับ

ADR 0009 เสนอ `brotli-decompressor` (crate) และยังเป็น Proposed เจ้าของโปรเจกต์ตัดสินว่าต้องการ browser ที่เป็น Rust ล้วนของเราเอง จึงเขียน decoder เอง

ข้อเท็จจริงของ brotli: spec (RFC 7932) นิ่งตั้งแต่ปี 2016, decode อย่างเดียวไม่ต้องใช้ `unsafe`, ต้องมี built-in dictionary 122,784 byte และตาราง transform 121 แบบ ซึ่งเป็นข้อมูลจาก spec ไม่ใช่โค้ด

## Decision

1. crate ใหม่ `crates/resincore-brotli`: decoder RFC 7932 แบบ one-shot (`decompress(input, max_output)`, `decompress_into`) · ไม่มี dependency · ไม่มี `unsafe` · ไม่มี compressor
   - output `Vec` เป็น sliding window เอง (ไม่มี ring buffer แยก) · เพดาน `max_output` ตรวจก่อนเขียนทุก byte จึงไม่เกินแม้แต่ byte เดียว
   - Huffman table สองระดับ (root ≤ 8 bit) ใน arena ต่อ meta-block · ทุก loop มีขอบเขตจากค่าใน spec
   - byte หลังจบ stream ไม่ถูกอ่าน (คืนจำนวน byte ที่ใช้) เหมือน gzip member แรกใน ADR 0013
2. **ข้อมูลจาก spec เป็น vendored data:** `crates/resincore-brotli/data/dictionary.bin` (RFC 7932 Appendix A, จาก google/brotli v1.1.0 พร้อม LICENSE MIT, `SOURCE.md`, `MANIFEST.sha256`) โหลดด้วย `include_bytes!` · ตาราง transform และ context lookup อยู่ใน `src/tables.rs` (สร้างจาก source เดียวกัน ระบุ commit ในหัวไฟล์) · test vector ของ brotli v1.1.0 (`tests/data/`) vendored แบบเดียวกัน ตรวจโดย `cargo xtask vendor-check`
3. ผู้ใช้สองราย ซึ่งแต่ละรายวาง policy เอง (decoder ไม่รู้เรื่อง policy):
   - `resincore-net::content`: `Content-Encoding: br` · เพดานเดียวกับ gzip (`max_body_bytes` และอัตราขยายหลัง `decompression_ratio_floor`) รวมเป็นค่า `max_output` เดียว เพราะรู้ขนาด input ทั้งหมดแล้ว · `Accept-Encoding: gzip, deflate, br`
   - `resincore-text::font::woff`: WOFF2 (และ WOFF1 ผ่าน `resincore-inflate`) → sfnt ภายใต้ `FontLimits::max_file_bytes`
4. ความถูกต้อง: test vector ทั้งหมดของ brotli v1.1.0, test เพดาน/ตัดท้าย/ข้อมูลเสีย, fuzz target `brotli` (ไม่ panic, ไม่เกินเพดาน, เพดานพอดีขนาดผลลัพธ์ผ่านและน้อยกว่า 1 byte ได้ `OutputLimit`, ต่อท้าย buffer เดิมได้ผลเดียวกัน) และ `woff2` (ไฟล์ดิบ หรือ WOFF2 ที่สร้างจาก byte ด้วย brotli แบบ stored meta-block) ใน CI matrix · ระหว่างพัฒนาเทียบแบบ differential กับ decoder อ้างอิงภาษา C (python `brotli` 1.1.0) บน stream ที่สร้างทุก quality 0–11 / window 10–24 และ stream กลายพันธุ์ — ตัว C เป็นเครื่องมือของนักพัฒนาเท่านั้น ไม่เข้า repo
5. **zstd ไม่อยู่ใน ADR นี้** — ยังอยู่ใต้ ADR 0009

## Consequences

- (+) WOFF2 และ `br` ใช้ได้โดยไม่เพิ่ม dependency ในเส้นทางที่รับ input ไม่น่าเชื่อถือ และไม่มี `unsafe`
- (+) แทนด้วย crate ภายหลังได้โดยผู้เรียกไม่เปลี่ยน: interface คือ `decompress(input, max_output) -> Result<Vec<u8>, BrotliError>`
- (−) binary ใหญ่ขึ้น: dictionary 120 KiB บวกโค้ด decoder · วัดรวมกับ WOFF2/`@font-face` ใน PR เดียวกัน: release `resincore` (Windows x64) 7,778,304 → 8,024,576 byte (+246,272)
- (−) decode แบบ one-shot: body ที่เป็น `br` ต้องรับครบก่อน decode (เหมือน gzip ใน `content` ตอนนี้) · streaming decode ทำเพิ่มได้เมื่อ HTTP/2 (M5.2) ต้องการ
- (−) ยังไม่ได้ปรับความเร็ว (ไม่มี SIMD/unsafe) — ไม่ใช่คอขวด: ฟอนต์ WOFF2 ทั่วไป 20–100 KiB

## Alternatives

- **`brotli-decompressor` (ข้อเสนอเดิมของ ADR 0009)** — เร็วกว่าและผ่านการใช้งานมาก แต่ขัดกับคำตัดสินของเจ้าของโปรเจกต์ และระหว่างทดสอบพบว่ายอมรับ stream ที่ความยาวเกิน meta-block ซึ่ง decoder อ้างอิงปฏิเสธ
- **ไม่รองรับ WOFF2** — หน้าจริงแทบทั้งหมดส่ง WOFF2 เป็นอันดับแรก ฟอนต์เว็บจะไม่ทำงานเลย
- **ผูก brotli แบบ C** — ขัดกับ memory safety และเพิ่ม toolchain (ปฏิเสธไว้แล้วใน ADR 0009)
