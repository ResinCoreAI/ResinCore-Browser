# ResinCore Browser — Features

> รายการฟีเจอร์เรียงตามความสำคัญ ภายใต้ non-negotiables (engine เอง, เปิดเร็ว, แรมน้อย, ปลอดภัย, ไทยดีเยี่ยม)
> **P0** = ขาดไม่ได้ ถ้าไม่มีเฟสไม่ปิด · **P1** = ควรมีในเฟสนั้น เลื่อนได้ 1 เฟส · **P2** = ทำเมื่อมีกำลัง
> คอลัมน์ "เฟส" อ้างตาม [ROADMAP](ROADMAP.md)

## หลักการเลือกฟีเจอร์

1. **ทุกฟีเจอร์ต้องมีต้นทุนเป็นศูนย์เมื่อไม่ได้ใช้** — ไม่แตะเส้นทางเฟรมแรก, ไม่จอง heap ล่วงหน้า (devtools, extension, JS realm, GPU ล้วน lazy)
2. **ไทยมาก่อน** — ฟีเจอร์ที่เกี่ยวกับข้อความถูกออกแบบและทดสอบกับภาษาไทยก่อนภาษาอื่น
3. **ค่าเริ่มต้นเป็นส่วนตัว** — ไม่มีการเชื่อมต่อออกที่ผู้ใช้ไม่ได้สั่ง ยกเว้นตรวจอัปเดต (ปิดได้)
4. **ตัดสิ่งที่ browser อื่นมีแต่ทำให้อ้วน** — ไม่มี feed, ไม่มีบริการ cloud ฝังมา, ไม่มี wallet

## 1. Shell / UI

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| หน้าต่าง + address bar + back/forward/reload | 2 | P0 | UI วาดด้วย engine ของเราเอง (ไม่ใช่ HTML) เพื่อเฟรมแรกที่เร็ว |
| UI ภาษาไทย/อังกฤษ, ฟอนต์ UI ฝังใน binary | 2 | P0 | หน้าตาเหมือนกันทุกเครื่อง |
| Tab strip: เปิด/ปิด/ย้าย/pin/เปิดแท็บที่ปิดคืน | 3 | P0 | |
| Address bar: เติม URL จาก history/bookmark (ในเครื่องเท่านั้น) | 3 | P0 | ค้นหาคำไทยด้วย segmenter |
| Search engine ที่เลือกได้ (ไม่มี suggestion จาก server เป็นค่าเริ่มต้น) | 3 | P0 | |
| History, bookmark, download manager | 3 | P0 | |
| Session restore หลัง crash/ปิดเครื่อง | 3 | P0 | session journal |
| Find-in-page (รองรับไทย: ไม่สนวรรณยุกต์เป็นตัวเลือก) | 3 | P0 | |
| Keyboard shortcut ครบ + command palette | 3 | P1 | |
| Zoom ต่อ site, full screen | 3 | P1 | |
| Dark/light theme ตามระบบ | 3 | P1 | |
| Reader mode (ตัดเหลือบทความ, ตั้งฟอนต์/ระยะบรรทัดสำหรับไทย) | 4 | P1 | เข้ากับจุดยืน "อ่านเร็ว เบา" |
| Vertical tabs / tab group | 5 | P2 | |
| Print / บันทึกเป็น PDF | 6 | P1 | |
| Profile หลายชุด | 6 | P2 | |
| Sync (ไฟล์ export/import ที่เข้ารหัส, ไม่มี server ของเรา) | 7 | P2 | |

## 2. Tab และการจัดการทรัพยากร

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| Tab lifecycle: background → frozen → discarded | 3 | P0 | เครื่องมือหลักของเป้า RAM |
| แท็บที่ restore เป็น discarded จนกว่าจะเปิด | 3 | P0 | startup ไม่ขึ้นกับจำนวนแท็บ |
| `resincore://memory`: แรมต่อแท็บ/ต่อ subsystem | 3 | P0 | ใช้ทั้งผู้ใช้และ CI |
| Task manager (ฆ่าแท็บ/process) | 3 | P1 | |
| เพดาน process ตาม RAM ของเครื่อง | 3 | P0 | |
| ป้ายแรมบนแท็บ (hover) + ปุ่ม "พักแท็บนี้" | 4 | P1 | |
| โหมดประหยัด (งด prerender, ลด tile cache, หยุด animation นอกจอ) | 5 | P1 | |

## 3. ภาษาไทย

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| ตัดคำด้วย dictionary + TCC, UAX #14 | 2 | P0 | |
| Shaping ไทย: mark-to-base, mark-to-mark, `ำ`, พยัญชนะหางยาว | 2 | P0 | |
| Fallback shaper สำหรับฟอนต์ไม่มี GPOS | 2 | P0 | |
| Font fallback ไทยต่อ OS + ฟอนต์ไทยที่ฝังมา | 2 | P0 | ไม่มี "สี่เหลี่ยม" |
| Legacy encoding (windows-874/TIS-620) + เดา encoding | 1 | P0 | |
| Line height ที่ไม่ clip วรรณยุกต์ | 2 | P0 | |
| Selection/caret ตาม cluster, double-click เลือกคำไทย | 3 | P0 | |
| IME/แป้นไทยบน 3 OS | 3 | P0 | |
| Justify ภาษาไทย (กระจายที่ขอบคำ, `text-justify`) | 3 | P1 | |
| IDN `.ไทย` + นโยบายกัน spoof | 1 / 3 | P0 | parse เฟส 1, แสดงผลเฟส 3 |
| User dictionary (เพิ่มคำเอง) | 3 | P1 | |
| `list-style-type: thai`, ตัวเลขไทย | 3 | P1 | |
| ปฏิทินพุทธศักราชใน date input / `Intl` | 6 | P1 | |
| `Intl.Segmenter`, collation ไทย | 6 | P1 | |
| โมเดลสถิติเสริม dictionary | 6 | P2 | |
| ตรวจตัวสะกดไทย | 6 | P2 | ใช้ dictionary เดียวกัน |
| ลาว/เขมร/พม่า | 6 | P2 | |

## 4. Web platform

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| HTML parsing ตาม spec | 1 | P0 | |
| CSS: cascade, selector, custom property | 2 | P0 | |
| Block/inline layout, float, positioning | 2 | P0 | |
| Flexbox, ตารางพื้นฐาน, overflow/scroll | 3 | P0 | |
| รูปภาพ PNG/JPEG/WebP/GIF, `srcset`, lazy loading | 3 | P0 | |
| Form + submit | 3 | P0 | |
| JavaScript (ES2020+) | 4 | P0 | ResinCoreScript |
| DOM/CSSOM API, `fetch`, XHR, timer, `localStorage` | 4 | P0 | |
| SVG แบบ static (inline + `<img>`) | 4 | P1 | `<img>`, `background-image: url()` และเปิดไฟล์ SVG ในแท็บ ทำแล้ว (`resincore-svg`) · inline `<svg>` ใน HTML, text, clip/mask/filter ยังไม่ทำ |
| เปิด PDF ในแท็บ (viewer) | 4 | P1 | ทำแล้ว (`resincore-pdf`, [ADR 0028](decisions/0028-pdf-viewer.md)): ข้อความด้วยฟอนต์ที่ฝัง (TrueType, CFF), vector, รูป JPEG/Flate, scroll และซูม · เลือก/ค้นหาข้อความ, ลิงก์, shading/pattern, Type1/Type3, PDF ที่เข้ารหัส ยังไม่ทำ |
| Grid, transform/transition/animation, web font | 5 | P0 | |
| ตารางเต็มรูปแบบ, multi-column | 5 | P0 | [design/layout-m5.md](design/layout-m5.md) |
| Canvas 2D | 5 | P1 | ใช้ software rasterizer เดิม |
| WebSocket | 5 | P1 | client RFC 6455 บน HTTP/1.1 (`resincore_net::ws`, [ADR 0030](decisions/0030-network-io-model.md)); binding ฝั่ง JS ยังไม่มี |
| IndexedDB, Cache API | 6 | P1 | |
| Web Worker, Service Worker | 7 | P1 | |
| `<video>`/`<audio>` | 7 | P1 | decoder ของ OS ใน sandbox |
| WebAssembly (interpreter) | 7 | P2 | |
| WebGL/WebGPU, WebRTC | — | — | นอกขอบเขตจนกว่าจะมี ADR |

## 5. Networking

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| HTTP/1.1 + TLS 1.2/1.3, redirect, chunked | 0 | P0 | |
| Keep-alive, connection pool, gzip | 1 | P0 | |
| Cookie, HTTP cache, HSTS | 3 | P0 | |
| Proxy ของระบบ | 3 | P1 | |
| Download ต่อได้ (range request) | 3 | P1 | |
| HTTP/2, brotli | 5 | P0 | HTTP/2 ผ่าน ALPN `h2` บน TLS, HPACK + multiplexing, fallback HTTP/1.1 ([ADR 0030](decisions/0030-network-io-model.md)) |
| DNS-over-HTTPS | 7 | P1 | |
| HTTP/3 | 7 | P2 | |

## 6. Security และ privacy

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| Fuzz target ต่อ parser | 0+ | P0 | |
| Sandbox renderer บน 3 OS | 3 | P0 | |
| Site isolation ตามนโยบาย + origin lock ที่ IPC | 3 | P0 | |
| HTTPS-first, หน้า error certificate, mixed content blocking | 3 | P0 | |
| ไม่มี telemetry, crash report ในเครื่อง | 3 | P0 | |
| Private window (ไม่เขียนดิสก์) | 3 | P0 | |
| Third-party cookie ถูก partition เป็นค่าเริ่มต้น | 3 | P0 | |
| Permission prompt (ตำแหน่ง, แจ้งเตือน, clipboard) | 4 | P0 | |
| CSP, CORS, ORB | 4 | P0 | |
| Tracker/ad blocking ในตัว (รายการ filter อัปเดตผ่านช่องทางลงนามเดียวกับ updater) | 5 | P0 | |
| ลบ tracking parameter, ลด fingerprint surface | 5 | P1 | |
| ล้างข้อมูลราย site / ล้างเมื่อปิด | 5 | P1 | |
| Password manager (keychain ของ OS) | 6 | P1 | |
| `resincore://sandbox` รายงานสถานะจริง | 3 | P0 | |

## 7. Developer tools

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| `resincore fetch`, `resincore dump --tree` (CLI) | 0–1 | P0 | เครื่องมือ debug ของทีมเอง |
| `resincore --bench-startup`, counting allocator | 0–2 | P0 | |
| View source | 3 | P1 | |
| Inspector: DOM + computed style + box model | 5 | P0 | |
| Console + REPL | 5 | P0 | |
| Network panel | 5 | P0 | |
| Memory panel (ต่อ subsystem) | 5 | P1 | จุดเด่นของ ResinCore Browser |
| เครื่องมือ debug ภาษาไทย: แสดงขอบคำ/ขอบ cluster ซ้อนบนหน้า | 5 | P1 | ไม่มีใน browser อื่น |
| JS debugger (breakpoint, step) | 6 | P1 | |
| Remote protocol (เพื่อ automation/WebDriver) | 6 | P1 | จำเป็นต่อการรัน WPT เต็มรูปแบบ |
| Performance profiler | 7 | P2 | |

## 8. Extension

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| Content blocking แบบ declarative (ไม่มีโค้ดของ extension รัน) | 5 | P0 | ต้นทุนแรมต่ำ |
| User style / user script ต่อ site | 5 | P1 | |
| WebExtensions subset: content script, `storage`, `tabs` แบบจำกัด | 5 | P1 | background page เป็น event-driven เท่านั้น (ไม่มี persistent) |
| ติดตั้งจากไฟล์ + แสดงสิทธิ์ที่ขอเป็นภาษาไทย | 5 | P1 | |
| แหล่ง extension ที่ลงนาม | 8 | P2 | |

## 9. Update และการแจกจ่าย

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| `resincore update check` / `apply`, `--channel stable\|beta` | 0 | P0 | [design/auto-update.md](design/auto-update.md) |
| Manifest ลงนาม ed25519, anti-downgrade, ตรวจ SHA-256 | 0 | P0 | |
| Rollback เมื่อ install ล้ม | 0 | P0 | |
| ตรวจเบื้องหลัง ≤ 1 ครั้ง/24 ชม. + แจ้งใน UI, ผู้ใช้เลือกเวลา | 3 | P0 | เริ่มเมื่อมี shell UI |
| ตั้งค่าปิดการตรวจอัตโนมัติ | 0 | P0 | |
| แสดง release note ก่อน apply | 3 | P1 | |
| Installer/zip, Windows code signing, macOS notarization | 8 | P0 | งานอนาคต |
| Delta update | 8 | P2 | |
| อัปเดตรายการ filter/dictionary แยกจาก binary | 5 | P1 | ใช้ลายเซ็นชุดเดียวกัน |

## 10. Accessibility

| ฟีเจอร์ | เฟส | P | หมายเหตุ |
|---|---|---|---|
| ใช้ shell ได้ด้วย keyboard ทั้งหมด, focus ring ชัด | 3 | P0 | |
| เคารพ `prefers-reduced-motion`, `prefers-color-scheme`, ขนาดฟอนต์ขั้นต่ำ | 5 | P1 | |
| Accessibility tree + screen reader | 6 | P0 | จำเป็นก่อน 1.0 |
| Caret browsing | 6 | P2 | |
