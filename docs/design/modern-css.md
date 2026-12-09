# Design — work package modern-css: CSS สมัยใหม่สำหรับเว็บ server-rendered

> สถานะ: **implement แล้วบน branch `claude/modern-css-b80948`** (ยังไม่ merge) · ดึงบางส่วนของ [ROADMAP M5.1](../ROADMAP.md) มาทำก่อน
> รูปแบบ, กติกา และวิธีทำงานสืบจาก [phase-3.md](phase-3.md) · dependency ตาม [ADR 0020](../decisions/0020-phase-3-dependencies.md) ไม่เพิ่ม crate ภายนอก

## สารบัญ

1. [เป้าหมายและสิ่งที่ไม่ทำ](#1-เป้าหมายและสิ่งที่ไม่ทำ)
2. [หน้าทดสอบและความต่างที่วัดได้](#2-หน้าทดสอบและความต่างที่วัดได้)
3. [Math function และ `color-mix()`](#3-math-function-และ-color-mix)
4. [CSS Grid](#4-css-grid)
5. [Box decoration](#5-box-decoration)
6. [ข้อความและ logical property](#6-ข้อความและ-logical-property)
7. [Transform แบบคงที่](#7-transform-แบบคงที่)
8. [สิ่งที่ตั้งใจไม่ทำหรือเลื่อน](#8-สิ่งที่ตั้งใจไม่ทำหรือเลื่อน)
9. [กติกาที่ต้องรักษา](#9-กติกาที่ต้องรักษา)
10. [Fuzz target และการทดสอบ](#10-fuzz-target-และการทดสอบ)
11. [สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน](#11-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน)

---

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**เป้าหมาย:** ให้ https://resincore.ai/ และ https://rscraft.resincore.tech/ (Next.js, render ฝั่ง server, CSS ภายนอก) แสดงผลใกล้ browser หลักเมื่อไม่รัน JS ทั้งสองเว็บใช้ CSS ที่ phase-3 (§1) เลื่อนไปเฟส 5 อยู่มาก (grid, gradient, transform) งานนี้จึงดึงเฉพาะส่วนที่สองหน้านี้ใช้จริงจาก M5.1 มาทำก่อน **ตามลำดับผลต่อภาพ**

**ไม่ทำในงานนี้:** compositor, transition/animation ที่เคลื่อนไหวจริง, `filter`/`backdrop-filter`, SVG, `:has()`, ฟอนต์ WOFF2 (ทำในงานต่อมา, §12) และ 3D transform ส่วนนี้ยังเป็นของ M5.1 ตามเดิม

## 2. หน้าทดสอบและความต่างที่วัดได้

snapshot ของสองหน้า (HTML ที่ลบ `<script>` ออกแล้ว + style sheet ภายนอกที่ไม่แก้) อยู่ที่ `crates/resincore-render/tests/data/sites/` มี `SOURCE.md` และ `MANIFEST.sha256` (ตรวจโดย `cargo xtask vendor-check`) ไม่ vendor รูป ฟอนต์ และ SVG · test `tests/sites.rs` โหลดทั้งสองหน้าที่ความกว้าง 1280 px

ความสูงหน้า (px, กว้าง 1280, ไม่มี JS):

| หน้า | browser หลัก | ก่อนงานนี้ | หลังงานนี้ |
|---|---|---|---|
| resincore.ai | 10174 | 10558 | 10394 |
| rscraft.resincore.tech | 8559 | 12830 | 9262 |

ความต่างจาก browser หลัก เรียงตามผลต่อภาพ (วัดตอนเริ่มงาน) และสิ่งที่งานนี้ทำ:

| # | ความต่าง | ผลต่อภาพ | สถานะ |
|---|---|---|---|
| 1 | `display: grid` ไม่รองรับ: การ์ด, แถวสถิติ, footer เรียงเป็นแนวตั้งทั้งหมด | ทั้งหน้าเสียรูป, หน้า rscraft ยาวขึ้น ~50% | ทำแล้ว (§4) |
| 2 | `calc()`/`min()`/`max()`/`clamp()` ใน length ถูกทิ้งทั้ง declaration | ขนาดตัวอักษรหัวเรื่องและ padding ผิด | ทำแล้ว (§3) |
| 3 | `linear-/radial-gradient`, `box-shadow`, `border-radius` | ปุ่ม การ์ด และพื้นหลังเป็นสี่เหลี่ยมแบน | ทำแล้ว (§5) |
| 4 | `color-mix()` ถูกทิ้ง | สีเส้นขอบ/พื้นหลังโปร่งหายไป | ทำแล้ว (§3) |
| 5 | logical property (`margin-inline`, `padding-block`, `inset-inline`, ...) ถูกทิ้ง | ระยะห่างและการจัดกึ่งกลางผิด | ทำแล้ว (§6) |
| 6 | `text-transform`, `letter-spacing` | หัวเรื่องตัวเล็กไม่เป็นตัวใหญ่และไม่เว้นระยะ | ทำแล้ว (§6) |
| 7 | `transform` (`translate(-50%, -50%)` จัดกึ่งกลาง, เลื่อนตำแหน่ง) | ป้าย/ไอคอนบางตัวผิดตำแหน่ง | ทำแล้วเฉพาะส่วน translation (§7) |
| 8 | ฟอนต์เว็บ (Lexend Zetta, Prompt, Hanken Grotesk, ... เป็น WOFF2 ทั้งหมด) | หัวเรื่อง "RESINCORE" แคบกว่าจริงมาก, ตัวอักษรไทยต่างฟอนต์ | ทำแล้วในงานต่อมา (§12) |
| 9 | SVG (โลโก้, สามเหลี่ยมพื้นหลัง, ไอคอน) | โลโก้และลายพื้นหลังหาย | นอกขอบเขต (§8) |
| 10 | `:has()`, `object-fit`, `filter`, `backdrop-filter`, `mask` | รายละเอียดเล็ก (ภาพในกรอบ, ความเบลอ) | ยังไม่ทำ (§8) |
| 11 | animation ที่ `fill-mode: both/forwards` | ไม่เห็นผลใน snapshot: ค่าคงที่ใน style sheet คือสถานะสุดท้ายอยู่แล้ว | ไม่ต้องทำในตอนนี้ (§8) |

## 3. Math function และ `color-mix()`

- `calc()`, `min()`, `max()`, `clamp()` (ซ้อนกันได้) ใน length, length-percentage และ number · ค่าที่ผสม px กับ % เก็บเป็น `Length::Calc(px, pct)` (1/64 px บวก 1/64 %) และ resolve ตอน layout · `min()`/`max()` ที่มีทั้ง % และ px ปนกันใน argument ต่างกันยังไม่ resolve ตอน layout: ใช้ค่าที่คำนวณได้ตอน compute ถ้าทำได้ ไม่เช่นนั้นทิ้ง declaration (§11)
- `color-mix(in <space>, a p%, b q%)` ใน `srgb`, `srgb-linear`, `oklab` · space อื่นตกไปใช้ `oklab` · ผสมแบบ premultiplied ตาม CSS Color 5 · hue interpolation method รับไว้แต่ไม่มีผล (ไม่มี polar space)

## 4. CSS Grid

- property: `grid-template-columns/rows/areas`, `grid-auto-columns/rows/flow`, `grid-row/column-start/end` และ shorthand (`grid-template`, `grid-area`, `grid-row`, `grid-column`), `justify-items`, `justify-self`, `place-*`, `gap`
- เก็บในชีตเป็น token (`Value::Tokens`) แล้ว parse อีกครั้งตอน compute พร้อม length จริง (`resincore-css/src/grid.rs`) · layout รับผ่าน side table `StyleSource::grid_spec` → `State.grids`
- layout (`resincore-layout/src/grid/`): placement ตาม §8 ของ spec (เลขเส้น, ชื่อ area, span, auto-placement แบบ sparse/dense, `auto-fill`/`auto-fit`) · track sizing ตาม §11 แบบย่อ (intrinsic, spanning item กระจายเท่ากัน, maximize, `fr`, `stretch`) · alignment ของ item และ content · item ที่เป็น absolute อยู่ที่มุม content box
- เพดาน: `MAX_LINE = 1000` เส้นต่อแกน, `MAX_CELLS = 1 << 22` ช่อง, ทุก loop มีขอบเขต
- ยังไม่ทำ: shorthand `grid`, ชื่อเส้นที่ตั้งเอง (`[a] 1fr [b]` รับไว้แต่ไม่ใช้; `<integer> <name>` ใช้แค่ตัวเลข), subgrid, `masonry`, baseline alignment ข้าม track, การ fragment ข้ามหน้า

## 5. Box decoration

- `background-image` (และชั้นภาพใน shorthand `background`): `linear-gradient`, `radial-gradient` และแบบ `repeating-` · color stop หนึ่งหรือสองตำแหน่ง (transition hint ถูกข้าม) · `url()` วาดเป็นภาพ (PNG/JPEG/GIF/WebP/SVG) · ทุกชั้น (gradient ด้วย) มี `background-position`, `background-size`, `background-repeat`, `background-origin`, `background-clip` ของตัวเอง (longhand ที่รายการวนซ้ำตามจำนวนชั้น หรือส่วนของ shorthand; `space`/`round` ทำงานเหมือน `repeat`; `clip: text` ตัดเหมือน `border-box`; ภาพ `url()` ตัดมุมไม่โค้ง) ชั้นแรกอยู่บนสุด · gradient ที่ปูซ้ำวางทีละพิกเซลเต็ม เส้นแข็ง 1px จึงคมหนึ่งพิกเซล · gradient แนวแกนที่มีแต่แถบสีทึบ (เส้นตาราง) วาดเป็นการเติมสี่เหลี่ยมหนึ่งชิ้นต่อแถบต่อแถวกระเบื้อง · พื้นหลังของ root หรือ `<body>` คลุมทั้ง canvas (CSS Backgrounds 3 §2.11.2) · `conic-gradient` และ `in <space>` ไม่วาดอะไร
- `box-shadow` ทั้ง outer และ `inset` (blur ด้วย box blur สามรอบ ≈ gaussian), `border-radius` และ longhand สี่มุม (ค่าแนวนอน/แนวตั้งแยกกัน)
- ทางเดินข้อมูล: `ComputedStyle` → `BoxDecor::of` → side table `StyleSource::box_decor` → `FragmentTree.decor` → `BoxStyle.decor` (`Option<Arc<BoxDecor>>`) → display-list item ใหม่ `FillRounded`, `Gradient`, `RoundedBorder`, `Shadow` (tag 13–16, validate แล้ว)
- ลำดับวาดใน box: shadow ภายนอก → พื้นหลัง (โค้งถ้ามี radius) → gradient (ชั้นล่างก่อน, พื้นที่วางคือ padding box) → shadow `inset` → เส้นขอบ
- rasterizer (`resincore-gfx/src/decor.rs`) เป็น integer ล้วน: เส้นโค้งมุมจากตาราง cosine 16 ขั้น, gradient ใช้ LUT 1024 ช่องแบบ premultiplied · เรขาคณิตของ gradient ใน paint ใช้ตาราง sine ร่วม (`resincore_css::transform::sin_cos`) และ `isqrt` ที่แก้ค่าประมาณจาก f64 ให้ตรงเสมอ ภาพจึงเหมือนกันทุก OS · เพดาน `MAX_GRADIENT_STOPS = 256`, `MAX_MASK_PIXELS = 1 << 23`
- `border-style` ที่ไม่ใช่ `solid` บนกล่องโค้งวาดเป็น solid

## 6. ข้อความและ logical property

- `text-transform: uppercase | lowercase | capitalize` (inherit) · แปลงเฉพาะอักขระที่แปลงแล้วได้อักขระเดียวที่ความยาว UTF-8 เท่าเดิม (เช่น `ß` ไม่เปลี่ยน) เพื่อให้ offset ในย่อหน้ายังตรงกับ DOM (selection, find) · `capitalize` ดูอักขระก่อนหน้าว่าเป็นตัวอักษร/ตัวเลขหรือไม่
- `letter-spacing` (inherit, `normal` = 0, เพดาน ±1000 px) บวกหลัง glyph สุดท้ายของแต่ละ cluster
- logical property ของ `margin`, `padding`, `inset`, `border` และขนาด (`inline-size`, `min-block-size`, ...) รวมถึง shorthand `-inline`/`-block` map ไปเป็น property จริงแบบ `horizontal-tb`, `ltr` ตาม scope ของ phase-3 (§6.1)
- แก้ bug ที่พบระหว่างทาง: keyword ขนาด intrinsic ใน `min-height` ชนะ `max-height` ที่เล็กกว่าบนกล่องที่ความสูงเป็น `auto` (CSS Sizing 3 §3.2)

## 7. Transform แบบคงที่

- property: `transform` (รายการ function), `translate`, `rotate`, `scale` · transform ที่ใช้จริงคือ `translate · rotate · scale · transform` (CSS Transforms 2 §6) ประกอบกันใน `resincore-css/src/transform.rs` เป็น affine matrix แบบ integer (ส่วน linear 1/65536, ส่วนเลื่อนเป็น px + % ของกว้าง + % ของสูงของ border box)
- function: `translate*`, `scale*`, `rotate`/`rotateZ`, `skew*`, `matrix`, `matrix3d` (ตัด z ทิ้ง), `translateZ`/`scaleZ`/`perspective`/`rotateX`/`rotateY` = identity · รายการเกิน 64 function ไม่ valid
- ผลใน layout: กล่องที่มี transform ไม่ใช่ identity เป็น stacking context และถูกเลื่อนด้วย **ส่วน translation** รอบ `transform-origin` ปริยาย (กลาง border box ซึ่งมีแค่ translation ที่ย้ายมัน) เหมือน relative offset คือไม่กระทบ flow · `rotate`/`scale`/`skew` **ไม่ถูกวาด** (กล่องวาดตรงตามเดิม) · transform ที่ทำให้กล่องแบน (`scale(0)`, `scaleX(0)`) ทำให้กล่องไม่ถูกวาด (เท่ากับ `opacity: 0`)
- ยังไม่ทำ: `transform-origin`, containing block ของ descendant ที่เป็น `fixed`/`absolute`, การวาดแบบหมุน/ย่อขยายจริง (ต้องใช้ raster ที่รับ matrix — งานของ compositor ใน M5.1)

## 8. สิ่งที่ตั้งใจไม่ทำหรือเลื่อน

| เรื่อง | เหตุผล |
|---|---|
| `@font-face` | ทำแล้วในงานต่อมา (§12) |
| animation/transition แสดงสถานะสุดท้าย | keyframe ของสองหน้านี้เริ่มจากสถานะซ่อน (`opacity: 0`, เลื่อนลง) แล้วจบที่ค่าคงที่ใน style sheet อยู่แล้ว การไม่รัน animation จึงได้สถานะสุดท้ายเหมือนกัน · `@keyframes` ถูกข้ามโดย parser อย่างปลอดภัย |
| `backdrop-filter`, `filter`, `mask`, `clip-path` | property ที่ไม่รู้จักถูกข้ามทั้ง declaration ตามกติกา CSS ไม่ทำให้หน้าเสีย (ผลคือไม่มีเบลอ/มาสก์) |
| `fit-content` | รองรับแล้วจากงานก่อนหน้า (`SizeKeyword::FitContent`) ใน `width`/`height`/min/max · `fit-content()` ใน grid track รองรับใน §4 |
| SVG | เป็น work package ของตัวเอง (§11) |

## 9. กติกาที่ต้องรักษา

- Rust 2024, ไม่มี dependency ภายนอกใหม่, ไม่มี `unsafe`, ไม่ panic กับ input ใดๆ, ทุก loop และ allocation มีเพดาน
- geometry เป็น fixed-point 1/64 px · ทุกขั้นที่มีผลต่อ pixel เป็น integer หรือ f64 แบบที่ผลเหมือนกันทุก platform (ไม่มี `sin`/`cos`/`sqrt` ของ libm ในเส้นทางวาด)
- ค่าที่เป็นรายการยาวแปรผันอยู่ใน side table (`grid_spec`, `box_decor`) `LayoutStyle` ยังเป็น `Copy`
- golden image (`pixels10`) ไม่เปลี่ยนในงานนี้

## 10. Fuzz target และการทดสอบ

| Fuzz target | สิ่งที่ครอบคลุม |
|---|---|
| `css_modern_values` (ใหม่) | input เดียวเป็นค่าของ property grid, gradient, shadow, radius, transform, `color-mix`, math function และข้อความ แล้ว cascade/compute สองรอบ: ไม่ panic, ผลเหมือนกัน, `BoxDecor::of` ไม่ panic |
| `display_list` (ขยาย) | สร้าง `BoxDecor` จาก byte (gradient ทุกแบบ, shadow, radius) ให้ paint และ validate |
| `css_cascade`, `raster` (เดิม) | parse ทั้งชีต และ decode/วาด item ใหม่ 13–16 จาก byte format |

test: unit test ใน `grid/`, `decor.rs` (css/paint/gfx), `transform.rs`, `color.rs` · pipeline test `resincore-render/tests/{grid,modern,sites}.rs` · WPT css-flexbox ผ่านเพิ่ม 15 test (`wpt-flexbox-skip.txt`) และ `flexbox-safe-overflow-position-006` กลายเป็น expected fail เพราะต้องใช้ `-webkit-box-align` (เดิมผ่านเพราะ `translate` ถูกข้าม)

## 11. สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน

1. ~~**WOFF2 / brotli**~~ — **ตัดสินแล้ว:** เขียน brotli decoder เอง ([ADR 0027](../decisions/0027-brotli-in-house.md)) และทำ `@font-face` พร้อม WOFF2/WOFF1 แล้ว ดู §12
2. **SVG:** โลโก้และลายพื้นหลังของทั้งสองหน้าเป็น SVG ควรเปิด work package SVG (อย่างน้อย `<img src=*.svg>` แบบ static path/fill) ก่อนเฟส 5 หรือไม่
3. **`min()`/`max()` ที่ปน % กับ px:** ตอนนี้ resolve ได้เฉพาะเมื่อรู้ค่าตอน compute ถ้าต้องการให้ถูกทุกกรณี ต้องเก็บ expression tree ไว้ถึง layout (ต้นทุนใน `LayoutStyle` ที่เป็น `Copy`) — รับได้หรือไม่
4. **transform ที่หมุน/ย่อขยาย:** วาดจริงต้องให้ rasterizer รับ matrix ของ layer (หรือ compositor ของ M5.1) จะรอ M5.1 หรือทำแบบ software ก่อน

## 12. ฟอนต์เว็บ (`@font-face`, WOFF2) — งานต่อมา

ทำตามคำตัดสินของ §11 ข้อ 1 ([ADR 0027](../decisions/0027-brotli-in-house.md))

- **brotli:** crate `resincore-brotli` (RFC 7932, one-shot, เพดาน output ตรวจก่อนเขียนทุก byte) · `resincore-net` รับ `Content-Encoding: br` ภายใต้เพดานเดียวกับ gzip และส่ง `Accept-Encoding: gzip, deflate, br`
- **container:** `resincore_text::font::woff` แปลง WOFF2 (รวม transform ของ `glyf`/`loca` และ `hmtx`), WOFF1 (zlib ต่อ table) และ TTF/OTF ดิบ เป็น sfnt แล้ว parse ตามเดิม (`Font::from_web_font`) · ไม่รับ collection ใน WOFF2 · ตรวจเทียบ fontTools แล้วได้ byte ตรงกันทุก table
- **`@font-face`** (`resincore-css/src/fontface.rs`): `font-family`, `src` (`url()` + `format()`, `local()` รับไว้แต่ข้าม), `font-weight` แบบช่วง, `font-style`, `unicode-range`, `font-display` · เพดาน 1024 rule ต่อชีต
- **การเลือกและโหลด** (`resincore-render/src/webfonts.rs`): ดูข้อความในเอกสารที่ถูก style แล้ว ต่อ (family list, weight, style) เลือก face ตาม CSS Fonts 4 §5.2 ทีละอักขระ (family แรกที่มี face ครอบคลุมอักขระ → style → weight) ขอเฉพาะ face ที่ต้องใช้ · URL resolve กับ URL ของชีต · ขอผ่าน `Page::pending_resources` (`ResourceKind::Font`) · source ที่ล้มเหลวไปต่อ source ถัดไป · ฟอนต์ที่มาถึงถูกเพิ่มใน `FontSet` ของหน้า (`FontSet::add_web_face`, จับคู่ด้วย descriptor และ `unicode-range`) แล้ว layout ใหม่ทั้งหน้า (shape ใหม่ทั้งหมด)
- **`font-display`:** ทุกค่าทำงานแบบ `swap` — วาดด้วยฟอนต์สำรองทันที เปลี่ยนเมื่อฟอนต์มาถึง ฟอนต์ที่ล้มเหลวคงฟอนต์สำรอง ไม่มีการรอแบบ block
- **CORS:** ฟอนต์เป็น request แบบ CORS `anonymous` — browser ส่ง cookie เฉพาะ same-origin และส่ง `Origin` · response ข้าม origin ต้องมี `Access-Control-Allow-Origin: *` หรือ origin ของหน้า ไม่เช่นนั้นส่งให้ renderer เป็น `Blocked` (`resincore render` ตรวจแบบเดียวกัน)
- **หน่วยความจำ:** เพดาน `MAX_PAGE_FONT_BYTES` = 32 MiB ของ sfnt ที่ decode แล้วต่อหน้า, ไฟล์ละไม่เกิน 16 MiB, ไม่เกิน 64 face ต่อหน้า · ฟอนต์อยู่ใน `FontSet` ของหน้า (copy-on-write จากชุดฝัง) จึงถูกทิ้งพร้อมหน้า
- **test:** `resincore-render/tests/web_fonts.rs` ใช้ `LexendZetta-latin.woff2` (vendored ใน `resincore-text/data/test-fonts`, OFL) — ความกว้างข้อความเปลี่ยนจากฟอนต์สำรอง · fuzz target `brotli`, `woff2` · test vector ของ brotli v1.1.0
- **ขนาด binary:** release `resincore` บน Windows x64 เพิ่มจาก 7,778,304 เป็น 8,024,576 byte (+246,272 byte ≈ 240 KiB: dictionary ของ brotli 120 KiB + decoder + WOFF/`@font-face`) ยังต่ำกว่า gate `binary.size` 12 MiB
- **ผลกับหน้าจริง:** `resincore render https://resincore.ai` วาดหัวเรื่องด้วย Lexend Zetta, ข้อความรองด้วย Lexend และภาษาไทยด้วย Prompt · ความกว้างของ "Tech That Lives With You." เท่ากับ Chromium (308 px)
- **ยังไม่ตรงกับ browser หลัก:** variable font วาดที่ instance ปริยาย (ไม่มี `gvar`/`HVAR`) — Google Fonts ส่งฟอนต์ static ให้ ResinCore จึงไม่กระทบ resincore.ai แต่ฟอนต์ variable ของ rscraft (`next/font`) จะได้น้ำหนักปริยายของไฟล์ · `local()`, `size-adjust`, `ascent-override` ฯลฯ ยังไม่ทำ · `font-display: block`/`optional` ไม่ต่างจาก `swap`
