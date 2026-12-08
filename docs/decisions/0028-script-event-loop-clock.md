# 0028 — event loop ของ script: นาฬิกาอยู่ใน renderer, การปลุกอยู่ที่ browser

- **Status:** Accepted
- **Date:** 2026-12-08
- **Deciders:** ResinCore core team
- **สืบจาก:** [ADR 0027](0027-animation-clock.md), [ADR 0021](0021-browser-renderer-contract.md), [design/phase-4.md §10](../design/phase-4.md)

## Context

WP-W1 ต้องรัน `setTimeout`/`setInterval`, `requestAnimationFrame` และ microtask ใน renderer ตาม HTML event loop · renderer อยู่ใน sandbox และ loop ของมันบล็อกอ่าน pipe อย่างเดียว (ไม่มี wait แบบ timeout ทุก OS และไม่มี thread เพิ่ม) · ADR 0027 ให้ browser เป็นผู้ส่งจังหวะเฟรม (`BeginFrame`) ให้ CSS animation แล้ว เจ้าของโปรเจกต์ขอให้ event loop และ `requestAnimationFrame` ใช้นาฬิกานั้นร่วมกันแทนการเพิ่มนาฬิกาที่สอง

## Decision

1. **เวลาของ script เป็นนาฬิกา monotonic ใน renderer** (`Instant` ที่เริ่มที่ time origin ของเอกสาร): `performance.now()`, กำหนดเวลาของ timer, timestamp ของ animation frame และ `Date.now()` (= `timeOrigin` + `performance.now()`, ผ่าน `Runtime::set_date_host`) มาจากนาฬิกาเดียวกัน
2. **การปลุกอยู่ที่ browser:** renderer เก็บ timer ในคิวเรียงตามเวลาครบ และรายงานตัวที่ใกล้ที่สุดด้วย `FromRenderer::WakeAfter(Option<u32>)` (มิลลิวินาที, `None` = ไม่มี) เมื่อค่าเปลี่ยน · browser เก็บกำหนดเวลาเดียวต่อ channel และส่ง `ToRenderer::Wake` ใน tick ที่ถึงเวลา แล้วลืมกำหนดเวลานั้น · shell เลื่อน tick ถัดไปมาที่กำหนดเวลาที่ใกล้ที่สุด (`Browser::next_wake`)
   - `Wake` แปลว่า "timer ที่รายงานถึงเวลาแล้ว": renderer รัน timer ที่ครบกำหนดจนถึงเวลาที่รายงาน แม้นาฬิกาของตัวเองยังไม่ถึง (สองนาฬิกาคลาดกันได้เล็กน้อย; ใน test นาฬิกาของ browser จำลองได้)
   - แท็บเบื้องหลังได้ `Wake` ตามปกติ แท็บ frozen ไม่ได้จนกว่าจะ thaw
3. **`requestAnimationFrame` ใช้ `BeginFrame` ของ ADR 0027:** callback ที่รออยู่ทำให้หน้ารายงาน `Animating(true)` และทุก `BeginFrame` (เฉพาะแท็บ active) รัน callback ก่อน sample CSS animation · จังหวะเฟรมมาจาก browser เท่านั้น timestamp เป็นเวลาของนาฬิกาในข้อ 1 ณ ต้นเฟรม
4. **clamp ของ timer:** ซ้อนเกิน 5 ชั้น ≥ 4 ms (HTML §8.6) · หน้าเบื้องหลัง ≥ 1 s · ไม่เกิน 256 timer ต่อรอบ ที่เหลือรอ `Wake` ถัดไป · ทุก task (script, timer, frame, event) ตามด้วย microtask checkpoint และมี budget 2×10⁸ safepoint (watchdog แบบขัดจังหวะเป็นงานของ WP-SEC)
5. **เจ้าของ document:** parser (ระหว่างโหลด) หรือ `Page` (หลัง commit) · script รันโดยสลับ document เข้า realm แล้วสลับคืน · ถ้า `Document::version()` เปลี่ยนหลัง task หน้าจะ restyle + layout ใหม่ (incremental), ขอรูปใหม่ และส่ง title ใหม่ถ้าเปลี่ยน
6. **realm แบบ lazy:** สร้างเมื่อ script ตัวแรกรันเท่านั้น · หน้าไม่มี script ไม่มี realm ไม่มี `WakeAfter` และ `DOMContentLoaded`/`load` ไม่มีต้นทุน

## Consequences

- (+) renderer ยังไม่มี timer, thread หรือ wait แบบ timeout · หน้าไม่มี script เหมือนเดิมทุก byte
- (+) test กำหนดเวลาได้ทั้งสองฝั่ง (`EventLoop::use_manual_clock`, `BrowserHarness::tick`)
- (+) จุดเดียวที่ต้องแก้เมื่อมี compositor/vsync คือจุดเดียวกับ ADR 0027
- (−) ความแม่นของ timer ขึ้นกับ tick ของ shell (event loop ของหน้าต่าง) และหนึ่ง round trip ของ IPC
- (−) timestamp ของ rAF ไม่ใช่ `time_ms` ของ `BeginFrame` โดยตรง (คนละ origin) — เท่ากันแค่จังหวะ

## Alternatives

- **wait แบบ timeout ใน loop ของ renderer:** ต้องมี API อ่าน pipe แบบ timeout ทุก OS หรือ thread เพิ่ม และ test ต้องรอเวลาจริง (เหตุผลเดียวกับ ADR 0027)
- **ใช้ `time_ms` ของ browser เป็นนาฬิกาของ script:** renderer ไม่รู้เวลาระหว่างข้อความ (`performance.now()` จะหยุดนิ่งระหว่าง task) และต้องส่งเวลาในทุกข้อความ
