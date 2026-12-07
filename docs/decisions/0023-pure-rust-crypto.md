# 0023 — Crypto แบบ Rust ล้วน: เลิกใช้ `aws-lc-rs`, crypto provider ของ rustls บน RustCrypto

- **Status:** Proposed
- **Date:** 2026-12-08
- **Deciders:** ResinCore core team (รอเจ้าของโปรเจกต์ — ดู "คำถามถึงเจ้าของ" ท้ายเอกสาร)
- **แทน:** [ADR 0002](0002-tls-rustls-aws-lc-rs.md) ข้อ 1–2 (crypto provider และ crypto library) · ข้อ 3–5 ของ 0002 (root store, platform verifier, logging) ยังใช้
- **เกี่ยวข้อง:** [ADR 0004](0004-auto-update-github-releases.md), [ADR 0011](0011-dependency-and-unsafe-policy.md), [ADR 0020](0020-phase-3-dependencies.md)

## Context

เจ้าของโปรเจกต์ต้องการให้ ResinCore Browser เป็น Rust ล้วน ตรวจ `Cargo.lock` ของ 0.2.0-beta.1 แล้ว
โค้ดที่ไม่ใช่ Rust ที่ถูก compile มีแหล่งเดียว: **`aws-lc-sys`** (C + assembly, build ด้วย `cc`/`cmake`)
ที่มากับ `aws-lc-rs` ซึ่งใช้ใน 3 ที่

1. `resincore-net`: crypto provider ของ `rustls` (TLS 1.2/1.3, hybrid post-quantum `X25519MLKEM768`)
2. `resincore-update`: ตรวจลายเซ็น ed25519 ของ manifest และ SHA-256 ของไฟล์ที่ดาวน์โหลด
3. `xtask`: `keygen`, `pubkey`, `sign-manifest` (ed25519) และ SHA-256 ของ `gen`

ส่วนอื่นของ graph ที่ดูเหมือน "native" ไม่ใช่โค้ด C ที่เรา compile: `windows-sys`, `libc`, `objc2*`,
`core-foundation-sys`, `wayland-sys`, `linux-raw-sys` เป็น declaration ของ API ของ OS ใน Rust ·
`ring` อยู่ใน `Cargo.lock` (optional dependency ของ `rustls-webpki`) แต่ไม่ถูก build ใน target ใด ·
`wayland-backend` มี `cc` เป็น build-dependency แต่เรียกเฉพาะเมื่อเปิด feature `log` (เราไม่เปิด) ·
`android-activity` compile C เฉพาะ Android ซึ่งไม่ใช่ target ของ release

ข้อบังคับ: ลายเซ็นของระบบอัปเดตต้องเข้ากันทุก byte — key ใน `keys.rs`, secret
`RESINCORE_UPDATE_SIGNING_KEY` (PKCS#8 ที่ `aws-lc-rs` สร้าง) และ manifest ที่ลงนามไปแล้วต้องใช้ได้เหมือนเดิม

## Decision

### 1. TLS: crypto provider ของเราเองใน `resincore-net/src/crypto` บน RustCrypto + dalek

`rustls` 0.23 (`default-features = false`, `std` + `tls12`) ไม่เปลี่ยน — record layer, state machine,
การตรวจ certificate (`rustls-webpki`) และ `webpki-roots` เหมือนเดิม เปลี่ยนเฉพาะ `CryptoProvider`
เป็นโค้ดเชื่อมราว 900 บรรทัด (`aead.rs`, `hash.rs`, `kx.rs`, `verify.rs`) ที่เรียก primitive จาก crate:

| งาน | Crate | หมายเหตุ |
|---|---|---|
| AES-128/256-GCM | `aes-gcm` 0.11.1 (`aes` 0.9.4, `ghash` 0.6) | AES-NI/CLMUL เลือกตอนรัน, fallback แบบ bitsliced constant-time |
| ChaCha20-Poly1305 | `chacha20poly1305` 0.11.0 | AVX2 เลือกตอนรัน |
| SHA-256/384/512, HMAC | `sha2` 0.11.3, `hmac` 0.13.0 | HKDF (1.3) และ PRF (1.2) ใช้ `HkdfUsingHmac`/`PrfUsingHmac` ของ rustls |
| X25519 | `x25519-dalek` 3.0.0 (`curve25519-dalek` 5.1) | ปฏิเสธ shared secret ที่เป็นศูนย์ทั้งหมด (RFC 8446 §7.4.2) |
| P-256 / P-384 ECDH + ECDSA verify | `p256`/`p384` 0.14.0, `ecdsa` 0.17.0 | ECDHE รับเฉพาะจุดแบบ uncompressed (RFC 8446 §4.2.8.2) |
| ML-KEM-768 | `ml-kem` 0.3.4 (FIPS 203) | สำหรับ hybrid `X25519MLKEM768` (draft-ietf-tls-ecdhe-mlkem) |
| Ed25519 verify | `ed25519-dalek` 3.0.0 | |
| RSA PKCS#1 v1.5 / PSS verify | `rsa` 0.10.0 (`crypto-bigint` 0.7) | **ตรวจลายเซ็นอย่างเดียว** (ข้อมูลสาธารณะ) · modulus 2048–8192 bit เหมือน webpki |
| สุ่ม | `getrandom` 0.4.4 | CSPRNG ของ OS |

สิ่งที่ provider ให้ — **เท่ากับ `aws-lc-rs` provider เดิมทุกข้อ ยกเว้นที่ระบุ:**

- TLS 1.3: `AES_256_GCM_SHA384`, `AES_128_GCM_SHA256`, `CHACHA20_POLY1305_SHA256` · TLS 1.2: ECDHE-ECDSA/ECDHE-RSA × AES-256-GCM/AES-128-GCM/ChaCha20-Poly1305 — ลำดับเดิม
- Key exchange ลำดับเดิม: **`X25519MLKEM768`** (post-quantum, เสนอเป็นอันดับแรก), `secp384r1`, `X25519`, `secp256r1` ·
  hybrid share ส่ง X25519 component ให้ใช้แยกได้ (server ที่ไม่มี PQ ตอบ X25519 ได้โดยไม่ต้อง HelloRetryRequest)
- ตรวจลายเซ็น: ECDSA P-256/P-384 × SHA-256/384/512, Ed25519, RSA PKCS#1 v1.5 (รวมแบบไม่มี NULL parameter) และ RSA-PSS × SHA-256/384/512
- **ไม่มีแล้ว:** ECDSA **P-521** และ **ML-DSA** ในการตรวจ certificate (`aws-lc-rs` มี) — ไม่มี root ใน `webpki-roots` ที่ใช้ทั้งสองแบบ
  และ Chrome ไม่รับ P-521 ใน TLS เช่นกัน · ไม่มี `MLKEM768`/`MLKEM1024` แบบเดี่ยวและ `SECP256R1MLKEM768` (ไม่อยู่ใน default ของ `aws-lc-rs` อยู่แล้ว)
- ไม่มี private-key signing (`KeyProvider` ปฏิเสธทุก key): browser ไม่ส่ง client certificate · ไม่มี QUIC (`quic: None`) เพราะเรายังไม่มี HTTP/3

### 2. ระบบอัปเดตและ `xtask`: `ed25519-dalek` + `sha2`

- `resincore-update`: ตรวจลายเซ็นด้วย `ed25519-dalek` (`VerifyingKey::verify`: RFC 8032 แบบ cofactorless, บังคับ `S` canonical — เงื่อนไขเดียวกับ BoringSSL/`aws-lc-rs`), SHA-256 ด้วย `sha2`
- `xtask keygen` เขียน PKCS#8 v2 ขนาด 83 byte **layout เดียวกับ `Ed25519KeyPair::generate_pkcs8` ของ `aws-lc-rs`** · `sign-manifest`/`pubkey` อ่านได้ทั้ง v1 และ v2 และปฏิเสธ v2 ที่ public key ไม่ตรงกับ seed
- ed25519 เป็น deterministic: key + manifest เดิม → ลายเซ็นเดิม **ทุก byte**

หลักฐานความเข้ากันได้ (commit แรกของ branch นี้ บันทึก fixture ก่อนเปลี่ยนโค้ด):
`crates/resincore-update/tests/fixtures/aws-lc-signed/` คือ manifest, key ทดสอบ 2 ตัว (PKCS#8 v2 จาก `generate_pkcs8` และ v1
จาก `generate_pkcs8v1`), ลายเซ็น และ SHA-256 ที่ **`aws-lc-rs` 1.19.0 สร้าง** แล้วตรวจด้วย

- `resincore-update/tests/signature_compat.rs`: manifest ที่ลงนามด้วยโค้ดเดิมผ่าน `verify_and_parse` ใหม่, ปฏิเสธเมื่อ byte หรือ key ผิด, SHA-256 ตรงกับของเดิม, key ใน `keys.rs` ทั้งสองตัว decode เป็นจุด ed25519 ได้
- `xtask/src/signing.rs` (test): key เดิมโหลดได้และ **ลงนามได้ byte เดียวกับลายเซ็นเดิม**, `to_pkcs8_der` ของ key เดิมได้ byte เดิม 83 byte, key ใหม่จาก `keygen` มี header เดียวกัน

### 3. กันไม่ให้ถอยกลับ

- `cargo xtask c-free` (อยู่ใน `cargo xtask ci` และ job `lint` ของ CI): resolve graph ของ `resincore-shell`
  (normal + build) และของทั้ง workspace (รวม dev) **สำหรับทั้ง 6 target ของ release** แล้วล้มเมื่อมี crate ที่
  เรียก C toolchain ใน build script (`cc`, `cmake`, `cxx-build`, `nasm-rs`, `autotools`, `bindgen`) หรือ crate ที่รู้ว่า
  bundle C/assembly (`aws-lc-sys`, `ring`, `openssl-sys`, ...) · ข้อยกเว้นแบบมีเงื่อนไข: `wayland-backend` ผ่านได้
  เฉพาะเมื่อ feature `log` ปิด · ทดลองแล้ว: เพิ่ม `ring` ใน `resincore-net` → ล้มทุก target
- `deny.toml` ban `aws-lc-rs`, `aws-lc-sys`, `ring`, `openssl-sys`
- README ไม่ต้องมี C compiler อีกแล้ว

### 4. Dependency สำหรับทดสอบเท่านั้น: `rustls-graviola` 0.4.6

provider ของเราเป็น client อย่างเดียว test server (`tests/service.rs`, `tests/tls_matrix.rs`) และ benchmark จึงใช้
`rustls-graviola` (Rust ล้วน + `asm!` ที่ผ่าน formal verification จาก s2n-bignum, ไม่มี `build.rs`) เป็นฝั่ง server
— ได้ทดสอบ interop กับ implementation อิสระไปด้วย · เป็น `dev-dependencies` ไม่อยู่ใน binary

## ผลทดสอบ

- `tests/tls_matrix.rs`: handshake ในหน่วยความจำทุกชุด suite × key exchange × certificate (ECDSA P-256, P-384,
  RSA-2048, Ed25519 ผ่าน chain ไปยัง CA ทดสอบใน `tests/data/pki/`) ทั้ง TLS 1.2 และ 1.3 · default ต่อได้ TLS 1.3 +
  `X25519MLKEM768` · server ที่ไม่มี PQ ได้ X25519 โดยไม่ retry · server ที่มีแค่ P-256/P-384 ได้ผ่าน HelloRetryRequest · CA ผิด → `InvalidCertificate`
- `tests/signatures.rs`: known-answer test ของทุก algorithm ตรวจลายเซ็น (vector จาก OpenSSL 3.5) รวม hash/padding
  ที่ handshake ไปไม่ถึง, การปฏิเสธเมื่อ message/ลายเซ็น/key ผิด, RSA 1024 bit ถูกปฏิเสธ, EC key แบบ compressed
- `crypto::kx` unit test: ทุก group ฝั่ง client/server ได้ secret เดียวกัน, ขนาด share ถูก (1216/1120 byte สำหรับ hybrid), share เสียถูกปฏิเสธ
- เว็บจริง: เทียบ `resincore fetch` ของ build ก่อน/หลังบนเครื่องเดียวกัน (2026-12-08) — ผลเหมือนกันทุกเว็บ
  - Cloudflare `/cdn-cgi/trace` รายงาน `kex=X25519MLKEM768` ทั้งสอง build → **post-quantum ใช้งานจริง** · Cloudflare และ Hetzner เลือก `TLS13_AES_256_GCM_SHA384`
  - ต่อได้: google.com, github.com, wikipedia.org, microsoft.com, example.com และ badssl.com: `sha256`, `rsa2048`, `rsa4096`, `ecc256`, `ecc384`, `tls-v1-2`
  - ปฏิเสธถูกต้อง: `expired`, `wrong.host`, `self-signed`, `untrusted-root`, `incomplete-chain` · ไม่มี suite เก่า: `tls-v1-0`, `dh2048`, `rc4`, `3des`, `null`, `cbc` → handshake error
  - `sha384`/`sha512`/`rsa8192` ของ badssl หมดอายุ — ล้มเหมือนกันทั้งสอง build
  - 300 handshake ใหม่ติดกันกับ Cloudflare ผ่านทั้งหมด
  - ดาวน์โหลดยาว: บนเครื่องนี้มี `DecryptError` กลางทางราว 1 ครั้งต่อ 1–2 GB **ทั้ง provider ใหม่และ `aws-lc-rs`** (Hetzner 1 GB × 4: ใหม่ล้ม 2, `aws-lc-rs` ล้ม 1) → ข้อมูลเสียระหว่างทาง ซึ่ง TLS ตรวจเจอตามหน้าที่ ไม่ใช่ bug ของ provider ·
    ยืนยันแยกด้วย differential test กับ AEAD ของ `graviola`: 2.4 ล้าน record ขนาดสุ่ม + 1.2 ล้าน record เต็ม 16 KiB ต่อ key เดียว (nonce = IV ⊕ seq แบบ TLS 1.3) รวม ~40 GB ไม่ต่างแม้ byte เดียว
- `tests/tls_matrix.rs` เพิ่ม: bulk transfer ทุกขนาด record ทุก suite พร้อม KeyUpdate ของ TLS 1.3 ทั้งสองทิศ และ 200 handshake ต่อ group (`RESINCORE_HANDSHAKE_ROUNDS` เพิ่มได้; ทดสอบแล้ว 3000 ต่อ group)

## ประสิทธิภาพ (Windows 11, x86_64, release)

วัดด้วย `cargo run --release -p resincore-net --example tls_bench` · "ก่อน" = build ที่ `7c088a0` (`aws-lc-rs` 1.19.0 ทั้ง client
และ server) · "หลัง" = provider ใหม่เป็น client, `rustls-graviola` เป็น server · ตัวเลขคือ **เวลาฝั่ง client อย่างเดียว** (median ของ 3
รอบที่รันสลับ ก่อน/หลัง ในเครื่องเดียวกันซึ่งมี build อื่นรันพร้อมกัน จึงคลาดได้ราว ±10%) · handshake = TLS 1.3 เต็ม (ไม่ resume)
รวมการตรวจ chain 1 ชั้น

| Handshake (group / certificate) | ก่อน (`aws-lc-rs`) | หลัง (RustCrypto) | |
|---|---:|---:|---|
| X25519MLKEM768 / ECDSA P-256 (**ค่า default**) | 441 µs | 552 µs | +25% |
| X25519 / ECDSA P-256 | 330 µs | 398 µs | +21% |
| secp256r1 / ECDSA P-256 | 186 µs | 638 µs | ×3.4 |
| secp384r1 / ECDSA P-256 | 2113 µs | 1443 µs | −32% |
| X25519 / ECDSA P-384 | 3210 µs | 1268 µs | −60% |
| X25519 / RSA-2048 | 275 µs | 209 µs | −24% |
| X25519 / Ed25519 | 577 µs | 130 µs | −77% |

| ถอดรหัสข้อมูล (record 16 KiB, ในหน่วยความจำ) | ก่อน | หลัง | |
|---|---:|---:|---|
| TLS 1.3 AES-128-GCM | 4033 MB/s | 2713 MB/s | −33% |
| TLS 1.3 AES-256-GCM (Cloudflare เลือกตัวนี้) | 3636 MB/s | 2625 MB/s | −28% |
| TLS 1.3 ChaCha20-Poly1305 | 1840 MB/s | 1089 MB/s | −41% |

ดาวน์โหลดจริง (`resincore fetch https://speed.cloudflare.com/__down?bytes=50000000`, 6 รอบสลับกัน): ก่อน median 12.8 MB/s
(5.5–54.7), หลัง median 32.5 MB/s (8.3–63.2) — **ถูกจำกัดด้วยเครือข่าย** แกว่งมากกว่าความต่างของ CPU · เพดาน CPU ของการถอดรหัส
(>2.6 GB/s ต่อ core) สูงกว่าเครือข่ายใด ๆ ที่ browser จะเจอหลายสิบเท่า จึงไม่กระทบความเร็วดาวน์โหลดในทางปฏิบัติ

ข้อสังเกต: ตัวเลข "ก่อน" ที่ช้าผิดปกติ (P-384, Ed25519, X25519) มาจาก `aws-lc-sys` บน Windows ที่ build โดยไม่มี NASM จึงใช้โค้ด C แทน
assembly — บน Linux/macOS `aws-lc` น่าจะเร็วกว่านี้ · ที่ช้าลงจริงคือ P-256 (ไม่มี assembly ใน `p256`) และ AEAD (`aes-gcm` ใช้ AES-NI/CLMUL
แต่ไม่ stitch แบบ AVX2/VAES) · handshake default ช้าลง ~0.1 ms ต่อการเชื่อมต่อใหม่ ซึ่งเล็กกว่า RTT ของเครือข่ายมาก

## Consequences

- (+) **ทั้ง workspace build ด้วย `rustc` อย่างเดียว** ทุก target (ไม่ต้องมี MSVC Build Tools/clang/cmake/nasm สำหรับ crypto อีก;
  linker ของแต่ละ OS ยังต้องมีตามปกติ) · cross-compile และ target ใหม่ไม่ติดที่ `aws-lc-sys` อีก
- (+) post-quantum key exchange ยังอยู่ (`X25519MLKEM768` อันดับแรก)
- (+) `unsafe` ของ crypto ลดลงมาก: `aws-lc-rs` คือ FFI เข้าโค้ด C หลายแสนบรรทัด · RustCrypto ใช้ `unsafe` เฉพาะ intrinsic ของ CPU (AES-NI, CLMUL, AVX2)
- (+) ระบบอัปเดตเข้ากันกับ key, secret และ manifest เดิมทุก byte (มี test)
- (−) **การ audit อ่อนกว่า:** `aws-lc` เป็น fork ของ BoringSSL ที่ AWS ดูแล มีรุ่น FIPS 140-3 และบางส่วนพิสูจน์แบบ formal ·
  ฝั่ง RustCrypto ตามที่ README ของแต่ละ crate ระบุ: `aes-gcm`, `aes`, `ghash`, `chacha20poly1305` ผ่าน audit ของ NCC Group
  (ไม่มี finding สำคัญ; รุ่นเก่ากว่าที่ใช้), `crypto-bigint` ผ่าน audit ของ NCC Group (โค้ด "diverged significantly" หลัง audit),
  `rsa` เคยถูก audit แต่ "diverged significantly" และแก้ปัญหาความปลอดภัยหลายข้อใน 0.10 (รวม RUSTSEC-2023-0071 Marvin) ·
  **`p256`, `p384`, `ecdsa` และ `ml-kem` ไม่เคยผ่าน audit อิสระ** (README เขียนไว้ชัด) · dalek (`curve25519-dalek`) ใช้แพร่หลายและมี audit สาธารณะของรุ่นเก่า
- (−) ความเสี่ยงที่ลดลงตามการใช้งาน: RSA และ ECDSA เราใช้แค่ **ตรวจ** ลายเซ็น (ข้อมูลสาธารณะ — side channel ด้านเวลาไม่ทำให้ secret รั่ว) ·
  ความลับที่ provider ถือคือ scalar ของ ECDHE/X25519, decapsulation key ของ ML-KEM, key ของ AEAD และ HMAC — ทั้งหมดออกแบบให้ constant-time
- (−) `rsa` ตรวจลายเซ็นด้วย `BoxedUint` ทั่วไป ไม่มี assembly ของ Montgomery — ช้ากว่า `aws-lc` (ดูตาราง) แต่เป็นงานครั้งเดียวต่อ certificate
- (−) dependency ใน graph ของ `resincore-shell` (รวม 6 target) เพิ่ม 64 crate และเอาออก 7 (`aws-lc-rs`, `aws-lc-sys`, `cmake`, `dunce`, `fs_extra`, `jobserver`, `untrusted` 0.7; `getrandom` ขยับ 0.4.3→0.4.4) · ทั้ง workspace เพิ่ม 66 (รวม `graviola`/`rustls-graviola` ที่เป็น dev) — รายละเอียดใน [ADR 0020](0020-phase-3-dependencies.md) · license MIT/Apache-2.0 หรือ BSD-3-Clause (dalek), ผ่าน `cargo deny`
  และ `cargo audit` · ส่วนใหญ่เป็น crate เล็กของ RustCrypto (trait, array, encoding) ที่ต้องอัปเดตพร้อมกันเป็นชุด
- (−) MSRV ขึ้นจาก 1.85 เป็น **1.89**: `rsa`/`crypto-bigint`/`ml-kem` ต้องการ 1.87, `sha2` 0.11.3 ต้องการ 1.88, `graviola` (dev) ต้องการ 1.89 · MSRV ใหม่ทำให้ clippy เปิด lint สไตล์ 3 ตัว (`collapsible_if` แบบ let-chain, `chunks_exact_to_as_chunks`, `manual_is_multiple_of`) ที่ติด ~40 จุดในโค้ดเดิม — ตอนนี้ `allow` ไว้ใน `[workspace.lints.clippy]` (และ 4 crate ที่ตั้ง lint เอง) แล้วแก้แยกเป็นงานกลไกภายหลัง เพื่อไม่ให้ branch นี้แตะ ~85 ไฟล์ที่ไม่เกี่ยวกับ crypto
- (−) โค้ดเชื่อม provider ~900 บรรทัดเป็นของเราเอง — ต้องดูแลเมื่อ `rustls` เปลี่ยน trait (0.24) · ลดความเสี่ยงด้วย test matrix ข้างบน

## Alternatives

- **คง `aws-lc-rs`** — ขัดกับเป้า Rust ล้วน และต้องมี C compiler ทุก target
- **`rustls-rustcrypto` 0.1.0-pre.0** (RustCrypto/rustls-rustcrypto) — ใช้ crate ชุดเดียวกับที่เราเลือก แต่เป็น pre-release, ไม่มี ML-KEM/
  `X25519MLKEM768` (ต้องเขียนเพิ่มเองอยู่ดี), มี signing ฝั่ง server ที่เราไม่ใช้, และ `extract_keys` ของ AES-128-GCM คืนชนิดผิด
  (`Aes256Gcm`) — สัญญาณว่ายังไม่พร้อม · เขียนเองเฉพาะส่วนที่ใช้ เล็กกว่าและตรวจได้
- **`rustls-graviola` 0.4.6 เป็น provider ของ browser** — เร็ว, มี `X25519MLKEM768`, ใช้ assembly ที่พิสูจน์แบบ formal จาก s2n-bignum (ผ่าน `asm!`
  จึงไม่ต้องมี assembler) · แต่ **panic บน x86_64 ที่ไม่มี AVX2/ADX/BMI** (CPU ก่อนราวปี 2014 และ Atom/Celeron/Pentium Silver รุ่นใหม่บางรุ่น)
  และ aarch64 ที่ไม่มี `aes`/`sha2`/`pmull` · ผู้เขียนระบุว่า "very new, exercise due caution" · ถ้าใช้ต้องมี provider สำรองสำหรับ CPU เก่า = crypto สองชุดใน binary
  → ใช้เป็น test server เท่านั้น · ทบทวนใหม่ได้เมื่อมี generic fallback
- **`libcrux-ml-kem`** (Cryspen, พิสูจน์ด้วย hax/F*) แทน `ml-kem` — ได้ความมั่นใจด้าน correctness/constant-time สูงกว่า แต่เป็นรุ่น 0.0.x และดึง crate อีกชุด
  (`libcrux-*`, `hax-lib`) · เปลี่ยนได้ภายใน `kx.rs` ไฟล์เดียวถ้าเจ้าของต้องการ (คำถามข้อ 2)

## คำถามถึงเจ้าของโปรเจกต์

1. ยอมรับการแลก **audit status** (ข้างบน) กับการเป็น Rust ล้วนหรือไม่ — โดยเฉพาะ `p256`/`p384`/`ecdsa`/`ml-kem` ที่ไม่เคยผ่าน audit อิสระ
2. ML-KEM: คง `ml-kem` (RustCrypto) หรือเปลี่ยนเป็น `libcrux-ml-kem` (formally verified, 0.0.x)
3. ยอมรับการตัด ECDSA P-521 และ ML-DSA ออกจากการตรวจ certificate หรือไม่
4. ยอมรับ MSRV 1.89 หรือไม่ (เดิม 1.85)
5. Fuzz (`fuzz/`) ใช้ `libfuzzer-sys` ซึ่ง compile libFuzzer (C++) — เป็นเครื่องมือ nightly ของนักพัฒนา ไม่อยู่ใน binary; `c-free` จึงไม่ตรวจ `fuzz/` · ยอมรับข้อยกเว้นนี้หรือไม่
