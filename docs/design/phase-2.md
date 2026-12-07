# Design — เฟส 2: First Pixels

> สถานะ: **ผูกมัด** สำหรับงานเฟส 2 · ขยายจาก [ROADMAP เฟส 2](../ROADMAP.md#เฟส-2--first-pixels) และ [ARCHITECTURE §7, §10](../ARCHITECTURE.md)
> เอกสารนี้ตรึงเฉพาะ **interface ระหว่าง crate** และเกณฑ์รับงาน — รายละเอียดภายใน crate เป็นสิทธิ์ของผู้ทำ work package
> รูปแบบ, กติกา, และวิธีทำงานสืบจาก [phase-1.md](phase-1.md) ทั้งหมด เว้นแต่เขียนไว้ต่างในที่นี้

## สารบัญ

1. [เป้าหมายและสิ่งที่ไม่ทำ](#1-เป้าหมายและสิ่งที่ไม่ทำ)
2. [Crate และกราฟ dependency](#2-crate-และกราฟ-dependency)
3. [กติการ่วมของเฟส](#3-กติการ่วมของเฟส)
4. [`resincore-css`](#4-resincore-css)
5. [`resincore-text`: font + shaping](#5-resincore-text-font--shaping)
6. [`resincore-text`: ตัดคำไทย + line breaking](#6-resincore-text-ตัดคำไทย--line-breaking)
7. [`resincore-layout`](#7-resincore-layout)
8. [`resincore-paint` และ `resincore-gfx`](#8-resincore-paint-และ-resincore-gfx)
9. [หน้าต่างและ shell](#9-หน้าต่างและ-shell)
10. [`resincore-script` front-end](#10-resincore-script-front-end)
11. [ข้อมูลทดสอบ, ฟอนต์, dictionary](#11-ข้อมูลทดสอบ-ฟอนต์-dictionary)
12. [การวัดและ gate](#12-การวัดและ-gate)
13. [Fuzz target และเพดาน](#13-fuzz-target-และเพดาน)
14. [Work package](#14-work-package)
15. [งานค้างจากเฟส 1](#15-งานค้างจากเฟส-1)
16. [ความเสี่ยง](#16-ความเสี่ยง)
17. [สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน](#17-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน)
18. [สถานะ implementation จริง](#18-สถานะ-implementation-จริง)

---

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**ของที่รันได้เมื่อจบเฟส:** `resincore open <url|path>` เปิดหน้าต่างที่วาดหน้า static (HTML + CSS ในหน้าและ `<link rel=stylesheet>`) ด้วย CPU, scroll ได้, มี address bar ขั้นต่ำ, และวางวรรณยุกต์/ตัดบรรทัดภาษาไทยถูกต้อง · `resincore render <url|path> --png <file>` วาดแบบ offscreen (ใช้ใน reftest และ CI ที่ไม่มีจอ)

**ปิดเฟสเมื่อ:** หน้าบทความไทยจริง 10 หน้า (ชุด static-10 ส่วนไทย 6 หน้า + หน้าไทยเพิ่มอีก 4 หน้าที่ commit ใน `tests/data/pixels-10/`) ตัดบรรทัดและวางวรรณยุกต์ถูกต้องเทียบกับภาพอ้างอิงที่คนตรวจแล้ว (§11.4) และทุก gate ใน §12 ผ่าน

**ไม่ทำในเฟสนี้:** รูปภาพ (`<img>` วาดเป็นกรอบ alt), ฟอร์มที่โต้ตอบได้, flex/grid/table layout (table วาดเป็น block ซ้อน), `transform`/`opacity` animation, multi-process/sandbox (เฟส 3), GPU (`wgpu`, เฟส 5), CFF/variable font/WOFF (เฟส 5), การรัน JS (เฟส 4 — เฟสนี้มีแค่ lexer/parser)

## 2. Crate และกราฟ dependency

| Crate | ใหม่ | หน้าที่ | crate ภายนอก |
|---|---|---|---|
| `resincore-css` | ✓ | CSS Syntax, selector, cascade, computed style, UA stylesheet ที่สร้างตอน build | ห้าม |
| `resincore-text` | ✓ | OpenType parser, shaper ละติน+ไทย, glyph outline, segmenter ไทย, UAX #14 | ห้าม |
| `resincore-layout` | ✓ | box tree, block/inline, float พื้นฐาน, position relative/absolute → fragment tree | ห้าม |
| `resincore-paint` | ✓ | fragment tree → display list แบบแบน | ห้าม |
| `resincore-gfx` | ✓ | rasterizer (path coverage, glyph, fill, border) → RGBA premultiplied; present ผ่าน `softbuffer` | `softbuffer` ([ADR 0016](../decisions/0016-window-and-present.md)); `unsafe` ได้ใน module `simd` ตาม ADR 0011 C.2 |
| `resincore-script` | ✓ | lexer + parser ES2020 → AST | ห้าม |
| `apps/resincore-shell` | — | เพิ่ม `open` (หน้าต่าง) และ `render --png` | `winit` (ADR 0011 A, [ADR 0016](../decisions/0016-window-and-present.md)) |

กราฟ (ลูกศร = พึ่ง):

```
resincore-common ◄── resincore-css ◄──┐
resincore-dom    ◄── resincore-css    │
resincore-common ◄── resincore-text ◄─┼── resincore-layout ◄── resincore-paint ◄── resincore-gfx
                                │        ▲                                 ▲
resincore-html, resincore-dom ────────┘        │                                 │
apps/resincore-shell ──► html, css, text, layout, paint, gfx, net, (winit, softbuffer)
resincore-script ──► resincore-common เท่านั้น
```

`resincore-gfx` ไม่พึ่ง `resincore-text`: glyph เข้า gfx เป็น outline (§8.2) · `resincore-paint` พึ่ง `resincore-layout` (อ่าน fragment) และ `resincore-text` (ชนิด `GlyphRun`)

## 3. กติการ่วมของเฟส

ใช้ [phase-1 §3](phase-1.md#3-กติการ่วมของเฟส) ทุกข้อ (ไม่ panic บน input, ไม่ recursion ตามความลึกของ input, ทุกอย่างมีเพดาน, ตารางสร้างด้วย `xtask gen` + `--check`, split-point test สำหรับ parser แบบ streaming, skip list มีเหตุผล, คำต้องห้ามของ repo) และเพิ่ม:

1. **Clippy ของ toolchain ที่ CI ใช้** (stable ล่าสุด) ต้องผ่านในเครื่องก่อน push นอกจาก toolchain ที่ติดตั้งเป็นค่าเริ่มต้น
2. **CLI ยังเป็น headless:** `fetch`, `dump`, `update`, `--version`, `render` ต้องไม่ init `winit` หรือเปิดหน้าต่าง · ห้ามตั้ง `windows_subsystem = "windows"` (จะทำให้ stdout ของ CLI หาย) · `open` เท่านั้นที่สร้างหน้าต่าง
3. **CI ไม่มีจอ:** ทุก test ที่เกี่ยวกับภาพรันผ่าน `render` แบบ offscreen; test ของหน้าต่างจริงอยู่หลัง `#[ignore]` และรันมือ
4. **Determinism ของภาพ:** raster ต้องให้ pixel เดียวกันทุก OS (ไม่มี float ที่ขึ้นกับ FMA/SIMD path โดยไม่มี fallback ที่ผลตรงกัน) — reftest เทียบแบบ exact หรือมี tolerance ที่ประกาศไว้ต่อกรณี
5. **ฟอนต์ระบบไม่เข้า test ที่ gate:** reftest ที่ gate ใช้ฟอนต์ที่ vendor/fetch แบบ pin hash เท่านั้น (§11.3); ฟอนต์ระบบใช้ใน `open` และใน test มือ

## 4. `resincore-css`

**ขอบเขต:** CSS Syntax Level 3 (tokenizer + parser แบบ error recovery, `@import` ไม่ทำ, `@media` ประเมิน `screen` + `min-/max-width`), Selectors Level 3 + `:is()`/`:where()`/`:not()` (selector list ใน argument), cascade (origin UA/author, specificity, order, `!important`, `inherit`/`initial`/`unset`), custom property + `var()` พร้อม fallback และตรวจวงจร, `style=""` attribute

**ชุด property ของเฟส 2** (ที่เหลือ parse ได้แต่ไม่มีผล): `display` (block, inline, inline-block, none, list-item; ค่าอื่น → block), `position`, `top/right/bottom/left`, `float`, `clear`, `width/height`, `min-/max-width/height`, `margin*`, `padding*`, `border-*-width/style/color` (solid, none เท่านั้นที่วาด), `box-sizing`, `color`, `background-color`, `font-family`, `font-size`, `font-weight`, `font-style`, `line-height`, `text-align` (รวม `justify`), `text-indent`, `text-decoration-line` (underline, line-through), `white-space`, `word-break`, `overflow-wrap`, `line-break`, `list-style-type` (disc, decimal, thai, none), `visibility`, `overflow` (visible/hidden → clip)

**Interface ที่ crate อื่นพึ่ง:**

```rust
pub struct Stylesheet { /* rule ที่ parse แล้ว + index ตาม id/class/tag */ }
pub fn parse_stylesheet(css: &str, origin: Origin, limits: &CssLimits) -> (Stylesheet, Vec<CssError>);
pub fn ua_stylesheet() -> &'static CompiledSheet;          // สร้างโดย `cargo xtask gen css-ua`, ไม่ parse ตอนรัน

pub struct StyleEngine { /* stylesheet + cache ของ style group */ }
impl StyleEngine {
    pub fn new(viewport: Viewport) -> Self;
    pub fn add_sheet(&mut self, sheet: Stylesheet);
    /// คำนวณ style ทุก element แบบ iterative (ไม่ recursion) — คืน map NodeId → StyleId
    pub fn style_document(&mut self, doc: &Document) -> Styles;
}
pub struct Styles { /* NodeId → StyleId; StyleId → Arc<ComputedStyle> ที่ intern แล้ว */ }
impl Styles { pub fn get(&self, node: NodeId) -> Option<&ComputedStyle>; pub fn group_count(&self) -> usize; }

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ComputedStyle { /* ค่า computed ของทุก property ในชุดเฟส 2; ความยาวเป็น Length::{Px(f32 แบบ fixed-point), Percent, Auto} */ }
```

- **Style group ที่แชร์:** element ที่ได้ computed style เท่ากันชี้ `StyleId` เดียวกัน (intern ด้วย hash + eq) · gate: จำนวน group ที่ไม่ซ้ำ ≤ 10% ของจำนวน element บน static-10 (`style.groups_per_element`)
- **ตัวเลข:** ความยาวที่ computed เก็บเป็น fixed-point 1/64 px (`i32`) เพื่อให้ผลเท่ากันทุก OS (§3 ข้อ 4)
- **ชื่อ property/keyword:** ตาราง static ของ crate เอง (`gen css-ua` สร้างด้วย) — ไม่ใช้ `atoms.txt` ของ DOM · selector อ่านชื่อ tag/attribute ผ่าน atom ของ DOM ที่มีอยู่แล้ว

**ทดสอบ:** `css-parsing-tests` (§11.1) 100% ของไฟล์ที่ใช้ได้กับ API ของเรา (รายการไฟล์ที่ไม่ใช้พร้อมเหตุผลอยู่ใน runner), selector matching แบบตาราง, cascade แบบตาราง, `var()` วงจร/fallback, UA sheet `--check`

## 5. `resincore-text`: font + shaping

**ขอบเขต:** table `cmap` (format 4, 12), `head`, `hhea`, `hmtx`, `maxp`, `loca`, `glyf` (รวม composite แบบมีเพดานความลึก), `OS/2`, `name`, `post`, `GDEF`, `GSUB` (type 1–4, 6), `GPOS` (type 1, 2, 4, 5, 6; feature `kern`, `mark`, `mkmk`) · shaper ละติน (kern, liga) + ไทย ตาม [ARCHITECTURE §10.2](../ARCHITECTURE.md#102-font-shaping-mark-positioning) (decompose `ำ`, ลำดับนิคหิตก่อนวรรณยุกต์, ccmp/locl/liga, mark/mkmk) · **fallback ไทย** สำหรับฟอนต์ที่ไม่มี GPOS ไทย: PUA ทางเลือกตามธรรมเนียมฟอนต์ไทยบน Windows ถ้ามี ไม่งั้นคำนวณจาก bounding box (mark ห้ามซ้อนทับกัน)

**Interface:**

```rust
pub struct Font { /* &'static [u8] หรือ Arc<[u8]> + offset ของ table ที่ตรวจแล้ว */ }
impl Font {
    pub fn parse(data: Arc<[u8]>, index: u32, limits: &FontLimits) -> Result<Font, FontError>;
    pub fn metrics(&self) -> FontMetrics;              // units_per_em, ascender, descender, line_gap, x_height
    pub fn glyph_outline(&self, glyph: u16, out: &mut OutlineBuilder) -> Result<(), FontError>;
}
pub struct ShapeRequest<'a> { pub text: &'a str, pub font: &'a Font, pub size_px: f32, pub script: Script, pub features: &'a [Feature] }
pub fn shape(req: &ShapeRequest<'_>, out: &mut GlyphRun) -> Result<(), ShapeError>;

pub struct GlyphRun {
    pub glyphs: Vec<u16>,
    pub advances: Vec<i32>,       // 1/64 px
    pub offsets: Vec<(i32, i32)>, // 1/64 px, (x, y) จาก mark positioning
    pub clusters: Vec<u32>,       // byte offset ใน text ของ cluster ที่ glyph นี้อยู่ (ไม่ลดลง)
}
pub struct FontSet { /* ลำดับ fallback ต่อ script; ฟอนต์ฝังเป็นทางสุดท้าย */ }
pub fn embedded_ui_font() -> &'static [u8];          // ADR 0017
```

- **Outline → gfx:** `OutlineBuilder` เป็น trait (`move_to`, `line_to`, `quad_to`, `close`) — `resincore-gfx` implement ฝั่งรับ จึงไม่พึ่งกัน
- **Font index cache (ฟอนต์ระบบ):** enumerate ฟอนต์ระบบครั้งแรกใน thread พื้นหลัง เขียน index (family, style, ช่วง script ที่ครอบคลุม, path, mtime) ลง cache dir · ครั้งถัดไปโหลด index < 5 ms (`text.font_index_load_ms`) · การอ่าน/map ไฟล์ฟอนต์อยู่ใน shell/`resincore-gfx` ฝั่ง platform แล้วส่ง `Arc<[u8]>` เข้า `resincore-text` (ADR 0011 C.4)

**ทดสอบ:** reftest ไทย ≥ 60 กรณี (วรรณยุกต์/สระทุกแบบ, พยัญชนะหางยาว `ป ฝ ฟ ฬ`, `ำ`, `ญ ฐ`) กับฟอนต์อ้างอิงที่ fetch แบบ pin hash (§11.3) — ระดับนี้เทียบ `GlyphRun` (glyph id + offset) กับ expected ที่คนตรวจแล้ว ไม่ต้องเทียบ pixel · fuzz ทุก table

## 6. `resincore-text`: ตัดคำไทย + line breaking

**ขอบเขต:** UAX #14 เต็ม (pair table + LB1–LB31, Unicode 18.0.0) · ช่วง class `SA` ภาษาไทยส่งต่อ: TCC (ห้ามตัดกลาง cluster) → dictionary maximal matching มองหน้า 3 คำ + heuristic คำนอก dictionary ([ARCHITECTURE §10.1](../ARCHITECTURE.md#101-ตัดคำและ-line-breaking)) · ตัวควบคุมจากผู้เขียน (ZWSP, `<wbr>` ที่ layout แปลงเป็น ZWSP, U+2060, `word-break`, `overflow-wrap`, `line-break`) มีลำดับเหนือ dictionary

**Interface:**

```rust
pub enum BreakKind { Mandatory, Allowed }
pub struct LineBreakOptions { pub word_break: WordBreak, pub line_break: LineBreakStrictness }
/// โอกาสตัดบรรทัด: (byte offset หลังจุดตัด, ชนิด) เรียงจากน้อยไปมาก; ไม่ allocate นอก `out`
pub fn line_breaks(text: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>);
/// ขอบคำไทย (ใช้ร่วมกับ selection/find ในเฟสหลัง) — ขอบทุกจุดเป็นขอบ TCC เสมอ
pub fn thai_words(text: &str, out: &mut Vec<u32>);
pub fn grapheme_boundaries(text: &str, out: &mut Vec<u32>);   // UAX #29
```

- **Dictionary:** double-array trie static สร้างด้วย `cargo xtask gen thaidict` จากรายการคำที่ pin ใน `xtask/data-sources.lock` · ≤ 600 KiB, heap = 0 · ที่มาและ license: [ADR 0018](../decisions/0018-thai-dictionary.md) — ระหว่างรอตัดสิน ใช้รายการคำชั่วคราวขนาดเล็กที่ทีมเขียนเอง (ให้ gate ขนาด/heap/ความเร็วทำงานได้ก่อน)
- **ตาราง UAX #14 / #29:** `cargo xtask gen linebreak` จาก `LineBreak.txt`, `GraphemeBreakProperty.txt`, `emoji-data.txt` ที่ fetch ผ่าน `fetch-data` (Unicode 18.0.0, เท่ากับเฟส 1)

**ทดสอบ:** `LineBreakTest.txt` ≥ 99% (skip commit ไว้พร้อมเหตุผล), `GraphemeBreakTest.txt` 100%, segmenter F1 ≥ 0.93 บนชุดทองที่ทีมตัดคำด้วยมือ (§11.2) และตัดกลาง cluster = 0, segment 1 MB ไทย < 50 ms บน R1, fuzz ไม่ crash

## 7. `resincore-layout`

**ขอบเขต:** box tree จาก DOM + `Styles` (anonymous block/inline box ตาม CSS 2.1), block formatting context, margin collapsing (พี่น้อง, แม่-ลูก, ว่าง), inline formatting context (line box, baseline, `line-height`, `vertical-align: baseline` อย่างเดียว, `text-align` รวม justify ที่กระจายที่ขอบคำไทยจาก segmenter), `float: left/right` + `clear`, `position: relative/absolute` (containing block ตาม CSS 2.1), box model ครบ, `overflow: hidden` → clip, list marker (disc/decimal/thai) · line height ของบรรทัดที่มีไทยใช้ metric ของฟอนต์ไทยที่ถูกเลือกจริงและไม่ clip mark ที่ล้น

**Interface:**

```rust
pub struct LayoutInput<'a> { pub doc: &'a Document, pub styles: &'a Styles, pub fonts: &'a FontSet, pub viewport_width: i32 /* 1/64 px */ }
pub fn layout(input: &LayoutInput<'_>, limits: &LayoutLimits) -> Result<FragmentTree, LayoutError>;
pub fn relayout_width(tree: &mut LayoutState, new_width: i32) -> FragmentTree;   // ใช้ cache ของ shaping/segment

pub struct FragmentTree { pub fragments: Vec<Fragment>, pub root: u32, pub content_height: i32 }
pub enum FragmentKind { Box { style: StyleId, border_box: Rect }, Text { run: GlyphRun, font: FontId, origin: Point, color: Rgba, decoration: Decoration }, Marker { … } }
pub struct Fragment { pub kind: FragmentKind, pub children: Range<u32>, pub clip: Option<Rect> }
```

- Fragment tree เป็น `Vec` แบน + ช่วง index ของลูก (ไม่มี pointer, เดินได้แบบ iterative)
- ระหว่างที่ `resincore-css`/`resincore-text` ยังไม่ merge ผู้ทำใช้ fixture builder ของตัวเองที่สร้าง `Styles`/`GlyphRun` ตาม interface ข้างบน

**Interface ที่สร้างจริง (WP-L, เพิ่มจากข้างบนแบบไม่ลบ):**

```rust
pub struct LayoutInput<'a> {
    pub doc: &'a Document,
    pub styles: &'a dyn StyleSource,   // แทน &Styles — adapter ของ resincore-css อยู่ใน resincore_layout::adapters (WP-I)
    pub fonts: &'a dyn Shaper,         // แทน &FontSet — adapter ของ resincore-text
    pub breaks: &'a dyn LineBreaker,   // เพิ่ม: resincore_text::line_breaks
    pub viewport_width: i32, pub viewport_height: i32,
}
pub struct LayoutState;  // LayoutState::new(&input, &limits) — เป็นเจ้าของทุกอย่าง ไม่ยืม adapter
pub struct FragmentTree { pub fragments: Vec<Fragment>, pub root: u32, pub content_height: i32,
                          pub truncated: bool, pub styles: Vec<(StyleId, LayoutStyle)> }
pub struct Fragment { pub kind: FragmentKind, pub children: Range<u32>, pub clip: Option<Rect>, pub node: Option<NodeId> }
```

- `FragmentKind::Box` มี `border: Edges` (ความกว้างที่ใช้จริง) · `Text`/`Marker` มี `size_px`
- ค่าที่ adapter คืนถูก sanitize เสมอ (`sanitize_run`, `sanitize_spans`, `sanitize_breaks`) — adapter ผิดจึงได้ภาพผิด ไม่ใช่ panic; WP-I ต้องทดสอบผ่าน pipeline จริง
- Type ที่ซ้ำกับ `resincore-text`/`resincore-paint` (`FontId`, `GlyphRun`, `FontMetrics`, `BreakKind`, `LineBreakOptions`, `Rgba`, `Rect`, `StyleId`) แปลงใน adapter
- ข้อที่ยังไม่ทำ: tab stop (tab กว้างคงที่ 8 ช่อง), containing block ของ abspos ที่บรรพบุรุษเป็น inline ใช้ block container ที่ใกล้ที่สุดแทน, เปอร์เซ็นต์นับเป็น 0 ใน intrinsic width

**ทดสอบ:** reftest ≥ 300 กรณี (รวม subset ของ CSS 2.1 ที่เขียนใหม่โดยทีม — ไม่ copy WPT ที่ยังไม่ตรวจ license) ผ่าน ≥ 95%; layout static-10 < 30 ms/หน้า และ relayout หลังเปลี่ยนความกว้าง < 15 ms บน R1

## 8. `resincore-paint` และ `resincore-gfx`

### 8.1 Display list (`resincore-paint`)

```rust
pub fn build_display_list(tree: &FragmentTree, styles: &Styles, scroll_y: i32) -> DisplayList;
pub struct DisplayList { pub items: Vec<Item>, pub glyphs: Vec<GlyphInstance>, pub bounds: Rect }
pub enum Item {
    FillRect { rect: Rect, color: Rgba },
    Border { rect: Rect, widths: [i32; 4], colors: [Rgba; 4] },           // solid เท่านั้นในเฟส 2
    Glyphs { font: FontId, size_px: f32, color: Rgba, range: Range<u32> },  // ชี้เข้า `glyphs`
    PushClip { rect: Rect }, PopClip,
}
pub struct GlyphInstance { pub glyph: u16, pub x: i32, pub y: i32 }      // 1/64 px
```

แบน, ไม่มี pointer, serialize/validate ได้ ([ARCHITECTURE §7](../ARCHITECTURE.md#7-rendering-pipeline)) · `validate()` ตรวจ range/clip ที่จับคู่ไม่ครบ → fuzz ได้

**ที่สร้างจริง (WP-P):** `build_display_list<T: FragmentSource, S: StyleSource>(tree, styles, scroll_y)` — paint นิยาม trait ของตัวเองและไม่ขึ้นกับ type ของ layout · implementation ของ trait สำหรับ `resincore_layout::FragmentTree` อยู่ใน `resincore-paint` (WP-I) และ style มาจาก `FragmentTree.styles` จึงไม่ต้องส่ง `&Styles`

**Pipeline เดียว (WP-I):** crate `resincore-render` (html → canvas) ที่ `render`, `open`, reftest และ `resincore-bench` เรียกร่วมกัน · `GlyphSource` บนฟอนต์ของ `resincore-text` อยู่ใน crate นี้

### 8.2 Raster (`resincore-gfx`)

```rust
pub struct Canvas { pub width: u32, pub height: u32, pub pixels: Vec<u32> }   // RGBA premultiplied, 8 bit/ช่อง
pub trait GlyphSource { fn outline(&self, font: FontId, glyph: u16, out: &mut dyn OutlineSink) -> bool; fn units_per_em(&self, font: FontId) -> u16; }
pub fn raster(list: &DisplayList, glyphs: &dyn GlyphSource, target: &mut Canvas, viewport: Rect);
pub fn encode_png(canvas: &Canvas, out: &mut Vec<u8>);   // stored/uncompressed deflate — ไม่ต้องมี compressor
```

- Path fill แบบ coverage accumulation, anti-alias grayscale, subpixel แนวนอนสำหรับ glyph, ไม่ hinting · glyph cache ต่อ (font, glyph, size, subpixel x) มีเพดานไบต์
- Present: `softbuffer` ใน module `present` ของ `resincore-gfx` ([ADR 0016](../decisions/0016-window-and-present.md)); raster ไม่รู้จักหน้าต่าง

## 9. หน้าต่างและ shell

- `resincore open <url|path>`: สร้างหน้าต่าง `winit` 1280×800, วาด chrome (address bar, ปุ่ม back/forward) ด้วย pipeline เดียวกับหน้าเว็บและฟอนต์ UI ที่ฝัง (ADR 0017), scroll ด้วยล้อเมาส์/PageUp/PageDown/ลูกศร/Space, Enter ใน address bar โหลด URL ใหม่, history back/forward ใน memory
- `resincore render <url|path> --png <file> [--width N] [--height N|--full]`: pipeline เดียวกันแบบ offscreen ไม่แตะ `winit`
- **วัดเฟรมแรก:** `resincore open --exit-after-first-frame <path>` พิมพ์เวลา (µs) ตั้งแต่ `main` ถึงหลัง present เฟรมแรกของ shell ลง stderr แล้วออก — `xtask bench-startup` เพิ่มโหมดนี้ (cold = ครั้งแรกหลัง boot/ล้าง cache ไม่ได้ใน CI → ใช้รันแรกหลัง build เป็นค่าประมาณ cold และค่ามัธยฐานของรันที่เหลือเป็น warm; นิยามเต็มรอ R1 ตาม ADR 0012)
- Thread: main (event loop + pipeline), raster ทำบน main ในเฟส 2 (worker เป็นงานเฟส 3) — scroll ทำโดย raster ใหม่เฉพาะส่วนที่โผล่ (blit ส่วนที่เหลือ) เพื่อให้ได้ 60 fps

## 10. `resincore-script` front-end

ES2020 lexer + parser → AST (arena, index ไม่ใช่ pointer), strict/sloppy, ASI, regex literal (เก็บ source ไม่ compile), template literal, class, async/generator, destructuring, optional chaining, `import`/`export` (parse เท่านั้น) · **ความลึก recursion มีเพดาน** (`ParseLimits::max_nesting`, ค่าเริ่มต้น 256) — เกินแล้วคืน error ไม่ stack overflow · ไม่ block การปิดเฟส

```rust
pub fn parse_script(src: &str, limits: &ParseLimits) -> Result<Ast, SyntaxError>;
pub fn parse_module(src: &str, limits: &ParseLimits) -> Result<Ast, SyntaxError>;
```

ทดสอบ: test262 หมวด syntax (parse-only: `negative: phase: parse` ต้อง error, ที่เหลือต้อง parse ได้) ≥ 95% · fuzz lexer/parser

## 11. ข้อมูลทดสอบ, ฟอนต์, dictionary

นโยบายเดียวกับ [ADR 0015](../decisions/0015-external-data-and-test-crates.md): ข้อมูลที่ test gate ต้องใช้ offline ถูก vendor พร้อม `LICENSE`, `SOURCE.md`, `MANIFEST.sha256`; ข้อมูลที่ใช้แค่สร้างตารางอยู่ใน `data-sources.lock` และ `fetch-data`

### 11.1 Vendor (ต้องอ่านไฟล์ LICENSE จริงก่อน commit — [ADR 0019](../decisions/0019-phase-2-test-data.md))

| ข้อมูล | ที่ | หมายเหตุ |
|---|---|---|
| `css-parsing-tests` | `crates/resincore-css/tests/data/css-parsing-tests/` | JSON |
| test262 เฉพาะ `test/language/**` ที่ใช้ได้กับ parse-only + harness metadata | `crates/resincore-script/tests/data/test262/` | ขนาดต้องวัดและบันทึกใน SOURCE.md ก่อน commit; ถ้าเกิน ~8 MiB ให้เลือก subset ที่ระบุใน SOURCE.md |
| reftest ของเรา | `tests/reftest/` (HTML + ภาพอ้างอิง PNG) | §11.4 |

### 11.2 ชุดทองตัดคำไทย

ทีมเขียนและตัดคำด้วยมือเอง (แนวเดียวกับ static-10) อย่างน้อย 3,000 คำใน `crates/resincore-text/tests/data/thai-gold/` แยกประเภท: ข่าว, ราชการ, ภาษาพูด, ชื่อเฉพาะ, ไทยปนอังกฤษ/ตัวเลข/emoji · ไม่ใช้ corpus ภายนอกที่มีเงื่อนไข non-commercial (ดู ADR 0018)

### 11.3 ฟอนต์

- **ฝังใน binary (UI + fallback สุดท้าย):** ค่าเริ่มต้น Noto Sans Thai + ฟอนต์ละติน Noto Sans (subset ตามที่จำเป็นเพื่อให้ binary < 9 MB) — license และขนาด **ต้องตรวจ** ([ADR 0017](../decisions/0017-fonts.md))
- **ฟอนต์อ้างอิงของ reftest:** ฟอนต์ที่ฝัง + ฟอนต์ไทยเปิดอีก 1–2 ตัวที่ fetch แบบ pin hash · ROADMAP ระบุ "ฟอนต์ไทยของ Windows" — แจกต่อไม่ได้ จึงรันเป็น test มือบน Windows เท่านั้น (ไม่ gate CI)

### 11.4 Reftest และภาพอ้างอิง

- กรณีหนึ่ง = `name.html` + `name-ref.html` (หน้าที่ให้ผลเดียวกันด้วยวิธีที่ง่ายกว่า) **หรือ** `name.html` + `name.png` (ภาพอ้างอิง)
- ภาพอ้างอิงสร้างด้วย `RESINCORE_BLESS=1` แล้ว **คนตรวจทุกภาพก่อน commit** (ไทย: คนที่อ่านไทยได้) · บันทึกผู้ตรวจและวันที่ใน `tests/reftest/REVIEWED.md`; ภาพที่ยังไม่ตรวจอยู่ใน `pending/` และไม่นับเป็นผ่าน
- เทียบ pixel แบบ exact เว้นแต่ไฟล์ `.meta` ของกรณีประกาศ tolerance (ค่าต่างสูงสุดต่อช่อง + จำนวน pixel)

## 12. การวัดและ gate

ใช้ `resincore-bench` + `xtask bench-phase1` ของเฟส 1 (เปลี่ยนชื่อคำสั่งเป็น `bench` พร้อม alias เดิม) · budget ใน `benches/budgets.toml`, baseline ใน `benches/baselines/phase-2.json`

| Metric | Gate | มาจาก |
|---|---|---|
| `css.parse_mb_s` | ข้อมูล | — |
| `style.groups_per_element` (static-10) | ≤ 0.10 | M2.1 |
| `style.ua_parse_at_startup` | = 0 (ตรวจว่า UA sheet ไม่ถูก parse) | M2.1 |
| `text.font_index_load_ms` | < 5 | M2.2 |
| `text.thai_segment_1m_ms` | < 50 (R1) | M2.3 |
| `text.thaidict_bytes` / `text.thaidict_heap` | ≤ 600 KiB / = 0 | M2.3 |
| `layout.static10_ms` (ต่อหน้า, สูงสุด) / `layout.relayout_ms` | < 30 / < 15 (R1) | M2.4 |
| `paint.scroll_frame_ms` (p95, static-10 ที่ 1280×800) | < 16.7 (R1) | M2.5 |
| `startup.first_frame_cold_ms` / `_warm_ms` | < 300 / < 100 (R1) | M2.5 |
| `mem.blank_rss` / `mem.static10_rss_mean` | < 25 MB / < 30 MB | M2.5 |
| `binary.size` | < 9 MB | M2.5 |

Wall-clock gate เตือนอย่างเดียวใน `cargo xtask ci` (เหมือนเฟส 1) และ gate จริงเมื่อรันบน R1 · ค่าที่ deterministic (allocation, byte, จำนวน group) fail ทันที

## 13. Fuzz target และเพดาน

Fuzz target ใหม่ (stub ลงทะเบียนใน P0): `css_syntax`, `css_selector`, `css_cascade`, `font_tables`, `font_shape`, `linebreak`, `thai_segment`, `layout_tree`, `display_list`, `raster`, `js_lexer`, `js_parser`

| เพดาน | ค่าเริ่มต้น |
|---|---|
| `CssLimits` | stylesheet 16 MiB, rule 200,000, selector ซ้อนใน `:is()` 32 ชั้น, `var()` แทนค่า 64 ชั้นและผลยาว ≤ 1 MiB |
| `FontLimits` | ไฟล์ 32 MiB, composite glyph ลึก 8 ชั้น, lookup ที่ apply ต่อ run 10,000 ครั้ง, glyph ต่อ run 1,000,000 |
| `LayoutLimits` | box 4,000,000, ความลึก box tree 1,024 (ลึกกว่านั้นวางแบบแบน), ความกว้าง/สูง ±2^24 px |
| Display list | item 10,000,000 |
| Raster | canvas ≤ 16384×16384, glyph cache 8 MiB |
| `resincore-script::ParseLimits` | source 64 MiB, nesting 256, token 10,000,000 |

## 14. Work package

### 14.1 P0 (ทำก่อนแตกงาน, ผู้ประสานทำเอง)

crate เปล่าที่ compile ได้ทุกตัวใน §2 + สมาชิก workspace, `fuzz/Cargo.toml` + stub target ทั้งหมดใน §13, dispatch ของ `xtask gen css-ua|linebreak|thaidict` (stub), โครง module ใน `resincore-text/src/lib.rs` (`font`, `shape`, `segment`, `linebreak`) เพื่อให้สอง WP ไม่แก้ไฟล์เดียวกัน

### 14.2 รายการ

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **C** | CSS | `crates/resincore-css/**`, `xtask/src/gen/css_ua.rs`, fuzz `css_*` | — | L |
| **T** | Font + shaping | `crates/resincore-text/src/{font,shape}/**`, fuzz `font_*`, ข้อมูลฟอนต์อ้างอิง, ADR 0017 ส่วนที่ตรวจ | — | L |
| **S** | ตัดคำ + line break | `crates/resincore-text/src/{segment,linebreak}/**`, `xtask/src/gen/{linebreak,thaidict}.rs`, ชุดทอง §11.2, fuzz `linebreak`, `thai_segment` | — | M |
| **G** | Raster | `crates/resincore-gfx/**` (ไม่รวม `present`), fuzz `raster` | — | M |
| **W** | หน้าต่าง + shell | `crates/resincore-gfx/src/present.rs`, `apps/resincore-shell/src/{open,render}.rs` + dispatch, `deny.toml` (รายการของ winit/softbuffer), xtask first-frame | — (ใช้ pipeline จริงเมื่อ C/T/L/P/G merge) | M |
| **L** | Layout | `crates/resincore-layout/**`, fuzz `layout_tree`, reftest ของ layout | interface ของ C, T, S (ใช้ fixture ก่อน) | L |
| **P** | Paint | `crates/resincore-paint/**`, fuzz `display_list` | interface ของ L | S |
| **J** | ResinCoreScript front-end | `crates/resincore-script/**`, fuzz `js_*` | — | L |
| **I** | รวมและปิดเฟส | pipeline ใน shell, `tests/reftest/**`, `tests/data/pixels-10/`, bench scenario ของเฟส 2, `docs/benchmarks/phase-2.md`, ROADMAP | ทุก WP | M |

เริ่มพร้อมกันได้ทันที: C, T, S, G, W, J (และ L, P เทียบ interface ใน §4–§8)

### 14.3 Acceptance ต่อ WP

| WP | ต้องผ่าน |
|---|---|
| C | css-parsing-tests ตาม §4; selector L3 + `:is/:where/:not`; cascade + `!important` + inherit/initial/unset + `var()`; `gen css-ua --check`; ไม่มีการ parse CSS ของ UA ตอนรัน; `style.groups_per_element` วัดได้ |
| T | parser ทุก table + fuzz; reftest ไทย ≥ 60 กรณีผ่าน 100% กับฟอนต์อ้างอิงที่ CI ใช้; fallback shaper ไม่มี mark ซ้อน; font index cache < 5 ms |
| S | LineBreakTest ≥ 99%; GraphemeBreakTest 100%; F1 ≥ 0.93 บนชุดทอง, ตัดกลาง cluster = 0; dictionary ≤ 600 KiB และ heap 0; segment 1 MB วัดได้ |
| G | path/rect/border/glyph ถูกต้องเทียบภาพที่ตรวจแล้ว; ผลเท่ากันทุก OS ใน CI; `encode_png` อ่านกลับได้ด้วย decoder ใดก็ได้ใน test |
| W | `open` เปิดหน้าต่าง, scroll, address bar, back/forward (ตรวจมือ + `#[ignore]` test); `render --png` ทำงานใน CI; CLI เดิมไม่ init winit; first-frame วัดได้; `cargo-deny` ผ่าน; build บน CI ทั้ง 3 OS |
| L | reftest ≥ 300 กรณี ≥ 95%; margin collapsing/float/position ตามตาราง; ไทยไม่ clip mark |
| P | display list ครบ item; `validate`; fuzz |
| J | test262 syntax ≥ 95%; ไม่ stack overflow ที่ nesting ลึก; fuzz |
| I | static-10 + pixels-10 ผ่านภาพที่คนตรวจ; ทุก gate §12; ผลใน `docs/benchmarks/phase-2.md` |

## 15. งานค้างจากเฟส 1

| งาน | ที่อยู่ในเฟส 2 |
|---|---|
| คนอ่านไทยตรวจ golden ของ static-10 | ก่อนปิดเฟส 1 (ไม่ block เฟส 2) |
| ผล R1 ของเฟส 1 | รันพร้อม R1 ของเฟส 2 |
| fuzz 10 นาทีของ target เฟส 1 | WP-I รันพร้อม target เฟส 2 |
| colspan/rowspan ใน `resincore-dump` | เลื่อนไปพร้อม table layout (เฟส 3) |
| exit code ของ `resincore fetch` | WP-W (แตะ shell อยู่แล้ว) |
| `Url::parse` host ASCII ~15 allocation | ตรวจใน WP-I; ถ้าเป็นจริง แก้เป็น PR เล็กแยก |
| `select` scope ของ tree builder ตามชุดทดสอบที่ vendor | ตรวจกับ spec เมื่ออัปเดต html5lib-tests |

## 16. ความเสี่ยง

| ความเสี่ยง | ลดด้วย |
|---|---|
| ขนาด binary (ฟอนต์ไทย + ละติน + dictionary + winit) เกิน 9 MB | วัดตั้งแต่ P0/WP-W; subset ฟอนต์; dictionary ≤ 600 KiB |
| ผล raster ต่างกันระหว่าง OS | fixed-point ตลอด pipeline; reftest รันบน CI 3 OS |
| `winit`/`softbuffer` ต้องการ system library บน Linux runner | WP-W ตรวจใน CI ก่อน; ถ้าต้องใช้ ระบุใน ADR 0016 |
| Layout เริ่มก่อน CSS/text เสร็จ → interface เพี้ยน | interface ตรึงในเอกสารนี้; เปลี่ยนได้เฉพาะแบบเพิ่มและต้องแก้เอกสาร |
| reftest ที่คนต้องตรวจมีจำนวนมาก | เน้น `-ref.html` (ไม่ต้องตรวจภาพ) ให้มากที่สุด; ภาพเฉพาะกรณีไทยและ raster |

## 17. สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน

ไม่มีข้อใด block การเริ่มงาน — ทุกข้อมีค่าเริ่มต้น

1. **ฟอนต์ที่ฝัง** ([ADR 0017](../decisions/0017-fonts.md)) — ค่าเริ่มต้น: Noto Sans Thai + Noto Sans (SIL OFL 1.1 — **ต้องตรวจ** ไฟล์ license และขนาดจริง)
2. **ที่มาของ dictionary ไทย** ([ADR 0018](../decisions/0018-thai-dictionary.md)) — ค่าเริ่มต้น: รายการคำไทยของ ICU ภายใต้ Unicode License (**ต้องตรวจ** header ของไฟล์) · ระหว่างนี้ใช้รายการคำเล็กที่ทีมเขียนเอง
3. **`softbuffer` เป็น dependency ใหม่** ([ADR 0016](../decisions/0016-window-and-present.md)) — ADR 0011 อนุญาต `winit` แต่ไม่ได้ระบุตัว present
4. **ขนาดข้อมูล test262 ใน repo** ([ADR 0019](../decisions/0019-phase-2-test-data.md)) — ค่าเริ่มต้น: vendor เฉพาะ subset ที่ parse-only ใช้, บันทึกขนาดจริงใน SOURCE.md
5. **"ฟอนต์ไทยของ Windows" ใน ROADMAP M2.2** — แจกต่อไม่ได้ จึงเป็น test มือบน Windows ไม่ gate CI
6. **ขนาด test262 ที่ vendor จริง** — 5,487 ไฟล์, ทั้งโฟลเดอร์ 7.55 MiB (ต่ำกว่าเพดาน ~8 MiB ของ §11.1) จากชุดเต็มที่ใช้ได้ 18,206 ไฟล์ ~29 MiB · กติกาเลือกอยู่ใน `SOURCE.md`
7. **test262 39 ไฟล์ที่ path ยาวเกินสำหรับ Windows** (รวม negative 15 ไฟล์) ถูกตัดออกจาก subset — ขัดกับ "เก็บ negative ทั้งหมด" แต่ยังถูกทดสอบในการรันกับ checkout เต็ม (`full_checkout`, `#[ignore]`) · ค่าเริ่มต้น: ตัดออกตามนี้
8. **ความลึก nesting ที่รับได้จริงของ parser** — เพดาน 256 นับมากกว่า 1 ต่อชั้นในบางโครงสร้าง: class ที่มี method ซ้อนได้ ~50 ชั้น, function/arrow/object ~128, วงเล็บ/array/block ~256 · input ลึก 100,000 ชั้นคืน `NestingTooDeep` ไม่ stack overflow · ค่าเริ่มต้น: ใช้ตามนี้
9. **`style.groups_per_element`** — อ่านเป็นค่ารวมทั้งชุด static-10 ตาม ROADMAP M2.1 ("ชุด static-10 … ≤ 10% ของจำนวน element") ได้ 0.033 · ถ้าต้องการต่อหน้า en-article เกิน (0.118)

## 18. สถานะ implementation จริง

| WP | สถานะ | commit (merge) | ผล |
|---|---|---|---|
| P0 | เสร็จ | `fd03bc2` | crate เปล่า 6 ตัว, fuzz stub 12 ตัว, gen stub 3 ตัว |
| C | merge แล้ว | `6c07622` | css-parsing-tests 2,099/2,099 ในไฟล์ที่ใช้กับ API ได้; skip list ว่าง; `style.groups_per_element` static-10 รวมทั้งชุด 0.033 (en-article หน้าเดียว 0.118) |
| T | merge แล้ว | `d7af285` | กรณี shaping ไทย 90 กรณี × ฟอนต์อ้างอิง 2 ตัว ผ่าน 100%; font index โหลด 0.41 ms (release); ฟอนต์ที่ฝัง 452,324 byte |
| S | merge แล้ว | `38a1c30` | LineBreakTest 19,346/19,346; GraphemeBreakTest 853/853; F1 0.948 (ICU อย่างเดียว 0.9445); ตัดกลาง cluster 0; trie 290,684 byte, heap 0 |
| G | merge แล้ว | `ec0ee80` | ภาพ golden 6 ภาพรอคนตรวจ |
| P | merge แล้ว | `ec0ee80` | display list + `validate` + fuzz target (compile เท่านั้น) |
| W | merge แล้ว | `6fa4ff0` | `open`, `render --png`, `--exit-after-first-frame`, exit code ของ `fetch`; link บน Linux/macOS ผ่านใน CI แล้ว (ยังไม่ได้เปิดหน้าต่าง) |
| L | merge แล้ว | `1453679` | geometry 368/370 (99.5%); timing ด้วย shaper fixture 4.7–5.3 ms / relayout 3.0–3.3 ms (ยังไม่ใช่ shaper จริง) |
| J | merge แล้ว | `130b651` | test262 subset 5,404/5,487 (98.49%); checkout เต็ม 18,118/18,206 (99.52%) |
| I | merge แล้ว | `53bd97c` | `resincore-render` pipeline เดียว; reftest 17 คู่ผ่าน; pixels-10 ตรึง hash 163 แถบ (ภาพ PNG ไม่ commit — ขนาด 19.7 MB, สร้างใหม่ได้); binary 4,854,784 byte; first-frame ยังไม่ได้วัด; ภาพทุกภาพรอคนตรวจ; ผลรายละเอียดใน [benchmarks/phase-2.md](../benchmarks/phase-2.md) |

Fuzz target ของเฟส 2 ทุกตัว compile ผ่านแต่ยังไม่เคยรันจริงใต้ libFuzzer (ไม่มี `cargo fuzz` บนเครื่องที่ทำงาน)

### 18.1 สิ่งที่ยังขวางการปิดเฟส 2

- **ภาพที่คนตรวจ:** ยังไม่มีภาพใดถูกตรวจ — `tests/reftest/pending/` (thai-stacked-marks ต้องคนอ่านไทย, borders-and-lists) และภาพ pixels-10 ทั้ง 10 หน้า (หน้าไทย 6 หน้าต้องคนอ่านไทย) · ภาพ pixels-10 ไม่ commit เพราะรวม 19.7 MB; สร้างใหม่ได้ตรงทุก byte ด้วย `RESINCORE_BLESS=1 cargo test --release -p resincore-render --test pixels10` (hash ใน `SHA256SUMS`)
- **องค์ประกอบ pixels-10 ไม่ตรง §1:** §1 กำหนดหน้าไทย static-10 6 หน้า + หน้าไทยใหม่ 4 หน้า แต่ที่ทำคือ static-10 ทั้ง 10 หน้า (ไทย 6 อังกฤษ 4) · ต้องเขียนหน้าไทยเพิ่ม 4 หน้า
- **Reftest:** มีคู่ `-ref.html` 17 คู่ + กรณี geometry ที่คำนวณด้วยมือ 370 กรณี (ฟอนต์ fixture) เทียบกับ "reftest ≥ 300" ของ §7 — นับ geometry เป็น reftest หรือไม่ ต้องให้เจ้าของโปรเจกต์ตัดสิน
- **Gate ที่ยังไม่ได้วัด:** `startup.first_frame_cold_ms`/`_warm_ms` (ต้องเปิดหน้าต่าง) · ค่า wall-clock ทุกตัวรอ R1 · `mem.*` วัดจาก `render` ไม่ใช่ `open`
- **CI รอบแรก (PR #3):** build และ test ผ่านบน Linux/macOS รวม pixels-10 และ reftest ที่ได้ไบต์ตรงกับ Windows · fuzz smoke ผ่านทุก target · test ความลึกของ parser ล้น stack 1 MiB บน Windows debug ของ CI จึงย้ายการตรวจ 1 MiB ไปรันแบบ release (debug ใช้ 4 MiB)
- **ยังไม่เคยเห็นผลจริง:** การเปิดหน้าต่างบน Linux/macOS, fuzz แบบรันยาว
- **`style.groups_per_element`** วัดเฉพาะ `<style>` ในหน้า (stylesheet ที่ link ไม่อยู่ใน repo)
- **ช่องว่างของ engine ที่พบ (ไม่ใช่ gate ของเฟส 2):** เส้น decoration ใช้สีของข้อความแทนสีของกล่องที่ประกาศ, ตัวหนา/เอียงใช้ face ปกติ, `font-family` ยังไม่เลือก face, ตารางวางเป็น block, presentational attribute (`bgcolor`, `<center>`, ความกว้างตาราง) ถูกเมิน
