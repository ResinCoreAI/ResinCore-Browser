# 0002 — TLS และ crypto: rustls + aws-lc-rs, root store จาก webpki-roots

- **Status:** Accepted — ข้อ 1–2 (crypto provider และ crypto library) เสนอให้แทนด้วย [ADR 0023](0023-pure-rust-crypto.md) (Proposed); ข้อ 3–5 ยังใช้
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team

## Context

แผนแม่บทกำหนดว่า TLS/crypto ห้ามเขียนเอง ให้ใช้ `rustls` กับ `ring` หรือ `aws-lc-rs` ต้องเลือก 3 อย่าง: crypto provider, แหล่ง root certificate, และ library สำหรับงาน crypto อื่นของโปรเจกต์ (ลายเซ็น ed25519 และ SHA-256 ของระบบอัปเดต)

ข้อเท็จจริงที่ใช้ตัดสิน:

- `rustls` 0.23.48 ประกาศ provider `ring` เป็น deprecated โดยให้เหตุผลว่าไม่รองรับอัลกอริทึม post-quantum
- `aws-lc-rs` ให้ hybrid post-quantum key exchange (`X25519MLKEM768`) ซึ่ง server รายใหญ่เริ่มเปิดใช้แล้ว
- ข้อกังวลเดิมต่อ `aws-lc-rs` คือ toolchain บน Windows (cmake, nasm) — ทดสอบบนเครื่องพัฒนา Windows ของโปรเจกต์แล้ว: build ได้โดยไม่ต้องติดตั้ง cmake หรือ nasm (ใช้ object ของ nasm ที่ build ไว้ล่วงหน้า), clean build ประมาณ 37 วินาที
- เฟส 0 ต้องการ: TLS 1.2/1.3 client, ตรวจลายเซ็น ed25519, SHA-256, สร้าง key และลงนามใน `xtask`

## Decision

1. **TLS:** `rustls` (`default-features = false`) กับ crypto provider **`aws-lc-rs`** เปิด TLS 1.2 และ 1.3 · provider ถูกระบุอย่างชัดแจ้งตอนสร้าง `ClientConfig` (ไม่พึ่ง process-default provider)
2. **Crypto library เดียวทั้งโปรเจกต์:** งาน crypto ทั้งหมดนอก TLS — ตรวจลายเซ็น ed25519 และ SHA-256 ใน `resincore-update`, สร้าง key และลงนามใน `xtask` — ใช้ `aws-lc-rs` เช่นกัน ไม่มี crypto library ตัวที่สองใน dependency tree
3. **Root store:** `webpki-roots` (ชุด root ของ Mozilla ที่ compile เข้า binary) ในตอนนี้
4. พิจารณา `rustls-platform-verifier` (ใช้ trust store และ policy ของ OS) ก่อนปิดเฟส 3 ด้วย ADR ใหม่
5. ไม่เปิด feature logging ของ `rustls` ใน release build

## Consequences

- (+) Hybrid post-quantum key exchange ตั้งแต่วันแรก, อยู่บน provider ที่ `rustls` สนับสนุนเป็นหลัก
- (+) Crypto library เดียว: พื้นที่ audit เดียว, advisory ชุดเดียวที่ต้องตาม, ไม่มีโค้ด crypto ซ้ำใน binary
- (+) `webpki-roots` เป็นข้อมูล static: ไม่มี I/O ตอน startup, พฤติกรรมเหมือนกันทุก OS, test ทำซ้ำได้
- (−) `aws-lc-rs` เป็นโค้ด C/assembly ขนาดใหญ่: ต้องมี C compiler ตอน build, เวลา build และขนาด binary มากกว่า `ring` — ขนาด binary ของเฟส 0 วัดได้ 2.6 MB (Windows) และมี gate ใน CI (ดู design/phase-0.md §8)
- (−) การ build บน target ใหม่ (เช่น Windows on ARM, musl) ต้องตรวจว่า `aws-lc-rs` build ได้โดยไม่ต้องมี toolchain เพิ่ม ก่อนเพิ่ม target นั้นใน release matrix
- (−) Root store ที่ฝังมา **ไม่เห็น CA ที่องค์กรติดตั้งเอง** (proxy ตรวจ TLS ในบริษัท/สถานศึกษา) และ **อัปเดตได้ผ่านการออก release ใหม่เท่านั้น** — การถอน CA ต้องรอ release ของ ResinCore Browser จึงต้องอัปเดต `webpki-roots` ทุก release (ตรวจด้วย `cargo-deny`/`cargo-audit`)
- (−) ไม่มีการตรวจ revocation (OCSP/CRL) ในเฟส 0 — บันทึกเป็นช่องว่างที่รู้ ทบทวนพร้อม platform verifier
- `aws-lc-rs` มี `unsafe`/FFI ภายใน: เป็นข้อยกเว้นที่แผนอนุญาตโดยชัดแจ้ง ([ADR 0011](0011-dependency-and-unsafe-policy.md))

## Alternatives

- **`ring` เป็น provider** — ปฏิเสธ: provider นี้ถูก `rustls` ประกาศ deprecated, ไม่มี post-quantum key exchange · ข้อดีเดิม (build ง่ายบน Windows, binary เล็กกว่า) ไม่ชี้ขาดอีกต่อไปเมื่อยืนยันแล้วว่า `aws-lc-rs` build ได้โดยไม่มี cmake/nasm
- **`rustls` + `aws-lc-rs` สำหรับ TLS แต่ `ring` สำหรับ ed25519/SHA-256** — ปฏิเสธ: crypto library สองตัวใน binary เดียว เพิ่มพื้นที่ audit และขนาดโดยไม่มีประโยชน์
- **`rustls-platform-verifier` ตั้งแต่ตอนนี้** — เลื่อน: เพิ่ม FFI ราย OS และพฤติกรรมที่ต่างกันต่อเครื่องในเฟสที่ยังไม่มีผู้ใช้จริง · ต้องกลับมาตัดสินก่อนมีผู้ใช้ในองค์กร
- **`native-tls`/OpenSSL/SChannel** — ขัดกับแผน (ต้องเป็น `rustls`) และพฤติกรรมต่างกันต่อ OS
- **เขียน TLS เอง** — ห้ามโดยแผน
