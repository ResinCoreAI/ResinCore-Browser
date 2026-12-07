# 0014 — Dynamic atom อยู่ใน `AtomTable` ของเอกสาร ไม่ใช่ตารางต่อ process

- **Status:** Accepted
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team
- **เปลี่ยน:** [ARCHITECTURE §6.2](../ARCHITECTURE.md#62-string-interning-resincore-common) (ร่างเดิม: dynamic atom ต่อ process + refcount)

## Context

ARCHITECTURE §6.2 ร่างไว้ว่า `Atom(u32)` แบ่งเป็น static atom (ตารางใน `.rodata`) และ dynamic atom ที่อยู่ใน hash table **ต่อ process** พร้อม refcount และถูกเก็บกวาดเมื่อ refcount เป็น 0 เมื่อลงรายละเอียดเพื่อ implement ในเฟส 1 พบว่าสองความต้องการขัดกัน:

- `Node` ต้องเล็ก (≤ 48 byte) และ arena ต้องเป็นข้อมูลธรรมดา → `Atom` ควรเป็น `Copy` ที่ไม่มี `Drop`
- refcount ต้องการ `Clone`/`Drop` ที่ทำงานทุกครั้งที่ atom ถูกคัดลอกหรือทิ้ง → `Atom` ไม่เป็น `Copy`, การทิ้งเอกสารต้องเดินทุก node เพื่อลด refcount, และตาราง global ต้องมี lock (หรือเป็น thread-local ซึ่งผูก atom กับ thread)

นอกจากนี้ตาราง global ทำให้จำนวน allocation ของ test ที่รันขนานกันไม่ deterministic ซึ่งขัดกับ gate แบบ deterministic ที่เป็นแกนของการวัด ([ADR 0012](0012-measurement-definitions.md), [ARCHITECTURE §16](../ARCHITECTURE.md#16-testing-และ-benchmark))

ถ้าเลือก "ต่อ process แต่ไม่เก็บกวาด" จะได้ `Copy` แต่ renderer ที่อยู่นานจะสะสม atom จากทุกหน้าที่เคยเปิด (ชื่อ class/attribute ที่สร้างด้วยเครื่อง) — หน่วยความจำรั่วเชิงตรรกะ

## Decision

1. `Atom` เป็น `Copy` ขนาด 4 byte: bit 31 = 0 → **static atom** (ทั่วทั้ง binary, เทียบข้ามเอกสาร/ข้าม process ของ build เดียวกันได้); bit 31 = 1 → **dynamic atom** ที่เป็น index ใน `AtomTable` ตัวที่ออกมัน
2. `AtomTable` เป็น value ธรรมดาที่มีเจ้าของชัด: **`Document` หนึ่งตัวถือหนึ่งตาราง** · dynamic atom ทั้งหมดของเอกสารถูกคืนพร้อมกันเมื่อเอกสารถูกทิ้ง — ไม่มี refcount, ไม่มี global state, ไม่มี lock
3. Dynamic atom เทียบกันได้เฉพาะเมื่อมาจากตารางเดียวกัน · กฎการใช้: atom ที่ออกนอก `Document` ต้องเป็น static หรือเดินทางพร้อม `&Document`/`&AtomTable` · การย้าย node ข้ามเอกสาร (`adoptNode`, เฟส 4) intern ชื่อใหม่ในตารางปลายทาง
4. `AtomTable::resolve` กับ atom จากตารางอื่นไม่ panic (คืน `""` + `debug_assert`) — ความผิดพลาดเชิงตรรกะไม่กลายเป็น crash ของ process
5. รายการ static atom โตตามเฟส (CSS property/keyword ในเฟส 2) เพื่อให้ชื่อที่เจอบ่อยไม่ต้องใช้ตาราง dynamic

## Consequences

- (+) `Node` และ side table เป็นข้อมูลธรรมดา; ทิ้งเอกสาร = ทิ้ง `Vec` ไม่กี่ตัว
- (+) ไม่มี lock ในเส้นทาง parse; การวัด allocation เป็น deterministic
- (+) หน่วยความจำของ atom ผูกกับอายุของเอกสาร — ไม่มีการสะสมข้ามหน้า และไม่ต้องมี sweep
- (−) สองเอกสารใน process เดียวกันเก็บชื่อ dynamic ซ้ำกัน (เช่น class เดียวกันของ site เดียวกัน) — ต้นทุนเล็กเทียบกับ DOM และถูกชดเชยด้วยรายการ static ที่โตขึ้น
- (−) ไม่มี type ที่กันการเทียบ atom ข้ามตาราง — พึ่งกฎข้อ 3 และ review; เป็นความเสี่ยงที่บันทึกไว้ใน design doc ของเฟส 1
- (−) Stylesheet ที่แชร์ข้ามเอกสาร (cache ของ `<link>`, เฟส 3+) ต้อง intern ชื่อ selector ใหม่ต่อเอกสารหรือเทียบด้วย string — ทบทวนใน design doc ของเฟส 2 ก่อนออกแบบ selector matching; ถ้าจำเป็นให้ออก ADR ใหม่ที่ supersede ฉบับนี้
- ResinCoreScript (เฟส 4) มี interning ของ property key เป็นของตัวเองอยู่แล้ว ([ADR 0010](0010-resincorescript-constraints.md)); สะพาน DOM ↔ JS แปลงผ่าน string/atom ของเอกสาร

## Alternatives

- **ต่อ process + refcount (ร่างเดิม)** — `Atom` ไม่เป็น `Copy`, ต้นทุน `Drop` ทุก node, ต้องมี lock; ซับซ้อนเกินประโยชน์ที่ได้
- **ต่อ process + ไม่เก็บกวาด** — ง่ายที่สุดแต่รั่วใน process ที่อยู่นาน
- **ต่อ process + เก็บกวาดแบบ mark (ไล่จากทุกเอกสาร)** — ต้องหยุดทุกเอกสารพร้อมกันและรู้จักผู้ถือ atom ทุกชนิด; เป็น GC ตัวที่สองของระบบ
- **Thread-local** — ผูก atom กับ thread; ขัดกับการย้ายงานข้าม thread (parse นอก main thread ในเฟส 3)
