# js-light-10

ชุดหน้าเว็บที่มี script เบา ๆ 10 หน้า (phase-4 design §16–§17, WP-BN4) สำหรับ `mem.jslight10_tab_mean`
(`apps/resincore-shell/tests/memory.rs` → `memory_of_js_light_10`, เป้า < 60 MB ต่อแท็บ)

- `vite-react/` — แอป Vite + React 19 ชุดเดียวกับ `crates/resincore-browser/tests/data/vite-react`
  (build จริง, license ของ React อยู่ใน `LICENSE-react`) แก้แค่ path ของ script เป็นแบบ relative
- อีก 9 หน้าเขียนขึ้นเองสำหรับโปรเจกต์ (license เดียวกับ repo): รายการงาน (localStorage),
  แท็บ + FAQ, บล็อกพร้อมความคิดเห็นซ้อน, ตารางเรียง/กรอง (innerHTML), ฟอร์มตรวจข้อมูล, สไลด์ภาพ
  (timer), กราฟแท่งด้วย DOM, ค้นหาสินค้าจาก `items.json` ผ่าน `fetch`, ร้านหนังสือ (sessionStorage,
  cookie, `fetch` แบบ POST)
- ทุกหน้าไม่ใช้เครือข่ายภายนอก · `pages.txt` คือรายการที่ test เปิด
