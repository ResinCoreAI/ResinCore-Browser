# 0036 — VM2: shape + inline cache, string แบบ Latin-1/UTF-16/rope และ compile ฟังก์ชันแบบ lazy ด้วยการ parse ช่วงของมันใหม่

- **Status:** Accepted
- **Date:** 2026-12-09
- **Deciders:** ResinCore core team
- **สืบจาก:** [design/phase-4.md §4, §6, §8.2, §19.2 WP-VM2](../design/phase-4.md), [ADR 0035](0035-js-benchmarks-and-js-light-10.md)

## Context

VM1 เก็บ property เป็น `Vec` + `HashMap` เมื่อเกิน 8 ตัว (ทุก `obj.x` ต้องค้นหา), string เป็น UTF-16 ทั้งหมด (`Box<[u16]>`, `+` คัดลอกทั้งก้อน) และ compile ทุกฟังก์ชันตอนโหลด script · BN4 (ADR 0035) วัดได้ว่า parse + compile bundle 1 MiB ใช้ 130 ms (เป้า < 60) · acceptance ของ VM2: `js.realm_bytes` ≤ 1.5 MiB, test ที่พิสูจน์ว่า `obj.x` ในลูปไม่ค้น hash, `js.interp_ratio` วัดได้, test262 ไม่ถอย

## Decision

1. **Shape (`Heap::shapes`):** tree ของ transition `(parent, key, attrs)` · `PropertyMap` เก็บ entry ตามเดิม + `shape: u32` ซึ่ง entry ที่ i ตรงกับ node ที่ i บนทางจาก root · object เข้า dictionary mode (`DICT_SHAPE`, ไม่ cache) เมื่อเกิน 64 property, มี key แบบ index, ลบ property ที่ไม่ใช่ตัวสุดท้าย หรือเปลี่ยน attribute · tree จำกัดที่ 2^20 node และ GC สร้างใหม่จาก object ที่ยังอยู่เมื่อโตเกิน 2 เท่าของครั้งก่อน (ล้าง cache ทุกตัว)
2. **Inline cache (`vm/ic.rs`):** หนึ่ง slot ต่อ `GetProp`/`SetProp` (`Code::ics`) · ชนิด `Own{shape, slot}`, `Proto{shape, chain ≤ 4, slot}` (ตรวจ shape ของทุก prototype ทุกครั้ง), `Add{from, to, chain}` (ตรวจทั้ง chain ถึง null และ extensible) · ไม่ cache proxy, typed array, module namespace, accessor และ `length` · `GetGlobal`/`SetGlobal` มี cache ของ entry ของ global object ด้วย · `Runtime::property_lookups()` นับการค้นหาเพื่อ test
3. **String (`vm/jsstr.rs`):** `StrData` = `Latin1(Box<[u8]>)` | `Utf16(Rc<[u16]>)` | `Rope{left, right, len, depth}` · string แบน เก็บในแบบที่เล็กที่สุดเสมอ · ผลของ `+` ที่ยาว ≥ 256 unit เป็น rope, `rope + สั้น` ต่อ leaf ขวา, ลึกเกิน 1024 → flatten · flatten และ GC mark ใช้ stack ไม่ recursion · อ่านผ่าน `StrView` โดยไม่คัดลอก · RegExp ยังทำงานบน UTF-16 (`wide_units`, cache หนึ่งช่องล้างทุก GC) · intern table ใช้ hash แบบสุ่มต่อ heap และไม่เก็บสำเนาที่สอง
4. **Lazy compile (`compile/lazy.rs`):** script ถูก parse และตรวจ early error ทั้งไฟล์ครั้งเดียวตามเดิม แต่ฟังก์ชันซ้อนเป็น stub (`Code` ที่ยังไม่มี bytecode) ที่เก็บ source ร่วม (`Rc<str>`), span, flag และ id ใน **scope table** ต่อ script (scope, parent, binding ที่อยู่ใน environment slot เท่านั้น) · AST ทิ้งทันทีหลังรอบแรก · การเรียกครั้งแรก parse ใหม่เฉพาะช่วงของฟังก์ชันนั้น โดย **ข้ามตัวฟังก์ชันที่ซ้อนอยู่ข้างใน** (ทิ้งไว้เป็น stub), วิเคราะห์ scope เทียบกับ table แล้ว compile และแทน stub ในที่เดิม · parse ซ้ำล้มหรือเกินขีดของ compiler → `SyntaxError` ตอนเรียก (ไม่ panic) · test เทียบ bytecode ของ eager กับ lazy ว่าเหมือนกันทุกไบต์ (36 กรณี + bundle Vite ทั้งก้อน)
5. **realm แบบ lazy ไม่ทำ:** realm เปล่าอยู่ที่ 248,622 B ต่ำกว่า gate 1.5 MiB มาก

## ผลวัด (Windows x64, release, `opt-level = "s"`, ก่อน → หลัง)

| Metric | ก่อน (main) | หลัง | เป้า |
|---|---|---|---|
| `js.realm_bytes` | 239,492 | 248,622 | ≤ 1,572,864 ผ่าน |
| `js.parse_compile_1mb_ms` | 130–135 | 74 | < 60 (R1) — ยังไม่ผ่าน แต่ผ่าน budget 120 · parse อย่างเดียว ≈ 45 ms |
| heap ที่ค้างหลัง compile bundle 1 MiB | +8.2 MB | +0.45 MB | — |
| compile ทุกฟังก์ชัน (4,430) หลัง lazy | — | ≈ 150 ms (≈ 1.07 เท่าของ eager) | — |
| `js.gc_pause_ms_p99` | 9–12 | 10–12 | < 20 ผ่าน |
| `mem.jslight10_tab_mean` (debug) | 9.4 MB | 8.8 MB | < 60 MB ผ่าน |
| `obj.x + obj.y` ในลูป 100k รอบ | 1 ครั้งต่อการอ่าน (เกิน 8 property) | ค้น 37 ครั้งทั้งลูป | test `vm_shapes.rs` |

`benches/js` (ms): fib 25→20, objects 330→181, classes 102→110, closures 166→155, arrays 77→74, strings 167→66, regexp 75→90, json 118→124, collections 148→121 · geomean เร็วขึ้น ≈ 18% · test262 runtime 17,545 ผ่าน (เท่าเดิม)

## Consequences

- ตัวเลขทุกตัวของ M4.5 ที่วัดได้ผ่าน budget ยกเว้น `js.parse_compile_1mb_ms` ซึ่งยังเกินเป้า R1 (74 ms): ที่เหลือคือ parser (45 ms) — ทางต่อไปคือ pre-parse ที่ข้าม body ของฟังก์ชันโดยไม่สร้าง AST
- regexp ช้าลง ≈ 20% เพราะ input แบบ Latin-1 ต้องขยายเป็น UTF-16 ก่อน match · ทางแก้คือ matcher ที่อ่าน `StrView` ตรง ๆ
- `classes` ช้าลงเล็กน้อย (constructor อ่าน `prototype` ทุก `new`, ยังไม่ cache)
- โค้ดที่อ่าน string ต้องใช้ `StrView`/`str_units` (คืน `Cow`) แทนการยืม `&[u16]` ตรง ๆ
- `RuntimeLimits::max_native_depth` ลดจาก 64 เป็น 48: ใน debug build แต่ละชั้นของ builtin → JS ใช้ stack ราว 15 KB และ 64 ชั้นเหลือที่ว่างแค่ ~6% ของ 1 MiB (Windows) จนล้นบน macOS arm64 · release ใช้ stack น้อยกว่ามากและ renderer รันบน thread 8 MiB · ทาง cache และ lazy compile ถูกย้ายออกจาก frame ของ dispatch loop (`#[inline(never)]`) ด้วย
- ฟังก์ชันที่ไม่เคยถูกเรียกไม่มี bytecode เลย: bundle ใหญ่ที่ใช้โค้ดส่วนน้อยกินแรมน้อยลงมาก

## ยังไม่ทำ

- cache ของ `typeof` global และ getter, cache ของ `prototype` ใน `new`
- `String.prototype` ส่วนใหญ่ (replace, split, case, pad) ยังแปลงเป็น `Vec<u16>`
- RegExp บน Latin-1 โดยตรง
- pre-parse ที่ไม่สร้าง AST ของ body ฟังก์ชัน
- realm แบบ lazy (§9.1)
