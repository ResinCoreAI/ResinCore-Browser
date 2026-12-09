# rscraft.resincore.tech (สำเนา)

- บันทึกจาก https://rscraft.resincore.tech/ วันที่ 2026-12-09 (Last-Modified ของหน้า 2026-12-07)
  ด้วยอนุญาตของเจ้าของโปรเจกต์ (phase-4 design §21 ข้อ 7)
- ไฟล์ไม่แก้ไข: `index.html` และทุกไฟล์ที่หน้าอ้างถึง (`/_next/static/**`, `/assets/**`,
  `/cdn-cgi/scripts/**`) ในโครงสร้าง path เดิม · หน้า Next.js (Turbopack) · JavaScript ราว 610 KB
  (เกินเพดาน 300 KB ของ js-light-10 จึงอยู่แยก)
- Header ของหน้าตอนบันทึก: `Content-Security-Policy: default-src 'self'; script-src 'self'
  'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self';
  connect-src 'self' https://api.github.com; base-uri 'none'; form-action 'none';
  frame-ancestors 'none'` (test ไม่ส่ง header นี้)
- ใช้ใน `apps/resincore-shell/tests/memory.rs` → `memory_of_site_snapshots`
- `resincore.ai` ยังตอบ 502 ตอนบันทึก — เพิ่มเมื่อกลับมาใช้ได้
