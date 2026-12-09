# Design — เฟส 4: ResinCoreScript

> สถานะ: **ร่างเพื่อ review** · ผูกมัดเมื่อเจ้าของตอบ §21 — ระหว่างนั้น WP-VM1 (§19.2) สร้างตามเอกสารนี้ไปก่อนเพราะไม่แตะ crate อื่น
> ขยายจาก [ROADMAP เฟส 4](../ROADMAP.md#เฟส-4--resincorescript), [ARCHITECTURE §3, §8, §12, §13](../ARCHITECTURE.md) และ [ADR 0010](../decisions/0010-resincorescript-constraints.md)
> รูปแบบ, กติกา, และวิธีทำงานสืบจาก [phase-3.md](phase-3.md) และ [phase-3-handoff.md §2](phase-3-handoff.md) เว้นแต่เขียนไว้ต่างในที่นี้ · เอกสารนี้ตรึง interface ระหว่าง crate, เกณฑ์รับงาน และการตัดสินใจเชิงโครงสร้างของ engine ที่แก้ทีหลังได้ยาก

## สารบัญ

1. [เป้าหมายและสิ่งที่ไม่ทำ](#1-เป้าหมายและสิ่งที่ไม่ทำ)
2. [Crate และกราฟ dependency](#2-crate-และกราฟ-dependency)
3. [กติการ่วมของเฟส](#3-กติการ่วมของเฟส)
4. [Front-end: สิ่งที่มีและสิ่งที่ขาด](#4-front-end-สิ่งที่มีและสิ่งที่ขาด)
5. [สถาปัตยกรรม engine](#5-สถาปัตยกรรม-engine)
6. [Value และ heap](#6-value-และ-heap)
7. [GC](#7-gc)
8. [Object model](#8-object-model)
9. [Realm และลำดับ builtin](#9-realm-และลำดับ-builtin)
10. [Event loop และการผูกกับ renderer](#10-event-loop-และการผูกกับ-renderer)
11. [การโหลด script](#11-การโหลด-script)
12. [DOM และ Web API binding](#12-dom-และ-web-api-binding)
13. [Conformance](#13-conformance)
14. [Security และเพดาน](#14-security-และเพดาน)
15. [Fuzz target](#15-fuzz-target)
16. [การวัดและ gate](#16-การวัดและ-gate)
17. [ข้อมูลทดสอบ](#17-ข้อมูลทดสอบ)
18. [ความเสี่ยง](#18-ความเสี่ยง)
19. [Work package](#19-work-package)
20. [ลำดับงานถัดไป](#20-ลำดับงานถัดไป)
21. [สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน](#21-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน)
22. [สถานะ implementation จริง](#22-สถานะ-implementation-จริง)

---

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**ของที่รันได้เมื่อจบเฟส:** แท็บที่รัน JavaScript ของหน้าเว็บจริงด้วย engine ของเราเอง (ResinCoreScript) ใน renderer ที่ถูก sandbox: `<script>` แบบ blocking/`async`/`defer`/module, DOM API หลัก, event, timer, `fetch`/XHR, `history`, `localStorage` — พอให้เว็บที่สร้างด้วย framework (React/Next.js) hydrate และตอบสนองการคลิกได้ · หน้าทดสอบของเจ้าของ `https://resincore.ai/` (Next.js 15, 15 script) และ `https://rscraft.resincore.tech/` (Next.js, 43 script) เป็น smoke test ของเฟส (§13.4)

**ปิดเฟสเมื่อ:** เกณฑ์ M4.1–M4.5 ของ ROADMAP ครบ โดยเฉพาะ: test262 ≥ 85% ของ ES2020 (นิยามใน §13.1) · realm เปล่า ≤ 1.5 MB · หน้าไม่มี script ใช้แรม JS = 0 byte · js-light-10 < 60 MB/แท็บ · script ที่วน loop ไม่จบหยุดได้จากปุ่มของ browser · startup และแรมของแท็บเปล่า/หน้า static ไม่เปลี่ยนจากเฟส 3

**ไม่ทำในเฟส 4** (ไปเฟสที่ระบุ หรือรอ ADR):

| เรื่อง | ไปที่ |
|---|---|
| JIT ทุกชนิด | ไม่ทำจนกว่าจะมี ADR ([ADR 0010](../decisions/0010-resincorescript-constraints.md) ข้อ 1) — ทบทวนในเฟส 7 |
| `Intl` (ทั้งหมด), `toLocaleString` แบบตาม locale | เฟส 6 (M6.3) — เฟส 4 ใช้รูปแบบ `en-US` คงที่ |
| `SharedArrayBuffer`, `Atomics`, Web Worker, WebAssembly | เฟส 7 (M7.2) |
| ES2021+ (`??=`, class field, private name, top-level `await`, `Array.prototype.at`, ...) | งานต่อจาก WP-B3 หลังปิด M4.1–M4.2 — parser ปฏิเสธเป็น `SyntaxError` อยู่แล้ว (§4); Next.js 15 build เป็น ES2017+ แต่ dependency บางตัวใช้ class field ดังนั้นเป็น **งานแรกหลังเฟส** (§21 ข้อ 3) |
| Incremental/concurrent GC, compaction | เฟส 6 (M6.4) — เฟส 4 เป็น stop-the-world (§7) |
| Bytecode cache บนดิสก์, superinstruction, inline cache แบบ polymorphic | เฟส 7 (M7.3) |
| Service worker, IndexedDB, Cache API | เฟส 6–7 |
| `<canvas>`, WebGL, SVG DOM, Web Animations | เฟส 5+ |
| Out-of-process iframe | เฟส 6 (M6.4) — iframe ข้าม origin ในเฟส 4 ไม่รัน script (§12.3) |

## 2. Crate และกราฟ dependency

| Crate | สถานะ | หน้าที่ในเฟส 4 | `unsafe` |
|---|---|---|---|
| `resincore-script` | มีอยู่ (front-end) | + compiler AST → bytecode, interpreter, heap + GC, realm, builtin ของ ECMA-262 ทั้งหมด, RegExp engine, JSON | **forbid** — รวม GC และ NaN-boxing ([ADR 0010](../decisions/0010-resincorescript-constraints.md) ข้อ 2) |
| `resincore-webapi` | ใหม่ (WP-W0) | binding ระหว่าง realm กับ DOM/renderer: wrapper ของ node, event dispatch, timer, `fetch`/XHR, `history`, storage; โค้ดที่สร้างจาก WebIDL subset | forbid |
| `resincore-dom` | มีอยู่ | flag wrapper ต่อ node (มีตั้งแต่เฟส 1 ตาม ADR 0010 ข้อ 4), event listener list, mutation ผ่านจุดเดียว (มีแล้ว) | forbid |
| `resincore-html` | มีอยู่ | tree builder ที่หยุดที่ `</script>` ได้ (script insertion point), preload scanner, `document.write` แบบจำกัด (§11) | forbid |
| `resincore-render` | มีอยู่ | เจ้าของ event loop ของ renderer (§10), สร้าง realm แบบ lazy, ส่ง request ของ script/`fetch` ผ่านสัญญาเดิม | forbid |
| `resincore-ipc` | มีอยู่ | message แบบ additive: `RequestFetch`, `StorageGet/Set`, `HistoryPush`, `ScriptHang` (§10.4) | forbid |
| `resincore-browser` | มีอยู่ | ปุ่มหยุด script, การตรวจ CORS/CSP ฝั่ง trusted (M4.4) | forbid |
| `xtask` | มีอยู่ | `gen webidl` (สร้าง binding เป็นโค้ด Rust, ไม่ใช่ proc-macro), `gen unicode-js` (ตาราง ID_Start/case folding ของ RegExp) | — |

กราฟ (ลูกศร = "พึ่ง"; ชั้นล่างห้ามพึ่งชั้นบน):

```
resincore-render ─► resincore-webapi ─┬─► resincore-script ─► resincore-common
                                ├─► resincore-dom
                                └─► resincore-url
resincore-render ─► resincore-html ─► resincore-dom
```

- `resincore-script` **ไม่รู้จัก DOM** — มีแค่ hook แบบ trait (`HostHooks`: enqueue job, โหลด module, เวลา, สุ่ม, trace ของ object ภายนอก) ที่ `resincore-webapi` implement · test262 รันได้โดยไม่มี DOM
- `resincore-webapi` เป็นที่เดียวที่รู้ทั้ง `Value` และ `NodeId`
- ไม่มี dependency ภายนอกใหม่ (§3 ข้อ 1)

## 3. กติการ่วมของเฟส

ใช้ [phase-3 §3](phase-3.md#3-กติการ่วมของเฟส) ทุกข้อ และเพิ่ม:

1. **Engine เป็นของเราทั้งหมด:** ไม่มี V8/SpiderMonkey/QuickJS/Boa/crate JS ใด ๆ ใน dependency tree ของ binary ที่ส่งมอบ · engine อื่นใช้ได้แค่เป็น **เครื่องมือวัด** บนเครื่องนักพัฒนา (§16) และไม่อยู่ใน `Cargo.lock`
2. **ไม่มี `unsafe` ใน engine:** heap อ้างด้วย index, NaN-boxing ด้วย `f64::to_bits`/`from_bits`, GC แบบ precise ด้วย root ที่ interpreter ดูแล (§6–§7) — ไม่ต้องขอข้อยกเว้นจาก ADR 0011
3. **Script คือ input ที่เป็นศัตรู:** ห้าม panic, ห้าม recursion ของ Rust ตามความลึกของ input (call ระหว่าง JS → JS ไม่ใช้ stack ของ Rust; native → JS มีเพดาน §14.1), ทุก allocation ผ่านบัญชีของ heap, การวนทุกแบบถูกขัดจังหวะได้ (§14.2)
4. **Realm เป็น lazy:** หน้าไม่มี `<script>` และไม่มี event handler attribute ต้องไม่สร้าง realm (test ใน WP-W1)
5. **Determinism ของ test:** `Math.random` และเวลาใน test รับ seed/นาฬิกาปลอมผ่าน `HostHooks` · ผล test262 ต้องเท่ากันทุก OS ยกเว้นรายการที่ระบุใน expectations (ค่าทศนิยมจาก libm ของ OS — §13.1)

## 4. Front-end: สิ่งที่มีและสิ่งที่ขาด

สถานะจากเฟส 2 (M2.6): lexer + parser ES2020 ครบทั้ง syntax ของ ES2020 รวม early error, ผ่าน test262 parse-only 5,403/5,487 (98.5%) — ที่ล้มทั้ง 84 กรณีเป็น early error ของ **pattern ของ RegExp** ซึ่ง front-end ไม่ตรวจโดยตั้งใจ

สิ่งที่เฟส 4 เพิ่ม:

| ส่วน | งาน | WP |
|---|---|---|
| RegExp pattern | parser ของ pattern (ES2020 รวม named group, lookbehind, `\p{…}`, flag `u`/`s`/`y`) ใช้ทั้งเป็น early error ตอน parse literal และเป็น front-end ของ RegExp engine — 84 กรณีใน expectations หายไป | WP-B2 |
| Scope analysis | ย้ายไปอยู่ใน compiler (`compile/scope.rs`) ไม่ใช่ใน parser: parser เดิมตรวจ early error ของ scope อยู่แล้ว ส่วน compiler ต้องการข้อมูลเพิ่ม (binding ถูก capture หรือไม่, มี direct `eval`/`with` หรือไม่) | WP-VM1 |
| Lazy parsing | pre-parse function ที่ยังไม่ถูกเรียก (ARCHITECTURE §12) — ทำเมื่อวัดได้ว่า parse เป็นคอขวดของ js-light-10 (§16); เฟส 4 parse ทั้งไฟล์ครั้งเดียวแล้ว **compile function แบบ lazy** (bytecode ของ function สร้างเมื่อถูกเรียกครั้งแรก) ซึ่งได้ประโยชน์ด้านแรมส่วนใหญ่แล้ว | WP-VM2 |
| ES2021+ | ไม่อยู่ในเฟส (§1) | — |

## 5. สถาปัตยกรรม engine

```
source ─► lexer/parser (Ast) ─► compiler (scope analysis + emit) ─► Code (bytecode + constant + handler table)
                                                                       │
          Runtime { heap, realm, job queue, limits } ◄── interpreter ◄─┘
```

### 5.1 Bytecode

- **Register machine** แบบ 3-address: `Add { dst, a, b }` · register ของ frame อยู่ใน `Vec<Value>` เดียวของ runtime (stack ของ register) ไม่ใช่ใน stack ของ Rust · local ที่ไม่ถูก capture อยู่ใน register ตรง ๆ, ที่ถูก capture อยู่ใน `Env` บน heap (§8.4)
- คำสั่งเป็น `enum Op` ขนาดคงที่ (≤ 12 byte) ใน `Vec<Op>` — ไม่ encode เป็น byte ใน WP-VM1 เพื่อให้ไม่มีขั้น decode ที่ต้อง verify · **bytecode verifier** (`compile/verify.rs`) ตรวจทุก `Code` ก่อนรันครั้งแรก: register < `nregs`, jump อยู่ในช่วง, index ของ constant/code ลูก/handler ถูกต้อง · interpreter จึงไม่ต้องเช็กอีกในเส้นทางหลัก แต่ยังใช้ `get` ที่คืนค่า fallback แทนการ panic (กติกาข้อ 3) · ถ้าเฟส 7 เปลี่ยนเป็น byte stream (เพื่อ bytecode cache) verifier เดิมคือด่านเดียวที่ต้องขยาย
- Exception ใช้ **handler table** ต่อ `Code` (ช่วง pc → pc ของ handler, register ที่รับค่า, ความลึกของ env) ไม่มี op สำหรับเข้า/ออก `try` · `finally` คอมไพล์เป็น completion register + jump table (break/continue/return/throw ผ่าน finally ได้ทุกแบบ)
- **Call ระหว่าง JS ไม่ recurse ใน Rust:** `Call` ดัน `Frame` ลง `Vec<Frame>` แล้ววน loop เดิม · native → JS (callback ของ `Array.prototype.map`, getter, `valueOf`) เรียก loop ซ้อน มีเพดานความลึก (§14.1)
- Generator/async (WP-B1): frame ของ generator ถูกย้าย register ออกไปเก็บใน object ของ generator ตอน `yield` แล้วดันกลับตอน resume — เป็นไปได้เพราะ frame ไม่อยู่บน stack ของ Rust; WP-VM1 จองรูปแบบ frame ไว้ให้ย้ายได้

### 5.2 Interpreter

- loop เดียว `match op { … }` ต่อคำสั่ง · fast path ของ number ใน `Add`/`Lt`/... ก่อนเรียก abstract operation
- **Safepoint** ที่ back-edge (jump ย้อนหลัง), call และ return: ตรวจ (1) flag ขัดจังหวะ (`Arc<AtomicBool>` ที่ browser ตั้งผ่าน IPC — §14.2) (2) งบ step (3) หนี้ของ GC (§7.2)
- Inline cache บน shape (§8.2) เข้ามาใน WP-VM2 — op `GetProp`/`SetProp` จอง slot cache ไว้ตั้งแต่ WP-VM1 (index ของ slot ใน `Code`)

## 6. Value และ heap

### 6.1 `Value` — 8 byte แบบ NaN-boxing ใน safe Rust

```rust
#[derive(Clone, Copy)]
pub struct Value(u64);
```

| bits 63..48 | ความหมาย | payload |
|---|---|---|
| ค่า `f64` ปกติ (รวม ±∞, ±0) | number | ตัวมันเอง · NaN ทุกตัวถูกทำให้เป็น `0x7FF8_0000_0000_0000` ตอนสร้าง |
| `0xFFF9` | immediate | `undefined`, `null`, `true`, `false`, `EMPTY` (ภายใน: hole ของ array, TDZ) |
| `0xFFFA` | object | `ObjRef(u32)` |
| `0xFFFB` | string | `StrRef(u32)` |
| `0xFFFC` | symbol | `SymRef(u32)` |
| `0xFFFD` | bigint | `BigRef(u32)` (WP-B1) |

`Value::EMPTY` ไม่เคยหลุดออกไปถึงโค้ดของผู้ใช้: ทุกจุดที่อ่าน slot ที่อาจเป็น `EMPTY` แปลงเป็น `undefined` หรือ throw `ReferenceError` (TDZ)

### 6.2 Heap: arena แยกชนิด อ้างด้วย index

```rust
struct Arena<T> { slots: Vec<Option<T>>, marks: Vec<u64>, free: Vec<u32>, live: u32 }
pub struct Heap { objects: Arena<Object>, strings: Arena<JsStr>, symbols: Arena<Symbol>,
                  envs: Arena<Env>, codes: Arena<Code>, bytes: usize, limit: usize, ... }
```

- อ้างด้วย `ObjRef(u32)`/`StrRef(u32)`/... ไม่ใช่ pointer · slot ที่ว่างเป็น `None`: การอ้าง ref ที่ถูกเก็บไปแล้ว (bug ของ root) ได้ `None` → engine throw `InternalError` แทน memory corruption (ADR 0010: use-after-free กลายเป็น logic bug ที่จับได้) · debug build มี generation ต่อ slot (WP-VM2) เพื่อจับ ref เก่าที่ชี้ slot ที่ถูกใช้ใหม่
- **บัญชี byte:** ทุก allocation บวก `heap.bytes` ด้วยขนาดประมาณ (ขนาด struct + ความจุของ `Vec` ภายใน) · เกิน `limit` หลัง GC → **termination** แบบจับไม่ได้ (§14.1)
- `Code` (bytecode + constant) เป็น object บน heap ที่ GC trace: constant ที่เป็น string อยู่ใน heap จริง ไม่มี `Rc`

### 6.3 String

- เฟส 4 ขั้นแรก: `JsStr { units: Box<[u16]> }` (UTF-16 ตาม semantics ของ JS รวม lone surrogate)
- WP-VM2: dual representation Latin-1/UTF-16 (ลดแรมครึ่งหนึ่งกับข้อความ ASCII ซึ่งเป็นส่วนใหญ่ของ bundle) + rope สำหรับ `+` ที่ต่อซ้ำ (flatten เมื่ออ่าน) — ARCHITECTURE §12
- **Property key ถูก intern:** `PropKey::Str(StrRef)` ชี้ string ที่ intern แล้วเสมอ เทียบด้วย index · ตาราง intern เป็น **weak** (sweep ลบ string ที่ตายแล้วออกจากตาราง) — key แบบไดนามิก (`o["k" + i]`) จึงไม่รั่ว · index ของ array (`"0"`..`"4294967294"`) เป็น `PropKey::Index(u32)` ไม่ใช่ string
- ตาราง atom ของ DOM (`resincore-common`) เป็นคนละตารางกับ intern ของ heap: binding แปลงครั้งเดียวต่อชื่อ (cache ต่อ realm) — การแชร์ตารางเดียวตาม ARCHITECTURE §12 ต้องให้ atom ของ DOM เป็น UTF-16 ซึ่งไม่คุ้ม (§21 ข้อ 5)

## 7. GC

### 7.1 แบบ

**Mark-sweep แบบ precise, stop-the-world, ไม่ย้าย object** — ตาม ADR 0010 ข้อ 2 โดยไม่ต้องมีข้อยกเว้นเรื่อง `unsafe` เพราะทุกการอ้างเป็น index:

- **Mark:** worklist แบบ iterative (ไม่ recurse ตามความลึกของกราฟ) · bit ต่อ slot ใน `Arena::marks`
- **Sweep:** slot ที่ไม่ถูก mark → `None`, คืน index ลง free list, ลบ string ที่ intern ออกจากตารางแบบ weak · ต่อมา (WP-VM2) คืนหน่วยความจำของ chunk ท้าย arena ที่ว่างทั้งหมด
- **Root:** (1) stack ของ register ทั้งหมด (2) `Frame` ทุกตัว (function, env, `this`, new.target) (3) intrinsic ของ realm และ global object (4) job queue (5) **scope root ของ native** (§7.3) (6) root ที่ host ลงทะเบียน (`HostHooks::trace` — event listener ของ DOM ฯลฯ, §12.2)

### 7.2 เมื่อไหร่ GC รัน

- **เฉพาะที่ safepoint ของ interpreter** (§5.2) เมื่อ `bytes_since_gc > threshold` — ไม่เคยรันกลาง allocation · threshold = max(1 MiB, live × 1.0) (heap โตได้สองเท่าก่อน GC รอบถัดไป)
- allocation ที่จะทำให้เกิน `limit` บังคับ GC ที่ safepoint ถัดไปทันที; ถ้า native ทำ allocation ต่อเนื่องจนเกิน 2 × `limit` โดยไม่ผ่าน safepoint → termination
- host สั่ง GC ได้เมื่อแท็บ idle หรือเมื่อมี memory pressure (`Runtime::collect`)

### 7.3 Root ของ native: handle scope

native (builtin ที่เขียนด้วย Rust) อาจถือ `Value` ใน local ของ Rust ข้ามการเรียกกลับเข้า JS (getter, `valueOf`, callback) ซึ่งมี safepoint จึงอาจเกิด GC — กติกา:

- **ทุก `Value` ที่ API ของ runtime คืนให้ native** (allocation, `get`, `call`) ถูกดันลง `scope_roots` อัตโนมัติ · runtime เปิด scope ก่อนเรียก native และ truncate หลัง native คืนค่า · loop ยาวใน native ใช้ scope ซ้อน (`rt.scope(|rt| …)`) เพื่อไม่ให้ root สะสม
- อาร์กิวเมนต์และ `this` ของ native อยู่ใน register ของ frame ผู้เรียก (root อยู่แล้ว)
- ผลคือ native เขียนได้ตามธรรมชาติโดยไม่มี handle type แยก · ต้นทุน: push หนึ่งครั้งต่อค่าที่คืน · test: GC ทุก safepoint (`RuntimeLimits::gc_stress`) รันชุด builtin ทั้งหมดต้องได้ผลเท่าเดิม (WP-VM1 acceptance)

### 7.4 กราฟข้าม DOM (M4.3)

DOM node ไม่ใช่ GC object (ADR 0010 ข้อ 4): wrapper เป็น object ของ heap ที่มี `ObjClass::Host(NodeId)` · map `NodeId → ObjRef` อยู่ใน `resincore-webapi` เป็น **weak** · GC ถามผ่าน `HostHooks::trace` ว่า node ใดยังอยู่ในเอกสาร (หรือถูกอ้างจาก wrapper ที่ live) แล้ว mark wrapper + listener ของ node นั้น — wrapper ของ node ที่ถูกถอดออกและไม่มีใครอ้างจึงตายพร้อม node · cycle JS ↔ DOM จึงอยู่ในกราฟเดียว (test 1 ล้านรอบใน WP-W2)

### 7.5 ภายหลัง

incremental marking ต้องมี write barrier ทุกการเขียน ref ลง heap — WP-VM1 รวมทุกการเขียนไว้ที่ `Heap::set_*` จุดเดียวเพื่อให้เพิ่ม barrier ได้ (เฟส 6) · compaction ทำได้เพราะอ้างด้วย index (แก้ตาราง ref ทั้ง heap ในขั้น sweep)

## 8. Object model

### 8.1 Object

```rust
struct Object { proto: Option<ObjRef>, class: ObjClass, props: PropertyMap, extensible: bool }
enum ObjClass { Ordinary, Array(Vec<Value>), Function(Closure), Native(NativeFn), Bound(..),
                Error, Boolean(bool), Number(f64), String(StrRef), Symbol(SymRef), Arguments,
                ArrayIterator(..), StringIterator(..), ForIn(..), RegExp(..), Host(..), ... }
```

- **Array:** element แบบ dense ใน `Vec<Value>` (hole = `EMPTY`) · เปลี่ยนเป็น sparse (เก็บใน `props`) เมื่อเขียน index ไกลเกิน 2 × len + 1024 หรือเมื่อ element ใดถูกทำให้ไม่ใช่ data property แบบ writable/enumerable/configurable — semantics ของ `length` ตาม ArraySetLength
- **Property:** `Data(Value)` หรือ `Accessor { get, set }` + flag `W/E/C` · ลำดับของ key ตาม OrdinaryOwnPropertyKeys (index เรียงจากน้อย, string ตามลำดับที่ใส่, symbol ตามลำดับที่ใส่)

### 8.2 PropertyMap → Shape

- WP-VM1: `Vec<(PropKey, Prop)>` + ดัชนี `HashMap` เมื่อเกิน 8 property — ถูก แก้ง่าย ผ่าน test262 ก่อน
- WP-VM2: **hidden class (shape)** แบบ transition tree ต่อ realm: object เก็บ `ShapeRef` + `Vec<Value>` ของ slot · object ที่มี property เกิน 64 ตัวหรือถูก `delete` บ่อยเปลี่ยนเป็น dictionary mode · inline cache ต่อ site ใน `Code` (monomorphic: `(ShapeRef, slot)`) — เป้าคือ `obj.x` ใน loop ไม่มี hash lookup · ทั้งหมดอยู่หลัง API `Heap::get_own`/`define_own` เดียวกับ WP-VM1 จึงไม่กระทบ builtin

### 8.3 Function

- `Closure { code: CodeRef, env: Option<EnvRef>, this_mode, home: Option<ObjRef>, kind }` · `kind` = normal / arrow / method / class constructor (base/derived) / getter/setter
- `NativeFn { f: fn(&mut Runtime, this, &[Value], new_target) -> Result<Value, Throw>, data: [Value; 2] }` — `data` สำหรับ builtin ที่ต้องจำค่า (bound function ของ `Promise` resolve ฯลฯ)
- `Function.prototype.toString` คืน source text จริง: `Code` เก็บช่วง byte ใน source ซึ่ง `Script` บน heap ถือไว้ (เฉพาะ script ที่มี function ถูก `toString` — WP-VM2 ปล่อย source เมื่อไม่มีใครอ้างได้)
- **Compile แบบ lazy (WP-VM2):** compiler สร้าง bytecode ของ function ชั้นบนสุดก่อน, function ข้างในเก็บเป็น "stub" (NodeId + scope ที่ resolve แล้ว) และ compile เมื่อถูกเรียกครั้งแรก — ต้องเก็บ `Ast` ไว้จนทุก stub ถูก compile หรือ script ตาย; ทางเลือกคือ re-parse ช่วงของ function (V8) ซึ่งประหยัดแรมกว่า — ตัดสินด้วยผลวัด js-light-10

### 8.4 Scope และ environment

- Compiler วิเคราะห์ scope ทั้ง script ก่อน emit: binding ที่ถูกอ้างจาก function ข้างใน → อยู่ใน `Env` บน heap (slot แบบ index, เข้าถึงด้วย `(hops, slot)` ที่คำนวณตอน compile) · ที่เหลืออยู่ใน register
- Scope ที่ไม่มี binding ถูก capture ไม่สร้าง `Env` เลย · `for (let …)` ที่ binding ถูก capture สร้าง env ใหม่ต่อรอบ (CopyEnv)
- Function ที่มี direct `eval` หรืออยู่ใน `with`: binding ทั้งหมดในสาย scope นั้นอยู่ใน `Env` ที่มีชื่อ และอ้างด้วยชื่อขณะรัน (`GetName`) — ช้าแต่ถูกต้อง และพบน้อยในเว็บจริง
- Global: `var`/function ของ script → property ของ global object · `let`/`const`/`class` → global declarative record (ตารางชื่อ → slot) · อ้างด้วย `GetGlobal(name)` + inline cache (WP-VM2)
- `this`, `new.target`, home object และ `arguments` เป็น binding เทียมของ function scope — arrow function ที่อ้าง `this` ทำให้ `this` ของ function ล้อมรอบถูก capture ตามกลไกเดียวกัน · `this` ของ derived constructor มี TDZ จนกว่า `super()` คืนค่า

## 9. Realm และลำดับ builtin

### 9.1 Realm แบบ lazy

- `Runtime::new` ไม่สร้างอะไรบน heap · realm ถูกสร้างเมื่อหน้ามี script ครั้งแรก (§3 ข้อ 4)
- **Intrinsic ชั้นแรก** (สร้างทันทีเมื่อมี realm): `%Object.prototype%`, `%Function.prototype%`, `%Array.prototype%`, error ทั้งหมด, global object และ constructor หลัก
- **Materialize เมื่อถูกอ้าง (WP-VM2):** method ของ prototype ที่ใหญ่ (`String.prototype`, `Math`, `JSON`, `Reflect`, typed array ทั้งตระกูล, `Intl` ในอนาคต) ถูกสร้างเมื่อ property แรกของ object นั้นถูกอ่าน · ตาราง method เป็น `static` (ชื่อ, ความยาว, `fn`) ไม่ใช่ข้อมูลบน heap จนกว่าจะถูกใช้
- เป้า **realm เปล่า ≤ 1.5 MB** วัดด้วยบัญชี byte ของ heap + ขนาด `Vec` ของ runtime (§16)

### 9.2 ลำดับ (ตามสิ่งที่ framework ต้องใช้จริง)

| ลำดับ | กลุ่ม | WP | เหตุผล |
|---|---|---|---|
| 1 | `Object`, `Function`, `Array`, `String`, `Number`, `Boolean`, `Symbol` (ขั้นต่ำ: well-known symbol + `Symbol()`), `Math`, `JSON`, `Error` ทั้ง 7 ชนิด, global function (`parseInt`, `isNaN`, `encodeURIComponent`, ...), iterator ของ array/string | **WP-VM1** | แกนของภาษา และ harness ของ test262 |
| 2 | `Promise` + microtask, `queueMicrotask` (ผ่าน host), generator, async/await, async generator, `for await` | WP-B1 | bundle ของ Next.js/React ใช้ async ทุกที่; React scheduler ใช้ Promise |
| 3 | `Map`, `Set`, `WeakMap`, `WeakSet` (weak ผ่าน ephemeron ใน GC), `Symbol` ครบ (registry, `description`), `Reflect`, `Proxy` | WP-B1 | React ใช้ `Map`/`WeakMap` หนัก; library state management ใช้ `Proxy` |
| 4 | RegExp engine ของเรา (backtracking + step budget) + `String.prototype.match/replace/split/search/matchAll` ที่ใช้ RegExp | WP-B2 | ทุก bundle มี regex; router ของ Next.js ใช้ regex จับ path |
| 5 | `Date` (UTC + timezone ของ OS ผ่าน host, ไม่มี `Intl`) | WP-B2 | |
| 6 | `ArrayBuffer`, `DataView`, typed array ทั้ง 9 ชนิด, `BigInt` | WP-B3 | `TextEncoder`, `crypto.getRandomValues`, `fetch().arrayBuffer()`; BigInt เป็น ES2020 core |
| 7 | Module (`import`/`export`, `import()`, `import.meta`) — linking, cycle, ประเมินตามลำดับ | WP-B3 | `<script type=module>` และ chunk ที่โหลดด้วย `import()` |
| 8 | ES2021–ES2022 ที่ bundle ใช้บ่อย (class field, private method, `??=`, `Array.prototype.at`, `Object.hasOwn`, error cause) | หลังเฟส (§21 ข้อ 3) | |

## 10. Event loop และการผูกกับ renderer

### 10.1 ที่อยู่

Event loop อยู่ใน **renderer thread หลัก** (`resincore-render`, module ใหม่ `event_loop.rs`) และเป็นเจ้าของ `Runtime` ของหน้า — หนึ่ง realm ต่อ document (iframe same-origin ได้ realm ของตัวเองใน runtime เดียวกัน)

### 10.2 Model ตาม HTML spec (ขั้นต่ำ)

```
loop:
  task = task_queues.next()            # แหล่ง: IPC message (input, network, timer ที่ครบ), DOM manipulation, history
  run(task)                            # รัน JS ได้
  perform_microtask_checkpoint()       # Promise job, queueMicrotask, MutationObserver
  if rendering_opportunity():          # ≤ 60 Hz และเมื่อแท็บ active (§16 ของ phase-3: Background ไม่วาด)
      run_animation_frame_callbacks()
      update style/layout (incremental) → paint → Frame
```

- Task source แยกคิวอย่างน้อย: user interaction (ลำดับสูงสุด), networking, timer, DOM manipulation, history traversal
- Timer: `setTimeout`/`setInterval` ใน `BinaryHeap` ตามเวลา, clamp ≥ 4 ms หลังซ้อน 5 ชั้น, background tab ≥ 1 s (phase-3 §16.1), timer resolution ของ `performance.now()` ลดเป็น 100 µs (M4.4)
- `MessageChannel`/`postMessage` เข้าคิว task (React scheduler ใช้ `MessageChannel` เป็น macrotask)

### 10.3 ผูกกับ host ที่มีอยู่

- `RendererHost` (เฟส 3) ส่ง `ToRenderer` เข้า task queue แทนการเรียก `Page` ตรง ๆ เมื่อ realm มีอยู่ · ไม่มี realm → เส้นทางเดิมของเฟส 3 ทุกบิต (ไม่เปลี่ยน startup/แรมของหน้า static — M4.5)
- Layout/style ถูกบังคับให้สดเมื่อ JS อ่าน geometry (`offsetWidth`, `getBoundingClientRect`, `getComputedStyle`) — ใช้ incremental layout ของ WP-L4
- `Frozen` (phase-3 §16) หยุด event loop ทั้งหมด (ไม่มี task, ไม่มี timer) · `Discarded` ทิ้ง runtime ทั้งก้อน

### 10.4 Script ค้าง

- Renderer ส่ง heartbeat ทุก 1 s ระหว่างรัน task ยาว (จาก safepoint, ไม่ใช่ thread แยก) · browser แสดงแถบ "หน้านี้ไม่ตอบสนอง — หยุด script" หลัง 5 s ไม่มี task จบ
- ปุ่มหยุดตั้ง flag ขัดจังหวะผ่าน shared memory (หนึ่ง `AtomicU32` ใน section ของ renderer ที่มีอยู่แล้ว) ไม่ใช่ message — เพราะ renderer ที่ค้างไม่อ่าน pipe · interpreter เห็น flag ที่ safepoint ถัดไป (≤ 1 ms) แล้ว terminate task ปัจจุบัน (ไม่ใช่ทั้งหน้า) และปิด JS ของหน้านั้นจน reload
- ไม่ตอบภายใน 2 s หลังกดหยุด (ค้างใน native, เช่น RegExp ที่ไม่มี step budget) → browser ฆ่า renderer ตามกลไก crash ของเฟส 3

## 11. การโหลด script

- **Blocking `<script>`:** tree builder ของ `resincore-html` ต้องหยุดที่ script ที่ยังไม่ได้ execute (script insertion point) แล้วให้ caller รัน script แล้วจึงเดินต่อ — ตอนนี้ parser รับ byte ทั้งหมดแล้ว parse รวดเดียว (phase-3 §4.1 `BodyEnd`) · WP-W1 เพิ่ม API แบบ resumable: `TreeBuilder::run_until_script() -> Pause::Script(NodeId) | Done` บน input ที่ทยอยมา (streaming parse เป็นผลพลอยได้)
- **Preload scanner:** ระหว่างรอ blocking script, tokenizer ตัวที่สอง (ไม่สร้าง tree) อ่าน byte ที่เหลือล่วงหน้าเพื่อหา `<script src>`, `<link rel=stylesheet|preload|modulepreload>`, `<img src>` แล้วส่ง `RequestResource` ล่วงหน้า
- **`async`/`defer`:** `defer` รันตามลำดับหลัง parse จบก่อน `DOMContentLoaded` · `async` รันเมื่อมาถึง (เป็น task) · Next.js ใช้ `async` สำหรับ chunk เกือบทั้งหมด
- **Module:** module graph โหลดผ่าน `HostHooks::load_module` → `RequestResource` ชนิด `Script` (ORB ตรวจ MIME เป็น JavaScript) · `type=module` เป็น `defer` โดยปริยาย
- **`document.write`:** รองรับเฉพาะขณะ parse (ใส่ byte ที่ insertion point) — หลัง parse จบเป็น no-op พร้อม warning ใน console (ไม่ล้างเอกสารแบบที่ spec ทำ) · โฆษณารุ่นเก่าเท่านั้นที่พึ่ง
- **Inline event handler** (`onclick="…"`) compile เมื่อ event แรกถูก dispatch และเป็นสิ่งเดียวนอกจาก `<script>` ที่ทำให้ realm ถูกสร้าง

## 12. DOM และ Web API binding

### 12.1 วิธีสร้าง binding

- `xtask gen webidl` อ่านไฟล์ WebIDL subset ที่ commit ใน `crates/resincore-webapi/idl/*.webidl` (ตัดมาจาก spec, เฉพาะ member ที่ทำ) แล้วสร้าง `src/generated/*.rs`: ตาราง property/method ของแต่ละ interface, การแปลงอาร์กิวเมนต์ (WebIDL `DOMString`, `long`, `boolean`, `Node?`, dictionary, callback), การตรวจ `this` · ตัว implementation เขียนมือใน `src/impls/*.rs` · `--check` ใน CI เหมือน `gen css-ua`
- Wrapper: object `ObjClass::Host { kind, id }` สร้างเมื่อ JS แตะ node ครั้งแรก, cache ใน weak map (§7.4) — `document.body === document.body` จริง

### 12.2 ลำดับ (ตามสิ่งที่เว็บจริงใช้; เกณฑ์: bundle ของ Next.js 15 + React 19 hydrate ได้)

| ระดับ | API | WP |
|---|---|---|
| W1 | `window`/`globalThis`/`self`, `console` (ไปที่ log ของ renderer + devtools ภายหลัง), `setTimeout`/`clearTimeout`/`setInterval`, `queueMicrotask`, `performance.now`, `location` (อ่าน), `navigator.userAgent/language`, `document.readyState`, `DOMContentLoaded`/`load` | WP-W1 |
| W2 | Node tree: `document.getElementById/querySelector(All)/createElement/createTextNode/createComment/createDocumentFragment`, `Node.appendChild/insertBefore/removeChild/replaceChild/cloneNode/contains/textContent/nodeType/nodeName/parentNode/childNodes/firstChild/nextSibling/...`, `Element.getAttribute/setAttribute/removeAttribute/hasAttribute/classList/id/className/tagName/innerHTML (set ผ่าน fragment parser ของ `resincore-html`)/children/closest/matches`, `HTMLElement.style` (CSSOM ขั้นต่ำ: `setProperty`, property แบบ camelCase), `dataset` | WP-W2 |
| W3 | Event: `EventTarget.addEventListener/removeEventListener/dispatchEvent`, `Event`, `CustomEvent`, `MouseEvent`, `KeyboardEvent`, `FocusEvent`, `InputEvent`, capture/bubble/`stopPropagation`/`preventDefault`/`passive`/`once`, การ dispatch จาก input ของ renderer (เฟส 3 `interact/`) ที่เคารพ `preventDefault` (คลิก link, submit ฟอร์ม) | WP-W2 |
| W4 | `fetch` (Request/Response/Headers, `json()`/`text()`/`arrayBuffer()`, AbortController), `XMLHttpRequest`, `URL`, `URLSearchParams`, `TextEncoder`/`TextDecoder`, `atob`/`btoa`, `crypto.getRandomValues`/`randomUUID` — request ทั้งหมดผ่าน network process (CORS ตรวจที่ network, M4.4) | WP-W3 |
| W5 | `history.pushState/replaceState/popstate`, `location.assign/replace/href=`, `localStorage`/`sessionStorage` (partition ตาม origin, เก็บใน `resincore-store` ผ่าน browser), `document.cookie` (ผ่าน network process, ไม่เห็น `HttpOnly`) | WP-W3 |
| W6 | `MessageChannel`/`postMessage`, `requestAnimationFrame`, `getComputedStyle`, `getBoundingClientRect`/`offset*`/`client*`/`scroll*`, `matchMedia`, `MutationObserver`, `IntersectionObserver`, `ResizeObserver`, `requestIdleCallback`, `DOMParser`, `Element.animate` (no-op) | WP-W4 |

### 12.3 สิ่งที่จงใจไม่ทำในเฟส 4

iframe ข้าม origin ไม่รัน script · `window.open` เปิดแท็บใหม่แบบไม่มี opener · `alert`/`confirm`/`prompt` แสดงเป็นแถบใน shell (ไม่ block thread ของ renderer: `confirm` คืน `false` ทันที, §21 ข้อ 6) · Notification, Geolocation, Clipboard API ฝั่งอ่าน, WebSocket (เฟส 5) ไม่มี

## 13. Conformance

### 13.1 test262

- **Runner สองชุดใน `crates/resincore-script/tests/`:** `test262.rs` (parse-only ของเฟส 2, คงไว้) และ `test262_run.rs` (รันจริง): โหลด harness `assert.js` + `sta.js` + `includes:` ของแต่ละไฟล์, สร้าง `$262` ขั้นต่ำ (`global`, `evalScript`, `gc`, `createRealm` เมื่อมี realm ที่สอง), รันทั้ง sloppy และ strict ตาม `flags`, `negative: phase: runtime` ต้อง throw error ชนิดที่ระบุ, `async` รอ `$DONE`
- **ขอบเขต "ES2020":** ไม่นับ feature ใน `POST_ES2020_FEATURES` (รายการเดิมของเฟส 2), `Intl`, Annex B ที่ไม่ได้ทำ (HTML comment ทำแล้ว; `RegExp` legacy, `escape`/`unescape`, `__defineGetter__` ทำใน WP-B2), `SharedArrayBuffer`/`Atomics`, `IsHTMLDDA`, `cross-realm` ก่อนมี `createRealm` · ตัวหารคือไฟล์ทั้งหมดใน `test/language`, `test/built-ins`, `test/annexB` ที่เหลือหลังตัด
- **Ratchet gate:** `tests/test262-run-expectations.txt` เก็บรายการที่ล้มพร้อมเหตุผล (กลไก `resincore_testutil::expect` เดิม) · test ล้มถ้ามีกรณีใหม่ที่ล้ม **และ** ล้มถ้ากรณีในรายการกลับผ่าน (บังคับให้ลบออก) — อัตราผ่านจึงขึ้นได้อย่างเดียว · gate อัตราผ่านต่อ WP: VM1 ไม่ตั้ง (รายงาน), B1 ≥ 60%, B2 ≥ 75%, B3 ≥ 85% (= M4.1)
- **ชุดเต็ม** จาก checkout ของ upstream: `RESINCORE_TEST262_DIR=<checkout>/test cargo test -p resincore-script --test test262_run full_checkout -- --ignored` — ตัวเลขที่รายงานใน §22 และปิดเฟสมาจากชุดเต็ม
- ค่าทศนิยมของ `Math.sin` ฯลฯ ใช้ `f64` ของ `std` (libm ของ OS): test ที่เทียบ bit ตรง ๆ อาจต่างตาม OS — ถ้าเจอ ให้เขียนฟังก์ชันเหล่านั้นเองใน `builtins/math_impl.rs` (port ของ fdlibm ที่เป็น public domain — ต้องมี ADR เรื่องที่มาของโค้ด) แทนการใส่รายการยกเว้นต่อ OS

### 13.2 WPT (M4.3)

`testharness.js` + `testharnessreport.js` รันใน renderer แบบ headless (`resincore-render` + webapi โดยไม่มีหน้าต่าง) · ชุด `dom/` และ `html/syntax/` vendor ตามกติกา ADR 0022 (subset ≤ ~4 MiB ต่อชุด) · gate dom/ ≥ 60%, html/syntax ≥ 80%

### 13.3 Test ของเราเอง

- `tests/vm.rs`: ภาษาทีละ feature (ค่าที่คาดเป็น string) · `tests/limits_vm.rs`: เพดาน (§14) · `tests/gc.rs`: GC stress (§7.3), cycle, intern แบบ weak
- Differential (WP-VM2): fuzz ที่รันโปรแกรมเดียวกันด้วยและไม่ด้วย GC stress แล้วเทียบผล

### 13.4 Smoke test ของเว็บจริง

`apps/resincore-shell/tests/realsites.rs` (`#[ignore]`, ต้องใช้เครือข่าย): เปิด `https://resincore.ai/` และ `https://rscraft.resincore.tech/` ใน renderer แบบ headless, รอ `load` + idle 2 s, ต้องไม่มี uncaught exception และ DOM หลัง hydrate ต้องมีข้อความที่ server ส่งมา (ไม่ถูกล้าง) — รันมือก่อนปิดแต่ละ WP-W และในงาน nightly · ชุดถาวรใน CI คือสำเนาที่บันทึกไว้ (HTML + JS ของ build หนึ่ง, licence ต้องถามเจ้าของ — §21 ข้อ 7)

## 14. Security และเพดาน

### 14.1 เพดานต่อ realm (`RuntimeLimits`, ค่าเริ่มต้นของ renderer)

| เพดาน | ค่าเริ่มต้น | เกินแล้ว |
|---|---|---|
| `max_heap_bytes` | 256 MiB ต่อ runtime (ยังอยู่ใต้เพดาน renderer ของ phase-3 §16.5) | GC → ยังเกิน → **termination** (จับด้วย `catch` ไม่ได้) |
| `max_frames` | 10,000 frame JS | `RangeError: Maximum call stack size exceeded` (จับได้) |
| `max_native_depth` | 48 ชั้น native → JS ซ้อน (แต่ละชั้นใช้ stack ของ Rust ราว 15 KB ใน debug) | `RangeError` เดียวกัน · 48 ชั้นผ่านบน stack 1 MiB ใน debug build (test) โดยเหลือ ~25% · เดิม 64 แต่ล้นบน macOS arm64 หลัง WP-VM2 |
| `max_registers` | 1 M `Value` (8 MiB) | `RangeError` |
| ขนาด string | 2²⁹ − 1 code unit | `RangeError: Invalid string length` |
| ความยาว array แบบ dense | 2²⁴ element ก่อนเปลี่ยนเป็น sparse | — |
| `max_steps` ต่อ task | ไม่จำกัดในเบราว์เซอร์ (ใช้ interrupt flag แทน, §10.4); test และ fuzz ตั้งค่า | termination |
| Parse | `ParseLimits` เดิม (ความลึก 256, 64 MiB, 10 M token) | `SyntaxError` |
| Compile | register ≤ 65,535 ต่อ function, constant ≤ 2³² | `SyntaxError: function too large` |
| RegExp | step budget 10⁷ ต่อการ match (WP-B2) | termination ของ match → throw `RangeError` |

**Termination** = ยกเลิกทุก frame ของ task ปัจจุบันโดยไม่รัน `catch`/`finally` ของ JS แล้วคืน `Err(Terminated(reason))` ให้ host · realm ยังใช้ต่อได้ (หน้าอาจอยู่ในสถานะครึ่ง ๆ — เหมือน browser อื่นเมื่อกดหยุด script)

### 14.2 การขัดจังหวะ

Safepoint ที่ back-edge, call, return และทุก N element ใน loop ของ native ที่ยาว (`Array.prototype.sort`, `join`, `JSON.stringify`) ตรวจ `interrupt: Arc<AtomicBool>` ของ runtime · test: `while(true){}` และ `for(;;) [].sort.call(huge, ...)` หยุดภายใน 10 ms หลังตั้ง flag

### 14.3 อื่น ๆ

- ไม่มี `SharedArrayBuffer`, timer ลดความละเอียด (M4.4), `Error.prototype.stack` ไม่เปิดเผย path ของไฟล์ในเครื่อง
- Heap ของแต่ละ document แยก realm; realm ต่าง origin ไม่อยู่ใน renderer เดียวกันอยู่แล้ว (site isolation ของเฟส 3)
- **Same-origin, CORS, CSP บังคับที่ browser/network process** (ARCHITECTURE §13.3) — webapi ส่งแค่คำขอ

## 15. Fuzz target

เพิ่มใน `fuzz/` และ matrix ของ CI (รัน 60 วินาทีต่อ PR เหมือนเดิม, 1 ชั่วโมงก่อนปิด M4.2):

| Target | ทำอะไร | WP |
|---|---|---|
| `js_lexer`, `js_parser` | มีอยู่แล้ว | — |
| `js_compile` | parse → compile → **verify** ทุก `Code`: verifier ต้องยอมรับทุกอย่างที่ compiler สร้าง และ compile ต้องไม่ panic | WP-VM1 |
| `js_eval` | รัน source ใดก็ได้ด้วย `max_steps` = 10⁵, heap 16 MiB: ไม่ panic, ไม่ค้าง, ผลเป็น value หรือ exception หรือ termination | WP-VM1 |
| `js_eval_gc` | เหมือน `js_eval` แต่ GC ทุก safepoint และเทียบผล (string ของค่าสุดท้าย) กับรอบที่ไม่ stress | WP-VM2 |
| `js_json` | `JSON.parse` ของ byte มั่ว แล้ว `stringify` → `parse` ต้องได้ค่าเดิม | WP-VM1 |
| `js_regexp` | pattern + flag + input มั่ว ด้วย step budget | WP-B2 |
| `webapi_dom` | ลำดับคำสั่ง DOM จาก JS (สร้างจาก byte) แล้วตรวจ invariant ของ `resincore-dom` | WP-W2 |

Corpus เริ่มต้น: harness ของ test262 + ไฟล์ test ในชุดที่ vendor (นอก repo ตามกติกาเดิม)

## 16. การวัดและ gate

เพิ่มใน `benches/budgets.toml` และ `xtask bench` (key ที่ไม่มีผลวัดทำให้ `bench` ล้ม — เพิ่มโดย WP ที่วัดมัน):

| Metric | ชนิด | เป้า | หมายเหตุ |
|---|---|---|---|
| `js.realm_bytes` | det | ≤ 1,572,864 | บัญชี byte ของ heap + runtime หลังสร้าง realm เปล่า (WP-VM1 รายงาน, WP-VM2 gate) |
| `js.static10_js_bytes` | det | 0 | หน้า static-10 ทุกหน้าไม่สร้าง runtime (WP-W1) |
| `mem.static10_tab_mean`, `mem.blank_total`, `startup.*` | — | ไม่เปลี่ยนจากเฟส 3 (± สัญญาณรบกวน) | M4.5 |
| `mem.jslight10_tab_mean` | budget | < 60 MB | ชุด js-light-10 (§17) — WP-BN4 |
| `js.interp_ratio` | wall | ≤ 3.0 | เวลาของเราหาร QuickJS (ไม่มี JIT) บนชุด benchmark เล็ก (§21 ข้อ 2) — รันบนเครื่องนักพัฒนา, ไม่อยู่ใน CI |
| `js.parse_compile_1mb_ms` | wall | < 60 ms (R1) | bundle จริงขนาด 1 MB |
| `js.gc_pause_ms_p99` | wall | < 20 ms บน heap 32 MiB | stop-the-world ต้องไม่ทำให้ scroll กระตุกเกินหนึ่งเฟรมบ่อย |

**ชุด benchmark ความเร็ว interpreter (เสนอ):** `richards`, `deltablue`, `navier-stokes`, `crypto` (จาก Octane, BSD) + `json-parse-stringify` และ `dom-free-react-render` (React 19 render tree 1,000 node ลง string — ใช้ `react-dom/server` ที่ bundle ไว้) · วัดเทียบ QuickJS เวอร์ชันที่ pin ไว้ บนเครื่องเดียวกัน

## 17. ข้อมูลทดสอบ

ต้องอ่านไฟล์ LICENSE จริงก่อน commit ทุกชุด และบันทึกใน [ADR 0023](../decisions/0023-phase-4-test-data.md):

- **test262 ส่วน runtime:** `harness/*.js` ที่ test ใช้ + subset ของ `test/built-ins/**` ของ builtin ที่ทำแล้ว (เพิ่มทีละ WP) ใน `crates/resincore-script/tests/data/test262/` เดิม (commit upstream เดียวกัน `b0f0d09`) · เกณฑ์เลือก subset อยู่ใน `SOURCE.md` (≤ ~4 MiB ต่อการเพิ่มหนึ่งครั้งตาม ADR 0022) · ชุด `test/language` ของเฟส 2 ถูกรันจริงด้วย
- **WPT `dom/`, `html/syntax/`, `resources/testharness.js`** (BSD-3-Clause) — WP-W2
- **js-light-10:** หน้า 10 หน้าที่มี script ≤ 300 KB (บันทึกแบบ static-10: HTML + JS + CSS ที่ resolve แล้ว, ไม่มีเครือข่าย) — เจ้าของเลือกหน้า (§21 ข้อ 7)
- **Benchmark JS** (Octane ส่วนที่เลือก, BSD) — `benches/js/` พร้อม LICENSE

## 18. ความเสี่ยง

| ความเสี่ยง | ผล | แนวทาง |
|---|---|---|
| ขนาดงาน: engine ที่ผ่าน test262 85% คือหลายหมื่นบรรทัด | เฟสยาวกว่าเฟสอื่นมาก | WP-VM1 วางโครงที่ไม่ต้องรื้อ (§5–§8) แล้วแตก builtin เป็น WP ขนานกันได้ (§19) · gate แบบ ratchet ทำให้วัดความคืบหน้าได้ทุก PR |
| ความเร็ว interpreter (index + bounds check, ไม่มี JIT) | hydration ของ React อาจช้ากว่า Chrome 10–30 เท่า | shape + IC (WP-VM2), lazy compile, วัดกับ QuickJS ตั้งแต่ WP-VM2 · ถ้าเกิน 3 เท่าหลัง WP-VM2 → ทบทวน (quickening เร็วขึ้นจากเฟส 7) |
| Root ของ native ผิด (ค่าใน local ของ Rust ถูกเก็บไป) | ผลผิด/`InternalError` (ไม่ใช่ memory corruption) | handle scope อัตโนมัติ (§7.3) + GC stress ใน test และ fuzz |
| Web API ที่ framework ใช้มีมากกว่าตาราง §12.2 | หน้า hydrate ไม่ได้ | smoke test ของเว็บจริงทุก WP-W (§13.4), log ของ property ที่อ่านแล้วได้ `undefined` บน object ของ host (โหมด debug) เพื่อหาสิ่งที่ขาด |
| `document.write`, sync XHR, `alert` แบบ block | หน้าเก่าบางหน้าพัง | ยอมรับ (§11, §12.3) |
| แรมของ bundle ใหญ่ (Next.js ~1–2 MB JS) | เกิน 60 MB/แท็บ | Latin-1 string, lazy compile, ทิ้ง `Ast` หลัง compile, ไม่เก็บ source (WP-VM2) |

## 19. Work package

### 19.1 P0 (ผู้ประสานทำเอง)

1. Review เอกสารนี้ + ปรับ ADR 0010 เป็น Accepted (หรือแก้ตามคำตอบ §21) · ADR 0023 ข้อมูลทดสอบของเฟส 4
2. Crate เปล่า `resincore-webapi` (lint, สมาชิก workspace) · ไฟล์ที่ชนกันง่าย (ci.yml fuzz matrix, `budgets.toml`, `fuzz/Cargo.toml`) แก้โดยผู้ประสาน

### 19.2 Wave A — engine (WP-VM1 ทำก่อน, ที่เหลือขนานกันหลัง VM1 merge)

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **VM1** | Bytecode VM + GC + builtin ชุดแรก | `crates/resincore-script/src/vm/**` (`value`, `heap`, `gc`, `runtime`, `interp`, `ops`, `object`, `numconv`, `eval`, `realm`, `host`, `compile/**`, `builtins/**`), `tests/{vm,limits_vm,test262_run}.rs`, harness + built-ins subset ใน `tests/data/test262`, fuzz `js_compile`/`js_eval`/`js_json` | — | XL |
| **VM2** | Shape + inline cache + lazy compile + Latin-1/rope string + realm lazy + generation check | `src/heap/**` (property map → shape), `src/compile/lazy.rs`, `src/string/**`, fuzz `js_eval_gc` | VM1 | L |
| **B1** | Promise, job queue, generator, async, Map/Set/Weak*, Symbol ครบ, Reflect, Proxy | `src/builtins/{promise,generator,async,collections,symbol,reflect,proxy}.rs`, frame ที่ย้ายได้ใน `interp.rs` (ส่วน suspend/resume เท่านั้น) | VM1 | L |
| **B2** | RegExp engine + pattern early error + String regex method, Date, Annex B ส่วนที่เหลือ | `src/regexp/**`, `src/builtins/{regexp,date,annexb}.rs`, `xtask gen unicode-js`, fuzz `js_regexp` | VM1 | L |
| **B3** | ArrayBuffer/DataView/typed array, BigInt, module (linking, `import()`) | `src/builtins/{typed,bigint}.rs`, `src/module.rs` | VM1 (module: B1 สำหรับ `import()` ที่คืน Promise) | L |

### 19.3 Wave B — web (หลัง B1)

| WP | ชื่อ | ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด |
|---|---|---|---|---|
| **W0** | `resincore-webapi` + `xtask gen webidl` + wrapper/weak map + `HostHooks` | `crates/resincore-webapi/**` (โครง), `xtask/src/gen/webidl.rs` | VM1 | M |
| **W1** | Event loop ใน renderer, realm lazy, `<script>` ทุกแบบ, parser หยุดที่ script, preload scanner, ระดับ W1 ของ §12.2 | `resincore-render/src/event_loop.rs`, `resincore-html` (resumable tree builder + preload scanner), `resincore-webapi/src/impls/{window,timers,console}.rs` | W0, B1 | L |
| **W2** | Node/Element/Event (W2–W3 ของ §12.2), GC ข้าม DOM, WPT `dom/` | `resincore-webapi/src/impls/{node,element,event,cssom}.rs`, event listener ใน `resincore-dom`, dispatch จาก `resincore-render/src/interact/**` | W1 | L |
| **W3** | fetch/XHR/URL/encoding, history/location/storage/cookie (W4–W5) + message IPC แบบ additive | `resincore-webapi/src/impls/{fetch,url,storage,history}.rs`, `resincore-ipc/src/{renderer,net}.rs` (additive), `resincore-browser` (storage + history ฝั่ง browser) | W1 | L |
| **W4** | ระดับ W6 ของ §12.2 + smoke test ของเว็บจริงผ่าน | `resincore-webapi/src/impls/{observers,geometry,messaging}.rs` | W2, W3 | M |
| **SEC** | M4.4: CSP 2, CORS, ORB สำหรับ script, `SameSite`, timer resolution, ปุ่มหยุด script | `resincore-net/src/{cors,csp}.rs`, `resincore-browser` (แถบ hang + ปุ่ม), flag ขัดจังหวะใน shm | W1 | M |
| **BN4** | M4.5: js-light-10, `mem.jslight10_tab_mean`, `js.interp_ratio`, M4.5 regression ของ static | `benches/js/**`, `xtask/src/bench.rs` (ส่วน js) | W4 | M |

### 19.4 Acceptance

| WP | ต้องผ่าน |
|---|---|
| VM1 | test262 runtime runner + ratchet ทำงาน และรายงานอัตราผ่านของชุดที่ vendor และชุดเต็ม; ภาษา ES2015–ES2020 ทั้งหมด **ยกเว้น** generator/async/module/BigInt ทำงาน (`tests/vm.rs`); builtin กลุ่ม 1 ของ §9.2; GC stress รันชุด test เดิมผ่าน; เพดาน §14.1 ทุกข้อมี test (ไม่ panic, ไม่ stack overflow บน thread 1 MiB ใน debug); fuzz 3 target; `js.realm_bytes` รายงาน; CI 3 OS เขียว |
| VM2 | `js.realm_bytes` ≤ 1.5 MB (gate); `obj.x` ใน loop ไม่ hash (test นับ lookup); `js.interp_ratio` วัดได้; test262 ไม่ถดถอย |
| B1 | test262 ≥ 60% ของ ES2020; Promise ผ่าน test262 `built-ins/Promise` ≥ 95% |
| B2 | test262 ≥ 75%; RegExp ≥ 85% (M4.2); fuzz `js_regexp` 1 ชั่วโมง |
| B3 | test262 ≥ 85% ของ ES2020 (= M4.1) |
| W1 | static-10 ไม่สร้าง runtime (`js.static10_js_bytes` = 0); หน้าที่มี script ทุกแบบรันตามลำดับของ spec (test ลำดับ blocking/defer/async/module) |
| W2 | WPT `dom/` ≥ 60%; cycle JS ↔ DOM 1 ล้านรอบแรมไม่โต (M4.3) |
| W3 | fetch ผ่าน network process พร้อม CORS; `localStorage` แยกตาม origin และอยู่ข้าม restart |
| W4 | smoke test ของเว็บจริง (§13.4) ผ่านทั้งสองหน้า; WPT html/syntax ≥ 80% |
| SEC | `while(true){}` ในหน้า: shell ตอบสนอง, ปุ่มหยุดใช้ได้ภายใน 1 s (M4.4) |
| BN4 | ตัวเลข M4.5 ครบบน R1 |

## 20. ลำดับงานถัดไป

1. **VM1** (กำลังทำ — §22)
2. **VM2** และ **B1** พร้อมกัน (VM2 แตะ `heap/**`, B1 แตะ `builtins/**` + suspend ของ frame — ไม่ชนกัน)
3. **B2**, **B3**, **W0** พร้อมกัน
4. **W1** → **W2** + **W3** พร้อมกัน → **W4** · **SEC** หลัง W1
5. **BN4** ปิดเฟส

## 21. สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน

1. **ADR 0010 → Accepted:** ยืนยัน interpreter ล้วน, heap แบบ index ไม่มี `unsafe`, GC แบบ stop-the-world ในเฟส 4 (§7) — ไม่มีข้อยกเว้น `unsafe` ที่ต้องขอ
2. **Engine อ้างอิงของเกณฑ์ความเร็ว (M4.5 "3 เท่าของ interpreter ชั้นนำ"):** เสนอ QuickJS (pin เวอร์ชัน, ใช้แค่วัดบนเครื่องนักพัฒนา ไม่อยู่ใน repo) + ชุด benchmark ใน §16 — หรือ V8 `--jitless`
3. **ES2021–ES2022 ที่ bundle จริงใช้** (class field, private method, `??=`, `Object.hasOwn`, `Array.prototype.at`): ROADMAP กำหนด ES2020 แต่ Next.js 15/React 19 และ dependency ส่วนหนึ่ง ship syntax ES2022 โดยไม่ transpile — เสนอเพิ่มเป็น WP **B4** ภายในเฟส 4 (ก่อน W4) มิฉะนั้นเว็บทดสอบของเจ้าของจะ parse ไม่ผ่าน
4. **เพดานแรมของ realm:** 256 MiB ต่อ runtime (§14.1) — หรือผูกกับ `MemoryPolicy` ของเครื่อง (phase-3 §16.4)
5. **ตาราง atom ของ DOM แยกจาก intern ของ JS** (§6.3) — ARCHITECTURE §12 เขียนว่าใช้ร่วม; เสนอแยกเพื่อไม่ต้องเปลี่ยน atom ของ DOM เป็น UTF-16
6. **`alert`/`confirm`/`prompt`:** ไม่ block (`confirm`/`prompt` คืนค่าทันที) ในเฟส 4 — หรือ block thread ของ renderer จนกว่าผู้ใช้ตอบ (ต้องเพิ่ม IPC แบบ sync)
7. **js-light-10 และสำเนาของเว็บทดสอบ:** เลือก 10 หน้า และอนุญาตให้ commit สำเนา build ของ `resincore.ai` / `rscraft.resincore.tech` (HTML + JS) เพื่อเป็น test ถาวรที่ไม่ต้องใช้เครือข่าย
8. **ขนาด binary:** engine + builtin ประมาณ +1.5–2.5 MB (ประมาณการ) — headroom ของ Linux ต่อเป้า 12 MB ยังพอ แต่ควรยืนยันว่าไม่ย้าย gate
   - **ตัดสินแล้ว (เจ้าของโปรเจกต์, 2026-12-08, ตอน WP-W1):** headroom ไม่พอ — W1 link engine เข้า shell ครั้งแรก, binary Linux จาก 11,278,200 เป็น 12,844,840 byte (+1.57 MB ตามประมาณการ แต่ main โตไปก่อนแล้ว) เกิน 12 MiB · เจ้าของเลือกทั้งสองทาง: (1) ย้าย gate `binary.size` เป็น **14 MiB (14,680,064 B)** สำหรับเฟส 4 (`ci.yml`, `xtask` `MAX_BINARY_BYTES`, `benches/budgets.toml`) และ (2) build `resincore-script` (และ `resincore-webapi`) ด้วย `opt-level = "s"` ใน `[profile.release.package.*]`
   - ต้นทุนความเร็วของ (2) วัดบนเครื่องนักพัฒนา (Windows x64, release + fat LTO, ชุดงานผสม 8 กรณีที่เขียนเอง: recursion, object/method, closure, array sort/map/filter, string, RegExp, JSON, Map/Set; best-of-7, median ของ 3 รอบ): **ช้าลง ≈ 12%** (1.77 s → 1.99 s) · object/method call และ closure ช้าลง ~19–20%, string/RegExp/JSON ไม่เปลี่ยน · `js.interp_ratio` (เทียบ QuickJS) ยังวัดไม่ได้ เพราะยังไม่มีชุด `benches/js` (BN4) และ QuickJS ที่ pin ไว้ — ผลกระทบต่อเป้า M4.5 (≤ 3.0) คือคูณ ratio ราว 1.12 · ถ้า BN4 วัดแล้วเกินเป้า ให้กลับมาทบทวนข้อนี้ (เช่น `opt-level = 3` เฉพาะ interpreter loop หรือย่อตาราง Unicode แทน)
   - **วัดแล้ว (WP-BN4, 2026-12-09):** บนชุด `benches/js` ราคาจริงคือช้าลง ≈ 9% (geomean), parse และ GC ไม่ต่าง · `js.interp_ratio` ยังรอ QuickJS · คงไว้ตามกติกาใน [ADR 0035](../decisions/0035-js-benchmarks-and-js-light-10.md)
9. **ข้อมูลทดสอบ:** subset ของ test262 `built-ins/` ที่ vendor เพิ่ม (ADR 0023) ทำให้ repo โตขึ้นราว 2–4 MiB ต่อ WP builtin

## 22. สถานะ implementation จริง

### WP-VM1 (branch `phase-4-js`, PR #11, 2026-12-08)

| เรื่อง | สถานะ |
|---|---|
| ที่อยู่ | `crates/resincore-script/src/vm/**` (safe Rust ทั้งหมด ไม่มี `unsafe`, ไม่มี dependency ใหม่) · API สาธารณะ: `vm::{Runtime, RuntimeLimits, EvalError, Termination, Value, Kind}` |
| Engine | NaN-boxed `Value` + arena อ้างด้วย index · bytecode แบบ register · JS→JS call ไม่ใช้ stack ของ Rust · GC mark-sweep แบบ tracing ที่ safepoint เท่านั้น (`gc_stress` รันชุด test ได้) · เพดาน heap/step/frame/native depth/interrupt |
| ภาษา | ES2015–ES2020 ยกเว้น generator, async, module, BigInt (เรียกแล้ว throw) · closure, TDZ, direct eval + `with`, Annex B block function, mapped `arguments`, destructuring, class + `super`, try/finally, for-in/of + iterator close, label, `let` ต่อรอบ |
| Builtin | `Object`, `Function` (รวม constructor), `Array`, `String`, `Number`, `Boolean`, `Symbol`, `Math`, `JSON`, `Error` ×7, iterator ของ array/string, global + URI · `RegExp` มี object แต่ยังไม่ match (WP-B2) |
| test262 ชุดที่ vendor (CI, ratchet) | 7,952 / 9,561 = 83.2% (debug ~70 วินาที) · รายการที่ล้ม 1,609 รายการพร้อมเหตุผลใน `tests/test262-run-expectations.txt` |
| test262 ชุดเต็ม ES2020 (`full_checkout`, upstream `b0f0d09`) | **20,042 / 34,075 = 58.8%** · ใน 14,033 ที่ล้ม 11,061 เป็นฟีเจอร์นอก VM1 (async 3.4k, generator 1.9k+, module, BigInt, Proxy/Reflect, TypedArray, Promise, Map/Set, cross-realm) · `built-ins` ของ builtin ที่ทำแล้ว: Array 2,683/2,764, Object 3,106/3,323, String 989/1,149 (ส่วนใหญ่รอ RegExp), Function 432/503, Math 312/312, Number 304/310, JSON 120/145 · `language` 10,647/17,364 |
| ที่ยังล้มในส่วนที่ทำแล้ว (เด่น) | reference ของ `with` ที่ต้อง resolve ก่อนประเมินฝั่งขวา (~44) · scope แยกของ parameter ที่มี default (~20) · `arguments` ใน eval ภายใน parameter (~50) · `Date` ยังไม่มี (~150 test ของ builtin อื่นใช้) · source text ของ method `static` และ bound function ใน `toString` |
| เพดาน | ทุกข้อมี test บน thread 1 MiB แบบ debug (`tests/limits_vm.rs`) · JSON stringify/reviver ลึกได้ 256 ชั้น (RangeError หลังจากนั้น) |
| Fuzz | `js_compile`, `js_eval`, `js_json` อยู่ใน matrix ของ CI · ในเครื่องไม่มี nightly/cargo-fuzz จึงตรวจด้วย `cargo check` + mutation smoke ใน `limits_vm.rs` |
| ยังไม่ทำใน VM1 | `js.realm_bytes` ยังไม่รายงาน · ยังไม่มี verifier ของ bytecode · PropertyMap ยังไม่ใช่ shape (VM2) |


### WP-B1 (branch `phase-4-js-b1`, PR #18, 2026-12-08)

| เรื่อง | สถานะ |
|---|---|
| Promise + job queue | `builtins/promise.rs` · `Promise` ครบตาม ES2020 (`all`, `allSettled`, `race`, `resolve`, `reject`, `then`/`catch`/`finally`, `@@species`) · job queue (`Runtime::jobs`) รันหลังจบ script แต่ละตัว · API สาธารณะ `Runtime::run_jobs()` / `pending_jobs()` ให้ event loop ของ W1 เรียก · GC รันได้ระหว่าง job |
| Generator / async | `generator.rs` · frame ของ generator/async ถูกย้าย register ออกไปเก็บใน object ตอน `yield`/`await` แล้วดันกลับตอน resume (frame ที่ resume เป็น entry frame ของ `run()` ของตัวเองเสมอ) · `function*`, `yield*`, async function, `await`, async generator (คิว request ตาม ES2020), `for await`, `%AsyncFromSyncIteratorPrototype%`, constructor `GeneratorFunction`/`AsyncFunction`/`AsyncGeneratorFunction` |
| Collections | `builtins/collections.rs` · `Map`/`Set` เก็บ entry ตามลำดับแทรก + index แบบ hash ด้วย key canonical (SameValueZero) · ลบแล้วเหลือรู, compact เมื่อรูเกินครึ่งและย้าย iterator ที่ลงทะเบียนไว้ · `WeakMap` เป็น ephemeron (GC ทำ fixpoint หลัง mark) · `WeakSet` ลบ key ที่ตายตอน sweep |
| Reflect / Proxy | `builtins/reflect.rs`, `builtins/proxy.rs` · internal method ของ object (`[[GetOwnProperty]]`, `[[GetPrototypeOf]]`, `[[SetPrototypeOf]]`, `[[IsExtensible]]`, `[[PreventExtensions]]`, `[[OwnPropertyKeys]]`) เปลี่ยนเป็น fallible (`JsResult`) แล้ว dispatch ไป trap ของ proxy พร้อมตรวจ invariant ครบ · proxy ซ้อนกันใช้งบ native depth (RangeError แทน stack overflow) |
| Symbol | ครบแล้วตั้งแต่ VM1 (registry, `description`) · ที่ล้มเหลือเป็น cross-realm และ test ที่ใช้ `Date` |
| test262 ชุดเต็ม ES2020 (`full_checkout`, upstream `b0f0d09`) | **27,093 / 34,075 = 79.5%** (VM1: 58.8%) · `built-ins/Promise` **524 / 530 = 98.9%** (ที่ล้ม: BigInt 3, cross-realm 1, `Promise.any` 2) · Map 154/156, Set 194/196, WeakMap 92/93, WeakSet 77/78, Reflect 151/153, Proxy 272/311, GeneratorPrototype 61/61, AsyncGeneratorPrototype 48/48 · `language` 15,909/17,364 · ที่ล้มในส่วนของ B1 เหลือแต่ cross-realm, BigInt, `Date`, module |
| test262 ชุดที่ vendor (CI, ratchet) | 10,550 / 11,315 = 93.2% · เพิ่ม `built-ins` ของ B1 1,754 ไฟล์ (1.54 MiB) ตาม `tests/data/test262/SOURCE.md` |
| ที่ล้มเด่นทั้งชุด (นอก B1) | TypedArray/ArrayBuffer/DataView/Atomics (~1.6k, B3) · BigInt (~1k, B3) · RegExp (`Date` เช่นกัน ~730 test ใช้, B2) · module + `import()` (~700, B3) · cross-realm 140 (ต้องมี `$262.createRealm`) |
| ลำดับถัดไป | B2 (RegExp, `Date`, ฯลฯ) และ B3 ตาม §19 · **B4 (syntax ES2021–ES2022: class field, private method, `??=`, `Object.hasOwn`, `Array.prototype.at`) ต้องเสร็จก่อน W4** ตามค่าที่เสนอใน §21 ข้อ 3 เพื่อให้ script ของ resincore.ai / rscraft.resincore.tech parse ได้ |

### WP-W0 (branch `phase-4-w0`, 2026-12-08)

| เรื่อง | สถานะ |
|---|---|
| Crate | `crates/resincore-webapi` (สมาชิก workspace, lint ของ workspace, `forbid(unsafe_code)`) พึ่ง `resincore-script`, `resincore-dom`, `resincore-common` — ยังไม่พึ่ง `resincore-url` (รอ W3) · API: `WebRealm` (realm ต่อ document), `HostHooks`, `NullHooks`, `ReadyState`, `InterfaceId` |
| Hook ใน VM | `crates/resincore-script/src/vm/host.rs` (ต่อจาก host ของ test262) · แก้ไฟล์ vm อื่นไม่กี่บรรทัด: variant `ObjClass::Host(Box<HostData>)` (`tag`, `id`, slot ≤ 64 ที่ GC trace), field `Runtime::host`, สองจุดใน `gc.rs` · API สาธารณะ: host function (`HostFn` + trampoline ผ่าน `Native::data`, ≤ 65,536 ตัว), `HostState` (state ของ embedder อยู่ใน runtime, `Send`), `Exception`, persistent root (`add_root`/`remove_root`, ≤ 2^20), `enqueue_microtask`, property/call/conversion helper |
| ต่างจาก §2/§7.4 | `HostHooks` ของ §2 ถูกแยกเป็นสองชั้น: ฝั่ง VM มีแค่ `HostState::group`/`collected` (สิ่งที่ GC ต้องถาม) · เวลา, console, timer, rAF, task queue, module loading อยู่ใน `resincore_webapi::HostHooks` (VM ไม่ต้องรู้) · `Math.random` ยังใช้ RNG ของ VM |
| Wrapper / weak map | `HostId` → wrapper อยู่ในตาราง weak ของ VM (`create_wrapper`/`wrapper`) · wrapper สร้างเมื่อ JS แตะ node ครั้งแรก (`document.body === document.body`) · GC จัดกลุ่มตาม `HostGroup`: node ใน document = `Retained`, subtree ที่ถูกถอด = `Tree(root)` (wrapper ในกลุ่มเดียวกันอยู่/ตายพร้อมกัน), อื่น ๆ = `Free` · fixpoint ร่วมกับ ephemeron ของ `WeakMap` · หลัง mark ตัด entry ที่ตายแล้วแจ้ง `HostState::collected` · test: cycle JS ↔ DOM ใน subtree ที่ถอดแล้วถูกเก็บ, expando ของ node ที่ต่ออยู่รอด GC (`tests/smoke.rs`, `resincore-script/tests/host_api.rs`) · ต้นทุน: ต่อ GC เดิน parent ของทุก wrapper ถึง root หนึ่งครั้ง (W2 วัดด้วย test 1 ล้านรอบ) |
| `xtask gen webidl` | `xtask/src/gen/webidl.rs` อ่าน `crates/resincore-webapi/idl/*.webidl` (EventTarget, Event + `EventInit`, Node, Element, Document, Window `[Global]`, mixin timer/`AnimationFrameProvider`, namespace `console`) → `src/generated/*.rs`: `InterfaceId` (= tag ของ host object), ตาราง interface, glue ต่อ member (ตรวจ `this`, แปลงอาร์กิวเมนต์ตาม WebIDL — `boolean`, `unsigned short`, `long`, `unsigned long`, `double`, `DOMString`, `any`, `object`, interface, callback, dictionary, typedef, `?`, optional + default, `any...`) แล้วเรียก `src/impls/*` · parser เข้มงวด: นอก subset (union, `sequence`, overload, `partial`, `static`) เป็น error · อยู่ใน `gen all --check` ของ CI · `[Impl=…]` (ของเรา) บอก module ของ mixin |
| Install | interface object + prototype ตาม WebIDL (chain ของ prototype และของ constructor, `constructor`, constant บนทั้งคู่, attribute เป็น accessor E/C, operation W/E/C, ไม่มี constructor → "Illegal constructor") · `[Global]` Window: member อยู่บน global, `Object.getPrototypeOf(window) === Window.prototype` · prototype ถูก root ไว้ |
| Impl ใน W0 | อ่าน tree ของ Node/Element/Document ครบตาม IDL, mutation ง่าย (`appendChild`, `insertBefore`, `removeChild`, `textContent`/`nodeValue`, attribute, `createElement`) · `Event` (state อยู่ใน slot ของ host object) · `console` → `HostHooks::console` · `setTimeout`/`setInterval`/`clear*` → `HostHooks::set_timer`/`clear_timer` แล้ว host เรียก `WebRealm::fire_timer` · `requestAnimationFrame` → `HostHooks::request_animation_frame` แล้ว host เรียก `WebRealm::run_animation_frame_callbacks(now)` ด้วยเวลาจาก animation clock ของ renderer · `queueMicrotask` → job queue ของ VM · `HostHooks::now` เป็นนาฬิกาเดียว (realm ไม่มีนาฬิกาของตัวเอง) |
| ยังไม่ทำ (WP ถัดไป) | event loop, `<script>`, การผูกกับ renderer (W1) · `addEventListener`/`removeEventListener`/`dispatchEvent` throw `TypeError` จนถึง W2 (listener จะเก็บใน slot ของ wrapper) · timer handler แบบ string ไม่รัน (warning ใน console) · clamp ของ timer เป็นหน้าที่ของ host · `queue_task`/`load_module` มีแค่สัญญาใน `HostHooks` |

### WP-B4 (branch `phase-4-b4`, 2026-12-08)

| เรื่อง | สถานะ |
|---|---|
| ขอบเขต | ทำตาม §21 ข้อ 3 (ถือว่าอนุมัติแล้ว): syntax และ library ES2021–ES2023 ที่ bundle จริง ship โดยไม่ transpile · test262 feature ที่เอาออกจาก `tests/common/post_es2020.rs`: class field/private method/static block/`#x in o`, logical assignment, numeric separator, hashbang, `Promise.any` + `AggregateError`, `WeakRef`, `FinalizationRegistry`, `replaceAll`, error `cause`, `Object.hasOwn`, `.at()`, `findLast`/`findLastIndex` |
| Parser | `#x` เป็น token ของ lexer · class element ใหม่ `Field` / `StaticBlock` / `PrivateName` ใน AST · initializer ของ field และ static block ถูก parse เป็น function แบบ method (strict, ห้าม `arguments`, ห้าม `super()`, `await` สงวนใน static block) · ตรวจ `AllPrivateNamesValid` ตอนจบ class body (ชื่อที่ไม่เจอส่งต่อ class ชั้นนอก, ใน eval ตรวจตอน runtime กับ env ของผู้เรียก) · `??=` `||=` `&&=` (target แบบ call เป็น SyntaxError แม้ sloppy) · `1_000` ทุกฐาน + BigInt · hashbang |
| Private name | `vm/private.rs` · private name = symbol ที่ติด flag `private` สร้างใหม่ทุกครั้งที่ประเมิน class แล้วเก็บใน binding const ของ scope ของ class (ชื่อ binding คือ `#x` จึงชนกับ identifier ไม่ได้ และ closure/eval หาเจอด้วยกลไกเดิม) · private element เป็น own property ที่ key เป็น symbol นั้น: `ordinary_own_keys` ไม่คืนให้ reflection, อ่าน/เขียนตรงจาก storage ของ object โดยไม่ผ่าน proxy trap, prototype หรือ extensibility (`Object.freeze` ไม่กระทบ) · method/accessor เป็น property ที่ไม่ writable / accessor |
| Class field | constructor เก็บรายการ element ของ instance (`[kind, key, init, setter]`) ใน `Closure::fields` · base class รัน `InitFields` ต้น constructor (ก่อน parameter), derived รันหลัง `super()` คืนค่า · static field/block รันหลัง define element ทั้งหมดตามลำดับ · ชื่อของ function นิรนามใน initializer ตาม key (key แบบ computed ตั้งตอน runtime) |
| แก้บั๊กเดิม | `super()` ใน arrow ที่ถูกเรียกจาก function อื่น (`assert.throws(() => super())`) เคยหา constructor ด้วยการเดิน frame ไปหา frame ที่ไม่ใช่ arrow ตัวแรก ซึ่งผิด · ตอนนี้ arrow จำ function ที่ครอบมันไว้ (`Closure::lexical`) แล้วหา activation ของ function นั้น (`Runtime::function_frame`) — ใช้กับ `super()`, การผูก `this` และ `InitFields` |
| Library | `Object.hasOwn`, `Array.prototype.at`/`findLast`/`findLastIndex` (+ unscopables), `String.prototype.at`/`replaceAll` (RegExp ต้องมี flag `g`; การ match รอ B2), `Promise.any`, `AggregateError`, `cause` ของ Error ทุกตัว, `WeakRef`/`FinalizationRegistry` (ถือ target แบบ strong และไม่เรียก cleanup — spec อนุญาต และทำให้ผลไม่ขึ้นกับจังหวะ GC) |
| test262 ชุดเต็ม (`full_checkout`, upstream `b0f0d09`) | ขอบเขตโตจาก 34,075 เป็น 39,848 test · ผ่าน **32,749 / 39,848 = 82.2%** (B1 วัดบนขอบเขตเดิม 27,093 / 34,075 = 79.5%) · `built-ins/Promise` 617/622 (รวม `any`), AggregateError 24/25, WeakRef 26/27, FinalizationRegistry 44/45 (ที่ล้มคือ cross-realm) · test ของ class ที่ยังล้มเกือบทั้งหมดเป็นเรื่องเดิมนอก B4: scope ของ parameter ที่มี default (`dflt-params-ref-*`, `scope-*-paramsbody-var-open`), `Date`, RegExp, TypedArray, module |
| test262 ชุดที่ vendor (CI, ratchet) | 12,491 / 13,351 = 93.6% · เพิ่ม 2,037 ไฟล์ (3.07 MiB) ตาม `tests/data/test262/SOURCE.md` |
| ยังไม่ทำ | `toString` ของ static method ยังไม่รวมคำว่า `static` (ปัญหาเดิมจาก VM1) · top-level `await` และ module รอ B3 · RegExp ใน `replaceAll` รอ B2 |

### WP-B2 (branch `phase-4-b2`, 2026-12-08)

| เรื่อง | สถานะ |
|---|---|
| RegExp engine | `src/regexp/` ของเราเอง (ไม่มี dependency ใหม่): `parse.rs` สร้าง syntax tree ตาม grammar ของ ES2020 + `d` (ไม่มี flag `u` ใช้ grammar ของ Annex B), `compile.rs` แปลงเป็นโปรแกรม backtracking, `exec.rs` เป็น VM ที่ใช้ backtrack stack แบบ explicit (ไม่ recurse) + undo trail ของ register · lookbehind compile แบบเดินถอยหลัง · `i` ใช้ตาราง Canonicalize (simple case folding เมื่อมี `u`, toUpperCase ตาม spec เมื่อไม่มี) · ทางลัด: quick scan ด้วยอักขระแรก, loop ของ body อักขระเดียวที่ไม่มี capture |
| เพดาน | step budget 10⁷ ต่อการ match และ backtrack stack ≤ 2²¹ / trail ≤ 2²² → `RangeError` (ไม่ค้าง, ไม่ panic) · การซ้อนของ pattern ≤ 256 ชั้น, group ≤ 65,535, โปรแกรม ≤ 2²⁰ คำสั่ง → `SyntaxError` · test: `regexp_limits` บน thread 1 MiB ใน `tests/limits_vm.rs` |
| Unicode | `cargo xtask gen unicode-js` อ่าน UCD 18 (CaseFolding, SpecialCasing, Scripts, ScriptExtensions, PropList, DerivedBinaryProperties, DerivedNormalizationProps, PropertyAliases, PropertyValueAliases; hash อยู่ใน `xtask/data-sources.lock`) → `src/regexp/tables.rs` 174 KB (General_Category, Script, Script_Extensions, binary property ตาม spec ทุกตัว, ตาราง Canonicalize) · อยู่ใน `gen all --check` |
| Early error | parser เรียก `Regex::check` กับ RegExp literal ทุกตัว → expectations ของชุด parse หายไป 84 กรณี |
| `RegExp` | `builtins/regexp.rs` เขียนใหม่: constructor (IsRegExp, `new.target`), `exec` (`groups`, `indices` เมื่อมี `d`), `test`, `flags`/`source`/getter ของ flag ทั้ง 7, `@@match`/`@@matchAll`/`@@replace`/`@@search`/`@@split` (ผ่าน `@@species`), RegExp String Iterator, `compile` (Annex B) · โปรแกรมที่ compile แล้ว cache ต่อ runtime ตาม (source, flags) ≤ 512 ตัว · `String.prototype.match`/`matchAll`/`replace`/`replaceAll`/`search`/`split` ส่งต่อไป Symbol method — ตาม ES2025 ดู method เฉพาะเมื่ออาร์กิวเมนต์เป็น object |
| `Date` | `builtins/date.rs`: คณิตปฏิทินตาม spec, constructor, `now`, `parse` (ISO 8601 + รูปแบบของ `toString`/`toUTCString` และรูปแบบเก่าที่ browser รับ), `UTC`, getter/setter ทุกตัว, `toISOString`/`toJSON`/`toString`/`toDateString`/`toTimeString`/`toUTCString`/`toLocale*`, `@@toPrimitive` · เวลาและ time zone มาจาก trait `DateHost` (`now_ms`, `local_offset_ms`) ค่าเริ่มต้น `SystemDateHost` = นาฬิการะบบ + UTC · W1 ตั้งด้วย `Runtime::set_date_host` ให้ใช้นาฬิกาเดียวกับ `HostHooks::now` และ time zone ของ OS |
| Annex B | method HTML ของ `String` (`anchor`, `big`, …), `getYear`/`setYear`, `toGMTString` (function เดียวกับ `toUTCString`), `RegExp.prototype.compile`, grammar ของ pattern แบบ Annex B · `__defineGetter__` ฯลฯ และ `escape`/`unescape` มีตั้งแต่ VM1 · `annexB/built-ins` ผ่านทั้งหมด |
| test262 ชุดเต็ม (`full_checkout`, upstream `b0f0d09`) | ขอบเขตโตจาก 39,848 เป็น 39,875 (เอา `regexp-match-indices` ออกจาก `post_es2020.rs`) · ผ่าน **34,986 / 39,875 = 87.7%** (B4: 82.2%) — gate B2 ≥ 75% ผ่าน · `built-ins/RegExp` **1,396 / 1,517 = 92.0%** (gate M4.2 ≥ 85% ผ่าน) · `Date` 599/602 (ที่ล้มคือ cross-realm) · RegExpStringIteratorPrototype 17/17 · `String` 1,184/1,200 · `annexB` 601/845 |
| RegExp ที่ยังล้ม | `property-escapes` 90: test ที่ commit นี้ตรวจกับ Unicode 17 แต่ตารางของเราเป็น Unicode 18 ตามเวอร์ชันที่ทั้ง repo pin (ต่างกันเฉพาะ code point ที่เพิ่ม/เปลี่ยนใน 18) · `CharacterClassEscapes` 12: ใช้ flag `v` โดยไม่ประกาศ feature (`v` ยังอยู่นอกขอบเขต) · `this-val-non-obj` 9: ใช้ BigInt (B3) · cross-realm · literal ที่มี lone surrogate 4 (source ของ pattern เก็บเป็น UTF-8 ใน AST) |
| `annexB` ที่ยังล้ม | ~240 เป็นกรณีขอบของ B.3.3 (function ใน block: eval-code, การข้ามเมื่อชื่อชนกับ parameter/lexical) และ `IsHTMLDDA` — ไม่ใช่งาน regex/Date และไม่มีผลกับ bundle ของ React จึงยกไปทำทีหลัง · RegExp legacy static (`RegExp.$1`, feature `legacy-regexp`) ยังอยู่นอกขอบเขต |
| test262 ชุดที่ vendor (CI, ratchet) | 14,715 / 15,477 = 95.1% (B4: 12,491 / 13,351 = 93.6%) · เพิ่ม 2,190 ไฟล์ (2.96 MiB) ตาม `tests/data/test262/SOURCE.md` |
| Fuzz | `fuzz/fuzz_targets/js_regexp.rs` (byte แรกเป็น flag, pattern กับ input คั่นด้วย NUL; ตรวจว่า match อยู่ในขอบของ input, sticky เริ่มที่ lastIndex, pattern ที่ compile ได้ผ่าน early error) อยู่ใน matrix ของ CI · ในเครื่องไม่มี nightly จึงตรวจด้วย `regexp_mutation_smoke` ใน `tests/limits_vm.rs` · รอบ 1 ชั่วโมงทำก่อนปิด M4.2 |

### WP-W1 (branch `phase-4-w1`, 2026-12-08)

| เรื่อง | สถานะ |
|---|---|
| Event loop | `resincore-render/src/event_loop.rs` ตาม [ADR 0028](../decisions/0028-script-event-loop-clock.md): realm lazy (หน้าไม่มี script ไม่สร้าง runtime), นาฬิกา monotonic ของ renderer, คิว timer + clamp (ซ้อน > 5 ชั้น ≥ 4 ms, เบื้องหลัง ≥ 1 s), microtask checkpoint หลังทุก task, rAF บน `BeginFrame`, console เก็บ 1,000 บรรทัด (`RESINCORE_JS_CONSOLE=1` พิมพ์ไป stderr), `Date.now()` ใช้นาฬิกาเดียวกัน |
| IPC | `FromRenderer::WakeAfter(Option<u32>)`, `ToRenderer::Wake`, `ResourceKind::Script` → `Destination::Script` · ORB สำหรับ script: media และ `text/csv` ถูกบล็อก, `nosniff` ยอมเฉพาะ JavaScript MIME · browser เก็บกำหนดเวลาต่อ channel, ส่ง `Wake` ใน tick (ไม่ส่งให้แท็บ frozen), shell เลื่อน tick มาที่ `Browser::next_wake` |
| Parser | `resincore_html::DocumentParser` หยุดหลัง `</script>` ทุกตัว (`ParseStep::Script(node)`) · `preload_scan` (tokenizer อย่างเดียว) หา `<script src>` และ `<link rel=stylesheet>` ล่วงหน้า · `script_kind` แยก classic / module / data block |
| `<script>` | classic แบบ inline, blocking, `defer` (ตามลำดับหลัง parse), `async` (เมื่อมาถึง) · preload ที่ URL ตรงกันถูกใช้ซ้ำ · ≤ 512 script, ≤ 16 MiB ต่อไฟล์ · `type=module` ข้ามพร้อม warning จนกว่า B3 · `nomodule` รัน (เรายังไม่รองรับ module) · `readyState` loading → interactive (`DOMContentLoaded` ที่ document) → complete (`load` ที่ window หลัง commit และ async ครบ) |
| Web API | `location` (อ่าน), `navigator` (userAgent, platform, language(s), hardwareConcurrency, …), `performance` (`now`, `timeOrigin`), `document.URL`/`documentURI`/`characterSet`/`contentType` · `addEventListener`/`removeEventListener`/`dispatchEvent` ครบ (capture/bubble, `once`, `passive`, `handleEvent`, `stopPropagation`/`stopImmediatePropagation`, listener ที่ throw ถูก report เป็น `Uncaught …`) — ดึงมาจาก W2 เพราะ `DOMContentLoaded`/`load` ต้องใช้ · `WebRealm::fire_event` สำหรับ event ของ host |
| หลัง script | ถ้า document เปลี่ยน: restyle + layout ใหม่ (incremental), ขอรูปใหม่, `TitleChanged` |
| ขนาด binary | Linux 11.28 → 12.84 MB ด้วย `opt-level = 3` · ตาม §21 ข้อ 8 (ตัดสินแล้ว): gate เป็น 14 MiB และ engine build ด้วย `opt-level = "s"` (เล็กลง ~3%, interpreter ช้าลง ≈ 12%) |
| ยังไม่ทำ | `document.write`, script ที่ script สร้างเอง และ `document.currentScript` (W2; Next.js โหลด chunk ด้วยวิธีนี้), event จาก input (W2), module (B3), time zone ของ OS (UTC), watchdog ขัดจังหวะ script (SEC) |
| Test | `event_loop::tests` (lazy realm, ลำดับ timer + microtask, interval, clamp, เบื้องหลัง, error), `host::tests` (`static_pages_make_no_realm`, `scripts_run_in_spec_order`, `timers_wake_the_renderer_and_mutations_relayout`, `animation_frames_ride_begin_frame`), `resincore-browser` `script_timers_wake_the_renderer` (ทั้ง stack), `resincore-html` script/preload, webapi `smoke.rs` (listener, event ของ host, location/navigator/performance), ORB `scripts` |

### WP-W2 (branch `phase-4-w2`, 2026-12-08)

| เรื่อง | สถานะ |
|---|---|
| Node tree | `Node`: `childNodes`, `cloneNode` (ลึก/ตื้น, ข้ามเอกสารได้), `replaceChild`, `isEqualNode`/`isSameNode`, `compareDocumentPosition`, `getRootNode`, `baseURI` · mixin `ParentNode` (`append`/`prepend`/`replaceChildren`/`querySelector(All)`/`children`/…), `ChildNode` (`before`/`after`/`replaceWith`/`remove`), `NonDocumentTypeChildNode` · `CharacterData`/`Text`/`Comment`/`DocumentFragment`/`DocumentType` · การแทรก fragment แตกลูกออกตามสเปก และตรวจ hierarchy ก่อนแก้ |
| Element | attribute แบบ NS, `toggleAttribute`, `getAttributeNames`, `classList` (`DOMTokenList`), `closest`/`matches` (selector ของ `resincore-css`), `getElementsByTagName/ClassName` (array ไม่ live), `insertAdjacent*`, `innerHTML`/`outerHTML` (fragment parser ของ `resincore-html`; serializer ใหม่ `resincore_html::serialize_*` ไม่ใช้ recursion, ≤ 64 MiB) · `<template>.content` |
| HTML element | `HTMLElement` (`hidden`, `title`, `lang`, `dir`, `tabIndex`, `click()`, `focus()`/`blur()`, `style`), interface ของ script, input, textarea, select, option, button, form, a, link, img, iframe, template, style, meta, label พร้อม attribute reflection · `SVGElement` |
| CSSOM | `CSSStyleDeclaration` บน attribute `style`: `cssText`, `getPropertyValue`/`setProperty`/`removeProperty`, property camelCase และแบบมีขีดทุกตัวที่ `resincore-css` รู้จัก |
| Form state | realm เก็บ `ControlState{value, checked}` ต่อ node: script เขียน → host ดึงด้วย `take_control_changes` แล้วแก้ control ของ renderer (`apply_script_control`) · ผู้ใช้พิมพ์/คลิก → host ส่งเข้า realm (`set_control_value`/`set_control_checked`, radio group) ก่อน fire `input`/`change` · `form.reset()` และ `form.submit()`/`click()` ผ่าน activation ของ renderer |
| Event | `CustomEvent`, `UIEvent`, `MouseEvent`, `PointerEvent`, `WheelEvent`, `KeyboardEvent`, `FocusEvent`, `InputEvent` (constructor + init dictionary) · `composedPath`, `srcElement`, `cancelBubble`, `returnValue`, `initEvent`, `document.createEvent` |
| Input จาก renderer | `host/dom_events.rs`: `pointerover/out`, `mouseover/out`, `pointermove`/`mousemove`, `pointerdown`/`mousedown`, `pointerup`/`mouseup`, `click` ที่ common ancestor ของจุดกดกับจุดปล่อย (checkbox/radio เปลี่ยนสถานะก่อน listener แล้วคืนค่าถ้าถูก cancel — HTML legacy-pre-activation), `dblclick`, `keydown`/`keyup` (`key`, `code`, `keyCode`), `keypress`, `beforeinput`, `wheel` · event ที่ cancel ได้และถูก `preventDefault` ข้าม default action ของ renderer (เลื่อนหน้า, toggle, ไปลิงก์, submit) · หลัง default: `input` (พร้อม `data`/`inputType`) และ `change` (select ทันที, text เมื่อ blur), `focus`/`blur`/`focusin`/`focusout`, `document.activeElement` · paste/cut/undo/IME ก็ fire `input` |
| Script ที่ script สร้าง | ตาม HTML "prepare the script element": inline รันทันทีตอนแทรก (`Runtime::run_nested_script`), external ขอผ่าน `ResourceKind::Script` แล้วรันเมื่อมาถึง พร้อม `load`/`error` ที่ element · ตั้ง `src` บน script ที่อยู่ในเอกสารและยังไม่เริ่มก็เริ่มได้ · script ใน `innerHTML` ไม่รัน · clone เก็บสถานะ "already started" · `load` ของ window รอ script เหล่านี้ · `document.currentScript` ถูกต้องทั้ง parser script, inline ที่แทรก และ external |
| Generator | `xtask gen webidl`: ค่าคงที่ฐานสิบหก, alias module ของ interface (`HTMLIFrameElement` → `htmli_frame_element`) |
| ยังไม่ทำ | `dataset`, `document.write`, script `async=false` ที่ต้องรันตามลำดับ (รันเมื่อมาถึง), collection แบบ live (`children`/`getElementsBy*` คืน array), `mouseenter`/`mouseleave` (React สร้างเองจาก over/out), พิกัด `pageX`/`offsetX`/`screenX` (= client), การยกเลิก radio ที่ถูก cancel คืนเฉพาะตัวที่คลิก, `contextmenu`/`auxclick`, event `submit` ที่ cancel ได้ก่อน renderer ส่งฟอร์ม และ `requestSubmit` (W3), geometry (`getBoundingClientRect` — W3) |
| Test | `resincore-webapi/tests/dom.rs` (tree API, innerHTML/serialize, classList/style, interface + form state, UI event ที่ trusted, focus, script ที่แทรก), `host::tests` (`script_inserted_scripts_load_and_see_current_script`, `input_fires_trusted_dom_events`), `host::dom_events::tests`, `resincore-html` serialize, fuzz `webapi_dom` |

### WP-B3 (branch `phase-4-b3`, 2026-12-08)

| เรื่อง | สถานะ |
|---|---|
| ขอบเขต | `ArrayBuffer`, typed array ทั้ง 11 ชนิด (ไม่รวม `Float16Array`), `DataView`, `BigInt` (ค่า, literal, operator, `BigInt64Array`/`BigUint64Array`), ES module และ `import()` ผ่าน host hook · `TypedArray.prototype.at` เอาออกจาก `tests/common/post_es2020.rs` · `SharedArrayBuffer`/`Atomics` ไม่ทำตามขอบเขต (design §14.3) |
| BigInt | `vm/bignum.rs` · sign-magnitude, limb 32 บิตแบบ little-endian, algorithm แบบ schoolbook · `Value` มี tag ที่ห้าชี้ไปที่ arena ของ BigInt ที่ intern ไว้ (ค่าเท่ากันได้ index เดียวกัน) · ขนาดไม่เกิน 2^20 บิต ผลที่ใหญ่กว่านั้นเป็น `RangeError` ก่อนจองหน่วยความจำ · operator ทุกตัว (`**`, shift, bitwise, เปรียบเทียบกับ Number/String), `BigInt.asIntN`/`asUintN`, `toString(radix)` |
| Binary data | `vm/builtins/typed.rs` · buffer ขนาดคงที่ เก็บแบบ little-endian ไม่เกิน 2 GiB และไม่เกินงบ heap · typed array เป็น integer-indexed exotic object: `object.rs` ถาม `Runtime::ta_key` ว่า key เป็น canonical numeric string หรือไม่ แล้วอ่าน/เขียน element โดยตรง · detach ผ่าน `$262.detachArrayBuffer` ของ host ทดสอบ · `DataView` ครบทุก getter/setter รวม BigInt |
| Module | `vm/compile/module.rs` แปลง module เป็น code เดียวที่มีสองช่วง (instantiate: hoist function และ binding, evaluate: รัน body) · import เป็น live binding อ่านผ่าน cell (`ImportCell`) · namespace เป็น exotic object (`ModuleNamespace`) · `vm/module.rs` เก็บ module map, link แบบ batch (ResolveExport, GetExportedNames, ambiguous star export), evaluate แบบ Tarjan สำหรับ cycle พร้อม cache error · `import.meta` และ `import()` ใช้ module ของ code ที่เรียก (eval และ `Function` สืบต่อ) |
| Host contract | `HostState::resolve_module(spec, referrer)`, `load_module(key) -> ModuleSource{Pending, Ready, Failed}`, `import_meta(key)` · ฝั่ง embedder: `Runtime::eval_module(key, src)` และ `Runtime::provide_module(key, Ok/Err)` สำหรับโหลดแบบ async · VM ไม่อ่าน filesystem เอง · `import()` เดินต่อผ่าน microtask `Job::Modules` |
| เพดาน | module ไม่เกิน 10,000 ต่อ runtime · link, การ resolve export (รวม `export *`), GetExportedNames และ evaluate (Tarjan) ใช้ work list บน heap ทั้งหมด จึงไม่กิน native stack ตามขนาดของ graph · `export *` ซ้อนได้ไม่เกิน 1,000 ชั้น (`RangeError`) · op ของ module อยู่ใน helper `#[inline(never)]` นอก `exec` · test ใหม่ใน `tests/limits_vm.rs` บน thread 1 MiB แบบ debug: import chain 2,000 ผ่าน, `export *` 900 ชั้นผ่าน 1,200 ชั้นเป็น `RangeError`, BigInt และ `ArrayBuffer` ขนาดใหญ่เกินเป็น `RangeError` · กรณีของ module ผ่านได้แม้ stack 192 KiB |
| test262 ชุดเต็ม (`full_checkout`, upstream `b0f0d09`) | วัดหลัง merge B2 · ขอบเขต 39,886 test (รวม `TypedArray.prototype.at`) · ผ่าน **38,432 / 39,886 = 96.35%** — gate M4.1 ≥ 85% ผ่าน (B2: 87.7%; ก่อน merge B2 วัดได้ 36,184 / 39,859 = 90.78%) · `language/module-code` 315/316, `language/expressions/dynamic-import` 554/555, `import.meta` 22/22, `language/import` 4/4, `language/export` 3/3, `TypedArray` 1,185/1,192, `TypedArrayConstructors` 650/728, `ArrayBuffer` 80/83, `DataView` 437/477, `BigInt` 76/77 · ที่ยังล้มส่วนใหญ่อยู่นอก B3: `Atomics` 0/270, `SharedArrayBuffer` 0/60, `annexB` 244 (B.3.3 และ `IsHTMLDDA`), test cross-realm (`$262.createRealm`), RegExp 112 |
| test262 ชุดที่ vendor (CI, ratchet) | 17,545 / 17,913 = 97.95% (หลัง merge B2) · เพิ่ม 2,483 ไฟล์ (2.95 MiB) รวม fixture ของ module 35 ไฟล์ที่ test เดิมใช้แต่ยังไม่ได้ vendor ตาม `tests/data/test262/SOURCE.md` · โฟลเดอร์รวม **23.1 MiB เกินจุด review ~20 MiB ของ ADR 0023** (B2 + B3 เพิ่มรวม ~6 MiB) — ต้องให้เจ้าของโปรเจกต์ตัดสินว่าจะย้ายไป data crate ตาม ADR 0015 หรือ sample ให้น้อยลง · runner ใช้ `FileModules` ที่ key เป็น path สัมพัทธ์กับโฟลเดอร์ของ test |
| ยังไม่ทำ | top-level `await` และ `arbitrary-module-namespace-names` (ยังอยู่ใน `post_es2020.rs`) · `SharedArrayBuffer`/`Atomics` · `resizable-arraybuffer`/`arraybuffer-transfer`/`Float16Array` (หลัง ES2020) · test แบบ cross-realm ของ typed array ($262.createRealm) |
### WP-W3 (branch `phase-4-w3`, 2026-12-09)

การตัดสินใจหลักอยู่ใน [ADR 0032](../decisions/0032-web-apis-in-js-and-script-requests.md)

| เรื่อง | สถานะ |
|---|---|
| โครงสร้าง | `resincore-webapi/src/w3.js` (ไลบรารี JS ติดตั้งครั้งเดียวต่อ realm ใน `WebRealm::new`) + `w3.rs` (native function ที่ JS เรียก, body ขนาดใหญ่เก็บฝั่ง Rust, เพดานทุกตัว) · hook ใหม่ใน `HostHooks`: `fetch`, `abort_fetch`, `cookie`, `set_cookie`, `storage`, `storage_changed`, `navigate`, `url_changed`, `history_go` · `WebRealm::deliver_fetch`/`fail_fetch`/`set_history_length` |
| URL และ encoding | `URL` (setter ครบ, `canParse`, `parse`, `searchParams` ผูกกัน), `URLSearchParams`, `TextEncoder`/`TextDecoder` (utf-8 แบบ stream, windows-1252, utf-16le, `fatal`, BOM), `atob`/`btoa`, `TextEncoderStream`/`TextDecoderStream` |
| Fetch | `Headers` (guard, เรียงตอน iterate, `getSetCookie`), `Request`, `Response` (`error`/`json`/`redirect`/`clone`), body mixin (`text`/`json`/`arrayBuffer`/`blob`/`formData`/`bytes`/`body` เป็น stream), `fetch()` พร้อม `AbortSignal`, `FormData` (จาก `<form>`, multipart), `Blob` · `XMLHttpRequest` (async, event ครบ, `responseType` text/json/arraybuffer/blob) |
| Stream | `ReadableStream` (reader, `tee`, `pipeTo`/`pipeThrough`, async iterator, `from`), `WritableStream`, `TransformStream` |
| อื่น ๆ | `AbortController`/`AbortSignal` (`abort`, `timeout`, `any`), `DOMException` (code ครบ), `crypto.getRandomValues`/`randomUUID`, `structuredClone` |
| Storage | `localStorage`/`sessionStorage` (Proxy ให้เข้าถึงด้วยชื่อ, quota 5 MiB, `QuotaExceededError`) · renderer ได้ snapshot (`ToRenderer::Storage`) ก่อน script แรก, ส่งการเปลี่ยนด้วย `StorageChanged` · browser เก็บในหน่วยความจำต่อ origin (≤ 256 origin, 10 MiB) และ `sessionStorage` ต่อแท็บ |
| Cookie | `document.cookie` อ่านจาก `ToRenderer::Cookies` (network ส่ง `FromNet::DocumentCookies` ก่อน `Response` ของเอกสาร ไม่รวม `HttpOnly`) + มุมมองในเครื่อง · เขียนด้วย `ToNet::SetDocumentCookie` → `CookieJar::set_from_script` (ห้าม `HttpOnly`, ห้ามแทน `HttpOnly`) |
| History/Location | `history.pushState`/`replaceState` (same-origin, `structuredClone` state, `length`), `go`/`back`/`forward` (→ `HistoryGo`), `location` setter ทุกตัว, `assign`/`replace`/`reload`, เปลี่ยนเฉพาะ hash → `hashchange` ไม่โหลดใหม่ · browser อัปเดต URL และรายการ history ของแท็บด้วย `UrlChanged` (ตรวจ same-origin) |
| Browser | `browser/script.rs`: ตัด forbidden header, ปฏิเสธคำขอข้าม origin ที่ต้อง preflight, `Origin`, ตรวจ `Access-Control-Allow-Origin`/`-Credentials`, กรอง header ที่หน้าเห็น, opaque สำหรับ `no-cors`, `status_text` จากตาราง, `redirected` · `Destination::Fetch` และ method `PUT`/`DELETE`/`PATCH`/`OPTIONS` ใน network |
| Form | การส่งฟอร์มของผู้ใช้บนหน้าที่มี script fire `submit` ที่ cancel ได้ก่อน (`PageOutput::Submit`), `requestSubmit()` · แก้ bug: เอกสารที่ commit ไม่ได้ตั้ง URL ของ `Page` ทำให้ลิงก์และ action แบบ relative ไม่ resolve |
| ยังไม่ทำ | CORS preflight (คำขอที่ต้องการถูกปฏิเสธ), `popstate` (back/forward ของ browser โหลดเต็มหน้า), `redirect: "manual"/"error"`, `localStorage` แบบถาวร, ค่า storage > 256 KiB ข้ามเอกสาร, cookie จาก response ของ `fetch` เข้ามุมมอง `document.cookie`, Blob URL, sync XHR, `crypto.subtle`, `SubmitEvent.submitter`, body ของ request > 1 MiB, typed array (มากับ B3) |
| Test | `resincore-webapi/tests/w3.rs`, `host::tests` (`script_requests_reach_the_browser_and_fetch_answers_come_back`, `submissions_fire_a_cancelable_submit_event`), `resincore-browser/tests/harness.rs` (`script_fetch_cookies_storage_and_history_go_through_the_browser`), `cookie::tests::script_cookies_never_touch_http_only`, IPC roundtrip/fuzz corpus |

### WP-W4 (branch `phase-4-w4`, 2026-12-09)

การตัดสินใจหลักอยู่ใน [ADR 0033](../decisions/0033-layout-queries-and-rendering-update.md)

| เรื่อง | สถานะ |
|---|---|
| โครงสร้าง | `resincore-webapi/src/w4.js` (ติดตั้งต่อจาก `w3.js`) + `w4.rs` (native: viewport, media, geometry, style, scroll, task, journal ของ mutation) · hook ใหม่ใน `HostHooks`: `viewport`, `element_geometry`, `computed_style`, `scroll_to` (และ `queue_task`, `load_module` ที่มีอยู่ถูกใช้จริง) · `WebRealm::run_task`/`checkpoint`/`update_rendering`/`eval_module`/`provide_module` |
| Layout จาก script | host ยืม `Page` ให้ `EventLoop` ระหว่าง script (`lend_page`/`take_page`) · geometry และ computed style relayout ก่อนตอบถ้า DOM เปลี่ยน (`render/src/geometry.rs`) · `getBoundingClientRect`/`getClientRects`, `client*`, `scroll*` (setter → `scroll_to`), `offset*`, `scrollIntoView`, `checkVisibility`, `scrollTo`/`scrollBy` ของ window |
| Style และ media | `getComputedStyle` (snapshot ~80 property ทั้งชื่อ kebab และ camel, `getPropertyValue`) · `matchMedia`/`MediaQueryList` (`change` ที่ rendering update) · feature คงที่ของ desktop ใน `resincore-css::media_matches` · `CSS.escape`/`supports` · `innerWidth`/`devicePixelRatio`/`screen`/`visualViewport` |
| Observer | `MutationObserver` (journal ≤ 100k record, ส่งที่ microtask checkpoint, `subtree`/`attributeFilter`/`attributeOldValue`/`takeRecords`) · `ResizeObserver` และ `IntersectionObserver` (`rootMargin`, `threshold`, root เป็น element) ที่ rendering update · `PerformanceObserver` (stub) |
| Task | `MessageChannel`/`MessagePort`/`window.postMessage` เป็น posted-message task (รันก่อน timer) · `structuredClone` แบบรักษา cycle · `requestIdleCallback`/`cancelIdleCallback` · `performance.mark`/`measure`/`getEntries*` |
| DOM เพิ่ม | `dataset`, `attributes` (NamedNodeMap แบบ live) + `Attr`, `getAttributeNode`/`setAttributeNode`/`removeAttributeNode`, `classList` แบบ index และ iterate ได้ (รวมเมื่อ core-js แทน iterator ด้วย `Array.prototype.values`), `document.getElementsByName`, `DOMParser` (HTML), `XMLSerializer`, `attachShadow`/`shadowRoot`, `Element.animate`/`getAnimations` (no-op), `Error.prototype.stack`/`Error.captureStackTrace` |
| Module | `<script type=module>` (inline และ `src`, deferred หรือ `async`), `import` แบบ static/dynamic, `import.meta.url` · resolve URL และ path `/`, `./`, `../` · host ดึงด้วย `ResourceKind::Script` แล้ว `provide_module` |
| Rendering | แก้ bug ของ tile: แถบ tile ถูกวาดด้วย scroll เท่ากับแถวบนสุดของแถบ ทำให้กล่อง `position: fixed` ถูกวาดซ้ำทุก 256 px · ตอนนี้วาดด้วย scroll จริง และ tile ทั้งหมดหมดอายุเมื่อ scroll เปลี่ยนบนหน้าที่มีกล่อง fixed/sticky |
| เว็บจริง | rscraft.resincore.tech: hydrate ไม่มี error ของหน้า (เหลือแค่ feature probe ของ core-js ที่ถูก catch) และปุ่มสลับธีมทำงาน · resincore.ai ตอบ HTTP 502 จาก server เองตลอดช่วงทดสอบ จึงยังยืนยันไม่ได้ · `resincore-browser/tests/realsites.rs` (`#[ignore]`, ต้องใช้เครือข่าย) รันทั้งเบราว์เซอร์กับ network จริงและบันทึกภาพหน้าจอได้ |
| ยังไม่ทำ | record ของ MutationObserver ถูกกรองกับต้นไม้ตอนส่ง (node ที่ถูกถอดออกก่อนส่งไม่มี record, ไม่มี transient observer) และ `oldValue` ของ `characterData` เป็น `null` · shadow root ไม่ถูกวาด ไม่มี slot และไม่ retarget event · ไม่มี import map, `modulepreload`, top-level await และการตรวจ MIME/CORS ของ module (SEC) · `DOMContentLoaded` ไม่รอ module graph ที่ยัง import ไม่ครบ · `getComputedStyle` ไม่ live และไม่ครบทุก property · IntersectionObserver ไม่คิด clip ของ scroll container ระหว่างทาง · `Error.stack` ไม่มีตำแหน่ง · animation จริงของ `Element.animate` · ไอคอน SVG inline บางตัวบน rscraft ยังไม่ถูกวาด (งาน render) · gate WPT html/syntax ≥ 80% ของ §19 ยังไม่ได้วัด |
| Test | `resincore-webapi/tests/w4.rs` (10 test: attributes/classList/dataset, matchMedia + resize, ลำดับ posted message, MutationObserver, geometry/computed style, RO/IO, DOMParser/shadow, module), `host::tests::module_scripts_load_their_imports`, `resincore-browser/tests/vite_react.rs` (แอป Vite + React 19 ที่ build จริงใน `tests/data/vite-react` render แล้วนับการคลิก), `composite::fixed_box_is_drawn_once_across_tiles`, `media::tests` |

### WP-SEC (branch `phase-4-sec`, 2026-12-09)

การตัดสินใจหลักอยู่ใน [ADR 0034](../decisions/0034-csp-and-script-watchdog.md)

| เรื่อง | สถานะ |
|---|---|
| Module script | `ResourceKind::ModuleScript` (CORS แบบ font) · renderer ไม่รัน module ที่ MIME ไม่ใช่ JavaScript |
| นาฬิกา | `performance.now()`/`Date.now()` ปัดเป็น 100 µs และไม่ย้อนหลัง (`event_loop::coarse_ms`) |
| CSP | `resincore_url::csp` (CSP2, ทุก policy ต้องผ่าน) · browser ตรวจ subresource ตาม kind และ `fetch()` ด้วย `connect-src` · renderer ตรวจ inline script (nonce, sha256, `'unsafe-inline'`) ทั้งจาก parser และที่ script สร้าง · `eval`/`Function` → `EvalError` เมื่อไม่มี `'unsafe-eval'` (`HostState::can_compile_strings`) · `ToRenderer::ContentSecurityPolicy` ใหม่ |
| Script ค้าง | `ScriptWatch` (busy count + stop flag) · แถบ "This page is not responding" + "Stop script" หลัง 5 s · flag ถึง realm ด้วย `Runtime::set_kill_switch` · ยังค้าง 2 s หลังกด → จบ renderer · renderer process: control word หลัง tile ใน section (`SECTION_BYTES`) + thread `script-watch` · `Command::StopScript` |
| มีอยู่แล้ว | ORB ของ script และ `SameSite` ใน `resincore-net` |
| ยังไม่ทำ | `'strict-dynamic'`, `'unsafe-hashes'`, sha384/512, report, `frame-ancestors`, CSP จาก `<meta>`, `style-src` กับ style inline, ตรวจหลัง redirect, inline event handler · gate "ปุ่มหยุดทำงานภายใน 1 s" วัดด้วย test ของ renderer (flag → หยุดที่ safepoint ถัดไป) ยังไม่ได้วัดในหน้าต่างจริง |
| Test | `resincore-browser/tests/sec.rs` (CSP ทั้งสองฝั่ง, ไม่มี policy ไม่เปลี่ยน, แถบ → หยุด → จบ renderer, renderer ที่กลับมาได้หน้าเดิม), `host::tests::stop_script_ends_an_endless_loop_and_turns_script_off`, `host::tests::module_scripts_load_their_imports`, `event_loop::tests::script_clock_is_coarse`, `csp::tests`, `watch::tests` |

### WP-BN4 (branch `phase-4-bn4`, 2026-12-09)

การตัดสินใจหลักอยู่ใน [ADR 0035](../decisions/0035-js-benchmarks-and-js-light-10.md)

| เรื่อง | สถานะ |
|---|---|
| ตัววัด | scenario `js` ของ `resincore-bench`: `js.realm_bytes`, `js.parse_compile_1mb_ms`, `js.gc_pause_ms_p99`, `js.bench.*` · budget ใน `benches/budgets.toml` · `cargo xtask bench-js [--qjs <path>] [--opt3]` รายงาน `js.interp_ratio` |
| ชุด benchmark | `benches/js/` 9 ไฟล์ที่เขียนเอง + `driver.js` (แทน Octane จนกว่าจะได้รับอนุญาตให้นำเข้า) |
| js-light-10 | `benches/data/js-light-10/` (Vite + React ของ repo + 9 หน้าที่เขียนเอง) · test `memory_of_js_light_10` · `xtask bench` อ่าน `mem.jslight10_tab_mean` |
| ผล (main ก่อน VM2) | realm 239,492 B (ผ่าน) · parse+compile 1 MiB 130–135 ms (**ไม่ผ่าน** เป้า 60) · GC pause 9–12 ms บน 33 MB (ผ่าน) · jslight10 9.4 MB/แท็บ (ผ่าน, debug) · `js.interp_ratio` ยังไม่วัด (ไม่มี QuickJS) |
| §21 ข้อ 8 | `opt-level = "s"` ช้ากว่า `3` ≈ 9% (geomean ของ `benches/js`), parse และ GC ไม่ต่าง · คงไว้ จนกว่า ratio ที่วัดได้จะเกิน 3.0 เพราะ opt-level (กติกาใน ADR 0035) |
| ภาคผนวก (2026-12-09) | QuickJS 2025-04-26 (pin, นอก git), Octane 4 ตัวใน `benches/js/octane/`, สำเนา `rscraft.resincore.tech` ใน `benches/data/sites/rscraft/` (`mem.rscraft_tab` 33.7 MB debug หลัง VM2) · `js.interp_ratio` = 2.63 บน main และ **2.22 หลัง VM2** (ผ่าน ≤ 3.0), 2.06 ด้วย `opt-level = 3` → คง `"s"` |
| ยังไม่ทำ | สำเนา `resincore.ai` (ยัง 502), p99 ของ GC จากตัวอย่างมากกว่านี้, ตัวเลข release บน R1 |

### WP-VM2 (branch `phase-4-vm2`, 2026-12-09)

การตัดสินใจหลักอยู่ใน [ADR 0036](../decisions/0036-shapes-inline-caches-strings-lazy-compile.md)

| เรื่อง | สถานะ |
|---|---|
| Shape + inline cache | `Heap::shapes` (transition tree, dictionary mode, GC สร้างใหม่) · `vm/ic.rs` (own / proto / add + global) · test `tests/vm_shapes.rs` (`Runtime::property_lookups`) |
| String | `vm/jsstr.rs`: Latin-1 / UTF-16 / rope, `StrView` · test `tests/vm_strings.rs` |
| Lazy compile | `compile/lazy.rs`: stub + scope table, parse ซ้ำเฉพาะช่วงของฟังก์ชันและข้ามฟังก์ชันซ้อน · test เทียบ bytecode eager/lazy · `tests/lazy_compile.rs` |
| ผล | realm 248,622 B · parse+compile 1 MiB 130 → 74 ms (เป้า R1 60 ยังไม่ผ่าน) · heap ที่ค้าง 8.2 → 0.45 MB · `benches/js` geomean เร็วขึ้น ≈ 18% (regexp ช้าลง ≈ 20%) · test262 runtime 17,545 เท่าเดิม |
| ยังไม่ทำ | realm แบบ lazy (ไม่จำเป็นต่อ gate), cache ของ getter/`typeof`/`prototype`, `String.prototype` ส่วนใหญ่บน `StrView`, RegExp บน Latin-1, pre-parse · `js.interp_ratio` 2.22 วัดใน BN4 ภาคผนวก |
