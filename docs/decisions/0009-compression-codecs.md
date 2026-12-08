# 0009 — Compression codec (gzip/deflate, brotli, zstd)

- **Status:** Proposed (เหลือเฉพาะ zstd — ตัดสินก่อนเริ่ม M5.2) · ส่วน gzip/deflate ถูกตัดสินแล้วใน [ADR 0013](0013-inflate-in-house.md): เขียนเองในเฟส 1 · ส่วน brotli ถูกตัดสินแล้วใน [ADR 0027](0027-brotli-in-house.md): เขียนเอง (`resincore-brotli`)
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team, Mrgunshi

## Context

เว็บจริงเกือบทั้งหมดส่ง response แบบบีบอัด (`Content-Encoding: gzip`/`br`/`zstd`) และ WOFF2 ต้องใช้ brotli แผนแม่บทระบุข้อยกเว้นให้ใช้ crate ภายนอกสำหรับ TLS/crypto, windowing, GPU abstraction, และ image codec แต่ **ไม่ได้พูดถึง decompression** และให้ทีมตัดสิน crate อื่นได้ถ้าบันทึกใน ADR และไม่ใช่ส่วน "engine หลัก"

Decompressor เป็นโค้ดที่: รับ input ไม่น่าเชื่อถือโดยตรง, มีประวัติช่องโหว่ในภาษาที่ไม่ memory-safe, มี spec ที่นิ่ง, และไม่ได้เป็นตัวกำหนดเอกลักษณ์ของ browser — ลักษณะเดียวกับ image codec

เฟส 0 ไม่ต้องการ: ส่ง `Accept-Encoding: identity`

## Decision (ข้อเสนอ)

1. จัด decompression เป็น **codec** ในกลุ่มเดียวกับ image codec: อนุญาต crate ภายนอกที่เป็น Rust ล้วน, ไม่มี `unsafe` หรือมีน้อยและผ่านการตรวจ, มีผู้ใช้กว้าง
2. ผู้สมัคร (ยืนยันเวอร์ชัน/สถานะ audit ตอนตัดสิน):
   - gzip/deflate: ~~`miniz_oxide` (เฟส 1)~~ → เขียนเองใน `resincore-inflate` ตาม [ADR 0013](0013-inflate-in-house.md); `miniz_oxide` เหลือเป็น decoder อ้างอิงของ fuzz เท่านั้น
   - brotli: ~~`brotli-decompressor` (เฟส 5, พร้อม HTTP/2 และ WOFF2)~~ → เขียนเองใน `resincore-brotli` ตาม [ADR 0027](0027-brotli-in-house.md)
   - zstd: ตัดสินในเฟส 5+ (ต้องเป็น Rust ล้วน; ไม่ผูก library C)
3. ห่อไว้หลัง interface ของ `resincore-net` (streaming decoder ที่มี **เพดานอัตราขยายและขนาดผลลัพธ์** กัน decompression bomb) ให้เปลี่ยน implementation ได้
4. รันใน network process (เฟส 3+) ซึ่งอยู่ใน sandbox ระดับกลาง; ฝั่ง WOFF2 รันใน renderer
5. ทุก decoder มี fuzz target ผ่าน wrapper ของเรา
6. `Accept-Encoding` ประกาศเฉพาะ codec ที่มีจริงใน build นั้น

## Consequences

- (+) ได้ความเข้ากันได้กับเว็บจริงเร็ว โดยไม่ลงแรงกับโค้ดที่ไม่สร้างความต่าง
- (+) Rust ล้วน → ไม่เสีย memory safety, ไม่เพิ่ม toolchain
- (−) เพิ่ม dependency 2–3 ตัวที่ต้องติดตาม advisory
- (−) ถ้าเจ้าของโปรเจกต์ตีความ non-negotiable ข้อ 1 ว่ารวม decompression → ต้องเขียน inflate เอง (ทำได้: ~1–2 สัปดาห์) และ brotli เอง (งานใหญ่กว่ามาก) — จึงขอให้ยืนยัน

## Alternatives

- **เขียนเองทั้งหมด** — สอดคล้องกับจิตวิญญาณ "ของเราเอง" ที่สุด; inflate สมเหตุสมผล, brotli/zstd ไม่คุ้มในระยะใกล้
- **เขียน inflate เอง ใช้ crate สำหรับ brotli/zstd** — ทางสายกลางที่ยอมรับได้ถ้าต้องการ
- **ไม่รองรับ compression** — server จำนวนหนึ่งส่ง gzip แม้ไม่ได้ขอ และเปลือง bandwidth; ใช้ได้แค่เฟส 0
- **ผูก zlib/brotli แบบ C** — ขัดกับ memory safety และเพิ่ม toolchain
