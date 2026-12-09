# Design — เฟส 3: Usable

> สถานะ: **ผูกมัด** สำหรับ P0, wave A และสัญญาระหว่าง process (§4–§5, §13) · wave B/C ตรึงที่ระดับ interface และต้องเติมรายละเอียดในเอกสารนี้ก่อนเริ่ม (§20.4)
> ขยายจาก [ROADMAP เฟส 3](../ROADMAP.md#เฟส-3--usable) และ [ARCHITECTURE §3–§5, §7–§9, §11, §13](../ARCHITECTURE.md)
> รูปแบบ, กติกา, และวิธีทำงานสืบจาก [phase-2.md](phase-2.md) เว้นแต่เขียนไว้ต่างในที่นี้ · เอกสารนี้ตรึงเฉพาะ interface ระหว่าง crate และเกณฑ์รับงาน

## สารบัญ

1. [เป้าหมายและสิ่งที่ไม่ทำ](#1-เป้าหมายและสิ่งที่ไม่ทำ)
2. [Crate และกราฟ dependency](#2-crate-และกราฟ-dependency)
3. [กติการ่วมของเฟส](#3-กติการ่วมของเฟส)
4. [สัญญา browser ↔ renderer](#4-สัญญา-browser--renderer)
5. [Shell core แบบ headless (`resincore-browser`)](#5-shell-core-แบบ-headless-resincore-browser)
6. [Layout รอบสอง](#6-layout-รอบสอง)
7. [รูปภาพ (`resincore-image`)](#7-รูปภาพ-resincore-image)
8. [การโต้ตอบ](#8-การโต้ตอบ)
9. [ฟอร์มและ IME](#9-ฟอร์มและ-ime)
10. [Storage (`resincore-store`)](#10-storage-resincore-store)
11. [เครือข่ายรอบสอง](#11-เครือข่ายรอบสอง)
12. [IPC (`resincore-ipc`) และ `resincore-platform`](#12-ipc-resincore-ipc-และ-resincore-platform)
13. [Multi-process (wave B)](#13-multi-process-wave-b)
14. [Sandbox (wave B)](#14-sandbox-wave-b)
15. [Browser shell (wave B)](#15-browser-shell-wave-b)
16. [Tab lifecycle และ memory pressure (wave C)](#16-tab-lifecycle-และ-memory-pressure-wave-c)
17. [การวัดและ gate](#17-การวัดและ-gate)
18. [Fuzz target และเพดาน](#18-fuzz-target-และเพดาน)
19. [ข้อมูลทดสอบ](#19-ข้อมูลทดสอบ)
20. [Work package](#20-work-package)
21. [งานค้างจากเฟส 2](#21-งานค้างจากเฟส-2)
22. [ความเสี่ยง](#22-ความเสี่ยง)
23. [สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน](#23-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน)
24. [สถานะ implementation จริง](#24-สถานะ-implementation-จริง)

---

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**ของที่รันได้เมื่อจบ:** browser หลายแท็บที่แยก renderer และ network ออกเป็น process ที่ถูก sandbox บน 3 OS ใช้อ่านเว็บ static (ข่าว, เอกสาร, wiki ที่ไม่ต้องใช้ JS) ได้ทุกวัน: flexbox/ตาราง/position/scroll, รูป PNG/JPEG/WebP/GIF, link, เลือกข้อความและ copy, ค้นหาในหน้า, ฟอร์มพื้นฐานที่ submit ได้, history, bookmark, download, session restore, cookie, HTTP cache, HSTS

**ลำดับการสร้าง:** ทุกอย่างทำงาน **ใน process เดียวก่อน** ผ่านสัญญา §4 ที่ encode เป็น byte จริง (loopback) แล้ว wave B จึงเปลี่ยน transport เป็น pipe + shared memory โดยไม่แตะ logic ของสองฝั่ง

**ไม่ทำในเฟส 3** (ไปเฟสที่ระบุ หรือรอ ADR):

| เรื่อง | ไปที่ |
|---|---|
| JS, `document.cookie`, DOM event ที่ script ฟัง, CSP/CORS | เฟส 4 |
| Grid, `transform`, animation/transition, `filter` | เฟส 5 |
| `background-image`, `<picture>`/`srcset`, SVG, `<canvas>` | งานต่อจาก wave A ถ้ามีเวลา ไม่อยู่ในเกณฑ์ปิดเฟส |
| `<input type=file>`, การอัปโหลด, `multipart/form-data` | เฟส 6 |
| Proxy ของระบบ, HSTS preload list | §23 (เสนอให้เลื่อน) |
| Out-of-process iframe | เฟส 6+ ([ARCHITECTURE §3.3](../ARCHITECTURE.md#33-นโยบายจำนวน-renderer-และ-site-isolation)) |
| GIF แบบเคลื่อนไหว | เฟส 5 (เฟส 3 แสดงเฟรมแรก) — §23 |
| หน้าฟอนต์ bold/italic จริง (ไฟล์ฟอนต์เพิ่ม) | §23 ข้อ 10 — เฟส 3 ใช้ตัวหนา/เอียงแบบสังเคราะห์ (WP-FT) |
| Clipboard บน Linux/macOS | §23 ข้อ 11 — wave A ทำเฉพาะ Windows |

**อยู่ในเฟส 3 (งานค้างเฟส 2 ที่ได้เจ้าของ):** `font-family` + ฟอนต์ทดสอบ Ahem (WPT ใช้ราว 5% ของ reftest css-flexbox: GitHub code search นับได้ 48 จาก ~1,012 ไฟล์ — ตัวเลขโดยประมาณ), ตัวหนา/เอียงแบบสังเคราะห์, สีของ text decoration → WP-FT · presentational attribute → WP-L1 · ตาราง → WP-L3

## 2. Crate และกราฟ dependency

| Crate | สถานะ | หน้าที่ในเฟส 3 | `unsafe` |
|---|---|---|---|
| `resincore-ipc` | ใหม่ | wire format, `Encode`/`Decode`, `BoundedVec`/`BoundedString`, message ของทุก interface, state machine ฝั่ง trusted, `Transport` trait, transport แบบ loopback, (wave B) module `os` ที่ใช้ `resincore-platform` | **forbid** (FFI ทั้งหมดอยู่ใน `resincore-platform`) |
| `resincore-platform` | ใหม่ | shared memory, pipe/socketpair, spawn process พร้อมส่ง handle, profile dir, clipboard, single-instance lock, keychain (ภายหลัง) | ยกเว้น (ADR 0011) เฉพาะ module `ffi`/`shm` |
| `resincore-sandbox` | ใหม่ (wave B) | lockdown ราย OS, escape self-test | ยกเว้น เฉพาะ module `ffi` |
| `resincore-image` | ใหม่ | ห่อ codec ที่อนุญาต + GIF ของเราเอง (§7), เพดาน, decode ตามขนาดแสดงผล | forbid |
| `resincore-store` | ใหม่ | log-structured store: history, bookmark, session journal, cookie, HSTS, download list, settings | forbid |
| `resincore-browser` | ใหม่ | shell core แบบ headless: แท็บ, navigation, chrome UI, input routing, compositor ของ tile (§5) | forbid |
| `resincore-render` | มีอยู่ | กลายเป็น library ของบทบาท renderer: `Page` + hit test, selection, find, ฟอร์ม, รูป, tile, ฝั่ง renderer ของสัญญา §4 | forbid |
| `resincore-layout`, `resincore-css`, `resincore-paint` | มีอยู่ | layout รอบสอง (§6), pseudo-class state (§8) | forbid |
| `resincore-net` | มีอยู่ | cookie, cache, HSTS, HTTPS-first, ORB, download (§11) | forbid |
| `resincore-url` | มีอยู่ | Public Suffix List + registrable domain / site (§11.1) | forbid |
| `apps/resincore-shell` | มีอยู่ | adapter บาง ๆ: `winit` → event ของ `resincore-browser`, present, IME, `--type=<role>` dispatch | forbid |

ชื่อ `resincore-renderer` ใน [ARCHITECTURE §15](../ARCHITECTURE.md#15-workspace-และขอบเขต-crate) ถูกแทนด้วย `resincore-render` ที่มีอยู่แล้ว (§23 ข้อ 5)

กราฟ (ลูกศร = "พึ่ง"; ชั้นล่างห้ามพึ่งชั้นบน):

```
resincore-shell ─► resincore-browser ─┬─► resincore-render ─► layout/paint/gfx/css/text/html/dom/image
     │                          ├─► resincore-store
     │                          ├─► resincore-net ─► resincore-url (PSL)
     │                          └─► resincore-ipc ─► resincore-platform (wave B: module os)
     └─► resincore-sandbox ─► resincore-platform
resincore-render ─► resincore-ipc (ฝั่ง renderer ของสัญญา)
```

- `resincore-ipc` ไม่พึ่ง crate engine ใดเลย: message ใช้ type ของตัวเอง (`IpcRect`, `InputEvent`, ...) แล้วแปลงใน adapter ของแต่ละฝั่ง เหมือนกติกาเรื่อง type ซ้ำในเฟส 2
- ทิศทาง: `resincore-ipc` → `resincore-platform` (ไม่ใช่กลับกัน) · `resincore-platform` ไม่รู้จัก message ใด มีแค่ `OsPipe`, `SharedMemory`, การส่ง handle · `ShmId(u32)` นิยามใน `resincore-ipc` เป็น index ในตาราง handle ของ channel นั้น ส่วน handle จริงของ OS อยู่ใน `resincore-platform::SharedMemory`
- `resincore-net` ไม่พึ่ง `resincore-store`: net นิยาม trait `NetStore` (§4.5) แล้ว `resincore-browser` (wave B: main ของ network process) implement ด้วย `resincore-store`

## 3. กติการ่วมของเฟส

ใช้ [phase-2 §3](phase-2.md#3-กติการ่วมของเฟส) ทุกข้อ และเพิ่ม:

1. **Renderer เป็นศัตรูเสมอ:** โค้ดฝั่ง browser/network ที่รับ message ห้ามเชื่อ field ใดโดยไม่ validate (§12.3) แม้ในโหมด in-process
2. **โค้ด Linux/macOS ถูกเขียนบนเครื่อง Windows โดยไม่ได้รัน:** crate ที่แตะ OS (`resincore-platform`, `resincore-sandbox`) ต้องผ่าน `cargo check --target x86_64-unknown-linux-gnu` และ `--target aarch64-apple-darwin` ในเครื่องก่อน push (`rustup target add` สองตัวนี้) และ push draft เร็วเพื่อให้ CI เป็นที่รันจริง
3. **Test ห้ามแตะของจริงของเครื่อง:** clipboard, หน้าต่าง, profile ของผู้ใช้, Downloads ของผู้ใช้ — test ใช้ fake (`Clipboard` trait) และ profile ชั่วคราวใน temp dir เสมอ · ห้ามส่ง input สังเคราะห์ (SendKeys, ขยับเมาส์) ไปที่ desktop
4. **Binary size วัดจาก Linux:** CI Linux ใหญ่สุด (เฟส 2: Linux 7,623,760 B, Windows 4,658,688 B) — headroom ต่อเป้า 12 MB คิดจากเลข Linux
5. **ทุก test ของ UI เป็น headless:** แท็บ, การคลิก, selection, ฟอร์ม, compositor ทดสอบผ่าน `resincore-browser` ที่รับ event enum และวาดลง `Canvas` · `winit` มีแค่ test มือหลัง `#[ignore]`
6. **`unsafe` ใหม่:** อยู่ใน module `ffi`/`shm` เท่านั้น, ทุก block มี `// SAFETY:`, มี safe wrapper ที่เป็นทางเดียวที่ crate อื่นใช้ · PR ที่แตะ module เหล่านี้ระบุในเนื้อ PR ว่าแตะ เพื่อให้ review แยก (ผู้ review: §23 ข้อ 4)

## 4. สัญญา browser ↔ renderer

ตรึงใน P0 ใน `resincore-ipc::renderer` — wave A เขียนตามนี้, wave B เปลี่ยนแค่ transport

### 4.1 Message

Browser → Renderer (`ToRenderer`):

| Message | เนื้อหา | หมายเหตุ |
|---|---|---|
| `Hello` | build id, renderer id, site lock | ต้องมาก่อนทุกอย่าง (§12.2) |
| `GrantTiles` | รายการ `(TileId, ShmId)` | browser จอง buffer ของ tile ให้ (wave A: `TilePool` ของ loopback) — renderer เขียนได้เฉพาะ tile ที่ได้รับ |
| `TilesReleased` | รายการ `TileId` | browser อ่าน tile เสร็จแล้ว renderer เขียนซ้ำได้ (§4.4) |
| `Navigate` | `nav_id`, URL, response meta (status, content type, charset), `body: BodyId` | browser อนุมัติ navigation แล้วจึงส่ง |
| `BodyChunk` / `BodyEnd` | `BodyId`, byte ≤ 64 KiB หรือ `ShmId` | wave A: renderer เก็บ chunk ไว้จนถึง `BodyEnd` แล้วจึงเรียก `Page::load_bytes` (parse แบบ streaming เป็นงานหลังเฟส 3) |
| `ResourceData` / `ResourceFailed` | `req_id`, meta, body | ตอบ `RequestResource` |
| `Resize` | ขนาด viewport (CSS px), scale factor | |
| `Input` | `InputEvent` (§4.2) | |
| `ScrollTo` | offset ของ scroll container หลัก | จาก compositor/keyboard |
| `SetLifecycle` | `Active` / `Background` / `Frozen` | §16 |
| `Find` | ข้อความ, ทิศทาง, ตัวเลือก match case | |
| `EditCommand` | `Copy`, `SelectAll`, `Cut`, `Paste(text)` | paste: browser อ่าน clipboard แล้วส่งข้อความ |
| `ImeSetComposition` / `ImeCommit` | ข้อความ preedit + ช่วง cursor / ข้อความที่ยืนยัน | §9.3 |
| `Shutdown` | — | |

Renderer → Browser (`FromRenderer`):

| Message | เนื้อหา | ตรวจที่ browser |
|---|---|---|
| `Ready` | build id | ตรง build id |
| `DidCommitNavigation` | `nav_id`, URL สุดท้าย, title | ต้องตามหลัง `Navigate` ที่ `nav_id` เดียวกัน · URL อยู่ใน site lock |
| `TitleChanged` | ข้อความ ≤ 1,024 | |
| `Frame` | รายการ tile ที่เปลี่ยน (`TileId`, ตำแหน่ง), damage rect, ขนาด content, offset ของ scroll | `TileId` ต้องเป็นของ channel นี้ |
| `RequestNavigation` | URL, method, body (form), disposition (`CurrentTab`/`NewTab`/`Download`), user gesture | browser ตัดสิน (§13.3) |
| `RequestResource` | `req_id`, URL, ชนิด (`Stylesheet`/`Image`/`Font`) | quota ต่อ renderer · ORB ที่ network |
| `CursorChanged` | `Default`/`Pointer`/`Text`/... | |
| `SelectionText` | ข้อความ ≤ 4 MiB (shm ถ้า > 64 KiB) | ตอบ `Copy`/`Cut` เท่านั้น |
| `FindResult` | จำนวน match, ลำดับปัจจุบัน | |
| `ImeCaret` | rect ของ caret (CSS px) | ให้ shell ตั้งตำแหน่งหน้าต่าง IME |
| `FormState` | สถานะฟอร์มสำหรับ session journal (ไม่รวม password) | ขนาด ≤ 256 KiB |
| `Crashed` | — | ไม่มีจริง: browser ตรวจจากการตายของ process |

### 4.2 `InputEvent`

พิกัดเป็น fixed-point 1/64 CSS px (`i32`) เหมือน layout · `Modifiers` = bitset (shift, ctrl, alt, meta)

`PointerMove { pos, buttons, mods }` · `PointerDown { pos, button, click_count, mods }` · `PointerUp { pos, button, mods }` · `Wheel { pos, delta_x, delta_y, mode: Pixel|Line, mods }` · `KeyDown { key: Key, repeat, mods }` · `KeyUp { key, mods }` · `Text(String ≤ 256)` · `FocusIn` / `FocusOut`

`Key` เป็น enum ปิด (ตัวอักษร = `Character(String ≤ 16)`, ปุ่มพิเศษเป็น `Named(NamedKey)`) ไม่ส่ง keycode ดิบของ OS และไม่ส่งตำแหน่งปุ่มทางกายภาพในเฟส 3 · `click_count` นับโดย shell (double/triple click)

### 4.3 Resource loading

`resincore_render::ResourceLoader` ถูกแทนด้วย interface ที่ไม่ block:

```rust
pub trait Fetcher {
    /// เริ่มโหลด; ผลมาภายหลังผ่าน `Page::resource_arrived`. คืน Err เมื่อเกิน quota.
    fn request(&mut self, req: ResourceRequest) -> Result<ReqId, FetchRefused>;
}
```

- โหมด in-process (wave A): `Fetcher` ส่ง `RequestResource` ผ่าน loopback ไปที่ browser ซึ่งเรียก `resincore-net` บน worker pool (§11.6) แล้วตอบ `ResourceData`
- `Resources::Dir` / `Resources::Url` เดิมของ shell ย้ายมาอยู่หลัง browser (กติกา "อยู่ใต้โฟลเดอร์ของหน้า" ของ `file` path คงเดิมและย้ายไปพร้อม test)
- `render` แบบ offscreen ของ CLI ใช้ `Fetcher` ที่ตอบทันทีจาก disk/เครือข่ายใน thread เดียว (ผลภาพต้องเท่าเดิมทุก pixel)

### 4.4 Tile

- 256×256 px, RGBA8 premultiplied, แถวต่อเนื่อง (stride = 1,024 B) · `TileId(u32)` ออกโดยฝั่งที่จอง buffer (browser ใน wave B; ใน wave A คือ `TilePool` ของ loopback)
- เก็บเฉพาะ viewport + prerender ([ARCHITECTURE §7](../ARCHITECTURE.md#7-rendering-pipeline)) · เพดานต่อ renderer: 64 tile (16 MiB) — เกิน = renderer ทิ้ง tile นอกจอก่อน, ยังเกิน = bad message
- Compositor (browser) blit tile + chrome ลง backbuffer ด้วย source-over; ไม่อ่าน tile ที่ renderer กำลังเขียน: renderer เขียน tile ใหม่แล้วจึงส่ง `Frame` ที่อ้าง tile นั้น และไม่แตะ tile นั้นอีกจนกว่า browser ส่ง `TilesReleased` · renderer เขียน tile ที่ไม่ได้ `GrantTiles` หรือยังไม่ถูกปล่อย = bad message

### 4.5 Browser ↔ network

Interface ที่สองใน `resincore-ipc::net` — wave A ใช้แบบ in-process ใน `resincore-browser`, wave B ย้ายไป process ของ network

| ทิศ | Message | เนื้อหา |
|---|---|---|
| → net | `Fetch` | `req_id`, URL, method, header ที่อนุญาต (ไม่มี `Cookie`), body, destination (`Document`/`Stylesheet`/`Image`/`Font`/`Download`), top-level site, initiator site, credentials mode |
| → net | `Cancel` | `req_id` |
| → net | `ClearData` | ชนิด (cookie/cache/HSTS), ช่วงเวลา |
| ← net | `Response` | `req_id`, URL สุดท้าย, status, header ที่ผ่านตัวกรอง (ไม่มี `Set-Cookie`), `BodyId`, ผล ORB |
| ← net | `BodyChunk` / `BodyEnd` | `BodyId`, byte ≤ 64 KiB หรือ `ShmId` |
| ← net | `Failed` | `req_id`, เหตุผล (`Dns`, `Connect`, `Tls(cert error)`, `Timeout`, `TooLarge`, `Blocked`, ...) |
| ← net | `DownloadProgress` | `req_id`, byte ที่ได้, ขนาดรวมถ้ารู้ |

API ใน `resincore-net` (ฝั่ง implementation ของ message ข้างบน):

```rust
pub trait NetStore: Send {          // implement โดย resincore-browser ด้วย resincore-store
    fn load_cookies(&mut self) -> Vec<StoredCookie>;
    fn save_cookie_changes(&mut self, changes: &[CookieChange]);
    fn load_hsts(&mut self) -> Vec<HstsEntry>;
    fn save_hsts(&mut self, entry: &HstsEntry);
}
pub struct NetService { /* worker pool, cookie jar, cache, hsts */ }
impl NetService {
    pub fn new(config: NetConfig, store: Box<dyn NetStore>, cache_dir: Option<PathBuf>) -> NetService;
    pub fn submit(&self, req: FetchRequest) -> Result<ReqId, NetRefused>;
    pub fn cancel(&self, id: ReqId);
    pub fn events(&self) -> &Receiver<NetEvent>;   // Response / Chunk / End / Failed / Progress
}
```

Cache ของ HTTP เป็นไฟล์ใน `cache_dir` ที่ `resincore-net` จัดการเอง (index + body) ไม่ผ่าน `NetStore`

## 5. Shell core แบบ headless (`resincore-browser`)

```rust
pub struct Browser { /* tabs, profile, policies, compositor state */ }

pub enum ShellEvent { Resize(Size), Input(UiInput), Ime(ImeEvent), Tick(Monotonic), // Monotonic = ms ของเราเอง ไม่ใช่ std::time::Instant (สร้างใน test ได้)
                      Renderer(RendererId, FromRenderer), Net(NetEvent), Command(Command) }
pub enum ShellEffect { Redraw(DamageRect), SetCursor(Cursor), SetImeArea(Rect),
                       ClipboardWrite(String), ClipboardRead, SpawnRenderer(Site), ToRenderer(RendererId, ToRenderer),
                       Exit }

impl Browser {
    pub fn new(profile: Profile, env: &dyn Environment) -> Browser;
    pub fn handle(&mut self, ev: ShellEvent) -> Vec<ShellEffect>;
    pub fn composite(&mut self, out: &mut Canvas, damage: DamageRect);
}
```

- **Chrome วาดเอง** (tab strip, address bar, ปุ่ม back/forward/reload, หน้า New Tab, หน้า error/crash/`resincore://sandbox`) ด้วย `resincore-gfx` + `UiText` — ไม่มี renderer สำหรับหน้าของ shell
- **Input routing:** พิกัดในพื้นที่ chrome → chrome · ในพื้นที่เนื้อหา → `ToRenderer::Input` ของแท็บ active หลังแปลงพิกัด · keyboard ตาม focus (address bar หรือเนื้อหา) · shortcut ของ browser (Ctrl+T/W/L/Tab, F5, Ctrl+F, Alt+Left/Right) ถูกจับก่อนส่งลงเนื้อหา
- **`Environment`** ห่อของภายนอก (เวลา, clipboard, spawn, เครือข่าย) → test ใช้ `FakeEnvironment` ที่ deterministic
- **Test harness:** `BrowserHarness` ป้อน `ShellEvent` ตามสคริปต์ แล้วเทียบ `Canvas` หรือ state (แท็บ, URL, selection) — เป็นวิธีหลักในการรับงาน §8, §9, §15
- `apps/resincore-shell` เหลือ: แปลง event ของ `winit` → `ShellEvent`, ทำตาม `ShellEffect` (present, cursor, IME area, clipboard ผ่าน `resincore-platform`), dispatch `--type=<role>`

## 6. Layout รอบสอง

### 6.1 ขอบเขต

| เรื่อง | ระดับที่ต้องการ |
|---|---|
| Flexbox | ครบตาม CSS Flexbox L1: `flex-direction/wrap/flow`, `flex-grow/shrink/basis`, `justify-content`, `align-items/self/content`, `order`, `gap`, `min-width:auto` ของ flex item, ระบบ intrinsic size · WPT css-flexbox reftest ที่ไม่ใช้ JS ≥ 90% |
| ตาราง | table/row/cell/row-group/caption, `border-collapse` ทั้งสองแบบ, `colspan/rowspan`, auto layout แบบ CSS 2.1 §17.5.2 (ไม่ต้องตรง browser หลักทุก pixel), `table-layout: fixed`, attribute `width`/`border`/`cellpadding`/`cellspacing` แปลงเป็น style |
| Positioned | `relative`, `absolute`, `fixed` (เทียบ viewport, ไม่เลื่อนตาม scroll), `sticky` (ตาม scroll container ที่ใกล้สุด), `z-index` + stacking context (ลำดับ paint ตาม CSS 2.1 Appendix E) |
| Overflow | `visible/hidden/clip/scroll/auto` ต่อแกน, scroll container มี offset ของตัวเองใน fragment tree, paint ตัดตาม clip, wheel/keyboard เลื่อน container ที่อยู่ใต้ pointer |
| Replaced | `<img>` ขนาดจาก attribute/CSS/ขนาดจริง/`aspect-ratio`, placeholder ระหว่างรอโหลด (ไม่ทำให้ layout กระโดดเมื่อมี `width`+`height`) · control ของฟอร์ม (§9) เป็น inline-block ที่มีขนาดตามชนิด |
| Presentational attribute | `align`, `bgcolor`, `width`, `height`, `border`, `<font color/size/face>`, `<center>` — งานค้างเฟส 2 (§21) |

### 6.2 Incremental layout

- Dirty bit ต่อ box: `style_dirty`, `layout_dirty`, `children_dirty` · การแก้ข้อความใน text node ทำให้ dirty เฉพาะ inline formatting context ที่เป็นเจ้าของ แล้วไล่ขึ้นเฉพาะเมื่อขนาดของ box เปลี่ยน
- Cache ผล shaping ต่อ text run (คีย์ = ข้อความ + style ที่มีผลต่อ shaping)
- เกณฑ์: หน้า 5,000 node, แก้ข้อความ 1 node ที่ไม่เปลี่ยนความสูงบรรทัด → relayout < 2 ms (R1), deterministic gate = จำนวน box ที่ถูก layout ซ้ำ ≤ 64
- Fragment tree ต้องเท่ากันทุก bit ระหว่าง incremental กับ layout ใหม่ทั้งหมด (property test บนการแก้แบบสุ่ม)

### 6.3 การแบ่งไฟล์ (เพื่อให้ WP ไม่ชนกัน)

- **WP-L0 (เล็ก, merge ก่อน):** property ใหม่ทั้งหมดของเฟส 3 ใน `resincore-css` (ของ §6.1 + `font-family` + `text-decoration-color` + state ที่ฟอร์มต้องใช้) รวม UA rule ของตารางและ control ของฟอร์ม และ dispatch ตาม `display` ใน `flow.rs` ที่เรียก `flex::layout`/`table::layout`/`positioned::*` เป็น stub · หลัง L0 merge ไม่มี WP อื่นแก้ `resincore-css/src/generated.rs` (ทั้ง `gen css-ua` และตาราง property เขียนไฟล์นี้)
- `resincore-layout/src/{positioned,overflow,replaced,stacking}.rs` (WP-L1) · `flex/**` (WP-L2) · `table/**` (WP-L3) · `incremental.rs` + dirty bit ใน `boxtree.rs` (WP-L4)
- **Replaced box แบบกลาง:** layout รู้จักแค่ `ReplacedContent { intrinsic: Option<(Au, Au)>, ratio: Option<(u32, u32)> }` ที่ได้จาก trait `ReplacedSource` (P0 นิยาม) · `resincore-render` ตอบด้วยขนาดของรูป (IM) หรือของ control (IX) · L1 เป็นเจ้าของการ layout ของ replaced box ทุกชนิด, IX เป็นเจ้าของการวาดและพฤติกรรมของ control

## 7. รูปภาพ (`resincore-image`)

```rust
pub struct ImageInfo { pub width: u32, pub height: u32, pub format: Format, pub frames: u32 }
pub fn probe(bytes: &[u8]) -> Result<ImageInfo, ImageError>;          // อ่าน header เท่านั้น
pub fn decode(bytes: &[u8], target: Option<(u32, u32)>, limits: &Limits)
    -> Result<Bitmap, ImageError>;                                      // RGBA8 premultiplied
```

- Codec: `png`, `zune-jpeg`, `image-webp` (crate ที่แผนอนุญาต, ADR 0020) · GIF เขียนเอง (LZW + เฟรมแรก, ≈ 400 บรรทัด) — ไม่ต้องเพิ่ม crate (§23 ข้อ 1)
- **เพดาน:** ด้านละ ≤ 16,384 px, pixel รวม ≤ 64 M, byte ที่ decode แล้ว ≤ 256 MiB ต่อรูป, เวลา decode ไม่ถูกจำกัดด้วยนาฬิกา (deterministic) แต่จำกัดด้วยจำนวน pixel · เกิน = `ImageError::TooLarge` แล้วแสดง placeholder
- **ตามขนาดแสดงผล:** ถ้า codec ลดขนาดตอน decode ได้ (JPEG scale 1/2–1/8) ใช้ทันที, ไม่ได้ก็ decode แล้ว resample (box filter, ผลเท่ากันทุก OS)
- **Lazy:** decode เมื่อรูปอยู่ภายใน viewport + 1 หน้าจอ · bitmap ที่ออกนอกช่วง 2 หน้าจอถูกทิ้ง · budget ต่อแท็บ 6 MB ([ARCHITECTURE §8.2](../ARCHITECTURE.md#82-หน้า-static-เป้า--30-mb-ต่อแท็บ--private-ของ-renderer--tile-ของแท็บนั้น))
- Color: ไม่ทำ color management ในเฟส 3 (ICC/gAMA ถูกอ่านแต่ไม่ใช้) · EXIF orientation ของ JPEG ใช้ (`image-orientation: from-image`)
- Paint: `DisplayItem::Image { bitmap_id, dest, clip }` เพิ่มใน `resincore-paint`; `resincore-gfx` วาดด้วย nearest/bilinear แบบ fixed-point

## 8. การโต้ตอบ

| ความสามารถ | กติกา |
|---|---|
| Hit testing | `Page::hit_test(point) -> Option<HitResult { node, text_offset, link, cursor }>` บน fragment tree ตามลำดับ paint ย้อนกลับ, เคารพ clip ของ overflow และ `pointer-events: none` · ไม่เกิน O(จำนวน fragment ที่ตัดจุด) ต่อการเรียก ด้วย index ตามแถบแนวตั้ง |
| Link | คลิกซ้าย = `RequestNavigation(CurrentTab)` · กลาง/Ctrl = `NewTab` · URL resolve กับ base ของเอกสาร · `target=_blank` = แท็บใหม่ |
| State | `:hover`, `:active`, `:focus`, `:focus-visible`, `:checked`, `:disabled` ใน `resincore-css` · การเปลี่ยน state restyle เฉพาะ element ที่ selector อ้างถึง (bloom filter ของ pseudo-class ต่อ stylesheet) |
| Selection | ลากเลือกตาม grapheme cluster · double-click เลือกคำ (ไทยใช้ `thai_words`, ละตินใช้ UAX #29 word) · triple-click เลือก paragraph · ไม่มีวันตัดกลาง cluster ไทย · วาด highlight ใต้ข้อความ |
| Copy | ข้อความธรรมดาตามโครง block (ใช้กติกาของ `resincore-dump`: block ขึ้นบรรทัดใหม่, ตารางคั่นด้วย tab) · HTML clipboard ไม่ทำในเฟส 3 |
| Find-in-page | case-insensitive แบบ simple case fold, ไทยเทียบ code point ตรงและ match ต้องเริ่ม/จบที่ขอบ cluster · highlight ทุก match + match ปัจจุบัน · เลื่อนให้ match อยู่ในจอ |
| Keyboard | Tab/Shift+Tab ไล่ focus ตาม DOM order + `tabindex`, Space/PageUp/PageDown/Home/End/ลูกศรเลื่อนหน้า, Enter บน link = คลิก |

## 9. ฟอร์มและ IME

### 9.1 Control

`<input>` ชนิด `text`, `password`, `search`, `email`, `url`, `tel`, `number` (แค่ text ที่กรองตัวเลข), `checkbox`, `radio`, `submit`, `reset`, `button`, `hidden` · `<button>`, `<select>` (single + `multiple`), `<textarea>`, `<label>` (คลิกแล้ว focus/toggle control)

- Control ถูกวาดโดย engine ของเราเอง (ไม่ใช่ widget ของ OS) ด้วย UA stylesheet ที่เพิ่มใน `resincore-css` (`gen css-ua`) · popup ของ `<select>` วาดใน surface ของ renderer และไม่ออกนอก viewport (ข้อจำกัดที่ยอมรับในเฟส 3)
- Model การแก้ข้อความ: buffer ต่อ control (UTF-8), caret และ selection เป็น byte offset ที่อยู่บนขอบ grapheme เสมอ, undo/redo 100 ขั้น, Backspace ลบทีละ cluster (ไทย: ลบทั้ง cluster ไม่เหลือสระลอย)
- `password`: แสดงเป็น `•` ต่อ grapheme, ไม่อยู่ใน `FormState`, ไม่ถูก copy ออก

### 9.2 Submit

- Form owner ตาม HTML (`form` attribute รองรับ), submit โดย Enter ใน text field หรือปุ่ม submit, `formaction/formmethod` บนปุ่ม
- `GET`: `application/x-www-form-urlencoded` ต่อท้าย URL (แทน query เดิม) · `POST`: urlencoded body
- Encoding ตาม charset ของเอกสาร: ต้องมี encoder ใน `resincore-encoding` สำหรับ UTF-8 และ single-byte (windows-874/TIS-620 และกลุ่มเดียวกัน) · อักขระที่ encode ไม่ได้ → `&#NNNN;` ตาม spec
- ผลคือ `RequestNavigation { method, body, disposition: CurrentTab }` — browser เป็นผู้ส่ง request จริง · POST ที่ถูก reload ถามยืนยันก่อน (หน้า shell)

### 9.3 IME

- `winit::Ime::{Preedit, Commit}` → `ImeSetComposition` / `ImeCommit` · renderer วาด preedit ใต้ขีดเส้นใน control และรายงาน `ImeCaret` → shell เรียก `set_ime_cursor_area`
- ไทยพิมพ์ผ่าน layout ของ OS เป็น `Text` ปกติ (ไม่ผ่าน preedit) — test headless ครอบคลุม; IME ภาษาญี่ปุ่น/จีนบน 3 OS ตรวจด้วยมือเท่านั้น (§23 ข้อ 8)

## 10. Storage (`resincore-store`)

- **รูปแบบ:** ไฟล์ append-only ต่อ table, record = `u32 len | u32 crc32 | u8 kind | payload` (≤ 1 MiB) · เปิดไฟล์ = อ่านไล่ทั้งไฟล์สร้าง index ในหน่วยความจำ, record ท้ายที่ CRC ไม่ตรงถูกตัดทิ้ง (torn write) · compaction เมื่อ garbage > 50% และไฟล์ > 1 MiB: เขียนไฟล์ใหม่ + rename แบบ atomic
- **Table:** `history` (URL, title, เวลาเข้าล่าสุด, จำนวนครั้ง; เก็บ 90 วัน) · `bookmarks` (ต้นไม้ folder) · `session` (journal ของแท็บ: URL, session history ≤ 50 รายการต่อแท็บ, scroll, `FormState`, pinned, ลำดับ) · `cookies` (เจ้าของคือ network process) · `hsts` · `downloads` · `settings`
- **ความทนทาน:** flush ทุก record, `fsync` ไม่บ่อยกว่า 1 ครั้งต่อวินาทีและตอนปิดปกติ · test ฆ่ากลางการเขียน (ตัดไฟล์ที่ทุก byte offset) แล้วเปิดใหม่ได้เสมอ
- **Profile dir** (จาก `resincore-platform`): Windows `%LOCALAPPDATA%\ResinCore\Profile`, Linux `$XDG_DATA_HOME/resincore` (หรือ `~/.local/share/resincore`), macOS `~/Library/Application Support/ResinCore` · cache dir แยก (`%LOCALAPPDATA%\ResinCore\Cache`, `$XDG_CACHE_HOME/resincore`, `~/Library/Caches/ResinCore`) · override ด้วย `--profile <dir>` (ใช้ใน test และ benchmark)
- อ่าน history/bookmark ทั้งก้อน **หลัง** เฟรมแรก ([ARCHITECTURE §9](../ARCHITECTURE.md#9-startup-budget)) · ก่อนเฟรมแรกอ่านได้เฉพาะ `settings` + session stub ≤ 4 KiB

## 11. เครือข่ายรอบสอง

### 11.1 Public Suffix List

`xtask gen psl` สร้างตาราง static จาก `public_suffix_list.dat` (pin hash ใน `data-sources.lock`, license MPL-2.0 ของข้อมูล บันทึกใน `LICENSE.md` และ `--licenses`) · `resincore_url::registrable_domain(host)` และ `site(url) = (scheme, registrable domain)` · ใช้ร่วมกันโดย cookie, site isolation, ORB, การแสดง URL

### 11.2 Cookie

RFC 6265bis: parse `Set-Cookie` (เพดาน 4 KiB ต่อ cookie, 180 ต่อ site, 3,000 รวม), domain/path matching ด้วย PSL (ปฏิเสธ cookie ที่ domain เป็น public suffix), `Secure`, `HttpOnly`, `SameSite` ค่าเริ่มต้น `Lax`, `Max-Age`/`Expires`, prefix `__Secure-`/`__Host-` · third-party cookie ถูก partition ตาม top-level site ([ARCHITECTURE §13.3](../ARCHITECTURE.md#133-web-security)) · เจ้าของคือ network process, เก็บใน `resincore-store` table `cookies` · renderer ไม่เห็น cookie ใดเลยในเฟส 3

### 11.3 HTTP cache

RFC 9111 แบบ private cache บนดิสก์ใน cache dir: freshness (`max-age`, `Expires`, heuristic 10% ของอายุจาก `Last-Modified` ไม่เกิน 1 วัน), validation (`ETag`/`If-None-Match`, `Last-Modified`/`If-Modified-Since`, 304), `no-store`/`no-cache`/`private`, `Vary` (เก็บค่า header ที่ระบุ), เพดาน 256 MiB + LRU · cache key partition ตาม top-level site · ไฟล์ body แยกต่อ entry + index ใน `resincore-store`

### 11.4 HSTS, HTTPS-first, certificate

- HSTS แบบ dynamic (`Strict-Transport-Security` บน HTTPS ที่ cert ถูกต้องเท่านั้น, `includeSubDomains`, `max-age`) เก็บใน table `hsts` · ไม่มี preload list ในเฟส 3 (§23 ข้อ 6)
- HTTPS-first: ผู้ใช้พิมพ์ host เปล่าหรือ `http://` → ลอง `https` ก่อน, ล้มเหลวที่ระดับ TLS/connect → หน้า shell "เว็บนี้ไม่รองรับ HTTPS" พร้อมปุ่มไปต่อแบบ http (ยกเว้น host ที่มี HSTS)
- Error ของ certificate → หน้า shell ที่บอกเหตุผล · host ที่มี HSTS ไม่มีปุ่มข้าม · host อื่นข้ามได้ต่อ session และแสดงสถานะไม่ปลอดภัยใน address bar

### 11.5 ORB และ download

- ORB (เวอร์ชันพื้นฐาน): request ชนิด `Image` ที่ response เป็น HTML/JSON/XML/`text/plain` ที่ sniff แล้วไม่ใช่รูป → ตอบ renderer เป็น body ว่าง · บังคับที่ network ไม่ใช่ renderer
- Download: `Content-Disposition: attachment` หรือ MIME ที่ render ไม่ได้ → ถามผู้ใช้ (หน้า shell) แล้วเขียน `<ชื่อ>.part` → rename เมื่อเสร็จ · Windows เขียน Mark-of-the-Web (ADS `Zone.Identifier`) · ไฟล์ executable เตือนก่อนเปิด · ชื่อไฟล์ถูก sanitize (ไม่มี path separator, ชื่ออุปกรณ์ของ Windows, ความยาว ≤ 200)

### 11.6 Concurrency (ภายใต้ [ADR 0003](../decisions/0003-blocking-networking-phase-0.md))

Worker pool ของ thread แบบ blocking: สูงสุด 6 connection ต่อ host, 16 รวม, คิวของ request ที่รอเรียงตาม priority (navigation > stylesheet > font > image ที่อยู่ในจอ > อื่น) · ผลส่งกลับเป็น `NetEvent` ผ่าน channel · ยังไม่มี async runtime (§23 ข้อ 3)

## 12. IPC (`resincore-ipc`) และ `resincore-platform`

### 12.1 Wire format

ตาม [ARCHITECTURE §4.2](../ARCHITECTURE.md#42-wire-format): frame = `u32 length (≤ 1 MiB) | u16 interface | u16 message id | payload` · `Encode`/`Decode` สร้างด้วย `macro_rules!` · little-endian, ความยาวนำหน้า, ทุก collection มีเพดานใน type, ห้าม trailing byte, enum ที่ไม่รู้จัก = error · ข้อมูล > 64 KiB ส่งเป็น `ShmHandle`

### 12.2 Handshake และ build id

Build id = SHA-256 ของไฟล์ executable ที่ process กำลังรัน (อ่าน 1 ครั้งหลังเฟรมแรกแล้ว cache) · ลูกส่ง build id ของตัวเองใน `Ready`, ไม่ตรง = ปิด channel · วิธีนี้ตรวจได้ทั้ง binary ต่างกันหลังอัปเดตและ build ที่ dev สร้างใหม่ระหว่างที่ browser รัน · ลูกถูก spawn จาก path ของ image ที่ browser รันอยู่ (หลัง apply อัปเดตคือ `.old`) ตามข้อเสนอข้อ 8 ของ [auto-update §10](auto-update.md#10-คำถามเปิดและข้อเสนอ-ยังไม่ตัดสิน)

### 12.3 Validation ฝั่ง trusted

ทำตาม [ARCHITECTURE §4.3](../ARCHITECTURE.md#43-validation-ฝั่ง-trusted) ทั้ง 6 ข้อ · state machine ของแต่ละ interface เป็น type ใน `resincore-ipc` (`RendererChannelState`) ที่ browser เรียก `accept(&FromRenderer) -> Result<(), BadMessage>` ก่อนทำอะไรกับ message · bad message ใน wave A = แท็บแสดงหน้า crash และบันทึกเหตุผล (wave B = ฆ่า process)

### 12.4 Transport

`Transport` trait (`send(&Frame)`, `recv() -> Frame`, ส่ง/รับ handle) มี 2 implementation: `Loopback` (wave A, ใน process, ผ่าน encode/decode จริงทุก message) และ `OsChannel` (wave B, ใน `resincore-platform`: Windows anonymous pipe + section object, Linux `socketpair(SEQPACKET)` + `memfd` sealed + `SCM_RIGHTS`, macOS `socketpair(STREAM)` + `shm_open` ที่ unlink ทันที)

### 12.5 `resincore-platform` (wave A ทำ API + Windows, Linux/macOS ผ่าน `cargo check`)

`SharedMemory::create(len) / map() / seal_read_only()`, `ChildProcess::spawn(exe, args, handles) / kill / wait`, `ChannelPair::new()`, `profile_dir() / cache_dir() / downloads_dir()`, `Clipboard` (trait + ตัวจริงต่อ OS), `SingleInstance::acquire(profile)` (lock file + endpoint ที่รับเฉพาะคำสั่ง "เปิด URL")

## 13. Multi-process (wave B)

รายละเอียดเติมเมื่อเริ่ม wave B (2026-12-07) · `Browser` เป็น state machine อยู่แล้ว (`ShellEvent` เข้า → `ShellEffect` ออก, §5) งานของ MP คือ **runtime** ที่ทำ effect ด้วย process จริง โดยไม่เปลี่ยนตรรกะของ `Browser` นอกจากส่วนเลือก renderer

1. บทบาท: `resincore --type=renderer --channel=<handle>` และ `--type=net --channel=<handle>` · ไม่มีหน้าต่าง, ไม่ init `winit`
2. Spawn หลังเฟรมแรก: network ก่อน แล้ว renderer สำรอง 1 ตัว (lazy ทั้งหมด, budget 4 MB)
3. Navigation: browser ตัดสิน renderer ตาม site ([ARCHITECTURE §3.3](../ARCHITECTURE.md#33-นโยบายจำนวน-renderer-และ-site-isolation)), lock renderer กับ site, ส่ง `Navigate` · `RequestNavigation` ข้าม site = browser สลับ renderer
4. Crash: renderer ตาย → แท็บของ site นั้นแสดงหน้า crash + ปุ่ม reload, แท็บอื่นไม่กระทบ · network ตาย → restart ภายใน < 1 วินาที, request ที่ค้าง fail แบบ retry ได้
5. Tile ผ่าน shared memory ที่ browser จอง (`TileId` = index ในตารางของ channel) · compositor thread ใน browser process blit tile โดยไม่รอ UI thread
6. Test: ฆ่า renderer ด้วยมือ (`ChildProcess::kill`) ใน test ของ CI → แท็บ crash, อีกแท็บยัง render ได้ · ฆ่า network → request ถัดไปสำเร็จภายใน 1 วินาที

### 13.1 Runtime (สัญญาที่ P1 วางไว้)

```rust
// crates/resincore-browser/src/runtime.rs
pub trait Runtime {
    /// ทำ effect ที่เป็นของ renderer/network (`SpawnRenderer`, `ToRenderer`, `CloseRenderer`, `ToNet`)
    /// effect อื่น (หน้าต่าง, clipboard, title, exit) คืนให้ผู้เรียกทำเอง
    fn run(&mut self, effect: ShellEffect) -> Option<ShellEffect>;
    /// event ที่มาถึงแล้ว (message จาก renderer/net, `RendererGone`, `NetRestarted`) ไม่ block
    fn poll(&mut self, out: &mut Vec<ShellEvent>);
    /// เรียกจาก thread อื่นเมื่อมี event ใหม่ (window adapter ใส่ `EventLoopProxy` ของ winit)
    fn set_waker(&mut self, waker: Box<dyn Fn() + Send>);
}
```

- `InProcessRuntime` (SH): renderer ใน thread ผ่าน `Loopback` + codec, `NetService` ใน process เดียวกัน — ใช้ตอนพัฒนาหน้าต่างและเป็นทางสำรองด้วย `--single-process`
- `ProcessRuntime` (MP): process จริง, transport บน `OsPipe` (thread อ่านต่อ channel ส่ง frame เข้าคิว) · tile: MP เปลี่ยน `resincore_browser::SharedMemory` (ที่ `Browser::composite` อ่าน) ให้ใช้ `resincore_platform::SharedMemory` ข้าง ๆ แบบในหน่วยความจำ
- `ShellEvent` ใหม่: `RendererGone(RendererId)` (process ตาย/ปิด channel → แท็บที่ใช้ renderer นั้นเป็น `TabContent::Crashed`) และ `NetRestarted` (request ที่ค้างทั้งหมด fail ด้วยเหตุผลที่ retry ได้)

### 13.2 บทบาทและการ spawn

- `resincore --type=renderer --channel=<pipe> --shm=<tiles>` / `--type=net --channel=<pipe>` · dispatch อยู่ต้น `main` ก่อนทุกอย่าง (ไม่แตะ `winit`, ไม่อ่าน profile) ใน `apps/resincore-shell/src/role.rs`
- ลำดับในลูก: เปิด channel → handshake (build id ตรงกันเท่านั้น, §12.2) → `resincore_sandbox::lockdown(role)` → ส่ง `Ready` พร้อมระดับ sandbox → รอ `Navigate` · lockdown ล้ม = ออกด้วย exit code เฉพาะ ไม่รับเนื้อหา (มี `--no-sandbox` สำหรับ debug เท่านั้น แสดงแถบเตือนสีแดง)
- Browser ส่ง `resincore_sandbox::prepare_spawn(&mut Command, role)` ก่อน spawn ทุกครั้ง (AppContainer/Job/low IL บน Windows ต้องใส่ตอน spawn)
- เลือก renderer: 1 renderer ต่อ site (`resincore_url::site`) · แท็บ site เดียวกันใช้ร่วมกัน · `about:`/`resincore:` ใช้ renderer ของตัวเอง · ข้าม site = สลับ renderer · เพดาน renderer ชั่วคราว 12 ตัว (ถึงเพดานแล้วแชร์ได้เฉพาะ site ที่ไม่มี cookie) — ตัวเลขผูกกับ RAM ใน wave C
- Renderer สำรอง 1 ตัว spawn หลังเฟรมแรก, ไม่ lock site จนกว่าได้ navigation แรก
- Tile: browser จองตามขนาดหน้าต่าง (แถวและคอลัมน์ที่เห็น + ขอบ 1 แถว/คอลัมน์) ไม่ใช่เต็มเพดานอย่างตอนนี้ · MP ขยับเพดาน protocol `MAX_TILES` 64 → 192 (ชั่วคราว — พอสำหรับ 3840×2160 ที่ไม่ตรงขอบ tile) พร้อมกับการจองตามขนาด เพราะการจองเต็มเพดาน 192 = 48 MiB ต่อ renderer

## 14. Sandbox (wave B)

### 14.1 ขอบเขต

ตาม [ARCHITECTURE §5](../ARCHITECTURE.md#5-sandbox-ราย-os) · renderer lockdown ก่อนรับ `Navigate` แรก, ล้ม = ไม่รับเนื้อหา (fail closed) · `resincore://sandbox` แสดงระดับจริงต่อ process · ชุด escape test (`resincore --type=renderer --sandbox-selftest`) พยายามเปิดไฟล์, socket, spawn process, เขียน registry/keychain แล้วต้องล้มทุกข้อ และ **assert ระดับ sandbox ที่ได้** (ไม่ข้ามเงียบ ๆ เมื่อ OS ให้ไม่ได้)

### 14.2 Single binary กับ win32k lockdown (ผล spike ระหว่างเขียนเอกสาร)

`resincore.exe` (release ของเฟส 2) import แบบ static: `user32`, `gdi32`, `imm32`, `uxtheme`, `dwmapi`, `shell32`, `ole32`, `ws2_32`, `bcryptprimitives`, `ntdll`, `kernel32` · `user32`/`gdi32` ถูกโหลดตั้งแต่ process เริ่ม จึงเปิด win32k lockdown ใน renderer ที่มาจาก binary เดียวกันไม่ได้ตรง ๆ ทางเลือก:

| ทางเลือก | ผล | ราคา |
|---|---|---|
| (ก) `/DELAYLOAD` สำหรับ DLL ของ UI + ตรวจว่าบทบาท renderer ไม่เรียกฟังก์ชันใดของมัน, เปิด lockdown ด้วย attribute ตอน spawn | ได้ lockdown เต็ม, ยัง binary เดียว | ต้อง spike: `windows-sys` รุ่นใหม่ใช้ `raw-dylib` ซึ่งอาจไม่เข้ากับ `/DELAYLOAD` |
| (ข) binary แยกสำหรับ renderer | ได้ lockdown เต็ม | ขัด ADR 0008 (binary เดียว) และเพิ่มขนาดดาวน์โหลด |
| (ค) เฟส 3 ไม่มี win32k lockdown (AppContainer + Job + low IL + mitigation อื่น) แสดงเป็น "ลดระดับ" | ทำได้ทันที | ผิวโจมตี win32k ยังเปิด |

ข้อเสนอ: spike (ก) ใน wave B, ถ้าไม่ได้ใช้ (ค) แล้วเปิดเป็นคำถามใน §23 ข้อ 7 · การย้าย `present` ออกจาก `resincore-gfx` ไม่เปลี่ยนตาราง import ของ binary เดียว จึงช่วยเฉพาะ (ข) และขัด ADR 0016 ข้อ 2 — ไม่ทำในเฟส 3 เว้นแต่เลือก (ข) (และต้องแก้ ADR 0016)

### 14.3 CI runner

ก่อนเขียน sandbox จริง P0 เพิ่ม job `sandbox-probe` ใน CI ที่พิมพ์สิ่งที่ runner อนุญาต (unprivileged user namespace, Landlock ABI, seccomp, `sandbox_init`, AppContainer) · ผลกำหนดระดับที่ escape test ของแต่ละ OS ต้อง assert · Ubuntu 24.04+ อาจปิด user namespace ผ่าน AppArmor → ระดับ "seccomp + Landlock" เป็นค่าที่ยอมรับบน runner นั้น

## 15. Browser shell (wave B)

แบ่งเป็นสอง WP: **SH** หน้าต่าง (winit adapter, compositor, IME, clipboard จริง) และ **SF** ความสามารถของ shell ใน `resincore-browser` (ทำหลัง MP merge เพราะแก้ `browser.rs` ไฟล์เดียวกัน)

SH: `apps/resincore-shell/src/window/**` แปลง event ของ winit เป็น `ShellEvent` (รวม `Ime::Preedit/Commit` → `ImeEvent`, `SetImeArea` → `set_ime_cursor_area`), ทำ `ShellEffect` ของหน้าต่าง, วาดด้วย `Browser::composite` ลง `resincore-gfx` present เฉพาะ damage, `resincore open <url>` เปิด browser เต็มแทนหน้าต่างหน้าเดียวของเฟส 2 (`resincore view <file>` เก็บพฤติกรรมเดิมไว้สำหรับ test) · test อัตโนมัติ: การแปลง event (ตารางของ key/IME/mouse → `ShellEvent`) เป็น unit test ไม่เปิดหน้าต่าง · การเปิดหน้าต่างจริงและ IME บน 3 OS เป็นรายการที่คนตรวจ

SF: แท็บ (เปิด/ปิด/ย้ายด้วยการลาก/pin), address bar (พิมพ์ URL หรือคำค้น → ข้อความที่ไม่ใช่ URL ไปที่ search engine ที่ผู้ใช้เลือกใน `resincore://settings` ([ADR 0037](../decisions/0037-search-engine-choice.md)); ค่าเริ่มต้นคือไม่มี engine: ถามว่าจะเปิดเป็น `https://<ข้อความ>` หรือไม่), back/forward/reload/stop, history (หน้า `resincore://history` + เติมคำใน address bar), bookmark (ดาวใน address bar + หน้า `resincore://bookmarks`), download (แถบล่าง + `resincore://downloads`), session restore จาก journal (ฆ่า browser process แล้วเปิดใหม่ได้แท็บครบ, แท็บที่ไม่ active เป็น discarded), หน้า error (network, certificate, crash, HTTPS-first), แถบ "มีอัปเดต" + "restart เพื่อเสร็จสิ้นการอัปเดต" จาก `resincore-update` (ตรวจ ≤ 1 ครั้ง/24 ชม. หลังเฟรมแรก) · ทั้งหมดอยู่ใน `resincore-browser` และทดสอบผ่าน harness (§5)

## 16. Tab lifecycle และ memory pressure (wave C)

ตาม [ARCHITECTURE §8.3–§8.4](../ARCHITECTURE.md#83-กลไกบังคับ-budget): `active → background → frozen → discarded` · discard ไม่ทำกับแท็บ pinned, มีฟอร์มที่กรอกค้าง, กำลัง download · memory pressure: browser รวมแรมทุก process แล้วส่ง `SetLifecycle`/สัญญาณทิ้ง cache · เกณฑ์ 20 แท็บ (static-10 ×2) รวม < 250 MB

รายละเอียดของ **WP-LC** (เติม 2026-12-07 ก่อนเริ่มตาม §20.4) อยู่ใน §16.1–§16.7 · WP-BN เขียนส่วนของตัวเองแยก

### 16.1 สถานะของแท็บ

สถานะอยู่ใน `Browser` ต่อแท็บ (`Tab::lifecycle` + เวลาที่ถูกซ่อนล่าสุด) และส่งถึง renderer ด้วย `ToRenderer::SetLifecycle` ที่มีอยู่แล้ว (protocol ไม่เปลี่ยน) · discarded ใช้ `TabContent::Discarded` ของ session restore (WP-SF) ซ้ำ

| สถานะ | เข้าเมื่อ | Browser ทำ | Renderer ทำ |
|---|---|---|---|
| active | แท็บถูกเลือก | ส่ง `SetLifecycle(Active)` · ขอ frame | วาด tile, ขอรูปที่ถูกทิ้งไปตอน frozen ใหม่ |
| background | แท็บอื่นถูกเลือก (ทันที) | ส่ง `SetLifecycle(Background)` · จำเวลาที่ซ่อน | ไม่วาด tile (มีแล้วจาก WP-BR) |
| frozen | background นาน ≥ `FREEZE_AFTER_MS` (5 นาที, วัดด้วย `Tick`) **หรือ** memory pressure ≥ moderate (ทุกแท็บ background ทันที) | ส่ง `SetLifecycle(Frozen)` · คืน tile ที่ถืออยู่ด้วย `TilesReleased` และลืมตารางของแท็บ | **ทิ้ง cache** (นี่คือ "สัญญาณทิ้ง cache" — ไม่มี message ใหม่): shaping cache, glyph cache ของ rasterizer, รูปที่ decode แล้ว (เก็บขนาด natural ไว้ layout ไม่ขยับ, กลับเป็น `Pending` เพื่อขอใหม่เมื่อ thaw), ตาราง tile ที่ส่งไปแล้ว · ไม่ขอ resource ใหม่และไม่ส่ง frame จนกว่าจะ active/background |
| discarded | memory pressure ระดับ critical หรือถึงเพดาน renderer (§16.5) และแท็บผ่านกฎ §16.2 | ปิด channel ของ renderer (`Shutdown` + `CloseRenderer`; process จบเมื่อ channel สุดท้ายปิด) · `TabContent::Discarded` · เก็บ URL, title, session history (ตำแหน่ง scroll และฟอร์มไม่เก็บ — journal ยังไม่เก็บ ตาม §24 SF) | — |

กลับจาก frozen: แท็บที่ถูกเลือกได้ `SetLifecycle(Active)` (ขอรูปใหม่ แล้ววาด) · กลับจาก discarded: เลือกแท็บแล้ว reload จาก history (ทางเดียวกับแท็บที่กู้จาก journal) · แท็บที่ไม่มี renderer (new tab, `about:blank`, หน้า `resincore://`, error, crash) ไม่มีสถานะให้เปลี่ยน

### 16.2 กฎห้าม discard

แท็บถูก discard ได้เมื่อ **ทุกข้อ** จริง: ไม่ใช่แท็บ active · ไม่ pin · ไม่มีฟอร์มที่กรอกค้าง — `form_state` ว่าง (browser ได้ `FormState` เมื่อผู้ใช้แก้ control เท่านั้น และ journal ยังไม่เก็บฟอร์ม จึงถือว่ากู้ไม่ได้; ล้างเมื่อ commit เอกสารใหม่) · ไม่มี download ที่ยังวิ่งอยู่ซึ่งเริ่มจากแท็บนั้น (`Download::tab`) · ไม่มี navigation ค้าง · แสดง `TabContent::Page` และมี renderer · ลำดับ: แท็บที่ถูกซ่อนนานที่สุดก่อน (เวลาที่ถูกซ่อนล่าสุดน้อยที่สุด) · เสียง/upload ยังไม่มีในเฟส 3

### 16.3 การวัดแรม

`resincore-platform::memory` (ส่วน OS อยู่ใน `ffi` ตาม ADR 0011 C.3):

| OS | แรมของ process (`private_bytes`) | แรมของเครื่อง (`physical_memory`) |
|---|---|---|
| Windows | `K32GetProcessMemoryInfo` + `PROCESS_MEMORY_COUNTERS_EX2::PrivateWorkingSetSize` (ตรง ADR 0012) · Windows ที่ไม่รู้จัก EX2 → `PROCESS_MEMORY_COUNTERS_EX::PrivateUsage` | `GlobalMemoryStatusEx` |
| Linux | `/proc/<pid>/statm`: (resident − shared) × page size (ไม่ต้อง `unsafe`; page size จาก `sysconf` ใน `ffi`) | `/proc/meminfo` `MemTotal` |
| macOS | `proc_pid_rusage(RUSAGE_INFO_V2)::ri_phys_footprint` (ตรง ADR 0012 · `task_info` ของ process อื่นต้องมี task port จาก `task_for_pid` ซึ่งต้องมี entitlement จึงไม่ใช้) | `sysctlbyname("hw.memsize")` |

feature ใหม่ของ `windows-sys`: `Win32_System_ProcessStatus`, `Win32_System_SystemInformation` (บันทึกใน ADR 0020)

ตัววัดทั้งสามไม่นับ page ของ section ที่แชร์ (tile) จึงบวก tile เองครั้งเดียว: slot ที่ถูกจองใน `TilePools` × `TILE_BYTES` (ADR 0012: shared memory ที่เราสร้างนับครั้งเดียว) · slot ที่ grant ให้ channel แล้วอยู่กับ channel จนปิด — freeze คืน tile ให้ renderer (`TilesReleased`) แต่ไม่คืน slot ให้ section จึงไม่ลดตัวเลข tile (ต้องมี message ถอน grant — เปิดไว้ใน §24 LC)

Runtime วัดทุก `MEMORY_SAMPLE_INTERVAL` (10 วินาที) ใน `Runtime::poll` แล้วส่ง `ShellEvent::Memory(MemoryReport)` (event ใหม่ของ `resincore-browser`, ไม่ใช่ IPC): แรมของ browser process, network process, แต่ละ renderer process (พร้อม channel ที่อยู่ในนั้น) และ tile · แหล่งตัวเลขเป็น trait `MemorySource` (ของจริง = `resincore-platform`, test ใช้ของปลอม) · `InProcessRuntime` วัดเมื่อขอด้วย `memory_source` เท่านั้น (`resincore open --single-process` ขอ; test เดิมไม่ได้ event ใหม่) และรายงานเฉพาะ browser process · หน้าต่างตื่นทุก 10 วินาทีเมื่อ idle เพื่อส่ง `Tick` (ขับทั้งการวัดและตัวจับเวลา freeze)

### 16.4 เกณฑ์ (`MemoryPolicy`, ผูกกับแรมของเครื่อง)

`Environment::physical_memory()` (method ใหม่ default `None`) → `MemoryPolicy::for_ram`:

- เพดาน renderer process = clamp(RAM GiB × 3 / 2, 4, 32) → 4 GB = 6, **8 GB = 12** (ARCHITECTURE §3.3), 16 GB = 24 · ไม่รู้แรม = 12
- moderate = RAM / 8 (อย่างน้อย 256 MiB) · critical = RAM / 4 (อย่างน้อย 512 MiB) → 8 GB: 1 GiB / 2 GiB
- ทุก `Memory` report: รวม < moderate → ไม่ทำอะไร (มีแค่ freeze ตามเวลา) · ≥ moderate → freeze ทุกแท็บ background · ≥ critical → freeze ทุกแท็บ background แล้ว discard แท็บที่ผ่าน §16.2 และถูกซ่อนนานที่สุด **1 แท็บต่อ report** (report ถัดไปตัดสินใหม่จากตัวเลขหลัง discard จึงไม่ discard เกินจำเป็น)

### 16.5 เพดาน renderer (บังคับจริง)

`Browser` นับ **กลุ่ม process**: `Channel::group` (ปกติ = site ของมัน · ถ้าแชร์ = กลุ่มของ host) · จำนวน renderer process = จำนวนกลุ่มที่ต่างกัน (ทั้ง in-process และ process จริง: `TilePools::attach` ใช้ชื่อกลุ่มแทน site) · channel ใหม่ที่ต้องการกลุ่มใหม่เมื่อมีกลุ่มเท่าเพดานแล้ว:

1. **discard ก่อน:** เลือกกลุ่มที่ทุกแท็บในกลุ่มผ่าน §16.2 และแท็บที่ใช้ล่าสุดในกลุ่มเก่าที่สุด → discard ทุกแท็บของกลุ่มนั้น (process จบ)
2. **แล้วจึงแชร์:** ถ้า site ใหม่รู้แล้วว่าไม่มี cookie → เข้ากลุ่มที่ทุก site ในกลุ่มไม่มี cookie (กลุ่มที่มี channel น้อยที่สุด) · Hello ยัง lock channel กับ site ของมันเอง
3. ไม่ได้ทั้งสองข้อ (site มี cookie หรือยังไม่รู้, และไม่มีกลุ่มที่ discard ได้): ได้ process ใหม่ **เกินเพดาน** และนับไว้ใน `Browser::renderer_cap_exceeded` — site ที่ login ไม่ถูกแชร์ ([ARCHITECTURE §3.3](../ARCHITECTURE.md#33-นโยบายจำนวน-renderer-และ-site-isolation))

สถานะ cookie: message ใหม่แบบ additive `FromNet::SiteCookies { req, has_cookies }` (id 7) ที่ network process ส่งก่อน `Response` ของ request ชนิด `Document`: jar มี cookie ที่จะส่งไปกับ URL สุดท้าย (หลังรับ `Set-Cookie` ของ response นี้แล้ว) หรือไม่ · browser จำต่อ site (`true` ติดถาวรจนปิด browser, ตารางไม่เกิน 1,024 site — เกินแล้ว site ใหม่ถือว่ามี cookie) · ไม่มี message (FakeNet, network รุ่นเก่า) = ไม่รู้ = ถือว่ามี cookie · การ spawn ล่วงหน้าตอน `navigate` (ก่อนได้ response) ทำเฉพาะเมื่อยังไม่ถึงเพดาน มิฉะนั้นรอ `start_document` ที่รู้สถานะ cookie แล้ว · site ที่แชร์อยู่แล้วกลายเป็นมี cookie → เอกสารถัดไปของมันได้กลุ่มใหม่ · `ProcessRuntime` เก็บ renderer สำรองเฉพาะเมื่อจำนวน process < เพดาน (`TilePools::process_cap`)

### 16.6 WP-LC

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **LC** | Tab lifecycle + memory pressure | `resincore-platform/src/{memory.rs,ffi/**}` (วัดแรม), `resincore-browser/src/lifecycle.rs` (ใหม่: `MemoryPolicy`, `MemoryReport`, `MemorySource`, การเลือกแท็บ/กลุ่ม), ส่วน lifecycle + เพดานใน `browser.rs` (`activate`, `spawn`, `tick`, handler ของ `Memory`/`SiteCookies`), `runtime/{process.rs,in_process.rs}` (การวัด), `memory.rs` (กลุ่ม + เพดานใน `TilePools`), การทิ้ง cache ใน `resincore-render/src/host.rs` (+ `ImageState::drop_decoded` ใน `images.rs`), `FromNet::SiteCookies` ใน `resincore-ipc/src/net.rs` + `resincore-net/src/service.rs`, ตัวตื่น 10 วินาทีใน `apps/resincore-shell/src/window/mod.rs`, `apps/resincore-shell/tests/memory.rs` | wave B merge | M |

### 16.7 Acceptance ของ WP-LC

| ต้องผ่าน |
|---|
| unit/harness test ต่อกฎ (ใช้ `MemoryReport` ปลอม): สลับแท็บ → `Background`/`Active` · background ≥ 5 นาที → `Frozen` + tile ถูกคืน · moderate → ทุกแท็บ background `Frozen` · critical → discard แท็บที่ซ่อนนานที่สุด 1 แท็บต่อ report · ไม่ discard แท็บ active / pinned / มี `form_state` / มี download วิ่ง / กำลังโหลด · แท็บ discarded กลับมาโหลดใหม่เมื่อเลือก · เพดานจาก RAM (4/8/16 GB, ไม่รู้) · ถึงเพดาน → discard กลุ่มที่เก่าที่สุดก่อน → แชร์เฉพาะ site ไม่มี cookie → site มี cookie ไม่ถูกแชร์ (เกินเพดาน) · `TilePools` ไม่สร้างตัวสำรองเมื่อถึงเพดาน |
| renderer: `Frozen` ทิ้ง shaping/glyph cache และรูป (`decoded_bytes` = 0), ไม่วาดและไม่ขอ resource; กลับ `Active` ขอรูปใหม่แล้ววาดได้ภาพเดิม |
| network: `SiteCookies` ส่งก่อน `Response` ของเอกสารเท่านั้น, ถูกต้องทั้ง site ที่มีและไม่มี cookie; codec round-trip + fuzz corpus |
| platform: วัดแรมของตัวเองและของ process ลูกได้ค่า > 0 บน 3 OS (CI), แรมของเครื่อง > 0; pid ที่ตายแล้วคืน error ไม่ panic |
| เป้า (process จริงบน CI 3 OS, `apps/resincore-shell/tests/memory.rs`, พิมพ์ตัวเลขใน log): `mem.blank_total` < 50 MB (browser + network + renderer ที่แสดงเอกสารเปล่า + ตัวสำรอง) · `mem.static10_tab_mean` < 30 MB (ส่วนของ renderer ต่อแท็บ: แรมของ renderer process ที่เพิ่มขึ้นต่อแท็บ + tile ของแท็บ) · `mem.tabs20_total` < 250 MB (static-10 ×2 = 20 แท็บ, หลัง freeze) — หน้ามาจาก loopback server ในไฟล์ test (`file:` ถูก network process บล็อก) จึงเป็น site เดียว = renderer process เดียว; บรรทัด `mem.tabs20_one_site_each` ประมาณกรณี process ละหน้า · ตัวเลขทางการเป็นของ R1 + release build (WP-BN เติม `benches/budgets.toml`) |

## 17. การวัดและ gate

เพิ่มใน `benches/budgets.toml` และ `xtask bench` (ค่า R1 คือเป้า, CI ใช้ 2× สำหรับ wall-clock แบบเดียวกับเฟส 2):

| Metric | ชนิด | เป้า (R1) | หมายเหตุ |
|---|---|---|---|
| `layout.incremental_text_ms` | wall | < 2 ms | หน้า 5,000 node, แก้ 1 text node |
| `layout.incremental_boxes` | det | ≤ 64 | box ที่ layout ซ้ำในกรณีเดียวกัน |
| `layout.flex_static_ms` | wall | < 30 ms | หน้าทดสอบ flex ที่ commit ไว้ |
| `image.decode_mpx_ms` | wall | < 15 ms/Mpx | JPEG/PNG/WebP เฉลี่ย |
| `ipc.roundtrip_us` | wall | < 50 µs | ข้าม process ผ่าน OS pipe (WP-BN, §20.8); แบบ loopback ใน thread เดียวคือ `ipc.roundtrip_loopback_us` |
| `ipc.frame_alloc` | det | 0 | encode/decode message ขนาดคงที่ไม่ allocate |
| `store.open_10k_history_ms` | wall | < 20 ms | หลังเฟรมแรก |
| `startup.first_frame_cold_ms` / `_warm_ms` | wall | < 300 / < 100 | process ลูก spawn หลังเฟรมแรก (wave B) |
| `mem.blank_total` | budget | < 50 MB | รวมทุก process ([ADR 0012](../decisions/0012-measurement-definitions.md)) |
| `mem.static10_tab_mean` | budget | < 30 MB | ส่วนของ renderer ต่อแท็บ |
| `mem.tabs20_total` | budget | < 250 MB | wave C |
| `binary.size` | det | < 12 MB | วัดจาก Linux (§3 ข้อ 4) · gate ย้ายจาก 9 MiB เป็น 12 MiB (12,582,912 B) ใน P0 เพราะ codec ของรูปเข้ามาใน wave A · แต่ละ WP รายงานส่วนที่เพิ่มบน Linux |

## 18. Fuzz target และเพดาน

เพิ่มใน `fuzz/` และ matrix ของ CI (P0 วาง stub ทุกตัว): `image_png`, `image_jpeg`, `image_webp`, `image_gif` (ผ่าน `resincore-image::decode` พร้อมเพดาน) · `ipc_renderer` (decode + `RendererChannelState::accept` ทุกลำดับ), `ipc_net` · `store_records` (เปิดไฟล์ที่ byte มั่ว) · `cookie_parse`, `cache_headers`, `hsts_header` · `form_encode` (encode ด้วย charset ต่าง ๆ) · `layout_tree` เดิมถูกขยายให้สร้าง flex/table/positioned/overflow

## 19. ข้อมูลทดสอบ

ต้องอ่านไฟล์ LICENSE จริงก่อน commit ทุกชุด (กติกาเดียวกับ [ADR 0019](../decisions/0019-phase-2-test-data.md)) และบันทึกใน ADR 0022:

- WPT `css/css-flexbox` reftest ที่ไม่ใช้ JS (BSD-3-Clause) — vendor เฉพาะไฟล์ที่ใช้ + MANIFEST.sha256
- WPT `css/css-tables`, `css/css-position`, `css/css-overflow` บางส่วนสำหรับ L1/L3
- PngSuite (ตรวจ license), ชุดตัวอย่าง JPEG/WebP/GIF ขนาดเล็กที่ license ชัด (หรือสร้างเองด้วย xtask)
- `public_suffix_list.dat` ผ่าน `data-sources.lock` (§11.1)
- หน้าฟอร์มและหน้า interaction ที่เขียนเองสำหรับ harness (§5)

## 20. Work package

### 20.1 P0 (ผู้ประสานทำเอง ก่อนแตกงาน)

1. ADR: **0020** dependency ของเฟส 3 (`windows-sys`, `libc`, `png`, `zune-jpeg`, `image-webp` — version, license, transitive, ขนาด) · **0021** สัญญา browser ↔ renderer และ shell core แบบ headless (§4–§5) · **0022** ข้อมูลทดสอบของเฟส 3 · แก้ ADR 0011 ข้อ C.2 ว่า `resincore-ipc` เป็น forbid
2. Crate เปล่าที่ compile ได้: `resincore-ipc`, `resincore-platform`, `resincore-image`, `resincore-store`, `resincore-browser` (+ `resincore-sandbox` แบบ stub) พร้อม lint, สมาชิก workspace
3. ใน `resincore-ipc`: type ของ §4.1–§4.2 (message, `InputEvent`, `Key`, `Modifiers`, `TileId`, `ReqId`, `BodyId`, `NavId`) แบบที่ compile ได้ + `Encode`/`Decode` trait (ยังไม่ต้องครบทุก type) เพื่อให้ wave A เขียนตามได้
4. ไฟล์ที่ชนกันง่ายแก้โดยผู้ประสานเท่านั้น: `.github/workflows/ci.yml` (fuzz matrix ของ §18, job `sandbox-probe`, `cargo check` ของ target Linux/macOS สำหรับ crate ที่แตะ OS, binary gate 12 MiB), `benches/budgets.toml` (`binary.size`; key อื่นของ §17 เพิ่มโดย WP ที่วัดมัน เพราะ budget ที่ไม่มีผลวัดทำให้ `bench` ล้ม), `xtask/src/main.rs` (`MAX_BINARY_BYTES`), `deny.toml`, `fuzz/Cargo.toml` (stub ทุก target)
5. Stub ใน crate ที่มีอยู่ เพื่อไม่ให้สอง WP แก้ไฟล์กลางเดียวกัน:
   - `resincore-render/src/page.rs`: signature ของ method ใหม่ทั้งหมด (`hit_test`, `handle_input -> Vec<PageOutput>`, `selection_text`, `find`, `resource_arrived`, `set_lifecycle`, `ime_*`) ที่ส่งต่อไป module ของแต่ละ WP (`hit.rs`, `selection.rs`, `find.rs`, `forms.rs`, `edit.rs`, `images.rs`, `host.rs`) ซึ่ง P0 สร้างเป็น stub ที่คืนค่าว่าง · enum `PageOutput` (navigation request, cursor, title, IME caret, ...)
   - `resincore-paint::Item`: variant ใหม่ `Image`, `PushStackingContext`/`PopStackingContext`, `PushScroll`/`PopScroll`, `SelectionHighlight`, `Caret` พร้อม encode/decode/validate — `resincore-gfx` วาดแบบชั่วคราว (scroll = clip ไม่เลื่อน, stacking/รูป = ไม่ทำอะไร) จนกว่า WP เจ้าของจะทำ · control ของฟอร์มวาดด้วย item เดิม (`FillRect`/`Border`/`Glyphs`)
   - `resincore-layout`: trait `ReplacedSource` + `ReplacedContent` (§6.3), ไฟล์ module เปล่าของ L1–L4
   - บรรทัด `mod` ใน `lib.rs` ของ crate ที่มีอยู่ที่ WP จะเพิ่ม module (`resincore-net`, `resincore-url`, `resincore-encoding`, `resincore-text`)
   - dispatch `xtask gen psl` (stub), ไดเรกทอรี vendor ใหม่ใน `xtask/src/vendor.rs` + `.gitattributes` + รายการใน `data-sources.lock` ของ §19
6. `rustup target add x86_64-unknown-linux-gnu aarch64-apple-darwin` ในเครื่องผู้ประสาน และคำสั่ง check ใน `cargo xtask ci` (เฉพาะ crate ที่แตะ OS)

### 20.2 Wave A (in-process, ทำพร้อมกัน)

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **L0** | Property ของเฟส 3 + dispatch | `crates/resincore-css/**` ยกเว้น `selector.rs`, `xtask/src/gen/css_ua.rs`, dispatch ใน `resincore-layout/src/flow.rs`, การแปลง presentational attribute เป็น style | P0 | S |
| **L1** | Positioned + overflow + replaced + stacking | `resincore-layout/src/{positioned,overflow,replaced,stacking}.rs`, `resincore-paint` (clip, scroll, stacking), WPT position/overflow | L0 | L |
| **FT** | `font-family` + Ahem + ตัวหนา/เอียงสังเคราะห์ + สี decoration | การเลือกฟอนต์ใน `resincore-text/src/font/**` และ `resincore-render/src/fonts.rs`, การวาดสังเคราะห์ใน `resincore-gfx/src/glyph.rs`, Ahem vendored | L0 | M |
| **L2** | Flexbox | `resincore-layout/src/flex/**`, WPT css-flexbox | L0 (+ FT สำหรับ reftest ที่ใช้ Ahem) | L |
| **L3** | ตาราง | `resincore-layout/src/table/**`, WPT css-tables | L0 | M |
| **L4** | Incremental layout | `resincore-layout/src/incremental.rs`, dirty bit ใน `boxtree.rs`, shaping cache | L2, L3 | M |
| **IM** | `resincore-image` + การวาดรูป | `crates/resincore-image/**`, `resincore-render/src/images.rs` (`ImageState` เป็น `resincore_gfx::ImageSource`), arm `Item::Image` ใน `resincore-gfx/src/raster.rs` + `resincore-gfx/src/image.rs`, fuzz `image_*`, ADR 0020 ส่วน codec | P0 | M |
| **IX** | การโต้ตอบ + ฟอร์ม | `resincore-render/src/interact/**` (`hit`, `input`, `selection`, `find`, `forms`, `edit`), pseudo-class state ใน `resincore-css/src/selector.rs`, encoder ใน `resincore-encoding/src/encoder.rs`, word boundary แบบ UAX #29 ใน `resincore-text/src/segment/word.rs` · ไม่แตะ `resincore-gfx` (P0 วาด `SelectionHighlight`/`Caret` แล้ว; control วาดด้วย item เดิม) | P0 (ขนาด control ผ่าน `ReplacedSource`; UA style ของ control มาจาก L0) | L |
| **ST** | `resincore-store` | `crates/resincore-store/**`, fuzz `store_records` | P0 | M |
| **NE** | เครือข่ายรอบสอง | `resincore-net/src/{cookie,cache,hsts,orb,download,service}.rs` (`NetService`, `NetStore` ของ §4.5), PSL ใน `resincore-url` + `xtask/src/gen/psl.rs`, fuzz `cookie_parse`/`cache_headers`/`hsts_header` | P0 | L |
| **IP** | `resincore-ipc` ครบ | `crates/resincore-ipc/**` (codec ทุก message, state machine, `Loopback`), fuzz `ipc_*`, bench `ipc.*` | P0 | M |
| **PL** | `resincore-platform` | `crates/resincore-platform/**` (Windows จริง; Linux/macOS ผ่าน `cargo check`) | P0 | M |
| **BR** | Shell core แบบ headless | `crates/resincore-browser/**`, ฝั่ง renderer ของสัญญาใน `resincore-render/src/host.rs`, การย้าย `Resources` ของ shell ไปหลัง browser, `NetStore` บน `resincore-store` (เมื่อ ST และ NE merge) | P0, IP (ระหว่างรอ: ต่อ renderer ผ่าน trait ของ BR เองแบบส่ง message ตรง; สาย `Loopback` + codec ต่อเมื่อ IP merge) | L |

เริ่มพร้อมกันได้ทันทีหลัง P0: L0, IM, IX, ST, NE, IP, PL, BR · L1, FT, L2, L3 เริ่มเมื่อ L0 merge · L4 หลัง L1–L3 · ผู้ประสาน merge ทีละ WP ตามรูปแบบเฟส 2 · `<img>` ต่อกันผ่าน `ReplacedSource` จึงไม่ต้องรอกัน

### 20.3 Acceptance ของ wave A

| WP | ต้องผ่าน |
|---|---|
| L0 | ทุก property ของ §6.1 parse + compute + inherit ถูกตาม spec (test ต่อ property); `gen css-ua --check`; dispatch เรียก stub ได้; static-10 และ pixels-10 ไม่เปลี่ยนแม้แต่ pixel |
| FT | `font-family` เลือกจากฟอนต์ที่ฝัง + Ahem (test font) ตามลำดับรายการ, generic family map ได้; ตัวหนา/เอียงสังเคราะห์ deterministic ทุก OS; สี decoration ตาม `text-decoration-color`; Ahem vendored พร้อม license |
| L1 | WPT position/overflow ที่เลือก ≥ 90%; `fixed`/`sticky` ถูกตำแหน่งระหว่าง scroll (test ด้วย `Page::paint` ที่ scroll ต่างกัน); ลำดับ paint ตาม Appendix E; presentational attribute ตามตาราง §6.1; `<img>` ที่มี `width`+`height` ไม่ทำให้ layout ขยับเมื่อรูปมาถึง |
| L2 | WPT css-flexbox reftest ที่ไม่ใช้ JS ≥ 90% (รายการ skip มีเหตุผลต่อไฟล์); `layout.flex_static_ms` วัดได้ |
| L3 | WPT css-tables ที่เลือก ≥ 85%; หน้า static-10 ที่มีตารางไม่ถดถอยใน pixels-10 (ภาพใหม่ต้องให้คนตรวจ) |
| L4 | property test incremental = layout ใหม่ทุก bit; `layout.incremental_boxes` ≤ 64; `layout.incremental_text_ms` วัดได้ |
| IM | decode PngSuite ที่ถูกต้องทั้งหมด และไฟล์เสียคืน error ไม่ panic; เพดาน §7; fuzz 4 target; ผล resample เท่ากันทุก OS |
| IX | harness: คลิก link → `RequestNavigation`; ลากเลือกข้อความไทยไม่ตัดกลาง cluster; double-click ไทยเลือกตามคำ; copy ได้ข้อความตามโครง block; find เจอทุก match; กรอกฟอร์ม + submit ได้ URL/body ตรง spec ทั้ง UTF-8 และ windows-874; password ไม่อยู่ใน `FormState` |
| ST | ตัดไฟล์ที่ทุก offset แล้วเปิดได้; compaction รักษาข้อมูล; history 10k เปิด < 20 ms ในเครื่อง; fuzz |
| NE | test ของ cookie จาก RFC 6265bis + กรณี PSL; cache: fresh/stale/304/`Vary`/`no-store`; HSTS; HTTPS-first fallback; ORB ปิด HTML ที่ขอเป็นรูป; ชื่อไฟล์ download ถูก sanitize; `gen psl --check` |
| IP | round-trip ทุก message; decode byte มั่วไม่ panic; state machine ปฏิเสธลำดับผิด; `ipc.frame_alloc` = 0; fuzz |
| PL | shm/pipe/spawn/clipboard ทำงานบน Windows ใน test; `cargo check` Linux + macOS ผ่าน; CI 3 OS ผ่าน |
| BR | harness: เปิด 3 แท็บ, สลับ, ปิด, พิมพ์ URL ใน address bar, back/forward, คลิกในเนื้อหาไปถึง renderer ผ่าน loopback, `composite` ได้ภาพที่คาด; `resincore open` ยังทำงาน (ตรวจมือ) |

### 20.4 Wave B และ C

Wave B: **MP** multi-process (§13), **SB** sandbox (§14), **SH** หน้าต่าง + IME (§15, §9.3), **SF** ความสามารถของ shell (§15) · Wave C: **LC** lifecycle + memory pressure (§16), **BN** benchmark ปิดเฟส + R1 · ก่อนเริ่มแต่ละ WP ผู้ประสานเติมส่วนของ WP นั้นในเอกสารนี้ให้ถึงระดับเดียวกับ wave A

### 20.5 P1 (ผู้ประสานทำก่อน wave B)

1. `resincore-browser/src/runtime.rs`: trait `Runtime` (§13.1) · `ShellEvent::RendererGone` / `NetRestarted` และการจัดการขั้นต่ำใน `Browser` (แท็บเป็น `Crashed` / request ค้าง fail ด้วย `NetError::Connect`)
2. `resincore-sandbox`: API stub — `Role`, `SandboxLevel` (`Full`, `Reduced(&str)`, `None`), `prepare_spawn(&mut Command, Role) -> io::Result<()>` (ไม่ทำอะไร), `lockdown(Role) -> Result<SandboxLevel, SandboxError>` (คืน `None`), `selftest(Role) -> SelftestReport` (ไม่มี probe)
3. `apps/resincore-shell/src/role.rs` (stub: ทุกบทบาทออกด้วย usage error) + การเรียก `role::dispatch()` ต้น `main` · `apps/resincore-shell/src/window/mod.rs` (ว่าง) · dependency ของ shell: `resincore-browser`, `resincore-ipc`, `resincore-platform`, `resincore-sandbox`
4. ไม่แตะ protocol: การรายงานระดับ sandbox ผ่าน IPC (สำหรับ `resincore://sandbox`) เป็นงานของ SF แบบ additive หลัง MP และ SB merge; `MAX_TILES` เป็นของ MP
5. ADR 0020 ภาค wave B: ไม่มี dependency ใหม่ (sandbox ใช้ `windows-sys` + `libc` ที่มีแล้ว; feature ใหม่ของ `windows-sys` ต้องบันทึกโดย SB)

### 20.6 Wave B

ทดสอบด้วย GitHub CI เท่านั้น (เครื่องผู้ประสานรัน build/test เต็มไม่ไหว): แต่ละ WP push branch `wp-<id>` แล้วสั่ง `gh workflow run CI --ref wp-<id>` · "ผ่าน" = run สีเขียวบน sha ล่าสุดของ branch

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **MP** | Multi-process | `resincore-browser/src/{runtime/process.rs,memory.rs}` + ส่วน "Renderers" ของ `browser.rs` (การเลือก renderer ตาม site, renderer สำรอง, จองตามขนาดหน้าต่าง), transport บน pipe ใน `resincore-ipc/src/pipe.rs`, `apps/resincore-shell/src/role.rs`, `apps/resincore-shell/tests/multiprocess.rs` | P1 | L |
| **SB** | Sandbox | `crates/resincore-sandbox/**`, attribute ตอน spawn ใน `resincore-platform/src/{process.rs,ffi/**}`, linker arg ของ spike §14.2 (ก) ใน `apps/resincore-shell/build.rs`, `apps/resincore-shell/tests/sandbox.rs` | P1 (escape test ผ่าน process จริงต่อเมื่อ MP merge; ก่อนนั้น selftest เรียกตรงจาก test) | L |
| **SH** | หน้าต่าง + IME | `apps/resincore-shell/src/{open.rs,window/**}`, `resincore-browser/src/runtime/in_process.rs`, ส่วน present ของ `resincore-gfx` ถ้าต้องแก้ | P1 | M |
| **SF** | ความสามารถของ shell | `resincore-browser/src/**` ยกเว้นไฟล์ของ MP, หน้า `resincore://` (history, bookmarks, downloads, sandbox) + หน้า error, session journal บน `resincore-store`, แถบอัปเดต | MP merge | L |

### 20.7 Acceptance ของ wave B

| WP | ต้องผ่าน |
|---|---|
| MP | CI 3 OS: เปิด 2 แท็บต่าง site → 2 renderer process; ฆ่า renderer หนึ่ง → แท็บนั้น `Crashed` อีกแท็บยัง composite ได้; ฆ่า network → request ถัดไปสำเร็จ ≤ 1 วินาที; build id ไม่ตรง → ปฏิเสธ; `--single-process` ยังผ่านชุด harness เดิม; `ipc.roundtrip_us` วัดผ่าน pipe จริง |
| SB | CI 3 OS: `--sandbox-selftest` ล้มทุกข้อที่ต้องล้ม (ไฟล์, socket, spawn, registry/keychain) และ assert ระดับ: Windows = `Full` หรือ `Reduced("win32k")` ตามผล spike, Linux บน runner = `Reduced` (seccomp + Landlock; user namespace ถูก AppArmor ปิด ตาม `sandbox-probe`), macOS = `Full`; lockdown ล้ม → renderer ไม่รับ `Navigate`; `UNSAFE.md` ครอบทุก module ใหม่ |
| SH | unit test ตารางแปลง event (key, mouse, wheel, IME preedit/commit, resize, DPI) → `ShellEvent`; damage → present เฉพาะส่วน; `cargo check` 3 OS · **คนตรวจ:** เปิดหน้าต่างจริง, พิมพ์ไทยผ่าน IME บน 3 OS, copy/paste กับแอปอื่น |
| SF | harness: history + เติมคำใน address bar, bookmark, download (แถบ + หน้า), ฆ่า browser แล้วเปิดใหม่ได้แท็บครบจาก journal, หน้า error 4 แบบ, แถบอัปเดตจาก `resincore-update` แบบ fake |

### 20.8 Wave C: WP-BN (benchmark ปิดเฟส)

ทดสอบด้วย GitHub CI แบบเดียวกับ wave B (§20.6) · ตัวเลขเวลาทั้งหมดในหัวข้อนี้มาจาก release build บนเครื่องพัฒนา Windows ที่มีงานอื่นแย่ง CPU — **ไม่ใช่ R1** · การเทียบก่อน/หลังรัน binary เก่า (`bd623db`) กับใหม่สลับกันในช่วงเวลาเดียวกัน

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **BN** | Benchmark ปิดเฟส | `crates/resincore-bench/**`, `xtask/src/{bench.rs,first_frame.rs}` + `bench-startup` ใน `xtask/src/main.rs`, `benches/**`, job `startup` ใน `.github/workflows/ci.yml`, การลดเวลาใน `resincore-layout/src/{boxtree.rs,lib.rs}` และ `resincore-image/src/{lib.rs,webp_codec.rs}` | MW, SW | M |

ไม่แตะส่วนของ LC: lifecycle ของแท็บ, การวัดแรมใน `resincore-platform`, เพดาน renderer ใน `browser.rs` / `runtime/process.rs`

**การวัดที่เพิ่ม** (ทุก key ของ §17 ต้องถูกวัดหรือประกาศว่ายังวัดไม่ได้ ไม่งั้น `bench` ล้ม)

1. `startup.first_frame_cold_ms` / `_warm_ms` (`xtask/src/first_frame.rs`): xtask จับเวลาก่อน spawn `resincore open --exit-after-first-frame --profile <dir> <หน้า>` จนบรรทัด `first_frame_us` มาถึงทาง stderr (thread อ่าน) — นับการสร้าง process และการโหลด binary ตาม ADR 0012 · profile ตาม ADR 0012: history 10,000, bookmark 500 (folder ละ 50), session 20 แท็บ + stub; วัดกับ profile ว่างไว้เทียบด้วย · รันแรกไม่นับ (antivirus สแกน exe ใหม่ — วัดได้ 2.6 s ถ้านับ) · cold = รันแรกที่นับ, warm = median ของที่เหลือ · cold จริง (หลัง reboot, binary ไม่อยู่ใน page cache) ทำได้บน R1 โดยคนเท่านั้น · `cargo xtask bench` วัด 10 รอบ; `--no-shell` / `--from` ประกาศว่าไม่มีค่า · job `startup` ของ CI รัน `bench-startup --first-frame --runs 10` (Linux ผ่าน `xvfb-run`): รายงาน และขึ้น `::warning::` เมื่อเกิน budget (2× เป้า R1) — ไม่ทำให้ CI ล้ม
2. `ipc.roundtrip_us` ข้าม process (`scenarios/ipc.rs`): `resincore-bench` spawn ตัวเองเป็น `resincore-bench ipc-echo <pipe>` ผ่าน `resincore_platform::Command::pass_pipe` · ฝั่ง parent ใช้ `PipeSender` / `PipeReceiver` (thread แบบที่ browser ใช้) ฝั่งลูกใช้ `PipeReader` / `PipeWriter` บน main thread แบบ renderer · 1,000 รอบต่อรัน · ลูกตอบ `FindResult` ทุก frame จนได้ `Shutdown`; token ผิด = exit 3 · ค่าเดิมแบบ loopback ใน thread เดียวเปลี่ยนชื่อเป็น `ipc.roundtrip_loopback_us` (ข้อมูล ไม่มี budget)
3. `image.decode_mpx_ms` (`scenarios/image.rs`): ไฟล์ที่ commit ไว้ใน `benches/data/images/` สร้างด้วย `gen_images.py` (Pillow, seed คงที่): `photo.jpg` 1600×1000 q85, `photo.webp` lossy q80, `graphic.png` 1200×800, `graphic.webp` lossless · รายงานรายไฟล์ (`image.decode_mpx_ms.<ไฟล์>`) และค่าเฉลี่ยที่มี budget
4. `store.open_10k_history_ms` (`scenarios/store.rs`): history 10,000 URL ใน 3 สภาพ — `clean`, `garbage50` (ทุก URL ถูกเยี่ยม 2 ครั้ง ครึ่งหนึ่งของ record ถูกแทนที่), `damaged` (byte กลางไฟล์ถูกพลิก; เขียนไฟล์ใหม่ก่อนทุกรันนอกเวลาที่จับ ด้วย `Ctx::measure_prepared`) · ค่าที่มี budget = สภาพที่ช้าที่สุด
5. `mem.blank_total`, `mem.static10_tab_mean`, `mem.tabs20_total`: `cargo xtask bench` รัน `apps/resincore-shell/tests/memory.rs` ของ WP-LC (§16.7: process ลูกจริง วัดด้วย API แรมต่อ process ของ `resincore-platform`) แบบ release แล้วอ่านบรรทัด `mem.*` ที่ test พิมพ์ (MB = 10^6 B) · ตัวเลขของ browser รวม test harness ด้วย และหน้ามาจาก loopback site เดียว (renderer process เดียว) — ตัวเลขทางการยังเป็นของ R1 · `--no-shell` (`cargo xtask ci`) ประกาศว่าไม่ได้วัด

**การลดเวลา**

1. `layout.incremental_text_ms`: `LayoutState::update` ยังสร้าง box tree ใหม่ทั้งต้นแล้ว diff (`Incr::rebuilt`) — การ diff และ property test เดิมไม่เปลี่ยน · เวลาส่วนใหญ่คือ shape + line break ของทุกย่อหน้าซ้ำ (cache ของ WP-L4 ยังต้อง hash ข้อความทุกย่อหน้า) จึงเปลี่ยนเป็น:
   - `boxtree::build(..., prev: Option<&State>)`: IFC ที่ข้อความ, item และ style เท่ากับ IFC index เดียวกันของต้นเดิม (เทียบ style ข้ามต้นด้วย memo `StyleEq`) รับผล shape/break ของเดิมไปทั้งชุด · marker ของ list ก็เช่นกัน (ตามลำดับ box)
   - array ที่ shape แล้วของ IFC เป็น `Arc<Vec<_>>` และ glyph run ใน fragment เป็น `Arc<GlyphRun>` (`FragmentKind::Text`/`Marker` เปลี่ยน type — public) — การรับของเดิมและการ emit fragment คือการเพิ่ม refcount ไม่ใช่ copy · `Arc::ptr_eq` ทำให้การเทียบตอน diff เร็วขึ้น
   - `add_text` คัดลอกช่วงที่ไม่ใช่ whitespace ทีละช่วงแทนทีละตัวอักษร
   - เงื่อนไข: font ของ `input.fonts` ต้อง shape เหมือนครั้งก่อน — จริงสำหรับ `Page` (font คงที่ต่อหน้า) · ระบุไว้ใน doc ของ `update`
   - fragment tree ยังเท่ากับ layout ใหม่ทุก bit (property test) และ golden ไม่เปลี่ยน
2. WebP: decode ที่ไม่มี alpha ลง RGB ตรงในต้น buffer RGBA แล้วขยายเป็น RGBA ในที่เดิม (วิ่งจากท้าย) ไม่ allocate buffer ที่สอง · `decode` ข้าม `premultiply_in_place` เมื่อภาพทึบ (JPEG, GIF, WebP ที่ไม่มี alpha) · เวลาที่เหลือของ lossy อยู่ใน `image-webp` 0.2.5 (รุ่นล่าสุด) — การ upsample แบบง่ายถูกปฏิเสธเพราะ pixel เปลี่ยน
3. History open: ตัวเลข 23–32 ms ของ WP-ST มาจาก build ที่ไม่ใช่ release หรือเครื่องที่โหลดหนัก; scenario ใหม่ใน release ได้ต่ำกว่าเป้าทั้ง 3 สภาพโดยไม่ต้องแก้ `resincore-store`

**ผล** (release, เครื่องพัฒนา ไม่ใช่ R1)

| Key | ก่อน | หลัง | เป้า R1 / budget CI |
|---|---|---|---|
| `layout.incremental_text_ms` | 4.7 (เงียบ), 5.6–6.3 (A/B ช่วงโหลด) | 2.5–2.8 (A/B ช่วงโหลด, เร็วขึ้น ≈ 2.2×); `cargo xtask bench` ตอนเครื่องว่าง 2.00 (หน้าที่ช้าที่สุด en-reference; หน้าอื่น 0.7–1.7) | < 2 / 4 — **เท่าเป้าพอดี ต้องยืนยันบน R1** |
| `layout.incremental_boxes` | 10 | 10 | ≤ 64 |
| `ipc.roundtrip_us` (ข้าม process) | ไม่เคยวัดใน release | 18.8 µs (median 20.1) | < 50 / 100 |
| `image.decode_mpx_ms` (เฉลี่ย) | ไม่มี scenario (WebP lossy ≈ 55) | 11.1 (jpg 6.2, webp lossy 24.4, png 4.7, webp lossless 9.0) | < 15 / 30 — WebP lossy ไฟล์เดียวยังเกิน 15 |
| `store.open_10k_history_ms` (แย่สุด) | ไม่มี scenario (23–32) | 8.8 (clean 3.6, garbage50 7.3, damaged 8.8) | < 20 / 40 |
| `startup.first_frame_cold_ms` / `_warm_ms` | ไม่เคยวัดใน release | 98–106 / 93–97 (85–93 จาก `main`); รันแรกหลัง build ใหม่ครั้งหนึ่งได้ 736 (antivirus) | < 300 / < 100 — warm เฉียดเป้า |
| `mem.blank_total` / `mem.static10_tab_mean` / `mem.tabs20_total` | — (LC วัดใน debug) | 10.0 / 9.3 / 153.0 MB (release) | < 50 / < 30 / < 250 MB |

**Acceptance**

| WP | ต้องผ่าน |
|---|---|
| BN | ทุก key ของ §17 อยู่ใน `budgets.toml` และถูกวัดใน release โดย `cargo xtask bench`; `cargo xtask ci` ผ่าน (gate แบบ det ล้มได้, gate เวลาเตือนอย่างเดียว); test ของ scenario ใหม่ (`tests/ipc_process.rs`, `tests/scenarios.rs`) และ property test incremental + golden ผ่าน; CI 3 OS เขียว รวม first frame ใน job `startup` (Linux ผ่าน Xvfb) · **คนทำ:** รัน `cargo xtask bench` บน R1 (รวม cold หลัง reboot) แล้วบันทึกผลใน §24 |

## 21. งานค้างจากเฟส 2

จาก [phase-2 §18.1](phase-2.md#181-สิ่งที่ยังขวางการปิดเฟส-2) (merge เข้า `main` แล้วแต่เฟส 2 ยังไม่ปิด):

- ภาพที่คนตรวจ: reftest pending และ pixels-10 ทั้ง 10 หน้า (หน้าไทย 6 หน้าต้องคนอ่านไทย) · ภาพ golden ของ WP-G 6 ภาพ · ตำแหน่ง glyph Noto ที่ WP-T ทำเครื่องหมาย · ผู้ตรวจคนที่สองของชุดทองตัดคำไทย
- pixels-10 ต้องเป็นหน้าไทย 6 + หน้าไทยใหม่ 4 ตาม §1 ของเฟส 2 (ตอนนี้คือ static-10 ×10)
- จำนวน reftest: เจ้าของตัดสินว่านับ 370 กรณี geometry หรือไม่
- first-frame ยังไม่วัด, wall-clock ยังไม่ได้รันบน R1, การเปิดหน้าต่างบน Linux/macOS ยังไม่เคยเห็น
- ช่องว่างของ engine: สีของ decoration, หน้าฟอนต์ bold/italic, `font-family`, ตาราง (→ L3), presentational attribute (→ L1)

## 22. ความเสี่ยง

| ความเสี่ยง | โอกาส / ผล | การลด |
|---|---|---|
| โค้ด Linux/macOS ที่ไม่เคยรันในเครื่องพังบน CI | สูง / กลาง | `cargo check` ทุก target ก่อน push, draft PR เร็ว, crate OS แยกชัด |
| win32k lockdown ทำไม่ได้กับ binary เดียว | กลาง / กลาง | §14.2 ทางเลือก (ก)/(ค) |
| Runner ของ CI ไม่ให้ user namespace | สูง / ต่ำ | probe ก่อน, escape test assert ระดับ |
| Binary เกิน 12 MB บน Linux | กลาง / กลาง | วัดทุก WP จากเลข Linux; codec รูปเป็นส่วนเพิ่มหลัก |
| Flexbox WPT ≥ 90% ยากกว่าที่คิด | กลาง / กลาง | skip list มีเหตุผล, เริ่มจากกลุ่มที่ไม่ใช้ writing-mode |
| Incremental layout ทำให้ผลต่างจาก layout เต็ม | กลาง / สูง | property test เทียบทุก bit |
| IME ทดสอบอัตโนมัติไม่ได้ | แน่นอน / กลาง | test headless ของ preedit/commit + ตรวจมือ 3 OS |
| ขนาดงานเกินกำลัง (XL) | สูง / สูง | wave A ทั้งหมด in-process และ merge ได้ทีละ WP; wave B/C แยกเป็น PR ต่อ WP |

## 23. สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน

1. **GIF:** ไม่อยู่ในรายการ codec ที่แผนอนุญาต — ข้อเสนอ: เขียนเอง (เล็ก, เป็น engine เอง), เฟส 3 แสดงเฟรมแรก, animation เฟส 5
2. **ADR 0016 (หน้าต่าง) และ 0017 (ฟอนต์) ยังเป็น Proposed** — เฟส 3 สร้างบนทั้งสอง
3. **Concurrency ของ network process:** worker pool แบบ blocking ภายใต้ ADR 0003 (§11.6) จนถึง HTTP/2 ในเฟส 5 — หรือทำ event loop บน readiness API ตั้งแต่เฟส 3
4. **ผู้ review module `unsafe`** (`resincore-platform`, `resincore-sandbox`) — ADR 0011 ข้อ C.3 ต้องการ review แยก
5. **ชื่อ crate:** ใช้ `resincore-render` ที่มีอยู่เป็น library ของบทบาท renderer แทน `resincore-renderer` ใน ARCHITECTURE §15
6. **HSTS preload list และ proxy ของระบบ:** เสนอให้เลื่อนออกจากเฟส 3 (ARCHITECTURE §11 ระบุ proxy ไว้ในเฟส 3)
7. **win32k lockdown:** ถ้า spike (ก) ไม่ได้ ยอมรับ (ค) ในเฟส 3 หรือไม่ (§14.2)
8. **ของที่คนเท่านั้นทำได้:** IME บน 3 OS, การรันบน R1, เกณฑ์ปิดเฟส "ใช้เป็น browser หลัก 1 สัปดาห์โดย browser process ไม่ crash", การตรวจภาพ
9. **Search engine:** เฟส 3 ไม่มี search engine เริ่มต้น (§15) — หรือเลือกผู้ให้บริการที่ไม่เก็บข้อมูล · *2026-12-09:* ผู้ใช้เลือก engine ได้แล้ว ([ADR 0037](../decisions/0037-search-engine-choice.md)) ค่าเริ่มต้นยังเป็น "ไม่มี" ตามข้อนี้ — เจ้าของเปลี่ยนได้ที่ `SearchChoice::default`
10. **หน้าฟอนต์ bold/italic จริง:** เฟส 3 ใช้แบบสังเคราะห์ (WP-FT) — การฝังไฟล์ฟอนต์เพิ่มกระทบขนาด binary (Linux เหลือ headroom ~4.4 MB ถึง 12 MB)
11. **Clipboard บน Linux/macOS:** `winit` ไม่มี clipboard; Linux ต้องคุย selection protocol ของ X11/Wayland, macOS ต้อง `NSPasteboard` ผ่าน Objective-C runtime · ทางเลือก: crate `arboard` เฉพาะใน browser process (ADR 0020 จะประเมิน dependency) หรือเขียนเองบน `x11rb`/`objc2` ที่มีอยู่ใน tree แล้ว · wave A ทำ Windows ก่อน
12. **ค่าของ wave B:** เพดาน tile ของ protocol 192 (§13.2) · frame payload 1 MiB เท่าเดิม — ข้อความฟอร์ม/paste ที่ยาวกว่าจะถูกตัด · cache index ของ HTTP อยู่ใน `cache_dir` ตาม §4.5 (ไม่ใช่ `resincore-store`) · เพดาน renderer 12 ตัว · network process เก็บ cookie/HSTS/cache ในไดเรกทอรีเครือข่ายของ profile ที่ส่งให้ด้วย `--profile-dir`

### 23.1 คำตัดสินของเจ้าของ (2026-12-07)

เจ้าของยอมรับทั้งหมดต่อไปนี้:

- WP-L2b: ย้าย 15 test ของ css-flexbox ที่ต้องใช้ SVG/iframe/video/object ออกนอก scope (91.9% ใน scope; 90.6% ถ้านับกลับ)
- ค่าในข้อ 12 ทั้งหมด (tile 192 + จองตามขนาดหน้าต่าง, frame 1 MiB, cache index ใน `cache_dir`, renderer 12 ตัว, ที่เก็บของ network process)
- ข้อ 7: ถ้า spike (ก) ไม่ได้ ใช้ (ค) — Windows renderer ได้ระดับ `Reduced("win32k")` ในเฟส 3
- ตัวหนาสังเคราะห์ไม่ขยาย advance (WP-FT) · การจัดกลางตารางซ้อนตาม quirks mode (WP-L3)
- `layout.incremental_text_ms` 4.3–6.6 ms เกินเป้า 2 ms ไปก่อน (budget 4 ms, gate แบบเวลาแค่เตือน) — งานลดเวลาเป็นของ wave C (BN)

ยังต้องให้คนทำ: ผู้ review module `unsafe` (ข้อ 4) · ตรวจภาพ golden ของ pixels-10 และ `composite-basic.png` (ข้อ 8)

## 24. สถานะ implementation จริง

สถานะรวมและแผนส่งต่องานทั้งหมด (2026-12-07): [phase-3-handoff.md](phase-3-handoff.md)

| ส่วน | สถานะ | Commit | หมายเหตุ |
|---|---|---|---|
| เอกสารนี้ | ร่างแรก + แก้ตาม review (L0/FT, tile grant, browser ↔ network, stub ของ P0) | — | |
| P0 | เสร็จ (ADR 0020–0022, crate เปล่า 6 ตัว, type ของ `resincore-ipc`, stub ใน render/paint/layout/net/url/encoding/text, CI + xtask cross-target check, gate 12 MiB) | ดู `git log` ของ `feat/phase-3` | `cargo xtask ci` + clippy 1.100 ผ่านในเครื่อง; job `sandbox-probe` และ cross-target บน CI ยังไม่เคยรัน |
| IP | merge แล้ว (codec ทุก message, framing, handshake, state machine, `Loopback`) | `c18a9b2` | `ipc.frame_alloc` = 0, `ipc.roundtrip_us` 0.64 µs; fuzz รันใน test เท่านั้น (ยังไม่ผ่าน libFuzzer); quota อัตรา message ปิดไว้จนกว่า browser จะเรียก `begin_window`; ขนาด body/paste สูงสุด 1 MiB ชนเพดาน frame — ต้องลดหรือส่งผ่าน shm |
| NE | merge แล้ว (PSL, cookie, cache, HSTS, HTTPS-first, ORB, download, `NetService` + worker pool) | `e0609aa` | PSL ตัด 3 กฎของ private section ตามที่เจ้าของตัดสิน (2026-12-07, ระบุด้วย SHA-256 ใน `xtask/src/gen/psl.rs`); HTTPS-first fallback ยังส่งสัญญาณ interstitial ไม่ได้ (`FromNet` ไม่มี field); body ยัง buffer ทั้งก้อน; cache index อยู่ในไฟล์ของ net เอง (§4.5) ไม่ใช่ `resincore-store` (§11.3) — ต้องตัดสิน |
| PL | merge แล้ว (shm, pipe, spawn, clipboard Windows, `dirs`, `UNSAFE.md`) | `a3ef0b6` | โค้ด Linux/macOS ผ่าน clippy แต่ไม่เคยรัน; clipboard จริงยังไม่เคยรัน (`#[ignore]`); ใช้ `SOCK_STREAM` แทน `SOCK_SEQPACKET` ของ §12.4; ยังไม่มี `SingleInstance`; ต้องมีคน review unsafe (§23 ข้อ 4) |
| ST | merge แล้ว (record log, compaction, history/cookies/hsts/session/bookmarks/downloads/settings/cache) | `e41977c` | เปิด history 10k: 9–13 ms (ไฟล์สะอาด), 23–32 ms (garbage 50%) เกิน 20 ms; ยังไม่มี bench scenario ของ `store.open_10k_history_ms` |
| L0 | merge แล้ว (property เฟส 3, UA sheet ของตาราง/control, presentational hint, dispatch) | `d8d702f` | hint และ control sheet ยังปิดอยู่ (`StyleOptions`) — WP-L1 เปิดและ rebless pixels-10; flex item ถูก blockify ตาม spec จึงเรียงแนวตั้งจนกว่า L2 merge |
| IM | merge แล้ว (`png`/`zune-jpeg`/`image-webp` + GIF เขียนเอง, EXIF orientation, box resample, `draw_image`, `ImageState`) | `6bf7eba` | PngSuite 162 ถูก/14 เสียไม่ panic; ยังไม่มี lazy decode/eviction/budget 6 MB; zune-jpeg 0.5.15 ย่อตอน decode ไม่ได้; WebP lossy ≈ 55 ms/Mpx เกินเป้า 15; codec ยังไม่ link เข้า `resincore` (คาด +484 KB บน Windows) |
| BR | merge แล้ว (`Browser` headless, แท็บ, history, address bar, `RendererLink` + `InProcessRenderer`, `RendererHost`, `BrowserHarness`) | `33503e4` | ภาพ `composite-basic.png` ต้องให้คนตรวจ; ยังไม่ต่อ `Loopback` + codec; tile cap 64 น้อยไปสำหรับหน้าต่าง ≥ 1920×1080 — ต้องตัดสิน; ยังไม่มี find bar, download, session restore |
| IX | merge แล้ว (hit test, selection ไทย, find, edit, ฟอร์ม + submit UTF-8/windows-874, IME state, UAX #29 word) | `6732237` | `ControlSource` ยังไม่ต่อเข้า layout (WP-L1); hit test ยังไม่คิด offset ของ scroll container; `multipart/form-data` ส่งเป็น urlencoded; ไม่มี encoder CJK |
| FT | merge แล้ว (`font-family` ตามลำดับ + generic, Ahem สำหรับ test, bold/italic สังเคราะห์ด้วย integer, สี decoration) | `0722c64` | pixels-10 ทุกหน้าเปลี่ยนเพราะตัวหนา/เอียง (layout ไม่ขยับ) — ภาพต้องให้คนตรวจ; bold ไม่ขยาย advance (ใกล้ Chrome กว่า FreeType) — เจ้าของเลือกได้; hash ตรวจบน Windows เท่านั้น |
| L1 | merge แล้ว (positioned, overflow + scroll offset, stacking + opacity, replaced ผ่าน `ReplacedSource`, presentational hint เปิด, pixel snapping) | `a2499d4` | WPT position/overflow ที่เลือก 31/33 (93.9%); ไม่มี `fit-content`/gradient; `<center>` ยังไม่จัดกลาง block (th-gov-874 ตาราง 780 px ชิดซ้าย — ถดถอย); เส้นขอบ UA ของ input ไม่ถูกวาด; hit test ยังไม่คิด scroll/fixed/sticky; pixels-10 9 หน้าและภาพ composite ของ BR เปลี่ยน — ต้องให้คนตรวจ |
| L3 | merge แล้ว (ตาราง: grid, span, caption, auto/fixed layout, border-collapse, vertical-align, visibility: collapse, การจัดกลางแบบ legacy) | `6f002fd` | WPT css-tables ใน scope 67/75 (89%); th-gov-874 กลับมาจัดกลาง; pixels-10 7 หน้าเปลี่ยน — ต้องให้คนตรวจ; ยังไม่สร้าง anonymous table รอบชิ้นส่วนที่ลอย; ไม่วาดเส้น `inset`/`outset`; การจัดกลางตารางซ้อนตาม quirks mode — เจ้าของเลือกได้ |
| L2 | merge แล้ว — **ยังไม่ผ่านเกณฑ์** (flexbox: direction, wrap, order, grow/shrink/basis, justify/align, gap, item เป็น stacking context) | `99b4f76` | WPT css-flexbox ใน scope 572/855 = 66.9% (เกณฑ์ 90%) — gate แบบ ratchet `MIN_PASS_PERCENT = 66`; 56 test ล้มเพราะ runner ไม่โหลดรูป; ขาด writing-mode/rtl (นอก scope?), intrinsic sizing §9.9.1, `visibility: collapse`; `layout.flex_static_ms` 28.7 ms (budget 60) |
| L4 | merge แล้ว (dirty bit, reuse geometry ของ subtree ที่ input เท่าเดิม, shaping cache รวม bit สังเคราะห์ของ `FontId`, ต่อเข้า restyle/resize/รูปมาถึงของ `Page`) | `05db736` | property test incremental = layout ใหม่ทุก bit ผ่าน; `layout.incremental_boxes` = 10 (≤ 64); `layout.incremental_text_ms` 4.3–6.6 ms **เกินเป้า 2 ms** — เวลาส่วนใหญ่คือ rebuild box tree ทั้งต้น; guard ของ flex budget ไม่มี test พิสูจน์; serde_json ขยับเป็น 1.0.157 (RUSTSEC-2026-0649/0650) |
| L2b | merge แล้ว (flexbox รอบสอง: runner โหลดรูป, replaced item, `min-content`/`max-content` ของ width, intrinsic sizing §9.9.1, ตารางเป็น flex item, `visibility: collapse`, `vertical-align` top/bottom, static position) | `5ea6c08` | WPT css-flexbox ใน scope 91.9% (ผ่านเกณฑ์ 90%) — แต่ย้าย 15 test ที่ใช้ SVG/iframe/video/object ออกนอก scope (ถ้านับกลับ = 90.6%) ต้องให้เจ้าของยืนยัน; merge กับ L4 แก้มือ: keyword ถูก resolve ใหม่หลัง `update`/`set_replaced`; property test incremental สุ่ม `min-content`/`max-content` ด้วยแล้ว (`9a28342`) — GitHub CI ผ่านทั้ง 3 OS (run 47799398638) รวม gate flexbox 91% |
| SH | merge แล้ว (หน้าต่าง browser เต็มบน `InProcessRuntime`, ตารางแปลง event ของ winit รวม IME, present เฉพาะ damage, `resincore view` เก็บหน้าต่างหน้าเดียวของเฟส 2) | `a0f430c` | GitHub CI ผ่าน 3 OS (run 47807474210); ขนาด binary +1.2–1.6 MB (Linux 9.69 MB < 12 MiB) เพราะ `open` link browser core + renderer + net; ไม่มี HiDPI (DPI เปลี่ยน = resize); clipboard บน Linux/macOS เป็นแบบในหน่วยความจำ; cookie/cache อยู่ในหน่วยความจำ ไม่มี profile; ต้องมี `ShellRuntime::attach_memory` (ใน `window/driver.rs`) ที่ `ProcessRuntime` ต้อง implement ด้วย · **คนตรวจ:** หน้าต่างจริง 3 OS, IME ไทย/CJK, copy/paste กับแอปอื่น, cursor, redraw |
| MP | merge แล้ว (`ProcessRuntime`: renderer/net เป็น process ลูกผ่าน `prepare_spawn`, IPC บน OS pipe, tile ใน shared memory section ต่อ process, renderer ต่อ site + ตัวสำรอง, network restart, `MAX_TILES` 192) | `9ad7c88` | GitHub CI ผ่าน 3 OS (run 47814680554); test: 2 site = 2 process, ฆ่า renderer = แท็บ crash อีกแท็บยังวาด, ฆ่า net restart 3–8 ms, build id ไม่ตรง = ปฏิเสธ; `ipc.roundtrip_us` 18–81 µs (debug build); **ยังไม่ต่อเข้า `resincore open`** (โหมดเริ่มต้นยังเป็น in-process); blob ใหญ่ส่งผ่าน pipe ไม่ใช่ shared memory; section 48 MiB ต่อ renderer ตั้งแต่ spawn (commit charge บน Windows); เพดาน 12 ยังไม่บังคับ; renderer สำรองรอ lockdown จนกว่า Hello แรก; การแปลง store ของ net ยังไม่มี test; `tls_failure` บน Windows ล้มแบบสุ่มครั้งหนึ่ง |
| SB | merge แล้ว (Windows: AppContainer + job + low IL + mitigation + **win32k lockdown** — spike (ก) ใช้ได้ ด้วย `/DELAYLOAD` ของ DLL ฝั่ง UI; Linux: `no_new_privs` + seccomp-bpf เขียนเอง + Landlock + user namespace ถ้าได้; macOS: `sandbox_init`; selftest ใน process ลูก) | `8ff24a1` | GitHub CI ผ่าน 3 OS (run 47818046105); ระดับ renderer: Windows `Full`, Linux runner `Reduced("user namespace")`, macOS `Full`; network: Linux/macOS `Full`, Windows `Reduced("restricted token")` (ยังไม่จำกัดไฟล์); Linux ยังไม่มี pid/mount namespace จึงไม่เคย `Full`; Landlock คลุมเฉพาะ thread ที่ lockdown และ thread ที่สร้างหลังจากนั้น (ต้อง lockdown ก่อนสร้าง worker); win32k พิสูจน์แค่การเริ่ม process — ถ้า renderer จริงเรียก user32/gdi32 ต้องปิด (`WIN32K_LOCKDOWN`); spawn ลงทะเบียน AppContainer profile ถาวรต่อ user และใส่ ACE ให้ exe; `--sandbox-selftest` ของ `role.rs` ต้องส่ง `ProbeTargets` จาก parent ไม่งั้น probe ไม่ครบ |
| MW | merge แล้ว (`resincore open` โหมดเริ่มต้นใช้ `ProcessRuntime`; `--single-process`, `--profile`, `--no-sandbox` (ขึ้นใน title); build id = hash ของ exe เท่ากับฝั่งลูก; ลูกเริ่มหลังเฟรมแรก และถูกฆ่า+รอตอนปิด) | `3f45a55` | GitHub CI ผ่าน 3 OS (run 47821491882); test โหลดหน้าใน process ลูกจริงแล้วไม่มี process ค้าง (Windows/macOS ผ่านหน้าต่างจริง, 3 OS ผ่าน driver); binary Linux 10.0 MB < 12 MiB; **test ที่มีลูกจริงทั้งหมดรันด้วย `--no-sandbox`** — โหมดเริ่มต้นแบบมี sandbox จริงยังไม่เคยรันครบวง; ถ้า spawn ลูกไม่ได้จะถอยไป in-process (fail-open ขัด §14 — ต้องแก้); `--profile` ถึงแค่ network process; first frame ของ `open` ยังไม่ได้วัดใน release |
| SF | merge แล้ว (history + เติมคำใน address bar, bookmark, download (แถบล่าง + หน้า), session journal กู้แท็บหลัง crash, หน้า error 4 แบบ, เช็กอัปเดตวันละครั้ง + แถบอัปเดต, `resincore://sandbox` ผ่าน `FromRenderer::SandboxStatus`, `Profile::open` บน resincore-store) | `3450c97` | GitHub CI ผ่าน 3 OS (run 47826156130); ไม่มี search engine (ข้อความที่ไม่ใช่ URL ยังถามเปิดเป็น https); **หน้าต่างยังใช้ `Profile::ephemeral()` และไม่ทำ `ShellEffect::System`** (เช็กอัปเดต, restart, เปิดโฟลเดอร์); network process รายงานระดับ sandbox ไม่ได้ (ไม่มี message ใน `FromNet`); journal ไม่เก็บ scroll/ฟอร์ม และถูกอ่านทั้งไฟล์ก่อนเฟรมแรก (ขัด §10 ที่ให้อ่าน stub 4 KiB); test `pipe::tests::transport_works_with_channels_and_reports_close` ล้มแบบสุ่มครั้งหนึ่งบน Linux |
| SI | merge แล้ว (renderer + network รันใต้ sandbox จริงครบวงบน CI 3 OS: โหลดหน้าผ่าน `ProcessRuntime` และผ่าน `resincore open` จริงโดยไม่มี `--no-sandbox`; ล้มแบบปิด: sandbox ล้ม = หน้า error ในแท็บ ไม่ถอยไป in-process (ถอยเฉพาะหา exe ไม่เจอ); selftest รับเป้า probe จาก parent; บันทึก syscall ที่ seccomp ปฏิเสธได้) | `5d9bc58` | GitHub CI ผ่าน 3 OS (run 47835075677); แก้บั๊ก network process ไม่ได้รับไดเรกทอรี profile (Landlock/Seatbelt บังคับ cache ไว้ในหน่วยความจำ); seccomp ปฏิเสธ renderer/network จริง 0 ครั้ง; **win32k lockdown ยังเปิดอยู่** — renderer จริงทำงานได้; ระดับ: renderer Windows `Full` / Linux runner `Reduced("user namespace")` / macOS `Full`, network Windows `Reduced("restricted token")` / Linux `Full` / macOS `Full`; โหลดหน้าแรกในลูกที่มี sandbox 132–1110 ms (debug); ความล้มเหลวที่ไม่ใช่ sandbox (pipe/shm ชั่วคราว) ก็ถูกนับเป็น sandbox และหยุดลูกทั้งหมดจน restart; เส้นทาง SIGSYS ของ aarch64 ยังไม่เคยรัน |
| SW | ทำแล้วบน branch `wp-sw` ยังไม่ merge (หน้าต่างใช้ profile จริง; `ShellEffect::System` — เช็กอัปเดต + ติดตั้งรอ restart, restart หลังปิดลูกและปิด profile, เปิดโฟลเดอร์; network process รายงานระดับ sandbox ด้วย `FromNet::SandboxStatus` (id 6, additive); ก่อนเฟรมแรกอ่านแค่ session stub ≤ 4 KiB; error ของ pipe/shm ลองใหม่ ≤ 3 ครั้งแล้วเป็น `ChildFailure::Setup` ไม่ใช่ sandbox failure; usage + เก็บกวาด `headless.rs`) | — | ผ่านในเครื่อง Windows: `cargo test -p resincore-shell` (รวม `tests/window.rs` ที่เปิดหน้าต่างจริงและลูกที่มี sandbox), `resincore-browser`, `resincore-ipc`, `resincore-net`, `resincore-store`, clippy ทั้ง workspace, fmt, fuzz compile — **ยังไม่มี GitHub CI** (Linux/macOS ยังไม่เคยรัน); profile เปิดหลังสร้าง event loop (ไม่มีจอ = ไม่แตะ profile) — download ไป `dirs::downloads_dir()` เว้นแต่ให้ `--profile` (อยู่ใน `<profile>/Downloads`); เปิด profile ไม่ได้ = ephemeral + แจ้ง ไม่แตะไฟล์; **debug build ไม่เช็กอัปเดตเลย** (ตอบ `Failed`) เพื่อไม่ให้ test/CI ติดตั้ง release ทับ binary ที่กำลังทดสอบ — การติดตั้งจริงยังไม่เคยรัน; อัปเดตถูกดาวน์โหลดและติดตั้งเองเมื่อพบ (`Available` → `Staged`) ตาม §15 — เจ้าของยืนยัน; เปิดโฟลเดอร์ใช้ `explorer`/`open`/`xdg-open` ผ่าน `std::process::Command` แทน `ShellExecuteW` (ไม่เพิ่ม `unsafe` หรือ feature ของ `windows-sys`); ก่อนเฟรมแรก event ที่เปลี่ยนแท็บได้ (ไม่ใช่ resize/tick/pointer move/focus/key up) อ่าน journal ก่อนเพื่อไม่ทำของหาย; journal เก่าที่ไม่มี stub: เฟรมแรกเป็นแท็บใหม่ แล้วแท็บจาก journal ตามมา; `Setup` ล้ม: แท็บนั้น crash / request ล้ม ไม่ถอยไป in-process และไม่หยุดลูกอื่น (คำถามเปิดใน handoff §4 ข้อ 3 — เจ้าของยืนยัน); `prepare_spawn` หรือ spawn ที่ล้มยังนับเป็น sandbox failure (fail closed) |
| LC | ทำแล้วบน branch `claude/wp-lc-7a7184` ยังไม่ merge (§16: active/background/frozen/discarded ผ่าน `SetLifecycle`; freeze หลัง 5 นาทีหรือ moderate; discard 1 แท็บ/report ที่ critical ตามกฎ §16.2; เพดาน renderer จาก RAM บังคับด้วยกลุ่ม process: discard กลุ่มเก่าสุด → แชร์เฉพาะ site ไม่มี cookie (`FromNet::SiteCookies`) → เกินเพดาน; renderer ทิ้ง shaping/glyph cache + รูปที่ decode เมื่อ frozen; วัดแรมจริง 3 OS ใน `resincore-platform::memory`; หน้าต่างตื่นทุก 10 วินาที) | ดู `git log` ของ branch | CI debug (test process เป็น browser) blank / static10 ต่อแท็บ / 20 แท็บ: Windows 10.2 / 9.8 / 163.2 MB · Linux 10.4 / 9.5 / 163.9 MB · **macOS 121.7 / 12.5 / 324.3 MB เกินเป้า** — `phys_footprint` ของ process debug เปล่าราว 30–40 MB ต่อ process (browser 40 MB, renderer 32 MB) จึง assert เป้าเฉพาะ Windows/Linux และให้ macOS ตัดสินด้วย release build บน R1 (WP-BN); ประมาณ process ละหน้า: 169 / 173 / 616 MB; **freeze ไม่ลดตัวเลข**: allocator ไม่คืน heap ให้ OS และ slot tile ที่ grant แล้วอยู่กับ channel จนปิด (section 48 MiB ต่อ process เต็มที่ราว 10 แท็บ 1024×768 — แท็บที่ 11+ ของ site เดียวไม่ได้ tile ซึ่งเป็นข้อจำกัดเดิมของ §13.2) — ต้องมี message ถอน grant; แก้ bug เดิม: host ไม่ตั้ง base URL ของรูป (รูป relative ไม่เคยโหลด) |
| BN | ทำแล้วบน branch `claude/wp-bn-f11c7b` ยังไม่ merge (merge `main` ที่มี LC แล้ว; วัดทุก key ของ §17 ใน release: first frame ของ `open` + job `startup` ของ CI, `ipc.roundtrip_us` ข้าม process, scenario `image` และ `store`; IFC ที่ไม่เปลี่ยนรับ shape/break ของต้นเดิม + glyph run เป็น `Arc`; WebP ทึบไม่มี buffer ที่สองและไม่ premultiply) | — | รายละเอียดและตัวเลขใน §20.8; `layout.incremental_text_ms` 4.7 → 2.0 ms (เท่าเป้าพอดี), `ipc.roundtrip_us` 18.8 µs, `image.decode_mpx_ms` 11.1 (WebP lossy ไฟล์เดียว 24.4 ยังเกิน 15), `store.open_10k_history_ms` 8.8, first frame cold/warm ≈ 100/95 ms; `mem.*` จาก test ของ LC ใน release: 10.0 / 9.3 / 153.0 MB; `FragmentKind::Text`/`Marker` ถือ `Arc<GlyphRun>` (public type เปลี่ยน); **ยังไม่ได้รันบน R1 — ต้องเป็นคน** |
