# ResinCore Browser — Architecture

> สถานะ: ฉบับที่ 1 (ครอบคลุมเฟส 0 แบบละเอียด, เฟส 1+ เป็นทิศทางที่จะถูกทำให้ละเอียดใน `docs/design/` ก่อนเริ่มเฟสนั้น)
> ผู้ดูแล: ResinCore core team · เจ้าของโปรเจกต์: Mrgunshi (ResinCore / Mrgunshi Studio)
> เอกสารนี้ขยายและแก้ไข "ร่างแรก" ในแผนแม่บท จุดที่เปลี่ยนจากร่างแรกทุกจุดมี ADR รองรับใน [`decisions/`](decisions/)

## สารบัญ

1. [เป้าหมายและวิธีวัด](#1-เป้าหมายและวิธีวัด)
2. [จุดอ่อนของร่างแรกและสิ่งที่เปลี่ยน](#2-จุดอ่อนของร่างแรกและสิ่งที่เปลี่ยน)
3. [Process model](#3-process-model)
4. [IPC และ validation](#4-ipc-และ-validation)
5. [Sandbox ราย OS](#5-sandbox-ราย-os)
6. [Data structures หลัก](#6-data-structures-หลัก)
7. [Rendering pipeline](#7-rendering-pipeline)
8. [Memory budget](#8-memory-budget)
9. [Startup budget](#9-startup-budget)
10. [ภาษาไทย](#10-ภาษาไทย)
11. [Networking](#11-networking)
12. [ResinCoreScript (JS engine)](#12-resincorescript-js-engine)
13. [Security model](#13-security-model)
14. [Auto-update](#14-auto-update)
15. [Workspace และขอบเขต crate](#15-workspace-และขอบเขต-crate)
16. [Testing และ benchmark](#16-testing-และ-benchmark)
17. [คำถามเปิด](#17-คำถามเปิด)

---

## 1. เป้าหมายและวิธีวัด

Non-negotiables ทั้ง 5 ข้อมาจากแผนแม่บทและไม่เปลี่ยน สิ่งที่เอกสารนี้เพิ่มคือ **นิยามที่วัดได้** เพราะร่างแรกไม่ได้บอกว่าวัดอะไร บนเครื่องไหน (รายละเอียดใน [ADR 0012](decisions/0012-measurement-definitions.md))

| # | เป้าหมาย | นิยามที่ใช้วัด |
|---|---|---|
| 1 | Engine ของเราเอง | HTML, CSS, DOM, layout, paint, text shaping, JS เขียนเองทั้งหมด · ขอบเขต crate ภายนอกที่อนุญาตอยู่ใน [ADR 0011](decisions/0011-dependency-and-unsafe-policy.md) |
| 2 | เปิดเร็ว | เวลาจาก **process creation → เฟรมแรกของ UI shell ถูก present** (เห็น tab strip + address bar และพิมพ์ได้) · cold < 300 ms, warm < 100 ms บนเครื่องอ้างอิง R1 |
| 3 | แรมน้อย | ผลรวม **private memory ของทุก process ของ ResinCore Browser** (shared memory นับครั้งเดียว) หลัง idle 10 วินาที · แท็บเปล่า < 50 MB, หน้า static < 30 MB ต่อแท็บ (ส่วนเพิ่มของ renderer) ที่หน้าต่างอ้างอิง 1280×800 @1x |
| 4 | ปลอดภัย | Rust ทั้งหมด, `unsafe` จำกัดเฉพาะ crate ที่ระบุ, renderer อยู่ใน sandbox ตั้งแต่เฟส 3, parser ทุกตัวมี fuzz target |
| 5 | ภาษาไทย | ตัดคำ, จัดวางสระ/วรรณยุกต์, line breaking ผ่านชุดทดสอบไทยของเราเอง (reftest + corpus) ทุก commit |

**เครื่องอ้างอิง R1:** x86-64 4 core ระดับ laptop ปี 2019 (เทียบเท่า Core i5-8250U), RAM 8 GB, SSD, Windows 11 · R2 = GitHub Actions runner (ใช้ gate ใน CI) · ตัวเลขทางการของโปรเจกต์คือ R1, ตัวเลข R2 ใช้จับ regression

**Cold start** = เปิดครั้งแรกหลัง reboot (ไฟล์ binary ไม่อยู่ใน page cache) ไม่นับครั้งแรกหลังติดตั้ง/อัปเดตที่ antivirus สแกนไฟล์ใหม่ · **Warm start** = binary อยู่ใน page cache แต่ไม่มี process ของ ResinCore Browser ค้างอยู่

---

## 2. จุดอ่อนของร่างแรกและสิ่งที่เปลี่ยน

| # | จุดอ่อน/สิ่งที่ตกหล่นในร่างแรก | ข้อเสนอ | อ้างอิง |
|---|---|---|---|
| 1 | 4 process (browser/net/renderer/GPU) + pre-spawn renderer ภายใต้ 50 MB ไม่สมจริง: แค่ driver ของ GPU หลัง init `wgpu` ก็กินแรมหลักสิบ MB ที่เราควบคุมไม่ได้ | **Lean process model**: browser (รวม compositor) + network + renderer · rasterize ด้วย CPU ใน renderer · GPU process เป็นทางเลือกที่เปิดทีหลังเมื่อมีตัวเลขรองรับ | §3, [ADR 0008](decisions/0008-lean-process-model-and-software-first-rendering.md) |
| 2 | init `wgpu` (สร้าง device D3D12/Vulkan) ใช้ 100–300 ms ตอน cold ซึ่งกิน budget 300 ms ทั้งก้อน | เฟรมแรกวาดด้วย software rasterizer ของเราเองและ present แบบ software เสมอ · GPU init หลังเฟรมแรก (หรือไม่ init เลยใน lean mode) | §7, §9 |
| 3 | "Pre-spawn renderer 1 ตัว" ขัดกับทั้ง startup และ RAM ถ้าทำก่อนเฟรมแรก | spawn หลังเฟรมแรก, priority ต่ำ, นับรวมใน budget 50 MB (จัดสรร 4 MB) | §8, §9 |
| 4 | เป้าเวลา/แรมไม่มีนิยามและไม่มีเครื่องอ้างอิง | นิยามใน §1 | [ADR 0012](decisions/0012-measurement-definitions.md) |
| 5 | "benchmark ห้ามถดถอยเกิน 5%" วัดด้วย wall-clock บน CI runner ที่ใช้ร่วมกันไม่ได้ (noise เกิน 5%) | gate 5% ใช้กับ **ตัวชี้วัดที่ deterministic** (จำนวน instruction, จำนวน/ขนาด allocation, page fault, ขนาด binary) · wall-clock ใช้ gate แบบ budget สัมบูรณ์ + รันจริงบน R1 ก่อน release | §16 |
| 6 | รายการ crate ที่ได้รับยกเว้น `unsafe` ไม่ครบ และ `unsafe` ส่วนใหญ่จริง ๆ อยู่ใน dependency | นโยบาย unsafe + การคัด dependency | [ADR 0011](decisions/0011-dependency-and-unsafe-policy.md) |
| 7 | ส่วนประกอบที่หายไป: encoding (TIS-620/windows-874 สำคัญกับเว็บไทยเก่า), storage, image, compositor, accessibility, input/IME, devtools, profile, Unicode data, crash handling, update | เพิ่มใน §15 และ roadmap | §15 |
| 8 | "Tab discarding เก็บ state ลงดิสก์" ไม่ระบุว่า state อะไร — serialize DOM + JS heap ทำไม่ได้จริง | discard = เก็บ URL, session history, scroll, form data แล้ว reload เมื่อกลับมา · มีขั้น "freeze" ก่อน discard | §8.4 |
| 9 | JS เริ่มเฟส 4 แต่ DOM ถูกออกแบบตั้งแต่เฟส 1 เสี่ยงต้องรื้อ | DOM ต้อง "JS-ready" ตั้งแต่วันแรก (NodeId มี generation, event loop, wrapper table) · front-end ของ ResinCoreScript (lexer/parser + test262 harness) เริ่มเป็นงานคู่ขนานตั้งแต่เฟส 2 | §6, §12 |
| 10 | Site-per-process ชนกับเป้า RAM โดยตรง | นโยบาย isolation แบบมีเพดานจำนวน process + ลด attack surface ของ Spectre ด้วยการไม่มี JIT/SharedArrayBuffer/timer ละเอียด | §3.3 |
| 11 | ภาษาไทย: ไม่พูดถึงที่มา/license ของ dictionary, font fallback, shaping ของฟอนต์ที่ไม่มี GPOS | §10 | §10 |
| 12 | ไม่มีระบบอัปเดต, packaging, code signing | `resincore-update` | §14, [design/auto-update.md](design/auto-update.md) |
| 13 | `panic = "abort"`: panic ใน browser process = เสีย session ทั้งหมด | session journal เขียนต่อเนื่อง, network/renderer restart ได้, panic hook เขียน crash record | §13.6 |
| 14 | WPT ส่วนใหญ่ต้องใช้ JS (`testharness.js`) จึงใช้ไม่ได้ก่อนเฟส 4 | เฟส 1–3 ใช้ data-driven tests (html5lib-tests, urltestdata, css-parsing-tests) + reftest | §16 |
| 15 | สร้าง crate เปล่าครบทุกตัวตั้งแต่ต้น | สร้าง crate เมื่อเฟสของมันเริ่ม | [ADR 0001](decisions/0001-workspace-layout.md) |

---

## 3. Process model

### 3.1 ภาพรวม (lean model — ค่าเริ่มต้น)

```
┌────────────────────────────────────────────────────────────┐
│ Browser process (trusted)                    resincore        │
│  ├─ UI thread: shell UI, tabs, address bar, input routing  │
│  ├─ Compositor thread: รวม chrome + tile ของแต่ละแท็บ, present │
│  ├─ Profile: history, bookmarks, settings, session journal │
│  └─ Process manager, IPC broker, permission/policy engine  │
└───┬───────────────────────────┬────────────────────────────┘
    │ IPC (typed, validated)    │ IPC
┌───▼──────────────────┐   ┌────▼─────────────────────────────┐
│ Network process      │   │ Renderer process(es)  sandboxed  │
│ resincore --type=net    │   │ resincore --type=renderer           │
│ DNS, TLS, HTTP,      │   │ HTML→DOM→Style→Layout→Paint      │
│ cache, cookies       │◄──┤ ResinCoreScript, image decode,      │
│ (sandbox ระดับกลาง)   │   │ CPU raster → tile (shared memory)│
└──────────────────────┘   └──────────────────────────────────┘
          ┆ (ทางเลือก, เฟส 5+) GPU process: resincore --type=gpu
```

หลักการ:

- **Binary เดียว หลายบทบาท** (`resincore --type=<role>`): code page ถูกแชร์ระหว่าง process โดย OS (file-backed) จึงไม่ถูกนับซ้ำ และไม่มีปัญหา version ไม่ตรงกันระหว่าง process (ดูข้อยกเว้นตอนอัปเดตใน §14)
- **Renderer ไม่แตะ GPU, ไฟล์, หรือเครือข่าย** — ทุกอย่างผ่าน IPC ไปที่ browser/network
- **Rasterize ใน renderer ด้วย CPU** ลง tile ที่เป็น shared memory: โค้ดที่จับข้อมูลไม่น่าเชื่อถือ (ฟอนต์เว็บ, รูปภาพ, display list) อยู่ใน sandbox ทั้งหมด compositor ใน browser process ทำแค่ blit/blend tile ซึ่งเป็นโค้ดเล็กและตรวจง่าย
- **Compositor อยู่ใน browser process** เป็น thread แยก: scroll และ animation พื้นฐานทำงานได้โดยไม่รอ main thread ของ renderer

### 3.2 ทำไมไม่มี GPU process ตั้งแต่ต้น (ข้อแลกเปลี่ยนที่ต้องพูดตรง ๆ)

| ประเด็น | GPU process + `wgpu` ตั้งแต่ต้น | Lean (software-first) |
|---|---|---|
| RAM แท็บเปล่า | process เพิ่ม ~8–15 MB + driver 30–80 MB (ขึ้นกับ vendor, ควบคุมไม่ได้) → เกิน 50 MB แทบแน่นอน | ไม่มีต้นทุนนี้ |
| Cold start | device init 100–300 ms | 0 |
| Scroll/animation ที่ 1080p | ลื่นมาก | blit เต็มจอ ~8 MB/เฟรม ทำได้ที่ 60 fps บน CPU ปัจจุบัน |
| 4K / HiDPI, CSS transform หนัก, video | จำเป็น | ไม่พอ — ต้องเปิด GPU mode |
| ความเสี่ยง driver crash | แยกออกจาก browser | ไม่มี driver ใน lean mode |

**ข้อสรุป:** เป้า 50 MB กับ "GPU process เสมอ" ไปด้วยกันไม่ได้ เราเลือกรักษาเป้า 50 MB เป็นค่าเริ่มต้น และทำ GPU compositing เป็น **โหมดที่เปิดอัตโนมัติเมื่อคุ้ม** (จอ > 1440p, มี video, มี animation ต่อเนื่อง) โดยยอมรับว่าในโหมดนั้นตัวเลข RAM จะรายงานแยก (ดูคำถามเปิดข้อ 1) ตำแหน่งของโค้ด GPU (thread ใน browser process หรือ process แยก) ตัดสินใจตอนเริ่มเฟส 5 จากตัวเลขจริง `wgpu` ยังเป็น abstraction ที่จะใช้ตามที่แผนอนุญาต

### 3.3 นโยบายจำนวน renderer และ site isolation

- หน่วยของการแยกคือ **site** (scheme + registrable domain) ต้องมี Public Suffix List (ฝังเป็นตาราง static ที่ xtask สร้าง)
- ค่าเริ่มต้น: **1 renderer ต่อ site ต่อ browsing context group** · แท็บจาก site เดียวกันแชร์ renderer ได้ (ตามร่างแรก)
- **เพดาน process** ปรับตาม RAM ของเครื่อง (เช่น 8 GB → renderer สูงสุด 12 ตัว) เมื่อถึงเพดาน: discard แท็บเบื้องหลังที่เก่าที่สุดก่อน แล้วจึงยอมให้ site ต่างกันที่ **ไม่มี credential/ไม่ login** แชร์ process
- Site ที่ผู้ใช้ login (มี cookie แบบ session/auth) หรืออยู่ในรายการ sensitive ได้ process ของตัวเองเสมอ ไม่ถูกแชร์
- Cross-site iframe: เฟส 3–4 render ใน process เดียวกับหน้าแม่ (in-process iframe) แต่ network process บังคับ CORB/ORB เพื่อไม่ให้ข้อมูลข้าม site ที่ renderer ไม่ควรอ่านเข้ามาใน process · Out-of-process iframe เป็นงานเฟส 6+
- Spectre: ResinCoreScript ไม่มี JIT, ไม่มี `SharedArrayBuffer` จนกว่าจะมี cross-origin isolation, `performance.now()` ลดความละเอียด (≥ 100 µs + jitter) — สิ่งนี้ **ลด** แต่ไม่ **กำจัด** ช่องทาง side-channel จึงยังต้องมี ORB + การแยก site ที่ login

### 3.4 วงจรชีวิต process

1. `resincore` เริ่ม → ตรวจ single-instance (lock + local IPC endpoint ต่อ profile) ถ้ามีตัวเดิมอยู่ ส่ง URL/คำสั่งไปแล้วออก (< 30 ms)
2. วาดเฟรมแรกของ shell (ไม่มี process ลูก)
3. หลังเฟรมแรก: spawn network process → spawn renderer สำรอง 1 ตัว (idle priority)
4. Navigation: browser เลือก/สร้าง renderer ตามนโยบาย §3.3 แล้ว "lock" renderer นั้นกับ site
5. Renderer crash → แท็บแสดงหน้า crash + ปุ่ม reload · network crash → restart อัตโนมัติ, request ที่ค้าง fail แบบ retry ได้ · browser crash → เปิดใหม่จาก session journal

---

## 4. IPC และ validation

Crate: `resincore-ipc` (เริ่มเฟส 3) ออกแบบโดยถือว่า **renderer เป็นศัตรูเสมอ**

### 4.1 Transport

| OS | Control channel | ข้อมูลก้อนใหญ่ |
|---|---|---|
| Windows | named pipe แบบไม่ระบุชื่อสาธารณะ ส่ง handle ผ่าน inheritance ตอน spawn | section object (shared memory), ส่ง handle ด้วย `DuplicateHandle` โดย browser เท่านั้น |
| Linux | `socketpair(AF_UNIX, SOCK_SEQPACKET)` | `memfd` + sealing, ส่ง fd ด้วย `SCM_RIGHTS` |
| macOS | `socketpair` (เฟส 3), พิจารณา Mach port ภายหลัง | POSIX shm/`mach_vm` ส่งผ่าน fd |

ไม่มี endpoint ที่มีชื่อ global ให้ process อื่นแย่ง (ยกเว้น single-instance endpoint ซึ่งรับเฉพาะคำสั่ง "เปิด URL" และ validate เหมือน input จากภายนอก)

### 4.2 Wire format

- เขียนเอง ไม่ใช้ serde: frame = `u32 length (≤ 1 MiB) | u16 interface | u16 message id | payload`
- Payload เข้ารหัสด้วย trait `Encode`/`Decode` (สร้างด้วย `macro_rules!` ไม่ใช้ proc-macro) little-endian, ความยาวนำหน้า, **ทุก collection มีเพดานจำนวนสมาชิกใน type** (`BoundedVec<T, N>`, `BoundedString<N>`), ไม่มี recursion ไม่จำกัด, ห้าม trailing bytes
- ข้อมูลใหญ่กว่า 64 KiB (response body, tile, รูป) ส่งเป็น shared memory handle ไม่ copy ผ่าน pipe
- Handshake ตอนเชื่อมต่อ: build id ต้องตรงกัน (binary เดียวกัน) ไม่ตรง → ปิด channel

### 4.3 Validation (ฝั่ง trusted)

1. **Decode แบบเข้มงวด** — decode ไม่ผ่าน = bad message
2. **State check** — ข้อความต้องถูกต้องตาม state machine ของ channel (เช่น `DidCommitNavigation` ต้องตามหลัง `StartNavigation` ที่ browser อนุมัติ)
3. **Capability check** — ทุก resource อ้างด้วย id ที่ browser ออกให้ต่อ channel (index ในตารางของ channel นั้น) renderer เดา id ของ renderer อื่นไม่ได้เพราะตารางแยกกัน
4. **Origin lock** — renderer ที่ lock กับ site A ขอ cookie, storage, หรือ commit URL ของ site B ไม่ได้ ไม่ว่าข้อความจะอ้างอะไร
5. **Quota** — อัตราข้อความ, จำนวน request ค้าง, ขนาด shared memory ต่อ renderer มีเพดาน
6. **Bad message = kill** — browser ฆ่า renderer ทันทีและบันทึกเหตุผล ไม่พยายาม "ซ่อม" ข้อความ

ทุก interface มี fuzz target ที่ป้อน byte มั่วให้ decoder + state machine ฝั่ง browser (ข้อกำหนดของเฟส 3)

---

## 5. Sandbox ราย OS

Crate: `resincore-sandbox` (เริ่มเฟส 3) · หลักการ: **ลดสิทธิ์ก่อนแตะ byte แรกจากเว็บ** — renderer เปิด channel, map ฟอนต์/ทรัพยากรที่ต้องใช้, แล้ว "lockdown" ก่อนรับ navigation แรก

| OS | Renderer | Network process |
|---|---|---|
| **Windows** | AppContainer (เป้าหมาย: Less Privileged AppContainer) ไม่มี capability · Job object (ห้ามสร้าง process ลูก, จำกัด UI handle) · integrity level ต่ำ · mitigation policy: win32k lockdown (renderer ไม่วาดหน้าจอเอง), ACG (ไม่มี JIT จึงเปิดได้), CIG, strict handle check, ปิด extension point | restricted token + Job object · เข้าถึงได้เฉพาะ cache dir ของ profile + เครือข่าย |
| **Linux** | `no_new_privs` · user namespace + pid/net/mount/ipc namespace (ไม่มีเครือข่าย, root ว่าง) · seccomp-bpf allowlist · Landlock ถ้า kernel รองรับ | seccomp-bpf (อนุญาต socket) + Landlock จำกัดไฟล์ที่ cache dir |
| **macOS** | Seatbelt profile (`sandbox_init`): deny default, ไม่มี file/network/mach lookup นอก allowlist | Seatbelt: อนุญาต outbound network + cache dir |

ข้อควรรู้และ fallback:

- **Linux:** distro บางตัว (เช่น Ubuntu 24.04+) จำกัด unprivileged user namespace ผ่าน AppArmor → ถ้าสร้าง namespace ไม่ได้ ใช้ seccomp + Landlock อย่างเดียวและแสดงสถานะ "sandbox ลดระดับ" ใน `resincore://sandbox` · ไม่มี setuid helper
- **Windows:** AppContainer ทำให้เข้าถึงฟอนต์/ไฟล์ระบบบางส่วนไม่ได้ → browser เป็นผู้เปิดไฟล์ฟอนต์แล้วส่ง section handle แบบ read-only ให้ renderer
- **macOS:** `sandbox_init` ถูกประกาศ deprecated แต่เป็นกลไกเดียวกับที่ browser อื่นใช้ ยอมรับความเสี่ยงนี้
- ทุก OS: ถ้า lockdown ล้มเหลว renderer **ต้องไม่รับเนื้อหาเว็บ** (fail closed) ยกเว้นผู้ใช้เปิด flag สำหรับ debug อย่างชัดแจ้ง
- Sandbox ต้องใช้ FFI (`windows-sys`, `libc`) และ `unsafe` — เป็น crate ยกเว้นตาม [ADR 0011](decisions/0011-dependency-and-unsafe-policy.md)
- ทดสอบ: ชุด "escape test" ที่รันใน renderer จริง พยายามเปิดไฟล์, socket, process, registry แล้วต้องล้มเหลวทุกข้อ รันใน CI ทุก OS

---

## 6. Data structures หลัก

### 6.1 Arena DOM (`resincore-dom`)

```
struct NodeId { index: u32, generation: u32 }      // handle เดียวที่ทั้ง engine และ JS ใช้

struct Node {                                       // เป้า: ≤ 48 byte
    parent, first_child, last_child,
    prev_sibling, next_sibling: u32,                // index (u32::MAX = none)
    kind: NodeKind (u8), flags: u16,                // dirty bits, in-document, has-wrapper ...
    name: Atom (u32),                               // tag name ที่ intern แล้ว
    data: u32,                                      // index ไป side table ตาม kind
    generation: u32,
}
```

- 1 เอกสาร = 1 arena (`Vec<Node>` + free list) ลบ node = คืน slot + เพิ่ม generation → handle เก่า (รวมที่ JS ถืออยู่) ตรวจได้ว่าตายแล้ว ไม่มี use-after-free เชิงตรรกะ
- **Side table แยกตามความถี่การใช้:** `ElementData` (attribute list, class list, id), `TextData` (ช่วง offset ใน text buffer ของเอกสาร), `RareData` (event listener, shadow root, form state) — node ทั่วไปไม่จ่ายแรมให้ของที่ไม่ได้ใช้
- Attribute: pool ร่วมของเอกสาร โดย element ถือช่วงต่อเนื่องใน pool (ร่างเดิมเขียน `SmallVec` แบบ inline — เปลี่ยนใน [design/phase-1.md §7.1](design/phase-1.md#71-โครงข้อมูล) เพราะ `SmallVec` เป็น crate ภายนอกและ inline ทำให้ element ที่ไม่มี attribute จ่ายแรมเกิน), ชื่อเป็น `Atom`, ค่าเป็นช่วงใน string buffer (ค่าเป็น `Atom` สำหรับ class/id มาพร้อม selector matching ในเฟส 2)
- ไม่มี `Rc<RefCell<>>` · การ mutate ผ่าน `&mut Document` เท่านั้น ซึ่งทำให้ borrow checker บังคับเรื่อง invalidation ให้
- **JS-ready ตั้งแต่เฟส 1:** flag `has-wrapper`, ตาราง `NodeId → wrapper`, mutation ทุกชนิดผ่านจุดเดียว (เพื่อรองรับ MutationObserver, live collection, และ dirty marking ภายหลัง)

### 6.2 String interning (`resincore-common`)

- `Atom(u32)`: bit สูงสุดแยก **static atom** (tag, attribute, CSS property/keyword ที่รู้ล่วงหน้า — ตาราง perfect hash ที่ xtask สร้างตอน build, อยู่ใน `.rodata`, แชร์ทุก process, heap = 0) กับ **dynamic atom** (อยู่ใน `AtomTable` ที่เอกสารเป็นเจ้าของ, ไม่มี refcount, ถูกคืนทั้งตารางเมื่อเอกสารถูกทิ้ง — [ADR 0014](decisions/0014-atom-table-per-document.md) เปลี่ยนจากร่างเดิมที่เป็นตารางต่อ process + refcount)
- เปรียบเทียบ = เทียบ `u32` · CSS property id เป็น enum ที่ map ตรงกับ static atom
- ASCII case-insensitive matching ของ HTML ทำก่อน intern (tokenizer ส่งชื่อเป็น lowercase) ไม่ทำตอน match · ตาราง static สร้างด้วย `cargo xtask gen atoms` แล้ว commit (ไม่มี `build.rs`)

### 6.3 Shared `ComputedStyle` (`resincore-css`)

- `ComputedStyle` ไม่ใช่ struct ก้อนเดียว แต่เป็นชุด **style group** ที่แต่ละกลุ่มเป็น `Arc`: `InheritedText`, `Font`, `Box`, `Position`, `Background`, `Border`, `Effects`, `Rare` …
- กลุ่มที่ inherit ทั้งก้อน: ลูกชี้ `Arc` เดียวกับแม่ถ้าไม่มี property ในกลุ่มถูก override (กรณีส่วนใหญ่) → node ข้อความและ element ธรรมดาเกือบไม่มีต้นทุน style
- **Style sharing cache:** element พี่น้องที่มี tag/class/attribute/state เดียวกันและแม่มี style เดียวกัน ใช้ `ComputedStyle` เดียวกันโดยไม่ต้อง cascade ใหม่
- **Group interning:** hash เนื้อหากลุ่ม → ถ้ามีอยู่แล้วใช้ `Arc` เดิม (เช่น `Border` ค่าเริ่มต้นมีตัวเดียวทั้ง process)
- Selector matching: rule hash แยกตาม id/class/tag + bloom filter ของ ancestor · invalidation ตาม invalidation set (เฟส 3+)
- UA stylesheet ถูก parse ตอน build (xtask) เป็นตาราง static ไม่ parse ตอน startup

### 6.4 Layout และ fragment (`resincore-layout`)

- **Box tree** (ผลจาก DOM + style) และ **fragment tree** (ผลของ layout: ตำแหน่ง/ขนาดสุดท้าย, immutable) แยกกันตามแนว LayoutNG · ทั้งคู่อยู่ใน arena ต่อเอกสาร
- Fragment immutable → cache ได้ตาม (box, constraint space) ทำ incremental layout โดยใช้ fragment เดิมของ subtree ที่ไม่ dirty
- Inline layout: text ถูกแบ่งเป็น item list แบน (ไม่ใช่ tree ของ inline box) ผล shaping cache ตาม (font, script, text run)
- Text เก็บเป็น UTF-8 buffer เดียวต่อเอกสาร · JS string ใช้ WTF-16/Latin-1 แบบ dual representation (ดู §12)

---

## 7. Rendering pipeline

```
Network bytes ─► Encoding decode (Encoding Standard: UTF-8, windows-874/TIS-620, ...)
              ─► HTML tokenizer ─► Tree builder ─► DOM (arena)
                    │ (preload scanner: เห็น <link>/<img>/<script> ล่วงหน้า)
CSS bytes ─► CSS parser ─► Stylesheet ─► Rule index
DOM + Rule index ─► Cascade ─► ComputedStyle (shared)
              ─► Box tree ─► Layout ─► Fragment tree
              ─► Paint ─► Display list (ต่อ layer)
              ─► CPU raster (renderer, worker thread) ─► Tile (shared memory)
              ─► Compositor (browser process) ─► present
```

รายละเอียดที่ต่างจากร่างแรก:

- **Streaming + incremental:** tokenizer/tree builder ทำงานตาม chunk ที่มาจาก network, first paint เกิดได้ก่อนเอกสารโหลดจบ, ทุกขั้นมี dirty bit และทำเฉพาะส่วนที่เปลี่ยน
- **Threads ใน renderer (จำกัดจำนวนเพื่อประหยัดแรม):** main (parse, style, layout, paint, script), raster worker 1–2 ตัว, IPC thread 1 ตัว
- **Display list** เป็นรูปแบบแบน, serialize ได้, ไม่มี pointer → validate และ fuzz ได้ และเป็นจุดต่อกับ GPU mode ในอนาคตโดยไม่ต้องแก้ layout/paint
- **Tile:** 256×256 px, RGBA premultiplied · เก็บเฉพาะ viewport + ขอบ prerender (ค่าเริ่มต้น 0.5–1 หน้าจอตามทิศ scroll) · tile นอกช่วงถูกทิ้งและ raster ใหม่จาก display list เมื่อ scroll กลับ
- **Compositor:** scroll, pinch-zoom, และ animation ของ `transform`/`opacity` ทำที่ compositor thread โดยไม่รอ renderer
- **Present:** ค่าเริ่มต้น software present (ผ่าน surface ของ OS) · GPU mode ใช้ `wgpu` อัป tile เป็น texture — init หลังเฟรมแรกเสมอ
- **Software rasterizer ของเราเอง** (`resincore-gfx`): path fill แบบ coverage accumulation, gradient, image scaling, glyph raster · SIMD ผ่าน `std::arch` เฉพาะจุดที่วัดแล้วคุ้ม (ต้องใช้ `unsafe` — crate ยกเว้น)
- **Image:** decode ใน renderer (sandbox) ตามขนาดที่แสดงจริง, decode แบบ lazy เมื่อใกล้ viewport, ทิ้ง bitmap ที่ออกนอกจอแล้ว decode ใหม่จาก cache ของ network เมื่อจำเป็น

---

## 8. Memory budget

ตัวเลขด้านล่างเป็น **budget ที่ใช้ออกแบบและ gate ใน CI** ไม่ใช่ผลวัด (ยังไม่มีโค้ด) แต่ละเฟสต้องรายงานผลวัดจริงเทียบตารางนี้ หน่วย MB, หน้าต่าง 1280×800 @1x (1 buffer เต็มหน้าต่าง = 4.1 MB)

### 8.1 แท็บเปล่า (เป้า < 50 MB รวมทุก process)

| Process | รายการ | Budget |
|---|---|---|
| **Browser** | runtime + data private ของ binary 2 · UI state 3 · UI font (ฝังใน binary) + glyph atlas 2 · backbuffer 4.1 · compositor 1 · profile/history index/session 2 · thread stack + IPC 1 · สำรอง 3.9 | **19** |
| **Network** | runtime 2 · `rustls` config + root store (สร้างเมื่อเชื่อมต่อครั้งแรก) 1.5 · connection pool/buffer 1 · cache index + cookie + DNS 1.5 · สำรอง 1 | **7** |
| **Renderer (แท็บที่เปิดอยู่)** | runtime 2 · atom + UA style (static) 0.3 · DOM/style/layout ของหน้าเปล่า 0.5 · glyph cache 1.5 · tile 4.1 · display list 0.2 · IPC 0.5 · ResinCoreScript realm (สร้างเมื่อมี script เท่านั้น) 0–1.5 · สำรอง 2.4 | **13** |
| **Renderer สำรอง** | process ที่ยัง lazy ทั้งหมด ไม่มี tile ไม่มี realm | **4** |
| GPU | ไม่มีใน lean mode | 0 |
| | **รวม** | **43** (เหลือ 7) |

หมายเหตุ: หน้า New Tab ถูกวาดโดย shell เอง (native UI) จึงไม่ต้องมี renderer เลย — กรณีนั้นรวมประมาณ 30 MB · benchmark วัดทั้งสองกรณี (`NTP` และ `about:blank` ใน renderer) และทั้งคู่ต้อง < 50 MB

### 8.2 หน้า static (เป้า < 30 MB ต่อแท็บ = private ของ renderer + tile ของแท็บนั้น)

ชุดอ้างอิง "static-10": หน้าบทความ 10 หน้าที่บันทึกไว้ใน repo (ไทย 6, อังกฤษ 4), ~2–5 พัน node, รูป 5–15 รูป, ไม่มี script

| รายการ | Budget |
|---|---|
| Runtime + IPC | 2.5 |
| DOM (≤ 120 byte/node เฉลี่ยรวม attribute) + text buffer | 1.0 |
| Stylesheet ที่ parse แล้ว + rule index | 1.5 |
| ComputedStyle (แชร์) | 0.5 |
| Box + fragment tree | 1.5 |
| Shaping cache + glyph cache (ไทย + ละติน) | 3.0 |
| รูปที่ decode แล้ว (เฉพาะใกล้ viewport, ตามขนาดแสดงผล) | 6.0 |
| Tile: viewport + prerender 1 หน้าจอ | 8.2 |
| Display list | 0.5 |
| สำรอง | 2.3 |
| **รวม** | **27** |

source bytes ของ HTML/CSS ไม่ถูกเก็บใน renderer หลัง parse (view-source ดึงจาก cache ของ network)

### 8.3 กลไกบังคับ budget

- **Memory accounting ต่อ subsystem:** allocator wrapper แบบนับ (เปิดใน build สำหรับ benchmark) รายงาน byte ต่อ arena/ต่อ crate → หน้า `resincore://memory` และไฟล์ JSON ที่ CI ใช้ gate
- **Arena ต่อเอกสาร:** ปิดเอกสาร = คืนทั้ง arena ไม่มี fragmentation สะสม
- **Memory pressure:** browser ติดตามแรมรวม เมื่อเกินเกณฑ์ → ส่งสัญญาณให้ renderer ทิ้ง cache (glyph, shaping, รูป, tile นอกจอ) → freeze → discard
- **Linux:** ตั้ง `MALLOC_ARENA_MAX` ให้ process ลูกตอน spawn เพื่อไม่ให้ glibc สร้าง arena ต่อ thread (ดู [ADR 0006](decisions/0006-allocator.md))

### 8.4 Tab lifecycle

`active → background (หยุด raster, ลด timer) → frozen (หยุด task queue, ทิ้ง tile/รูป/glyph cache) → discarded (ฆ่า renderer ถ้าไม่มีแท็บอื่นใช้; เก็บ URL, session history, ตำแหน่ง scroll, ค่าฟอร์มใน session journal) → reload เมื่อผู้ใช้กลับมา`

ไม่ discard แท็บที่กำลังเล่นเสียง, มีฟอร์มที่กรอกค้างและกู้ไม่ได้, กำลัง upload/download, หรือผู้ใช้ pin ไว้

---

## 9. Startup budget

เป้า: cold < 300 ms, warm < 100 ms (R1) · budget ภายในตั้งให้ต่ำกว่าเป้าเพื่อเหลือที่ให้ความแปรปรวนของเครื่อง

| ขั้น | Cold (ms) | Warm (ms) |
|---|---|---|
| สร้าง process + loader + static init | 25 | 12 |
| Page-in binary จากดิสก์ (เฉพาะ cold) | 60 | 0 |
| Parse args, หา profile dir, single-instance check | 5 | 4 |
| อ่าน settings + session stub (ไฟล์เดียว ≤ 4 KiB) | 5 | 2 |
| Event loop + สร้างหน้าต่าง | 45 | 35 |
| UI font (ฝังใน binary) + raster glyph ของ chrome | 10 | 8 |
| สร้าง + raster เฟรมแรกของ shell (CPU) | 10 | 8 |
| Present | 15 | 10 |
| **รวม (budget ภายใน)** | **175** | **79** |
| สำรองถึงเป้า | 125 | 21 |

กฎที่ทำให้ตารางนี้เป็นจริง:

1. **ก่อนเฟรมแรก ห้าม:** spawn process, เปิด socket, init GPU, enumerate ฟอนต์ระบบ, อ่าน history/bookmark ทั้งก้อน, parse CSS/HTML ใด ๆ, สร้าง thread เกิน 2 ตัว, ตรวจอัปเดต
2. **UI font ฝังใน binary** (subset ละติน + ไทย, license OFL) → เฟรมแรกไม่ต้องแตะฟอนต์ระบบ และหน้าตา shell เหมือนกันทุกเครื่อง
3. **Font index cache บนดิสก์** สำหรับเนื้อหาเว็บ: สร้าง/ตรวจความสดหลังเฟรมแรกใน background, map ไฟล์ฟอนต์เมื่อใช้จริง
4. **ขนาด binary มี budget** (เฟส 0: วัดได้ 2.6 MB รวม `aws-lc-rs`, CI gate 4 MiB, เฟส 3: < 12 MB, 1.0: < 20 MB) เพราะ cold start แปรตามจำนวน page ที่ต้องอ่านจากดิสก์ · เป้า: page ที่ถูกแตะก่อนเฟรมแรก ≤ 2 MB · ทดลอง function ordering/PGO ในเฟส 3
5. **ไม่มี static constructor และ lazy global ที่แพง** ก่อนเฟรมแรก · import DLL/shared library ให้น้อยที่สุด (Windows: static CRT)
6. **หลังเฟรมแรก (ไม่นับใน 300 ms แต่มี budget ของตัวเอง):** spawn network + renderer สำรอง, โหลด history index, session restore (แท็บเบื้องหลังเป็น discarded จนกว่าจะคลิก), font index · เป้า "พิมพ์ URL แล้ว Enter ได้ผลทันที" < 500 ms จาก process creation
7. **วัดทุก commit:** `resincore --bench-startup` พิมพ์ timestamp ของแต่ละขั้นแล้วออกหลังเฟรมแรก (ดู §16)

ความเสี่ยงที่ควบคุมไม่ได้ทั้งหมด: antivirus real-time scan, เวลา present ของ compositor ของ OS, ดิสก์ HDD (ไม่อยู่ในเป้า — เครื่องอ้างอิงเป็น SSD)

---

## 10. ภาษาไทย

Crate: `resincore-text` (เริ่มเฟส 2) · นี่คือจุดขายหลัก จึงออกแบบให้ **ทุกส่วนของ browser ใช้ segmenter ตัวเดียวกัน**: line breaking, double-click เลือกคำ, Ctrl+ลูกศร, find-in-page, และ `Intl.Segmenter` ใน ResinCoreScript

### 10.1 ตัดคำและ line breaking

ชั้นการทำงาน:

1. **UAX #14** เต็มรูปแบบสำหรับทุก script (pair table + rule LB1–LB31) · อักษรไทยอยู่ใน class `SA` (complex context) ซึ่ง UAX #14 ไม่ให้คำตอบ จึงส่งช่วง `SA` ต่อเนื่องไปชั้นถัดไป
2. **Thai Character Cluster (TCC):** แบ่งช่วงไทยเป็น cluster ตามกฎโครงสร้างอักขรวิธี (พยัญชนะ + สระบน/ล่าง + วรรณยุกต์ + สระหน้า/หลังที่แยกไม่ได้) — **ห้ามตัดบรรทัดกลาง cluster ไม่ว่ากรณีใด** และเป็น fallback เมื่อ dictionary ไม่รู้จักคำ
3. **Dictionary segmentation:** maximal matching แบบมองไปข้างหน้า 3 คำ (เลือกชุดคำที่ครอบคลุมยาวสุด แล้วตัดคำแรก) + heuristic สำหรับคำนอก dictionary (ขยายไปจนถึงขอบ TCC ที่คำถัดไปเริ่ม match ได้), ไม่ตัดหน้า `ๆ` `ฯ` และเครื่องหมายปิด, ตัวเลขไทย/อารบิกติดกับหน่วยตามกฎ UAX #14
4. **ตัวควบคุมจากผู้เขียนหน้า:** U+200B (ZWSP), `<wbr>`, U+2060 (word joiner), `word-break`, `overflow-wrap`, `line-break` มีลำดับเหนือ dictionary เสมอ

Dictionary:

- compile ตอน build (xtask) เป็น **double-array trie แบบ static** ฝังใน `.rodata` → ไม่มี heap, ไม่มีเวลาโหลด, แชร์ทุก process · เป้าขนาด ≤ 600 KiB สำหรับ ~40–60k คำ
- **ที่มาของรายการคำต้องมี license ที่เข้ากับ AGPL-3.0** (license ของ ResinCore Browser; ตัวเลือก: รายการคำ CC0 ของชุมชน NLP ไทย, รายการของ Unicode/ICU ภายใต้ Unicode License) — ห้ามใช้รายการที่ห้ามใช้เชิงพาณิชย์หรือมีเงื่อนไขที่ขัดกับ AGPL · ต้องตรวจ license ก่อนเริ่มเฟส 2 (คำถามเปิดข้อ 4)
- ผู้ใช้เพิ่มคำเองได้ (user dictionary ขนาดเล็กใน profile, trie แบบ dynamic แยกต่างหาก)
- ผล segmentation cache ต่อ text node, invalidate เมื่อข้อความเปลี่ยน

คุณภาพ: ชุดทดสอบของเราเอง (ข่าว, ราชการ, ภาษาพูด, ชื่อเฉพาะ, ไทยปนอังกฤษ/ตัวเลข/emoji) วัด F1 ของขอบคำ และ **อัตราการตัดกลาง cluster ต้องเป็น 0** · เป้าเฟส 2: F1 ≥ 0.93 · เส้นทางพัฒนา (เฟส 6+): โมเดลสถิติขนาดเล็กสำหรับคำนอก dictionary โดย dictionary ยังเป็นค่าเริ่มต้นเพราะ deterministic และเล็ก

ภาษาเพื่อนบ้าน (ลาว, เขมร, พม่า) ใช้โครงเดียวกัน (class `SA`) — เฟส 6+ ระหว่างนี้ fallback เป็นการตัดตาม cluster

### 10.2 Font, shaping, mark positioning

เขียน OpenType layout engine เอง (ถือเป็นส่วน engine) ขอบเขตตามลำดับ:

- **Font parsing:** `cmap`, `head`, `hhea`, `hmtx`, `maxp`, `loca`, `glyf`, `OS/2`, `name`, `post`, `GDEF`, `GSUB`, `GPOS` (เฟส 2) → `CFF`, variable font, WOFF/WOFF2 (เฟส 5) · parser ทุกตัว bounds-check ทั้งหมดและมี fuzz target (ฟอนต์เว็บคือ input ไม่น่าเชื่อถือ)
- **Shaper ไทย:**
  - Reorder/decompose ก่อน shaping: `ำ` (U+0E33) → นิคหิต + `า` โดยนิคหิตต้องอยู่ **ก่อน** วรรณยุกต์ (น้ำ = น + ◌ํ + ◌้ + า)
  - GSUB: `ccmp`, `locl`, `liga` (lookup type 1–4, 6) · GPOS: `mark` (mark-to-base: สระบน/ล่างกับพยัญชนะ), `mkmk` (mark-to-mark: วรรณยุกต์ซ้อนบนสระบน), `kern` (type 1, 2, 4, 5, 6)
  - กรณีเฉพาะไทยที่ต้องผ่าน reftest: วรรณยุกต์บนพยัญชนะไม่มีสระบน (ต้องลดระดับ), วรรณยุกต์บนสระบน (ซ้อน), พยัญชนะหางยาวบน `ป ฝ ฟ ฬ` (mark ต้องหลบซ้าย), `ญ ฐ` กับสระล่าง (ตัดเชิง), `ฤ ฦ` + `ๅ`, ไม้ไต่คู้/การันต์/ยามักการ
  - **ฟอนต์ที่ไม่มี GPOS/GSUB สำหรับไทย:** fallback shaper ที่ใช้ glyph ทางเลือกใน PUA ตามธรรมเนียมฟอนต์ไทยบน Windows ถ้ามี ไม่งั้นคำนวณตำแหน่งจาก bounding box ของ glyph
- **Grapheme cluster (UAX #29)** สำหรับ caret, selection, การลบ: ลูกศรขยับทีละ cluster, Backspace ลบทีละ code point (พฤติกรรมที่ผู้ใช้ไทยคุ้น), Delete ลบทั้ง cluster
- **Line height:** กอง mark ไทยสูง/ต่ำกว่า ascent/descent ของฟอนต์ละติน → ใช้ metric ของฟอนต์ไทยที่ถูกเลือกจริงใน line box และไม่ clip mark ที่ล้น
- **Justify:** `text-align: justify` กับข้อความไทยกระจายช่องว่างที่ขอบคำจาก segmenter (ไม่ใช่เฉพาะที่ space) และรองรับ `text-justify: inter-character` ที่ขอบ cluster
- **Font fallback:** ลำดับฟอนต์ไทยต่อ OS (Windows: Leelawadee UI, Tahoma · macOS: Thonburi, Sukhumvit Set · Linux: Noto Sans Thai, Loma, Garuda) + ฟอนต์ไทยที่ฝังมากับ ResinCore Browser เป็นทางสุดท้าย → ไม่มีกรณี "สี่เหลี่ยม" บนเครื่องที่ไม่มีฟอนต์ไทย
- **Glyph raster:** rasterizer ของเราเอง, grayscale anti-aliasing, subpixel positioning แนวนอน, ไม่ทำ hinting (ยอมรับความคมที่ลดลงเล็กน้อยที่ขนาด < 12 px บนจอ 1x)

### 10.3 ส่วนอื่นที่เกี่ยวกับไทย

- **Legacy encoding:** `windows-874`/TIS-620/ISO-8859-11 ตาม Encoding Standard + การเดา encoding เมื่อไม่มีประกาศ (เว็บไทยเก่าจำนวนมากยังไม่ใช่ UTF-8)
- **IDN ไทย** (`.ไทย`): UTS #46 ใน `resincore-url` ([ADR 0007](decisions/0007-idna-uts46-scope.md)) + นโยบายแสดงผลกัน spoof (script ผสมที่น่าสงสัยแสดงเป็น punycode)
- `list-style-type: thai`, ตัวเลขไทย, ปฏิทินพุทธศักราชใน `<input type=date>` และ `Intl` (เฟส 5–6)
- UI ของ shell เป็นไทย/อังกฤษตั้งแต่เฟส 2, ข้อความ error ทุกข้อมีภาษาไทย

---

## 11. Networking

Crate: `resincore-net` · รายละเอียดเฟส 0 อยู่ใน [design/phase-0.md](design/phase-0.md)

| เฟส | ขอบเขต |
|---|---|
| 0 | HTTP/1.1 บน `rustls` (provider `aws-lc-rs`; ตั้งแต่ [ADR 0023](decisions/0023-pure-rust-crypto.md) เป็น provider Rust ล้วนของเราบน RustCrypto), blocking `std::net`, 1 thread ต่อ request, `Content-Length` + chunked + redirect, ไม่มี connection reuse ([ADR 0002](decisions/0002-tls-rustls-aws-lc-rs.md), [ADR 0003](decisions/0003-blocking-networking-phase-0.md)) |
| 1 | Keep-alive + connection pool, gzip/deflate ด้วย `resincore-inflate` ที่เขียนเอง ([ADR 0013](decisions/0013-inflate-in-house.md)), Encoding Standard ([design/phase-1.md](design/phase-1.md)) |
| 3 | Network process, cookie store, HTTP cache (RFC 9111), HSTS, ORB, proxy ของระบบ, download |
| 5 | HTTP/2 (HPACK + stream multiplexing เขียนเอง) — จุดทบทวน I/O model: event loop ของเราเองบน readiness API ของ OS (ผ่าน `mio` หรือ FFI ตรง) ไม่ใช่ async runtime เต็มรูปแบบ, brotli, WebSocket |
| 6+ | HTTP/3/QUIC (ต้องมี ADR: เขียนเองหรือใช้ crate), DNS-over-HTTPS, Encrypted Client Hello |

หลักการออกแบบที่ใช้ตั้งแต่เฟส 0:

- **Sans-IO parser:** ตัว parse HTTP (status line, header, chunked) เป็นฟังก์ชันบริสุทธิ์บน byte slice ไม่ผูกกับ socket → fuzz ได้ตรง ๆ และย้ายไป I/O model ใหม่ในเฟส 5 ได้โดยไม่แตะ parser
- **ทุกอย่างมีเพดาน:** ขนาด header, จำนวน header, ขนาด body, จำนวน redirect, timeout ทุกขั้น
- **Policy อยู่เหนือ transport:** allowlist ของ host, HTTPS-only, เพดานขนาด เป็น option ต่อ request (ตัว updater ใช้ชุดเข้มสุด)
- Network process เป็นเจ้าของ cookie และ credential ทั้งหมด renderer ไม่เคยเห็น cookie `HttpOnly`

---

## 12. ResinCoreScript (JS engine)

Crate: `resincore-script` (เริ่มงาน front-end คู่ขนานในเฟส 2, เป็นเฟสหลักในเฟส 4) · ข้อจำกัดเชิงออกแบบอยู่ใน [ADR 0010](decisions/0010-resincorescript-constraints.md)

- **Pipeline:** Lexer → Parser (lazy: function ที่ยังไม่ถูกเรียกแค่ pre-parse ตรวจ syntax) → Bytecode (register-based) → Interpreter พร้อม inline cache บน hidden class (shape)
- **ไม่มี JIT** อย่างน้อยถึง 1.0: JIT ต้องใช้ `unsafe` และหน่วยความจำ W^X, ชนกับ ACG บน Windows, เพิ่มแรม, และเป็นแหล่งช่องโหว่อันดับหนึ่งของ browser ทุกตัว · ผลคือเว็บที่ใช้ JS หนักจะช้ากว่า browser หลักหลายเท่า — เป็นข้อแลกเปลี่ยนที่ยอมรับ (ดู [RISKS](RISKS.md))
- **Heap ที่ปลอดภัยโดยไม่มี `unsafe`:** object อยู่ใน arena แยกตามชนิด อ้างถึงด้วย index (`GcRef(u32)`) ไม่ใช่ pointer · `Value` ขนาด 8 byte แบบ NaN-boxing ที่ payload เป็น index → ทำได้ใน safe Rust ทั้งหมด · GC แบบ mark-sweep ที่ safepoint (เริ่มจาก stop-the-world, incremental marking ในเฟส 6) · เพราะอ้างด้วย index จึงเพิ่ม compaction ภายหลังได้
- **String:** dual representation (Latin-1 / UTF-16) + rope สำหรับการต่อ string + atom สำหรับ property key (ใช้ตาราง atom ร่วมกับ DOM)
- **ผูกกับ DOM:** DOM node ไม่ใช่ GC object · wrapper ถูกสร้างเมื่อ JS แตะ node ครั้งแรก เก็บ `NodeId` · GC trace ข้ามไปใน DOM arena (wrapper → node → event listener → closure) เป็นกราฟเดียว จึงไม่มี cycle leak ระหว่าง JS กับ DOM · binding สร้างจาก WebIDL subset ด้วย xtask (สร้างโค้ด Rust ไม่ใช่ proc-macro)
- **Realm สร้างแบบ lazy:** หน้าไม่มี script ไม่จ่ายแรม JS เลย · builtin ถูก materialize เมื่อถูกอ้างถึงครั้งแรก
- **RegExp:** engine ของเราเอง (backtracking + step budget กัน ReDoS ค้าง tab)
- **Event loop:** task queue, microtask, timer, rendering opportunity ตาม HTML spec — โครง event loop มีตั้งแต่เฟส 3 (ก่อนมี JS) เพื่อใช้กับ input, network callback, animation
- **ทดสอบ:** test262 (เป้าเป็นขั้นตามเฟส), fuzz ทั้ง parser และ bytecode interpreter (differential กับผลที่คาดจาก test262)
- `JSON.parse`/`JSON.stringify` ที่เว็บเรียกเป็นส่วนของ ResinCoreScript ไม่ใช้ `serde_json` ([ADR 0005](decisions/0005-serde-json-scope.md))

---

## 13. Security model

### 13.1 Threat model

| ผู้โจมตี | ความสามารถที่สมมติ | แนวป้องกันหลัก |
|---|---|---|
| หน้าเว็บ/โฆษณาที่เป็นอันตราย | ควบคุม HTML/CSS/JS/รูป/ฟอนต์ทุก byte | memory safety, fuzzing, sandbox, same-origin policy |
| Renderer ที่ถูกยึด | รันโค้ดใด ๆ ใน renderer | sandbox (§5), IPC validation + origin lock (§4), ORB |
| ผู้โจมตีบนเครือข่าย | ดัก/แก้ traffic | TLS (`rustls`), HSTS, HTTPS-first, ไม่มีปุ่มข้าม error ของ certificate บน host ที่มี HSTS |
| ช่องทางอัปเดต | ยึด CDN/บัญชี GitHub แต่ไม่มี signing key | manifest ลงนาม ed25519, anti-downgrade (§14) |
| Supply chain | crate ที่ถูกฝังโค้ดร้าย | dependency น้อย, `cargo-deny`, `cargo-audit`, pin action ด้วย SHA ([ADR 0011](decisions/0011-dependency-and-unsafe-policy.md)) |
| Process อื่นในเครื่อง (สิทธิ์ผู้ใช้เดียวกัน) | อ่าน/เขียนไฟล์ของ profile | อยู่นอกขอบเขต ยกเว้น credential ที่เก็บผ่าน keychain ของ OS |

### 13.2 กฎ memory safety

- `unsafe_code = "forbid"` เป็นค่า workspace · crate ที่ยกเว้นได้: `resincore-ipc`, `resincore-sandbox`, `resincore-gfx` (ตามแผน) + `resincore-platform` (FFI ของ OS ที่ไม่มีใน `std`) — ทุกจุดมี `// SAFETY:` และถูกรวมไว้ใน module เล็กที่ review แยก
- Engine หลัก (`html`, `css`, `dom`, `layout`, `text`, `script`, `url`, `net`) **ไม่มี `unsafe` เลย** รวมถึง GC และ NaN-boxing (§12)
- Arithmetic ที่มาจาก input (ขนาด, offset, index) ใช้ checked/saturating เสมอ · การ index ที่ panic ได้ถือเป็น bug (panic = process ตาย = DoS)
- Recursion ที่ลึกตาม input (tree builder, CSS nesting, JS parser, layout) ต้องมีเพดานความลึกหรือเขียนเป็น iterative

### 13.3 Web security

- Same-origin policy บังคับที่ browser/network process ไม่ใช่ที่ renderer
- Cookie: `SameSite=Lax` เป็นค่าเริ่มต้น, third-party cookie ถูก partition ตาม top-level site, `HttpOnly` ไม่ออกจาก network process
- Mixed content: block active, upgrade passive · HTTPS-first: ลอง `https` ก่อนเมื่อผู้ใช้พิมพ์ host เปล่า
- CSP, CORS, Referrer-Policy (ค่าเริ่มต้น `strict-origin-when-cross-origin`), `X-Content-Type-Options` — เฟส 4–5 พร้อม JS
- URL bar: แสดง registrable domain เด่น, IDN spoof policy, ไม่มีทางให้หน้าเว็บวาดทับ chrome ของ browser
- Download: ไฟล์ executable เตือน, Windows ติด Mark-of-the-Web

### 13.4 Privacy (ค่าเริ่มต้น)

- **ไม่มี telemetry** · crash report เก็บในเครื่อง ส่งเมื่อผู้ใช้กดส่งเองเท่านั้น
- การเชื่อมต่อออกที่ browser ทำเองมีอย่างเดียวคือการตรวจอัปเดต (ปิดได้, ไม่ส่งตัวระบุผู้ใช้) — ไม่มี safe-browsing แบบส่ง URL, ไม่มี suggestion จาก server เว้นแต่ผู้ใช้เปิด
- Tracker blocking ในตัว (เฟส 5), ลบ tracking parameter, ลด fingerprint surface (ไม่มี API ที่ไม่จำเป็น)

### 13.5 Fuzzing

Parser ทุกตัวมี fuzz target ก่อน merge: URL, HTTP response, chunked, manifest อัปเดต (เฟส 0) · encoding, HTML tokenizer/tree builder (เฟส 1) · CSS, font table, shaper, segmenter (เฟส 2) · image, IPC, display list (เฟส 3) · JS lexer/parser/bytecode/RegExp (เฟส 4) · HPACK/HTTP2 frame (เฟส 5) — รันสั้นทุก PR, รันยาวทุกคืน, corpus เก็บนอก repo หลัก

### 13.6 Crash และการกู้คืน

- `panic = "abort"` ทุก process · panic hook เขียน crash record (ไม่มีเนื้อหาหน้าเว็บ) ลง state dir ก่อน abort
- Browser process เขียน **session journal** แบบ append-only ทุกครั้งที่ navigation/tab เปลี่ยน → เปิดใหม่ได้ครบแม้ crash
- Renderer crash กระทบเฉพาะแท็บของ site นั้น · network process crash ถูก restart โดย browser

---

## 14. Auto-update

รายละเอียดเต็ม: [design/auto-update.md](design/auto-update.md), [ADR 0004](decisions/0004-auto-update-github-releases.md) · สรุป:

- Crate `resincore-update` ใช้โดย CLI ตอนนี้ (`resincore update check|apply`, `--channel stable|beta`) และ shell UI ภายหลัง
- แหล่งข้อมูล: GitHub Releases ของ `ResinCoreAI/ResinCore-Browser` ผ่าน `resincore-net` (HTTPS เท่านั้น, host allowlist, เพดานขนาด)
- Release มี binary ต่อ target, `resincore-update.json` (manifest: version, channel, ขนาด + SHA-256 ต่อ target) และ `resincore-update.json.sig` (ed25519 บน byte ของ manifest, base64)
- Client ตรวจ: ลายเซ็น (public key ฝังใน binary เป็น list เพื่อ rotate), version มากกว่าที่รันอยู่ (กัน downgrade/replay), version = tag, มี asset ของ target, ขนาดและ SHA-256 ตรง
- ติดตั้ง: ดาวน์โหลดเป็น temp ข้าง exe → Windows: rename exe ที่รันอยู่เป็น `.old` แล้วย้ายตัวใหม่เข้าที่ · Unix: atomic rename · ล้มเหลว = rollback
- ตรวจเบื้องหลังไม่เกิน 1 ครั้ง/24 ชม. บน background thread, ไม่อยู่ในเส้นทางเฟรมแรก, ผู้ใช้เป็นคนเลือกเวลาติดตั้ง, ปิดได้
- **ปฏิสัมพันธ์กับ multi-process (เฟส 3+):** หลัง apply แล้ว browser ที่ยังรันอยู่ต้องไม่ spawn process ลูกจาก binary ใหม่ (build id ไม่ตรง → handshake ล้ม) ดูคำถามเปิดใน design doc

---

## 15. Workspace และขอบเขต crate

Crate ถูกสร้างเมื่อเฟสของมันเริ่ม ([ADR 0001](decisions/0001-workspace-layout.md)) รายการเป้าหมาย (ชื่ออาจปรับใน design doc ของเฟส):

| Crate | เริ่มเฟส | หน้าที่ | หมายเหตุเทียบร่างแรก |
|---|---|---|---|
| `resincore-url` | 0 | WHATWG URL, IDNA/UTS #46 | — |
| `resincore-net` | 0 | HTTP, TLS glue, cache, cookie | — |
| `resincore-update` | 0 | ตรวจ/ตรวจสอบ/ติดตั้งอัปเดต | **ใหม่** |
| `apps/resincore-shell` (binary `resincore`) | 0 | CLI → browser | — |
| `xtask` | 0 | keygen, sign-manifest, codegen ตาราง, benchmark, release | **ใหม่** |
| `resincore-common` | 1 | atom, arena, bounded collection, Unicode table | — |
| `resincore-encoding` | 1 | Encoding Standard (รวม windows-874) | **ใหม่** |
| `resincore-html` | 1 | tokenizer + tree builder | — |
| `resincore-dom` | 1 | arena DOM, event target, mutation | — |
| `resincore-dump` | 1 | text renderer ของ `resincore dump` (ข้อความตามโครง block, พิมพ์ DOM tree) | **ใหม่** ([design/phase-1.md](design/phase-1.md)) |
| `resincore-inflate` | 1 | DEFLATE/zlib/gzip decoder ที่เขียนเอง ([ADR 0013](decisions/0013-inflate-in-house.md)) | **ใหม่** |
| `resincore-testutil`, `resincore-bench` | 1 | เครื่องมือ test และการวัด — ไม่เข้า binary ที่แจก ([ADR 0015](decisions/0015-external-data-and-test-crates.md)) | **ใหม่** |
| `resincore-css` | 2 | parser, selector, cascade, computed style | — |
| `resincore-text` | 2 | font, shaping, segmentation, line break | — |
| `resincore-layout` | 2 | block/inline → flex → grid/table | — |
| `resincore-paint` | 2 | display list | — |
| `resincore-gfx` | 2 | software rasterizer, compositor, (เฟส 5) `wgpu` | รวม compositor |
| `resincore-script` | 2 (front-end) / 4 | ResinCoreScript | เริ่มคู่ขนานเร็วขึ้น |
| `resincore-image` | 3 | ห่อ image codec ที่อนุญาต + ขนาด/เพดาน | **ใหม่** |
| `resincore-ipc` | 3 | typed IPC + validation | — |
| `resincore-sandbox` | 3 | sandbox ราย OS | — |
| `resincore-platform` | 3 | FFI ของ OS ที่เหลือ (shared memory, process, keychain) | **ใหม่** |
| `resincore-store` | 3 | history/bookmark/cookie/session storage (log-structured, เขียนเอง) | **ใหม่** |
| `resincore-renderer` | 3 | ประกอบ pipeline เป็น process | ร่างแรกเป็นกล่องในแผนภาพ |
| `resincore-devtools` | 5 | inspector, console, network panel | **ใหม่** |
| `resincore-ext` | 5 | extension runtime | **ใหม่** |
| `resincore-a11y` | 6 | accessibility tree + สะพานไป API ของ OS | **ใหม่** |

กราฟ dependency ต้องเป็นชั้น (เฟส 1: `url`, `encoding`, `inflate` ยังไม่พึ่ง `common`; `html` พึ่ง `dom`; กราฟจริงอยู่ใน [design/phase-1.md §2](design/phase-1.md#2-crate-และกราฟ-dependency)): `common` ← `url`/`encoding` ← `net`/`html`/`dom`/`css`/`text` ← `layout` ← `paint` ← `gfx` ← `renderer` ← `shell` · ห้าม crate ชั้นล่างพึ่งชั้นบน · `resincore-update` พึ่งเฉพาะ `resincore-net`, `resincore-url`, `ed25519-dalek`, `sha2`, `serde_json` ([ADR 0023](decisions/0023-pure-rust-crypto.md))

---

## 16. Testing และ benchmark

| ชนิด | ใช้กับ | เริ่มเฟส |
|---|---|---|
| Unit + property test | ทุก crate | 0 |
| Data-driven conformance | `urltestdata.json`, `html5lib-tests`, `css-parsing-tests`, encoding tests, test262 | 0 / 1 / 2 / 1 / 2–4 |
| Fuzz (`cargo-fuzz`, Linux nightly) | parser ทุกตัว (§13.5) | 0 |
| Reftest (เทียบ pixel ของ 2 หน้า) | layout, paint, **ชุดไทย** | 2 |
| WPT subset (ต้องมี JS) | DOM, CSSOM, fetch | 4 |
| Sandbox escape test | renderer จริง | 3 |
| Benchmark startup/memory | binary release | 0 |

**Gate ของ benchmark (แก้ข้อ "ไม่ถดถอยเกิน 5%" ให้ใช้ได้จริง):**

1. **Deterministic gate (fail ที่ +5%):** จำนวน instruction ของ startup path (นับด้วย `perf`/emulation บน Linux), จำนวนและ byte ของ allocation ก่อนเฟรมแรก, จำนวน syscall/page fault, ขนาด binary, byte ต่อ subsystem ของหน้าชุด static-10
2. **Budget gate (fail เมื่อเกินค่าสัมบูรณ์):** wall-clock และ RSS/PSS บน CI runner เทียบ budget ใน `benches/budgets.toml` (ตั้งเผื่อ noise ของ runner)
3. **Reference run:** ก่อนปิดทุก milestone รันบนเครื่อง R1 จริงและบันทึกผลใน `docs/benchmarks/` — ตัวเลขนี้คือตัวที่ใช้ตัดสินว่าผ่าน non-negotiable หรือไม่

Baseline ของ gate ข้อ 1 เก็บใน repo และอัปเดตด้วย PR ที่มีเหตุผลกำกับเท่านั้น

---

## 17. คำถามเปิด

ต้องการการตัดสินใจของ Mrgunshi (ย้อนกลับยากหรือกระทบนิยามของ non-negotiable):

1. **นิยามเป้า RAM บนจอใหญ่/GPU mode:** ที่ 4K @2x แค่ backbuffer + tile ก็เกิน 50 MB เสนอให้เป้า 50/30 MB ผูกกับหน้าต่างอ้างอิง 1280×800 @1x ใน lean mode และรายงานค่าอื่นแยก ([ADR 0012](decisions/0012-measurement-definitions.md))
2. **Lean process model** (ไม่มี GPU process เป็นค่าเริ่มต้น, raster ด้วย CPU) — ต่างจากแผนภาพในร่างแรก ([ADR 0008](decisions/0008-lean-process-model-and-software-first-rendering.md))
3. **ไม่มี JIT ถึง 1.0** — กำหนดเพดานความเร็ว JS และประเภทเว็บที่ใช้ได้ดี ([ADR 0010](decisions/0010-resincorescript-constraints.md))
4. **ที่มาของ dictionary ไทย** และ license · ฟอนต์ที่จะฝัง (UI + fallback ไทย)
5. **Compression codec** (brotli/zstd) จัดเป็น "codec ที่อนุญาตใช้ crate" เหมือน image codec หรือไม่ ([ADR 0009](decisions/0009-compression-codecs.md)) — gzip/deflate ไม่รอคำตอบนี้: เขียนเองในเฟส 1 ([ADR 0013](decisions/0013-inflate-in-house.md))
6. **Media (video/audio)** ไม่อยู่ในแผนถึงเฟส 6 — เสนอใช้ decoder ของ OS ใน process แยกเมื่อถึงเวลา (ต้องมี ADR)
7. คำถามของระบบอัปเดต — ดูท้าย [design/auto-update.md](design/auto-update.md)
