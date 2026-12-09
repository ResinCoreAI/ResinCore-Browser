# vite-react

ฟิกซ์เจอร์ของ WP-W4: แอป React ที่ render ฝั่ง client ล้วน สร้างด้วย Vite 8 (rolldown) จาก
`src/main.js` — React 19.3.1 และ react-dom 19.3.1 แบบ production รวมอยู่ใน `assets/index.js`
(ไฟล์ build ตามจริง แค่เปลี่ยนชื่อไฟล์ที่มี hash เป็น `index.js`) · React และ react-dom ใช้สัญญาอนุญาต
MIT ของ Meta Platforms, Inc. (`LICENSE-react`)

สร้างใหม่: ใช้ `vite build` กับ `index.html` ต้นฉบับที่มี `<script type="module" src="/src/main.js">`
โดย alias `react` และ `react-dom/client` ไปยัง package ที่ติดตั้งไว้ แล้วคัดลอก `dist/` มาที่นี่
