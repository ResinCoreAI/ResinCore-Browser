# Design — work package layout-m5: Grid, ตาราง และ multi-column ของ M5.1

> สถานะ: **implement บน branch `layout-m5-grid-table-multicol`** · ส่วน layout ที่เหลือของ [ROADMAP M5.1](../ROADMAP.md) (transform/animation/web font ทำไปแล้วใน [css-animations.md](css-animations.md), [modern-css.md](modern-css.md))
> การตัดสินใจเรื่องวิธีทำ multi-column บันทึกใน [ADR 0031](../decisions/0031-multicol-by-cutting.md) · ไม่เพิ่ม dependency

## 1. ขอบเขต

ก่อนงานนี้ `main` มีอยู่แล้ว:

| ส่วน | อยู่ที่ | สถานะก่อนงานนี้ |
|---|---|---|
| CSS Grid: `grid-template-*`, `fr`, `repeat()` (`auto-fill`/`auto-fit`), `minmax()`, `fit-content()`, auto-placement (sparse/dense), `grid-area`, `gap`, alignment | `resincore-css/src/grid.rs`, `resincore-layout/src/grid/` ([modern-css.md §4](modern-css.md)) | ใช้งาน · **ขาด** ชื่อเส้น (`[a] 1fr [b]` ถูกรับแล้วทิ้ง), shorthand `grid`, `grid-template` แบบมี areas |
| ตาราง: fixed/auto, `colspan`/`rowspan`, `border-collapse`, caption, `empty-cells`, `visibility: collapse` | `resincore-layout/src/table/` (phase-3 design §6.1, WP-L3) | ใช้งาน · **ขาด** `border-style: hidden` ในการแก้ conflict ของ border ที่ collapse |
| Multi-column | — | **ไม่มี** |

งานนี้เติมสามส่วนที่ขาด (§2–§4) ไม่แตะ crate `resincore-js*`

**ไม่ทำ:** subgrid, masonry, baseline alignment ข้าม track, `column-span`, `column-rule-*`, `break-before`/`break-after`/`break-inside`, `orphans`/`widows`, การพิมพ์ (fragmentation ข้ามหน้า)

## 2. Grid: ชื่อเส้นและ shorthand

### 2.1 ค่าที่ parse

- track list เก็บชื่อเส้นเป็น `TrackEntry::Names` (ระหว่าง track) และ `TrackEntry::NamedRepeat(count, sizes, names)` เมื่อมีชื่อใน `repeat()` (`names` มี `sizes.len() + 1` ช่อง: ชื่อท้ายของรอบหนึ่งกับชื่อต้นของรอบถัดไปเป็นเส้นเดียวกัน) · `repeat()` ที่ไม่มีชื่อยังเป็น `TrackEntry::Repeat` เหมือนเดิม
- ชื่อเส้นเป็น `<custom-ident>`: ไม่รับ `span`, `auto` และ CSS-wide keyword · ชื่อรวมในหนึ่ง track list ไม่เกิน 1000 (`MAX_TRACKS`) · track list ที่มีแต่ชื่อไม่มี track ไม่ valid
- placement (`grid-row-start` ฯลฯ): `<custom-ident>` → `GridLine::Area` (เดิม), `<integer> && <custom-ident>` → `GridLine::Named(name, n)`, `span && [<integer> || <custom-ident>]` ที่มีชื่อ → `GridLine::SpanNamed(name, n)` (เดิม `span name` ถูกประมาณเป็น `span 1` และ `2 name` เป็นเลข 2)
- `grid-template` แบบ areas: `[ <line-names>? <string> <track-size>? <line-names>? ]+ [ / <explicit-track-list> ]?` — parser ประกอบ token ของ `grid-template-rows` (ชื่อ + ขนาด, `auto` เมื่อไม่ระบุ) และ `grid-template-areas` (string) ใหม่เป็นสองรายการ แล้วตรวจด้วย parser ของ longhand
- `grid`: ค่าแบบ `grid-template` หรือ `<rows> / [auto-flow && dense?] <auto-columns>?` หรือ `[auto-flow && dense?] <auto-rows>? / <columns>` · ตั้ง longhand ทั้งหก (`grid-template-*`, `grid-auto-*`, `grid-auto-flow`) ทุกครั้ง ค่าที่ไม่ระบุเป็น initial

### 2.2 การหาเส้นจากชื่อ (layout)

`grid::expand` คืนชื่อของทุกเส้นของ explicit grid (หลังขยาย `repeat()` และ `auto-fill`, ชื่อที่ถูกคัดลอกรวมไม่เกิน 65,536) แล้ว `resolve_axis` ใช้ตาม CSS Grid 1 §8.3:

- `<custom-ident>` เดี่ยว: เส้นแรกที่ชื่อ `name-start` (ฝั่ง start) / `name-end` (ฝั่ง end) ถ้ามี ไม่อย่างนั้นเหมือน `1 name` · เส้นชื่อ `area-start`/`area-end` โดยนัยของ `grid-template-areas` นับเป็นชื่อด้วย
- `n name`: เส้นที่ n ที่ชื่อนั้น (ลบ = นับจากท้าย) · ถ้ามีไม่พอ ถือว่าทุกเส้น implicit มีชื่อนั้น (เส้นที่ `explicit + k` หรือ `-k`)
- `span n name` จากเส้นที่แน่นอนอีกฝั่ง: เส้นที่ n ที่ชื่อนั้นในทิศทางนั้น ถ้าไม่พอ นับเส้น implicit ต่อ · ในแกนที่ auto-place ถือเป็น `span 1`

ข้อจำกัด: เส้นชื่อ `foo-start`/`foo-end` ที่ตั้งเองทำให้ `grid-area: foo` ใช้ได้ (ผ่านกฎ `-start`/`-end`) แต่ไม่ได้สร้าง named area โดยนัยที่นับในขนาดของ `grid-template-areas`

## 3. Multi-column (CSS Multi-column Layout 1)

### 3.1 Property

| Property | ค่า | เก็บใน |
|---|---|---|
| `column-count` | `auto` \| `<integer [1,∞]>` (clamp ที่ 1000, `MAX_COLUMN_COUNT`) | `ComputedStyle::column_count: Option<u32>` → `LayoutStyle::column_count` (0 = auto) |
| `column-width` | `auto` \| `<length [0,∞]>` | `Length::Auto`/`Px` → `Option<i32>` |
| `column-fill` | `balance` \| `balance-all` (= `balance`) \| `auto` | `ColumnFill` |
| `columns` | `<'column-width'> \|\| <'column-count'>` (`0` ไม่มีหน่วยเป็น width) | shorthand |
| `column-gap` | มีอยู่แล้ว (`normal` = `1em` ใน multi-column container) | |

block container (`display` flow/flow-root, box ประเภท block หรือ inline-block) ที่ `column-count` หรือ `column-width` ไม่ใช่ `auto` เป็น multi-column container และสร้าง BFC ใหม่ (`overflow::makes_bfc`)

### 3.2 Layout ([ADR 0031](../decisions/0031-multicol-by-cutting.md))

1. **จำนวนและความกว้าง** (`multicol::columns`, §3.4 ของ spec): `U` = content width, `G` = gap · มีแต่ count: `N = count`, `W = (U − (N−1)G) / N` · มี width: `N = max(1, ⌊(U+G)/(w+G)⌋)` (ไม่เกิน count ถ้ามี), `W = (U+G)/N − G` · `N = 1` ไม่ทำอะไร (เป็น block ธรรมดา)
2. **วางเป็นคอลัมน์เดียว:** `multicol::start` เปลี่ยน content width ของ frame เป็น `W` · ขณะ container เปิดอยู่ `inline::emit_line` บันทึก line box ทุกบรรทัด (`Engine::lines`) และ `incremental::on_start` ไม่เก็บ subtree ข้างใน (fragment จะถูกย้าย)
3. **ตัด** (`multicol::finish`, เรียกจาก `flow::finish_size` ก่อนคิดความสูง):
   - เดินต้นไม้ fragment ของ container (stack ชัดเจน ไม่ recursion) แบ่งเป็น *unit*: line box หนึ่งบรรทัดพร้อมทุกอย่างบนบรรทัด, float/absolute หนึ่งตัว, หรือ box ที่ไม่ถูกตัด · block ธรรมดา (in-flow, `position: static`, ไม่ clip, opacity 1, ไม่ transform, ไม่ sticky, ไม่ใช่ multi-column) ไม่เป็น unit: ดูลูกของมันแทน และตัวมันเป็น *slice*
   - จุดตัดที่อนุญาต = ขอบบนของ unit ใน flow ที่ไม่มี unit ใน flow ก่อนหน้าคร่อมอยู่ (class A/C ของ CSS Fragmentation 3)
   - `fill(C)`: greedy — ตัดที่จุดสุดท้ายที่ ≤ บนคอลัมน์ + `C` ถ้าไม่มีเลยตัดที่จุดแรกหลังบนคอลัมน์ (เนื้อหาล้น)
   - `column-fill: balance` (ค่าเริ่มต้น): binary search หา `C` ที่เล็กที่สุดที่ `fill(C)` ได้ ≤ `N` คอลัมน์ ถ้ามี `height` ที่แน่นอนและเล็กกว่า ใช้ `height` · `column-fill: auto` กับ `height` ที่แน่นอน: `C = height` · คอลัมน์ที่เกิน `N` เป็น overflow column ต่อไปทางขวา (ไม่เกิน 1000)
   - ย้าย: unit ในคอลัมน์ `j` เลื่อนขวา `j·(W+G)` และขึ้นเท่ากับความสูงของคอลัมน์ก่อนหน้ารวมกัน · slice ได้สำเนาหนึ่งชิ้นต่อคอลัมน์ที่คร่อม (ชิ้นแรกใช้ fragment เดิม) ความสูงเท่าส่วนที่อยู่ในคอลัมน์ border บนเฉพาะชิ้นที่ box เริ่ม border ล่างเฉพาะชิ้นที่ box จบ (paint ใช้ border ของ fragment อยู่แล้ว) · สำเนารวมเกิน 2²⁰ ชิ้น: ไม่ตัด (คงเป็นคอลัมน์เดียว)
   - content height ของ container = ความสูงคอลัมน์ที่ใช้จริง
4. **Intrinsic size** (`multicol::intrinsic`, เรียกจาก `measure::compute_content`): มี count `N` → `N·c + (N−1)G` ทั้ง min และ max (ถ้ามี `column-width` ด้วย min-content เหลือ `min(column-width, min)`) · มีแต่ width → min-content `min(width, min)`, max-content `max(width, max)`

### 3.3 ข้อจำกัดที่รู้

- box ที่ไม่ถูกตัด (ตาราง, รูป, flex/grid container, box ที่ clip) สูงกว่าคอลัมน์จะล้นคอลัมน์ · float และ absolute ไปกับคอลัมน์ของขอบบนของมัน และ float ไม่เห็นขอบคอลัมน์
- margin ที่จุดตัดไม่ถูก truncate · padding/border ของ block ที่ถูก slice ไม่ถูกเติมซ้ำที่ขอบตัด (เหมือน `box-decoration-break: slice`)
- ไม่มี `column-rule-*`, `column-span`, `break-*` (property ไม่ถูก parse จึง `@supports` เป็นเท็จ)

## 4. ตาราง: `border-style: hidden`

layout มี `BorderStyle::Hidden` แยกจาก `None` แล้ว (เดิม adapter รวมเป็น `None`): ความกว้างที่ใช้เป็น 0 เหมือน `none` ใน separated model แต่ใน collapsing model (`table/collapse.rs`) ถ้า box ใดที่มาบรรจบที่ขอบหนึ่งมี border `hidden` ขอบนั้นไม่มี border เลย ชนะทุกอย่าง (CSS 2.1 §17.6.2.1 กฎข้อ 1) รวมขอบนอกของตารางเมื่อตารางเป็น `hidden`

ข้อจำกัดเดิมของตารางที่ยังอยู่ (ดู doc ของ `table/mod.rs`): percentage height ในเซลล์ที่ความสูงมาจากแถว, cell ที่ span เข้า track ที่ `visibility: collapse` ไม่ถูกวางใหม่, พื้นหลังเซลล์ที่ขอบตารางใน collapsing model ไม่ถูกหดตาม border ที่กว้างที่สุด

## 5. Limits และ fuzz

| ค่า | เพดาน |
|---|---|
| `column-count` | 1000 (CSS และ layout) |
| จำนวนคอลัมน์รวม overflow column | 1000 |
| สำเนา slice ต่อ container | 2²⁰ (เกิน = ไม่ตัด) |
| binary search ของ balance | 40 รอบ |
| ชื่อเส้นใน track list (CSS) | 1000 |
| ชื่อเส้นหลังขยาย `repeat()` (layout) | 65,536 ต่อแกน |

ทุก loop ใน `multicol` มี guard และไม่มี recursion · `tests/robustness.rs` มี multi-column ซ้อนลึก 10,000 ชั้น, `column-count: 1000` กับ 4,000 บรรทัด, `column-width: 0` และ `column-fill: auto` กับ `height: 1px`

fuzz: `css_modern_values` เพิ่ม `columns`, `column-count`, `column-width`, `column-fill`, `grid`, `grid-template`, `grid-column` ใน property ที่ได้ค่าจาก input · `layout_tree` ครอบ multi-column ผ่าน fixture style (`column-*`, `columns` ถูกเพิ่มใน `fixtures.rs`)

## 6. Test

- `resincore-css/tests/modern.rs`: `multicol_properties`, `grid_named_lines_and_shorthands` · unit test ใน `grid.rs` (ชื่อเส้น, `parse_line`)
- `resincore-layout`: unit test ใน `multicol.rs` (§3.4, `fill`, intrinsic) และ `grid/tests.rs` (ชื่อเส้น, nth, span ชื่อ) · geometry case `tests/geometry/multicol.rs` (9 case) · `tests/table.rs::hidden_border_suppresses_its_edge`
- `resincore-render/tests/grid.rs`: breakout layout ด้วยชื่อเส้น, `grid` shorthand แบบ areas และ auto-flow, multi-column ผ่าน pipeline จริง
