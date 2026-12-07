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
| `windows-sys` | `patina-platform`, `patina-sandbox` (Windows) | ขอบของ OS | **0.61.2** (รุ่นที่มีใน tree แล้ว ไม่มีรุ่นที่สาม) · `MIT OR Apache-2.0` · transitive ที่เพิ่ม: ไม่มี (`windows-link` 0.2.1 อยู่ใน lock แล้ว) · feature (WP-PL): `Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_Console`, `Win32_System_DataExchange`, `Win32_System_IO`, `Win32_System_Memory`, `Win32_System_Pipes`, `Win32_System_Threading` · ไม่มี build script ไม่ต้องติดตั้ง toolchain เพิ่ม · ขนาด: ดูหมายเหตุ WP-PL ใต้ตาราง |
| `libc` | `patina-platform`, `patina-sandbox` (Linux, macOS) | ขอบของ OS | **0.2.191** (รุ่นที่มีใน tree แล้ว) · `MIT OR Apache-2.0` · transitive ที่เพิ่ม: ไม่มี · `default-features = false` · ใช้เฉพาะ `cfg(unix)` · ขนาดบน Linux/macOS วัดในเครื่องนี้ไม่ได้ (ไม่มี linker ของสอง target; ดูหมายเหตุ WP-PL) |
| `png` | `patina-image` | codec ที่แผนอนุญาต | |
| `zune-jpeg` | `patina-image` | codec ที่แผนอนุญาต | |
| `image-webp` | `patina-image` | codec ที่แผนอนุญาต | |

- **หมายเหตุ WP-PL (`windows-sys`, `libc`):** `Cargo.lock` เปลี่ยนแค่บรรทัด dependency ของ `patina-platform` (ไม่มี package ใหม่) · `resincore.exe` ยังไม่ link `patina-platform` ใน wave A (`cargo tree -p patina-shell` ไม่มี) จึงเพิ่ม **0 B** ตอนนี้ · ขนาดที่จะเพิ่มเมื่อ link (วัดบน Windows ด้วย binary ทดลองที่เรียกทุก API ของ crate, profile release เดียวกับ workspace): 217,600 → 268,800 B (**+51,200 B**, รวมโค้ดของ std ที่ถูกดึงมาด้วย เช่น `env::vars_os`) · import ที่เพิ่ม: `user32.dll` (clipboard เท่านั้น; `resincore.exe` import อยู่แล้วผ่าน `winit`) · Linux/macOS: ยังวัดไม่ได้ในเครื่อง Windows — ให้ CI ของ Linux วัดเมื่อ wave B link crate นี้เข้า binary
- **GIF ไม่ใช้ crate:** เขียนเองใน `patina-image` (LZW + เฟรมแรก) — ไม่อยู่ในรายการที่แผนอนุญาต และเล็กพอที่จะเป็นโค้ดของเราเอง ([design/phase-3.md §23 ข้อ 1](../design/phase-3.md#23-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน))
- **Clipboard บน Linux/macOS ยังไม่ตัดสิน** (§23 ข้อ 11): ทางเลือกคือ `arboard` เฉพาะใน browser process หรือเขียนเองบน `x11rb`/`objc2` ที่มีอยู่ใน tree · ถ้าเลือก crate ต้องเพิ่มแถวในตารางนี้
- ทุกแถวต้องกรอกก่อน merge WP ที่เพิ่มมัน: version ที่ pin, license (ต้องอยู่ใน allow-list ของ `deny.toml`), รายการ transitive dependency ที่เพิ่มขึ้นจริง, ขนาด binary ที่เพิ่มบน **Linux** ([design/phase-3.md §3 ข้อ 4](../design/phase-3.md#3-กติการ่วมของเฟส)), และผลว่าไม่ต้องติดตั้ง toolchain เพิ่ม (cmake, nasm)
- Codec ทุกตัวถูกห่อหลัง API ของ `patina-image` (`probe`, `decode`) — crate อื่นไม่เห็น type ของ codec จึงเปลี่ยนหรือเขียนเองแทนได้ภายหลัง

## Consequences

- (+) จุด `unsafe` ของเราอยู่ใน `patina-platform`/`patina-sandbox` เท่านั้น; `patina-ipc` ไม่มี `unsafe` (ADR 0011 ข้อ C.2 ถูกแก้ให้ตรง)
- (+) codec รูปที่ parse input ไม่น่าเชื่อถือรันใน renderer ที่ถูก sandbox (wave B)
- (−) codec เพิ่มขนาด binary — วัดจาก Linux และ gate ย้ายเป็น 12 MiB ใน P0

## Alternatives

- **เขียน codec เองทั้งหมด:** PNG ทำได้ด้วย `patina-inflate` แต่ JPEG/WebP (lossy) ใหญ่และเสี่ยง — แผนอนุญาต crate จึงใช้
- **ใช้ crate `image`:** ดึง codec และ dependency เกินที่ต้องใช้มาก
