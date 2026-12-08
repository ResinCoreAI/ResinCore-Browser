# Design — work package css-animations: CSS animation และ transition ที่เคลื่อนไหวจริง

> สถานะ: **implement บน branch `claude/css-animations-89694b`** · ดึงส่วน "transform/transition/animation" ของ [ROADMAP M5.1](../ROADMAP.md) มาทำก่อน **โดยยังไม่มี compositor** (M5.3)
> ต่อจาก [modern-css.md](modern-css.md) §7, §8 (เดิม `@keyframes` ถูกข้ามและหน้าแสดงสถานะสุดท้าย) · การตัดสินใจเรื่องนาฬิกาบันทึกใน [ADR 0027](../decisions/0027-animation-clock.md) · ไม่เพิ่ม dependency

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**เป้าหมาย:** หน้าเว็บที่ใช้ `@keyframes`/`animation`/`transition` เคลื่อนไหวใน `resincore open` โดยไม่ต้องมี JavaScript (resincore.ai ใน Chrome มี animation ที่วิ่งอยู่ 34 ตัว: `rise`, `emblem-in`, `grain`, `spin`, `chStreak`, ...) และไม่มีต้นทุนเลยเมื่อหน้าไม่มีอะไรเคลื่อนไหว

**ไม่ทำในงานนี้:** compositor/layer, การวาดที่หมุนหรือย่อขยายจริง (ยังวาดเฉพาะส่วน translation ของ transform ตาม modern-css §7), `transform-origin`, Web Animations API และ event (`animationend`) เพราะ JS ยังไม่ต่อกับหน้า, `@-webkit-keyframes`, `animation-composition`/`animation-timeline`, `transition-behavior: allow-discrete`

## 2. ส่วนประกอบ

| ชั้น | ที่อยู่ | หน้าที่ |
|---|---|---|
| Parser | `resincore-css/src/stylesheet.rs`, `anim.rs` | `@keyframes <name>` (ใน `@media` ได้) เก็บใน `SheetData::keyframes`: selector `from`/`to`/`<percentage>` หลายค่าต่อบล็อก, declaration ปกติ (ข้าม `!important` และ `animation-*` ยกเว้น `animation-timing-function` ซึ่งเป็น easing ของช่วงที่เริ่มที่ keyframe นั้น) · longhand `animation-*` 8 ตัว, `transition-*` 4 ตัว และ shorthand `animation`/`transition` (แยกเป็นรายการต่อ longhand ตอน parse) |
| Computed | `ComputedStyle::motion` | `Option<Arc<Motion>>`: รายการ animation (ชื่อ, duration, easing, delay, iteration, direction, fill, play-state) และ transition (property, duration, easing, delay) หลังทำ list repetition แล้ว ไม่ inherit |
| Keyframe styles | `cascade.rs` | ตอน cascade ธาตุที่มี `animation-name` ตรงกับ `@keyframes` จะได้ computed style ของแต่ละ keyframe = cascade ปกติ + declaration ของ keyframe แทรก **หลัง normal ก่อน `!important`** (ตรงกับลำดับ origin ของ CSS Cascade 5) คำนวณครั้งเดียวต่อ restyle ไม่ใช่ต่อเฟรม (`var()`, `em`, `currentcolor` จึงถูก) และแชร์ผ่าน style-sharing cache |
| Runtime | `resincore-css/src/anim/` (`Animations`) | สถานะต่อธาตุ: animation ที่วิ่ง (เวลาเริ่ม, pause), transition ที่วิ่ง · `update()` หลังทุก cascade (เริ่ม/หยุด animation ตามการเปลี่ยนชื่อ, เริ่ม transition เมื่อค่าที่คำนวณได้เปลี่ยน) · `sample(t)` ให้ `Styles` ใหม่ที่ทับค่าของธาตุที่เคลื่อนไหว |
| Page | `resincore-render/src/anim.rs` | `Page` เก็บ style ฐาน (ผล cascade) แยกจาก style ที่แสดง · `advance_animations(t)` sample แล้ว relayout แบบ incremental เมื่อมีค่าเปลี่ยน |
| Host/IPC | `host.rs`, `resincore-ipc` | `ToRenderer::BeginFrame { time_ms }` และ `FromRenderer::Animating(bool)` (ADR 0027) |
| Browser/shell | `browser.rs`, `window/mod.rs` | แท็บที่ active และกำลังเคลื่อนไหวได้ `BeginFrame` ทุก tick 16 ms; ไม่มีแท็บเคลื่อนไหว = ไม่มี timer เพิ่ม |

## 3. นาฬิกาอยู่ที่ไหน

นาฬิกาอยู่ที่ **browser process** (loop ของหน้าต่างซึ่งรู้จัก vsync/การมองเห็นอยู่แล้ว) ส่วน **สถานะ animation และการคำนวณอยู่ใน renderer**:

1. renderer บอก `Animating(true)` เมื่อมี animation/transition ที่ยังไม่จบ และ `Animating(false)` เมื่อหมด (ส่งเฉพาะเมื่อค่าเปลี่ยน และส่งเป็น ack หลังทุก `BeginFrame`)
2. browser ส่ง `BeginFrame { time_ms }` (เวลา `Monotonic` ของ browser) ไปยัง renderer ของแท็บที่ active เท่านั้น ไม่เกินหนึ่งข้อความที่ค้างอยู่ (รอ ack ก่อนส่งอันถัดไป ไม่ให้คิวพอกเมื่อ renderer ช้า) แท็บเบื้องหลังหรือหน้าที่ frozen ไม่ได้รับ (เทียบ rAF throttling)
3. shell ตั้ง `ControlFlow::WaitUntil(now + 16 ms)` เฉพาะเมื่อ `Driver::animating()`; ไม่เช่นนั้นใช้ idle tick เดิม — **หน้าไม่มี animation มีต้นทุน 0** (ไม่มี thread/timer ใหม่, ไม่มีข้อความ, `Motion` เป็น `None`)

เหตุผล: renderer อยู่ใน sandbox และวนรอข้อความอย่างเดียว การให้มันมี timer ต้องเพิ่ม thread หรือ wait แบบมี timeout ใน loop ทุก OS · เวลาที่มาจาก browser ทำให้ test กำหนดเวลาได้แน่นอน (`BeginFrame { time_ms: 500 }` ได้ภาพเดิมทุกครั้ง) และเมื่อมี compositor (M5.3) จุดเดียวกันนี้คือที่ที่ vsync จะมา

เวลาเริ่มของ animation: animation ใหม่มีเวลาเริ่ม "pending" และได้เวลาของ `BeginFrame` ถัดไป (เหมือน Chrome) ก่อนเฟรมแรก sample ที่ elapsed = 0 หน้าจึงไม่กระพริบจากสถานะสุดท้ายไปสถานะเริ่ม

`resincore render` (ไม่มี window) ไม่รัน animation เป็นค่าปริยาย (ภาพนิ่งเท่าเดิม, golden image ไม่เปลี่ยน) และมี `--animation-time <ms>` ให้ sample ณ เวลาที่ต้องการ (ทุก animation เริ่มที่ 0) ใช้ตรวจด้วยตาและใน test

## 4. การคำนวณต่อเฟรมและ incremental layout

ต่อหนึ่ง `BeginFrame`:

1. **Sample** (`Animations::sample`): ไม่รัน cascade ใหม่ — เริ่มจาก `Styles` ฐาน (clone ตาราง node→group ซึ่งเป็นแค่ `Vec` ของคู่เลข) แล้วสำหรับแต่ละธาตุที่เคลื่อนไหว: progress จาก timing (delay, iteration, direction, fill) → easing → interpolate ระหว่าง keyframe style สองตัวที่ล้อมอยู่ **ต่อ property** (keyframe ที่ไม่ระบุ property นั้นไม่นับ; 0%/100% ที่ขาดใช้ค่าฐาน) → style ใหม่ต่อท้ายเป็น group ใหม่ แล้วชี้ธาตุและ text node ลูกไปที่มัน
2. ถ้า style ที่ได้เท่ากับเฟรมก่อน (ช่วง delay, `steps()` ที่ยังไม่ขยับ, animation ที่จบแล้ว) **หยุดตรงนี้** ไม่ layout ไม่วาด
3. **Layout**: `Page::rebuild_layout` เดิม (WP-L4) — box tree สร้างใหม่โดย shaping มาจาก cache ทั้งหมด, เปรียบเทียบกับ tree เดิมแล้วตั้ง `DIRTY_STYLE` เฉพาะกล่องที่ style เปลี่ยน, กล่องที่สะอาดคัด geometry จากรอบก่อน · `opacity`/สี ไม่เปลี่ยน geometry ของใคร, transform เปลี่ยนแค่ offset ของกล่องนั้น (เหมือน relative offset) จึงมี frame ที่ต้อง layout จริงน้อย
4. **Paint**: host วาด tile ของ viewport ใหม่ทั้งหมด (`invalidate`) — ยังไม่มี layer ให้ย้ายภาพเดิม

property ที่ interpolate: `opacity`, `transform`/`translate`/`rotate`/`scale` (ทีละ matrix แบบแยกส่วน: translation (px, % กว้าง, % สูง) แบบเส้นตรง, ส่วน linear แยกเป็นมุม + scale + skew แล้วประกอบกลับ จึงไม่ผ่านจุด degenerate ระหว่าง `rotate(0)`→`rotate(180deg)`), สี (`color`, `background-color`, `border-*-color`, `text-decoration-color`; premultiplied sRGB), ความยาว (`top`…`left`, `width`/`height`/min/max, margin, padding, gap, `letter-spacing`, `border-radius`, `font-size`, `line-height` แบบ px; px↔% ผสมเป็น `calc`), `border-*-width`, `z-index`, `flex-grow`/`flex-shrink` · property อื่นเป็น **discrete** (สลับที่ 50% ของช่วง) · `auto`↔ความยาว เป็น discrete

property ที่ inherit (`color`, `letter-spacing`, `font-size`, ...) ของธาตุที่เคลื่อนไหวต้องไหลลงลูก: sample แทนค่าใน descendant ที่ค่าเดิมเท่ากับค่าฐานของธาตุนั้น (คือ inherit มา) — เป็นการประมาณ (ลูกที่ตั้งสีเดียวกันเองจะเปลี่ยนตาม) ที่เลี่ยงการ cascade ทั้งหน้าทุกเฟรม · ค่าที่คำนวณจาก inherited value (`em`) ของลูกไม่ถูกคำนวณใหม่

**transition:** หลังทุก cascade (hover, focus, resize ที่เปลี่ยน `@media`) เทียบ style ที่ **แสดงอยู่** (รวม animation/transition ที่กำลังวิ่ง) กับ style ฐานใหม่ ต่อ property ใน `transition-property` (`all` = ทุก property ที่ interpolate ได้) ถ้าต่างและ duration+delay > 0 เริ่ม transition จากค่าที่แสดงอยู่ไปค่าใหม่ · transition ที่วิ่งอยู่และปลายทางเปลี่ยนถูกแทนที่ด้วยตัวใหม่จากค่าปัจจุบัน (ยังไม่ทำ reversing shortening factor) · ลำดับความสำคัญ: animation ทับ transition (CSS Transitions 1 §3 ใช้ลำดับ origin)

**`prefers-reduced-motion`:** media feature ใหม่ (`no-preference` | `reduce`) ใน `media.rs` · ค่ามาจาก `StyleEngine::set_reduced_motion` (ปริยาย `no-preference`); `resincore render --reduced-motion` และ env `RESINCORE_REDUCED_MOTION=1` ของ renderer ตั้งค่าได้ · การอ่านค่าจาก OS เป็นงานต่อ (§7)

## 5. เพดานและความปลอดภัย

- ไม่มี `unsafe`, ไม่ panic กับ input ใด · ทุก loop มีเพดาน: `@keyframes` ≤ 1,024 ต่อ sheet, keyframe ≤ 256 ต่อชื่อ, รายการ animation/transition ≤ 32 ต่อธาตุ, ธาตุที่เคลื่อนไหว ≤ 4,096 (เกินกว่านั้นถูกละไว้ที่สถานะฐาน), descendant ที่รับสีที่ inherit ≤ 4,096 ต่อธาตุ
- เวลาเป็น integer (µs ใน computed value, ms ใน IPC) · progress และ easing เป็น f64 แต่ผลที่ลง pixel ผ่านการปัดเป็น fixed-point แล้ว (opacity u8, 1/64 px, 1/65536) · มุมใน interpolation ใช้ `atan2` แล้วปัดเป็น 1/64 องศา — ส่วนที่ไม่ถูกวาด (มุม) จึงไม่ทำให้ pixel ต่างข้าม platform
- duration ติดลบไม่ valid, iteration ติดลบไม่ valid, `infinite` ได้ · `cubic-bezier` x นอก [0,1] ไม่ valid · `steps(0)` ไม่ valid

## 6. ส่วนที่เหลือให้ compositor (M5.3)

| เรื่อง | ทำไมรอ compositor |
|---|---|
| วาดหมุน/ย่อขยาย/skew จริง (`spin`, `principleOrbit`, `wheel`, `scale(.96)→1`) | raster ต้องรับ matrix ของ layer — modern-css §11 ข้อ 4 |
| เลื่อน/จาง ด้วยการ composite layer เดิม ไม่ layout/raster ใหม่ | ต้องมี layer tree และ GPU/บัฟเฟอร์ต่อ layer · ตอนนี้ทุกเฟรมวาด viewport ใหม่หมด |
| damage เฉพาะบริเวณที่เปลี่ยน | ทำได้ก่อน compositor (union ของ fragment เดิม/ใหม่ของ subtree) แต่ overflow, shadow และ descendant แบบ absolute ทำให้ต้องระวัง — เลื่อนไว้ |
| animation บน thread แยก (ไม่สะดุดเมื่อ main thread ของ renderer ยุ่ง) | ต้องแยก compositor thread/process ตาม ADR ของ M5.3 |
| `filter`/`backdrop-filter` animation | ยังไม่รองรับ property เลย |

## 7. งานต่อ

- อ่าน "reduce motion" จาก OS (Windows `SPI_GETCLIENTAREAANIMATION`, macOS `accessibilityDisplayShouldReduceMotion`, GNOME `enable-animations`) ใน browser process แล้วส่งให้ renderer
- event `animationstart`/`animationend`/`transitionend` เมื่อ JS ต่อกับหน้า (phase 4)
- `resincore view` (หน้าต่าง phase 2) ไม่รัน animation
