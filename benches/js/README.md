# benches/js — ชุด benchmark ของ interpreter (WP-BN4)

ไฟล์ `*.js` แต่ละไฟล์ประกาศ `function bench()` ที่คืน checksum เดิมทุกรอบ แล้วถูกต่อท้ายด้วย
`driver.js` (warm-up 1 รอบ, วัด 5 รอบ, ค่า "<ms ที่ดีที่สุด> <checksum>")

- ของเรา: `resincore-bench js` (scenario `js`) รันทุกไฟล์ใน runtime ใหม่ → `js.bench.<ชื่อ>_ms`
- QuickJS: `cargo xtask bench-js --qjs <path ของ qjs>` รันไฟล์เดียวกันด้วย QuickJS แล้วรายงาน
  อัตราส่วนต่อไฟล์และ `js.interp_ratio` (geometric mean ของ เวลาเรา ÷ เวลา QuickJS; เป้า ≤ 3.0,
  phase-4 design §16) — รันบนเครื่องนักพัฒนาเท่านั้น ไม่อยู่ใน CI

ไฟล์ในโฟลเดอร์นี้เขียนขึ้นเองสำหรับโปรเจกต์ (license เดียวกับ repo) ครอบคลุม recursion,
object/method, class, closure, array, string, RegExp, JSON และ Map/Set

## Octane

`octane/` คือ Octane 4 ตัว (richards, deltablue, navier-stokes, crypto) แบบไม่แก้ไข พร้อม `LICENSE`
และ `SOURCE.md` · benchmark ชื่อ `octane-<x>` คือ `octane/base.js` + `octane/<x>.js` +
`octane/adapter.js` ต่อด้วย `driver.js` · QuickJS ที่ใช้เทียบ: `quickjs-win-x86_64-2025-04-26`
(ADR 0035)
