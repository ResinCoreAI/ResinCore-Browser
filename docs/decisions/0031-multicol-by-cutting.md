# 0031 — Multi-column layout: วาง layout เป็นคอลัมน์เดียวแล้วตัด แทนการมี fragmentation engine

- **Status:** Accepted
- **Date:** 2026-12-08
- **Deciders:** ResinCore core team
- **สืบจาก:** [design/layout-m5.md §3](../design/layout-m5.md), [ROADMAP M5.1](../ROADMAP.md)

## Context

CSS Multi-column Layout 1 ต้องการ fragmentation: เนื้อหาไหลจากคอลัมน์หนึ่งไปอีกคอลัมน์ ตัดที่ระหว่างบรรทัดหรือระหว่าง block (CSS Fragmentation 3) และ box ที่ถูกตัดต้องแสดงเป็นหลายชิ้น

geometry pass ของ `resincore-layout` (`flow.rs`) วาง layout แบบ stack ของ frame ที่ไม่ recursion และคิดว่าทุก block container สูงไม่จำกัด ไม่มีแนวคิด "พื้นที่ที่เหลือในคอลัมน์" การเพิ่ม fragmentation แท้ (block/inline/flex/table/grid ต้องหยุดกลางทางและวางต่อในคอลัมน์ถัดไป พร้อม break token) จะกระทบทุก formatting context และเพิ่ม state ใน frame ทุกตัว ในขณะที่หน้าเว็บจริงใช้ multi-column ส่วนใหญ่กับข้อความและรายการธรรมดา

## Decision

1. **วางครั้งเดียวที่ความกว้างคอลัมน์ แล้วตัด:** multi-column container วางเนื้อหาเป็นคอลัมน์เดียวยาวที่ความกว้างคอลัมน์ (`multicol::start`) แล้วตอนจบ (`multicol::finish`) ตัด fragment ที่ได้เป็นคอลัมน์ที่จุดตัดที่อนุญาต (ก่อนบรรทัดหรือก่อน block ที่ไม่มีอะไรคร่อมอยู่) และย้ายแต่ละชิ้นไปที่คอลัมน์ของมัน
2. **block ธรรมดาถูก slice:** block ที่อยู่ใน flow, ไม่ clip, ไม่ positioned, ไม่ใช่ formatting context ชนิดอื่น ถูกทำสำเนาหนึ่งชิ้นต่อคอลัมน์ที่มันคร่อม (`box-decoration-break: slice`) ส่วน box อื่นทั้งหมด (รูป, inline-block, float, table, flex, grid, box ที่ clip) เป็นหน่วยเดียวที่ไม่ถูกตัด
3. **balance ด้วย binary search** บนความสูงคอลัมน์ ใช้ greedy fill เดียวกับ `column-fill: auto`

## Consequences

- (+) ไม่แตะ block/inline/flex/grid/table layout: โค้ดใหม่อยู่ใน `multicol.rs` ไฟล์เดียว บวก hook สองจุดใน `flow.rs`, การบันทึก line box ใน `inline.rs` และหนึ่งเงื่อนไขใน `incremental.rs`
- (+) ต้นทุนเป็นศูนย์สำหรับหน้าที่ไม่มี multi-column (line box ถูกบันทึกเฉพาะเมื่อมี container เปิดอยู่)
- (−) box ที่ไม่ถูกตัด (ตาราง, รูปใหญ่) ที่สูงกว่าคอลัมน์ล้นคอลัมน์แทนที่จะแบ่ง · float ไม่เห็นขอบคอลัมน์ · margin ที่จุดตัดไม่ถูก truncate
- (−) `column-span: all` และ `break-*` ทำไม่ได้โดยตรงในโมเดลนี้ (spanner ต้องวางที่ความกว้างเต็ม): เมื่อจะทำต้องวาง layout เป็นช่วง ๆ ระหว่าง spanner ซึ่งยังเข้ากับการตัดหลังวางได้
- (−) fragment ข้างใน multi-column container ไม่ถูกเก็บเพื่อใช้ซ้ำแบบ incremental (ทั้ง subtree ของ container ยังใช้ซ้ำได้)

## Alternatives

- **Fragmentation engine แท้ (break token แบบ LayoutNG):** ถูกต้องที่สุดและจำเป็นในอนาคตสำหรับการพิมพ์ (M6.4 print/PDF) แต่กระทบทุก formatting context ของ `flow.rs`, `flex`, `grid`, `table` และ incremental layout · ทบทวนเมื่อเริ่ม print
- **วาง layout ใหม่ต่อคอลัมน์ด้วย available height:** ต้องมีการหยุดกลาง layout ซึ่งคือ fragmentation engine เช่นกัน
