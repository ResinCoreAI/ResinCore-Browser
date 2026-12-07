# 0011 — นโยบาย dependency และ `unsafe`

- **Status:** Accepted
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team

## Context

แผนแม่บทให้รายการข้อยกเว้นของ crate ภายนอก (TLS/crypto, `winit`, `wgpu`, image codec) และรายการ crate ที่ใช้ `unsafe` ได้ (`resincore-gfx`, `resincore-sandbox`, `resincore-ipc`) แต่ไม่มีเกณฑ์สำหรับกรณีที่ไม่อยู่ในรายการ และ `unsafe` ส่วนใหญ่ของ binary จริงจะอยู่ใน dependency ไม่ใช่ในโค้ดของเรา

## Decision

### A. การแบ่งประเภทโค้ด

| ประเภท | ตัวอย่าง | crate ภายนอก |
|---|---|---|
| **Engine หลัก** (non-negotiable ข้อ 1) | URL, HTML, DOM, CSS, layout, text shaping/segmentation, paint, rasterizer, JS, HTTP protocol, IPC format | **ห้าม** — เขียนเอง (อนุญาตเฉพาะ `std`/`core`/`alloc`) |
| **ข้อยกเว้นที่แผนระบุ** | `rustls` + `aws-lc-rs` (เสนอให้แทนด้วย RustCrypto/dalek ใน [ADR 0023](0023-pure-rust-crypto.md)), `webpki-roots`, `winit`, `wgpu`, `png`/`zune-jpeg`/`image-webp` | อนุญาต |
| **ขอบของ OS** | FFI (`windows-sys`, `libc`), การ present ของหน้าต่าง, keychain, accessibility bridge | อนุญาตผ่าน ADR ราย crate; ห่อไว้ใน `resincore-platform`/`resincore-sandbox` |
| **Codec/ข้อมูล** | decompression ([ADR 0009](0009-compression-codecs.md)), ตาราง Unicode (สร้างเองจากไฟล์ข้อมูล), Public Suffix List, dictionary ไทย | ข้อมูล: สร้างด้วย `xtask`; codec: ADR |
| **รูปแบบที่เชื่อถือได้นอก engine** | `serde_json` ([ADR 0005](0005-serde-json-scope.md)) | อนุญาตในขอบเขตที่ ADR ระบุ |
| **เครื่องมือ build/test** | `xtask`, dev-dependency, fuzz harness | ผ่อนปรน แต่ยังผ่าน `cargo-deny` |

### B. เกณฑ์เพิ่ม dependency ใด ๆ (ต้องตอบได้ทุกข้อใน PR)

1. ไม่ใช่ engine หลักตามตาราง A
2. มี ADR หรืออยู่ใต้ ADR ที่มีอยู่
3. License ของ dependency เข้ากับ license ของ ResinCore Browser คือ `AGPL-3.0-only` และอยู่ในรายการ allow ของ `deny.toml` (ตรวจด้วย `cargo-deny`)
4. Dependency แบบ transitive ที่เพิ่มมา: รายการและจำนวนอยู่ใน PR
5. ผลต่อขนาด binary, เวลา build, และ startup ถูกวัด
6. ไม่ต้องการ toolchain เพิ่มบนเครื่องนักพัฒนา (เช่น cmake, nasm, Perl) — ถ้าต้องการ ต้องมีเหตุผลใน ADR
7. มีแผนถอด/แทนที่ถ้า crate ถูกทิ้ง (ห่อไว้หลัง interface ของเรา)

### C. `unsafe`

1. ค่า workspace: `unsafe_code = "forbid"`
2. Crate ที่ยกเว้นได้ (ไม่รับ lint ของ workspace ในข้อนี้ และประกาศ `#![deny(unsafe_op_in_unsafe_fn)]`): `resincore-ipc`, `resincore-sandbox`, `resincore-gfx`, `resincore-platform` · เพิ่มรายการได้ด้วยการแก้ ADR นี้เท่านั้น
   - แก้ 2026-12-07 ([ADR 0021](0021-browser-renderer-contract.md)): `resincore-ipc` **ไม่ใช้** ข้อยกเว้นนี้ — เป็น `forbid` เหมือน engine; FFI ของ transport และ shared memory อยู่ใน `resincore-platform`
   - เพิ่ม 2026-12-06 ([ADR 0015](0015-external-data-and-test-crates.md)): `resincore-testutil` เฉพาะ module `alloc` (counting allocator ที่ห่อ `System`) — crate นี้เป็นเครื่องมือ test/วัดผล ห้ามอยู่ใน dependency ปกติของ binary ที่แจก (ตรวจใน `cargo xtask ci`)
3. ใน crate ยกเว้น: `unsafe` อยู่ใน module ที่ตั้งชื่อชัด (`ffi`, `simd`, `shm`), ทุก block มี `// SAFETY:` ที่อธิบาย invariant, มี safe wrapper ที่เป็นทางเดียวที่ crate อื่นใช้, PR ที่แตะ module เหล่านี้ต้องมี review แยก
4. Engine หลักทั้งหมด **ไม่มี `unsafe`** รวม `resincore-script` ([ADR 0010](0010-resincorescript-constraints.md)) และ `resincore-text` — การ map ไฟล์ฟอนต์ทำใน `resincore-platform` แล้วส่งเป็น `&[u8]`
5. รายงานจำนวน `unsafe` ใน dependency tree (เครื่องมือประเภท `cargo-geiger`) ถูกสร้างทุก release เพื่อให้เห็นแนวโน้ม — เป็นข้อมูล ไม่ใช่ gate

### D. Supply chain

- `Cargo.lock` ถูก commit; อัปเดต dependency เป็น PR แยกพร้อม diff ของ lockfile ที่ถูกอ่าน
- CI: `cargo-deny` (advisories, licenses, bans, sources — อนุญาตเฉพาะ crates.io), `cargo-audit`
- GitHub Actions ของ third party pin ด้วย commit SHA เต็ม
- ไม่มี `build.rs` ที่ดาวน์โหลดจากเครือข่ายในโค้ดของเรา; ตารางที่สร้างจากข้อมูลภายนอกถูก commit พร้อม hash ของไฟล์ต้นทาง

## Consequences

- (+) เส้น "engine เอง" ตรวจได้ด้วยเครื่อง (`cargo-deny` ต่อ crate) ไม่ใช่ด้วยความจำ
- (+) พื้นที่ `unsafe` ของเราเองเล็กและรวมศูนย์
- (−) งานมากขึ้นทุกครั้งที่อยากเพิ่ม crate — เป็นความตั้งใจ
- (−) `unsafe` ใน `aws-lc-rs`, `winit`, `wgpu`, และ driver ยังอยู่นอกการควบคุม: ลดด้วย sandbox, lean mode ที่ไม่โหลด `wgpu`, และการอัปเดตตาม advisory

## Alternatives

- **ห้าม dependency ทั้งหมด** — ขัดกับข้อยกเว้นที่แผนกำหนดเอง (crypto ที่เขียนเองคือช่องโหว่)
- **ไม่มีเกณฑ์ ตัดสินเป็นกรณี** — dependency จะสะสมและเส้น non-negotiable ข้อ 1 จะเลือน
- **อนุญาต `unsafe` ทุก crate ถ้ามี `// SAFETY:`** — เสียการรับประกันเชิงโครงสร้างว่า parser/engine ไม่มี memory corruption
