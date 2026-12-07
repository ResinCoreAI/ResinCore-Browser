# 0001 — Workspace layout: สร้าง crate เมื่อเฟสของมันเริ่ม

- **Status:** Accepted
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team

## Context

ร่างแรกของแผนแม่บทวาง workspace ที่มี crate ครบ 13 ตัว (`resincore-html`, `resincore-css`, `resincore-layout`, `resincore-script` ฯลฯ) ตั้งแต่วันแรก ถ้าสร้างตามนั้น จะมี crate เปล่าที่มีแต่ stub จำนวนมากในเฟส 0

ปัญหาของ crate เปล่า:

- ชื่อและขอบเขตของ crate ถูกตรึงก่อนมี design doc ของเฟสนั้น (ขัดกับกฎ "เขียน design doc ก่อนโค้ดของเฟส")
- ทุก crate เพิ่มเวลา build, เวลา CI, และพื้นที่ที่ clippy/doc ต้องผ่าน โดยไม่มีคุณค่า
- repo สาธารณะที่เต็มไปด้วย stub ทำให้คนอ่านเข้าใจผิดว่ามีอะไรทำงานได้แล้วบ้าง
- กราฟ dependency ระหว่าง crate ที่ยังไม่มีโค้ดเป็นการเดา

## Decision

1. Crate ถูกสร้าง **เมื่อเฟสที่ใช้มันเริ่ม** และหลังจาก design doc ของเฟสนั้นถูก merge แล้ว
2. เฟส 0 มีสมาชิก workspace เท่านี้:
   - `crates/resincore-url` — WHATWG URL parser
   - `crates/resincore-net` — HTTP/1.1 client บน `rustls`
   - `crates/resincore-update` — ระบบอัปเดต
   - `apps/resincore-shell` — binary ชื่อ `resincore` (ตอนนี้เป็น CLI, ภายหลังเป็น browser และ process ลูกทุกบทบาท)
   - `xtask` — งาน automation ของ repo (`keygen`, `sign-manifest`, benchmark, codegen ภายหลัง)
3. โฟลเดอร์ระดับบน: `docs/`, `fuzz/` (workspace แยกของ `cargo-fuzz`, ไม่อยู่ใน `members`), `benches/`, `tests/`
4. ค่ากลางอยู่ที่ `[workspace.package]`, `[workspace.dependencies]`, `[workspace.lints]` — crate สมาชิกใช้ `workspace = true`
5. `default-members = ["apps/resincore-shell"]` เพื่อให้ `cargo run`/`cargo build` ได้ binary `resincore`
6. รายการ crate เป้าหมายและเฟสที่จะเกิดอยู่ใน [ARCHITECTURE §15](../ARCHITECTURE.md#15-workspace-และขอบเขต-crate) เป็นแผน ไม่ใช่ข้อผูกมัด — design doc ของเฟสปรับได้

## Consequences

- (+) เฟส 0 build เร็ว, CI สั้น, ทุกบรรทัดใน repo คือโค้ดที่ทำงานจริง
- (+) ขอบเขต crate ถูกตัดสินตอนที่เข้าใจปัญหาแล้ว
- (−) การเพิ่ม crate ทีหลังต้องแก้ `Cargo.toml` ของ workspace และ CI ทุกครั้ง (งานเล็ก)
- (−) โค้ดที่ควรอยู่ใน `resincore-common` แต่จำเป็นตั้งแต่เฟส 0 จะอยู่ใน crate ที่ใช้ไปก่อน แล้วย้ายเมื่อ `resincore-common` เกิดในเฟส 1 — ยอมรับการย้ายนี้
- Binary เดียว (`resincore`) รับทุกบทบาท เป็นฐานของ process model ใน [ADR 0008](0008-lean-process-model-and-software-first-rendering.md)

## Alternatives

- **สร้าง stub ครบทุก crate ตามร่างแรก** — ปฏิเสธด้วยเหตุผลใน Context
- **Crate เดียวแล้วค่อยแตก** — build แบบ incremental ช้าลงเมื่อโต, ขอบเขต `unsafe` และ dependency ต่อ crate บังคับไม่ได้, fuzz target ผูกกับทั้งก้อน
- **Repo แยกต่อ component** — เพิ่มภาระ versioning โดยไม่มีผู้ใช้ภายนอกของ crate ใด ๆ ในตอนนี้
