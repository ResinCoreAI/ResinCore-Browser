# ResinCore Browser — Roadmap

> ขยายจากตาราง roadmap ในแผนแม่บท · ทุกเฟสจบด้วยของที่ **รันได้จริง** และผ่าน benchmark ความเร็ว/แรม
> ก่อนเริ่มโค้ดของเฟสใด ต้องมี design doc ของเฟสนั้นใน [`design/`](design/) ก่อน

## กติการ่วมของทุก milestone

- Definition of Done ต่อ PR ตามแผนแม่บท (clippy `-D warnings`, test, fuzz target สำหรับ parser ใหม่, benchmark, ADR, doc comment)
- "ผ่าน benchmark" หมายถึงผ่าน gate 3 ชั้นใน [ARCHITECTURE §16](ARCHITECTURE.md#16-testing-และ-benchmark) และมีผลรันบนเครื่องอ้างอิง R1 บันทึกใน `docs/benchmarks/`
- Milestone ปิดได้เมื่อ acceptance criteria **ทุกข้อ** เป็นจริงบน CI ของ Windows, Linux, macOS (เว้นแต่ระบุ OS)
- ขนาดงานเป็นการประมาณหยาบเพื่อเทียบสัดส่วนระหว่างเฟส ไม่ใช่กำหนดส่ง: S ≈ สัปดาห์, M ≈ 1–2 เดือน, L ≈ 3–6 เดือน, XL ≈ มากกว่า 6 เดือน (ต่อทีมขนาดเล็ก)

## ภาพรวม

| เฟส | ชื่อ | ของที่รันได้เมื่อจบ | ขนาด |
|---|---|---|---|
| 0 | Foundation | `resincore fetch <url>`, `resincore update check/apply` | M |
| 1 | Text Browser | `resincore dump <url>` แสดงหน้าเว็บเป็นข้อความ/DOM tree | M |
| 2 | First Pixels | หน้าต่างที่ render หน้า static ภาษาไทยได้ถูกต้อง | L |
| 3 | Usable | browser หลายแท็บ, แยก process + sandbox, ใช้อ่านเว็บ static ได้ทุกวัน | XL |
| 4 | ResinCoreScript | เว็บที่ใช้ JS ระดับเบาถึงกลางทำงานได้ | XL |
| 5 | Modern Web | grid, HTTP/2, devtools, extension, GPU mode | XL |
| 6 | Daily Driver | storage ครบ, accessibility, ความเข้ากันได้กับเว็บไทยยอดนิยม | XL |
| 7 | Compatibility & Speed | media, service worker, ปรับความเร็ว JS | XL |
| 8 | 1.0 | installer ลงนาม, ช่อง stable ที่มีคำมั่น, security review ภายนอก | L |

งานคู่ขนานที่ไม่ผูกกับเฟสเดียว: **ResinCoreScript front-end** เริ่มในเฟส 2 (ดู M2.6), **ชุดทดสอบภาษาไทย** โตขึ้นทุกเฟส · **ข้อเสนอ (รอเจ้าของอนุมัติ):** track ภาษา ML0–ML6 เริ่มในเฟส 4 — ดู [ข้อเสนอ: track ภาษา](#ข้อเสนอ-track-ภาษา-รอเจ้าของอนุมัติ)

---

## เฟส 0 — Foundation

Design doc: [design/phase-0.md](design/phase-0.md), [design/auto-update.md](design/auto-update.md)

### M0.1 Workspace + CI
- [ ] Workspace ตาม [ADR 0001](decisions/0001-workspace-layout.md); `cargo build --release` ได้ binary ชื่อ `resincore` บน 3 OS
- [ ] CI ทุก PR: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` บน Windows/Linux/macOS
- [ ] `cargo-deny` (license, advisory, ban, source) และ `cargo-audit` ผ่าน; action ของ third party pin ด้วย commit SHA
- [ ] ไม่มีคำต้องห้ามตามนโยบาย repo ในไฟล์ใด ๆ (ตรวจด้วย script ใน CI)

### M0.2 `resincore-url`
- [x] ผ่าน `urltestdata.json` ของ WPT 100% (915/915, ไม่มีกรณียกเว้น)
- [x] Host ที่ไม่ใช่ ASCII: IDNA แบบลดรูปตาม [ADR 0007](decisions/0007-idna-uts46-scope.md) ฉบับปรับ; `toascii.json` 72/87 พร้อมรายการยกเว้น
- [ ] Property test: `parse(u.as_str()) == u` สำหรับทุก URL ที่ parse ได้ (idempotent serialization)
- [ ] Fuzz target `url_parse`, `url_join` รัน 10 นาทีโดยไม่ crash/timeout
- [ ] ไม่มี dependency ภายนอก; ไม่มี `unsafe`
- [ ] Parse URL ทั่วไป (≤ 100 byte) < 1 µs บน R2 (ข้อมูลประกอบ ไม่ gate)

### M0.3 `resincore-net` (HTTP/1.1 + rustls)
- [ ] `GET`/`HEAD` ผ่าน `http` และ `https`; body แบบ `Content-Length`, chunked, และอ่านจน connection ปิด
- [ ] Redirect 301/302/303/307/308 สูงสุด 20 ครั้ง, ตรวจ loop, resolve `Location` แบบ relative ด้วย `resincore-url`
- [ ] เพดานทุกจุด (header, body, redirect, timeout) มี test ที่ยืนยันว่า error ถูกชนิดเมื่อเกิน
- [ ] Integration test กับ server ทดสอบใน process (ไม่ออกเน็ต) ครอบคลุม: chunk ถูกแบ่งทุกตำแหน่ง byte, header ผิดรูป, `Content-Length` ขัดกัน, ปิด connection กลางทาง
- [ ] Certificate ผิด (หมดอายุ, ชื่อไม่ตรง, self-signed) ถูกปฏิเสธ — test ด้วย certificate ที่สร้างเองใน test fixture
- [ ] Fuzz target `http_response_head`, `chunked_decoder` รัน 10 นาทีไม่ crash
- [ ] Peak RSS ของการ fetch body 10 MiB แบบ streaming < 12 MB (ไม่ buffer ทั้งก้อน)

### M0.4 CLI `resincore fetch`
- [ ] `resincore fetch https://example.com` พิมพ์ body ออก stdout, exit code 0; error แต่ละชนิดมี exit code และข้อความที่ต่างกัน (ดู design doc)
- [ ] `resincore --version` warm p50 < 10 ms บน R1 (gate บน CI ที่ 30 ms); ขนาด binary release: วัดได้ 2.6 MB บน Windows → CI gate 4 MiB (ตรึงเป็นค่าที่วัดได้ + 10% เมื่อวัดครบทุก OS) · เฟส 1 ยกเป็น 5 MiB (Linux 4.58 MB หลังเพิ่ม `resincore dump`) · เฟส 1 ยกเป็น 5 MiB (Linux 4.58 MB หลังเพิ่ม `resincore dump`)
- [ ] `cargo xtask bench-startup` พิมพ์ผลเป็น JSON และถูกเรียกใน CI ทุก PR

### M0.5 Auto-update
- [ ] `cargo xtask keygen` / `sign-manifest` ทำงาน; private key ไม่เคยถูกเขียนลง repo (`.gitignore` + ตรวจใน CI)
- [ ] Unit test ครบทุกข้อของตาราง "การตรวจฝั่ง client" ใน design doc: ลายเซ็นผิด, manifest ถูกแก้ 1 bit, version เท่าเดิม/ต่ำกว่า, version ≠ tag, ไม่มี asset ของ target, ขนาดผิด, hash ผิด, host นอก allowlist, redirect ไป `http`
- [ ] Workflow บน tag `v*` สร้าง release ที่มี binary 3 target + manifest + ลายเซ็น
- [ ] ทดสอบจริง end-to-end: ติดตั้ง `v0.1.0` → ออก `v0.1.1` → `resincore update check` เห็น → `resincore update apply` สำเร็จบน Windows, Linux, macOS → `resincore --version` แสดง 0.1.1
- [ ] ทดสอบ rollback: จำลองความล้มเหลวหลัง rename ขั้นแรก → binary เดิมยังรันได้
- [ ] Fuzz target `update_manifest` รัน 10 นาทีไม่ crash

**ปิดเฟส 0 เมื่อ:** M0.1–M0.5 ครบ + ผล R1 ถูกบันทึก + มี release `v0.1.0` ที่อัปเดตตัวเองเป็น `v0.1.1` ได้

---

## เฟส 1 — Text Browser

Design doc: [design/phase-1.md](design/phase-1.md) · work package และ acceptance test รายชิ้นอยู่ใน §14 ของเอกสารนั้น

### M1.1 `resincore-common` + `resincore-encoding`
- [x] Atom table (static + dynamic), arena, bounded collection พร้อม test; static atom ไม่ใช้ heap (ยืนยันด้วย counting allocator) — `atoms.static_lookup_allocs` = 0
- [x] Encoding Standard: UTF-8, UTF-16, และ single-byte ทั้ง 28 ตัว (รวม windows-1252, **windows-874/TIS-620**, ISO-8859-x) — CJK แบบ multi-byte เลื่อนไป M6.5; ผ่านชุดทดสอบของ encoding ที่รองรับตามนิยามใน [phase-1 §5.4](design/phase-1.md#54-ทดสอบ) (index ครบทุก byte, label ครบ, กรณีผิดรูปที่ถอดจาก WPT, prescan ของ html5lib-tests — WPT ตัวจริงต้องรอ JS ในเฟส 4); มี fuzz target — html5lib prescan 75/82 (7 กรณี late meta ผ่านทาง `parse_bytes` 82/82)
- [x] Encoding sniffing: BOM → header → `<meta>` prescan → UTF-8 heuristic → TLD (`.th`) → ค่าเริ่มต้นตาม locale (ไทย → windows-874) — ทุกเส้นทางมี test ใน `apps/resincore-shell/tests/static10.rs`

### M1.2 HTML tokenizer
- [x] ผ่าน `html5lib-tests/tokenizer` 100% (token output และรหัส error; ตำแหน่ง line/col ของ error รายงานแต่ไม่ gate) — 7,042 ผ่าน, 4 กรณีไม่เกี่ยว (not applicable), ไม่มีรายการยกเว้น
- [x] Streaming: ผลเหมือนกันไม่ว่า input ถูกแบ่ง chunk ที่ตำแหน่งใด (property test)
- [ ] ≥ 100 MB/s บน R1 กับเอกสารทั่วไป; fuzz 10 นาทีไม่ crash — เครื่องนักพัฒนา 236 MB/s (ไม่ใช่ R1); ยังไม่มีบันทึก fuzz 10 นาที

### M1.3 Tree builder + arena DOM
- [x] ผ่าน `html5lib-tests/tree-construction` ≥ 99% ของกรณีที่ไม่ต้องรัน script (ทุกไฟล์นอก `scripted/`, นับทั้ง `#script-on`/`#script-off` และ fragment; รายการยกเว้น commit ไว้) — 3,549/3,549 ผ่าน, รายการยกเว้นว่าง
- [x] `Node` ≤ 48 byte (compile-time assert); หน่วยความจำโครงสร้าง DOM ของชุด static-10 เฉลี่ย ≤ 120 byte/node รวม attribute และ atom (ไม่นับ byte ของเนื้อหาข้อความ — นิยามใน [phase-1 §12.2](design/phase-1.md#122-ตัวชี้วัดและ-gate)) — `Node` 36 byte, เฉลี่ย 54.6 byte/node
- [x] DOM API ภายในรองรับ mutation ผ่านจุดเดียว + generation check (test ว่า `NodeId` เก่าถูกปฏิเสธ)
- [ ] Parse หน้า 1 MB < 30 ms บน R1 — เครื่องนักพัฒนา 14.7 ms (ไม่ใช่ R1)

### M1.4 เครือข่ายรอบสอง
- [x] Keep-alive + connection pool; gzip/deflate ด้วย `resincore-inflate` ที่เขียนเอง ([ADR 0013](decisions/0013-inflate-in-house.md)); เพดาน decompression ratio (กัน zip bomb)
- [x] UTS #46 ใน `resincore-url` ครบ: ผ่านกรณี IDNA ของ `urltestdata.json` และ `IdnaTestV2`; `http://ทดสอบ.ไทย/` parse ได้ — IdnaTestV2 2,675/2,675, urltestdata 915/915, toascii 87/87

### M1.5 Text renderer
- [x] `resincore dump <url>` (crate `resincore-dump`): แสดงข้อความตามโครง block (heading, paragraph, list, link พร้อมหมายเลข, ตารางแบบง่าย) และ `--tree` พิมพ์ DOM · ตัดบรรทัดที่ whitespace เท่านั้น (การตัดคำไทยมาใน M2.3) — คำสั่งจริงชื่อ `resincore dump` (ชื่อ binary ของ shell)
- [ ] ชุด static-10 แสดงผลอ่านได้ครบ รวมหน้าไทยที่เป็น windows-874 — golden ครบ 10 หน้าและ test ผ่าน แต่ยังรอคนอ่านภาษาไทยตรวจ และรอ diff `.tree` กับ browser อ้างอิง
- [ ] `resincore dump` กับหน้า 1 MB: เวลารวม (ไม่นับเครือข่าย) < 80 ms, peak RSS < 20 MB บน R1 — เครื่องนักพัฒนา (Windows, ไม่ว่าง) 27.8 ms, peak working set 10.9 MB; ยังไม่มีผล R1
- [x] Startup ของ CLI ไม่ถดถอยจากเฟส 0 เกิน gate — `--version` 7.3 ms, binary 3.2 MB

**ปิดเฟส 1 เมื่อ:** M1.1–M1.5 ครบ + ผล R1 ถูกบันทึกใน `docs/benchmarks/phase-1.md` + `resincore dump` แสดงชุด static-10 ตรงกับ golden ที่ตรวจด้วยคน

---

## เฟส 2 — First Pixels

### M2.1 `resincore-css`: parser + selector + cascade
- [ ] ผ่าน `css-parsing-tests` 100%; selector ระดับ 3 + `:is`/`:where`/`:not`
- [ ] Cascade: origin, specificity, order, `!important`, inherit/initial/unset, custom property (`var()`)
- [x] `ComputedStyle` แบบ style group ที่แชร์ได้: ชุด static-10 มีจำนวน style group ที่ไม่ซ้ำ ≤ 10% ของจำนวน element
- [x] UA stylesheet ถูก compile ตอน build; ไม่มีการ parse CSS ก่อนเฟรมแรก

### M2.2 `resincore-text`: font + shaping
- [ ] Parser ของ table ที่จำเป็น (ดู ARCHITECTURE §10.2) พร้อม fuzz target ทุก table
- [ ] Shaper ละติน + ไทย: reftest ไทย ≥ 60 กรณี (วรรณยุกต์/สระทุกแบบ, พยัญชนะหางยาว, `ำ`, `ญ ฐ`) ผ่าน 100% กับฟอนต์อ้างอิง 3 ตัว (ฟอนต์ที่ฝัง, ฟอนต์ไทยของ Windows, Noto Sans Thai)
- [ ] Fallback shaper สำหรับฟอนต์ที่ไม่มี GPOS: mark ไม่ซ้อนทับกันในชุด reftest
- [ ] Font index cache: enumerate ครั้งแรกใน background, ครั้งถัดไปโหลด index < 5 ms

### M2.3 ตัดคำไทย + line breaking
- [ ] UAX #14: ผ่าน `LineBreakTest.txt` ≥ 99% (กรณียกเว้น commit ไว้)
- [ ] Segmenter ไทย: F1 ≥ 0.93 บนชุดทดสอบของโปรเจกต์; ตัดกลาง cluster = 0 กรณี
- [x] Dictionary เป็น static data ≤ 600 KiB, heap = 0; ที่มาและ license บันทึกใน ADR
- [ ] Segment 1 MB ของข้อความไทย < 50 ms บน R1; fuzz target ไม่ crash

### M2.4 Layout: block + inline
- [ ] Block formatting context, margin collapsing, inline formatting context, `float` พื้นฐาน, `position: relative/absolute`, box model ครบ
- [ ] Reftest ≥ 300 กรณี (รวม CSS 2.1 subset) ผ่าน ≥ 95%
- [ ] Layout ชุด static-10 < 30 ms ต่อหน้าบน R1; relayout หลังเปลี่ยนความกว้าง < 15 ms

### M2.5 Paint + software rasterizer + หน้าต่าง
- [ ] Display list → raster ด้วย CPU → present ในหน้าต่าง `winit`; scroll ด้วย mouse/keyboard ที่ 60 fps บนหน้าชุด static-10 ที่ 1280×800
- [ ] UI font ฝังใน binary; มี address bar ขั้นต่ำ (พิมพ์ URL, Enter, back/forward)
- [ ] **Cold start < 300 ms, warm < 100 ms บน R1** (process เดียว) — วัดถึงเฟรมแรกของ shell
- [ ] **RAM: หน้าเปล่า < 25 MB, ชุด static-10 เฉลี่ย < 30 MB** (process เดียว)
- [x] ขนาด binary < 9 MB

### M2.6 ResinCoreScript front-end (คู่ขนาน, ไม่ block การปิดเฟส)
- [ ] Lexer + parser ES2020 สร้าง AST; ผ่าน test262 หมวด syntax (parse-only) ≥ 95%
- [ ] Fuzz target ของ lexer/parser; ความลึก recursion มีเพดาน

**ปิดเฟส 2 เมื่อ:** เปิดหน้าบทความไทยจริง 10 หน้าแล้วตัดบรรทัดและวางวรรณยุกต์ถูกต้องเทียบกับภาพอ้างอิงที่ตรวจด้วยคน

---

## เฟส 3 — Usable

### M3.1 Layout รอบสอง
- [ ] Flexbox ครบ (ผ่าน reftest flexbox ของ WPT ที่ไม่ต้องใช้ JS ≥ 90%), ตารางพื้นฐาน, `position: fixed/sticky`, `overflow` + scroll container
- [ ] Incremental layout: แก้ข้อความ 1 node ในหน้า 5,000 node → relayout < 2 ms

### M3.2 รูปภาพ + ฟอร์ม + การโต้ตอบ
- [ ] PNG/JPEG/WebP/GIF ผ่าน `resincore-image` (decode ใน renderer, ตามขนาดแสดงผล, lazy); เพดานขนาด pixel
- [ ] Link, hit testing, text selection (ตาม cluster/คำไทย), copy, find-in-page
- [ ] Form control พื้นฐาน (text, password, checkbox, radio, select, button, textarea), submit แบบ GET/POST, IME ทำงานบน 3 OS

### M3.3 Multi-process + IPC
- [ ] `resincore-ipc` พร้อม fuzz target ต่อ interface; bad message ฆ่า renderer (มี test)
- [ ] Network process + renderer process; tile ผ่าน shared memory; compositor thread ใน browser process
- [ ] ฆ่า renderer ด้วยมือ → แท็บแสดงหน้า crash, แท็บอื่นไม่กระทบ; ฆ่า network process → กลับมาเองใน < 1 วินาที

### M3.4 Sandbox
- [ ] Renderer ถูก lockdown ก่อนรับเนื้อหาบน 3 OS; ชุด escape test (ไฟล์, socket, process, registry/keychain) ล้มเหลวทุกข้อใน CI
- [ ] `resincore://sandbox` แสดงสถานะจริง; lockdown ล้ม = ไม่โหลดหน้า (fail closed)

### M3.5 Browser shell
- [ ] Tabs (เปิด/ปิด/ย้าย/pin), history, bookmark, download, session restore จาก journal (ฆ่า browser process แล้วเปิดใหม่ได้แท็บครบ)
- [ ] Cookie store, HTTP cache, HSTS, HTTPS-first, หน้า error ของ certificate
- [ ] Tab lifecycle: freeze/discard ตามนโยบาย; แท็บที่ restore มาเป็น discarded จนกว่าจะถูกเลือก
- [ ] แจ้งเตือนอัปเดตใน UI (ใช้ `resincore-update`), การ spawn process ลูกหลัง apply ไม่พัง (ดูคำถามเปิดใน design doc)

### M3.6 Benchmark ปิดเฟส
- [ ] **Cold < 300 ms, warm < 100 ms บน R1** กับ multi-process (process ลูก spawn หลังเฟรมแรก)
- [ ] **แท็บเปล่า < 50 MB รวมทุก process; ชุด static-10 < 30 MB/แท็บ**
- [ ] 20 แท็บ (ชุด static-10 ×2) โดย 1 แท็บ active: รวม < 250 MB หลัง lifecycle ทำงาน
- [ ] Binary < 12 MB; ไม่มีการถดถอยของ gate แบบ deterministic

**ปิดเฟส 3 เมื่อ:** ทีมใช้ ResinCore Browser อ่านเว็บ static (ข่าว, เอกสาร, wiki แบบไม่มี JS) เป็น browser หลักได้ 1 สัปดาห์โดยไม่มี crash ของ browser process

---

## เฟส 4 — ResinCoreScript

### M4.1 Bytecode VM + GC
- [ ] Compiler AST → bytecode, interpreter แบบ register, hidden class + inline cache, mark-sweep GC; ไม่มี `unsafe`
- [ ] test262: ≥ 85% ของ ES2020 (ไม่นับ `Intl`, Annex B บางส่วน, `SharedArrayBuffer`)
- [ ] Realm เปล่า ≤ 1.5 MB; หน้าไม่มี script ใช้แรม JS = 0

### M4.2 Builtins + RegExp
- [ ] Object, Function, Array, String, Number, Math, JSON, Date, Map/Set/Weak*, Promise, Symbol, Proxy/Reflect, typed array, generator, async/await
- [ ] RegExp engine ของเราเอง พร้อม step budget; test262 หมวด RegExp ≥ 85%
- [ ] Fuzz: parser, bytecode verifier, RegExp — 1 ชั่วโมงไม่ crash

### M4.3 DOM binding + event loop
- [ ] Binding สร้างจาก WebIDL subset: Node, Element, Document, Event, EventTarget, HTMLElement หลัก, CSSOM พื้นฐาน, `fetch`/XHR, timer, `localStorage`
- [ ] GC ข้าม DOM: test ที่สร้าง cycle JS↔DOM 1 ล้านรอบแล้วแรมไม่โต
- [ ] `<script>` แบบ blocking/`async`/`defer`/module; preload scanner
- [ ] WPT (รันด้วย `testharness.js`): dom/ ≥ 60%, html/syntax ≥ 80%

### M4.4 Web security ที่มากับ JS
- [ ] CSP ระดับ 2, CORS, ORB, `SameSite`, timer resolution ลดความละเอียด
- [ ] Script ที่วน loop ไม่จบ: UI ของ browser ยังตอบสนอง และมีปุ่มหยุด script

### M4.5 Benchmark ปิดเฟส
- [ ] Startup และ RAM ของแท็บเปล่า/หน้า static **ไม่เปลี่ยนจากเฟส 3** (JS เป็น lazy)
- [ ] หน้าชุด "js-light-10" (หน้าที่มี script ≤ 300 KB): < 60 MB/แท็บ
- [ ] ความเร็ว interpreter: อยู่ในช่วงไม่เกิน 3 เท่าของ interpreter แบบ bytecode ชั้นนำ (โหมดไม่มี JIT) บน benchmark ชุดเล็กที่ตกลงกันใน design doc

---

## เฟส 5 — Modern Web

- **M5.1 Layout สมัยใหม่:** CSS Grid, ตารางเต็มรูปแบบ, multi-column, transform/transition/animation (ทำที่ compositor), web font (WOFF/WOFF2), variable font — reftest ของ WPT ต่อ feature ≥ 85% · *ข้อเสนอ: CFF/CFF2 แบบ static ย้ายไป ML3 (track ภาษา) ซึ่งลงเฟส 5 เช่นกัน*
- **M5.2 HTTP/2:** HPACK + multiplexing, I/O model ใหม่ (ทบทวน [ADR 0003](decisions/0003-blocking-networking-phase-0.md)), brotli, WebSocket — ผ่าน h2spec 100%; โหลดหน้าที่มี 100 resource เร็วกว่า HTTP/1.1 ≥ 30%; fuzz frame parser
- **M5.3 GPU mode:** `wgpu` compositor ที่ init หลังเฟรมแรก, ตัดสินตำแหน่ง (thread/process) ด้วย ADR; cold start ไม่เปลี่ยน; scroll 4K ที่ 60 fps; lean mode ยังผ่านเป้า RAM เดิม
- **M5.4 Devtools:** inspector (DOM + computed style), console, network panel, memory panel (`resincore://memory`) — เป็น process/แท็บแยก ไม่เพิ่มแรมเมื่อไม่เปิด
- **M5.5 Extension API:** content blocking แบบ declarative + subset ของ WebExtensions (content script, storage, tabs แบบจำกัด) — extension ที่ปิดอยู่มีต้นทุนแรม 0
- **M5.6 Privacy:** tracker blocking ในตัว, partitioned storage, ลบ tracking parameter
- **ปิดเฟส:** เป้า startup/RAM เดิมทั้งหมดยังผ่านใน lean mode; รายการเว็บไทย 30 อันดับ (ข่าว, ราชการ, ธนาคารหน้าข้อมูล, e-commerce หน้าสินค้า) แสดงผลถูกต้อง ≥ 70%

## เฟส 6 — Daily Driver

- **M6.1 Storage:** IndexedDB, Cache API, quota, ล้างข้อมูลราย site
- **M6.2 Accessibility:** accessibility tree + screen reader บน Windows/macOS/Linux; keyboard navigation ครบทั้ง shell
- **M6.3 ไทยขั้นสูง:** `Intl` (th, ปฏิทินพุทธ, ตัวเลขไทย, collation), `Intl.Segmenter`, โมเดลสถิติสำหรับคำนอก dictionary (F1 ≥ 0.96), ลาว/เขมร/พม่า · *ข้อเสนอ: ลาว/เขมร/พม่าย้ายไป ML4 ในเฟส 5*
- **M6.4 ความเข้ากันได้:** Out-of-process iframe, form autofill + password manager (keychain ของ OS), print/PDF, incremental GC
- **M6.5 Complex script อื่น:** Arabic/Hebrew (bidi เต็มรูปแบบ), Indic, CJK line breaking + vertical text · *ข้อเสนอ: แทนด้วย track ภาษา — Arabic/Hebrew เฟส 4 (ML1), Indic + CJK แนวนอน เฟส 5 (ML2, ML3), เฟส 6 เหลือ vertical text (ML3v) และ long tail (ML6)*
- **ปิดเฟส:** เว็บไทย 30 อันดับใช้งานได้ ≥ 90%; WPT รวม ≥ 70% ของ subset ที่เลือก; browser process ไม่ crash ใน soak test 72 ชั่วโมง

## เฟส 7 — Compatibility & Speed

- **M7.1 Media:** `<video>`/`<audio>` ผ่าน decoder ของ OS ใน process แยกที่ sandbox (ADR), Media Source Extensions
- **M7.2 Service worker, Web Worker, WebAssembly interpreter** (ไม่มี JIT), WebRTC อยู่นอกขอบเขตจนกว่าจะมี ADR
- **M7.3 ความเร็ว JS:** superinstruction, quickening, inline cache แบบ polymorphic, bytecode cache บนดิสก์ — ทบทวนการตัดสินใจเรื่อง JIT ด้วยข้อมูลจริง
- **M7.4 HTTP/3** (ADR: เขียน QUIC เองหรือใช้ crate), DoH, ECH
- **ปิดเฟส:** เป้า startup/RAM เดิมยังผ่าน; test262 ≥ 95%; WPT subset ≥ 80%

## เฟส 8 — 1.0

- Installer ต่อ OS (MSI/MSIX, `.dmg` notarized, `.deb`/`.rpm`/AppImage), code signing, อัปเดตแบบ delta, ช่อง stable ที่มีนโยบาย security patch
- Security review โดยบุคคลภายนอก + โปรแกรมรับรายงานช่องโหว่
- เอกสารผู้ใช้ภาษาไทย/อังกฤษ, นโยบายความเป็นส่วนตัว
- **ปิดเฟส:** non-negotiable ทั้ง 5 ข้อมีผลวัดบน R1 ที่ตีพิมพ์พร้อม release

---

## ข้อเสนอ: track ภาษา (รอเจ้าของอนุมัติ)

> **สถานะ: Proposed** — ยังไม่ผูกมัดจนกว่าเจ้าของจะอนุมัติ · design: [design/languages.md](design/languages.md) (ลำดับ §19, work package และ acceptance §20, คำถามเปิด §22) · การตัดสินใจหลัก: [ADR 0023](decisions/0023-text-engine-for-every-language.md)
> เมื่ออนุมัติ: milestone ด้านล่างถูกยกไปเป็นหัวข้อของเฟสที่มันลง และหมายเหตุ *ข้อเสนอ* ใน M5.1, M6.3, M6.5 ถูกแก้ตาม

Track คู่ขนาน (แบบ M2.6) — ไม่ block การปิดเฟสที่มันลง เว้นแต่ระบุ · ทุก milestone ต้องไม่ทำให้ gate เดิมของหน้าไทย/ละตินถดถอย (startup, RAM, layout static-10)

| Milestone | เฟส | ของที่รันได้เมื่อจบ | ขนาด |
|---|---|---|---|
| **ML0 พื้นฐาน** — ตาราง UCD, `Script` ครบทุก script, itemization, font fallback ทีละ cluster + coverage ทุก script, `lang` ใน style, hex box, `resincore://languages` | 4 | ทุก script ที่มีฟอนต์ในเครื่องแสดงได้โดยไม่มีสี่เหลี่ยม (L0) | M |
| **ML1 Bidi + Arabic/Hebrew** — UAX #9, `direction`/`unicode-bidi`/`dir`, bidi ใน inline layout, caret/selection RTL, Arabic/Hebrew shaper, GPOS cursive, client ของชุดฟอนต์ลงนาม | 4 | หน้า Arabic/Persian/Urdu/Hebrew อ่าน เลือก แก้ไขได้ | L |
| **ML2 Indic** — Indic shaper 9 script, USE, oracle สำหรับ test | 5 | หน้า Hindi/Bengali/Tamil/… ถูกต้อง | L |
| **ML3 CJK** — encoding multi-byte 7 ตัว (แทน "เลื่อนไป M6.5" ใน M1.1), CFF/CFF2, Han fallback ตาม `lang`, tailoring การตัดบรรทัด, ruby แนวนอน | 5 | หน้า จีน/ญี่ปุ่น/เกาหลี รวมเว็บเก่าที่ไม่ใช่ UTF-8 | L |
| **ML4 SEA dictionary scripts** — segmenter ไทยเป็น framework, ลาว/เขมร/พม่า (dictionary + shaper) | 5 | ตัดบรรทัดลาว/เขมร/พม่าตามคำ | M |
| **ML5 Emoji** — COLR v0/v1, CBDT, sbix, เลือกฟอนต์ตาม presentation | 5 | emoji สีถูกต้องทุก OS | M |
| **ML3v Vertical writing mode** — logical geometry ใน layout, `writing-mode`, `text-orientation`, `text-combine-upright` | 6 | ข้อความญี่ปุ่น/จีนแนวตั้ง | L |
| **ML6 Long tail** — script USE ที่เหลือ, Mongolian, script ประวัติศาสตร์, hyphenation, special casing, counter style ต่อภาษา, ชุดฟอนต์ครบทุกกลุ่ม | 6–7 | ทุก script ที่มีฟอนต์ Noto ถึงระดับ L1 (`lang.scripts_l1`) | L |

Acceptance รายข้อของแต่ละ milestone อยู่ใน [design/languages.md §20](design/languages.md#20-work-package) · ตัวชี้วัด coverage (`lang.scripts_l0`, `lang.scripts_l1`, `lang.population_l2_pct`) เป็นค่าขั้นต่ำที่ห้ามถดถอยตั้งแต่ ML0

---

## สิ่งที่จงใจไม่ทำ (จนกว่าจะมี ADR ใหม่)

JIT, WebGL/WebGPU, WebRTC, DRM (EME), plugin แบบ native, sync ผ่าน cloud ของเราเอง, mobile port
