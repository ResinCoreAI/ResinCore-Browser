# 0010 — ข้อจำกัดเชิงออกแบบของ ResinCoreScript: interpreter ล้วน, heap แบบ index, ไม่มี `unsafe`

- **Status:** Proposed — ยืนยันในการ review design doc ของเฟส 4; ข้อ 4 (DOM JS-ready) มีผลตั้งแต่เฟส 1
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team, Mrgunshi

## Context

JS engine เป็นส่วนที่ใหญ่และเสี่ยงที่สุดของโปรเจกต์ และเป็นแหล่งช่องโหว่ร้ายแรงอันดับหนึ่งของ browser ที่มีอยู่ (ส่วนใหญ่จาก JIT และ GC ที่จัดการ pointer ดิบ) การตัดสินใจบางอย่างต้องทำก่อนเฟส 4 เพราะกระทบการออกแบบ DOM (เฟส 1), sandbox (เฟส 3), และ budget RAM

## Decision (ข้อเสนอ)

1. **Interpreter ล้วนถึงอย่างน้อย 1.0 — ไม่มี JIT**
   - Bytecode แบบ register, inline cache บน hidden class, quickening/superinstruction (เฟส 7), lazy parsing, bytecode cache บนดิสก์ (เฟส 7)
   - ทบทวนเรื่อง JIT ด้วยข้อมูลจริงในเฟส 7
2. **`resincore-script` ไม่มี `unsafe`**
   - Object อยู่ใน arena แยกชนิด อ้างด้วย index 32 bit (`GcRef`) ไม่ใช่ pointer
   - `Value` 8 byte แบบ NaN-boxing โดย payload เป็น index/ค่า immediate — ทำได้ด้วย `f64::to_bits`/`from_bits` ใน safe Rust
   - GC: mark-sweep แบบ precise, root ผ่าน handle scope/shadow stack ที่ interpreter ดูแล, เริ่ม stop-the-world → incremental (เฟส 6) → compaction ถ้าจำเป็น (ทำได้เพราะอ้างด้วย index)
3. **Realm และ builtin เป็น lazy** — หน้าไม่มี script มีต้นทุนแรม JS เป็นศูนย์; realm เปล่า ≤ 1.5 MB
4. **DOM ไม่ใช่ GC object** — wrapper เก็บ `NodeId` (index + generation); GC trace ข้าม DOM arena เป็นกราฟเดียว; binding สร้างจาก WebIDL ด้วย `xtask` · **มีผลทันที:** `resincore-dom` (เฟส 1) ต้องมี generation, flag wrapper, และ mutation ผ่านจุดเดียว
5. **ไม่มี `SharedArrayBuffer`/thread ร่วม heap** จนกว่าจะมี cross-origin isolation; timer ลดความละเอียด
6. **RegExp engine ของเราเอง** แบบ backtracking พร้อม step budget
7. **Script ถูกขัดจังหวะได้:** interpreter ตรวจ flag ที่ back-edge/call เพื่อให้ browser หยุด script ที่ค้าง และเพื่อ GC safepoint

## Consequences

- (+) ตัดช่องโหว่ทั้งประเภท (JIT spray, type confusion ใน JIT, W^X) ออกโดยโครงสร้าง; เปิด ACG บน Windows ได้
- (+) ไม่มี executable memory, ไม่มี code cache → RAM ต่อแท็บต่ำและคาดเดาได้
- (+) Use-after-free ใน GC กลายเป็นอย่างมาก logic bug (index ชี้ object ผิดตัว/slot ว่าง) ซึ่ง generation check และ debug assertion จับได้ ไม่ใช่ memory corruption
- (−) **ความเร็ว:** ช้ากว่า engine ที่มี JIT 5–30 เท่าบนงานคำนวณหนัก; เว็บแอปขนาดใหญ่จะหน่วง ([RISKS #4](../RISKS.md))
- (−) Index + bounds check ทุกการเข้าถึง heap ช้ากว่า pointer ดิบ (ประมาณ 10–30% ใน interpreter loop) — ยอมรับเพื่อ safety; วัดจริงในเฟส 4
- (−) Arena แยกชนิดจำกัดจำนวน object ต่อชนิดที่ 2³² และต้องออกแบบ layout ของ object ขนาดแปรผันให้ดี
- (−) WebAssembly (เฟส 7) จะเป็น interpreter เช่นกัน

## Alternatives

- **Baseline JIT ตั้งแต่ต้น** — เร็วขึ้น 2–5 เท่า แต่ต้อง `unsafe`, executable memory, backend ต่อ CPU (x86-64, aarch64), และเปิดช่องโหว่ประเภทที่ร้ายแรงที่สุด
- **GC ด้วย pointer ดิบ + `unsafe`** — เร็วกว่า แต่ทิ้งข้อได้เปรียบหลักของ Rust ตรงจุดที่อันตรายที่สุด
- **Reference counting (`Rc`) แทน tracing GC** — cycle leak และต้นทุนต่อการ copy ค่า; ไม่เข้ากับ semantics ของ JS
- **Tree-walking interpreter** — ง่ายกว่าแต่ช้ากว่า bytecode 3–10 เท่า; ใช้ได้แค่เป็นเครื่องมือทดสอบ parser ในเฟส 2
- **ใช้ JS engine ที่มีอยู่** — ห้ามโดย non-negotiable ข้อ 1
