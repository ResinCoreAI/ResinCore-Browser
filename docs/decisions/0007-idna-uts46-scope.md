# 0007 — ขอบเขต IDNA/UTS #46 ใน `resincore-url`

- **Status:** Accepted (ข้อ 1 ปรับตาม implementation จริง 2026-12-06)
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team

## Context

URL Standard กำหนดให้ host ของ special scheme ผ่าน "domain to ASCII" ซึ่งคือ UTS #46 (mapping table, NFC normalization, Punycode, การตรวจ label, กฎ bidi/joiner) ทำให้ครบต้องมีตาราง Unicode ขนาดหลายสิบถึงร้อย KiB และโค้ด normalization

`resincore-url` ถูกตั้งให้ **ไม่มี dependency ภายนอก** (เป็น parser ที่เป็นส่วน engine) และเฟส 0 ต้องการแค่ URL ของ host แบบ ASCII (`example.com`, `api.github.com`) แต่ domain ไทย (`.ไทย`) เป็นส่วนของจุดขายภาษาไทย จึงต้องมีในที่สุด

อันตรายหลัก: ถ้า parser "ปล่อยผ่าน" host ที่ไม่ใช่ ASCII โดยไม่ normalize สอง URL ที่ควรเป็น host เดียวกันจะถูกมองเป็นคนละ origin (หรือกลับกัน) — เป็นช่องโหว่ระดับ same-origin policy และ host allowlist ของ updater

## Decision

1. **เฟส 0 (M0.2): IDNA แบบลดรูป (reduced) — ไม่ใช่ fail closed**
   - ร่างแรกของ ADR นี้กำหนด fail closed แต่ implementation ของเฟส 0 ทำ domain-to-ASCII แบบลดรูปได้เร็วกว่าที่คาดและผ่าน `urltestdata.json` ของ WPT **915/915 โดยไม่มีกรณียกเว้น** จึงปรับข้อนี้
   - สิ่งที่ทำ: lowercase ASCII และ Unicode, map รูป full-width/ideographic full stop และอักษรคณิตศาสตร์บางชุด, ตัด default-ignorable บางตัว, ปฏิเสธ code point ต้องห้ามชุดเล็ก, ตรวจ ZWJ/ZWNJ แบบประมาณ, ตรวจ label `xn--`, Punycode encode/decode (`ไทย.com` → `xn--o3cw4h.com`)
   - สิ่งที่ยังไม่มี: ตาราง mapping UTS #46 เต็ม, NFC, กฎ Bidi, ข้อมูล code point ที่ยังไม่ assign — วัดด้วย `toascii.json` ของ WPT: ผ่าน 72/87, อีก 15 กรณีอยู่ในรายการยกเว้นพร้อมเหตุผล (NFC 10, Bidi 2, ตาราง mapping 2, unassigned 1) และกรณีที่เริ่มผ่านจะทำให้ test fail เพื่อให้รายการไม่ค้าง
   - Domain ที่เป็น ASCII ล้วนถูก lowercase เท่านั้น (ตาม spec ปัจจุบันเพื่อความเข้ากันได้กับเว็บ)
   - **ความเสี่ยงที่เหลือและยอมรับในเฟส 0:** input ที่ต้องพึ่ง NFC/mapping เต็ม (เช่น ตัวอักษร + combining mark ที่ browser อื่นรวมเป็นตัวเดียว) อาจได้ Punycode ต่างจาก browser อื่น ผลคือเชื่อมต่อไปชื่อ DNS ที่ต่างกัน ไม่ใช่การรวม origin ที่ควรแยกเข้าด้วยกัน · host allowlist ของ updater ไม่ได้รับผลเพราะเป็น ASCII ล้วน · เฟส 0 ยังไม่มีผู้ใช้ทั่วไปและยังไม่มี address bar
2. **เฟส 1 (M1.4): UTS #46 ครบ เขียนเอง**
   - Punycode encode/decode, mapping table, NFC, การตรวจ label ตามค่าที่ URL Standard กำหนด (non-transitional, `CheckHyphens=false`, `CheckBidi=true`, `CheckJoiners=true`, `UseSTD3ASCIIRules=false`, `VerifyDnsLength=false`)
   - ตารางสร้างจากไฟล์ข้อมูล Unicode ด้วย `xtask` เป็น static data (ไม่มี heap, ไม่มี dependency runtime) · เวอร์ชัน Unicode ที่ใช้ระบุในโค้ดและเอกสาร
   - Label `xn--` ถูก decode และตรวจตาม spec (ปิดความเบี่ยงเบนของเฟส 0)
   - ผ่านกรณี IDNA ของ `urltestdata.json` และ `IdnaTestV2`
3. **การแสดงผล (เฟส 3):** นโยบายว่าจะแสดง Unicode หรือ Punycode ใน address bar (กัน homograph: script ผสม, ตัวอักษรที่ทำให้สับสน) เป็นความรับผิดชอบของ shell ไม่ใช่ `resincore-url` — `resincore-url` ให้ทั้งสองรูปและข้อมูล script ต่อ label
4. API ของ `Url` ไม่เปลี่ยนระหว่างข้อ 1 → 2: `Host::Domain(String)` เป็น ASCII (Punycode) เสมอ

## Consequences

- (+) เฟส 0 รองรับ domain ไทยได้แล้ว และผ่าน WPT URL ครบ
- (+) ไม่มี dependency ภายนอกใน `resincore-url` ทั้งสองระยะ
- (−) เฟส 0: input ที่ต้องใช้ NFC/ตาราง UTS #46 เต็มอาจต่างจาก browser อื่น (ดูความเสี่ยงที่เหลือในข้อ 1) — ต้องปิดใน M1.4 ก่อนมี address bar
- (−) เฟส 0: label `xn--` ที่ผิดรูปถูกยอมรับ → DNS จะปฏิเสธเอง; ไม่มีผลต่อความปลอดภัยของ origin
- (−) ต้องอัปเดตตารางเมื่อ Unicode ออกเวอร์ชันใหม่ (งานของ `xtask`, ตรวจด้วย test)
- ตาราง NFC ที่สร้างจะถูกใช้ร่วมกับ `resincore-text`/ResinCoreScript ภายหลัง (ย้ายไป `resincore-common`)

## Alternatives

- **ใช้ crate `idna`/`url`** — ขัดกับการที่ URL parser เป็นส่วน engine ที่เขียนเอง และดึง dependency เข้า crate ฐานล่างสุด
- **ปล่อยผ่าน host ที่ไม่ใช่ ASCII แบบ percent-encode หรือ lowercase อย่างเดียว** — ช่องโหว่ origin confusion; ปฏิเสธเด็ดขาด
- **ทำ UTS #46 ครบในเฟส 0** — ถูกต้องกว่าแต่เลื่อนของที่รันได้ชิ้นแรกโดยที่เฟส 0 ไม่มีผู้ใช้ของ IDN
- **Punycode อย่างเดียวไม่มี mapping/NFC** — ได้ผลผิดกับ input ที่ต้อง map (ตัวพิมพ์ใหญ่, รูป compatibility) ซึ่งแย่กว่าการปฏิเสธ
