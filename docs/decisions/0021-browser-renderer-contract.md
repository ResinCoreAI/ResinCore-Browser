# 0021 — สัญญา browser ↔ renderer และ shell core แบบ headless

- **Status:** Accepted
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team
- **สืบจาก:** [ADR 0008](0008-lean-process-model-and-software-first-rendering.md), [design/phase-3.md §4–§5](../design/phase-3.md)

## Context

เฟส 3 ต้องแยก renderer และ network ออกเป็น process ที่ถูก sandbox แต่โค้ดของ Linux/macOS ถูกเขียนบนเครื่องที่ไม่ได้รัน OS นั้น และ CI ไม่มีจอ ถ้าเริ่มจาก multi-process ทันที ทั้ง logic ของแท็บ, การโต้ตอบ และ IPC จะถูกทดสอบได้ก็ต่อเมื่อทุกส่วนเสร็จพร้อมกัน

## Decision

1. **สัญญาเดียว ตรึงก่อน:** message ของ browser ↔ renderer และ browser ↔ network อยู่ใน `resincore-ipc` (§4.1, §4.5 ของ design) และถูกตรึงใน P0
2. **In-process ก่อน:** wave A รันทั้งสองฝั่งใน process เดียวผ่าน transport `Loopback` ที่ encode/decode ทุก message จริง และผ่าน state machine ฝั่ง trusted จริง · wave B เปลี่ยนเฉพาะ transport เป็น pipe + shared memory
3. **Shell core แบบ headless:** `resincore-browser` รับ event enum และวาดลง `Canvas` — `winit` เป็น adapter บางใน `apps/resincore-shell` · test ของแท็บ, การคลิก, selection, ฟอร์ม และ compositor รันใน CI โดยไม่มีหน้าต่างและไม่ส่ง input สังเคราะห์ไปที่ desktop
4. **`resincore-ipc` ไม่มี `unsafe`:** handle ของ OS อยู่ใน `resincore-platform`; ใน message มีแค่ id ประจำ channel (`ShmId`, `TileId`)
5. **Renderer เป็นศัตรูเสมอ** แม้ในโหมด in-process: ทุก message จาก renderer ผ่าน `RendererChannelState::accept` ก่อน

## Consequences

- (+) logic ทั้งหมดของเฟส 3 ทดสอบได้ใน CI ตั้งแต่ wave A
- (+) encode/decode และ state machine ถูกใช้จริงทุก message ก่อนมี process แยก — bug ของ IPC เจอเร็ว
- (−) loopback เสียเวลา encode/decode ในโหมด process เดียว (วัดด้วย `ipc.roundtrip_us`)
- (−) สัญญาที่ตรึงเร็วอาจต้องแก้เมื่อ wave B เจอข้อจำกัดของ OS — แก้ได้ด้วย PR ที่แก้ design §4 และ ADR นี้

## Alternatives

- **Multi-process ตั้งแต่แรก:** ทดสอบไม่ได้จนทุกส่วนเสร็จ และโค้ด OS ที่ยังไม่เคยรันจะบล็อกทุกอย่าง
- **เรียก `Page` ตรงในโหมด process เดียวโดยไม่ผ่าน message:** ง่ายกว่า แต่ wave B จะต้องเขียนเส้นทางใหม่และเจอ bug ของสัญญาทีหลัง
