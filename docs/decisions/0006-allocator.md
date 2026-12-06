# 0006 — Allocator: system allocator เป็นค่าเริ่มต้น, ตัดสินใหม่ด้วยผลวัดในเฟส 2–3

- **Status:** Accepted (เฟส 0–1) · ทบทวนเมื่อปิด M2.5 และ M3.6
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team

## Context

แผนแม่บทให้ทดสอบเทียบ `mimalloc` กับ system allocator แล้วเลือกตามผล ในเฟส 0 ยังไม่มี workload ที่เป็นตัวแทน (CLI ที่ allocate ไม่กี่ MB) การเลือกตอนนี้จึงเป็นการเดา

สิ่งที่รู้:

- เป้า RAM นับ **ทุก process รวมกัน**: allocator ที่จอง segment ล่วงหน้าต่อ process/ต่อ thread มีต้นทุนคงที่ที่คูณด้วยจำนวน process (3–4+)
- Engine ถูกออกแบบให้ใช้ **arena** เป็นหลัก (DOM, layout, JS heap, display list) → general-purpose allocator รับภาระน้อยกว่า browser ทั่วไป
- Allocator แบบ C เพิ่มโค้ด C ใน build และ `unsafe` ใน dependency
- glibc `malloc` สร้าง arena ต่อ thread ซึ่งทำให้ RSS บวมในโปรแกรมหลาย thread

## Decision

1. เฟส 0–1 ใช้ **system allocator** (ค่าเริ่มต้นของ Rust) ไม่มี `#[global_allocator]` ใน release build
2. มี **counting allocator** (wrapper บน `System`, เปิดด้วย feature สำหรับ benchmark/test เท่านั้น) รายงานจำนวน/byte ของ allocation, peak, และแยกตาม scope — เป็นแหล่งข้อมูลของ gate แบบ deterministic
3. บน Linux: browser process ตั้ง `MALLOC_ARENA_MAX` (ค่าเริ่ม 2) ใน environment ของ process ลูกตอน spawn — ทำได้โดยไม่มี `unsafe`
4. การทดลองเทียบ (system vs `mimalloc`, และตัวเลือกอื่นถ้ามีเหตุผล) ทำเมื่อปิด M2.5 (process เดียว) และ M3.6 (multi-process) บนชุด static-10 + แท็บเปล่า วัด: RAM รวมทุก process, เวลา startup, เวลา layout/parse · ผลและการตัดสินใจบันทึกเป็น ADR ใหม่ที่ supersede ฉบับนี้
5. เกณฑ์เปลี่ยน: allocator อื่นต้อง **ไม่ทำให้ RAM ของแท็บเปล่าเพิ่ม** และให้ผลดีขึ้นอย่างมีนัย (≥ 10%) ในอย่างน้อยหนึ่งตัวชี้วัดหลัก — เลือกต่อบทบาท process ได้ (เช่น renderer ใช้ตัวหนึ่ง, browser ใช้อีกตัว)

## Consequences

- (+) ไม่มี dependency/โค้ด C เพิ่ม, ไม่มีต้นทุนคงที่ต่อ process จาก allocator
- (+) การตัดสินใจจริงเกิดเมื่อมีข้อมูล
- (−) system allocator ต่างกันต่อ OS (Windows heap, glibc, macOS zone) → ตัวเลข RAM/ความเร็วต่าง OS ไม่ตรงกัน ต้องรายงานแยก
- (−) ถ้าเปลี่ยน allocator ภายหลัง baseline ของ benchmark ต้องตั้งใหม่ทั้งหมด

## Alternatives

- **`mimalloc` ตั้งแต่ตอนนี้** — มักเร็วกว่าในงาน allocate หนัก แต่จอง segment ล่วงหน้าต่อ process ซึ่งสวนทางกับเป้าแท็บเปล่า; ไม่มีข้อมูลสนับสนุนในเฟส 0
- **`jemalloc`** — ต้นทุนคงที่สูงกว่า, build ซับซ้อนบน Windows
- **Allocator ที่เขียนเอง** — ไม่ใช่ส่วน engine ที่ต้องเขียนเอง และต้องใช้ `unsafe` มาก; arena เฉพาะงานใน engine ให้ผลส่วนใหญ่ที่ต้องการอยู่แล้ว
