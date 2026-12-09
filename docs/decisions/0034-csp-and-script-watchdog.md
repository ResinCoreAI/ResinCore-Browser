# 0034 — SEC: Content Security Policy แบ่งตรวจสองฝั่ง และหยุด script ที่ค้างผ่าน shared memory

- **Status:** Accepted
- **Date:** 2026-12-09
- **Deciders:** ResinCore core team
- **สืบจาก:** [design/phase-4.md §10.4, §14, §19 WP-SEC](../design/phase-4.md), [ADR 0032](0032-web-apis-in-js-and-script-requests.md), [ADR 0033](0033-layout-queries-and-rendering-update.md)

## Context

WP-SEC (M4.4) ปิดช่องโหว่ที่ script เปิดขึ้น: module script ต้องผ่าน CORS และ MIME, นาฬิกาของ script ต้องหยาบพอกัน timing attack, หน้าเว็บที่ส่ง `Content-Security-Policy` ต้องได้ผลตามนั้น และผู้ใช้ต้องหยุด script ที่วนไม่จบได้โดยที่ shell ยังตอบสนอง ORB ของ script และ cookie `SameSite` มีอยู่แล้วใน `resincore-net`

CSP มีทั้งส่วนที่ต้องรู้ URL ปลายทาง (subresource, `fetch()`) ซึ่ง browser เห็นเพราะทุก request ผ่านมัน และส่วนที่เกิดใน renderer ล้วน (inline script, `eval`) ซึ่ง browser ไม่เห็น ส่วน script ที่ค้างจะไม่อ่าน pipe อีกเลย ข้อความใด ๆ จาก browser จึงไปไม่ถึง

## Decision

1. **module script:** request ของ module เป็น `ResourceKind::ModuleScript` (wire 4, additive) · browser ส่งแบบ CORS เหมือน font (cross-origin ต้องมี `Access-Control-Allow-Origin`) · renderer ไม่รัน module ที่ MIME ไม่ใช่ JavaScript (`is_javascript_mime`)
2. **นาฬิกาหยาบ:** `performance.now()` และ `Date.now()` ของ realm ปัดลงเป็นช่วง 100 µs (`TIMER_RESOLUTION_US`) และไม่ย้อนหลัง
3. **CSP2 ใน `resincore_url::csp`:** parse header ทุกตัว (≤ 16 policy, 64 directive, 256 source, 64 KiB) เป็น `PolicySet`; ทุก policy ต้องอนุญาต · directive: `default-src`, `script-src`, `style-src`, `img-src`, `font-src`, `connect-src`, `media-src`, `object-src`, `frame-src`/`child-src`, `form-action`, `base-uri` ตาม fallback ของ CSP2 · source: `'self'`, `'none'`, scheme, host (wildcard, port, path), `'unsafe-inline'`, `'unsafe-eval'`, `'nonce-…'`, `'sha256-…'`
4. **แบ่งตรวจ:** browser เก็บ `PolicySet` ต่อ channel ตอน commit เอกสาร และไม่ส่ง request ของ subresource (ตาม kind) หรือ `fetch()` (`connect-src`) ที่ไม่ผ่าน (renderer เห็นเป็น network error) · browser ส่งข้อความ header ให้ renderer ด้วย `ToRenderer::ContentSecurityPolicy` (ใหม่, additive) หลัง `Navigate` · renderer ตรวจ inline script (parser-inserted และที่ script สร้าง) ด้วย nonce/hash/`'unsafe-inline'` และ engine ถาม `HostState::can_compile_strings` ก่อน `eval`/`Function` (ไม่อนุญาต → `EvalError`)
5. **watchdog ไม่ใช้ข้อความ:** `resincore_render::watch::ScriptWatch` มี busy count (คี่ = กำลังจัดการข้อความ) และ stop flag · renderer นับรอบ `RendererHost::handle` · browser ดู count ด้วยนาฬิกาของตัวเองทุก tick (ขอ tick ทุก 250 ms ผ่าน `next_wake` ขณะ count เป็นคี่) และแสดงแถบ "This page is not responding" เมื่อ count เดิมค้างครบ 5 s · ปุ่ม "Stop script" ตั้ง flag ซึ่ง realm ทุกตัวเช็กที่ safepoint (`Runtime::set_kill_switch`, runtime ไม่ล้าง flag นี้เอง ต่างจาก interrupt เดิม) · เมื่อข้อความนั้นจบ renderer ทิ้ง realm และปิด script ของหน้าจนกว่าจะโหลดใหม่ · ยังค้างอยู่ 2 s หลังกดหยุด → browser จบ renderer แบบ crash
6. **ทางของ flag:** in process ทั้งสองฝั่งถือ `Arc<ScriptWatch>` เดียวกันใน `SharedMemory` · renderer process มี control word 2 ตัวหลัง tile ใน section เดิม (`CONTROL_BYTES` = 4 KiB, busy ที่ `POOL_BYTES`, stop ที่ +64) และ thread `script-watch` (เริ่มก่อน sandbox) คัดลอกค่าไปมาทุก 20 ms · หนึ่ง process มี watch เดียวสำหรับทุก channel ของ site นั้น

## Consequences

- หน้า CSP ที่ใช้ nonce (Next.js แบบ strict-dynamic ไม่ได้ เพราะยังไม่รองรับ `'strict-dynamic'`) ทำงานถูก และหน้าที่ไม่มี CSP ไม่เปลี่ยน
- script ที่ค้างใน native นาน (เช่น RegExp ที่ไม่มี step budget) ไม่เห็น flag แต่ browser จบ renderer ได้ภายใน 2 s
- in process (`--single-process` และ harness) จบ renderer ได้แค่ทางตรรกะ: thread ที่ค้างจริงยังอยู่จนกว่า script จะผ่าน safepoint
- หนึ่ง renderer process ที่ค้างทำให้ทุกแท็บของ site นั้นค้างด้วย (เป็นอยู่แล้วตาม §16.5) แต่แถบแสดงเฉพาะแท็บที่ active

## ยังไม่ทำ

`'strict-dynamic'`, `'unsafe-hashes'`, hash แบบ sha384/sha512, `report-uri`/`report-to` และ `securitypolicyviolation`, `frame-ancestors`, `upgrade-insecure-requests`, `<meta http-equiv>`, การตรวจ `style-src` กับ `<style>` inline และ attribute `style`, การตรวจ URL หลัง redirect (`redirected` ส่ง `false` เสมอ), inline event handler attribute (ยังไม่มีใน engine) · ชุด test WPT ของ CSP ยังไม่ได้วัด
