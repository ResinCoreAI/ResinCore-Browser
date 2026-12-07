# 0023 — Engine ข้อความสำหรับทุกภาษา: shaper ของเราเอง และการแจกจ่ายฟอนต์แบบชุดดาวน์โหลดที่ลงนาม

- **Status:** Proposed (รอเจ้าของโปรเจกต์ตัดสิน — คำถามเปิดใน [design/languages.md §22](../design/languages.md#22-คำถามเปิดสำหรับเจ้าของโปรเจกต์))
- **Date:** 2026-12-07
- **Deciders:** ResinCore core team
- **สืบจาก:** [ADR 0011](0011-dependency-and-unsafe-policy.md), [ADR 0017](0017-fonts.md), [ADR 0018](0018-thai-dictionary.md), [design/auto-update.md](../design/auto-update.md), [design/languages.md](../design/languages.md)

## Context

เจ้าของกำหนดให้ browser รองรับทุกภาษา · ตอนนี้ `resincore-text` ทำละตินและไทยครบ แต่ script อื่นไม่มี bidi, ไม่มี shaper เฉพาะ script, font parser รับเฉพาะ `glyf` (CFF ถูกปฏิเสธ), ไม่มี color glyph, และ fallback รู้จัก coverage แค่ 4 script ([design/languages.md §2](../design/languages.md#2-สถานะปัจจุบัน-หลักฐานจากโค้ด))

สองคำถามที่กำหนดรูปของงานทั้งหมด:

1. **Shaping/bidi/segmentation ของทุก script** เขียนเองหรือใช้ engine ที่มีอยู่ (HarfBuzz, rustybuzz/harfrust, ICU4X, swash)
2. **ฟอนต์ของ script ที่ OS ไม่มี** มาจากไหน — binary มี gate 12 MiB และ headroom ประมาณ 4 MB ขณะที่ Noto Sans CJK หนึ่งภูมิภาคหนึ่งน้ำหนักประมาณ 16 MB และชุด Noto ครบทุก script รวมหลายร้อย MB

## Decision

1. **Engine ข้อความทั้งหมดเขียนเอง** — shaping (ทั้ง OT engine และ complex shaper ต่อ script: Arabic, Hebrew, Indic, Khmer, Myanmar, USE, Hangul, Thai/Lao), bidi (UAX #9), itemization, line/word breaking, normalization ที่ shaper ใช้ · ไม่มี HarfBuzz, rustybuzz/harfrust, ICU/ICU4X, swash หรือ engine ข้อความอื่นใน dependency ของ binary ที่แจก · ตรงกับ ADR 0011 ข้อ A (text shaping/segmentation เป็น engine หลัก) — ADR นี้ยืนยันว่า "ทุกภาษา" ไม่ใช่เหตุผลให้ยกเว้น
2. **Oracle สำหรับ test เท่านั้น:** อนุญาต crate `resincore-text-oracle` (`publish = false`) ที่มี `harfrust` (MIT) เป็น dependency เพื่อ differential test/fuzz ของ shaper · crate นี้ห้ามอยู่ใน dependency ของ binary ใด (ตรวจใน `cargo xtask ci` แบบ `resincore-testutil`) และไม่ถูกคอมไพล์ใน CI ปกติของทุก PR (รัน nightly และก่อนปิด milestone) · ผลที่คาดหวังของ shaping test ถูก commit เป็นข้อมูล จึงไม่ผูก test ปกติกับ oracle · ต้องผ่านเกณฑ์ ADR 0011 ข้อ B ในหมวด "เครื่องมือ build/test" (version, license, transitive) ตอนเพิ่ม
3. **ข้อมูล Unicode** (Script, Script_Extensions, Bidi, Joining, Indic categories, Vertical_Orientation, Emoji, decomposition) และตาราง USE สร้างด้วย `cargo xtask gen` จากไฟล์ต้นทางที่ pin ใน `data-sources.lock` และ commit เป็น static data — ตามกติกาเดิมของ ADR 0011 ข้อ A แถว Codec/ข้อมูล · ไม่คัดตารางจาก HarfBuzz/ICU
4. **ฟอนต์:**
   - ฟอนต์ที่ฝังใน binary คงเดิม (ละติน + ไทย, ADR 0017) — ไม่ฝังฟอนต์ของ script อื่น
   - ฟอนต์ของ OS มาก่อนเสมอ โดยมีลำดับ fallback ต่อ script ต่อ OS และเลือกฟอนต์ทีละ grapheme cluster
   - **ชุดฟอนต์ดาวน์โหลดได้ (font pack):** ฟอนต์ Noto (OFL 1.1) แบ่งตามกลุ่ม script, host เป็น asset ของ GitHub Release ใน host allowlist เดิมของ updater, manifest ลงนามด้วย ed25519 (ตรวจบน byte ดิบก่อน parse ด้วย `aws-lc-rs` ที่มีอยู่) ด้วย **key แยกจาก key ของ update**, ทุกไฟล์มี SHA-256 และขนาด, ติดตั้งแบบ atomic ใน data dir ที่แชร์ทุก profile, parse ใน renderer ที่ sandbox เท่านั้น
   - **ไม่ดาวน์โหลดอัตโนมัติ** ตอนเปิดหน้า (เพราะเผยภาษาที่ผู้ใช้อ่าน) — แจ้งในแถบของหน้าและให้ผู้ใช้ติดตั้งเอง หรือติดตั้งล่วงหน้าจาก settings/installer
   - เมื่อไม่มีฟอนต์ใดเลย วาด hex box ที่บอก code point แทน `.notdef`
5. **Data pack:** dictionary/ข้อมูลภาษาที่ใหญ่เกินงบ binary (`cjdict`, hyphenation pattern, dictionary SEA ส่วนที่เกิน 1 MiB) ใช้กลไกเดียวกับข้อ 4 (manifest เดียว, ประเภท `data`) และ engine ต้องทำงานถูกต้อง (แบบลดระดับ) เมื่อไม่มี pack
6. **งบขนาด binary** ของงานภาษาทั้งหมด ≤ 2 MiB บน Linux ภายใต้ gate เดิม ([design/languages.md §16.1](../design/languages.md#161-ขนาด-binary-วัดบน-linux-ตาม-phase-3-3-ข้อ-4)) · ถ้า headroom ไม่พอ ข้อมูลย้ายไป pack ก่อนพิจารณาขยับ gate

## Consequences

- (+) เส้น "engine เอง" ไม่ขาด; งบเวลา/heap/เพดานของ shaping อยู่ในมือเรา (`FontLimits`, budget ต่อ run) และไม่มี `unsafe` ใน `resincore-text`
- (+) ขนาด binary โตตามโค้ด (ประมาณ 1–2 MiB) ไม่ใช่ตามฟอนต์ (หลายร้อย MB)
- (+) ใช้ของที่มีอยู่ซ้ำ: ed25519/SHA-256 ของ updater, `resincore-inflate`, `resincore-image` (PNG ของ CBDT/sbix), dictionary trie ของไทย
- (−) งานใหญ่: complex shaper ทุกกลุ่มรวมประมาณ XL และความถูกต้องใน edge case ตามหลัง HarfBuzz ในช่วงแรก — ลดด้วย oracle (ข้อ 2), ฟอนต์อ้างอิง 2 ตัวต่อ script และผู้อ่านภาษาจริงตรวจ
- (−) ผู้ใช้ Linux ที่ไม่มีฟอนต์ต้องกดติดตั้ง pack หนึ่งครั้ง; ผู้ใช้ทุก OS ที่ไม่มีฟอนต์ script หายากต้องทำเช่นกัน
- (−) มี key ลงนามเพิ่มอีกหนึ่งตัวที่ต้องดูแล และ release workflow ของ pack แยกจากของ binary

## Alternatives

- **`rustybuzz`/`harfrust` ใน binary** — ถูกต้องเกือบเท่า HarfBuzz ทันทีและเป็น pure Rust แต่เป็น engine หลัก (ต้องแก้ ADR 0011 ข้อ A), ซ้อนกับ font parser/OTL ที่มีอยู่, เพิ่มขนาดประมาณ 0.5–1 MB และเพดานทรัพยากรไม่ใช่ของเรา · **ทางถอย:** ถ้าเจ้าของเห็นว่าเวลาสำคัญกว่าเส้น engine-เอง ให้ใช้เฉพาะ complex shaper ผ่าน interface ของเรา (`ShapeRequest` → `GlyphRun`) แล้วแทนทีละ script ภายหลัง — ต้องเป็น ADR ใหม่ที่แก้ ADR 0011
- **HarfBuzz (C++) ผ่าน FFI** — ถูกต้องที่สุด แต่ต้องมี C++ toolchain (ขัด ADR 0011 ข้อ B.6), มี `unsafe` และ parse ฟอนต์ไม่น่าเชื่อถือด้วยโค้ด C++
- **ICU4X สำหรับ bidi/segmentation** — ครบ แต่ซ้อนกับ segmenter ไทยและตาราง UAX ที่เรามีแล้ว และเป็น engine หลัก
- **ฝังฟอนต์ทุก script** — เกิน budget หลายสิบเท่า
- **ฝังฟอนต์ subset ขนาดเล็กต่อ script (เฉพาะอักขระพบบ่อย)** — ไม่ครบ (CJK ต้องการหลายพันตัว), ผลลัพธ์ "บางตัวมีบางตัวไม่มี" แย่กว่าไม่มี, และ subset ของ Arabic/Indic ที่ตัด GSUB ทำให้รูปผิด
- **ดาวน์โหลดฟอนต์อัตโนมัติจาก Google Fonts หรือ CDN ภายนอก** — เผยภาษาที่อ่านให้ third party และพึ่ง host ที่เราไม่ควบคุม
- **ไม่ทำ pack, ให้ผู้ใช้ติดตั้งฟอนต์ใน OS เอง** — ใช้ได้กับผู้ใช้ที่รู้วิธี แต่ขัดเป้า "ไม่มีสี่เหลี่ยม" · ยังเป็นทางที่รองรับ (FontIndex สแกนฟอนต์ระบบอยู่แล้ว)
