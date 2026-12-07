# 0005 — `serde_json` ใช้ได้เฉพาะ JSON รูปแบบที่เชื่อถือได้นอก engine

- **Status:** Accepted
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team

## Context

Non-negotiable ข้อ 1 กำหนดให้ engine เป็นของเราเอง ซึ่งรวม JS engine และดังนั้นรวม `JSON.parse`/`JSON.stringify` ที่หน้าเว็บเรียก แต่เฟส 0 มี JSON ที่ **ไม่ใช่ส่วนของ engine** ต้องอ่าน: manifest ของอัปเดต, response ของ GitHub API, state file, ไฟล์ตั้งค่า, ผล benchmark การเขียน JSON parser เฉพาะกิจตอนนี้เป็นงานซ้ำกับ parser ที่จะมีใน ResinCoreScript (เฟส 4) และ parser เขียนมือที่รีบทำคือแหล่ง bug

## Decision

1. อนุญาต `serde_json` (และ `serde`) **เฉพาะ** กับ JSON ที่อยู่นอก engine และมีรูปแบบที่เรากำหนดหรือรู้จัก:
   - manifest ของอัปเดต (`resincore-update.json`) — parse **หลัง** ตรวจลายเซ็นผ่านแล้วเท่านั้น
   - response ของ GitHub Releases API
   - state file และ config ของ ResinCore Browser เอง
   - ผลลัพธ์/อินพุตของ `xtask` และ benchmark
2. **ห้าม** ใช้ `serde_json` กับ:
   - JSON ใด ๆ ที่มาจากเนื้อหาเว็บ หรือถูกเรียกจาก script ของหน้าเว็บ — เป็นหน้าที่ของ ResinCoreScript
   - IPC ระหว่าง process (ใช้ wire format ของ `resincore-ipc`)
   - crate ที่เป็น engine หลัก (`resincore-url`, `resincore-html`, `resincore-dom`, `resincore-css`, `resincore-layout`, `resincore-text`, `resincore-paint`, `resincore-script`) — ห้ามมีใน dependency
3. บังคับด้วย `cargo-deny` (รายการ crate ที่อนุญาตให้พึ่ง `serde`/`serde_json`)
4. ทุกจุดที่ parse ต้อง: จำกัดขนาด input ก่อน parse, ใช้ struct ที่ระบุ field ชัด (ไม่เดินบน `Value` แบบไร้โครง ยกเว้น GitHub API ที่เราอ่านเพียงไม่กี่ field), ปฏิเสธ `schema` ที่ไม่รู้จัก
5. ทบทวนเมื่อ ResinCoreScript มี JSON parser ที่ผ่าน test262: พิจารณาย้ายผู้ใช้ทั้งหมดมาใช้ parser ของเราเองแล้วถอด `serde_json`

## Consequences

- (+) เฟส 0 ได้ parser ที่ผ่านการใช้งานจริงและ fuzz มาอย่างหนัก สำหรับ input ที่มาจากเครือข่าย (GitHub API)
- (+) เส้นแบ่ง "engine เอง" ยังชัด: ไม่มี byte จากหน้าเว็บผ่าน `serde_json`
- (−) `serde` + derive เพิ่มเวลา build (proc-macro) — จำกัดอยู่ใน `resincore-update`, `apps/resincore-shell`, `xtask`
- (−) มี JSON parser สองตัวใน binary หลังเฟส 4 จนกว่าจะรวม
- GitHub API response เป็น input จากเครือข่ายที่ **ไม่ได้ลงนาม**: ใช้เพื่อหา URL ของ asset และ tag เท่านั้น ทุกการตัดสินใจด้านความปลอดภัยมาจาก manifest ที่ลงนามแล้ว

## Alternatives

- **เขียน JSON parser ขั้นต่ำเองตอนนี้** — งานซ้ำ, ความเสี่ยง bug ในเส้นทางอัปเดตที่สำคัญต่อความปลอดภัย
- **รูปแบบ manifest ที่ไม่ใช่ JSON** (เช่น key=value ต่อบรรทัด) — ยังต้องอ่าน JSON ของ GitHub API อยู่ดี
- **อนุญาต `serde_json` ทุกที่** — เบลอเส้น non-negotiable ข้อ 1 และเปิดทางให้ JSON ของเว็บไหลผ่านโค้ดที่ไม่ใช่ของเรา
- **JSON crate ที่เล็กกว่า (ไม่มี `serde`)** — ลดเวลา build ได้บ้าง แต่ผ่านการตรวจสอบน้อยกว่า; ทบทวนได้ถ้าเวลา build เป็นปัญหา
