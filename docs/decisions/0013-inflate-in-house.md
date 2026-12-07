# 0013 — gzip/deflate: เขียน inflate เองในเฟส 1 (`resincore-inflate`)

- **Status:** Accepted (core team) — เจ้าของโปรเจกต์กลับคำตัดสินได้โดยไม่กระทบ interface (ดู Consequences)
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team
- **เกี่ยวข้อง:** จำกัดขอบเขตของ [ADR 0009](0009-compression-codecs.md) ให้เหลือ brotli/zstd

## Context

M1.4 ต้องมี gzip/deflate: `resincore dump` กับเว็บจริงใช้ไม่ได้ถ้าไม่มี (server จำนวนมากส่ง gzip เสมอ) [ADR 0009](0009-compression-codecs.md) เสนอให้จัด decompression เป็น "codec" ที่ใช้ crate ภายนอกได้ (`miniz_oxide`) แต่ยังเป็น **Proposed** เพราะเป็นการตีความ non-negotiable ข้อ 1 ที่ต้องให้เจ้าของโปรเจกต์ยืนยัน และกฎของ ADR นั้นเองคือ "ตัดสินก่อนเริ่ม M1.4"

เฟส 1 เริ่มแล้วและงานของ M1.4 เดินคู่ขนานกับ M1.1–M1.3 ได้ทันที การรอคำตัดสินจึงเป็นต้นทุนจริง

ข้อเท็จจริงของ DEFLATE: spec (RFC 1950/1951/1952) นิ่งตั้งแต่ปี 1996, decoder ที่ไม่เน้นความเร็วสูงสุดมีขนาดไม่กี่ร้อยบรรทัด, ไม่ต้องใช้ `unsafe`, และ ADR 0009 ประเมินไว้เองว่า "เขียน inflate เอง ทำได้: ~1–2 สัปดาห์"

## Decision

1. เฟส 1 **เขียน inflate เอง** ใน crate ใหม่ `crates/resincore-inflate`: DEFLATE (RFC 1951), zlib wrapper (RFC 1950), gzip wrapper (RFC 1952), CRC-32, Adler-32 · decode อย่างเดียว (ไม่มี compressor) · ไม่มี dependency · ไม่มี `unsafe` · API แบบ sans-IO (รายละเอียดใน [design/phase-1.md §10.1](../design/phase-1.md#101-gzipdeflate-resincore-inflate))
2. `resincore-net` ใช้ผ่าน module ภายใน `content` ซึ่งเป็นที่อยู่ของเพดานกัน decompression bomb (ขนาดผลลัพธ์ + อัตราขยาย) — ตัว decoder ไม่รู้เรื่อง policy
3. `Accept-Encoding` ประกาศเฉพาะ `gzip, deflate` (ตามข้อ 6 ของ ADR 0009)
4. ความถูกต้องยืนยันด้วย fuzz แบบ differential เทียบกับ decoder อ้างอิง (`miniz_oxide`) ซึ่งเป็น dependency ของ workspace `fuzz/` เท่านั้น — เป็น "เครื่องมือ build/test" ตาม [ADR 0011](0011-dependency-and-unsafe-policy.md) ไม่เข้า binary
5. **brotli และ zstd ไม่อยู่ใน ADR นี้** — ยังอยู่ใต้ ADR 0009 (เฟส 5) ซึ่งการเขียนเองมีต้นทุนสูงกว่ามากและต้องการคำตัดสินจริง

## Consequences

- (+) ไม่ต้องรอคำตัดสิน: การเขียนเองถูกต้องภายใต้การตีความ non-negotiable ข้อ 1 **ทุกแบบ** (ทั้งแบบที่นับ decompression เป็น engine และแบบที่ไม่นับ)
- (+) ไม่เพิ่ม dependency ในเส้นทางที่รับ input ไม่น่าเชื่อถือ; ไม่มี `unsafe`
- (+) ถ้าเจ้าของโปรเจกต์ตัดสินภายหลังว่าให้ใช้ crate: สลับ implementation หลัง `resincore_net::content` ได้โดยผู้เรียกไม่เปลี่ยน และ `resincore-inflate` ถูกถอดได้ทั้ง crate
- (−) งานเพิ่มประมาณ 1–2 สัปดาห์-คน และโค้ดที่ต้องดูแลเอง
- (−) ช้ากว่า decoder ที่ปรับแต่งมานาน (คาด 150–300 MB/s เทียบกับ 400+ MB/s) — ไม่ใช่คอขวดในเฟส 1 (หน้า 1 MiB ใช้เวลาไม่ถึง 10 ms); วัดด้วย `inflate.mb_s` และทบทวนถ้าเป็นคอขวดเมื่อมี subresource จำนวนมาก (เฟส 3)
- (−) bug ความถูกต้องเป็นไปได้ (ไม่ใช่ memory safety): ลดด้วย fuzz differential, fixture, และการตรวจ CRC ทุก response

## Alternatives

- **รอคำตัดสินของ ADR 0009** — block M1.4 โดยไม่จำเป็น
- **ใช้ `miniz_oxide` ไปก่อน** — ถ้าคำตัดสินออกมาเป็น "ต้องเขียนเอง" ต้องทำงานซ้ำและมีช่วงที่ repo ขัดกับ non-negotiable; ทางที่เลือกไม่มีความเสี่ยงนี้
- **เลื่อน compression ออกจากเฟส 1** (ส่ง `identity` ต่อ) — server จำนวนหนึ่งส่ง gzip แม้ไม่ได้ขอ ทำให้ `resincore dump` ล้มกับเว็บจริง ซึ่งขัดกับเป้าของเฟส
- **ผูก zlib แบบ C** — ขัดกับ memory safety และเพิ่ม toolchain (ปฏิเสธไว้แล้วใน ADR 0009)
