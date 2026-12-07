# 0008 — Lean process model และ software-first rendering

- **Status:** Proposed — ต้องการการยืนยันจาก Mrgunshi ก่อนเริ่มเฟส 2 (ต่างจากแผนภาพในร่างแรกและย้อนกลับยากหลังเฟส 3)
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team, Mrgunshi

## Context

ร่างแรกวาง 4 กลุ่ม process: browser, network, renderer (pool, site-isolated), และ GPU process/compositor พร้อม pre-spawn renderer 1 ตัว และใช้ `wgpu` เป็น backend หลัก

เมื่อเทียบกับ non-negotiables:

- **แท็บเปล่า < 50 MB รวมทุก process:** process แต่ละตัวมีต้นทุนคงที่ (runtime, heap, stack, IPC) ราว 4–10 MB · การ init device ของ GPU ผ่าน `wgpu` ทำให้ driver จองหน่วยความจำ private อีก 30–80 MB ขึ้นกับ vendor ซึ่งเราควบคุมไม่ได้ → 4 process + GPU เกิน 50 MB แทบแน่นอน
- **Cold start < 300 ms:** สร้าง device D3D12/Vulkan/Metal ใช้ 100–300 ms ตอน cold
- **ความปลอดภัย:** สิ่งที่ต้องอยู่ใน sandbox จริง ๆ คือโค้ดที่ประมวลผล byte จากเว็บ (parser, script, font, image, raster)

## Decision

1. **Process เริ่มต้น 3 บทบาท:** browser (UI + compositor thread + policy), network, renderer · binary เดียว `resincore --type=<role>`
2. **Rasterize ด้วย CPU ใน renderer** (software rasterizer ของเราเองใน `resincore-gfx`) ลง tile ที่เป็น shared memory · compositor ใน browser process รับเฉพาะ tile + คำสั่ง composite ที่ validate แล้ว
3. **เฟรมแรกของ shell วาดด้วย CPU และ present แบบ software เสมอ** — ไม่มี GPU init ในเส้นทาง startup
4. **GPU เป็นโหมดเสริมแบบ lazy (เฟส 5):** `wgpu` compositor ถูก init หลังเฟรมแรกเมื่อเงื่อนไขคุ้ม (ความละเอียดสูง, animation ต่อเนื่อง, video) · จะอยู่เป็น thread ใน browser process หรือ process แยก ตัดสินด้วย ADR ใหม่จากผลวัด · display list เป็นรูปแบบ serialize ได้ตั้งแต่ต้น เพื่อให้ย้าย raster ไป GPU ได้โดยไม่แก้ layout/paint
5. **Renderer สำรอง:** spawn หลังเฟรมแรก, lazy ทั้งหมด, budget 4 MB, นับใน 50 MB
6. **หน้า New Tab และ UI ของ shell** วาดโดย shell เอง ไม่ใช้ renderer
7. นโยบายจำนวน renderer/site isolation ตาม [ARCHITECTURE §3.3](../ARCHITECTURE.md#33-นโยบายจำนวน-renderer-และ-site-isolation)

## Consequences

- (+) Budget แท็บเปล่ารวม ~43 MB (ดู [ARCHITECTURE §8](../ARCHITECTURE.md#8-memory-budget)) — เป้า 50 MB เป็นไปได้บนกระดาษ
- (+) ไม่มี driver ของ GPU ในเส้นทางเริ่มต้น: startup คาดเดาได้, ไม่มี crash จาก driver, พฤติกรรมเหมือนกันทุกเครื่อง, reftest ให้ pixel ตรงกัน
- (+) โค้ดที่จับ input ไม่น่าเชื่อถือทั้งหมด (รวม font/image/raster) อยู่ใน sandbox; compositor ที่เชื่อถือได้มีขนาดเล็ก
- (+) Renderer ไม่ต้องเข้าถึง GPU/win32k → sandbox เข้มได้เต็มที่
- (−) **ต้องเขียน software rasterizer ที่เร็ว** (path, gradient, image scale, glyph, blend) — งานขนาดใหญ่ แต่ร่างแรกก็ระบุ "software rasterizer fallback" ไว้อยู่แล้ว จึงเป็นการสลับลำดับ ไม่ใช่งานเพิ่ม
- (−) จอความละเอียดสูง (4K, HiDPI 2x): tile และ backbuffer โตตามจำนวน pixel และการ blit เต็มจอต่อเฟรมแพง → lean mode เหมาะกับ ≤ 1440p; เกินนั้นต้องใช้ GPU mode ซึ่ง **จะไม่ผ่านเป้า 50 MB ตามนิยามเดิม** (ดู [ADR 0012](0012-measurement-definitions.md))
- (−) CSS filter/transform 3D/animation หนัก, video, canvas ขนาดใหญ่ ช้าใน lean mode จนกว่าจะมี GPU mode
- (−) Compositor อยู่ใน browser process: bug ใน compositor ล้ม browser ทั้งตัว — ลดด้วยการที่ compositor รับ input ที่ validate แล้วเท่านั้น และไม่มีโค้ด driver ใน lean mode
- (−) Network process แยกยังมีต้นทุน ~7 MB — ถ้าผลวัดเฟส 3 เกินเป้า ทางถอยแรกคือรวม network เป็น thread ใน browser process (แลกกับ isolation ที่อ่อนลงของโค้ด parse HTTP/TLS ซึ่งเป็น safe Rust + `rustls`)

## Alternatives

- **ตามร่างแรก (GPU process + `wgpu` เสมอ)** — เรนเดอร์เร็วที่สุด แต่ขัดกับเป้า RAM และ startup ตามตัวเลขข้างบน
- **Process เดียว (ไม่แยกเลย)** — RAM ต่ำสุด แต่ขัด non-negotiable ข้อ 4 (แยก process + sandbox renderer)
- **Browser + renderer (network อยู่ใน browser)** — ประหยัด ~7 MB; เก็บไว้เป็นทางถอย เพราะ network process แยกให้ประโยชน์เรื่อง crash isolation และจำกัดสิทธิ์ไฟล์ของโค้ดเครือข่าย
- **Raster ใน browser process จาก display list** — ไม่ต้องส่ง tile ข้าม process แต่ย้ายโค้ด font/image/raster (จับ input ไม่น่าเชื่อถือ) ออกนอก sandbox
- **GPU raster ใน renderer** — renderer ต้องเข้าถึง driver ของ GPU ซึ่งเจาะ sandbox
