# 0032 — Web API ชุด W3 เขียนเป็น JS ใน realm และคำขอของ script ผ่าน browser

- **Status:** Accepted
- **Date:** 2026-12-09
- **Deciders:** ResinCore core team
- **สืบจาก:** [design/phase-4.md §19.3 WP-W3](../design/phase-4.md), [ADR 0021](0021-browser-renderer-contract.md), [ADR 0028](0028-script-event-loop-clock.md)

## Context

WP-W3 ต้องให้ script มี `fetch`, `XMLHttpRequest`, `URL`/`URLSearchParams`, `TextEncoder`/`TextDecoder`, `AbortController`, `Headers`/`Request`/`Response`, stream, `FormData`/`Blob`, `crypto.getRandomValues`/`randomUUID`, `structuredClone`, `localStorage`/`sessionStorage`, `history`/`location` และ `document.cookie` ซึ่งเป็นสิ่งที่ React, Next.js และ bundle ทั่วไปเรียกตั้งแต่บรรทัดแรก

API เหล่านี้ส่วนใหญ่เป็นตรรกะล้วน (parse, encode, promise, queue) มีส่วนน้อยที่ต้องแตะ host (เครือข่าย, cookie jar, storage, history ของแท็บ) ถ้าเขียนทุกตัวเป็น binding Rust ผ่าน WebIDL generator จะได้โค้ดหลายหมื่นบรรทัดที่ต้องจัดการ promise, iterator และ object ของ JS ด้วยมือ

renderer ไม่ได้รับความไว้ใจ (ADR 0021): เครือข่าย, cookie และ storage อยู่ฝั่ง browser/network process เสมอ

## Decision

1. **ไลบรารี JS ใน realm:** `crates/resincore-webapi/src/w3.js` (ฝังด้วย `include_str!`) ถูก evaluate ครั้งเดียวต่อ realm ใน `WebRealm::new` ได้ function ที่รับ object `N` ของ native function (`w3.rs`) แล้วติดตั้ง global ทั้งหมด state ภายในส่วนใหญ่เก็บใน closure และ `WeakMap` (บาง class เช่น `XMLHttpRequest` เก็บใน property ที่ไม่ enumerable)
2. **native เฉพาะที่ต้องการ:** URL parsing (`resincore-url`), codec (`resincore-encoding`), body ขนาดใหญ่ (เก็บฝั่ง Rust เป็น `bodyId` แล้ว decode ใน Rust), random, และ hook ไปหา host (`HostHooks::fetch`/`abort_fetch`/`cookie`/`set_cookie`/`storage`/`storage_changed`/`navigate`/`url_changed`/`history_go`) ทุกตัวมีเพดาน (body 64 MiB, random 65536 byte, storage 5 MiB UTF-16 ต่อ origin)
3. **สัญญา renderer ↔ browser:** `FromRenderer::Fetch` ตอบด้วย `ToRenderer::FetchHead` แล้ว `ResourceData`/`ResourceFailed` เดิมด้วย `ReqId` เดียวกัน · `AbortFetch`, `SetCookie`, `StorageChanged`, `UrlChanged`, `HistoryGo` · browser ส่ง `HistoryLength`, `Storage` (snapshot) และ `Cookies` (ค่า `document.cookie`) หลัง `Navigate` ก่อน script แรกจะรัน
4. **cookie อยู่ที่ network:** network ส่ง `FromNet::DocumentCookies` (cookie ที่ script อ่านได้ ไม่รวม `HttpOnly`, หลัง `Set-Cookie` ของ response นั้นเอง) ก่อน `Response` ของเอกสาร · `document.cookie = …` ไปเป็น `ToNet::SetDocumentCookie` ซึ่งเก็บแบบ "non-HTTP API" ของ RFC 6265bis (ห้าม `HttpOnly` และห้ามแทน cookie `HttpOnly`) · renderer เก็บมุมมองในเครื่องเพื่อให้อ่านค่าที่เพิ่งเขียนได้ทันที
5. **CORS แบบไม่มี preflight:** browser ตรวจทุก `fetch` เอง: ตัด forbidden request header, `mode: "same-origin"` ข้าม origin ถูกปฏิเสธ, คำขอข้าม origin ที่ต้อง preflight (method/header ที่ไม่ safelisted) **ถูกปฏิเสธ** จนกว่าจะมี preflight, ใส่ `Origin`, ตรวจ `Access-Control-Allow-Origin`/`-Credentials`, กรอง response header ตาม safelist + `Access-Control-Expose-Headers`, `no-cors` ข้าม origin ได้ response opaque (status 0, ไม่มี header, body ไม่ออกจาก browser)
6. **storage อยู่ที่ browser** (ในหน่วยความจำ, ต่อ origin; `sessionStorage` ต่อแท็บ)
7. **`submit` event:** การส่งฟอร์มของผู้ใช้บนหน้าที่มี script ออกมาเป็น `PageOutput::Submit` host fire `submit` ที่ cancel ได้ก่อน แล้วจึงสร้าง navigation · `requestSubmit()` fire ใน realm · `form.submit()` ไม่ fire ตามสเปก
8. **random:** SipHash ที่ key จาก `RandomState` ของ std ในโหมด counter — ไม่ใช่ CSPRNG ที่ผ่านการรับรอง ใช้ได้กับ `getRandomValues`/`randomUUID` ของหน้าเว็บ ไม่ใช้กับงานลับของ browser เอง

## Consequences

- (+) API กว้างด้วยโค้ดน้อย: `w3.js` ~1.5k บรรทัดแทน binding Rust หลายหมื่นบรรทัด และพฤติกรรม promise/iterator เป็นของ JS เองจึงตรงสเปก
- (+) ไม่มีความลับใหม่ใน renderer: cookie `HttpOnly` ไม่เคยถึง renderer, response ข้าม origin ที่ไม่อนุญาตไม่ถึง renderer
- (−) ไลบรารีถูก parse และรันทุก realm (ต้นทุนเริ่มหน้าที่มี script) · ปรับได้ภายหลังด้วย snapshot/lazy install
- (−) object ที่เขียนด้วย JS ถูกหน้าเว็บ monkey-patch prototype ได้เหมือน polyfill (`toString` ของ function ไม่ขึ้น `[native code]`)
- (−) ไม่มี preflight: แอปที่ POST JSON ข้าม origin ใช้ไม่ได้ (เรียกใน origin เดียวกันได้ทั้งหมด) · ไม่มี `popstate` (back/forward ของ browser โหลดเต็มหน้า) · `redirect: "manual"/"error"` ไม่ถูกบังคับ · `localStorage` หายเมื่อปิด browser · ค่า storage เกิน 256 KiB อยู่แค่ในเอกสารนั้น · cookie ที่ `fetch` ได้รับไม่เข้ามุมมอง `document.cookie` จนโหลดเอกสารใหม่ · ไม่มี Blob URL, sync XHR, `crypto.subtle`
- (−) typed array มาพร้อม WP-B3: จนกว่าจะ merge `TextEncoder.encode`, `arrayBuffer()` ฯลฯ คืน array ธรรมดา

## Alternatives

- **binding Rust ทั้งหมดผ่าน WebIDL generator:** ตรวจ type ได้ดีกว่าแต่ต้อง implement promise, async iterator, stream queue และ structured clone ด้วยมือใน Rust · ช้ากว่ามากและเสี่ยงผิดสเปกกว่า
- **ให้ renderer ถือ cookie jar เอง:** ง่ายกว่าแต่ทำให้ cookie `HttpOnly` และของ site อื่นเข้าถึงได้จาก renderer ที่ถูกเจาะ ขัด ADR 0021
- **ยอมให้คำขอข้าม origin ที่ต้อง preflight ผ่านไปเลย:** ทำให้หน้าเว็บส่งคำขอที่มีผลข้างเคียงไป server อื่นได้โดยที่ server ไม่ได้ยินยอม (CSRF ที่ CORS ป้องกัน) — ปฏิเสธไว้ก่อนปลอดภัยกว่า
