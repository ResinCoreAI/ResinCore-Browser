# 0037 — Search engine ที่ผู้ใช้เลือกได้ใน address bar

- **Status:** Accepted
- **Date:** 2026-12-09
- **Deciders:** ResinCore core team
- **สืบจาก:** [design/phase-3.md §15, §23 ข้อ 9](../design/phase-3.md), [FEATURES.md](../FEATURES.md) ("Search engine ที่เลือกได้", เฟส 3, P0)

## Context

เฟส 3 ไม่มี search engine (§23 ข้อ 9, ค่าเริ่มต้นของเจ้าของ): ข้อความใน address bar ที่ไม่ใช่ URL ทำให้ browser ถามว่าจะเปิด `https://<ข้อความ>` หรือไม่ · FEATURES.md ต้องการ search engine ที่ผู้ใช้เลือกได้ โดยไม่มี suggestion จาก server เป็นค่าเริ่มต้น

## Decision

1. **ทางเลือก:** "ไม่มี" (ถามเปิดเป็น https เหมือนเดิม), engine ในตัว 6 ตัว (DuckDuckGo, Google, Bing, Brave Search, Startpage, Ecosia — `search::BUILT_IN_ENGINES`) และ engine ของผู้ใช้เอง 1 ตัว (ชื่อ + URL template)
2. **ค่าเริ่มต้นคือ "ไม่มี"** ตาม §23 ข้อ 9 จนกว่าเจ้าของจะตัดสินเป็นอย่างอื่น (เปลี่ยนได้ที่ `SearchChoice::default`)
3. **URL template:** `%s` คือคำค้น · คำค้นถูก trim แล้ว percent-encode ทุก byte ของ UTF-8 ยกเว้น `A-Z a-z 0-9 - . _ ~` (ช่องว่างเป็น `%20` จึงใช้ได้ทั้งใน path, query และ fragment) · แทนทุก `%s`
4. **Engine ของผู้ใช้:** ชื่อไม่ว่าง ≤ 64 ตัวอักษร (ตัด control character) · template ≤ 2048 byte, ต้องมี `%s`, ขึ้นต้นด้วย `https://` และ parse ได้เป็น URL `https` ที่มี host หลังแทน `%s` — ยกเว้น `http://` ที่ host เป็นเครื่องนี้ (`localhost`, `127.0.0.1`, `[::1]`) สำหรับ engine ที่รันในเครื่อง เช่น test instance ของ ResinSearch (`http://127.0.0.1:8080/search?q=%s`) · ที่ไม่ผ่านถูกปฏิเสธพร้อมเหตุผลบนหน้า settings
5. **เก็บใน profile:** setting แบบข้อความ `search.engine` (`none`, id ของ engine ในตัว หรือ `custom`), `search.custom.name`, `search.custom.template` · `Profile` ได้ `setting_str` / `set_setting_str` · ค่าที่ไม่รู้จักหรือเสีย (เช่น template ที่ไม่ใช่ https) อ่านกลับเป็น "ไม่มี" · engine ของผู้ใช้ยังถูกเก็บไว้เมื่อเลือกตัวอื่น เพื่อเลือกกลับได้
6. **การแยกประเภทข้อความ (`classify_with`):** URL ที่มี scheme ที่รู้จัก, host (`example.com`, `localhost`, IP, `[::1]`, `host:port`, IDN) เปิดเหมือนเดิม · ข้อความอื่นไปที่ engine (`Typed::Search`) หรือถามเมื่อไม่มี engine (`Typed::Ask`) · ขึ้นต้นด้วย `?` บังคับค้น (`?example.com`) เมื่อมี engine
7. **UI:** หน้า `resincore://settings` (ปุ่ม settings ทางขวาของ toolbar, Ctrl+, หรือพิมพ์ที่อยู่) แสดง engine ละหนึ่งบรรทัด ตัวที่ใช้อยู่เป็นข้อความ "In use: …" ตัวอื่นเป็น link · ปุ่ม "Set your own search engine" ให้พิมพ์ `ชื่อ https://…%s` ใน address bar แล้วกด Enter (Esc ยกเลิก) · หน้าที่ browser วาดเอง (`resincore://*`, หน้า error) ใช้แป้นพิมพ์ได้แล้ว: Tab / Shift+Tab ย้ายกรอบ focus ระหว่างบรรทัดที่กดได้, Enter / Space กด
8. **ไม่มี** suggestion จาก server และไม่ส่งอะไรไปที่ engine จนกว่าผู้ใช้กด Enter

## Consequences

- golden ของ chrome (`composite-*.png`) เปลี่ยนเพราะมีปุ่ม settings · pill ถูกจำกัดให้จบก่อนปุ่ม
- engine ในตัวเพิ่มได้ด้วยการเพิ่มแถวใน `BUILT_IN_ENGINES` (id ใหม่ไม่ชนกับ `none`/`custom`)
- **ResinSearch** (search engine ของ ResinCore เอง, template `https://search.resincore.tech/search?q=%s`) ยังไม่อยู่ในรายการเพราะ host ยังไม่ deploy — เพิ่มเป็นแถวเดียวเมื่อ deploy แล้ว; ระหว่างนี้ใช้ test instance ในเครื่องเป็น engine ของผู้ใช้ได้
- ยังไม่มี CLI flag สำหรับเลือก engine — ตั้งได้จาก UI เท่านั้น (เก็บใน `--profile` ที่ใช้)

## Alternatives

- **ตั้ง engine เริ่มต้น (เช่น DuckDuckGo ที่ไม่เก็บข้อมูล):** ทางเลือกที่สองของ §23 ข้อ 9 · ไม่ทำเพราะเจ้าของยังไม่ได้ตัดสินเปลี่ยนจาก "ไม่มี" — เปลี่ยนได้ในบรรทัดเดียว
- **ฟอร์มข้อความบนหน้า settings:** หน้าที่ browser วาดเองยังไม่มีช่องกรอก · ใช้ address bar ซึ่งมีการแก้ข้อความ, IME และ clipboard ครบแล้ว
- **`+` แทนช่องว่าง:** ถูกเฉพาะใน query แบบ form · `%20` ถูกทุกตำแหน่งของ template
