# 0020 — Dependency ภายนอกของเฟส 3

- **Status:** Proposed (ตัวเลขของแต่ละ crate กรอกโดย WP ที่เพิ่มมัน ก่อน merge)
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team
- **สืบจาก:** [ADR 0011](0011-dependency-and-unsafe-policy.md), [design/phase-3.md §2, §7, §12](../design/phase-3.md)

## Context

เฟส 3 เป็นเฟสแรกที่โค้ดของเราเรียก OS โดยตรง (shared memory, pipe, spawn, sandbox, clipboard) และเป็นเฟสแรกที่ decode รูปภาพ ADR 0011 อนุญาตทั้งสองกลุ่ม แต่ต้องมี ADR ราย crate พร้อมเกณฑ์ข้อ B

## Decision

| Crate | ใช้ใน | กลุ่มตาม ADR 0011 | หมายเหตุ |
|---|---|---|---|
| `windows-sys` | `resincore-platform`, `resincore-sandbox` (Windows) | ขอบของ OS | **0.61.2** (รุ่นที่มีใน tree แล้ว ไม่มีรุ่นที่สาม) · `MIT OR Apache-2.0` · transitive ที่เพิ่ม: ไม่มี (`windows-link` 0.2.1 อยู่ใน lock แล้ว) · feature (WP-PL): `Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_Console`, `Win32_System_DataExchange`, `Win32_System_IO`, `Win32_System_Memory`, `Win32_System_Pipes`, `Win32_System_Threading` · ไม่มี build script ไม่ต้องติดตั้ง toolchain เพิ่ม · ขนาด: ดูหมายเหตุ WP-PL ใต้ตาราง |
| `libc` | `resincore-platform`, `resincore-sandbox` (Linux, macOS) | ขอบของ OS | **0.2.191** (รุ่นที่มีใน tree แล้ว) · `MIT OR Apache-2.0` · transitive ที่เพิ่ม: ไม่มี · `default-features = false` · ใช้เฉพาะ `cfg(unix)` · ขนาดบน Linux/macOS วัดในเครื่องนี้ไม่ได้ (ไม่มี linker ของสอง target; ดูหมายเหตุ WP-PL) |
| `png` | `resincore-image` | codec ที่แผนอนุญาต | **0.18.1**, MIT OR Apache-2.0 · `default-features = false` (crate ไม่มี default feature) · transitive ใหม่: `crc32fast` 1.5.6, `fdeflate` 0.3.7, `flate2` 1.1.9, `miniz_oxide` 0.8.9, `adler2` 2.0.1, `simd-adler32` 0.3.10 (`bitflags` 2.13.2, `cfg-if` 1.0.5 มีอยู่แล้ว) · `flate2` ถูก pin ที่ 1.1.9 ใน `Cargo.lock` (`cargo update -p flate2 --precise 1.1.9`) เพราะ 1.1.11 ดึง `miniz_oxide` 0.9 มาเป็นรุ่นที่สองคู่กับ 0.8 ที่ `png` ใช้ตรง ๆ |
| `zune-jpeg` | `resincore-image` | codec ที่แผนอนุญาต | **0.5.15**, MIT OR Apache-2.0 OR Zlib · `default-features = false, features = ["std"]`: ปิด `x86`/`neon` (SIMD ที่เลือกตอนรัน) เพื่อให้ pixel ของ JPEG เท่ากันทุก CPU/OS — แลกกับความเร็ว (ดูตัวเลขด้านล่าง) · transitive ใหม่: `zune-core` 0.5.4 · 0.5.15 ไม่มี scaled IDCT (1/2–1/8): `JpegScale` มีใน `zune-core` แล้วแต่ `zune-jpeg` ใช้ตั้งแต่ 0.5.16 ซึ่งยังเป็น rc — ระหว่างนี้ย่อด้วย box filter ของเรา |
| `image-webp` | `resincore-image` | codec ที่แผนอนุญาต | **0.2.5**, MIT OR Apache-2.0 · `default-features = false` (ไม่มี default feature) · transitive ใหม่: `byteorder-lite` 0.1.0, `quick-error` 2.0.1 |
| `ed25519-dalek`, `sha2` | `resincore-update`, `xtask` (ลายเซ็นของ update, `sign-manifest`, `keygen`), `resincore-net` (hash ของ TLS) | crypto ([ADR 0023](0023-pure-rust-crypto.md)) แทน `aws-lc-rs` | **3.0.0** (`BSD-3-Clause`; features `fast`, `pkcs8`, `alloc`, `zeroize` ใน xtask) · **0.11.3** (`MIT OR Apache-2.0`) · รูปแบบ PKCS#8 ของ key และ byte ของลายเซ็นเท่าเดิม พิสูจน์ด้วย `tests/signature_compat.rs` (fixture ที่ aws-lc-rs เซ็น) และ test ใน `xtask/src/signing.rs` · transitive หลัก: `curve25519-dalek` 5.1.0, `ed25519` 3.0.0, `signature` 3.0.0, `digest` 0.11.3 |
| `aes-gcm`, `chacha20poly1305`, `hmac`, `p256`, `p384`, `ecdsa`, `rsa`, `x25519-dalek`, `ml-kem` | `resincore-net` (`src/crypto/`: rustls `CryptoProvider`) | crypto ([ADR 0023](0023-pure-rust-crypto.md)) แทน `aws-lc-rs` | **0.11.1 · 0.11.0 · 0.13.0 · 0.14.0 · 0.14.0 · 0.17.0 · 0.10.0 · 3.0.0 · 0.3.4** · license `MIT OR Apache-2.0` ทั้งหมด ยกเว้น `x25519-dalek` (`BSD-3-Clause`) · ให้ TLS 1.3/1.2 AES-GCM และ ChaCha20-Poly1305, X25519MLKEM768/X25519/P-256/P-384 และตรวจลายเซ็น ECDSA/Ed25519/RSA (PKCS#1, PSS) · สถานะ audit ของแต่ละตัวอยู่ใน ADR 0023 |
| `getrandom` | `resincore-net`, `xtask` | ขอบของ OS (CSPRNG) | **0.4.4** (`MIT OR Apache-2.0`; 0.4.3 อยู่ใน tree อยู่แล้ว ขยับขึ้น patch) · `SecureRandom` ของ rustls และ seed ของ `keygen` |
| `rustls-graviola` | `resincore-net` **dev-dependency เท่านั้น** | test/bench | **0.4.6** (`Apache-2.0 OR ISC OR MIT-0`, ดึง `graviola` 0.4.6) · เป็น TLS server ใน test และ `examples/tls_bench.rs` เพื่อให้ provider ของเราถูกทดสอบกับ implementation อิสระ · ไม่อยู่ใน binary ที่ ship (`cargo xtask c-free` ตรวจ graph ของ `resincore-shell`) |

**ผลวัดของ codec (WP-IM, 2026-12-07):**

- รวม crate ใหม่ใน `Cargo.lock`: 12 (`png`, `zune-jpeg`, `zune-core`, `image-webp`, `crc32fast`, `fdeflate`, `flate2`, `miniz_oxide`, `adler2`, `simd-adler32`, `byteorder-lite`, `quick-error`) · `cargo deny check`: advisories/bans/licenses/sources ok, ไม่มี duplicate ใหม่
- Toolchain: pure Rust ทั้งหมด ไม่มี `build.rs` ที่เรียก C compiler, cmake หรือ nasm · `cargo clippy --target x86_64-unknown-linux-gnu` และ `aarch64-apple-darwin` ของ `resincore-image` ผ่าน
- ขนาด binary: **วัดได้เฉพาะ Windows** (เครื่องนี้ link Linux ไม่ได้ — ตัวเลข Linux ต้องมาจาก CI) · release profile ของ workspace (LTO fat, strip): โปรแกรมเล็กที่เรียก `resincore_image::decode` บน byte ที่อ่านตอนรัน = 707,072 B เทียบกับโปรแกรมเดียวกันที่ไม่เรียก = 222,720 B → codec ทั้งสาม + GIF + resample ≈ **+484 KB บน Windows** · `resincore.exe` ตอนนี้ยังไม่เรียก `Page::resource_arrived` (WP-BR ต่อสาย) จึงยังไม่ link codec — วัดจริงบน Windows: ฐาน P0 = 4,855,296 B, หลัง WP-IM = 4,861,952 B (+6,656 B) · คาดว่าจะโตราว +484 KB เมื่อต่อสาย
- ความเร็ว (release, เครื่องที่มี build อื่นรันพร้อมกัน 8 งาน, รูปเล็กจาก corpus จึงเป็นตัวเลขชี้ทางเท่านั้น ไม่ใช่ค่า `image.decode_mpx_ms`): JPEG 227×149 แบบไม่มี SIMD ≈ 11.5 ms/Mpx · PNG 256×256 ≈ 12.9 ms/Mpx · WebP lossy 128×128 ≈ 55 ms/Mpx, lossless 64×63 ≈ 32 ms/Mpx · GIF 540×330 ≈ 9.7 ms/Mpx — WebP lossy ช้ากว่าเป้า 15 ms/Mpx ต้องวัดซ้ำบนรูปใหญ่ใน bench

- **หมายเหตุ WP-PL (`windows-sys`, `libc`):** `Cargo.lock` เปลี่ยนแค่บรรทัด dependency ของ `resincore-platform` (ไม่มี package ใหม่) · `resincore.exe` ยังไม่ link `resincore-platform` ใน wave A (`cargo tree -p resincore-shell` ไม่มี) จึงเพิ่ม **0 B** ตอนนี้ · ขนาดที่จะเพิ่มเมื่อ link (วัดบน Windows ด้วย binary ทดลองที่เรียกทุก API ของ crate, profile release เดียวกับ workspace): 217,600 → 268,800 B (**+51,200 B**, รวมโค้ดของ std ที่ถูกดึงมาด้วย เช่น `env::vars_os`) · import ที่เพิ่ม: `user32.dll` (clipboard เท่านั้น; `resincore.exe` import อยู่แล้วผ่าน `winit`) · Linux/macOS: ยังวัดไม่ได้ในเครื่อง Windows — ให้ CI ของ Linux วัดเมื่อ wave B link crate นี้เข้า binary
- **หมายเหตุ WP-LC (`windows-sys`):** เพิ่ม feature `Win32_System_ProcessStatus` (`K32GetProcessMemoryInfo`, `PROCESS_MEMORY_COUNTERS_EX2` — แรมของแต่ละ process ตาม ADR 0012) และ `Win32_System_SystemInformation` (`GlobalMemoryStatusEx` — แรมของเครื่องสำหรับ cap ของ renderer) ใน `resincore-platform` ([design/phase-3.md §16.3](../design/phase-3.md)) · version เดิม 0.61.2 ไม่มี package ใหม่ใน `Cargo.lock` · `K32GetProcessMemoryInfo` อยู่ใน `kernel32.dll` (import อยู่แล้ว) จึงไม่มี DLL ใหม่ · Linux ใช้ `/proc` และ macOS ใช้ `proc_pid_rusage`/`sysctlbyname` ของ `libc` ที่มีอยู่แล้ว ไม่มี dependency ใหม่
- **หมายเหตุ ADR 0023 (crypto แบบ pure Rust, 2026-12-08):** `Cargo.lock` เพิ่ม 66 crate (รวม transitive; 2 ตัวเป็น dev-only คือ `graviola`, `rustls-graviola` — ใน graph ของ `resincore-shell` เพิ่ม 64) และเอาออก 6 (`aws-lc-rs`, `aws-lc-sys`, `cmake`, `dunce`, `fs_extra`, `untrusted` 0.7; `jobserver` ยังอยู่ใน workspace แต่ออกจาก graph ของ binary) · `getrandom` 0.4.3→0.4.4 และ `r-efi` 6→7 (UEFI เท่านั้น) · license ทุกตัวผ่าน allow-list ของ `deny.toml` ที่มีอยู่ (`BSD-3-Clause` ของ dalek; `graviola` เลือก `Apache-2.0`/`ISC` ได้) ไม่ต้องแก้ allow-list · ไม่มี `build.rs` ที่เรียก C compiler, cmake หรือ nasm อีก — **ไม่ต้องติดตั้ง C toolchain** เพื่อ build อีกต่อไป · ขนาด `resincore.exe` (Windows, release): 7,488,000 B → **6,511,616 B (−976 KB)** · ตัวเลข Linux มาจาก CI
- **GIF ไม่ใช้ crate:** เขียนเองใน `resincore-image` (LZW + เฟรมแรก) — ไม่อยู่ในรายการที่แผนอนุญาต และเล็กพอที่จะเป็นโค้ดของเราเอง ([design/phase-3.md §23 ข้อ 1](../design/phase-3.md#23-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน))
- **Clipboard บน Linux/macOS ยังไม่ตัดสิน** (§23 ข้อ 11): ทางเลือกคือ `arboard` เฉพาะใน browser process หรือเขียนเองบน `x11rb`/`objc2` ที่มีอยู่ใน tree · ถ้าเลือก crate ต้องเพิ่มแถวในตารางนี้
- ทุกแถวต้องกรอกก่อน merge WP ที่เพิ่มมัน: version ที่ pin, license (ต้องอยู่ใน allow-list ของ `deny.toml`), รายการ transitive dependency ที่เพิ่มขึ้นจริง, ขนาด binary ที่เพิ่มบน **Linux** ([design/phase-3.md §3 ข้อ 4](../design/phase-3.md#3-กติการ่วมของเฟส)), และผลว่าไม่ต้องติดตั้ง toolchain เพิ่ม (cmake, nasm)
- Codec ทุกตัวถูกห่อหลัง API ของ `resincore-image` (`probe`, `decode`) — crate อื่นไม่เห็น type ของ codec จึงเปลี่ยนหรือเขียนเองแทนได้ภายหลัง

## Consequences

- (+) จุด `unsafe` ของเราอยู่ใน `resincore-platform`/`resincore-sandbox` เท่านั้น; `resincore-ipc` ไม่มี `unsafe` (ADR 0011 ข้อ C.2 ถูกแก้ให้ตรง)
- (+) codec รูปที่ parse input ไม่น่าเชื่อถือรันใน renderer ที่ถูก sandbox (wave B)
- (−) codec เพิ่มขนาด binary — วัดจาก Linux และ gate ย้ายเป็น 12 MiB ใน P0

## Alternatives

- **เขียน codec เองทั้งหมด:** PNG ทำได้ด้วย `resincore-inflate` แต่ JPEG/WebP (lossy) ใหญ่และเสี่ยง — แผนอนุญาต crate จึงใช้
- **ใช้ crate `image`:** ดึง codec และ dependency เกินที่ต้องใช้มาก
