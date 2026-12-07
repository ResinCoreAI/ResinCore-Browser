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
| `windows-sys` | `patina-platform`, `patina-sandbox` (Windows) | ขอบของ OS | มีใน tree แล้วผ่าน `winit` (0.52, 0.61) — ใช้รุ่นเดียวกับที่มีอยู่ถ้าเป็นไปได้ เพื่อไม่ให้มีรุ่นที่สาม |
| `libc` | `patina-platform`, `patina-sandbox` (Linux, macOS) | ขอบของ OS | มีใน tree แล้ว (0.2.191) ผ่าน `winit`/`softbuffer` |
| `png` | `patina-image` | codec ที่แผนอนุญาต | |
| `zune-jpeg` | `patina-image` | codec ที่แผนอนุญาต | |
| `image-webp` | `patina-image` | codec ที่แผนอนุญาต | |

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
