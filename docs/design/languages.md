# Design — รองรับทุกภาษา (Languages)

> สถานะ: **Proposed** — รอเจ้าของโปรเจกต์อนุมัติ (§22) · เป็นเอกสารออกแบบข้ามเฟส ไม่ใช่ design doc ของเฟสใดเฟสหนึ่ง: แต่ละ milestone ใน §20 ต้องถูกยกไปเขียนรายละเอียดใน design doc ของเฟสที่มันลง (กติกาของ [ROADMAP](../ROADMAP.md))
> การตัดสินใจหลักอยู่ใน [ADR 0023](../decisions/0023-text-engine-for-every-language.md) · สืบจาก [ARCHITECTURE §10](../ARCHITECTURE.md#10-ภาษาไทย), [phase-2.md §5–§6](phase-2.md#5-resincore-text-font--shaping), [phase-3.md §9.3, §17](phase-3.md)
> รูปแบบและกติกาสืบจาก [phase-3.md](phase-3.md) · ตัวเลขทุกตัวที่ไม่ได้มาจากการวัดเขียนว่า "ประมาณ" และต้องถูกแทนด้วยค่าที่วัดได้โดย WP ที่ทำมัน

## สารบัญ

1. [เป้าหมายและสิ่งที่ไม่ทำ](#1-เป้าหมายและสิ่งที่ไม่ทำ)
2. [สถานะปัจจุบัน (หลักฐานจากโค้ด)](#2-สถานะปัจจุบัน-หลักฐานจากโค้ด)
3. [นิยาม "ทุกภาษา" และการวัด coverage](#3-นิยาม-ทุกภาษา-และการวัด-coverage)
4. [โครงของ pipeline ข้อความแบบใหม่](#4-โครงของ-pipeline-ข้อความแบบใหม่)
5. [ข้อมูล Unicode](#5-ข้อมูล-unicode)
6. [Bidi (UAX #9) และ inline layout](#6-bidi-uax-9-และ-inline-layout)
7. [Shaping](#7-shaping)
8. [การตัดบรรทัดและการตัดคำ](#8-การตัดบรรทัดและการตัดคำ)
9. [ฟอนต์: parser, fallback, การแจกจ่าย](#9-ฟอนต์-parser-fallback-การแจกจ่าย)
10. [Encoding แบบ multi-byte ของ CJK](#10-encoding-แบบ-multi-byte-ของ-cjk)
11. [Vertical writing mode](#11-vertical-writing-mode)
12. [Emoji](#12-emoji)
13. [IME และการแก้ข้อความต่อ script](#13-ime-และการแก้ข้อความต่อ-script)
14. [พฤติกรรมที่ขึ้นกับ `lang`](#14-พฤติกรรมที่ขึ้นกับ-lang)
15. [แผนทดสอบ](#15-แผนทดสอบ)
16. [งบหน่วยความจำ ความเร็ว และขนาด binary](#16-งบหน่วยความจำ-ความเร็ว-และขนาด-binary)
17. [ความปลอดภัยและ fuzz target](#17-ความปลอดภัยและ-fuzz-target)
18. [ความเสี่ยง](#18-ความเสี่ยง)
19. [ลำดับ milestone](#19-ลำดับ-milestone)
20. [Work package](#20-work-package)
21. [ข้อเสนอการแก้ ROADMAP](#21-ข้อเสนอการแก้-roadmap)
22. [คำถามเปิดสำหรับเจ้าของโปรเจกต์](#22-คำถามเปิดสำหรับเจ้าของโปรเจกต์)

---

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**เป้าหมาย:** หน้าเว็บในภาษาใดก็ได้ที่มีอยู่ใน Unicode แสดงผล ตัดบรรทัด เลือก แก้ไข และพิมพ์ได้ถูกต้อง เมื่อเครื่องมีฟอนต์ของ script นั้น (หรือผู้ใช้ติดตั้งชุดฟอนต์ของเรา, §9.4) — โดย **ไม่เสียจุดยืนเดิม**: engine เขียนเอง ([ADR 0011](../decisions/0011-dependency-and-unsafe-policy.md)), เร็ว เบา, ไทยมาก่อน, หน้าละติน/ไทยไม่ช้าลงเพราะงานนี้ (§16.3)

**ไม่ทำ (จนกว่าจะมี ADR ใหม่):**

- ฝังฟอนต์ของทุก script ใน binary (§9.4 อธิบายเหตุผลเชิงตัวเลข)
- ใช้ HarfBuzz, ICU, rustybuzz/harfrust, swash, ICU4X หรือ engine ข้อความอื่นใน binary ที่แจก (engine หลักตาม ADR 0011 ข้อ A; ทางเลือกและ trade-off อยู่ใน §7.1 และ ADR 0023)
- `word-break: auto-phrase` (ต้องใช้โมเดล ML ของภาษาญี่ปุ่น), spellcheck, การแปลหน้า, input method ของเราเอง (ใช้ IME ของ OS เสมอ)
- ตาราง `SVG ` ใน OpenType (ฟอนต์ emoji แบบ SVG) — ใช้ COLR/CBDT/sbix (§12)
- UI ของ shell เป็นภาษาอื่นนอกจากไทย/อังกฤษ และ UI แบบ RTL ของ shell (แยกเป็นงาน localization ภายหลัง; เอกสารนี้ครอบคลุม **เนื้อหาเว็บ** และช่องพิมพ์ของ shell เช่น address bar)

## 2. สถานะปัจจุบัน (หลักฐานจากโค้ด)

ตรวจที่ `main` @ `5b3fc71` (2026-12-07)

| ส่วน | สถานะ | หลักฐาน |
|---|---|---|
| Script itemization | 6 ค่า: `Common`, `Latin`, `Greek`, `Cyrillic`, `Thai`, `Other` — ตารางช่วง code point เขียนมือ, ไม่มี `Script_Extensions`, ทุก script อื่นเป็น `Other` และถูก shape ด้วย `DFLT` | `crates/resincore-text/src/shape/mod.rs` (`Script::of_char`, `Script::runs`) |
| ทิศทาง | ไม่มี bidi เลย: `ShapeRequest` เป็น "one script, left-to-right", `GlyphRun::clusters` ต้องไม่ลดลง ("left-to-right text only in phase 2") | `shape/mod.rs` (doc ของ `ShapeRequest`, `GlyphRun`) |
| CSS | ไม่มี `direction`, `unicode-bidi`, `writing-mode`, `text-orientation` ใน `resincore-css`; `:lang()` มีแล้ว | `crates/resincore-css/src/selector.rs:461`; grep ไม่พบ property ทั้งสี่ |
| HTML | atom `dir`, `lang` มีใน DOM แต่ไม่มีใครอ่านไปทำ layout | `crates/resincore-dom/src/tests.rs`, `resincore-html/src/tree/body.rs` |
| Shaper | OpenType layout ทั่วไป: GSUB type 1–8, GPOS type 1, 2, 4–9 — **ไม่มี GPOS type 3 (cursive)** ที่ Arabic/Nastaliq ต้องใช้ · ขั้น preprocess เฉพาะไทย (`ำ`, PUA, bbox fallback) · ไม่มี shaper เฉพาะ script อื่น · feature ค่าเริ่มต้นเป็นชุดเดียวทุก script | `shape/otl.rs:503-521`, `shape/thai.rs` |
| Font parser | `cmap` format 4/12 เท่านั้น (**ไม่มี format 14** — variation selector), `glyf` เท่านั้น: **CFF ถูกปฏิเสธ** (`FontError::Unsupported("CFF outlines")`) ซึ่งตัดฟอนต์ CJK ส่วนใหญ่ (Noto Sans CJK, Source Han เป็น CFF) · ไม่มี `vhea`/`vmtx`/`VORG`, `COLR`/`CPAL`, `CBDT`/`CBLC`, `sbix`, variable font | `crates/resincore-text/src/font/mod.rs:5-7`, `font/tables.rs:63-112` |
| Font fallback | `FontIndex` เก็บ coverage 4 bit (Latin/Greek/Cyrillic/Thai) ที่ได้จากการ probe อักษร 4 ตัวต่อ script · `FontSet::font_for` เลือกทีละ **character** (ไม่ใช่ทีละ cluster) · ไม่มีรายชื่อฟอนต์ fallback ต่อ OS ในโค้ด (ARCHITECTURE §10.2 ระบุไว้แต่ยังไม่ได้ทำ) | `font/index.rs:37-74`, `font/set.rs:215-231` |
| ฟอนต์ฝัง | Noto Sans (Latin-Greek-Cyrillic, 431 KB) + Noto Sans Thai (21 KB) | [ADR 0017](../decisions/0017-fonts.md) |
| Raster | glyph แบบ grayscale เท่านั้น ไม่มี color glyph | `crates/resincore-gfx/src/glyph.rs` |
| Line breaking | UAX #14 ของ Unicode 18.0 ครบ (LB1–LB31) ผ่าน `LineBreakTest.txt` · ไทยใช้ dictionary · **SA อื่น (ลาว เขมร พม่า ไทธรรม) ตัดที่ขอบ grapheme** · `word-break`, `line-break` (รวม CJ/strict/loose/anywhere) ทำแล้ว | `crates/resincore-text/src/linebreak.rs:1-13`, `tests/linebreak_conformance.rs` |
| Word/grapheme | UAX #29 grapheme และ word ครบตาม test ของ Unicode 18.0; ไทยใช้ dictionary สำหรับ double-click | `segment/word.rs`, `segment/grapheme.rs` |
| Encoding | UTF-8/16 + single-byte 28 ตัว; CJK multi-byte (Shift_JIS, EUC-JP, ISO-2022-JP, GBK, gb18030, Big5, EUC-KR) **รู้จัก label แต่ไม่มี decoder** (`Kind::NoDecoder`) | `crates/resincore-encoding/src/lib.rs:1-44` |
| IME | `winit::Ime::{Preedit, Commit}` → `ImeEvent`, `SetImeArea` → `set_ime_cursor_area` · preedit มีแค่ข้อความ + ช่วง cursor (ไม่มีข้อมูล clause) · test headless ใช้ข้อความญี่ปุ่น; IME จริงตรวจด้วยมือ | `apps/resincore-shell/src/window/input.rs:162-180`, `window/driver.rs:493` |
| Shaping cache | key ไม่มีภาษาและ feature ("`TextShaper` shapes without language or features") | `crates/resincore-layout/src/adapters.rs` (doc ของ `ShapeCache`) |
| Binary | gate 12 MiB วัดจาก Linux; headroom ประมาณ 4.4 MB ก่อน wave B/C ต่อสาย codec (phase-3 §23 ข้อ 10) | `xtask/src/main.rs:98`, `benches/budgets.toml:30` |

สรุป: ละตินและไทยทำครบทุกชั้น · กรีกและซีริลลิกใช้ได้เพราะฟอนต์ฝังครอบคลุมและไม่ต้อง shape ซับซ้อน · script อื่นทั้งหมดจะได้ "glyph ที่ถูกตัวแต่ผิดรูป ผิดทิศ หรือเป็นสี่เหลี่ยม"

## 3. นิยาม "ทุกภาษา" และการวัด coverage

### 3.1 นิยาม

"ทุกภาษา" = **ทุก script ใน `Scripts.txt` ของ Unicode เวอร์ชันที่ repo ใช้ (ตอนนี้ 18.0)** ยกเว้น `Common`/`Inherited`/`Unknown` (ประมาณ 170 script — นับจริงด้วย `xtask lang-coverage`, §3.3) โดยมีเงื่อนไขว่า **มีฟอนต์ที่แจกต่อได้ของ script นั้น** (ในทางปฏิบัติคือมีใน Noto) · ภาษาที่ใช้ script เดียวกันได้ประโยชน์ร่วม แต่ความถูกต้องเฉพาะภาษา (เช่น `locl` ของเซอร์เบีย, การตัดคำของภาษาญี่ปุ่นกับจีน) ถูกนับแยกในระดับ L4

### 3.2 ระดับการรองรับต่อ script

| ระดับ | ความหมาย | วิธีตรวจ (อัตโนมัติ) |
|---|---|---|
| **L0 แสดงได้** | ไม่มีสี่เหลี่ยม เมื่อมีฟอนต์ใน `FontIndex` หรือชุดฟอนต์ · glyph ถูกตัว | หน้า sample ต่อ script → ไม่มี glyph 0 (`.notdef`) ใน display list |
| **L1 รูปถูก** | shaping ถูกต้อง (การเชื่อม, reorder, mark) และทิศถูกต้อง | shaping test เทียบผลที่คาดหวัง (§15.2) ≥ 99% + reftest ต่อ script ผ่าน |
| **L2 ตัดบรรทัดถูก** | ตัดบรรทัดและเลือกคำ (double-click) ตามธรรมเนียมของ script | conformance (UAX #14/#29) + ชุดทองของ script ที่ใช้ dictionary |
| **L3 แก้ไขได้** | caret, selection, Backspace/Delete, IME ทำงาน | test headless ของ editing model ต่อ script + ตรวจ IME ด้วยมือ (§13) |
| **L4 ตามภาษา** | พฤติกรรมที่ขึ้นกับ `lang` (§14) ถูกต้องสำหรับภาษาหลักของ script | test ต่อภาษา |

### 3.3 การวัด

- `cargo xtask lang-coverage` อ่าน `Scripts.txt` + ตาราง capability ในโค้ด (`resincore-text::coverage::SCRIPT_SUPPORT`, สร้างจาก test ที่ผ่าน — ไม่ใช่เขียนมือ) แล้วเขียน `docs/benchmarks/lang-coverage.md`: ตาราง script × L0–L4, จำนวน script ต่อระดับ, และ **ร้อยละของผู้ใช้ภาษา** (ถ่วงด้วยจำนวนผู้ใช้จาก CLDR `supplementalData.xml` `languagePopulation` — ข้อมูล Unicode License, ต้องตรวจตามกติกา ADR 0019)
- ตัวชี้วัดหลัก (det, ใน `budgets.toml` เป็นค่าขั้นต่ำ — ห้ามถดถอย): `lang.scripts_l0`, `lang.scripts_l1`, `lang.population_l2_pct`
- `resincore://languages` แสดงตารางเดียวกันจากข้อมูลใน binary + สถานะฟอนต์ของเครื่องนั้น (script ใดไม่มีฟอนต์ → ลิงก์ไปติดตั้งชุดฟอนต์ §9.4)
- เป้าปลายทาง: ทุก script ที่มีฟอนต์ใน Noto ถึง L1; script ที่มีผู้ใช้รวม ≥ 99% ของประชากรที่อ่านออกถึง L3

## 4. โครงของ pipeline ข้อความแบบใหม่

```text
IFC text (logical)                                   ┐
  │ 1. bidi levels (UAX #9, §6) — ข้ามได้เมื่อไม่มี RTL  │ resincore-text::bidi
  │ 2. itemize: script (+Script_Extensions), level,    │ resincore-text::itemize
  │    font (ทีละ cluster), lang, style                 │
  │ 3. shape ทีละ item (ShapeRequest + direction, lang)│ resincore-text::shape (+ shaper ต่อ script)
  │ 4. line breaks (UAX #14 + dictionary ต่อ script)   │ resincore-text::linebreak
  │ 5. วางบรรทัดในลำดับ logical (inline.rs ปัจจุบัน)   ┘ resincore-layout::inline
  │ 6. ต่อบรรทัด: reorder ตาม level (L1–L4), mirror, แยก inline box ที่ถูกตัดโดยทิศ
  ▼
fragment แบบ visual → paint
```

การเปลี่ยน API ที่สำคัญ (ทุกอันเป็น additive หรือมี default ที่ให้ผลเดิมกับละติน/ไทย):

- `Script` เปลี่ยนจาก enum 6 ค่าเป็น `Script(u8)` ที่ครอบทุก script ของ Unicode (ค่าคงที่ `Script::LATIN`, `Script::THAI`, … สร้างโดย xtask จาก ISO 15924) · `Script::of_char` อ่านจากตาราง UCD (§5)
- `ShapeRequest` เพิ่ม `direction: Direction` (`Ltr`/`Rtl`/`Ttb`), `language: Language` (BCP 47 แบบ interned → OpenType language system tag), `features` เดิม
- `GlyphRun::clusters` ของ run แบบ RTL **ลดลงได้** (glyph เรียงตามลำดับ visual) — layout ต้องไม่สมมติว่าไม่ลดลงอีกต่อไป (มี debug assert ตามทิศ)
- `FontSet::select` รับ grapheme cluster ทั้งก้อน (ไม่ใช่ `char`) และ `Language`
- `ShapeCache` key เพิ่ม `direction`, `language`, `features`

## 5. ข้อมูล Unicode

ทุกตารางสร้างโดย `cargo xtask gen ucd` จาก UCD ที่ pin ใน `xtask/data-sources.lock` (Unicode License v3, vendored LICENSE แล้วใน `crates/resincore-text/tests/data/unicode/`) และ commit เป็น `.rs` แบบ static (ไม่มี heap ไม่มีเวลาโหลด — แบบเดียวกับ `linebreak/tables.rs`) · ตารางที่ต้องเพิ่ม:

| ตาราง | ไฟล์ UCD | ใช้ใน |
|---|---|---|
| Script, Script_Extensions | `Scripts.txt`, `ScriptExtensions.txt` | itemization, font fallback, IDN spoof policy |
| Bidi_Class, Bidi_Paired_Bracket(_Type), Bidi_Mirroring_Glyph | `extracted/DerivedBidiClass.txt`, `BidiBrackets.txt`, `BidiMirroring.txt` | bidi (§6) |
| Joining_Type, Joining_Group | `ArabicShaping.txt` | Arabic, Syriac, N'Ko, Mongolian, Adlam, Hanifi Rohingya, … |
| Indic_Syllabic_Category, Indic_Positional_Category | `IndicSyllabicCategory.txt`, `IndicPositionalCategory.txt` | Indic shaper และ USE (§7.3–§7.4) |
| Vertical_Orientation | `VerticalOrientation.txt` (UAX #50) | vertical text (§11) |
| Emoji, Emoji_Presentation, Emoji_Modifier(_Base), Extended_Pictographic | `emoji/emoji-data.txt` | emoji (§12) — Extended_Pictographic มีแล้วในตาราง line break |
| Canonical decomposition/composition, CCC | `UnicodeData.txt`, `CompositionExclusions.txt` | normalization ที่ shaper ต้องใช้ (decompose/compose ตามที่ฟอนต์มี glyph, mark reordering ตาม CCC) และ `String.prototype.normalize` ในเฟส 4 |
| General_Category (บางส่วน) | `extracted/DerivedGeneralCategory.txt` | default ignorables, mark detection (ตอนนี้ `buffer::is_mark_char` ใช้ช่วงเขียนมือ) |

- รูปแบบตาราง: two-level lookup (block 256 code point → index) แบบเดียวกับตาราง line break · งบรวม **≤ 160 KiB** ใน `.rodata` (ประมาณ; วัดโดย WP-UC)
- ตาราง USE (Universal Shaping Engine) ไม่ได้อยู่ใน UCD โดยตรง: สร้างจาก Indic_Syllabic_Category + Indic_Positional_Category + General_Category ตามกฎในเอกสาร "Creating and supporting OpenType fonts for the Universal Shaping Engine" ของ Microsoft (เราเขียน generator เอง — ไม่คัดตาราง ของ HarfBuzz) พร้อมรายการ override ที่ commit ไว้และมีเหตุผลทุกบรรทัด
- ทุกครั้งที่ขึ้น Unicode เวอร์ชันใหม่ ให้รัน `xtask gen ucd --check` ใน CI เหมือน `gen linebreak --check`

## 6. Bidi (UAX #9) และ inline layout

### 6.1 Algorithm (`resincore-text::bidi`)

- ทำ UAX #9 ตามเวอร์ชันของ UCD ครบทุก rule: P2–P3 (paragraph level หรือรับจากผู้เรียก), X1–X10 (explicit embedding/override/isolate, depth สูงสุด 125 ตาม spec), W1–W7, N0 (bracket pair; stack 63 ตาม BD16), N1–N2, I1–I2, L1 (reset whitespace ท้ายบรรทัด) และ L2 (reorder) แยกเป็นฟังก์ชันต่อบรรทัด
- API:
  ```rust
  pub struct BidiParagraph { /* levels ต่อ byte (u8), runs, base level */ }
  pub fn bidi_levels(text: &str, base: BaseDirection, out: &mut BidiParagraph);
  pub fn reorder_line(p: &BidiParagraph, line: Range<u32>, out: &mut Vec<Range<u32>>); // visual runs
  pub fn needs_bidi(text: &str) -> bool; // มี R/AL/AN หรือ explicit control หรือไม่
  ```
- **Fast path:** ถ้า `needs_bidi` เป็น false และ base direction เป็น LTR → ข้ามทั้งหมด (level 0 ทั้งก้อน, ไม่ allocate) · หน้าไทย/ละตินจึงไม่มีต้นทุนเพิ่มนอกจากการสแกน 1 รอบ (เป้า: `text.bidi_scan_mb_ms` < 1 ms ต่อ MB, §16)
- Buffer ใช้ซ้ำแบบ `Scratch` เดิมของ layout · nesting ของ isolate/embedding เกิน 125 → ทำตาม spec (overflow counter) ไม่ใช่ error

### 6.2 CSS และ HTML

- Property ใหม่ใน `resincore-css` (สืบทอด/ไม่สืบทอดตาม spec): `direction` (inherited), `unicode-bidi` (`normal | embed | isolate | bidi-override | isolate-override | plaintext`), `text-align: start | end | match-parent` (มีแค่ left/right/center/justify ตอนนี้ — ตรวจตอนทำ), logical property ที่จำเป็นต่อ RTL: `margin-inline-*`, `padding-inline-*`, `border-inline-*`, `inset-inline-*`, `text-align-last`
- UA stylesheet ตาม HTML §15.3.4: `[dir=ltr|rtl]` → `direction` + `unicode-bidi: isolate`, `bdi` → isolate, `bdo` → `isolate-override`, `dir=auto` → `unicode-bidi: plaintext`-like (HTML "auto directionality": หา strong character ตัวแรกของข้อความ ไม่นับ `bdi`/`script`/`style`/ลูกที่มี `dir`) · `<textarea>`/`<input>` กับ `dir=auto` ใช้ค่าของ value
- `direction` ของ root ส่งผลถึง: ขอบเริ่มของบรรทัด, ลำดับคอลัมน์ของตาราง, `flex-direction: row` (main-start อยู่ขวา), ตำแหน่ง marker ของ list, ฝั่งของ scrollbar และจุดเริ่ม scroll (scroll origin อยู่ขวา, `scrollLeft` ติดลบตาม CSSOM View) · ทำเป็น "inline-start/inline-end" ใน `LayoutStyle` แทน left/right ในจุดที่ spec เป็น logical
- `resincore-dump` (text renderer) แสดงข้อความ RTL ในลำดับ logical พร้อมใส่ RLI/PDI รอบย่อหน้า RTL เพื่อให้ terminal ที่รองรับ bidi แสดงถูก

### 6.3 การผนวกกับ inline layout (`resincore-layout/src/inline.rs`)

1. ตอนสร้าง IFC: ต่อข้อความของทุก text item เป็น **logical text ของ IFC** (มีอยู่แล้วในรูป item + offset) และแทรก control ที่มองไม่เห็นตาม `unicode-bidi` ของ inline box แต่ละตัว (LRI/RLI/FSI…PDI, LRE/RLE…PDF, LRO/RLO…PDF ตาม CSS Writing Modes 4 §2.4) · atomic inline (รูป, inline-block) แทนด้วย U+FFFC (neutral ON)
2. คำนวณ level ครั้งเดียวต่อ IFC (cache คู่กับ shaping cache, invalidate เมื่อข้อความหรือ `direction`/`unicode-bidi` เปลี่ยน)
3. Itemize ตัด run เมื่อ level เปลี่ยนด้วย (นอกเหนือจาก script/font/style) · shape run RTL ด้วย `Direction::Rtl` (shaper จัด glyph ตามลำดับ visual ภายใน run และใช้ `rtlm` + Bidi_Mirroring_Glyph สำหรับวงเล็บ)
4. หาจุดตัดบรรทัดบน logical text เหมือนเดิม — การวัดความกว้างของช่วงยังเป็นผลรวม advance ซึ่งไม่ขึ้นกับลำดับ visual (ยกเว้น kerning ข้ามขอบ run ที่ยอมเสีย)
5. หลังได้บรรทัด: L1 reset level ของ whitespace ท้ายบรรทัด → L2 reorder piece ของบรรทัดตาม level → วาง x จาก inline-start ของบรรทัด (ขวาสำหรับ RTL) · inline box (`<span>` ที่มี border/padding) ที่ถูกแบ่งโดย reorder ได้หลาย fragment: border/padding ด้าน start/end วางตาม CSS Writing Modes §2.4.2 (start edge อยู่ที่ fragment แรกใน logical order ในทิศของ box)
6. Justify และ `text-indent` ทำงานบน inline-start/end · `text-align: start` ของบรรทัด RTL = ชิดขวา
7. `PK::Text { a, b }` เดิมยังใช้ได้ — เพิ่ม `level: u8` ใน `Piece` และขั้น reorder หลัง `break_line`

### 6.4 Caret, selection, hit testing ใน RTL

- **Model:** selection เป็นช่วง **logical** (byte offset เหมือนเดิม) · highlight ที่วาดเป็นหลายสี่เหลี่ยมเมื่อช่วง logical กลายเป็นหลายช่วง visual (`SelectionHighlight` รับได้หลาย rect ต่อบรรทัดอยู่แล้ว — ต้องตรวจ)
- **Caret:** ตำแหน่ง logical + **affinity** (ติดกับตัวอักษรก่อนหรือหลัง) เพื่อแยกสองตำแหน่ง visual ที่ขอบ level · วาด caret ตาม level ของตัวที่มันติด และแสดงเครื่องหมายทิศเล็ก ๆ ที่ caret เมื่ออยู่ในข้อความผสมทิศ (แบบที่ Windows ทำ)
- **ลูกศรซ้าย/ขวา:** ขยับแบบ **visual** (ลูกศรซ้ายไปทางซ้ายเสมอ) เป็นค่าเริ่มต้น — ตรงกับ Chrome/Edge และที่ผู้ใช้ภาษาอาหรับ/ฮีบรูคุ้น · Shift+ลูกศรขยาย selection แบบ logical · Home/End ไปยังขอบ visual ของบรรทัด
- **Hit testing:** x → piece (visual) → cluster ภายใน run (นับย้อนสำหรับ RTL) → offset logical + affinity
- **Copy:** ข้อความ logical ไม่แทรก control เพิ่ม · find-in-page ค้นบน logical text

### 6.5 Address bar และ UI

- Address bar และช่องข้อความของ shell ใช้ editing model เดียวกัน (ได้ bidi ตามมา)
- **กัน spoof:** URL แสดงแบบ "LTR เสมอ" โดยแต่ละ label ถูก isolate (เหมือน Chrome) และ bidi control ใน URL ถูกแสดงเป็น percent-encoding · view-source แสดง bidi control เป็นสัญลักษณ์ (กัน "Trojan Source")

## 7. Shaping

### 7.1 ทางเลือก: shaper ของเราเอง vs dependency

| ทางเลือก | ข้อดี | ข้อเสีย | ตาม ADR 0011 |
|---|---|---|---|
| **A. ขยาย shaper ของเรา** (`otl.rs` + shaper ต่อ script) | ไม่มี dependency, ควบคุมงบเวลา/heap (`Budget`, `FontLimits`) ได้เหมือนเดิม, ไม่มี `unsafe`, ขนาดเล็ก (ประมาณ 150–250 KiB code), เป็นจุดขาย "engine เอง" | งานมาก (Indic/USE/Arabic/Myanmar/Khmer/Hangul ประมาณ L ถึง XL), ความเสี่ยงความถูกต้องใน edge case ที่ HarfBuzz สะสมมา 15+ ปี | อนุญาต (engine หลัก) |
| B. `rustybuzz`/`harfrust` (pure Rust port ของ HarfBuzz, MIT) | ถูกต้องเกือบเท่า HarfBuzz ทันที, pure Rust | เป็น engine หลัก → **ขัด ADR 0011 ข้อ A** · ทับซ้อนกับ font parser/OTL ที่เรามีแล้ว (ttf-parser หรือ read-fonts ในตัว) · ขนาด binary ประมาณ +0.5–1 MB · เพดานงบ/heap ไม่ใช่ของเรา | ต้องแก้ ADR 0011 |
| C. HarfBuzz (C/C++) ผ่าน FFI | ถูกต้องที่สุด, ใช้ทั่วโลก | ต้องมี C++ toolchain (ขัดข้อ B.6), `unsafe` ใน engine, parse ฟอนต์ไม่น่าเชื่อถือด้วยโค้ด C++ | ขัดหลายข้อ |
| D. ICU4X (segmenter/properties/bidi) | ข้อมูลและ algorithm ครบ | engine หลัก (segmentation), data provider ใหญ่, ทับกับ segmenter ไทยที่มี | ขัด ADR 0011 ข้อ A |

**ข้อเสนอ: A** พร้อมสองอย่างที่ลดความเสี่ยงของ A:

1. **Oracle สำหรับ test เท่านั้น:** crate ใหม่ `resincore-text-oracle` (`publish = false`, ไม่อยู่ใน dependency ของ binary ใด — ตรวจใน `cargo xtask ci` แบบเดียวกับ `resincore-testutil`) ที่ใช้ `harfrust` เป็น dev-dependency เพื่อ **differential test และ differential fuzz**: shape ข้อความเดียวกันด้วยฟอนต์เดียวกันแล้วเทียบ glyph id/advance/offset/cluster · ความต่างที่ยอมรับถูก commit เป็นรายการพร้อมเหตุผล — ADR 0011 จัด "เครื่องมือ test" เป็นหมวดผ่อนปรน แต่ยังต้องอนุมัติ (§22 ข้อ 2)
2. **Shaping test ที่เป็นข้อมูล:** ผลที่คาดหวังเก็บเป็นไฟล์ข้อความ (`font sha256 | text | features | expected glyphs`) ไม่ผูกกับ oracle ตอนรัน → CI ไม่ต้องคอมไพล์ oracle ทุก PR

### 7.2 โครงของ shaper

แบ่งเป็น **OT engine กลาง** (มีอยู่แล้ว: GSUB/GPOS lookup, budget) + **complex shaper ต่อกลุ่ม script** ตามโมเดลของ OpenType script development specs:

```text
shape(req):
  decode + normalize (decompose/compose ตาม glyph ที่ฟอนต์มี, เรียง mark ตาม CCC)
  shaper = select(req.script)           // Default | Thai/Lao | Arabic | Hebrew | Indic | Khmer | Myanmar | Use | Hangul
  shaper.preprocess(buf)                // เช่น ำ/ຳ, Hangul jamo compose
  shaper.setup_masks(buf)               // เช่น Arabic joining form, Indic syllable + position
  GSUB ตาม stage ของ shaper (feature แยก stage, "pause" ระหว่าง stage)
  shaper.reorder(buf)                   // Indic/Khmer/Myanmar/USE หลัง basic features
  advances, GPOS (เพิ่ม type 3 cursive), mark zeroing ตามนโยบายของ shaper
  fallback positioning (Thai bbox เดิม + ทั่วไปสำหรับ mark ที่ฟอนต์ไม่มี anchor)
  RTL: กลับลำดับ glyph ของ run ก่อน GPOS ตามธรรมเนียม OpenType (lookup ทำงานใน logical order, output เป็น visual)
```

- `otl::Plan` รับ script + language → เลือก LangSys ที่ตรงกับ `Language` (BCP 47 → OpenType tag ด้วยตารางที่สร้างจาก OpenType language system registry — ต้องตรวจ license ของ registry; ทางสำรองคือเขียนตารางเองเฉพาะภาษาที่ใช้) · รองรับ script tag แบบใหม่ (`dev2`, `bng2`, … `mym2`) โดยลองแบบใหม่ก่อนแบบเก่า
- Feature stage กำหนดต่อ shaper ในตาราง `const` (ไม่มี heap)
- Budget เดิม (`max_lookup_applications`) ใช้ต่อ run · เพิ่มเพดานต่อ syllable สำหรับ reorder (§17)

### 7.3 Arabic และ script ที่เชื่อมตัว (`shape/arabic.rs`)

- Joining state machine จาก Joining_Type (R, D, L, C, U, T) → เลือก `isol`/`fina`/`fin2`/`fin3`/`medi`/`med2`/`init` ต่อ glyph; Syriac ใช้ form เพิ่ม · ZWJ/ZWNJ/tatweel (U+0640) ทำงานตาม spec · mark (T) โปร่งใสต่อการเชื่อม
- Feature: `ccmp`, `locl`, joining features, `rlig`, `calt`, `liga`, `mset`, `kern`, `mark`, `mkmk`, `curs`
- **GPOS type 3 (cursive attachment)** ใหม่ใน `otl.rs` — จำเป็นสำหรับ Nastaliq (อูรดู) และฟอนต์ Naskh หลายตัว · chain ของ cursive มีเพดานความยาว
- **Fallback เมื่อฟอนต์ไม่มี GSUB ของ Arabic:** map ไปยัง Arabic Presentation Forms-B (U+FE70–FEFF) ถ้า cmap มี (แบบเดียวกับ PUA fallback ของไทย) + ligature ลาม-อลิฟ
- `text-justify` ของ Arabic: ยืด kashida (tatweel) ภายหลัง (L4, ไม่อยู่ใน milestone แรก) — เฟสแรก justify ที่ช่องว่าง
- ใช้ shaper เดียวกันกับ: Syriac, N'Ko, Mandaic, Manichaean, Psalter Pahlavi, Mongolian (บวก FVS + vertical), Adlam, Hanifi Rohingya, Sogdian, Phags-pa

### 7.4 Hebrew

Default shaper + `ccmp` composition fallback (presentation forms U+FB1D–FB4F เมื่อฟอนต์ไม่มี mark positioning) + mark ordering ตาม CCC ที่แก้ตาม SBL (ตามที่ HarfBuzz ทำ — ต้องอ่าน spec เองและบันทึกเหตุผล) · เป็นงานเล็ก ทำคู่กับ Arabic

### 7.5 Indic (`shape/indic.rs`)

ครอบ Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil, Telugu, Kannada, Malayalam (และ Sinhala ผ่าน USE หรือ Indic ตามที่ spec Microsoft ระบุ):

1. แบ่ง syllable ด้วย state machine จาก Indic_Syllabic_Category (consonant, vowel, nukta, halant, ZWJ/ZWNJ, reph, matra, …) · syllable ผิดรูป → แทรก U+25CC (dotted circle) ตามธรรมเนียม
2. หา base consonant, reph (`rphf`), ตำแหน่ง matra ก่อน base (pre-base matra ย้ายไปหน้า), below/post-base forms
3. Feature stage: `locl` → `nukt` → `akhn` → `rphf` → `rkrf` → `pref` → `blwf` → `abvf` → `half` → `pstf` → `vatu` → `cjct` (ต่อ glyph ตาม mask) → reorder รอบสอง (reph ไปตำแหน่งสุดท้าย, pre-base reordering) → `init`, `pres`, `abvs`, `blws`, `psts`, `haln`, `calt` → GPOS `kern`, `dist`, `abvm`, `blwm`
4. รองรับทั้ง script tag v1 (`deva`) และ v2 (`dev2`) ซึ่งต่างกันที่ตำแหน่ง reph/halant
5. Malayalam/Tamil มีกรณีพิเศษ (chillu, dot reph) — reftest เฉพาะ

### 7.6 Khmer, Myanmar, USE, Hangul และอื่น

- **Khmer** (`shape/khmer.rs`): syllable + coeng (U+17D2) forms, pre-base vowel reordering, feature `pref`/`blwf`/`abvf`/`pstf`/`cfar`
- **Myanmar** (`shape/myanmar.rs`, tag `mym2`): syllable, kinzi, medial ra pre-base, asat/visarga ordering · หน้าเว็บพม่าจำนวนหนึ่งยังใช้ **Zawgyi** (encoding ไม่มาตรฐานบน code point Unicode): ไม่ทำการแปลงอัตโนมัติในเฟสแรก — คำถามเปิด §22 ข้อ 9
- **USE** (`shape/use_.rs`): shaper กลางสำหรับ script ที่เหลือที่ซับซ้อน (Balinese, Javanese, Sundanese, Tai Tham, Tibetan-ish, Batak, Buginese, Cham, Chakma, Kaithi, Tirhuta, Grantha, Sharada, Siddham, Newa, …) ตาม cluster model ของ Microsoft · ตาราง category สร้างโดย `xtask` (§5)
- **Lao**: ใช้ shaper ไทย (ย้าย `ຳ` U+0EB3 decomposition เข้าเหมือน `ำ`) — แยก Thai-specific PUA fallback ให้ใช้เฉพาะไทย
- **Hangul**: compose jamo เป็น syllable ที่ precomposed เมื่อฟอนต์มี glyph, ไม่งั้นใช้ `ljmo`/`vjmo`/`tjmo` · old Hangul (jamo ประวัติศาสตร์) ใช้ feature ของฟอนต์
- **Tibetan**: default shaper + `abvs`/`blws` (ฟอนต์ Tibetan ส่วนใหญ่ทำงานผ่าน GSUB ทั่วไป) + mark reorder เฉพาะ
- **script แบบง่าย** (Armenian, Georgian, Ethiopic, Cherokee, Canadian Syllabics, Vai, Ol Chiki, …): default shaper เพียงพอ — เป้าคือ L1 ทันทีที่ itemization และ fallback ถูก

### 7.7 Normalization ใน shaper

ฟอนต์จำนวนมากมี glyph precomposed (`é`) แต่ไม่มีลำดับ decomposed หรือกลับกัน · shaper ทำแบบ HarfBuzz: ถ้า cmap มี precomposed ให้ compose, ไม่งั้น decompose แล้วพึ่ง `mark` · การเรียง mark ตาม CCC (canonical ordering) ทำก่อน GSUB ยกเว้น script ที่ spec ห้าม (Hebrew/Arabic บางชุดมีลำดับเฉพาะ) · ใช้ตาราง §5 — ไม่ทำ NFC ทั้ง DOM

## 8. การตัดบรรทัดและการตัดคำ

### 8.1 UAX #14

ทำครบแล้วสำหรับ Unicode 18.0 (§2) · งานที่เหลือ:

- **tailoring ตาม `lang`**: ja ต่าง zh ใน `line-break: normal` (small kana CJ), ko ใช้ `word-break: keep-all` เป็นค่าที่ผู้เขียนหน้ามักตั้งเอง (ไม่ใช่ค่าเริ่มต้นของ spec — ไม่เปลี่ยน default)
- `hyphens: auto` (§8.4) และ `overflow-wrap: anywhere` ที่เคารพ cluster ของทุก script (ตอนนี้ไทยใช้ TCC; script อื่นใช้ grapheme ซึ่งไม่พอสำหรับ Indic conjunct — ใช้ขอบ syllable จาก §7.5)
- `text-spacing-trim`, `text-autospace` (CSS Text 4) สำหรับ CJK — L4 ไม่อยู่ใน milestone แรก

### 8.2 Script ที่ใช้ dictionary (SA): ลาว เขมร พม่า (+ ไทธรรม, ไทลื้อ)

ใช้โครงของไทยซ้ำทั้งหมด: SA run → cluster rule ต่อ script → dictionary maximal matching แบบมองหน้า 3 คำ → heuristic คำนอก dictionary

- **ย้าย code ไทยให้เป็น generic:** `segment/thai.rs` + `segment/tcc.rs` → `segment/sa/{mod.rs, cluster.rs, matcher.rs}` ที่รับ `ScriptRules` (ฟังก์ชันจัดหมวดอักขระและ trie) · ไทยเป็น instance แรกและต้องได้ผลเดิมทุกบิต (`segment_gold.rs` F1 0.9479 ต้องไม่เปลี่ยน, ไม่มี heap เพิ่ม)
- **Cluster rule:** ลาวใกล้ไทย (สระหน้า, mark บน/ล่าง) · เขมรและพม่าใช้ขอบ syllable จาก shaper data (§7.6) ซึ่งเป็น fallback ที่ดีอยู่แล้วเมื่อ dictionary ไม่รู้จักคำ (พม่าเขียนแยก syllable ชัด)
- **Dictionary:** ICU `laodict.txt`, `khmerdict.txt`, `burmesedict.txt` — ADR 0018 บันทึกว่า `LICENSE` ของ ICU มีส่วน third-party แยกสำหรับ **laodict และ burmesedict** (license ของผู้สร้างเดิม) จึงต้องอ่านเงื่อนไขทั้งสองส่วนก่อนใช้ · khmerdict ไม่มีส่วนแยก → อยู่ใต้ ICU License แบบ thaidict (ต้องยืนยันกับไฟล์จริง) · เพิ่มใน `data-sources.lock`, สร้าง trie ด้วย `xtask gen dict --script <s>` (generalize จาก `gen thaidict`)
- **งบ:** trie แต่ละ script ประมาณ 100–400 KiB (ไทย 284 KiB จาก 26k คำ) · งบรวมสามภาษา **≤ 1 MiB ใน binary** · ถ้าเกิน ให้ภาษาที่ใหญ่สุดย้ายไปเป็น data pack (§9.4) และใช้ cluster/syllable rule เมื่อไม่มี pack
- **ชุดทอง:** ทีมไม่มีผู้อ่านสามภาษานี้ → ต้องหาผู้ช่วยตัดคำ (คำถามเปิด §22 ข้อ 6) · ระหว่างนั้น gate คือ "ไม่ตัดกลาง cluster = 0" + test โครงสร้าง ส่วน F1 รายงานแต่ไม่ gate
- `Intl.Segmenter` (เฟส 6, M6.3) ใช้ segmenter เดียวกันนี้

### 8.3 CJK

- บรรทัด: UAX #14 ให้ ID break ระหว่าง ideograph อยู่แล้ว · `line-break` strict/normal/loose ทำแล้ว (`linebreak.rs`)
- **double-click / Ctrl+ลูกศร / `Intl.Segmenter` สำหรับจีน/ญี่ปุ่น:** UAX #29 ไม่มีคำตอบ (ตัดทุก ideograph) · ICU ใช้ `cjdict` ขนาดหลาย MB → **ไม่ฝังใน binary** · ขั้นแรก: double-click เลือกช่วงต่อเนื่องของ script เดียวกัน (Han+Kana แยกจากกันที่จุดเปลี่ยน script แบบ Firefox) · ขั้นถัดไป: `cjdict` เป็น data pack (§9.4, ต้องตรวจ license ของส่วน cjdict ใน ICU LICENSE)
- เกาหลีมีช่องว่างระหว่างคำ → UAX #29 พอ

### 8.4 Hyphenation (`hyphens: auto`)

Pattern แบบ TeX/Liang ต่อภาษา (license หลากหลาย: บางชุด LPPL/MIT/MPL) → data pack ต่อภาษา ไม่ฝัง · ทำในกลุ่ม long tail (§19) · ไม่มี pack → ไม่ตัดยัติภังค์ (ถูกต้องตาม spec)

## 9. ฟอนต์: parser, fallback, การแจกจ่าย

### 9.1 Parser ที่ต้องเพิ่ม

| Table / format | ทำไม | เดิมอยู่เฟส |
|---|---|---|
| `CFF ` (Type 2 charstring, CID-keyed) | ฟอนต์ CJK ส่วนใหญ่ (Noto Sans CJK, Source Han), ฟอนต์ระบบ macOS หลายตัว | 5 (ARCHITECTURE §10.2) → **ย้ายมาก่อน CJK milestone** |
| `CFF2` + `fvar`/`gvar`/`avar`/`HVAR`/`MVAR` | Noto CJK แบบ variable, ฟอนต์ระบบรุ่นใหม่ | 5 (variable font) — ทำพร้อม M5.1 ตามเดิม แต่ CJK ไม่รอ: ใช้ instance แบบ static ก่อน |
| `cmap` format 14 | variation selector: IVS ของคันจิ (VS17–256), emoji VS15/VS16, Mongolian FVS | ไม่มีในแผน |
| `cmap` format 0/2/6/13 | ฟอนต์เก่า/ฟอนต์ last resort | ไม่มีในแผน (format 2 = CJK legacy) |
| `vhea`, `vmtx`, `VORG` | vertical text (§11) | ไม่มีในแผน |
| `COLR` v0/v1 + `CPAL`, `CBDT`/`CBLC`, `sbix` | emoji (§12) | ไม่มีในแผน |
| `BASE` | baseline ต่อ script (ideographic, hanging สำหรับ Devanagari) เพื่อจัดฟอนต์ต่างกันในบรรทัดเดียว | ไม่มีในแผน — L4 |
| `meta` (`dlng`/`slng`) | ฟอนต์บอกภาษาที่ออกแบบมาให้ — ช่วย fallback | ไม่มีในแผน |

ทุก parser: bounds-check, ไม่ panic, มี fuzz target, เพดานตาม §17 · CFF charstring interpreter เป็นงาน M (ต้องรองรับ hint operator แบบข้ามไป, subroutine ซ้อนสูงสุด 10 ชั้น, stack 48/513 ตาม spec CFF/CFF2)

### 9.2 Font fallback ต่อ script

1. **Coverage ใน `FontIndex` v2:** แทน 4 bit ด้วย bitset ขนาด 256 bit ต่อ face (หนึ่ง bit ต่อ script) คำนวณจาก cmap: script ถือว่าครอบคลุมเมื่อ face map อักขระ "แทน" ของ script นั้นได้ ≥ 90% (รายการอักขระแทนต่อ script สร้างโดย xtask จาก exemplar characters ของ CLDR — ต้องตรวจ license; สำรอง: 16 ตัวแรกที่ assigned ของแต่ละ script) · เพิ่ม `OS/2.ulCodePageRange` และ `meta.slng` เป็นข้อมูลประกอบ · index เก่า (`PTFI` v1) ถูกสร้างใหม่อัตโนมัติ (ใช้เวลาครั้งเดียวใน background — เป้า enumerate เดิม)
2. **เลือกทีละ cluster:** `FontSet::select` รับทั้ง grapheme cluster (และสำหรับ Indic/SEA ทั้ง syllable) — face ที่ map **ทุก** code point ของ cluster ชนะ (ยกเว้น default ignorable และ VS) · ป้องกันกรณี base มาจากฟอนต์หนึ่งแต่ mark มาจากอีกฟอนต์ (mark ลอย)
3. **ลำดับต่อ script ต่อ OS** (ค่าเริ่มต้น, แก้ได้ใน settings): ตาราง `const` ใน `resincore-render/src/fonts.rs` — ตัวอย่าง (ชื่อฟอนต์ระบบ ต้องยืนยันบนเครื่องจริงของแต่ละ OS ระหว่างทำ WP-FB):

| Script | Windows | macOS | Linux (ค่าที่พบบ่อย) |
|---|---|---|---|
| Arabic | Segoe UI, Tahoma, Arial | Geeza Pro, SF Arabic | Noto Sans Arabic, Noto Naskh Arabic, DejaVu Sans |
| Hebrew | Segoe UI, Arial | Arial Hebrew, SF Hebrew | Noto Sans Hebrew, DejaVu Sans |
| Devanagari | Nirmala UI, Mangal | Kohinoor Devanagari, Devanagari Sangam MN | Noto Sans Devanagari, Lohit Devanagari |
| อินเดียใต้/ตะวันออก | Nirmala UI | Tamil Sangam MN, Kohinoor Bangla, … | Noto Sans Tamil/Bengali/…, Lohit |
| ลาว / เขมร / พม่า | Leelawadee UI, Khmer UI, Myanmar Text | Lao Sangam MN, Khmer Sangam MN, Myanmar Sangam MN | Noto Sans Lao/Khmer/Myanmar |
| จีนตัวย่อ | Microsoft YaHei | PingFang SC | Noto Sans CJK SC, WenQuanYi |
| จีนตัวเต็ม | Microsoft JhengHei | PingFang TC | Noto Sans CJK TC |
| ญี่ปุ่น | Yu Gothic UI, Meiryo | Hiragino Sans | Noto Sans CJK JP, IPAGothic |
| เกาหลี | Malgun Gothic | Apple SD Gothic Neo | Noto Sans CJK KR, NanumGothic |
| Ethiopic, Armenian, Georgian, … | Ebrima, Sylfaen, Segoe UI | Kefa, Mshtakan, … | Noto Sans ต่อ script |
| Emoji | Segoe UI Emoji | Apple Color Emoji | Noto Color Emoji |
| Symbol/อื่น | Segoe UI Symbol, Segoe UI Historic | Apple Symbols | Noto Sans Symbols(2), Noto Sans ต่อ script |

4. **Han unification:** อักขระ Han/Kana/Hangul เลือกลำดับตาม `lang` ของ element (§14): `ja` → ฟอนต์ญี่ปุ่นก่อน, `zh-Hans`/`zh-CN` → SC, `zh-Hant`/`zh-TW`/`zh-HK` → TC (HK ใช้ HK ถ้ามี), `ko` → KR · ไม่มี `lang` → ใช้ locale ของ UI · ไม่ใช่ CJK locale → ลำดับ JP, SC, TC, KR ตามที่ Chrome ทำ (คำถามเปิด §22 ข้อ 8)
5. **Last resort:** เมื่อไม่มีฟอนต์ใดเลย วาด "hex box" (กล่องที่มีเลข code point แบบ Firefox) แทน `.notdef` เพื่อให้ผู้ใช้รู้ว่าขาดอะไร + แสดงลิงก์ติดตั้ง pack ใน `resincore://languages`

### 9.3 การจัดการไฟล์ฟอนต์ใหญ่

- ฟอนต์ CJK ขนาด 10–25 MB ต่อไฟล์: renderer ต้อง **map** ไฟล์ (ผ่าน `resincore-platform` แบบอ่านอย่างเดียว ส่ง `&[u8]` ตาม ADR 0011 C.4) ไม่ copy เข้า heap · RSS นับเฉพาะ page ที่แตะ (§16) · ตรวจว่าเส้นทางส่งฟอนต์ระบบให้ renderer ที่ sandbox ในปัจจุบันรองรับ mapping แบบนี้ (ถ้ายังเป็นการอ่านทั้งไฟล์ — ต้องแก้ใน WP-FB)
- Parse CFF แบบ lazy (index ของ charstring อ่านเมื่อใช้ glyph) · cache outline ต่อ glyph มีเพดานเดิม

### 9.4 การแจกจ่ายฟอนต์ (ไม่ฝังทุกฟอนต์)

**ตัวเลข:** binary gate 12 MiB, headroom ประมาณ 4 MB · Noto Sans CJK หนึ่งภูมิภาคหนึ่งน้ำหนักประมาณ 16 MB (OTF) · ชุด Noto ครบทุก script น้ำหนักเดียวรวม CJK ประมาณหลายร้อย MB · ฟอนต์ emoji สี 4–10 MB → **ฝังทุกฟอนต์ไม่ได้** ทั้งด้วย budget และด้วยหลัก "เบา"

**ข้อเสนอ (ADR 0023):**

1. **ฝัง:** เหมือนเดิม (ละติน + ไทย, ADR 0017) — ไม่เพิ่ม
2. **ฟอนต์ OS ก่อนเสมอ:** Windows/macOS มีฟอนต์ครอบคลุม script หลักเกือบทั้งหมดอยู่แล้ว; Linux ขึ้นกับ distro
3. **ชุดฟอนต์ดาวน์โหลดได้ (font pack) แบบลงนาม** — กลไกเดียวกับ auto-update ([design/auto-update.md](auto-update.md)):
   - Pack = ฟอนต์ Noto (OFL 1.1) ต่อกลุ่ม script พร้อม `OFL.txt` และ `SOURCE.md` · กลุ่มตัวอย่าง: `arabic` (Naskh + Sans + Nastaliq Urdu), `hebrew`, `indic-north`, `indic-south`, `sea` (ลาว เขมร พม่า ไทธรรม), `cjk-sc`, `cjk-tc`, `cjk-jp`, `cjk-kr`, `emoji`, `african` (Ethiopic, N'Ko, Adlam, Vai, Tifinagh, …), `americas`, `historic` (script โบราณ)
   - Host: asset ของ GitHub Release ใน repo ของโปรเจกต์ (host allowlist เดิมของ updater) · manifest `resincore-fontpacks.json` + `.sig` (ed25519, ตรวจลายเซ็นบน byte ดิบ **ก่อน** parse เหมือน updater) · ทุกไฟล์มี SHA-256 และขนาดใน manifest · ไฟล์ถูกบีบด้วย gzip (`resincore-inflate` ที่มีอยู่) เพื่อไม่ต้องรอ brotli/WOFF2 ของเฟส 5
   - **Key แยก** จาก key ของ update (compromise ของ key ฟอนต์ส่ง binary ไม่ได้) — คำถามเปิด §22 ข้อ 3
   - ที่เก็บ: `<data_dir>/font-packs/<pack>/<version>/` (นอก profile, แชร์ทุก profile) · ติดตั้งแบบ atomic (เขียน temp → ตรวจ hash → rename) · `FontIndex` รวม pack เข้าเป็น source หนึ่ง
   - **ความเป็นส่วนตัว:** การดาวน์โหลด pack ตอนเปิดหน้าเผยว่าผู้ใช้อ่านภาษาอะไร → **ไม่ดาวน์โหลดอัตโนมัติ** · เมื่อหน้ามีอักขระที่ไม่มีฟอนต์ แสดงแถบแจ้ง (ไม่ใช่ popup) "หน้านี้ใช้อักษร X — ติดตั้งชุดฟอนต์ (Y MB)" · มีหน้า settings ให้ติดตั้งล่วงหน้า · ตัวติดตั้ง (installer เฟส 8) มีตัวเลือก "ภาษาเพิ่มเติม"
   - Pack ถูก **parse ใน renderer ที่ sandbox เท่านั้น** (เหมือนฟอนต์เว็บ — ถือเป็น input ไม่น่าเชื่อถือแม้ลงนามแล้ว)
   - Distro ของ Linux แจก pack ผ่าน package manager แทนได้ (pack เป็นไฟล์ฟอนต์ธรรมดา) — `FontIndex` สแกนไดเรกทอรีระบบอยู่แล้ว
4. **Data pack:** dictionary ใหญ่ (`cjdict`, hyphenation, dictionary SEA ที่เกินงบ) ใช้กลไกเดียวกัน (manifest เดียว, ประเภท `data`)

## 10. Encoding แบบ multi-byte ของ CJK

ทำตาม WHATWG Encoding Standard ครบ 7 ตัว: **Shift_JIS, EUC-JP, ISO-2022-JP, GBK, gb18030, Big5, EUC-KR** (GBK ใช้ decoder ของ gb18030)

- **Index:** `index-jis0208`, `index-jis0212` (decode ของ EUC-JP เท่านั้น), `index-iso-2022-jp-katakana`, `index-gb18030`, `index-gb18030-ranges`, `index-big5`, `index-euc-kr` · fetch ผ่าน `data-sources.lock`, สร้างเป็น `static [u16]`/`[u32]` ด้วย `xtask gen encoding` (ขยาย generator ของ single-byte) · license ของ index ต้องอ่านจากต้นทางจริง (WHATWG ใช้ CC BY 4.0 สำหรับ standard — ตรวจว่าครอบ index ด้วย และบันทึกใน ADR ข้อมูลทดสอบ/ข้อมูลของ milestone)
- **ขนาด:** ประมาณ 220–280 KiB `.rodata` รวม (jis0208 ~ 7k entry, jis0212 ~ 6k, gb18030 ~ 24k, big5 ~ 19k แบบ u32, euc-kr ~ 24k) — วัดจริงโดย WP-EN
- **Encoder** (ใช้ตอน submit ฟอร์ม และ URL query ตาม charset ของเอกสาร — `encoder.rs` เดิมรองรับ single-byte): reverse lookup ทำ **lazily ครั้งแรกที่ใช้** เป็นตาราง sorted ใน heap (encode เกิดน้อย) หรือ linear scan ตามที่ spec อนุญาต — เลือกจากผลวัด · ตาม spec: Big5 encoder ข้าม pointer ช่วง HKSCS ที่ห้าม, Shift_JIS ข้ามช่วง 8272–8835, gb18030-2022 mapping ล่าสุดของ standard
- **ISO-2022-JP:** state machine ตาม spec รวมกฎ "output ไม่ปล่อยให้ escape sequence หายไปเงียบ ๆ" (กัน XSS ที่ซ่อน `<` ด้วยการสลับ state) · มี test เฉพาะ
- **Sniffing:** default ตาม locale (ja → Shift_JIS, zh-CN → GBK, zh-TW → Big5, ko → EUC-KR) และ TLD (`.jp`, `.cn`, `.tw`, `.hk`, `.kr`) แบบเดียวกับ `.th` → windows-874 · การเดา encoding จากเนื้อหา (แบบ chardetng) ไม่ทำในขั้นนี้ — คำถามเปิด §22 ข้อ 10
- **Test:** roundtrip ทุก pointer ของทุก index · กรณีผิดรูปจาก WPT `encoding/legacy-mb-*` ถอดเป็นข้อมูล (WPT ตัวจริงต้องรอ JS) · fuzz `decode_<enc>`/`encode_<enc>` · gate: decode 1 MB < 10 ms บน R1
- `Encoding::has_decoder` เป็น true ทั้ง 7 ตัว · `resincore dump` และ shell ใช้ได้ทันที

## 11. Vertical writing mode

CSS Writing Modes 4: `writing-mode: horizontal-tb | vertical-rl | vertical-lr | sideways-rl | sideways-lr`, `text-orientation: mixed | upright | sideways`, `text-combine-upright: none | all` (+ `digits <n>` ภายหลัง)

- **ผลต่อ layout มากที่สุดในเอกสารนี้:** layout ตอนนี้คิดแบบ physical (x = inline, y = block) ในทุกไฟล์ · ข้อเสนอ: แนะนำ `WritingMode` + type logical (`LogicalSize`, `LogicalRect`, การแปลง logical ↔ physical ที่ขอบของ formatting context) แบบที่ Servo/Gecko ทำ และ refactor ทีละ formatting context: block flow → inline → flex → table → positioned · ระหว่าง refactor ทุก reftest เดิมต้องผ่านเท่าเดิม (horizontal-tb เป็น identity)
- **Orthogonal flow** (vertical ใน horizontal): ทำตาม spec ขั้นต่ำ (available inline size = ICB) ก่อน
- **Shaping แนวตั้ง:** run แบ่งตาม Vertical_Orientation (UAX #50: U, R, Tu, Tr) · ส่วน upright shape ด้วย `Direction::Ttb` + GSUB `vert`/`vrt2` + advance จาก `vmtx` (ไม่มี `vmtx` → ascent+descent) + `vkrn`/`vpal` · ส่วน sideways shape แนวนอนแล้วหมุน 90°
- **Paint/raster:** display list ต้องมี glyph run ที่หมุน 90° — `resincore-gfx` ต้องรองรับ transform ของ glyph (ตรวจว่ามีจาก transform ของเฟส 5 หรือยัง; ไม่งั้นทำเฉพาะการหมุน 90°)
- Ruby (`<ruby>`) เป็นงานคู่กัน (ญี่ปุ่นใช้มากทั้งแนวนอนและตั้ง) — วางไว้ใน milestone CJK ส่วนแนวนอน
- Mongolian (แนวตั้งเสมอ) ได้ประโยชน์จากงานนี้ + Arabic-style joining (§7.3)

## 12. Emoji

- **Cluster:** UAX #29 ทำแล้ว (Extended_Pictographic + ZWJ, RI pair, modifier) → emoji ZWJ sequence เป็น cluster เดียวอยู่แล้วสำหรับ caret/selection/การตัดบรรทัด (LB30a/b ทำแล้ว)
- **Presentation:** อักขระที่ Emoji_Presentation=Yes หรือตามด้วย VS16 → เลือกฟอนต์ emoji สีก่อน · VS15 → ฟอนต์ข้อความก่อน · อักขระ emoji ที่เป็น text-default (เช่น ©, ↔) ใช้ฟอนต์ข้อความ · ทั้งหมดเลือกทีละ cluster (§9.2) จึงไม่แยก sequence ข้ามฟอนต์ · ต้องมี cmap format 14
- **Sequence → glyph เดียว:** ทำผ่าน GSUB ของฟอนต์ (`ccmp`/`liga`) — ไม่ต้องมีตารางของเรา · ธงชาติ (RI pair), keycap, ธง subdivision (tag sequence), skin tone, ZWJ
- **Color glyph format:**

| Format | ฟอนต์ที่ใช้ | ลำดับ |
|---|---|---|
| COLR v0 + CPAL (layer ของ glyph + palette) | Segoe UI Emoji (Windows) | 1 |
| CBDT/CBLC (bitmap PNG) | Noto Color Emoji (Linux หลาย distro) | 1 — decode PNG ด้วย `resincore-image` ที่มีอยู่ + เพดาน pixel |
| sbix (bitmap PNG) | Apple Color Emoji | 2 |
| COLR v1 (gradient, transform, composite, clip) | Noto Color Emoji รุ่นใหม่, Segoe UI Emoji บน Windows 11 | 2 — paint graph พร้อมตรวจ cycle และเพดานความลึก/จำนวน layer |

- **Paint/raster:** `Item::Glyphs` เพิ่มโหมดสี: raster วาด color glyph เป็น RGBA (bitmap scale ด้วย filter เดิมของรูป; COLR วาด path ด้วย rasterizer เดิมทีละ layer) · cache bitmap ต่อ (glyph, size) ใน budget glyph cache เดิม · `color` ของ CSS ใช้กับ palette index 0xFFFF (foreground) ของ COLR
- **ไม่มีฟอนต์สี:** fallback เป็น glyph ขาวดำจากฟอนต์ข้อความ (Segoe UI Symbol, Noto Emoji) · ไม่มีเลย → hex box (§9.2)
- **Pack `emoji`:** Noto Color Emoji แบบ COLRv1 (ขนาดเล็กกว่า CBDT มาก) สำหรับ Linux ที่ไม่มีฟอนต์ emoji
- **Test:** `emoji-test.txt` ของ Unicode (Unicode License): ทุก sequence ที่ fully-qualified = 1 grapheme cluster, ได้ 1 glyph กับ Noto Color Emoji ที่ pin ไว้, caret ข้ามทั้ง sequence ครั้งเดียว

## 13. IME และการแก้ข้อความต่อ script

### 13.1 สิ่งที่มี

Preedit/commit จาก `winit`, ตำแหน่งหน้าต่าง candidate ผ่าน `set_ime_cursor_area`, test headless ของ path ญี่ปุ่น (§2) · editing model: caret บนขอบ grapheme, Backspace ลบทั้ง cluster (phase-3 §9.1)

### 13.2 ต้องเพิ่ม

| Script / กลุ่ม | วิธีป้อนที่พบ | สิ่งที่ engine ต้องทำ |
|---|---|---|
| Arabic, Hebrew, Persian, Urdu | keyboard layout ธรรมดา (ไม่มี preedit) | caret/selection แบบ bidi (§6.4), `dir=auto` ของช่องพิมพ์, การสลับทิศย่อหน้าด้วย Ctrl+Shift ซ้าย/ขวา (ธรรมเนียม Windows) |
| Indic | layout (InScript) หรือ IME แบบ transliteration (มี preedit) | **Backspace ลบทีละ code point** ภายใน syllable (ไม่ใช่ทั้ง cluster — ลบ halant/matra ออกได้), Delete ลบทั้ง cluster · caret ขยับทีละ cluster |
| ลาว เขมร พม่า | layout ธรรมดา | ใช้นโยบายไทยหรือ Indic ตามที่ผู้ใช้ภาษานั้นคุ้น (ต้องถาม: §22 ข้อ 6) |
| จีน ญี่ปุ่น | IME มี preedit หลาย clause, candidate window | วาด clause underline (หนา/บาง) — **`winit` ไม่ส่งข้อมูล clause** → ทางเลือก: ส่ง PR ไป `winit` หรือทำ IME ผ่าน API ของ OS ใน `resincore-platform` (TSF/IMM32, `NSTextInputClient`, IBus/Fcitx ผ่าน Wayland `text-input-v3`) — §22 ข้อ 11 · ตำแหน่ง candidate ในข้อความแนวตั้ง (§11) |
| เกาหลี | IME Hangul (preedit ทีละ syllable) | commit อัตโนมัติเมื่อคลิกที่อื่น/blur (ต้องตรวจว่า `winit` ให้ event `Ime::Disabled` ทุก OS) |
| Vietnamese | Telex/VNI ผ่าน IME (preedit หรือ backspace-replace) | IME ที่ลบแล้วพิมพ์ใหม่ (Unikey แบบไม่มี preedit) ต้องได้ Backspace แบบ code point ในข้อความละติน |
| Emoji | ตัวเลือก emoji ของ OS (Win+.) | commit ทั้ง sequence ทีละครั้ง · Backspace ลบทั้ง sequence |

- **นโยบาย Backspace ต่อ script** เก็บเป็นตาราง `const` ใน editing model (`resincore-render/src/interact/edit.rs`): `Cluster` (ไทย, emoji, Hangul ที่ precomposed) / `CodePoint` (Indic, USE, Arabic + harakat — ลบสระกำกับก่อน) · ARCHITECTURE §10.2 กับ phase-3 §9.1 เขียนนโยบายไทยไว้ไม่ตรงกัน (code point vs cluster) — เอกสารนี้ **ไม่เปลี่ยนพฤติกรรมไทยที่มีอยู่** แต่ขอให้เจ้าของยืนยัน (§22 ข้อ 12)
- **Surrounding text / reconversion** (IME ขอข้อความรอบ caret): `winit` ไม่รองรับ — อยู่ในงาน IME ระดับ OS ข้างบน
- **Test:** test headless ป้อน preedit/commit ของทุกกลุ่มในตาราง · IME จริงบน 3 OS ตรวจด้วยมือตาม checklist ต่อ milestone (คนเท่านั้นทำได้ — phase-3 §23 ข้อ 8)

## 14. พฤติกรรมที่ขึ้นกับ `lang`

**การหาภาษาของ element:** `lang`/`xml:lang` ที่ใกล้ที่สุด → `Content-Language` ของ HTTP (ถ้ามีภาษาเดียว) → `<meta http-equiv="content-language">` → ไม่ทราบ (ใช้ locale ของ UI เฉพาะในจุดที่ระบุ) · เก็บเป็น `Language` (interned BCP 47, canonicalize ตัวพิมพ์) ใน computed style (inherited, ไม่ใช่ CSS property แต่ไหลตาม style เหมือน property) — `:lang()` ใช้ค่าเดียวกัน

| พฤติกรรม | ภาษาที่ได้ผล | Milestone |
|---|---|---|
| เลือกฟอนต์ Han | ja, zh-Hans, zh-Hant, zh-HK, ko | CJK |
| OpenType `locl` / LangSys | sr, mk, bg (Cyrillic), ro, pl, tr, nl, ภาษา Indic ที่ใช้ script ร่วม (mr/ne กับ hi), ur/fa/sd (Arabic) | ตาม script |
| `text-transform` แบบ special casing | tr/az (İ/ı), lt, el (ตัด tonos ตอนเป็นตัวใหญ่), nl (IJ) | long tail |
| Line break tailoring | ja vs zh (CJ, `line-break`), ko | CJK |
| `quotes: auto` | ทุกภาษา (ข้อมูลจาก CLDR delimiters — ตรวจ license) | long tail |
| `hyphens: auto` | ภาษาที่มี pattern pack | long tail |
| `list-style-type` ต่อภาษา | arabic-indic, persian, devanagari, bengali, …, cjk-decimal, hiragana, katakana, hangul, (thai มีในแผนเดิม) | ตาม script |
| ตัวเลข / ปฏิทินใน form control (`<input type=date>`) | ตาม locale | เฟส 5–6 ร่วมกับ `Intl` |
| ฟอนต์ generic (`serif`/`sans-serif`) ต่อ script | ทุก script — `font-family: serif` ในหน้าอาหรับควรได้ Naskh | ตาม script |

- `ShapeCache` key ต้องมี `Language` (§4) · cache ไม่โตมาก เพราะหน้าส่วนใหญ่มีภาษาเดียว

## 15. แผนทดสอบ

### 15.1 Conformance (gate 100% หรือรายการยกเว้นที่ commit พร้อมเหตุผล)

| ชุด | ใช้ตรวจ | หมายเหตุ |
|---|---|---|
| `BidiTest.txt` | UAX #9 (class sequence → levels/order) | ไฟล์ใหญ่ — vendored แบบลดรูปตามแบบ `LineBreakTest.txt`, ฉบับเต็มจาก data-cache |
| `BidiCharacterTest.txt` | UAX #9 บนอักขระจริงรวม bracket pair | ฉบับเต็มจาก data-cache |
| `LineBreakTest.txt`, `GraphemeBreakTest.txt`, `WordBreakTest.txt` | มีแล้ว | ต้องยังผ่านหลัง refactor SA |
| `NormalizationTest.txt` | normalization ที่ shaper ใช้ (§7.7) | เฉพาะส่วนที่เราใช้ |
| `emoji-test.txt` | cluster + glyph (§12) | |
| WHATWG encoding index + กรณีจาก WPT `encoding/` | §10 | WPT ตัวจริงรอ JS (เฟส 4) |
| WPT `css/css-writing-modes`, `css/css-text` (bidi, line-breaking, word-break), `html/dom/elements/global-attributes/dir_*`, `css/css-fonts` (`font-variant-east-asian`, `font-language-override`) | ทำงานบน layout จริง | reftest ที่ไม่ใช้ JS; เป้าต่อ milestone ใน §20 |

### 15.2 Shaping

- **Unicode Text Rendering Tests** (`unicode-org/text-rendering-tests`) และ **ชุด shaping test ของ HarfBuzz** (`test/shape/data/in-house`, `.../text-rendering-tests`) — ใช้เป็น **ข้อมูล** (ไฟล์ test + ฟอนต์ที่มากับมัน) ไม่ใช่โค้ด · license ของ test และของฟอนต์แต่ละตัวต้องอ่านทีละไฟล์ตาม ADR 0019 (ฟอนต์ใน HarfBuzz test มีหลาย license; เอาเฉพาะที่แจกต่อได้)
- **Differential vs oracle** (§7.1): corpus ข้อความต่อ script (ไม่ใช้ Wikipedia เพราะ CC BY-SA ต้องแนบ attribution ต่อบทความและยังไม่ได้ตรวจว่าเข้ากับการแจกใน repo · ทางเลือก: ข้อความ UDHR ต่อภาษา — ต้องตรวจ license ของชุดที่ใช้จริง, §22 ข้อ 14) × ฟอนต์ Noto ของ script → ความต่างที่ยอมรับ commit เป็นรายการ
- **Reftest ต่อ script:** ≥ 30 กรณีต่อ script ใน milestone (Arabic ≥ 60, Devanagari ≥ 60 แบบไทยในเฟส 2) — ภาพอ้างอิงต้องให้ **ผู้อ่านภาษานั้นตรวจ** (คนเท่านั้นทำได้)

### 15.3 ฟอนต์ที่ใช้ในการทดสอบ

- Noto ต่อ script (OFL 1.1) pin version + SHA-256 ใน `data-sources.lock` · **ไม่ commit ฟอนต์ใหญ่ใน repo** (CJK) — fetch ผ่าน `cargo xtask fetch-data` และ cache ใน CI (test ที่ต้องใช้แต่ไม่มีไฟล์ → skip พร้อมข้อความ, แต่ job ของ milestone ที่ gate ต้อง fetch) · ฟอนต์เล็ก (< 200 KB) commit ใต้ `crates/resincore-text/data/test-fonts/<script>/` พร้อม LICENSE ตาม ADR 0015
- อย่างน้อย 2 ฟอนต์ต่อ script หลักจากผู้ออกแบบต่างกัน (เช่น Arabic: Noto Naskh Arabic + Amiri; Devanagari: Noto Sans Devanagari + Mukta หรือ Hind) เพื่อไม่ให้ shaper ผูกกับ GSUB ของฟอนต์เดียว
- ฟอนต์ระบบ (Segoe UI, Nirmala UI, PingFang, …) — test มือบน OS นั้น ไม่ gate CI (แบบเดียวกับ Leelawadee ใน ADR 0017)
- Ahem มีแล้วสำหรับ reftest ของ layout (WPT writing-modes ใช้ Ahem มาก)

### 15.4 ชุดหน้าจริง

`lang-pages-30`: หน้าสาธารณะ 30 หน้า (Wikipedia หน้าแรกของแต่ละภาษาใหญ่ ไม่ commit เนื้อหา — snapshot เก็บนอก repo, ภาพอ้างอิงให้ผู้อ่านตรวจ) · ใช้ตรวจ L0–L2 แบบภาพรวมและวัดเวลา/แรม

## 16. งบหน่วยความจำ ความเร็ว และขนาด binary

### 16.1 ขนาด binary (วัดบน Linux ตาม phase-3 §3 ข้อ 4)

| ส่วน | งบ (ประมาณ — WP วัดจริงและแก้ตัวเลข) |
|---|---|
| ตาราง UCD ใหม่ (§5) | ≤ 160 KiB |
| bidi + itemization | ≤ 40 KiB |
| shaper ต่อ script + GPOS type 3 + normalization | ≤ 250 KiB |
| CFF/CFF2 + cmap 14 + vmtx + COLR/CBDT/sbix | ≤ 200 KiB |
| encoding CJK (index + code) | ≤ 300 KiB |
| dictionary ลาว/เขมร/พม่า | ≤ 1 MiB (เกิน → pack, §8.2) |
| font pack client (manifest, ดาวน์โหลด, ติดตั้ง) | ≤ 40 KiB (ใช้ ed25519/SHA-256/inflate/HTTP ที่มีอยู่) |
| **รวม** | **≤ 2 MiB** |

ถ้า headroom ของ 12 MiB ไม่พอหลังเฟส 4 (JS engine) → ข้อเสนอ: ยกเว้นเฉพาะ dictionary ไป pack ก่อน ไม่ขยับ gate · การขยับ gate ต้องเป็นการตัดสินของเจ้าของ (§22 ข้อ 4)

### 16.2 หน่วยความจำ

| Metric | ชนิด | เป้า (R1) | หมายเหตุ |
|---|---|---|---|
| `mem.lang_ltr_delta` | budget | 0 B | หน้า static-10 (ไทย/ละติน) ไม่ใช้แรมเพิ่มจากงานนี้ (bidi fast path, ตาราง static) |
| `mem.lang_rtl_tab` | budget | < 32 MB | หน้า Arabic ทดสอบ เทียบเป้า static-10 30 MB |
| `mem.lang_cjk_tab` | budget | < 40 MB | หน้า CJK ทดสอบ รวม page ของฟอนต์ CJK ที่ map และถูกแตะ |
| `text.bidi_heap_per_kb` | det | ≤ 1.1 KB | levels 1 byte ต่อ byte + runs |
| `text.shape_heap_steady` | det | 0 | shape ซ้ำด้วย `GlyphRun` เดิมไม่ allocate (เหมือนปัจจุบัน) |

### 16.3 ความเร็ว

| Metric | ชนิด | เป้า (R1) |
|---|---|---|
| `text.bidi_scan_mb_ms` | wall | < 1 ms/MB (fast path บนข้อความไม่มี RTL) |
| `text.bidi_mixed_mb_ms` | wall | < 25 ms/MB (Arabic ปน Latin + ตัวเลข) |
| `text.shape_arabic_mb_ms`, `text.shape_devanagari_mb_ms` | wall | < 3× ของละติน/ไทยต่อ MB บนเครื่องเดียวกัน |
| `text.shape_cjk_mb_ms` | wall | ≤ ละติน (ไม่มี complex shaping) |
| `text.segment_{lao,khmer,myanmar}_mb_ms` | wall | < 50 ms/MB (เป้าเดียวกับไทย) |
| `encoding.decode_cjk_mb_ms` | wall | < 10 ms/MB |
| `layout.static10_ms` | wall | **ไม่ถดถอย** (gate เดิม) |
| `startup.first_frame_cold_ms` | wall | **ไม่ถดถอย** — ไม่มีการโหลดข้อมูลภาษาก่อนเฟรมแรก |
| `font.index_load_ms` | wall | < 5 ms (เป้าเดิม M2.2) กับ index v2 |

## 17. ความปลอดภัยและ fuzz target

ทุก parser/ตารางใหม่ต้องมี fuzz target ใน `fuzz/` + matrix ของ CI (10 นาทีไม่ crash/timeout ต่อ PR ที่แตะ, 1 ชั่วโมงก่อนปิด milestone):

| Target | Input | เพดาน |
|---|---|---|
| `bidi_levels` | ข้อความสุ่ม + base direction | depth 125, bracket stack 63 (spec) · เวลาเชิงเส้น |
| `font_cff`, `font_cff2` | byte ของฟอนต์ | subr ซ้อน ≤ 10, stack 48 (CFF) / 513 (CFF2), operator ต่อ glyph ≤ 50,000, `INDEX` count ≤ ขนาดไฟล์ |
| `font_cmap14` | cmap subtable | จำนวน record ≤ ขนาดไฟล์/11 |
| `font_vmtx` | vhea/vmtx/VORG | ตามจำนวน glyph |
| `font_colr` | COLR v0/v1 + CPAL | ความลึกของ paint graph ≤ 64, **ตรวจ cycle** (PaintColrGlyph อ้างตัวเอง), layer ≤ 1,024 ต่อ glyph, gradient stop ≤ 256 |
| `font_cbdt`, `font_sbix` | bitmap table | PNG ผ่าน `resincore-image` พร้อมเพดาน pixel (≤ 512×512 ต่อ glyph), strike count ≤ 64 |
| `font_variations` | fvar/gvar/avar (เฟส 5) | จำนวน axis ≤ 64, tuple ≤ 4,096 |
| `shape_complex` | (ฟอนต์สุ่ม หรือ Noto ที่ pin) × ข้อความสุ่มใน script ที่ fuzzer เลือก | budget lookup เดิม + syllable ยาวสุด 64 code point (เกิน → ตัดเป็นหลาย syllable พร้อม dotted circle) · cursive chain ≤ 64 |
| `segment_sa` | ข้อความ SA สุ่มทุก script | scratch ขนาดคงที่ (เหมือนไทย) |
| `decode_{shift_jis,euc_jp,iso_2022_jp,gb18030,big5,euc_kr}`, `encode_*` | byte/ข้อความสุ่ม | output ≤ 4 × input (ตรวจใน harness) |
| `fontpack_manifest` | manifest + sig | ตรวจลายเซ็นก่อน parse (harness ใช้ key ทดสอบ) |
| differential `shape_vs_oracle` | ข้อความ × ฟอนต์ Noto | รันนอก CI ปกติ (nightly) เพราะต้องคอมไพล์ oracle |

อื่น ๆ:

- **Spoofing:** นโยบาย IDN ของ shell (แสดง punycode เมื่อ script ผสมน่าสงสัย) ขยายด้วย Script_Extensions ใหม่ + UTS #39 confusables (ข้อมูล Unicode) · URL bar isolate ทิศ (§6.5)
- **Font pack:** ลายเซ็นก่อน parse, hash ทุกไฟล์, host allowlist, ติดตั้ง atomic, parse ใน sandbox เท่านั้น, ไม่มีโค้ดใน pack
- **DoS:** ข้อความที่ bidi ซ้อนลึกหรือ syllable ยาวผิดปกติไม่ทำให้เวลาเป็น O(n²) — มี test เวลากับ input ขนาด 1 MB แบบเลวร้าย (เหมือน `shape_limits.rs`)

## 18. ความเสี่ยง

| ความเสี่ยง | ผล | การลด |
|---|---|---|
| Shaper เองผิดใน edge case ของ Indic/Myanmar | ข้อความอ่านผิดสำหรับผู้ใช้ภาษานั้น | oracle differential (§7.1), ฟอนต์ 2 ตัวต่อ script, ผู้อ่านภาษาจริงตรวจ reftest |
| ไม่มีผู้อ่านภาษาเป้าหมายในทีม | ตรวจภาพ/ชุดทองไม่ได้ | §22 ข้อ 6 — หาอาสาหรือจ้างผู้ตรวจต่อภาษา |
| Refactor layout เป็น logical (vertical) ใหญ่และชนกับทุก WP ของ layout | งานค้าง/conflict | ทำหลัง CJK แนวนอนเสร็จ และเป็น WP เดียวที่ถือ `resincore-layout` ทั้ง crate ช่วงนั้น (หรือแบ่งตาม formatting context ทีละ WP) |
| Headroom ของ binary หมดเพราะ JS engine | ต้องตัดภาษาออก | ข้อมูลใหญ่ทุกชิ้นย้ายไป pack ได้โดยไม่เปลี่ยน code path (§9.4, §8.2) |
| `winit` ไม่ให้ข้อมูล IME พอ | IME CJK ใช้ได้แต่ไม่สวย/ไม่ครบ | §22 ข้อ 11 |
| Pack ดาวน์โหลดเผยภาษาที่อ่าน | ความเป็นส่วนตัว | ไม่ดาวน์โหลดอัตโนมัติ, ติดตั้งล่วงหน้าได้ (§9.4) |
| ลำดับ fallback ของ Han ผิดภาษา | ผู้ใช้ญี่ปุ่นเห็นรูปจีน | ใช้ `lang` + locale, ตั้งค่าได้ |

## 19. ลำดับ milestone

เรียงตามผู้ใช้ที่ได้ประโยชน์ต่อแรงงาน และตามการพึ่งพาเชิงเทคนิค:

| ลำดับ | Milestone | ได้อะไร | ขนาด |
|---|---|---|---|
| **ML0** | พื้นฐาน: ตาราง UCD, `Script` เต็ม, itemization, API direction/lang, FontIndex v2, fallback ทีละ cluster, `lang` ใน style, hex box | ทุก script ถึง L0 เมื่อมีฟอนต์ · script ง่าย (Armenian, Georgian, Ethiopic, …) ถึง L1 | M |
| **ML1** | Bidi + Arabic/Hebrew | อาหรับ เปอร์เซีย อูรดู ฮีบรู ถึง L3 | L |
| **ML2** | Indic | ภาษาอินเดียหลัก 9 script + สิงหล ถึง L3 | L |
| **ML3** | CJK: encodings, CFF, Han fallback ตาม `lang`, breaking/selection, ruby แนวนอน · **ML3v**: vertical writing mode | จีน ญี่ปุ่น เกาหลี ถึง L3 แนวนอน · แนวตั้งภายหลัง | L + L |
| **ML4** | SEA dictionary scripts: ลาว เขมร พม่า (shaper + dictionary) | ถึง L3 | M |
| **ML5** | Emoji สี (COLR v0/CBDT ก่อน, แล้ว sbix/COLR v1) | emoji ถูกต้องทุก OS | M |
| **ML6** | Long tail: USE script ที่เหลือ, Mongolian, script ประวัติศาสตร์, hyphenation, special casing, `quotes`, counter style, kashida, font pack ครบทุกกลุ่ม | coverage ทุก script ที่มีฟอนต์ถึง L1 | L |

ลำดับนี้ตรงกับที่ owner กำหนด (bidi + Arabic/Hebrew → Indic → CJK → SEA → emoji → long tail) โดยเพิ่ม ML0 ไว้ข้างหน้าเพราะทุก milestone ต้องใช้ · ข้อสังเกต: ML4 (SEA) เล็กและใช้โครงไทยซ้ำ ทำคู่ขนานกับ ML2/ML3 ได้ถ้ามีคน · font pack client อยู่ใน ML1 (Linux ต้องการ pack Arabic ก่อนใคร) และขยายกลุ่ม pack ในแต่ละ milestone

## 20. Work package

กติกาเดียวกับ phase-3 §20: WP แต่ละตัวถือไฟล์ของตัวเอง, ไฟล์กลางแก้โดยผู้ประสาน (P), ทุก WP รายงานขนาด binary ที่เพิ่มบน Linux และผล bench ของ metric ที่มันเป็นเจ้าของ · ขนาด S/M/L ตาม ROADMAP

### 20.1 P (ผู้ประสาน ก่อนแตกงานของแต่ละ milestone)

- ADR ข้อมูลของ milestone (license ของ UCD เพิ่ม, dictionary, index ของ encoding, ฟอนต์ test, ชุด test ของ HarfBuzz/UTRT) — ตามแบบ ADR 0019/0022
- `data-sources.lock`, `.github/workflows/ci.yml` (fuzz matrix, job ที่ fetch ฟอนต์), `benches/budgets.toml`, `fuzz/Cargo.toml`, บรรทัด `mod` ใน `lib.rs` ของ crate ที่ WP จะเพิ่ม module, dispatch ใน `xtask/src/main.rs`
- stub ของ API ที่หลาย WP ใช้ (`Direction`, `Language`, `Script(u8)`, `ShapeRequest` ฟิลด์ใหม่ที่มี default)

### 20.2 ML0 — พื้นฐาน

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **UC** | ตาราง UCD + `Script` เต็ม | `xtask/src/gen/ucd.rs`, `resincore-text/src/ucd/**`, `shape/mod.rs` (ส่วน `Script`) | P | M |
| **IT** | Itemization (script + Script_Extensions + font + lang + level hook) | `resincore-text/src/itemize.rs`, `resincore-layout/src/adapters.rs` (ส่วน shaping/split_fonts), `ShapeCache` key | UC | M |
| **FB** | FontIndex v2 + fallback ทีละ cluster + ลำดับต่อ OS + hex box + mapping ไฟล์ใหญ่ | `resincore-text/src/font/{index,set}.rs`, `resincore-render/src/fonts.rs`, `resincore-gfx/src/glyph.rs` (hex box) | UC | M |
| **LA** | `lang` ใน computed style + `Content-Language` | `resincore-css` (ส่วน lang), `resincore-render` (header), `selector.rs` ใช้ค่าเดียวกัน | P | S |
| **CV** | `xtask lang-coverage` + `resincore://languages` | `xtask/src/lang_coverage.rs`, `resincore-browser` (หน้า internal) | UC, FB | S |

**Acceptance ML0:** `xtask gen ucd --check` ผ่าน · หน้า sample ของทุก script ที่มีฟอนต์ Noto ใน data-cache ไม่มี `.notdef` (`lang.scripts_l0` = จำนวน script ที่มีฟอนต์) · static-10: `layout.static10_ms`, `mem.static10_tab_mean`, golden ภาพเดิมไม่เปลี่ยน · `font.index_load_ms` < 5 ms · fuzz ไม่ crash

### 20.3 ML1 — Bidi + Arabic/Hebrew

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **BD** | UAX #9 | `resincore-text/src/bidi/**`, test conformance, fuzz `bidi_levels` | UC | M |
| **BC** | CSS/HTML ทิศทาง | `resincore-css` (`direction`, `unicode-bidi`, `text-align: start/end`, logical property ที่จำเป็น), UA stylesheet (`dir`, `bdi`, `bdo`, `dir=auto`) | P | M |
| **BL** | Bidi ใน inline layout | `resincore-layout/src/inline.rs`, `boxtree.rs` (การแทรก control), `fragment.rs` · flex/table ที่ใช้ `direction` | BD, BC, IT | L |
| **AR** | Arabic + Hebrew shaper + GPOS type 3 + presentation-form fallback + `rtlm` | `resincore-text/src/shape/{arabic,hebrew}.rs`, `otl.rs` (type 3), `shape/mod.rs` (direction) | UC | M |
| **BE** | Caret/selection/hit test/editing แบบ bidi + นโยบาย Backspace ต่อ script + address bar spoof | `resincore-render/src/interact/**`, `resincore-browser` (URL display) | BL | M |
| **PK** | Font pack client + manifest + key + pack `arabic`/`hebrew` | `crates/resincore-fontpack/**` (crate ใหม่ใน browser process), `xtask/src/fontpack.rs` (สร้าง/ลงนาม), workflow release | P | M |

**Acceptance ML1:** `BidiTest.txt` และ `BidiCharacterTest.txt` 100% · WPT `css-writing-modes` (bidi ส่วนแนวนอน) + `dir_*` ≥ 85% ของที่ไม่ใช้ JS · reftest Arabic ≥ 60, Hebrew ≥ 30 ผ่าน 100% กับฟอนต์อ้างอิง 2 ตัว · differential vs oracle บน corpus Arabic: glyph ตรง ≥ 99.5% (ที่เหลือมีเหตุผลใน allowlist) · ผู้อ่านภาษาอาหรับและฮีบรูตรวจ golden · `text.bidi_scan_mb_ms`, `mem.lang_ltr_delta` = 0 · pack ติดตั้งได้บน Linux ที่ไม่มีฟอนต์ Arabic, ลายเซ็นผิด/hash ผิดถูกปฏิเสธ (test ทุกข้อแบบตาราง client ของ auto-update)

### 20.4 ML2 — Indic

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **IN** | Indic shaper (9 script, v1+v2 tag) + syllable ใน cluster/overflow-wrap | `resincore-text/src/shape/indic/**`, `shape/normalize.rs` | UC, IT | L |
| **US** | USE shaper + generator ของตาราง USE (Sinhala, Tibetan และ script ที่ ML6 ใช้ต่อ) | `resincore-text/src/shape/use_/**`, `xtask/src/gen/use_table.rs` | UC | L |
| **OR** | Oracle + differential harness + ชุด test HarfBuzz/UTRT ที่เป็นข้อมูล | `crates/resincore-text-oracle/**` (ไม่ ship), `resincore-text/tests/shaping_data.rs` | ADR 0023 อนุมัติข้อ oracle | M |

**Acceptance ML2:** reftest Devanagari ≥ 60, script Indic อื่น ≥ 30 ต่อ script ผ่าน 100% กับฟอนต์ 2 ตัว · ชุด test ของ HarfBuzz ส่วน Indic/USE ที่นำมาได้ ≥ 98% · differential ≥ 99.5% · `text.shape_devanagari_mb_ms` < 3× ไทย · ผู้อ่านภาษาฮินดีและอีกอย่างน้อย 2 ภาษาตรวจ golden · Backspace แบบ code point มี test

> OR ทำได้ตั้งแต่ ML1 ถ้าเจ้าของอนุมัติเร็ว — แนะนำให้เริ่มพร้อม AR

### 20.5 ML3 — CJK

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **EN** | Encoding CJK 7 ตัว (decode + encode) + sniff ตาม locale/TLD | `resincore-encoding/src/{cjk/**,generated.rs}`, `xtask/src/gen/encoding.rs`, fuzz `decode_*`/`encode_*` | P | M |
| **CF** | CFF + CFF2 (static instance) + cmap 0/2/6/13/14 | `resincore-text/src/font/{cff/**,cmap.rs}` | P | L |
| **HN** | Han fallback ตาม `lang`, Hangul shaper, line-break tailoring ตามภาษา, double-click CJK ตาม script run, `font-variant-east-asian` | `font/set.rs` (ส่วน Han), `shape/hangul.rs`, `linebreak/uax14.rs` (tailoring), `segment/word.rs` | FB, LA | M |
| **RB** | Ruby แนวนอน | `resincore-layout/src/ruby.rs`, `resincore-css` (`display: ruby*`, `ruby-position`) | P | M |
| **VT** | Vertical writing mode (ML3v): logical geometry ใน layout + vmtx/vert + glyph หมุน + text-combine-upright | `resincore-layout/**` (ทีละ formatting context — แตกเป็น VT1–VT4 ตอนเขียน design ของเฟส), `font/vmtx.rs`, `resincore-gfx` (glyph หมุน) | ML3 แนวนอนเสร็จ | L |

**Acceptance ML3:** encoding: roundtrip ทุก pointer, กรณีจาก WPT ผ่าน 100%, `encoding.decode_cjk_mb_ms` < 10 · CFF: ทุก glyph ของ Noto Sans CJK (data-cache) ได้ outline เท่ากับ oracle (± 1 unit) · reftest CJK ≥ 30 ต่อภาษา (ja, zh-Hans, zh-Hant, ko) รวม kinsoku · `mem.lang_cjk_tab` < 40 MB · IME ญี่ปุ่น/จีน/เกาหลีบน 3 OS ผ่าน checklist มือ · VT: WPT `css-writing-modes` (ส่วน vertical) ≥ 80%

### 20.6 ML4 — SEA dictionary scripts

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **SA** | Generalize segmenter ไทยเป็น SA framework + `xtask gen dict` | `resincore-text/src/segment/{sa/**,thai.rs,tcc.rs}`, `linebreak/uax14.rs` (ส่วน SA dispatch), `xtask/src/gen/dict.rs` | UC | M |
| **SD** | ลาว เขมร พม่า: cluster rule + dictionary + ชุดทอง | `segment/sa/{lao,khmer,myanmar}.rs`, `data/{lao,khmer,myanmar}-words/` | SA | M |
| **SS** | Khmer + Myanmar shaper, Lao ใน shaper ไทย | `shape/{khmer,myanmar}.rs`, `shape/thai.rs` (ส่วน Lao) | UC (US ถ้าใช้ร่วม) | M |

**Acceptance ML4:** ไทย: F1 ทุกชุดทองและผล `segment_gold.rs` เท่าเดิมทุกบิต, `segment_alloc` heap = 0 · สามภาษา: ตัดกลาง cluster = 0, F1 รายงาน (gate เมื่อมีชุดทองที่ตรวจแล้ว ≥ 0.90), `text.segment_*_mb_ms` < 50 · dictionary รวม ≤ 1 MiB · reftest ≥ 30 ต่อ script · license ของ laodict/burmesedict บันทึกใน ADR ข้อมูล

### 20.7 ML5 — Emoji

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **EM** | COLR v0 + CPAL + CBDT/CBLC + presentation selection | `font/{colr,cpal,cbdt}.rs`, `font/set.rs` (emoji presentation), `resincore-paint` (glyph สี), `resincore-gfx/src/glyph.rs` (RGBA) | CF (cmap 14), FB | M |
| **E2** | sbix + COLR v1 + pack `emoji` | `font/{sbix,colr_v1}.rs`, `resincore-gfx` (gradient) | EM | M |

**Acceptance ML5:** `emoji-test.txt` fully-qualified ทุกตัว = 1 cluster และ 1 glyph กับ Noto Color Emoji ที่ pin · reftest emoji บนฟอนต์ COLR v0, CBDT, COLR v1 · Windows/macOS/Linux ตรวจด้วยตาบนฟอนต์ระบบ · fuzz `font_colr` ตรวจ cycle

### 20.8 ML6 — Long tail

แตก WP ตอนเขียน design ของเฟสที่มันลง: script USE ที่เหลือ, Mongolian (joining + vertical), Syriac/N'Ko/Adlam (ใช้ AR), script ประวัติศาสตร์, `hyphens: auto` + pattern pack, special casing, `quotes: auto`, counter style ต่อภาษา, kashida justify, `BASE` table, `text-spacing-trim`/`text-autospace`, CJK word pack (`cjdict`), pack ครบทุกกลุ่ม · **Acceptance:** `lang.scripts_l1` = ทุก script ที่มีฟอนต์ใน Noto

## 21. ข้อเสนอการแก้ ROADMAP

เขียนลงใน [ROADMAP.md](../ROADMAP.md#ข้อเสนอ-track-ภาษา-รอเจ้าของอนุมัติ) เป็นส่วน **"ข้อเสนอ: track ภาษา (รอเจ้าของอนุมัติ)"** — milestone เดิม (M6.3, M6.5, CFF ใน M5.1) ยังไม่ถูกลบ แต่มีหมายเหตุชี้มาที่ข้อเสนอ สรุป:

| Milestone | ลงเฟส | เหตุผล |
|---|---|---|
| ML0 พื้นฐาน | 4 (track คู่ขนานกับ JS แบบ M2.6) | ไม่ชนกับงาน JS; layout/text ว่างหลังเฟส 3 |
| ML1 Bidi + Arabic/Hebrew | 4 | ผู้ใช้กลุ่มใหญ่ (~600 ล้าน), จำเป็นก่อนเว็บ JS ที่ใช้ `dir` · เป็นบททดสอบการ refactor inline layout ที่ยังเล็ก |
| ML2 Indic | 5 | ผู้ใช้กลุ่มใหญ่ที่สุดที่ยังไม่มี (~1 พันล้าน) |
| ML3 CJK แนวนอน (+ CFF ย้ายจาก M5.1 มาที่นี่) | 5 | ต้องมี CFF (เดิมอยู่เฟส 5 อยู่แล้ว) |
| ML4 SEA dictionary | 5 (ย้ายมาจาก M6.3) | เล็ก ใช้โครงไทยซ้ำ เป็นจุดแข็งของโปรเจกต์ |
| ML5 Emoji | 5 | ต้องมี cmap 14 จาก ML3 และ glyph สีคู่กับ GPU mode |
| ML3v Vertical writing mode | 6 (แทน M6.5 ส่วน vertical) | refactor layout ใหญ่ ทำหลัง grid/multi-column ของเฟส 5 |
| ML6 Long tail | 6–7 | |

## 22. คำถามเปิดสำหรับเจ้าของโปรเจกต์

1. **อนุมัติลำดับและการจัดเฟส** ใน §19/§21 — โดยเฉพาะการเริ่ม ML0+ML1 คู่ขนานกับ JS ในเฟส 4 (แทนการรอเฟส 6)
2. **Shaper ของเราเอง + oracle สำหรับ test:** ยืนยันว่าไม่ใช้ engine ข้อความภายนอกใน binary (ADR 0023 ข้อ 1) และอนุญาต `harfrust` (MIT) เป็น dev-dependency ใน crate test ที่ไม่ ship (ADR 0023 ข้อ 2) หรือไม่
3. **Font pack:** ยอมรับการดาวน์โหลดฟอนต์แบบลงนาม (ADR 0023 ข้อ 4) หรือไม่ · ใช้ **key แยก** จาก key ของ update หรือไม่ (เสนอ: แยก) · host บน GitHub Releases ของ repo เดียวกันหรือ repo แยก (`ResinCore-FontPacks`) เพื่อไม่ให้หน้า release ของ browser รก
4. **งบขนาด binary:** ยอมรับงบ ≤ 2 MiB สำหรับงานภาษาทั้งหมดภายใต้ gate 12 MiB หรือไม่ และถ้า headroom หมดหลัง JS ให้ย้ายข้อมูลไป pack (เสนอ) หรือขยับ gate
5. **Linux ที่ไม่มีฟอนต์:** ควรมีตัวเลือกให้ installer/package ของ distro ติดตั้ง pack พื้นฐาน (Arabic, Devanagari, CJK) ไปพร้อมเลยหรือไม่ (ข้อมูลไม่รั่วเพราะไม่ได้ขอตอนเปิดหน้า)
6. **ผู้อ่านภาษา:** ใครตรวจภาพอ้างอิงและชุดทองของ Arabic, Hebrew, Hindi (+2 ภาษา Indic), จีน, ญี่ปุ่น, เกาหลี, ลาว, เขมร, พม่า — อาสาจากชุมชน, จ้าง, หรือยอมรับการตรวจด้วย oracle อย่างเดียวในบางภาษา · และนโยบาย Backspace ที่ผู้ใช้ลาว/เขมร/พม่าคาดหวัง
7. **Dictionary SEA:** ยอมรับ license ของส่วน third-party ของ laodict/burmesedict ใน ICU (ต้องอ่านเงื่อนไขก่อน — ถ้าไม่เข้ากับ AGPL ต้องหารายการคำอื่น) และฝังใน binary (≤ 1 MiB) หรือให้เป็น pack
8. **Han fallback เมื่อไม่มี `lang`:** ใช้ locale ของ UI แล้วลำดับ JP → SC → TC → KR (แบบ Chrome) หรือเลือกจาก encoding/TLD ของหน้าด้วย
9. **Zawgyi (พม่า):** ตรวจจับและแปลงเป็น Unicode อัตโนมัติ (แบบที่ Facebook/Android เคยทำ) หรือแสดงตามจริง
10. **การเดา encoding จากเนื้อหา** (สำหรับหน้า CJK เก่าที่ไม่ประกาศ charset): ทำ detector ของเราเอง (แบบ chardetng) ในเฟสใด หรือพอแค่ locale/TLD
11. **IME ระดับ OS:** ยอมรับข้อจำกัดของ `winit` (ไม่มี clause/surrounding text) ไปก่อน หรือวางงาน IME native ใน `resincore-platform` (TSF, `NSTextInputClient`, Wayland text-input-v3/IBus) — ทั้งงาน `unsafe` และ review แยกตาม ADR 0011 C.3
12. **Backspace ภาษาไทย:** ARCHITECTURE §10.2 ว่า "ลบทีละ code point" แต่ phase-3 §9.1 และโค้ดปัจจุบันลบทั้ง cluster — ยืนยันนโยบายไทยก่อนทำตารางนโยบายต่อ script (§13.2)
13. **Vertical text:** ยืนยันว่าอยู่เฟส 6 (refactor layout ใหญ่) ได้ — หรือมีผู้ใช้เป้าหมาย (เช่น เว็บวรรณกรรมญี่ปุ่น) ที่ต้องการเร็วกว่านั้น
14. **Corpus สำหรับ differential test:** ใช้ข้อความ UDHR ต่อภาษา (ต้องตรวจ license) หรือให้ทีม/อาสาเขียน corpus เองแบบชุดทองไทย
