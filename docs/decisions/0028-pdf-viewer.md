# 0028 — PDF viewer: parse และวาดใน renderer ด้วยโค้ด Rust ของเราเอง

- **Status:** Proposed
- **Date:** 2026-12-08
- **Deciders:** ResinCore core team
- **เกี่ยวข้อง:** [design/pdf-viewer.md](../design/pdf-viewer.md) · sandbox ของ renderer ใน [phase-3 design §3](../design/phase-3.md) · แนวเดียวกับ [ADR 0013](0013-inflate-in-house.md) และ [ADR 0027](0027-brotli-in-house.md) (เขียนเอง ไม่ใช้ crate)

## Context

ลิงก์ไปไฟล์ PDF ตอนนี้กลายเป็นการดาวน์โหลด (`renderable()` ใน `browser.rs` รับแค่ HTML/XHTML/`text/*`) ผู้ใช้ต้องเปิดไฟล์ด้วยโปรแกรมอื่น browser อื่นทุกตัวแสดง PDF ในแท็บ

PDF เป็นรูปแบบที่ซับซ้อนและเป็นช่องโหว่ที่พบบ่อยของ viewer (parser หลายชั้น: xref, object stream, filter, font program, image codec) ไฟล์มาจากเว็บจึงไม่น่าเชื่อถือเท่ากับ HTML · เจ้าของโปรเจกต์ต้องการ browser ที่เป็น Rust ล้วนของเราเอง (ADR 0027)

ทางเลือกที่มีจริง: (ก) ใช้ crate (`pdf`, `lopdf` สำหรับ parse; `pdfium`/`mupdf` ผูกภาษา C สำหรับวาด) (ข) PDF.js (ต้องมี JS engine ที่ครบและเร็วพอ — ยังไม่มี) (ค) เขียนเอง

## Decision

1. **เขียนเอง:** crate ใหม่ `crates/resincore-pdf` (ไม่มี dependency ภายนอก) ทำ lexer, object, xref (table, stream, object stream, `/Prev`, สร้าง xref ใหม่เมื่อเสีย), filter (Flate ผ่าน `resincore-inflate`, ASCIIHex, ASCII85, LZW, RunLength, predictor), page tree, content stream interpreter, font (TrueType glyf, CFF Type 2 charstring, encoding และ CMap `Identity`) และ image (DCT ผ่าน `resincore-image`)
2. **ทำใน renderer เท่านั้น:** browser แค่ยอมให้ `application/pdf` เป็นเอกสาร body ไปถึง renderer ทาง IPC เดิม (เพดาน `MAX_DOCUMENT_BYTES` 32 MiB) แล้วถูก parse และวาดใน sandbox · ถ้า parser มีบั๊ก ความเสียหายอยู่ใน renderer ที่ไม่มีสิทธิ์ไฟล์/เครือข่าย
3. **เพดานแข็งทุกชั้น** (`resincore_pdf::Limits`): ขนาดหลัง decode ต่อ stream และรวม, จำนวน object, ความลึกของการซ้อน, ref chain, form XObject ซ้อน, operator ต่อหน้า, พิกเซลต่อรูป, งานของ rasterizer ต่อหน้า, ขนาด bitmap ของหน้า (ตาราง §4 ของ design) · ไม่มี `unsafe`
4. **Fuzz target ใน CI:** `pdf_parse`, `pdf_render`, `pdf_font`
5. **Rasterizer ใช้ร่วมกับ SVG:** ย้าย geometry/stroke/scanline rasterizer ของ `resincore-svg` ไปเป็น crate `resincore-vector` และเพิ่ม clip mask
6. **Viewer เป็นเอกสาร HTML สังเคราะห์:** หนึ่ง `<img>` ต่อหน้า bitmap ของหน้าวาดแบบ lazy ตาม scroll และทิ้งเมื่อไกล ซูมด้วย Ctrl ที่ renderer · ไม่มีเส้นทางวาดใหม่ใน browser
7. **ไม่รัน JavaScript ใน PDF และไม่ทำตาม action ใด ๆ** (URI, launch, submit, embedded file, external stream)

## Consequences

- (+) PDF เปิดในแท็บ โดยไม่เพิ่ม dependency และไม่เพิ่มโค้ดที่อ่าน input ไม่น่าเชื่อถือใน browser process
- (+) เพดานและ fuzz target ครอบทุก parser ตั้งแต่วันแรก
- (+) SVG ได้ clip mask จาก `resincore-vector` ไปด้วยในอนาคต (clipPath)
- (−) ความครอบคลุมรุ่นแรกน้อยกว่า pdfium/PDF.js มาก: ไม่มี Type1/Type3 font, shading, transparency group, JBIG2/JPX, ข้อความเลือกไม่ได้ (design §1, §6) เอกสารบางไฟล์จะดูผิด
- (−) binary ใหญ่ขึ้น (parser + font + interpreter) วัดใน PR ที่ implement
- (−) การวาดเป็น CPU ทั้งหมด หน้าที่ซับซ้อนมาก (แผนที่, CAD) ช้า — งานต่อหน้ามีเพดานจึงไม่ค้าง แต่อาจวาดไม่ครบ

## Alternatives

- **`pdfium` หรือ `mupdf` (ภาษา C)** — ครบที่สุด แต่เป็นโค้ด C ขนาดใหญ่ที่มีประวัติช่องโหว่ ขัดกับ memory safety และนโยบาย Rust ล้วน
- **PDF.js** — ต้องการ JS engine ที่ครบพอ (ResinCoreScript ยังอยู่ในเฟส 4) และช้ากว่าบน interpreter
- **crate Rust (`lopdf`, `pdf` + rasterizer อื่น)** — ลดงาน parse แต่ขัดกับคำตัดสินของเจ้าของโปรเจกต์ (ADR 0027) และยังต้องเขียนส่วนวาด/ฟอนต์เองอยู่ดี
- **ดาวน์โหลดเหมือนเดิม** — ผู้ใช้ต้องมีโปรแกรมอื่น และไม่ตรงกับความคาดหวังต่อ browser
