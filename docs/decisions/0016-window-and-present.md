# 0016 — หน้าต่างและการ present: `winit` + `softbuffer`

- **Status:** Proposed (`softbuffer` เป็น dependency ใหม่ที่ ADR 0011 ไม่ได้ระบุ — แจ้งเจ้าของโปรเจกต์ใน [design/phase-2.md §17](../design/phase-2.md#17-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน))
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team

## Context

เฟส 2 ต้องวาดหน้าเว็บลงหน้าต่างจริงบน Windows, macOS, Linux ด้วย rasterizer บน CPU ของเราเอง ([ARCHITECTURE §7](../ARCHITECTURE.md#7-rendering-pipeline)) · [ADR 0011](0011-dependency-and-unsafe-policy.md) ข้อ A อนุญาต `winit` สำหรับหน้าต่างและ input แต่การนำ buffer ของ CPU ขึ้นจอ ("software present") ต้องใช้ API ของ OS (GDI/`BitBlt`, CoreGraphics/`CALayer`, X11/Wayland shm) ซึ่งไม่อยู่ในรายการ

## Decision

1. ใช้ `winit` สำหรับหน้าต่าง, event loop และ input เฉพาะใน `apps/patina-shell` (คำสั่ง `open`)
2. ใช้ `softbuffer` สำหรับ software present ห่อไว้ใน module `present` ของ `patina-gfx` หลัง interface ของเรา (`Presenter::present(&Canvas)`) — rasterizer ไม่รู้จักหน้าต่าง
3. CLI (`fetch`, `dump`, `update`, `render`, `--version`) ไม่ init `winit` และ binary ไม่ตั้ง `windows_subsystem = "windows"`
4. ก่อน merge WP-W ต้องบันทึกใน ADR นี้: version ที่ pin, license ของ dependency ทั้งหมดที่เพิ่ม (ต้องอยู่ใน allow-list ของ `deny.toml`), จำนวน transitive dependency, ขนาด binary ที่เพิ่ม, และผลว่า build บน runner Linux ของ CI ได้โดยไม่ต้องติดตั้ง system library เพิ่ม (ถ้าต้อง ระบุชื่อและเหตุผล)

## Consequences

- (+) ไม่ต้องเขียน FFI ของสาม OS เองในเฟส 2; เปลี่ยนเป็น `patina-platform` ภายหลังได้หลัง interface `Presenter`
- (−) `unsafe` ใน `winit`/`softbuffer` อยู่นอกการควบคุม — อยู่เฉพาะ browser process (เฟส 3 แยก renderer ออกไป sandbox)
- (−) ขนาด binary และเวลา build เพิ่ม — วัดใน WP-W

## Alternatives

- **เขียน present เองราย OS ใน `patina-platform`** — งานใหญ่และต้องมี `unsafe` มาก ทำทีหลังได้ถ้า `softbuffer` มีปัญหา
- **`wgpu` ตั้งแต่เฟส 2** — ขัดกับ lean mode (GPU init หลังเฟรมแรก) และ budget แรม
