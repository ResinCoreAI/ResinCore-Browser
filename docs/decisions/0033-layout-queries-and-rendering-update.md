# 0033 — Web API ชุด W4: ยืม Page ให้ script ถาม layout, rendering update และ module script

- **Status:** Accepted
- **Date:** 2026-12-09
- **Deciders:** ResinCore core team
- **สืบจาก:** [design/phase-4.md §12.2 ระดับ W6, §19 WP-W4](../design/phase-4.md), [ADR 0028](0028-script-event-loop-clock.md), [ADR 0032](0032-web-apis-in-js-and-script-requests.md)

## Context

WP-W4 ต้องให้ script ถามสิ่งที่มาจาก layout ได้: `getBoundingClientRect`, `offset*`/`client*`/`scroll*`, `getComputedStyle`, `matchMedia`, `IntersectionObserver`, `ResizeObserver` รวมถึง `MutationObserver`, `MessageChannel`/`postMessage` (React scheduler ใช้เป็น macrotask) และ `<script type=module>` (แอปที่ build ด้วย Vite) โดยที่หน้าทดสอบของเจ้าของ (Next.js 15 + React 19) ต้อง hydrate และตอบการคลิกได้

ปัญหาหลักคือ ownership: ขณะ script รัน `Document` อยู่ใน realm (สลับเข้าไปด้วย `swap_document`) แต่ style และ layout อยู่ใน `Page` ของ host ซึ่ง script ถึงไม่ได้ และ layout ที่ host มีก็เก่ากว่า DOM ที่ script เพิ่งแก้

## Decision

1. **ยืม Page ให้ event loop:** `RendererHost::on_page` ย้าย `Page` เข้า `EventLoop` (`lend_page`) พร้อม version ของเอกสารที่ layout นั้นตรงกับ แล้วสลับเอกสารจริงของ Page เป็นเอกสารว่างชั่วคราว hook `element_geometry`/`computed_style`/`scroll_to` ใน `HostHooks` รับ `&mut Document` ของ realm: ถ้า version ต่างจากที่ layout ล่าสุดใช้ ก็สลับเอกสารเข้า Page แล้ว restyle + relayout ก่อนตอบ (forced layout เหมือน browser อื่น) แล้วสลับคืน · หลัง script จบ host รับ Page คืน (`take_page`) และข้ามการ restyle ถ้า layout ตรงกับ version สุดท้ายแล้ว
2. **rendering update เป็นขั้นของ host:** ทุกครั้งที่ host จบการจัดการข้อความ (ก่อนวาด frame, ยกเว้นตอน Frozen) เรียก `update_rendering` ซึ่งใน JS fire `resize`/`scroll`, `change` ของ `MediaQueryList`, แล้ว `ResizeObserver` และ `IntersectionObserver` ตามลำดับของ HTML "update the rendering"
3. **MutationObserver ผ่าน journal:** ใช้ trait `resincore_dom::MutationObserver` ที่มีอยู่แล้วเขียน record ลง journal (≤ 100k รายการ) `WebRealm::checkpoint()` = microtask checkpoint + ส่ง record ให้ observer (≤ 100 รอบ) และแทน `run_jobs` ทุกจุดใน event loop · การกรอง `subtree`/`attributeFilter` ทำตอนส่ง
4. **posted-message task:** `MessageChannel`/`postMessage` เข้าคิว `TaskSource::PostedMessage` ของ host (`queue_task`) ซึ่งรันก่อน timer ในรอบถัดไปและทำให้ `next_wake` เป็น 0
5. **module script:** `WebState` implement `resolve_module` (URL หรือ path `/`, `./`, `../` เทียบกับ module ที่ import; ไม่มี import map) และ `load_module` → `HostHooks::load_module` · host ดึง module ด้วย `ResourceKind::Script` เดิม แล้วส่งให้ realm ด้วย `provide_module` · `<script type=module>` เป็น deferred (หรือ async) ตามสเปก และ inline module ได้ key `<url เอกสาร>#module-N`
6. **API ที่เหลือเป็น JS:** `w4.js` ต่อจาก `w3.js` (ADR 0032) บน native ใน `w4.rs`: `dataset`, `attributes`/`Attr`, `classList` แบบ index ได้, `DOMParser`, `attachShadow` (fragment ที่ไม่ถูกวาด), `requestIdleCallback`, `performance.mark/measure`, `Error.prototype.stack` (ไม่มีตำแหน่งไฟล์)
7. **media query แบบคงที่:** `media_matches` ของ `resincore-css` ตอบ feature ที่ไม่ขึ้นกับขนาด (`prefers-color-scheme: light`, `hover: hover`, `pointer: fine` ฯลฯ) ด้วยค่าคงที่ของ browser desktop

## Consequences

- (+) script เห็น layout ที่ตรงกับ DOM ปัจจุบันเสมอ โดยไม่ต้องแบ่ง `Page` ให้ทั้งสองฝั่งถือพร้อมกัน และไม่มี `unsafe`
- (+) เว็บ Next.js/React จริง (rscraft.resincore.tech) hydrate และตอบการคลิก · แอป Vite + React ที่ render ฝั่ง client ทำงาน
- (−) forced layout ระหว่าง script แพงเท่า layout เต็ม (ยังไม่มี layout แบบ incremental ที่ผูกกับ DOM diff) · เว็บที่อ่าน geometry สลับกับเขียน DOM ในลูปจะช้า
- (−) record ของ MutationObserver ถูกกรองกับต้นไม้ตอนส่ง ไม่ใช่ตอนเกิด: node ที่ถูกถอดออกจาก subtree ก่อนส่งจะไม่มี record ของตัวมัน (ไม่มี transient registered observer) และ `oldValue` ของ `characterData` เป็น `null`
- (−) shadow root ไม่ถูกวาดและไม่มี slot/retarget event · ไม่มี import map, `modulepreload`, top-level await · `DOMContentLoaded` ไม่รอ module graph ที่ยัง import ไม่ครบ

## Alternatives

- **ให้ realm ถือ `Page` ทั้งก้อน:** ไม่ต้องสลับ แต่ host ต้องวิ่งผ่าน realm ทุกครั้งที่วาดหรือรับ input และเอกสารที่ไม่มี script ต้องมี realm ด้วย
- **ตอบ geometry จาก layout ล่าสุดโดยไม่ relayout:** ถูกกว่าแต่ค่าเก่า: React/library วัดขนาดหลังแก้ DOM ทันที (เช่น Lenis, Framer Motion) จะได้ค่าผิด
- **MutationObserver ที่คำนวณผู้รับตอนเกิด mutation:** ตรงสเปกกว่า แต่ต้องเรียก JS หรือเดินต้นไม้ใน callback ของ DOM ทุก mutation ซึ่ง trait ของ DOM ไม่อนุญาตให้เรียกกลับเข้า runtime
