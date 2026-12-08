# 0027 — นาฬิกาของ CSS animation อยู่ที่ browser, สถานะอยู่ที่ renderer

- **Status:** Accepted
- **Date:** 2026-12-08
- **Deciders:** ResinCore core team
- **สืบจาก:** [ADR 0021](0021-browser-renderer-contract.md), [design/css-animations.md §3](../design/css-animations.md)

## Context

CSS animation และ transition ต้องการเฟรมต่อเนื่อง (เป้า 60 fps) ขณะที่มีบางอย่างเคลื่อนไหว และต้องไม่มีต้นทุนเมื่อไม่มี renderer อยู่ใน sandbox และวนรอข้อความจาก pipe อย่างเดียว ยังไม่มี compositor (M5.3)

## Decision

1. **นาฬิกาอยู่ที่ browser process:** loop ของหน้าต่างส่ง `ToRenderer::BeginFrame { time_ms }` (เวลา `Monotonic` ของ browser) ทุก tick 16 ms ไปยัง renderer ของแท็บที่ active **เฉพาะเมื่อ** renderer บอกว่ากำลังเคลื่อนไหว และไม่เกินหนึ่งข้อความที่ยังไม่ได้ ack
2. **สถานะและการคำนวณอยู่ที่ renderer:** renderer ส่ง `FromRenderer::Animating(bool)` เมื่อสถานะเปลี่ยน และเป็น ack ของทุก `BeginFrame` · keyframe, timing, interpolation และ relayout/repaint ทำใน renderer
3. เวลาเริ่มของ animation ใหม่ = เวลาของ `BeginFrame` ถัดไป

## Consequences

- (+) หน้าไม่มี animation ไม่มี timer, thread หรือข้อความเพิ่ม · renderer ไม่ต้องมี wait แบบ timeout
- (+) test กำหนดเวลาได้แน่นอน และแท็บเบื้องหลัง/frozen หยุดเองเพราะไม่ได้ `BeginFrame`
- (+) เมื่อมี compositor จุดที่ vsync เข้ามาคือจุดเดียวกัน
- (−) หนึ่ง round trip ของ IPC ต่อเฟรม (วัดแล้วใน `ipc.roundtrip_us`, < 100 µs)
- (−) renderer ที่ช้ากว่า 16 ms ต่อเฟรมทำให้ frame rate ลดลง (ack-gated) แทนที่จะคิวพอก

## Alternatives

- **Timer ใน renderer:** ต้องมี wait แบบ timeout ใน loop ของ pipe ทุก OS หรือ thread เพิ่ม และ test ต้องรอเวลาจริง
- **Browser sample animation เอง:** browser ต้องรู้ style และ layout ของหน้า ผิดกับ ADR 0008/0021 ที่ให้ browser ไม่แตะเนื้อหาหน้า
