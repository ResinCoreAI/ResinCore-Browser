# 0016 — หน้าต่างและการ present: `winit` + `softbuffer`

- **Status:** Proposed (`softbuffer` เป็น dependency ใหม่ที่ ADR 0011 ไม่ได้ระบุ — แจ้งเจ้าของโปรเจกต์ใน [design/phase-2.md §17](../design/phase-2.md#17-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน))
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team

## Context

เฟส 2 ต้องวาดหน้าเว็บลงหน้าต่างจริงบน Windows, macOS, Linux ด้วย rasterizer บน CPU ของเราเอง ([ARCHITECTURE §7](../ARCHITECTURE.md#7-rendering-pipeline)) · [ADR 0011](0011-dependency-and-unsafe-policy.md) ข้อ A อนุญาต `winit` สำหรับหน้าต่างและ input แต่การนำ buffer ของ CPU ขึ้นจอ ("software present") ต้องใช้ API ของ OS (GDI/`BitBlt`, CoreGraphics/`CALayer`, X11/Wayland shm) ซึ่งไม่อยู่ในรายการ

## Decision

1. ใช้ `winit` สำหรับหน้าต่าง, event loop และ input เฉพาะใน `apps/resincore-shell` (คำสั่ง `open`)
2. ใช้ `softbuffer` สำหรับ software present ห่อไว้ใน module `present` ของ `resincore-gfx` หลัง interface ของเรา (`Presenter::present(&Canvas)`) — rasterizer ไม่รู้จักหน้าต่าง
3. CLI (`fetch`, `dump`, `update`, `render`, `--version`) ไม่ init `winit` และ binary ไม่ตั้ง `windows_subsystem = "windows"`
4. ก่อน merge WP-W ต้องบันทึกใน ADR นี้: version ที่ pin, license ของ dependency ทั้งหมดที่เพิ่ม (ต้องอยู่ใน allow-list ของ `deny.toml`), จำนวน transitive dependency, ขนาด binary ที่เพิ่ม, และผลว่า build บน runner Linux ของ CI ได้โดยไม่ต้องติดตั้ง system library เพิ่ม (ถ้าต้อง ระบุชื่อและเหตุผล)

## Consequences

- (+) ไม่ต้องเขียน FFI ของสาม OS เองในเฟส 2; เปลี่ยนเป็น `resincore-platform` ภายหลังได้หลัง interface `Presenter`
- (−) `unsafe` ใน `winit`/`softbuffer` อยู่นอกการควบคุม — อยู่เฉพาะ browser process (เฟส 3 แยก renderer ออกไป sandbox)
- (−) ขนาด binary และเวลา build เพิ่ม — วัดใน WP-W

## Alternatives

- **เขียน present เองราย OS ใน `resincore-platform`** — งานใหญ่และต้องมี `unsafe` มาก ทำทีหลังได้ถ้า `softbuffer` มีปัญหา
- **`wgpu` ตั้งแต่เฟส 2** — ขัดกับ lean mode (GPU init หลังเฟรมแรก) และ budget แรม

## Verified

ผลจาก WP-W (2026-12-07) ตรวจบน Windows 11 x86_64 · ส่วนของ Linux/macOS แยกเป็น "อ่านจาก source และ `cargo check` ข้าม target" กับ "build จริงบน CI" ซึ่งยังไม่ได้รัน

**Version ที่ใช้**

| Crate | Version | License | ใช้ที่ | Feature |
|---|---|---|---|---|
| `winit` | 0.30.13 (0.31 ยังเป็น beta) | Apache-2.0 | `apps/resincore-shell` (`open.rs` เท่านั้น) | `default-features = false`, `rwh_06`, `x11`, `wayland`, `wayland-dlopen` · ไม่เปิด `wayland-csd-adwaita` |
| `softbuffer` | 0.4.8 | MIT OR Apache-2.0 | `resincore-gfx` (`present.rs` เท่านั้น) | `default-features = false`, `x11`, `x11-dlopen`, `wayland`, `wayland-dlopen` · ไม่เปิด `kms` |
| `raw-window-handle` | 0.6.2 | MIT OR Apache-2.0 OR Zlib | `resincore-gfx` (trait ที่ `Presenter` รับ) | `std` · อยู่ใน tree ของ `softbuffer` อยู่แล้ว จึงไม่เพิ่ม crate |

**จำนวน dependency** (`cargo tree -p resincore-shell -e normal,build --target <t>`; "ใหม่" = crate ภายนอกที่ไม่มีใน `Cargo.lock` เดิม)

| Target | crate ภายนอกทั้งหมด | ใหม่ |
|---|---|---|
| `x86_64-unknown-linux-gnu` | 89 | 52 |
| `x86_64-pc-windows-msvc` | 48 | 13 |
| `aarch64-apple-darwin` | 63 | 30 |
| ทุก target (รวม Android, iOS, wasm, Redox) | 185 | 136 |

`Cargo.lock` มี package 72 → 222

- ใหม่บน Windows: winit, softbuffer, raw-window-handle, windows-sys 0.61, windows-link 0.2, cursor-icon, dpi, smol_str, unicode-segmentation, tracing, tracing-core, pin-project-lite, cfg_aliases
- ใหม่บน Linux: winit, softbuffer, raw-window-handle, x11rb, x11rb-protocol, x11-dl, tiny-xlib, xkbcommon-dl, xkeysym, xcursor, as-raw-xcb-connection, gethostname, wayland-backend, wayland-client, wayland-cursor, wayland-csd-frame, wayland-protocols, wayland-protocols-plasma, wayland-protocols-wlr, wayland-scanner, wayland-sys, smithay-client-toolkit, calloop, calloop-wayland-source, polling, rustix 0.38, linux-raw-sys 0.4, memmap2, libloading, dlib, ctor, quick-xml, ahash, zerocopy, bytemuck, cursor-icon, dpi, smol_str, downcast-rs, scoped-tls, slab, smallvec, percent-encoding, pin-project-lite, tracing, tracing-core, log, thiserror 1, thiserror-impl 1, syn 2, version_check, cfg_aliases
- ใหม่บน macOS: winit, softbuffer, raw-window-handle, objc2 0.5 และ 0.6, objc2-app-kit, objc2-foundation 0.2 และ 0.3, objc2-core-foundation, objc2-core-graphics, objc2-quartz-core, objc2-encode, objc-sys, block2, core-foundation, core-foundation-sys, core-graphics, core-graphics-types, foreign-types, foreign-types-macros, foreign-types-shared, dispatch, bitflags 1, cursor-icon, dpi, smol_str, tracing, tracing-core, pin-project-lite, cfg_aliases

**License:** crate ใหม่ทุกตัวผ่าน allow-list เดิมของ `deny.toml` (ทุกตัวมีทางเลือก MIT หรือ Apache-2.0 ยกเว้น `libloading` ที่เป็น ISC ซึ่งอยู่ใน list แล้ว) · license อื่นที่ปรากฏเป็นแค่ *ทางเลือก*: Zlib (bytemuck, cursor-icon, objc2-*, raw-window-handle, tiny-xlib, xkeysym), BSD-2-Clause (zerocopy), Apache-2.0 WITH LLVM-exception (rustix, linux-raw-sys), LGPL-2.1-or-later (r-efi ซึ่งใช้บน UEFI เท่านั้น) · **ไม่ได้เพิ่ม license ใน `deny.toml`** · เพิ่มแค่ ban `sctk-adwaita`, `ab_glyph`, `ab_glyph_rasterizer` เพื่อไม่ให้ใครเปิด CSD ของ winit ซึ่งจะดึง glyph rasterizer ภายนอกเข้ามา · `cargo deny check` ได้ advisories ok, bans ok, licenses ok, sources ok (มีแค่คำเตือน multiple-versions เช่น bitflags 1/2, objc2 0.5/0.6, rustix 0.38/1)

**ขนาด binary** (release, `x86_64-pc-windows-msvc`): 3,198,976 → 3,493,376 byte (+294,400 byte, +9.2%) · ยังไม่ได้วัดบน Linux และ macOS (ต้องวัดจาก CI)

**System library บน Linux**

- ตอน build: **ไม่ต้องติดตั้งอะไรเพิ่ม** — ตรวจจาก source และ `cargo check --target x86_64-unknown-linux-gnu` ของ `winit` + `softbuffer` ด้วย feature ข้างบน ซึ่งผ่านบนเครื่อง Windows ที่ไม่มี `pkg-config`
  - `wayland-sys` (feature `dlopen`): build script ไม่ link อะไร
  - `tiny-xlib` (feature `dlopen` ผ่าน `softbuffer/x11-dlopen`): `#[link(name = "X11")]` อยู่หลัง `cfg(not(feature = "dlopen"))` · build script แค่ถาม `pkg-config` หา libdir ถ้าไม่เจอก็ออก `cargo:warning` แล้วใช้ค่า `None`
  - `x11-dl`: build script ถาม `pkg-config` หา libdir แบบเดียวกัน (ไม่ fail) และ link `libdl` ซึ่งมากับ glibc
  - `x11rb` (feature `dl-libxcb`): `#[link(name = "xcb")]` อยู่หลัง `cfg(not(feature = "dl-libxcb"))`
  - `smithay-client-toolkit` เรียก `pkg-config` เฉพาะเมื่อเปิด feature `xkbcommon` ซึ่ง winit ไม่เปิด · `xkbcommon-dl` ใช้ dlopen
  - **ยังไม่ได้ตรวจ**การ link จริงบน ubuntu-latest (รอ CI) จึงไม่ได้แก้ `.github/workflows/ci.yml`
- ตอนรัน `resincore open`: libX11, libX11-xcb, libxcb, libxkbcommon(-x11), libXcursor ฯลฯ หรือ libwayland-client/cursor ถูกโหลดด้วย dlopen ตอนเปิดหน้าต่างเท่านั้น · คำสั่ง CLI ไม่โหลด
- Wayland ไม่มี client-side decoration (เพราะปิด `wayland-csd-adwaita`): บน GNOME Wayland หน้าต่างจะไม่มีแถบชื่อ · X11/XWayland และ compositor ที่วาดกรอบให้ (KDE, wlroots) ไม่กระทบ · แก้ภายหลังได้ด้วยกรอบที่วาดเองใน chrome

**`unsafe`:** ไม่มีใน `present.rs` (API ของ `softbuffer` ปลอดภัยทั้งหมด)

**Headless:** `fetch`, `dump`, `update`, `render`, `--version` ไม่แตะ `winit` (มีแค่ `open.rs` ที่ `use winit::` ตรวจด้วย test `winit_only_in_open`) และไม่มี `windows_subsystem` · บน Linux ที่ไม่มีจอ `open` ออกด้วย exit code 9

**เฟรมแรก** (`cargo xtask bench-startup --first-frame`, Windows 11 บนเครื่องนักพัฒนา ไม่ใช่ R1, `th-news.html` ที่ 1280×800): cold (รันแรกหลัง build) 147.0 ms, warm (มัธยฐาน 10 รอบ) 161.3 ms · หน้าเปล่าได้ 149–170 ms ใกล้กัน แปลว่าเวลาส่วนใหญ่อยู่ที่การสร้างหน้าต่างของ OS ไม่ใช่ pipeline · warm ยังเกินเป้า R1 (< 100 ms)
