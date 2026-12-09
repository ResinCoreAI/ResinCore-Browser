# Octane (ส่วนที่เลือก)

- ที่มา: https://github.com/chromium/octane commit `570ad1ccfe86e3eecba0636c8f932ac08edec517`
- ไฟล์: `base.js`, `richards.js`, `deltablue.js`, `navier-stokes.js`, `crypto.js` — ไม่แก้ไข
- License: BSD-3-Clause (`LICENSE`, © the V8 project authors) · `crypto.js` มีส่วนของ Tom Wu
  ภายใต้ license ที่หัวไฟล์ของมันเอง
- `adapter.js` เขียนขึ้นเอง (license ของ repo): ให้ `bench()` ที่ `../driver.js` เรียก
- ใช้ใน `js.bench.octane-*_ms` และ `cargo xtask bench-js` (phase-4 design §16, ADR 0035)
