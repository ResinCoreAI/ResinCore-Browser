# Design — เฟส 1: Text Browser

> สถานะ: ใช้งาน (เริ่มโค้ดได้ทันทีหลัง merge เอกสารนี้) · ผู้ดูแล: ResinCore core team
> ขอบเขต: `resincore-common`, `resincore-encoding`, `resincore-html`, `resincore-dom`, `resincore-dump`, `resincore-inflate`, เครือข่ายรอบสองใน `resincore-net`, UTS #46 ใน `resincore-url`, CLI `resincore dump`, ข้อมูลทดสอบ, การวัด, fuzz
> Acceptance criteria: [ROADMAP เฟส 1](../ROADMAP.md#เฟส-1--text-browser) (M1.1–M1.5)
> ADR ที่เกิดจากเอกสารนี้: [0013](../decisions/0013-inflate-in-house.md), [0014](../decisions/0014-atom-table-per-document.md), [0015](../decisions/0015-external-data-and-test-crates.md)
>
> เอกสารนี้กำหนด **พฤติกรรม ขอบเขต และ interface ระหว่าง crate** · signature ด้านล่างคือสัญญาที่ทีมอื่นเขียนโค้ดพึ่งได้ทันที ถ้าต้องเปลี่ยนให้แก้เอกสารใน PR เดียวกันและแจ้งเจ้าของ work package ที่พึ่งมัน · พฤติกรรมด้านความปลอดภัย (เพดาน, ไม่ panic, ไม่ recursion ตามความลึกของ input) ห้ามผ่อน

## สารบัญ

1. [เป้าหมายและสิ่งที่ไม่ทำ](#1-เป้าหมายและสิ่งที่ไม่ทำ)
2. [Crate และกราฟ dependency](#2-crate-และกราฟ-dependency)
3. [กติการ่วมของเฟส](#3-กติการ่วมของเฟส)
4. [`resincore-common`](#4-resincore-common)
5. [`resincore-encoding`](#5-resincore-encoding)
6. [`resincore-html`: tokenizer](#6-resincore-html-tokenizer)
7. [`resincore-dom`](#7-resincore-dom)
8. [`resincore-html`: tree builder](#8-resincore-html-tree-builder)
9. [`resincore-dump` และ CLI `resincore dump`](#9-resincore-dump-และ-cli-resincore-dump)
10. [เครือข่ายรอบสอง (M1.4)](#10-เครือข่ายรอบสอง-m14)
11. [ข้อมูลทดสอบและตารางที่สร้างจากข้อมูลภายนอก](#11-ข้อมูลทดสอบและตารางที่สร้างจากข้อมูลภายนอก)
12. [การวัดความเร็วและหน่วยความจำ](#12-การวัดความเร็วและหน่วยความจำ)
13. [Fuzz target](#13-fuzz-target)
14. [Work package](#14-work-package)
15. [ความเสี่ยง](#15-ความเสี่ยง)
16. [สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน](#16-สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน)

---

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**ทำ:** `resincore dump <url>` ดึงหน้าเว็บ (รวมที่บีบอัด gzip/deflate และ domain ไทย) → ตัดสิน encoding → decode → tokenize → สร้าง DOM ตาม HTML Standard → พิมพ์เป็นข้อความตามโครง block หรือพิมพ์ DOM tree (`--tree`) โดยทุกชั้นเป็นโค้ดของเราเอง ผ่านชุดทดสอบสาธารณะ และมี budget ความเร็ว/หน่วยความจำที่วัดได้บนเครื่องนักพัฒนา

**ไม่ทำในเฟส 1 (non-goal ชัดแจ้ง):**

| เรื่อง | เหตุผล / มาเมื่อไร |
|---|---|
| การรัน script, `document.write`, parser pause/re-entrancy, กรณี `scripted/` ของ html5lib-tests | เฟส 4 · tree builder รองรับ **scripting flag** ทั้งสองค่าในฐานะโหมด parse เท่านั้น |
| CSS ทุกชนิด (`style`, `<link>`, `display`) | เฟส 2 · text renderer ใช้ตาราง tag → บทบาทที่ตายตัว |
| การตัดคำไทย, UAX #14, grapheme cluster เต็มรูปแบบ | M2.3 · `resincore dump` ตัดบรรทัดที่ whitespace เท่านั้น (ดู §9.3) |
| Encoding แบบ multi-byte ของ CJK (Shift_JIS, EUC-JP, ISO-2022-JP, Big5, EUC-KR, GBK, gb18030) | M6.5 · label ถูกรู้จักครบ แต่ decoder ยังไม่มี (ดู §5.2) |
| Encoder (Unicode → byte) ของ legacy encoding | เฟส 3 (form submission) |
| HTML serializer ตาม spec (`innerHTML` getter), `outerHTML` | เฟส 4 · มีเฉพาะ serializer รูปแบบทดสอบของ html5lib |
| DOM API ระดับเว็บ (event, live collection, Range, MutationObserver ตัวจริง) | เฟส 4 · เฟส 1 มีแค่ hook จุดเดียวของ mutation |
| Body แบบ streaming ใน API ของ `resincore-net`, cookie, cache, proxy, HTTP/2, brotli/zstd, DNS timeout | เฟส 3/5 · response ยังเป็น `Vec<u8>` ที่มีเพดาน |
| การอ่าน locale ของ OS ผ่าน FFI | เฟส 3 (`resincore-platform`) · เฟส 1 ใช้ flag/ตัวแปร environment/TLD |
| เครือข่ายหลาย request พร้อมกัน, subresource (รูป, CSS, iframe) | เฟส 2–3 |
| หน้าต่าง, การ render pixel | เฟส 2 |

## 2. Crate และกราฟ dependency

Crate ใหม่ (สร้างตาม [ADR 0001](../decisions/0001-workspace-layout.md) เมื่อเฟสเริ่ม):

| Crate | ชนิด | หน้าที่ | dependency |
|---|---|---|---|
| `crates/resincore-common` | engine | `Atom`/`AtomTable`, `SlotArena` + `Id<T>`, `StrBuf`, `BoundedVec`, hash, ASCII helper | — |
| `crates/resincore-encoding` | engine | Encoding Standard: label, decoder, sniffing | — |
| `crates/resincore-dom` | engine | arena DOM, mutation จุดเดียว, serializer รูปแบบทดสอบ | `resincore-common` |
| `crates/resincore-html` | engine | tokenizer, tree builder, `parse_bytes` (ประกอบ sniff + decode + parse) | `resincore-common`, `resincore-encoding`, `resincore-dom` |
| `crates/resincore-dump` | engine | **text renderer** (`render_text`) และการพิมพ์ tree — เจ้าของ M1.5 | `resincore-common`, `resincore-dom`, `resincore-url` |
| `crates/resincore-inflate` | codec (เขียนเอง, [ADR 0013](../decisions/0013-inflate-in-house.md)) | DEFLATE/zlib/gzip decoder แบบ sans-IO | — |
| `crates/resincore-testutil` | test เท่านั้น ([ADR 0015](../decisions/0015-external-data-and-test-crates.md)) | JSON reader ของ test, parser ของ `.dat`, รายการยกเว้น, counting allocator, ตัวสร้าง corpus | — |
| `crates/resincore-bench` | เครื่องมือวัด (binary `resincore-bench`, ไม่อยู่ใน `default-members`) | พิมพ์ตัวชี้วัดของเฟส 1 เป็น JSON | crate ข้างบนทั้งหมด + `resincore-testutil` |

Crate เดิมที่ถูกแก้: `resincore-url` (UTS #46 — ยังไม่มี dependency), `resincore-net` (+ `resincore-inflate`), `apps/resincore-shell` (+ `resincore-html`, `resincore-dom`, `resincore-dump`, `resincore-encoding`), `xtask` (generator, fetch-data, bench), `fuzz/`

```
                         ┌──────────────┐
                         │ resincore-common│
                         └──────┬───────┘
          ┌─────────────────────┼──────────────────────┐
          │                     │                      │
   ┌──────▼─────┐        ┌──────▼─────┐         (ไม่มี dep)        (ไม่มี dep)      (ไม่มี dep)
   │ resincore-dom │        │            │       ┌───────────────┐  ┌────────────┐  ┌──────────────┐
   └──┬───────┬─┘        │            │       │resincore-encoding│  │ resincore-url │  │resincore-inflate│
      │       │          │            │       └───────┬───────┘  └──┬──────┬──┘  └──────┬───────┘
      │   ┌───▼──────────▼───┐        │               │             │      │            │
      │   │   resincore-html    ◄────────┼───────────────┘             │   ┌──▼────────────▼──┐
      │   └────────┬─────────┘        │                             │   │    resincore-net    │
   ┌──▼────────────┼──┐               │                             │   └──┬───────────┬───┘
   │   resincore-dump  ◄─┼───────────────┼─────────────────────────────┘      │           │
   └───────┬────────┘ │               │                                    │    ┌──────▼──────┐
           │          │               │                                    │    │resincore-update│
        ┌──▼──────────▼───────────────▼────────────────────────────────────▼────┴──────┬──────┘
        │                     apps/resincore-shell (binary `resincore`)                      │
        └───────────────────────────────────────────────────────────────────────────────┘
```

กฎของกราฟ:

- `resincore-url`, `resincore-encoding`, `resincore-inflate` **ไม่มี dependency ใด ๆ** (รวมถึง `resincore-common`) → แต่ละตัวพัฒนาและ fuzz ได้อิสระ · ตาราง NFC ของ UTS #46 อยู่ใน `resincore-url` ในเฟสนี้ และย้ายไป `resincore-common` เมื่อ `resincore-text` ต้องใช้ (เฟส 2, ตาม [ADR 0007](../decisions/0007-idna-uts46-scope.md))
- Module `resincore_html::tokenizer` ห้าม `use` อะไรจาก `resincore-dom` (ตรวจใน review) — tokenizer ต้อง build/fuzz ได้โดยไม่มี DOM
- `resincore-dump` ไม่พึ่ง `resincore-html` และ `resincore-net`: รับ `&Document` เท่านั้น · การประกอบ fetch → parse → render อยู่ใน `apps/resincore-shell/src/dump.rs`
- `resincore-testutil` เป็น `dev-dependency` ของ crate engine และ dependency ปกติของ `resincore-bench` เท่านั้น · `cargo xtask ci` ตรวจว่า `cargo tree -p resincore-shell -e normal` ไม่มี `resincore-testutil`
- ทุก crate engine: ไม่มี crate ภายนอก, `unsafe_code = "forbid"` ([ADR 0011](../decisions/0011-dependency-and-unsafe-policy.md)), ไม่มี `serde`/`serde_json` แม้ใน dev-dependency ([ADR 0005](../decisions/0005-serde-json-scope.md)) — test ที่ต้องอ่าน JSON ใช้ `resincore_testutil::json`

## 3. กติการ่วมของเฟส

1. **Interface PR (I-PR):** PR แรกของทุก work package คือ public API ตามเอกสารนี้ + implementation ที่ง่ายที่สุดที่ถูกต้อง (หรือ `unimplemented!()` เฉพาะจุดที่ยังไม่มีใครพึ่ง) + test หนึ่งชุดที่รันได้ · เป้า: merge ภายในวันแรก · work package อื่นรอแค่ I-PR ไม่รองานทั้งก้อน (ดู §14)
2. **ไม่ panic บน input ใด ๆ:** ทุก parser/decoder คืนผลหรือ error; `unwrap`/index ตรงบนข้อมูลจาก input ห้ามใช้ · release build เป็น `panic = "abort"` → panic = process ตาย
3. **ไม่ recursion ตามความลึกของ input:** การเดิน tree, การทำลาย subtree, text renderer, serializer ใช้ loop + stack ที่มีเพดาน
4. **ทุกอย่างมีเพดาน:** ค่าเริ่มต้นอยู่ใน struct `…Limits`/`…Options` ของแต่ละ crate (ตารางรวมใน §8.5) · เกินเพดาน = หยุดอย่างมีระเบียบและตั้ง flag `truncated`/คืน error ไม่ใช่ crash
5. **ตาราง static สร้างด้วย `xtask` แล้ว commit** (ไม่มี `build.rs`): ไฟล์ที่สร้างชื่อ `generated.rs`/`tables.rs` มี header ระบุคำสั่งที่สร้างและ SHA-256 ของไฟล์ต้นทาง · `cargo xtask gen --check` ต้องผ่านใน `cargo xtask ci` (รายละเอียด §11.4)
6. **Streaming เท่ากับป้อนทั้งก้อน:** decoder, tokenizer, inflater, HTTP parser ต้องให้ผลเดียวกันไม่ว่า input ถูกแบ่งที่ตำแหน่งใด — มี split-point test (ทุกตำแหน่งสำหรับ input สั้น, สุ่มแบบมี seed สำหรับ input ยาว) และ fuzz target ตรวจซ้ำ
7. **รายการยกเว้น (skip list)** ใช้กลไกเดียวกับ `resincore-url`: ทุกรายการมีเหตุผล, กรณีที่ถูกยกเว้นแต่กลับมาผ่าน = test fail (ดู §11.2)
8. **Definition of Done ต่อ PR** ตาม ROADMAP: `cargo xtask ci` ผ่าน, parser ใหม่มี fuzz target ที่ type-check ได้, doc comment ครบ (`missing_docs = "warn"` + clippy `-D warnings`)
9. **นโยบายคำต้องห้ามของ repo** ใช้กับไฟล์ที่ vendor เข้ามาด้วย — ตรวจข้อมูลทดสอบก่อน commit

## 4. `resincore-common`

Module: `atom`, `arena`, `strbuf`, `bounded`, `hash`, `ascii`

### 4.1 Atom ([ADR 0014](../decisions/0014-atom-table-per-document.md))

```rust
/// ชื่อที่ intern แล้ว: bit 31 = 0 → static atom (index ในตารางที่สร้างไว้),
/// bit 31 = 1 → dynamic atom (index ใน AtomTable ที่ออกมัน)
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
#[repr(transparent)]
pub struct Atom(u32);

impl Atom {
    pub const EMPTY: Atom;                                  // "" เป็น static atom หมายเลข 0
    pub const fn is_static(self) -> bool;
    pub const fn to_raw(self) -> u32;
    pub fn from_static_str(s: &str) -> Option<Atom>;        // perfect hash, ไม่แตะ heap
    pub fn as_static_str(self) -> Option<&'static str>;
}

/// ค่าคงที่ที่สร้างจาก data/atoms.txt ใช้ใน `match` ได้
pub mod atoms { pub const DIV: Atom = /* … */; pub const HREF: Atom = /* … */; /* … */ }

pub struct AtomTable { /* blob: StrBuf, spans: Vec<StrRange>, index: Vec<u32> */ }

impl AtomTable {
    pub const fn new() -> Self;                                             // ไม่ allocate
    pub fn with_limits(max_atoms: u32, max_atom_bytes: u32) -> Self;        // ค่าเริ่มต้น 1_000_000 / 65_536
    pub fn intern(&mut self, s: &str) -> Result<Atom, CapacityError>;       // static ก่อน, แล้ว dynamic
    pub fn get(&self, s: &str) -> Option<Atom>;                             // ไม่เพิ่มรายการ
    pub fn resolve(&self, atom: Atom) -> &str;                              // atom จากตารางอื่น → "" (debug_assert)
    pub fn dynamic_len(&self) -> usize;
    pub fn heap_bytes(&self) -> usize;
}
```

- **Static atom:** รายการอยู่ที่ `crates/resincore-common/data/atoms.txt` (หนึ่งบรรทัด: `string [CONST_NAME]`; ชื่อ const ค่าเริ่มต้น = ตัวพิมพ์ใหญ่ แทนอักขระอื่นด้วย `_`; รายการที่ต่างกันแค่ตัวพิมพ์ เช่น `foreignobject`/`foreignObject` ต้องระบุชื่อเอง) ครอบคลุม: ชื่อ element ของ HTML ทั้งหมดที่ HTML Standard กล่าวถึง (รวมที่เลิกใช้), ชื่อ element/attribute ของ SVG และ MathML ที่ tree builder ต้องปรับตัวพิมพ์หรือเทียบ, attribute ของ HTML ที่ใช้บ่อย, ชื่อ namespace prefix (`xlink`, `xml`, `xmlns`) · ประมาณ 600–800 รายการ · เฟส 2 เพิ่ม property/keyword ของ CSS ต่อท้าย
- **การสร้าง:** `cargo xtask gen atoms` → `crates/resincore-common/src/atom/generated.rs`: `static STRINGS: [&str; N]`, ตาราง perfect hash แบบ displacement สองชั้น (`static DISP: [u16; _]`, `static SLOTS: [u16; _]`), และ `pub mod atoms` · hash function อยู่ใน `resincore_common::hash` (ตัวเดียวกันทั้งฝั่ง generator และ runtime — `xtask` พึ่ง `resincore-common` เพื่อใช้ฟังก์ชันเดียวกัน) · lookup = 1 hash + 1 เทียบ string
- หมายเลขของ static atom **เสถียรภายใน build เดียว** เท่านั้น: ห้ามเขียนลงดิสก์หรือส่งข้ามเวอร์ชัน (IPC ในเฟส 3 ส่งได้เพราะทุก process คือ binary เดียวกัน)
- **Dynamic atom:** อยู่ใน `AtomTable` ที่ **เอกสารเป็นเจ้าของ** (`Document` ถือหนึ่งตาราง, ถูกทิ้งพร้อมเอกสาร) · `Atom` เป็น `Copy`, ไม่มี refcount, ไม่มี global state, ไม่มี lock · atom dynamic เทียบกันได้เฉพาะที่ออกจากตารางเดียวกัน — เหตุผลและผลกระทบต่อ ARCHITECTURE §6.2 อยู่ใน ADR 0014
- HTML เป็น ASCII case-insensitive: ผู้เรียก (tokenizer) ทำ lowercase ก่อน intern · `AtomTable` เก็บตามที่ได้รับ (SVG ต้องการชื่อที่มีตัวพิมพ์ใหญ่)
- Test บังคับ: static atom ไม่ใช้ heap (`AllocCounter` ของ `resincore-testutil`: `Atom::from_static_str` + `AtomTable::intern` ของรายการ static ทั้งหมด = 0 allocation), ทุกบรรทัดของ `atoms.txt` round-trip, dynamic: intern ซ้ำได้ค่าเดิม, เกินเพดานคืน `CapacityError`

### 4.2 Arena และ id แบบ generation

```rust
pub struct Id<T> { index: u32, generation: NonZeroU32, _marker: PhantomData<fn() -> T> }  // 8 byte, Option<Id<T>> = 8 byte
impl<T> Id<T> { pub const fn index(self) -> u32; pub const fn generation(self) -> NonZeroU32; }

/// ชนิดที่เก็บ generation และลิงก์ของ free list ไว้ในตัวเอง (เพื่อไม่เสีย byte ให้ wrapper)
pub trait Slot: Sized {
    fn generation(&self) -> NonZeroU32;
    fn is_vacant(&self) -> bool;
    fn next_free(&self) -> u32;                                   // ใช้ได้เมื่อ is_vacant()
    fn vacate(&mut self, next_free: u32, generation: NonZeroU32);
}

pub struct SlotArena<T: Slot> { /* slots: Vec<T>, free_head: u32, live: u32, retired: u32 */ }

impl<T: Slot> SlotArena<T> {
    pub const fn new() -> Self;
    pub fn with_max_slots(max: u32) -> Self;
    pub fn insert_with(&mut self, make: impl FnOnce(NonZeroU32) -> T) -> Result<Id<T>, CapacityError>;
    pub fn get(&self, id: Id<T>) -> Option<&T>;                   // None ถ้า generation ไม่ตรงหรือ slot ว่าง
    pub fn get_mut(&mut self, id: Id<T>) -> Option<&mut T>;
    pub fn get_by_index(&self, index: u32) -> Option<&T>;         // สำหรับลิงก์ภายในที่เก็บแค่ index
    pub fn id_of_index(&self, index: u32) -> Option<Id<T>>;
    pub fn remove(&mut self, id: Id<T>) -> bool;                  // +1 generation, คืน slot เข้า free list
    pub fn live(&self) -> u32;
    pub fn heap_bytes(&self) -> usize;
    pub fn shrink_to_fit(&mut self);
}
```

- Generation เริ่มที่ 1 · slot ที่ generation ถึง `u32::MAX` ถูก **ปลดระวาง** (ไม่กลับเข้า free list) → handle เก่าไม่มีทางชนกับของใหม่
- `resincore-dom` ใช้ `SlotArena<Node>` โดย `NodeId = Id<Node>` · crate อื่นในเฟสถัดไป (box tree, fragment tree) ใช้ตัวเดียวกัน

### 4.3 Helper

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StrRange { pub start: u32, pub len: u32 }

/// buffer UTF-8 แบบต่อท้ายอย่างเดียว; คืนช่วงเป็น StrRange
pub struct StrBuf { /* buf: String, wasted: u32 */ }
impl StrBuf {
    pub fn push(&mut self, s: &str) -> Result<StrRange, CapacityError>;
    pub fn extend_last(&mut self, range: StrRange, s: &str) -> Result<StrRange, CapacityError>; // ต่อในที่ถ้า range อยู่ท้าย buffer ไม่งั้น copy
    pub fn get(&self, range: StrRange) -> &str;                  // range ผิด → ""
    pub fn mark_wasted(&mut self, range: StrRange);
    pub fn heap_bytes(&self) -> usize;
}

pub struct BoundedVec<T> { /* inner: Vec<T>, max: usize */ }     // try_push → Err(CapacityError) เมื่อเต็ม
pub struct CapacityError;

pub mod hash { pub fn hash_bytes(seed: u32, bytes: &[u8]) -> u32; pub struct FastHasher; /* impl Hasher */ }
pub mod ascii { pub fn lower(b: u8) -> u8; pub fn eq_ignore_case(a: &[u8], b: &[u8]) -> bool; pub fn is_whitespace(b: u8) -> bool; /* TAB LF FF CR SP ตาม HTML */ }
```

`hash` ไม่ใช้ seed สุ่ม (ผลการวัดต้อง deterministic) · ตาราง hash ที่รับ key จาก input ไม่น่าเชื่อถือ (dynamic atom) ป้องกัน collision flooding ด้วยเพดานจำนวน probe + เพดานจำนวน atom ไม่ใช่ด้วย seed

## 5. `resincore-encoding`

### 5.1 API

```rust
pub struct Encoding { /* name: &'static str, kind: Kind */ }

pub static UTF_8: Encoding;        pub static UTF_16LE: Encoding;     pub static UTF_16BE: Encoding;
pub static WINDOWS_1252: Encoding; pub static WINDOWS_874: Encoding;  pub static REPLACEMENT: Encoding;
pub static X_USER_DEFINED: Encoding;
// + single-byte ที่เหลือทั้งหมด และ static ของ encoding ที่ยังไม่มี decoder (SHIFT_JIS, …)

impl Encoding {
    pub fn for_label(label: &[u8]) -> Option<&'static Encoding>;   // "get an encoding": ตัด ASCII whitespace, ไม่สนตัวพิมพ์
    pub fn for_bom(head: &[u8]) -> Option<(&'static Encoding, usize)>;
    pub fn name(&'static self) -> &'static str;                    // ชื่อ canonical เช่น "windows-874"
    pub fn has_decoder(&'static self) -> bool;
    pub fn new_decoder(&'static self) -> Decoder;                  // ไม่ตัด BOM
    pub fn new_decoder_with_bom_removal(&'static self) -> Decoder; // ตัด BOM ของ encoding ตัวเองถ้าอยู่ต้น stream
    pub fn decode<'a>(&'static self, bytes: &'a [u8]) -> (Cow<'a, str>, bool);  // ทั้งก้อน; bool = มี byte ผิดรูป
}

pub struct Decoder { /* state ≤ 16 byte */ }
impl Decoder {
    /// ต่อผลเข้า `dst`; byte ผิดรูป → U+FFFD ตาม spec; คืน true ถ้ามีการแทนที่
    /// `last = true` ที่ chunk สุดท้าย (flush ลำดับที่ค้าง)
    pub fn decode_to_string(&mut self, src: &[u8], dst: &mut String, last: bool) -> bool;
    pub fn max_utf8_len(&self, src_len: usize) -> usize;           // ขอบบนของ byte ที่จะต่อเข้า dst
    pub fn encoding(&self) -> &'static Encoding;
}

// ---- sniffing (HTML Standard "encoding sniffing algorithm") ----
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Confidence { Certain, Tentative }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source { Override, Bom, Transport, MetaPrescan, Utf8Heuristic, TldDefault, LocaleDefault, Fallback }

pub struct SniffInput<'a> {
    pub bytes: &'a [u8],                    // ทั้งเอกสารหรือเท่าที่มี; prescan อ่านไม่เกิน 1024 byte แรก
    pub override_label: Option<&'a [u8]>,   // --charset
    pub transport_label: Option<&'a [u8]>,  // charset จาก Content-Type
    pub host: Option<&'a str>,              // host ASCII ของ URL (ใช้ TLD)
    pub locale: Option<&'a str>,            // BCP 47 เช่น "th", "th-TH"
}
pub struct Sniffed { pub encoding: &'static Encoding, pub confidence: Confidence, pub source: Source }

pub fn sniff(input: &SniffInput<'_>) -> Sniffed;
pub fn prescan_meta(head: &[u8]) -> Option<&'static Encoding>;     // §13.2.3.2 "prescan a byte stream"
pub fn default_for_locale(locale: &str) -> Option<&'static Encoding>;
pub fn default_for_tld(host: &str) -> Option<&'static Encoding>;
```

### 5.2 ขอบเขต encoding

| กลุ่ม | รายการ | Decoder ในเฟส 1 |
|---|---|---|
| Unicode | UTF-8, UTF-16LE, UTF-16BE | มี |
| Single-byte ทั้ง 28 index ของ Encoding Standard | IBM866, ISO-8859-2 … 8, 8-I, 10, 13, 14, 15, 16, KOI8-R, KOI8-U, macintosh, **windows-874**, windows-1250 … 1258, x-mac-cyrillic | มี (โค้ดชุดเดียว + ตาราง 128 ช่อง/encoding) |
| พิเศษ | replacement, x-user-defined | มี |
| Multi-byte ของ CJK | Big5, EUC-JP, ISO-2022-JP, Shift_JIS, EUC-KR, GBK, gb18030 | **ไม่มี** — `for_label` คืน `Encoding` ที่ `has_decoder() == false` |

- ROADMAP เขียนว่า "ISO-8859-x ที่ใช้บ่อย" — เมื่อ decoder เป็นตาราง การทำครบทั้ง 28 ตัวมีต้นทุนเท่ากับทำบางตัว (ตารางรวม ≈ 7 KiB) จึงทำครบ
- Label ครบทุกตัวตาม Encoding Standard (สร้างจาก `encodings.json`): `tis-620`, `iso-8859-11`, `iso8859-11`, `iso885911`, `dos-874`, `windows-874` → windows-874 · `iso-8859-1`, `latin1`, `ascii` ฯลฯ → windows-1252
- Encoding ที่ไม่มี decoder: `resincore_html::parse_bytes` ถอยไป windows-1252 และตั้ง `ParseOutput::encoding_unsupported = Some(encoding)` → `resincore dump` เตือนใน stderr (ส่วน ASCII ของหน้ายังอ่านได้)
- UTF-8 decoder ทำตาม spec ทุกประการเรื่องจำนวน U+FFFD ต่อ sequence ผิดรูป (maximal subpart) · fast path: ช่วง ASCII ยาว และ `decode` ทั้งก้อนที่ถูกต้องอยู่แล้วคืน `Cow::Borrowed`
- UTF-16: surrogate เดี่ยว → U+FFFD; byte คี่ที่ค้างท้าย stream → U+FFFD

### 5.3 ลำดับการ sniff

`sniff` ทำตามลำดับ หยุดที่ข้อแรกที่ได้ผล:

| # | แหล่ง | Confidence | หมายเหตุ |
|---|---|---|---|
| 1 | BOM (`EF BB BF`, `FE FF`, `FF FE`) | Certain | ชนะทุกอย่างรวม HTTP header (ตาม spec) |
| 2 | `override_label` (`--charset`) | Certain | label ไม่รู้จัก = error ของ CLI ก่อนเริ่ม |
| 3 | `transport_label` (HTTP `Content-Type; charset=`) | Certain | label ไม่รู้จัก → ข้ามข้อนี้ |
| 4 | `<meta>` prescan ใน 1024 byte แรก | Tentative | ผลเป็น UTF-16LE/BE → UTF-8; x-user-defined → windows-1252 (ตาม spec) |
| 5 | UTF-8 heuristic: ทั้ง `bytes` เป็น UTF-8 ที่ถูกต้อง **และ** มี byte ≥ 0x80 อย่างน้อยหนึ่งตัว | Tentative | ช่อง "autodetect" ที่ spec เปิดให้ implementation กำหนด · แยก UTF-8 ที่ไม่ประกาศออกจาก TIS-620 ได้แม่นเพราะข้อความไทยใน windows-874 แทบไม่มีทางเป็น UTF-8 ที่ถูกต้อง |
| 6 | TLD ของ `host`: `.th`, `.xn--o3cw4h` (`.ไทย`) → windows-874 | Tentative | ตารางขยายได้ (เฟส 1 มีเฉพาะไทย) |
| 7 | `locale`: ภาษา `th` → windows-874; ตารางภาษาอื่นตามคำแนะนำของ Encoding Standard | Tentative | |
| 8 | windows-1252 | Tentative | |

- ที่มาของ `locale` (ตัดสินใน shell ไม่ใช่ใน crate นี้): `--locale` → ตัวแปร `RESINCORE_LOCALE` → `LC_ALL`/`LC_CTYPE`/`LANG` → ไม่มี · บน Windows เฟส 1 ไม่อ่าน locale ของ OS (ต้องใช้ FFI) — ข้อ 5–6 ครอบคลุมกรณีไทยส่วนใหญ่
- **`<meta>` ที่มาช้ากว่า 1024 byte:** เมื่อ confidence เป็น Tentative และ tree builder เจอ `<meta charset>`/`http-equiv` ที่ให้ encoding ต่างจากที่ใช้อยู่ → `parse_bytes` **เริ่ม parse ใหม่หนึ่งครั้ง** ด้วย encoding นั้นแบบ Certain (ทำได้เพราะเฟส 1 มี byte ทั้งเอกสารในหน่วยความจำ) · เฟส 3 ที่ parse แบบ streaming จะทบทวน
- Test บังคับ: ตาราง 8 ข้อข้างบนทีละข้อ + ลำดับความสำคัญทุกคู่ที่ติดกัน, prescan ไม่อ่านเกิน 1024 byte และจบเสมอ

### 5.4 ทดสอบ

WPT ส่วน encoding เกือบทั้งหมดต้องรันผ่าน JS (`TextDecoder`) จึงใช้ตรง ๆ ไม่ได้ก่อนเฟส 4 เกณฑ์ "ผ่าน encoding tests" ของ M1.1 จึงนิยามเป็น:

1. **Index ครบทุก byte:** test อ่าน `index-*.txt` ที่ vendor ไว้โดยตรง (ไม่ผ่านตารางที่สร้าง) แล้วยืนยันว่า decoder ให้ผลตรงทั้ง 256 ค่า × 28 encoding รวมช่องที่ไม่มีใน index → U+FFFD
2. **Label ครบ:** ทุก label ใน `encodings.json` → ชื่อ canonical ถูกต้อง; label ที่มี whitespace/ตัวพิมพ์ผสมผ่าน
3. **UTF-8/UTF-16 ผิดรูป:** ตารางกรณี `crates/resincore-encoding/tests/data/utf8-malformed.txt` และ `utf16-malformed.txt` (รูปแบบของเราเอง: `hex-bytes → expected code points`) ถอดมาจากกรณีของ WPT `encoding/` (`textdecoder-fatal`, `textdecoder-utf16-surrogates`, `utf-8 invalid sequences`) พร้อมระบุที่มาใน header
4. **Prescan:** `tests/data/html5lib-tests/encoding/*.dat` (รูปแบบ `#data` / `#encoding`) ป้อนผ่าน `sniff` โดยไม่มี transport/locale · รายการยกเว้นอยู่ที่ `crates/resincore-encoding/tests/expectations/html5lib-encoding.skip`
5. **Split-point:** ทุกกรณีของข้อ 3 ถูกแบ่งทุกตำแหน่ง byte
6. **ไทย:** สตริง TIS-620 ที่ครอบคลุมทุกพยัญชนะ/สระ/วรรณยุกต์ (0xA1–0xFB) และ byte เฉพาะ windows-874 (0x80 €, 0x85 …, 0x91–0x97) เทียบกับค่าที่เขียนมือ

เมื่อเฟส 4 มี `TextDecoder` จะรัน WPT ตัวจริงทับอีกชั้น

## 6. `resincore-html`: tokenizer

### 6.1 ขอบเขต

HTML Standard §13.2.5 ครบ **ทั้ง 80 state** (Data … Numeric character reference end), named character reference ครบทั้งตาราง (`entities.json`, 2,231 ชื่อ) รวมกฎ "ไม่มี `;` ใน attribute", parse error ครบทุกรหัสที่ spec นิยาม, CDATA section ตามสถานะของ adjusted current node · การ preprocess input stream (CR LF → LF, CR → LF) ทำใน tokenizer

Spec อ้างอิง = ฉบับที่ตรงกับ commit ของ html5lib-tests ที่ vendor (บันทึกใน `tests/data/html5lib-tests/SOURCE.md`) — ถ้า Living Standard ปัจจุบันกับชุดทดสอบขัดกัน ให้ยึดชุดทดสอบและบันทึกความต่างใน `SOURCE.md`

### 6.2 API

```rust
pub mod tokenizer {
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum State { Data, Rcdata, Rawtext, ScriptData, Plaintext, CdataSection, /* … ครบ 80 + 5 state ของ processing instruction */ }

    pub enum Token<'a> {
        Doctype(Doctype<'a>),
        StartTag(Tag<'a>),
        EndTag(Tag<'a>),
        Comment(&'a str),
        /// เฉพาะเมื่อเปิด `set_processing_instructions(true)` (ดูข้อท้าย §6.2)
        ProcessingInstruction { target: &'a str, data: &'a str },
        /// ช่วงอักขระต่อเนื่อง (ไม่มี U+0000); ช่วงเดียวกันอาจถูกส่งเป็นหลาย token
        Characters(&'a str),
        /// U+0000 ที่ spec ให้ส่งเป็น character token (tree builder ตัดสินตาม insertion mode)
        NullCharacter,
        Eof,
    }
    pub struct Doctype<'a> { pub name: Option<&'a str>, pub public_id: Option<&'a str>, pub system_id: Option<&'a str>, pub force_quirks: bool }
    pub struct Tag<'a> { pub name: &'a str /* lowercase แล้ว */, pub self_closing: bool, /* attrs ภายใน */ }
    impl<'a> Tag<'a> {
        pub fn attrs(&self) -> impl Iterator<Item = Attribute<'a>> + '_;   // ตามลำดับ, attribute ซ้ำถูกตัดแล้ว
        pub fn attr(&self, name: &str) -> Option<&'a str>;
    }
    pub struct Attribute<'a> { pub name: &'a str, pub value: &'a str }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct SourcePos { pub line: u32, pub column: u32, pub offset: u32 }

    pub enum SinkResult { Continue, SwitchTo(State) }

    pub trait TokenSink {
        fn token(&mut self, token: Token<'_>, pos: SourcePos) -> SinkResult;
        fn parse_error(&mut self, _error: ParseError, _pos: SourcePos) {}
        /// ใช้ตัดสิน `<![CDATA[`: false เมื่อ adjusted current node อยู่นอก HTML namespace
        fn in_html_namespace(&self) -> bool { true }
    }

    pub struct Tokenizer { /* state, buffer ชั่วคราว, last start tag, ตำแหน่ง */ }
    impl Tokenizer {
        pub fn new() -> Self;
        pub fn set_state(&mut self, state: State);
        pub fn set_last_start_tag(&mut self, name: &str);
        pub fn set_processing_instructions(&mut self, enabled: bool); // ค่าเริ่มต้น false
        pub fn feed<S: TokenSink>(&mut self, chunk: &str, sink: &mut S);
        pub fn finish<S: TokenSink>(&mut self, sink: &mut S);        // ส่ง token ที่ค้าง + Eof
    }
}
pub enum ParseError { UnexpectedNullCharacter, EofInTag, /* … ครบทุกรหัสของ spec */ }
impl ParseError { pub fn code(self) -> &'static str; }               // เช่น "eof-in-tag"
```

- Token ยืม buffer ของ tokenizer หรือของ `chunk` → sink ต้อง copy สิ่งที่อยากเก็บ · ไม่มี allocation ต่อ token ในเส้นทางปกติ (buffer ชื่อ tag/attribute/comment ถูกใช้ซ้ำ)
- Tokenizer **ไม่ intern**: ชื่อส่งเป็น `&str` → tree builder เป็นผู้ intern กับ `AtomTable` ของเอกสาร · เหตุผล: tokenizer ไม่มี dependency และทดสอบได้เดี่ยว
- Attribute ซ้ำ: ตัดตัวหลัง + parse error `duplicate-attribute` · การตรวจซ้ำต้องไม่เป็น O(n²) (เกิน 16 attribute ใช้ set ชั่วคราว) — ไม่ตั้งเพดานจำนวน attribute เพื่อไม่เบี่ยงจาก spec
- เพดาน: ความยาวชื่อ tag/attribute, ค่า attribute, comment ถูกจำกัดด้วยขนาด input รวม (§8.5) เท่านั้น
- `chunk` เป็น `&str` (ขอบ chunk อยู่บนขอบ code point เสมอ — การแบ่งกลาง sequence เป็นหน้าที่ของ `Decoder`)
- **Processing instruction (เพิ่มตอน implement WP-C):** Living Standard ปัจจุบันและ html5lib-tests `tokenizer/` ที่ vendor (c5495c5) มี 5 state ของ processing instruction (`<?target data?>` → token `ProcessingInstruction`, รหัส error ใหม่ 4 ตัว) แต่ `tree-construction/` ที่ตรึงไว้ (9329e64) และ DOM เฟส 1 (ไม่มี node ชนิด PI) ยังเป็นพฤติกรรมเดิม (`<?` → `unexpected-question-mark-instead-of-tag-name` + bogus comment) → tokenizer มีทั้งสองโหมด: ค่าเริ่มต้น **ปิด** (พฤติกรรมเดิม ซึ่ง tree builder ใช้), runner ของ tokenizer tests เปิด · `State` จึงมี 85 ค่า · `SourcePos.column` นับเป็น UTF-16 code unit (ตรงกับ html5lib และ DOM)

### 6.3 ความเร็ว (เป้า ≥ 100 MB/s บน R1)

- Data/RCDATA/RAWTEXT/PLAINTEXT/script data: หาตำแหน่ง `<`, `&`, `\r`, `\0` ด้วย loop บน byte แล้วส่ง `Characters` เป็น slice ของ `chunk` ตรง ๆ (ไม่ copy)
- State machine เป็น `match` บน byte (ASCII เป็นตัวตัดสินทุก transition; byte ≥ 0x80 ไม่เคยเป็นตัวคั่น) ไม่ decode เป็น `char` ในเส้นทางหลัก
- Named reference: ตาราง static เรียงตามชื่อ + ดัชนีตามอักขระแรก; จับคู่โดยบีบช่วง `[lo, hi)` ทีละอักขระ → รู้ได้ว่า "ยังอาจยาวกว่านี้" เมื่อ input หมดกลางชื่อ (จำเป็นสำหรับ streaming) · ขนาดเป้า ≤ 48 KiB
- ไม่มี `unsafe`, ไม่มี SIMD ในเฟสนี้ — ถ้าไม่ถึงเป้าให้รายงานผล profile ก่อนเสนอทางอื่น

### 6.4 ทดสอบ

- `tests/data/html5lib-tests/tokenizer/*.test` (JSON) — runner `crates/resincore-html/tests/tokenizer.rs` (การ map กรณี: §11.2) · เป้า M1.2: **100% ของ token output, รายการยกเว้นว่าง**
- Property: ทุกกรณีของ html5lib ถูกป้อนซ้ำโดยแบ่ง chunk ที่ทุกขอบ code point (input ≤ 64 code point) และแบ่งสุ่ม 16 แบบด้วย seed คงที่ (input ยาวกว่า) → ลำดับ token หลังรวม `Characters` ที่ติดกันต้องเท่ากัน
- ชุด static-10 และ corpus 1 MiB: tokenizer จบ, จำนวน token ตรงกับ baseline (ค่าใน `benches/baselines/phase-1.json`)

## 7. `resincore-dom`

### 7.1 โครงข้อมูล

```rust
pub type NodeId = resincore_common::arena::Id<Node>;        // { index: u32, generation: NonZeroU32 }

#[repr(u8)] pub enum NodeKind { Document, DocumentType, DocumentFragment, Element, Text, Comment }
#[repr(u8)] pub enum Namespace { Html, Svg, MathMl, XLink, Xml, XmlNs, None }
#[repr(u8)] pub enum QuirksMode { NoQuirks, LimitedQuirks, Quirks }

pub struct Node {                 // private fields; 36 byte
    parent: u32, first_child: u32, last_child: u32, prev_sibling: u32, next_sibling: u32,   // u32::MAX = ไม่มี
    kind: NodeKind, ns: Namespace, flags: u16,
    name: Atom,                   // local name ของ element; Atom::EMPTY สำหรับชนิดอื่น
    data: u32,                    // index ไป side table ตาม kind
    generation: NonZeroU32,
}
const _: () = assert!(core::mem::size_of::<Node>() <= 48);     // เกณฑ์ของ M1.3
```

- Test เพิ่ม: `size_of::<Node>() == 36` (ตรึงค่าปัจจุบัน — ใครทำให้โตต้องแก้ test และให้เหตุผลใน PR) · 12 byte ที่เหลือสงวนให้เฟส 2–4 (style/layout handle, wrapper)
- Slot ว่างใช้ `kind` ค่าภายใน `Free` และ `parent` เป็นลิงก์ของ free list (implement `Slot`)

Side table (เป็นของ `Document`, ทั้งหมดเป็น `Vec` ธรรมดา):

| ตาราง | รายการ | ขนาด | หมายเหตุ |
|---|---|---|---|
| `elements: Vec<ElementData>` | `attrs_start: u32, attrs_len: u16, attrs_cap: u16, rare: u32` | 12 byte | `rare = u32::MAX` สำหรับ element ทั่วไป |
| `attrs: Vec<Attr>` | `name: Atom, ns: Namespace, value: StrRange` | 16 byte | pool ร่วมทั้งเอกสาร; element ถือช่วงต่อเนื่อง · เพิ่ม attribute เกิน `attrs_cap` → ย้ายช่วงไปท้าย pool (ช่วงเก่านับเป็น waste) |
| `attr_values: StrBuf` | ค่า attribute | — | ค่าว่างไม่ใช้พื้นที่ |
| `texts: Vec<StrRange>` + `text: StrBuf` | เนื้อหา Text/Comment | 8 byte + เนื้อหา | parser ต่อข้อความเข้า node ล่าสุดในที่ (`extend_last`) |
| `doctypes: Vec<DoctypeData>` | name, public id, system id (`StrRange` ×3) | 24 byte | |
| `rare: Vec<RareData>` | `template_contents: Option<NodeId>`, (เฟส 4: listener, wrapper) | — | จ่ายเฉพาะ node ที่ใช้ |
| `atoms: AtomTable` | dynamic atom ของเอกสาร | — | |

ARCHITECTURE §6.1 ร่างไว้ว่า attribute เป็น `SmallVec` แบบ inline — `SmallVec` เป็น crate ภายนอก (ห้ามใน engine) และ inline ทำให้ `ElementData` โตสำหรับ element ที่ไม่มี attribute จึงใช้ pool + ช่วงแทน · ค่า attribute เป็น `Atom` (class/id) เลื่อนไปเฟส 2 พร้อม selector matching

### 7.2 API อ่าน

```rust
impl Document {
    pub fn new() -> Self;
    pub fn with_limits(limits: DomLimits) -> Self;
    pub fn root(&self) -> NodeId;                                // node ชนิด Document
    pub fn get(&self, id: NodeId) -> Option<NodeRef<'_>>;        // None = id ตายแล้ว/ไม่ใช่ของเอกสารนี้
    pub fn is_alive(&self, id: NodeId) -> bool;
    pub fn quirks_mode(&self) -> QuirksMode;
    pub fn atoms(&self) -> &AtomTable;
    pub fn node_count(&self) -> u32;                             // node ที่ยังมีชีวิต
    pub fn version(&self) -> u64;                                // +1 ทุก mutation
    pub fn memory_usage(&self) -> MemoryUsage;
    pub fn document_element(&self) -> Option<NodeRef<'_>>;
}

#[derive(Clone, Copy)]
pub struct NodeRef<'a> { /* doc: &'a Document, index: u32 */ }  // ตรวจ generation แล้วตอนสร้าง → accessor ไม่ล้ม
impl<'a> NodeRef<'a> {
    pub fn id(self) -> NodeId;
    pub fn kind(self) -> NodeKind;
    pub fn parent(self) -> Option<NodeRef<'a>>;
    pub fn first_child(self) -> Option<NodeRef<'a>>;   pub fn last_child(self) -> Option<NodeRef<'a>>;
    pub fn prev_sibling(self) -> Option<NodeRef<'a>>;  pub fn next_sibling(self) -> Option<NodeRef<'a>>;
    pub fn children(self) -> Children<'a>;             // iterator
    pub fn descendants(self) -> Descendants<'a>;       // preorder, ใช้ loop ไม่ recursion
    pub fn name(self) -> Atom;                         pub fn namespace(self) -> Namespace;
    pub fn local_name(self) -> &'a str;                // resolve ผ่าน AtomTable ของเอกสาร
    pub fn is_html(self, name: Atom) -> bool;          // element ใน HTML namespace ที่ชื่อ name
    pub fn attrs(self) -> Attrs<'a>;                   // Item = AttrRef { ns, name: Atom, name_str: &str, value: &str }
    pub fn attr(self, name: Atom) -> Option<&'a str>;  // namespace None
    pub fn text(self) -> Option<&'a str>;              // Text/Comment
    pub fn doctype(self) -> Option<DoctypeRef<'a>>;
    pub fn template_contents(self) -> Option<NodeRef<'a>>;
}

pub struct MemoryUsage {
    pub nodes: usize, pub element_data: usize, pub attrs: usize, pub attr_values: usize,
    pub text_records: usize, pub text_bytes: usize, pub doctypes: usize, pub rare: usize, pub atoms: usize,
}
impl MemoryUsage {
    pub fn structural(&self) -> usize;   // ทุกช่องยกเว้น text_bytes — ตัวตั้งของ "byte/node" (§12.2)
    pub fn total(&self) -> usize;
}
```

### 7.3 Mutation — ทางเดียว

```rust
#[derive(Debug, PartialEq, Eq)]
pub enum DomError { StaleNode, WrongKind, HierarchyRequest, LimitExceeded }

impl Document {
    // สร้าง (node ใหม่ยังไม่มีแม่)
    pub fn create_element(&mut self, ns: Namespace, name: Atom) -> Result<NodeId, DomError>;
    pub fn create_text(&mut self, data: &str) -> Result<NodeId, DomError>;
    pub fn create_comment(&mut self, data: &str) -> Result<NodeId, DomError>;
    pub fn create_doctype(&mut self, name: &str, public_id: &str, system_id: &str) -> Result<NodeId, DomError>;
    pub fn create_fragment(&mut self) -> Result<NodeId, DomError>;
    pub fn intern(&mut self, s: &str) -> Result<Atom, DomError>;
    // โครง tree
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), DomError>;
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) -> Result<(), DomError>;
    pub fn detach(&mut self, node: NodeId) -> Result<(), DomError>;                 // ถอดจากแม่ ยังมีชีวิต
    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) -> Result<(), DomError>;
    pub fn destroy(&mut self, node: NodeId) -> Result<(), DomError>;                // ทั้ง subtree; id ทั้งหมดตาย
    // ข้อมูล
    pub fn set_attribute(&mut self, el: NodeId, ns: Namespace, name: Atom, value: &str) -> Result<(), DomError>;
    pub fn remove_attribute(&mut self, el: NodeId, ns: Namespace, name: Atom) -> Result<bool, DomError>;
    pub fn append_text(&mut self, text_node: NodeId, data: &str) -> Result<(), DomError>;
    pub fn set_text(&mut self, node: NodeId, data: &str) -> Result<(), DomError>;
    pub fn set_template_contents(&mut self, template: NodeId, fragment: NodeId) -> Result<(), DomError>;
    pub fn set_quirks_mode(&mut self, mode: QuirksMode);
    // hook
    pub fn set_observer(&mut self, observer: Option<Box<dyn MutationObserver>>);
    pub fn compact(&mut self);            // shrink + เก็บกวาด waste ของ pool; id ไม่เปลี่ยน
}

pub enum MutationRecord<'a> {
    Inserted { parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId> },
    Detached { parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId> },
    Destroyed { node: NodeId },
    AttributeChanged { element: NodeId, ns: Namespace, name: Atom, old: Option<&'a str>, new: Option<&'a str> },
    CharacterData { node: NodeId, appended_from: Option<u32> },
}
pub trait MutationObserver { fn on_mutation(&mut self, version: u64, record: &MutationRecord<'_>); }
```

**กฎ "จุดเดียว":** ฟิลด์ลิงก์ของ `Node` และ side table เขียนได้จาก module private `store` เท่านั้น และ `store` เปิดฟังก์ชันเขียนตัวเดียวคือ `store::commit(&mut self, op: Op) -> Result<…>` · method สาธารณะทุกตัวข้างบน = ตรวจ argument → `commit` · `commit` คือที่เดียวที่: เพิ่ม `version`, ตั้ง dirty flag (เฟส 2), เรียก observer, ตรวจเพดาน · tree builder ใช้ method สาธารณะชุดเดียวกัน ไม่มีทางลัด

การตรวจที่ `commit` ทำ: id ทุกตัวยังมีชีวิต (`StaleNode`), ชนิดถูก (`WrongKind` — เช่น `append_child` ใต้ Text), ไม่สร้าง cycle และ child ไม่มีแม่อยู่แล้ว (`HierarchyRequest` — ผู้เรียกต้อง `detach` ก่อน; การตรวจ cycle เดินขึ้นจาก parent โดยมีเพดานความลึก), เพดาน (`LimitExceeded`)

**อายุของ node:** เฟส 1 ไม่มี GC — node ตายเมื่อ `destroy` หรือเมื่อ `Document` ถูก drop · node ที่ `detach` แล้วไม่มีใครอ้างถึงจะค้างใน arena จนเอกสารถูกทิ้ง (parser เรียก `destroy` กับ node ที่ตัวเองทิ้ง) · การเก็บ node ที่ detach ผูกกับ wrapper ของ JS ในเฟส 4

Test บังคับ: `NodeId` หลัง `destroy` ถูกปฏิเสธทุก method (อ่านและเขียน) แม้ slot ถูกใช้ซ้ำ; id จากเอกสารอื่นถูกปฏิเสธหรือชี้ node ที่ถูกต้องตามชนิดเท่านั้น (ไม่มี panic); ทุก method ที่ mutate เพิ่ม `version` และส่ง record (test ไล่จากรายการ method — เพิ่ม method ใหม่แล้วลืมเพิ่มใน test ต้องไม่ compile ผ่าน: ใช้ enum `Op` ที่ `match` แบบ exhaustive); `check_invariants()` (feature `invariants`: ลิงก์สองทางตรงกัน, ไม่มี cycle, side table ไม่ชี้ซ้อน) ผ่านหลังลำดับ mutation สุ่ม 10,000 ขั้นด้วย seed คงที่

### 7.4 Serializer รูปแบบทดสอบ

```rust
pub mod debug {
    /// รูปแบบ `#document` ของ html5lib-tests: "| " + ย่อหน้า 2 ช่อง/ระดับ, attribute เรียงตามชื่อ,
    /// element นอก HTML เป็น `<svg name>`/`<math name>`, template มีบรรทัด `content`
    pub fn write_html5lib_tree(doc: &Document, root: NodeId, out: &mut dyn core::fmt::Write) -> core::fmt::Result;
}
```

ใช้โดย test ของ tree builder, golden ของ static-10, และ `resincore dump --tree`

## 8. `resincore-html`: tree builder

### 8.1 ขอบเขต

HTML Standard §13.2.6 ครบ: insertion mode ทุกตัว (23 ตัวตาม spec ฉบับอ้างอิง), stack of open elements + ทุก scope (`in scope`, `list item`, `button`, `table`, `select`), **list of active formatting elements** (marker, Noah's Ark clause, reconstruct), **adoption agency algorithm** (วงนอก 8 / วงใน 3), **foster parenting**, pending table character tokens, template insertion mode stack, form element pointer, frameset-ok, quirks mode จาก DOCTYPE, foreign content (SVG/MathML: ปรับชื่อ tag/attribute, integration point, breakout), **fragment parsing algorithm**, และ scripting flag เป็น option

ไม่ทำ: การรัน script (ไม่มี "pending parsing-blocking script", `<script>` ถูกแทรกเป็น element ธรรมดาและเนื้อหาเป็น text), `document.write`, speculative parsing

### 8.2 API

```rust
pub struct ParseOptions {
    pub scripting: bool,              // false ใน resincore dump (เนื้อหา <noscript> ถูก parse เป็น element)
    pub limits: ParseLimits,
    pub collect_errors: bool,         // false = นับอย่างเดียว
}
pub struct ByteInput<'a> {
    pub bytes: &'a [u8],
    pub override_label: Option<&'a [u8]>, pub transport_label: Option<&'a [u8]>,
    pub host: Option<&'a str>, pub locale: Option<&'a str>,
}
pub struct ParseOutput {
    pub document: Document,
    pub encoding: &'static Encoding, pub encoding_source: Source,
    pub encoding_unsupported: Option<&'static Encoding>,
    pub restarted: bool,              // parse ใหม่เพราะ <meta> มาช้า
    pub truncated: bool,              // ชนเพดาน
    pub error_count: u32, pub errors: Vec<(ParseError, SourcePos)>,     // เก็บไม่เกิน limits.max_errors
}

pub fn parse_bytes(input: &ByteInput<'_>, options: &ParseOptions) -> ParseOutput;   // sniff → decode ทีละ 64 KiB → feed
pub fn parse_str(html: &str, options: &ParseOptions) -> ParseOutput;
pub struct FragmentContext<'a> { pub namespace: Namespace, pub local_name: &'a str, pub quirks_mode: QuirksMode }
pub fn parse_fragment(html: &str, context: &FragmentContext<'_>, options: &ParseOptions) -> ParseOutput;
        // ผล: document ที่มี element <html> เป็นราก; ลูกของมันคือผลของ fragment

pub struct Parser { /* Tokenizer + TreeBuilder + Document */ }                      // แบบ streaming
impl Parser {
    pub fn new(options: &ParseOptions) -> Self;
    pub fn feed(&mut self, chunk: &str);
    pub fn finish(self) -> ParseOutput;
}
```

`parse_bytes` decode เป็น chunk แล้ว feed ทันที (ไม่สร้าง `String` ของทั้งเอกสาร) — สำคัญต่อ budget หน่วยความจำของ M1.5

### 8.3 โครงภายใน (แนวทาง)

- `TreeBuilder` implement `tokenizer::TokenSink`; คืน `SinkResult::SwitchTo` หลัง start tag ที่เปลี่ยน state ของ tokenizer (`title`/`textarea` → RCDATA, `style`/`xmp`/`iframe`/`noembed`/`noframes` → RAWTEXT, `script` → script data, `plaintext` → PLAINTEXT, `noscript` → RAWTEXT เมื่อ scripting เปิด)
- Stack of open elements: `Vec<OpenElement { node: NodeId, name: Atom, ns: Namespace, flags }>` — เก็บชื่อไว้ใน stack เพื่อไม่ต้องอ่าน DOM ในการตรวจ scope
- Active formatting list: `Vec<FormatEntry>` โดย `Element` เก็บ `node`, `name`, และสำเนา attribute (ต้องใช้สร้าง element ใหม่ใน reconstruct/adoption agency และเทียบใน Noah's Ark)
- "Appropriate place for inserting a node" เป็นฟังก์ชันเดียวที่ทุกการแทรกเรียก (รวม foster parenting และ template contents)
- การแทรกอักขระ: ถ้า node ก่อนหน้าตำแหน่งแทรกเป็น Text → `append_text` (ซึ่งต่อใน `StrBuf` ในที่)
- ชื่อ: static atom เทียบด้วย `match` บน `atoms::…`; ชื่อที่ไม่รู้จัก intern แบบ dynamic
- ทุก algorithm ที่ spec เขียนเป็น "วนจนกว่า…" ต้องมีขอบบนที่พิสูจน์ได้ (ความยาว stack/list) — ไม่มี loop ที่ขึ้นกับ input โดยไม่มีเพดาน

### 8.4 ทดสอบ

- `tests/data/html5lib-tests/tree-construction/*.dat` — runner `crates/resincore-html/tests/tree_construction.rs` (§11.2) · เป้า M1.3: ≥ 99% ของกรณีที่ไม่อยู่ใน `scripted/` โดยนับทั้ง `#script-on` และ `#script-off` (scripting flag เป็นโหมด parse ไม่ใช่การรัน script) · เป้าจริงของทีมคือ 100% — รายการยกเว้นมีไว้สำหรับกรณีที่ชุดทดสอบกับ spec ฉบับอ้างอิงขัดกัน
- กรณี `#document-fragment` รันผ่าน `parse_fragment`
- Streaming: ทุกกรณีถูกป้อนผ่าน `Parser::feed` ทีละ code point → tree เท่ากับป้อนทั้งก้อน
- Golden ของ static-10: `tests/data/static-10/expected/<name>.tree` (§11.5)
- `Document::check_invariants()` หลังทุกกรณี

### 8.5 เพดาน (ค่าเริ่มต้น)

| เพดาน | ค่า | เมื่อเกิน |
|---|---|---|
| `ParseLimits::max_input_bytes` | 64 MiB (เท่ากับ `Limits::max_body_bytes` ของ `resincore-net`) | หยุดอ่าน, `truncated` |
| `ParseLimits::max_depth` (ความลึก stack of open elements) | 512 | element ที่ลึกกว่านี้ถูกแทรกเป็นพี่น้องที่ระดับเพดาน (แนวเดียวกับ browser หลัก); test ของ html5lib ที่ลึกกว่านี้ (ถ้ามี) รันด้วยเพดานที่ยกขึ้น |
| `DomLimits::max_nodes` | 4,000,000 | `LimitExceeded` → parser หยุด, `truncated` |
| `DomLimits::max_attrs_per_element` | 65,535 (ขนาด `u16`) | attribute ที่เกินถูกทิ้ง |
| `DomLimits::max_text_bytes` / `max_attr_value_bytes` รวมทั้งเอกสาร | 256 MiB (ต่ำกว่า `u32::MAX` ของ `StrRange`) | `LimitExceeded` |
| `AtomTable` | 1,000,000 atom, 64 KiB/atom | `LimitExceeded` |
| `ParseLimits::max_errors` (ที่เก็บ ไม่ใช่ที่นับ) | 1,000 | นับต่อ ไม่เก็บ |

## 9. `resincore-dump` และ CLI `resincore dump`

### 9.1 เจ้าของและ API

Text renderer อยู่ใน crate **`resincore-dump`** (ไม่ใช่ใน shell): ทดสอบและ fuzz ได้เป็น library, shell บางเหมือนเดิม, และเฟสถัดไปใช้ต่อได้ (ข้อความสำหรับ find-in-page, reader mode, accessibility dump)

```rust
pub struct TextOptions {
    pub width: u16,                       // 80; 0 = ไม่ตัดบรรทัด
    pub links: LinkMode,                  // Numbered (ค่าเริ่มต้น) | None
    pub base_url: Option<resincore_url::Url>,// URL ของเอกสาร; <base href> ถูกนำมาใช้ถ้ามี
    pub max_output_bytes: u64,            // 256 MiB
}
pub struct RenderStats { pub lines: u64, pub bytes: u64, pub links: u32, pub truncated: bool }

pub fn render_text(doc: &Document, options: &TextOptions, out: &mut dyn std::io::Write) -> std::io::Result<RenderStats>;
pub fn write_tree(doc: &Document, out: &mut dyn std::io::Write) -> std::io::Result<()>;   // ห่อ resincore_dom::debug
pub fn display_width(s: &str) -> usize;   // จำนวนคอลัมน์ของ terminal
```

### 9.2 กฎการแสดงผล (ไม่มี CSS — ตาราง tag → บทบาทตายตัวใน `resincore-dump/src/roles.rs`)

| บทบาท | Element | ผลลัพธ์ |
|---|---|---|
| ซ่อน | `head` ทั้งก้อน (ยกเว้น `title`), `script`, `style`, `template`, `noscript` เมื่อ scripting เปิด, element ที่มี attribute `hidden`, `input type=hidden`, `datalist`, `dialog` ที่ไม่มี `open` | ไม่พิมพ์ |
| ชื่อหน้า | `title` | บรรทัดแรก + ขีดเส้น `=` ยาวเท่าความกว้างข้อความ |
| Block | `p`, `div`, `section`, `article`, `main`, `header`, `footer`, `nav`, `aside`, `address`, `figure`, `figcaption`, `form`, `fieldset`, `details`, `summary`, `center`, element ที่ไม่รู้จักซึ่งมีลูกเป็น block | ขึ้นบรรทัดใหม่ก่อน/หลัง; block ที่ติดกันคั่นด้วยบรรทัดว่าง **ไม่เกิน 1 บรรทัด** |
| Heading | `h1`–`h6` | นำหน้าด้วย `#` 1–6 ตัว + ช่องว่าง, บรรทัดว่างก่อนและหลัง |
| List | `ul`/`menu` → `* `, `ol` → `1. ` (เคารพ `start`, `reversed`, `li value`), ซ้อนกันย่อหน้าเพิ่ม 2 ช่อง/ระดับ · `dl`: `dt` ชิดซ้าย, `dd` ย่อหน้า 4 | |
| Quote / pre | `blockquote` → นำหน้าทุกบรรทัดด้วย `> ` · `pre`, `listing`, `xmp`, `plaintext`, `textarea` → คง whitespace และไม่ตัดบรรทัด | |
| เส้น / ขึ้นบรรทัด | `hr` → `-` ยาวเท่า `width` (หรือ 40 ถ้า `width = 0`) · `br` → ขึ้นบรรทัด · `wbr` → โอกาสตัดบรรทัด | |
| Link | `a[href]` | `ข้อความ[n]` และท้ายเอกสารมีหัวข้อ `Links:` ตามด้วย `[n] URL-แบบ-absolute` · URL ซ้ำใช้หมายเลขเดิม · `href` ที่ resolve ไม่ได้พิมพ์ตามที่เขียน · scheme `javascript:` ไม่ได้หมายเลข |
| รูป / สื่อ | `img` → `[alt]` หรือ `[image]` ถ้าไม่มี `alt`; `alt=""` → ไม่พิมพ์ · `svg`, `canvas`, `video`, `audio`, `iframe`, `object` → `[svg]`, `[video]` … (เนื้อหา fallback ภายในไม่พิมพ์ ยกเว้น `object`/`canvas`/`video` ที่พิมพ์ fallback แทน placeholder) | |
| Form control | `input` → `[_____]`/`[ค่า]`, checkbox/radio → `[ ]`/`[x]`/`( )`/`(*)`, `button`/`input type=submit` → `[ ป้าย ]`, `select` → `[ตัวเลือกที่เลือก ▾]` | |
| ตารางแบบง่าย | `table` | `caption` เป็นบรรทัดเหนือตาราง · ถ้าทุกแถวพอดี `width`: คอลัมน์จัดกว้างตามเนื้อหาที่ยาวสุด คั่นด้วย ` \| `, แถวใน `thead` ตามด้วยเส้น `-` · ถ้าไม่พอดีหรือมีตารางซ้อน/cell ที่มี block: ถอยเป็นหนึ่ง cell ต่อบรรทัด คั่นแถวด้วยบรรทัดว่าง · `colspan`/`rowspan` ถูกมองเป็น cell เดียว |
| Inline | ที่เหลือทั้งหมด (`span`, `b`, `i`, `em`, `strong`, `code`, `font`, …) | ข้อความต่อเนื่อง ไม่มีเครื่องหมายเพิ่ม · `q` → เครื่องหมายคำพูด · `sup`/`sub` → `^`/`_` นำหน้า |

Whitespace: นอก `pre` ยุบลำดับ ASCII whitespace เป็นช่องว่างเดียวและตัดที่ต้น/ท้าย block (ตามแนว `white-space: normal`) · U+00A0 ไม่ถูกยุบและไม่เป็นจุดตัดบรรทัด

### 9.3 การตัดบรรทัดและความกว้าง

- ตัดบรรทัดที่ ASCII space, หลัง U+200B (zero width space), และที่ `wbr` เท่านั้น · **ไม่เดาขอบคำไทย:** ช่วงที่ไม่มีจุดตัดและยาวกว่า `width` ถูกพิมพ์ทั้งช่วงบนบรรทัดของมันเอง (ล้นความกว้าง) — การตัดคำไทยที่ถูกต้องมากับ segmenter ใน M2.3 แล้ว `resincore-dump` จะเรียกใช้ตัวเดียวกัน · เหตุผล: การตัดแบบเดาสร้างผลที่ผิดทางภาษาและทำให้ golden ต้องเปลี่ยนสองรอบ
- `display_width`: นับคอลัมน์ต่อ code point = 0 สำหรับ General_Category `Mn`/`Me`/`Cf` (รวมสระบน/ล่างและวรรณยุกต์ไทย U+0E31, U+0E34–U+0E3A, U+0E47–U+0E4E), 2 สำหรับ East_Asian_Width `W`/`F`, 1 ที่เหลือ · ตารางช่วงสร้างด้วย `cargo xtask gen width` จาก `UnicodeData.txt` + `EastAsianWidth.txt` (เวอร์ชันเดียวกับ §10.4) เป็น `resincore-dump/src/width_table.rs`
- ผลลัพธ์เป็น UTF-8 เสมอ ตัวจบบรรทัด `\n`

### 9.4 CLI

```
resincore dump <url|path> [--tree] [--width <n>] [--no-links] [--charset <label>] [--locale <tag>]
                       [-o <file>] [--stats] [--force-html]
```

- `<url|path>`: มี scheme `http`/`https` → ดึงผ่าน `resincore-net` · อย่างอื่นถือเป็น path ของไฟล์ในเครื่อง (อ่านโดย shell, เพดาน 64 MiB) — ใช้ทดสอบ offline และ benchmark · `file:` URL ยังไม่รองรับ (ข้อความ error แนะนำให้ใช้ path)
- `Content-Type`: `text/html`, `application/xhtml+xml` (parse ด้วย HTML parser — ไม่มี XML parser ในเฟสนี้), ไม่มี header → HTML · `text/plain` → decode แล้วพิมพ์ตรง ๆ · ชนิดอื่น → exit code 8 เว้นแต่ `--force-html`
- HTTP status ≥ 400: render body ตามปกติ + คำเตือนใน stderr, exit code 0 (แนวเดียวกับ `fetch`)
- `--tree`: รูปแบบ `#document` ของ html5lib (§7.4)
- `--stats`: JSON หนึ่งบรรทัดใน stderr: `bytes_in`, `encoding`, `encoding_source`, `restarted`, `nodes`, `dom_structural_bytes`, `text_bytes`, `parse_errors`, `truncated`, เวลาแต่ละขั้น (`fetch_us`, `parse_us`, `render_us`) — เขียนด้วยโค้ดจัดรูปแบบเอง ไม่ดึง `serde_json` เข้าเส้นทางนี้
- Exit code เพิ่มจากตารางของเฟส 0: **8** = ชนิดเนื้อหาไม่รองรับ
- คำเตือน (stderr, หนึ่งบรรทัด ขึ้นต้น `resincore: warning:`): encoding ไม่มี decoder, `truncated`, redirect `https → http`
- **Startup ไม่ถดถอย:** เส้นทาง `--version` ต้องไม่แตะ crate ใหม่ — ตารางทั้งหมดเป็น `static` ใน `.rodata` (ไม่มี lazy init, ไม่มี constructor) · gate ขนาด binary คงที่ 4 MiB (ประมาณการเฟส 1: +0.7–1.0 MiB จาก 2.6 MB) · **แก้ภายหลัง:** ยก gate เป็น 5 MiB เพราะ binary บน Linux โตเป็น 4,584,456 B หลังเพิ่ม `resincore dump` (Windows 3,002,880 B, macOS 3,370,448 B) ประมาณการเดิมวัดจาก Windows อย่างเดียว · **แก้ภายหลัง:** ยก gate เป็น 5 MiB เพราะ binary บน Linux โตเป็น 4,584,456 B หลังเพิ่ม `resincore dump` (Windows 3,002,880 B, macOS 3,370,448 B) ประมาณการเดิมวัดจาก Windows อย่างเดียว

### 9.5 ทดสอบ

- Unit ต่อบทบาทในตาราง §9.2 (สร้าง `Document` ด้วย API ของ `resincore-dom` ตรง ๆ — ไม่ต้องรอ parser)
- Golden: `tests/data/static-10/expected/<name>.txt` ที่ `width = 80` (§11.5) · test ระดับ shell: `resincore dump tests/data/static-10/<name>.html` เทียบ golden ทั้ง 10 หน้า รวมหน้า windows-874 สองหน้า
- Property: ผลของ `width = 0` เมื่อยุบ whitespace แล้วเท่ากับผลของ `width = 80` ที่ยุบ whitespace (การตัดบรรทัดไม่ทำข้อความหาย/ซ้ำ)

## 10. เครือข่ายรอบสอง (M1.4)

### 10.1 gzip/deflate: `resincore-inflate`

[ADR 0009](../decisions/0009-compression-codecs.md) ยัง Proposed (รอคำตัดสินว่า decompression เป็น "codec ที่ใช้ crate ได้" หรือไม่) เฟส 1 **ไม่รอ**: เขียน inflate เอง — ทางนี้ถูกต้องภายใต้การตีความ non-negotiable ข้อ 1 ทุกแบบ, ไม่เพิ่ม dependency, และงานมีขนาดเล็ก (RFC 1951 นิ่งมา 30 ปี) · ถ้าเจ้าของโปรเจกต์ตัดสินภายหลังว่าใช้ crate ได้ การสลับทำหลัง interface ของ `resincore-net::content` โดยไม่กระทบผู้เรียก · brotli/zstd ยังอยู่ใต้ ADR 0009 (เฟส 5)

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format { Gzip, Zlib, RawDeflate }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status { NeedsInput, OutputFull, Done }
pub struct Progress { pub consumed: usize, pub produced: usize, pub status: Status }
#[derive(Debug, PartialEq, Eq)]
pub enum InflateError { BadHeader, BadBlockType, BadStoredLength, BadCodeLengths, BadSymbol, BadDistance,
                        ChecksumMismatch, LengthMismatch, UnexpectedEof }

pub struct Inflater { /* window 32 KiB, ตาราง Huffman, bit buffer, state */ }
impl Inflater {
    pub fn new(format: Format) -> Self;                      // ~40 KiB, allocate ครั้งเดียว
    /// sans-IO: ใช้ `input` เท่าที่ได้ เขียนลง `output` เท่าที่มีที่
    pub fn inflate(&mut self, input: &[u8], output: &mut [u8], end_of_input: bool) -> Result<Progress, InflateError>;
    pub fn total_in(&self) -> u64;  pub fn total_out(&self) -> u64;
}
pub fn crc32(seed: u32, bytes: &[u8]) -> u32;
pub fn adler32(seed: u32, bytes: &[u8]) -> u32;
```

- RFC 1951 ครบ (stored, fixed, dynamic Huffman), RFC 1950 (ปฏิเสธ preset dictionary), RFC 1952 (ข้าม FEXTRA/FNAME/FCOMMENT/FHCRC โดยมีเพดาน 64 KiB; ตรวจ CRC-32 และ ISIZE)
- เข้มงวด: Huffman tree ที่ over-subscribed หรือ incomplete (ยกเว้นกรณีรหัสระยะตัวเดียวที่ RFC อนุญาต), distance ที่ชี้ก่อนต้น stream, block type 3 = error · stream ขาด = `UnexpectedEof` (ไม่คืน body ที่ขาดเป็นความสำเร็จ — หลักเดียวกับเฟส 0)
- gzip: decode **member แรก** เท่านั้น; byte ที่ตามหลัง member ถูกทิ้ง (พฤติกรรมเดียวกับ browser หลัก)
- ตัว decoder เองไม่มีเพดานขนาด (เป็นหน้าที่ของชั้นบน) และไม่ allocate ตามค่าที่ input บอก
- ทดสอบ: fixture ใน `crates/resincore-inflate/tests/data/` (สร้างด้วยเครื่องมืออ้างอิงตามสคริปต์ที่บันทึกใน `README.md` ข้างไฟล์: ระดับการบีบ 0/1/6/9, ไฟล์ว่าง, 1 byte, ข้อมูลสุ่ม, ข้อมูลซ้ำยาว, distance 32768, static-10 ทุกหน้า) เทียบ byte ต่อ byte + ตารางกรณีผิดรูปที่เขียนมือทีละ error · split-point ทุกตำแหน่งของ input และ output buffer ขนาด 1 byte · fuzz แบบ differential (§13)

### 10.2 Content decoding ใน `resincore-net`

Module ใหม่ `resincore_net::content` (private) ห่อ `Inflater`:

- Request: `Accept-Encoding: gzip, deflate` (แทน `identity`) เมื่อ `Client::accept_compressed(true)` (ค่าเริ่มต้น) · `resincore-update` ตั้งเป็น `false` (ลด attack surface ของเส้นทางอัปเดต; asset ถูกตรวจ hash อยู่แล้ว)
- Response: `Content-Encoding` ที่รองรับ = `gzip`, `x-gzip`, `deflate`, `identity`, หรือไม่มี · หลาย coding ซ้อนกัน หรือ coding อื่น (`br`, `zstd` — ซึ่งเราไม่ได้ขอ) → `Error::Protocol("unsupported content coding")` · response ของ `HEAD`, 204, 304 ไม่ decode
- `deflate`: ดู 2 byte แรก — เป็น header ของ zlib ที่ถูกต้อง (`CM = 8`, `CINFO ≤ 7`, `(b0·256 + b1) mod 31 = 0`) → `Zlib` ไม่งั้น `RawDeflate` (server จำนวนหนึ่งส่ง raw)
- **เพดานกัน decompression bomb** (เพิ่มใน `Limits`):

| ฟิลด์ | ค่าเริ่มต้น | ความหมาย |
|---|---|---|
| `max_body_bytes` (เดิม) | 64 MiB | ใช้กับขนาด **หลัง** decode; ขนาดก่อน decode ถูกจำกัดด้วยค่าเดียวกัน |
| `max_decompression_ratio` | 200 | error ถ้า `produced > ratio × consumed` |
| `decompression_ratio_floor` | 1 MiB | ข้อข้างบนเริ่มบังคับเมื่อ `produced` เกินค่านี้ (body เล็กที่บีบได้ดีมากไม่ถูกปฏิเสธ) |

  เกิน → `Error::DecompressionLimit` (variant ใหม่) · ตรวจระหว่าง decode ทุกรอบ ไม่ใช่ตอนจบ · output buffer โตทีละขั้นตามที่ผลิตจริง ไม่จองตาม `ISIZE`
- `Response`: `body` คือ byte หลัง decode; `headers` คงเดิมตามที่ server ส่ง (รวม `Content-Encoding`/`Content-Length`) + ฟิลด์ใหม่ `pub content_decoded: bool` · `resincore fetch` ได้ flag `--raw` (ไม่ขอและไม่ decode)
- Helper ใหม่ `resincore_net::mime`: `pub fn parse_content_type(value: &str) -> Option<ContentType>` โดย `ContentType { pub essence: String /* lowercase "type/subtype" */, pub charset: Option<String> }` ตาม "parse a MIME type" ของ MIME Sniffing Standard (ส่วนที่จำเป็น: essence + parameter `charset`, ค่าแบบ quoted) — shell ใช้ส่ง `transport_label` ให้ parser

### 10.3 Keep-alive และ connection pool (บน blocking client เดิม)

คง [ADR 0003](../decisions/0003-blocking-networking-phase-0.md): blocking, ไม่มี thread เบื้องหลัง, ไม่มี async

```rust
#[derive(Clone, Copy, Debug)]
pub struct PoolConfig {
    pub max_idle_per_host: usize,     // 2
    pub max_idle_total: usize,        // 16
    pub idle_timeout: Duration,       // 60 s (และไม่เกิน `Keep-Alive: timeout=` ที่ server บอก)
    pub max_requests_per_connection: u32,  // 1000
}
impl Client {
    pub fn pool(self, config: PoolConfig) -> Self;
    pub fn no_pool(self) -> Self;                     // พฤติกรรมเฟส 0: `Connection: close`
    pub fn accept_compressed(self, yes: bool) -> Self;
}
```

- `Client` ถือ `Arc<Mutex<Pool>>` → clone ของ client เดียวกันแชร์ pool; client คนละตัวไม่แชร์ (pool ของ updater แยกจากของ `dump`) · `Client::new()` ยังไม่ allocate pool จนกว่าจะมี connection แรกถูกคืน
- **Key:** `(tls: bool, host: String /* ASCII lowercase หรือ IP */, port: u16)` · การตรวจ policy (`https_only`, `allowed_hosts`) ทำ **ก่อน** checkout ทุกครั้ง (redirect ไป host นอก allowlist ไม่มีทางได้ connection จาก pool)
- **Checkout:** หยิบ connection idle ล่าสุด (LIFO) ของ key → ทิ้งถ้าเกิน `idle_timeout` → ตรวจว่ายังเปิด: `set_nonblocking(true)` + `peek` 1 byte บน `TcpStream`: `WouldBlock` = ใช้ได้; `Ok(0)` หรือ error = ปิดแล้ว ทิ้ง; `Ok(n > 0)` = บน plain TCP คือข้อมูลที่ไม่ได้ขอ → ทิ้ง, บน TLS อาจเป็น session ticket/alert → ใช้ต่อและให้ `rustls` ตัดสิน · คืนเป็น blocking ก่อนใช้
- **Checkin** (หลังอ่าน response ครบ) ทำเมื่อครบทุกข้อ: HTTP/1.1 ที่ไม่มี `Connection: close` (หรือ HTTP/1.0 ที่มี `Connection: keep-alive`), body ถูกกำหนดขอบด้วย `Content-Length` หรือ chunked และอ่านครบ, ไม่มีทั้ง `Transfer-Encoding` และ `Content-Length` พร้อมกัน, status ไม่ใช่ 101, **ไม่มี byte เหลือใน `BufReader`** หลัง response, ไม่มี error ใด ๆ ระหว่างทาง, ยังไม่เกิน `max_requests_per_connection` · ไม่ครบ → ปิด
- **Retry:** ถ้า request บน connection ที่ **reuse** ล้มเหลวด้วย EOF/reset/broken pipe **ก่อนได้ byte แรกของ response** และ method เป็น idempotent (`GET`/`HEAD` — ทั้งหมดที่มีตอนนี้) → ลองใหม่ **หนึ่งครั้ง** บน connection ใหม่ (RFC 9110 §9.2.2) · หลังได้ byte แรกแล้วไม่ retry เด็ดขาด
- **Redirect:** body ของ response ที่เป็น redirect ถูกอ่านทิ้งไม่เกิน 64 KiB เพื่อคืน connection; เกินนั้นปิด
- Request ไม่ส่ง `Connection: close` อีก (ยกเว้น `no_pool`) · TLS session resumption ได้มาเองจาก session cache ใน `ClientConfig` ที่เป็น static ของ process
- การเก็บกวาด: ตอน checkout/checkin เท่านั้น (ไม่มี reaper thread) · `Drop` ของ pool ปิดทุก connection
- `http1::read_response` ต้องคืนข้อมูลเพิ่ม: ชนิดของ framing และ "reusable" → เปลี่ยน signature ภายใน (module `http1` เป็น `pub` — บันทึกการเปลี่ยนใน PR) · parser ยังขับด้วย `BufRead` ตามเดิม
- ทดสอบ (server ใน process บน `127.0.0.1:0`, ไม่ออกเน็ต): 3 request ต่อเนื่องใช้ 1 connection (server นับ `accept`); `Connection: close` → connection ใหม่; server ปิด connection idle → request ถัดไป retry สำเร็จและ server เห็น 2 connection; server ปิดกลาง body → error และไม่ retry; redirect ข้าม host ไม่ใช้ connection ของ host เดิม; byte เกินหลัง response → ไม่ reuse; `max_idle_per_host` ถูกบังคับ; body gzip/deflate/raw-deflate ถูกต้อง; bomb (1 KiB → 10 MiB) → `DecompressionLimit` โดย peak heap ไม่เกิน 2 MiB (วัดด้วย `AllocCounter`)

ข้อจำกัดที่ยังอยู่หลังเฟส 1: DNS ไม่มี timeout/cache, body ไม่ streaming ใน API, ไม่มี request พร้อมกัน, ไม่มี proxy

### 10.4 UTS #46 ครบใน `resincore-url`

ตาม [ADR 0007](../decisions/0007-idna-uts46-scope.md) ข้อ 2 · `resincore-url` ยังไม่มี dependency · API ของ `Url` ไม่เปลี่ยน

**โครง:** `crates/resincore-url/src/idna/{mod.rs, mapping.rs, nfc.rs, bidi.rs, joiner.rs, tables.rs}` (แทน `idna.rs` เดิม; `punycode.rs` คงไว้) — `tables.rs` สร้างด้วย `cargo xtask gen idna`

**ขั้นตอน `domain_to_ascii`** (ค่าตาม URL Standard: non-transitional, `CheckHyphens = false`, `CheckBidi = true`, `CheckJoiners = true`, `UseSTD3ASCIIRules = false`, `VerifyDnsLength = false`):

0. Fast path: domain ที่เป็น ASCII ล้วน → lowercase แล้วจบ แม้มี label ที่ขึ้นต้น `xn--` (ตาม URL Standard ปัจจุบันและ WPT b63305b743 "IDNA cannot fail ASCII domains") — เส้นทางของ updater และ URL ส่วนใหญ่ ไม่แตะตาราง
1. Map ทุก code point ด้วยตาราง mapping (valid / mapped / ignored / deviation → คงไว้ / disallowed → error)
2. NFC
3. แยก label; label `xn--` → Punycode decode แล้วตรวจว่าผลเป็น NFC และผ่านขั้น 4 (ปิดความเบี่ยงเบนของเฟส 0)
4. ตรวจ label: ไม่ขึ้นต้นด้วย combining mark, ทุก code point มีสถานะ valid, กฎ ContextJ (ZWJ/ZWNJ ตาม Virama และ Joining_Type), กฎ Bidi (RFC 5893) เมื่อ domain มี label แบบ RTL
5. Punycode encode label ที่ไม่ใช่ ASCII

**ข้อมูลและรูปตาราง** (ทั้งหมด `static`, ไม่มี heap, binary search บน array ที่เรียงแล้ว; เป้ารวม ≤ 160 KiB — ตรวจด้วย gate ขนาด binary):

| ตาราง | ไฟล์ต้นทาง (Unicode) | รูป |
|---|---|---|
| IDNA mapping | `IdnaMappingTable.txt` | ช่วง `(first: u32, packed: u32)` — status 3 bit + offset/ความยาวใน blob UTF-8 ของ mapping; ช่วงติดกันที่สถานะเดียวกันถูกรวม |
| Canonical decomposition (ขยายเต็มแล้ว) + composition pair + composition exclusion | `UnicodeData.txt`, `DerivedNormalizationProps.txt` | array เรียงตาม code point / ตามคู่ `(a, b)`; Hangul คำนวณ |
| Canonical_Combining_Class, General_Category = Mark | `UnicodeData.txt` | ช่วง |
| Bidi_Class (L, R, AL, AN, EN, ES, CS, ET, ON, BN, NSM) | `extracted/DerivedBidiClass.txt` | ช่วง + class 4 bit |
| Joining_Type (D, L, R, T) + ชุด Virama (ccc = 9) | `extracted/DerivedJoiningType.txt` | ช่วง |

- **เวอร์ชัน Unicode:** ใช้เวอร์ชันเดียวกับที่ `IdnaTestV2.json` ของ WPT (ที่ vendor) ถูกสร้าง — ตรึงเป็น `pub const UNICODE_VERSION: (u8, u8, u8)` ใน `tables.rs` และใน `xtask/data-sources.lock` · ตาราง width ของ `resincore-dump` ใช้เวอร์ชันเดียวกัน
- **ไฟล์ต้นทางไม่ถูก commit** (รวมกันหลาย MiB): ล็อกด้วย URL + SHA-256 ใน `xtask/data-sources.lock`, ดึงด้วย `cargo xtask fetch-data` ลง `target/data-cache/` (§11.4) · ตารางที่สร้างถูก commit พร้อม hash ของต้นทางใน header
- NFC quick check: ข้อความที่เป็น ASCII หรือทุก code point มี `NFC_QC = Yes` และ ccc เรียงแล้ว ข้ามการ normalize

**ทดสอบ:**

- `crates/resincore-url/tests/data/IdnaTestV2.json` (จาก WPT `url/resources/` — ไฟล์ที่ WPT แปลงจาก `IdnaTestV2.txt` ด้วย flag ของ URL Standard แล้ว; license เดียวกับไฟล์ WPT ที่มีอยู่) รันด้วย runner รูปแบบเดียวกับ `toascii.json` · เป้า: 100%, รายการยกเว้นว่าง
- `toascii.json`: `SKIP_TOASCII` ต้องว่าง (15 กรณีเดิมผ่านทั้งหมด) · `urltestdata.json` ยัง 915/915
- NFC: `cargo xtask verify-unicode` รัน `NormalizationTest.txt` ทั้งไฟล์จาก cache (รันเมื่อสร้างตารางใหม่และก่อนปิด M1.4; ผลบันทึกใน `docs/benchmarks/`) · ใน repo มี `crates/resincore-url/tests/data/NormalizationTest-sample.txt` (ทุกบรรทัดที่ 16 + กรณี Hangul/ไทย/เวียดนาม, สร้างโดย `xtask` พร้อม header ระบุที่มาและ hash) สำหรับ `cargo test`
- กรณีไทยที่เขียนมือ: `http://ทดสอบ.ไทย/` → `xn--…` ที่ตรวจกับ browser อ้างอิง, สระ/วรรณยุกต์ที่พิมพ์สลับลำดับ, ZWJ/ZWNJ ในข้อความไทย (ต้องถูกปฏิเสธตาม ContextJ)
- Property/fuzz: `to_ascii(to_ascii(x)) == to_ascii(x)`; ผลเป็น ASCII เสมอ; ไม่ panic

## 11. ข้อมูลทดสอบและตารางที่สร้างจากข้อมูลภายนอก

นโยบายรวมอยู่ใน [ADR 0015](../decisions/0015-external-data-and-test-crates.md) — สรุป: **ข้อมูลที่ `cargo test` ต้องอ่าน ถูก vendor แบบไม่แก้ไข** พร้อมไฟล์ license และ `SOURCE.md`; **ข้อมูลที่ใช้สร้างตารางอย่างเดียวและมีขนาดใหญ่ ถูกล็อกด้วย hash** ไม่ commit

### 11.1 ผัง

```
tests/data/
  html5lib-tests/                  (MIT)   tokenizer/*.test, tree-construction/*.dat, encoding/*.dat
    LICENSE  SOURCE.md  MANIFEST.sha256
  static-10/                       เขียนเอง/สาธารณสมบัติ — §11.5
    MANIFEST.toml  *.html  expected/*.txt  expected/*.tree  LICENSE.md
crates/resincore-common/data/atoms.txt                    (ของเราเอง)
crates/resincore-encoding/data/                           index-*.txt (28 ไฟล์), encodings.json  + LICENSE-WHATWG.md, SOURCE.md
crates/resincore-encoding/tests/data/                     utf8-malformed.txt, utf16-malformed.txt
crates/resincore-html/data/entities.json                  + LICENSE-WHATWG.md, SOURCE.md
crates/resincore-html/tests/expectations/                 tokenizer.skip, tree-construction.skip
crates/resincore-url/tests/data/                          IdnaTestV2.json (เพิ่ม), NormalizationTest-sample.txt (เพิ่ม)
crates/resincore-inflate/tests/data/                      fixture + README.md
xtask/data-sources.lock                                URL, เวอร์ชัน, SHA-256, license ของทุกไฟล์ภายนอก (ทั้งที่ vendor และที่ไม่ vendor)
benches/budgets.toml  benches/baselines/phase-1.json
```

- `SOURCE.md` ทุกโฟลเดอร์: URL ต้นทาง, commit SHA หรือเวอร์ชัน, วันที่ดึง, รายการไฟล์ที่ **ไม่** เอามา และเหตุผล
- html5lib-tests: เอาเฉพาะ `tokenizer/`, `tree-construction/` (รวม `scripted/` ไว้ให้เฟส 4 แต่ runner ไม่อ่าน), `encoding/` · ไม่เอา `serializer/` และเครื่องมือ · `MANIFEST.sha256` = hash ของทุกไฟล์ (สร้างด้วย `cargo xtask vendor-check --write`, ตรวจใน `cargo xtask ci`) กันการแก้ไขโดยไม่ตั้งใจ
- License: html5lib-tests เป็น MIT · ไฟล์จาก WHATWG (index, `encodings.json`, `entities.json`) — ผู้ทำ work package ต้องคัดข้อความ license จากต้นทาง ณ วันที่ดึงลง `LICENSE-WHATWG.md` (รูปแบบเดียวกับ `LICENSE-WPT.md` ที่มีอยู่) และยืนยันว่าอนุญาตให้แจกจ่ายซ้ำและใช้ในซอร์สโค้ด **ก่อน** commit · ไฟล์ Unicode อยู่ใต้ Unicode License v3 (อยู่ในรายการ allow ของ `deny.toml` แล้ว)
- **`.gitattributes` ต้องแก้ก่อน vendor:** ตอนนี้เป็น `* text=auto eol=lf` ซึ่งจะแปลง CRLF ในข้อมูลทดสอบ (กรณี CR/CRLF ของ tokenizer และหน้า windows-874) → เพิ่ม `tests/data/** -text`, `crates/*/tests/data/** -text`, `crates/*/data/** -text` (งานของ P0)
- ขนาดที่เพิ่มใน repo: ประมาณ 4–6 MiB (html5lib-tests เป็นส่วนใหญ่)

### 11.2 Runner ของ html5lib-tests และนโยบายรายการยกเว้น

**Tokenizer** (`*.test` = JSON): หนึ่ง `#[test]` ต่อไฟล์ (ประกาศด้วย `macro_rules!` จากรายชื่อไฟล์; มี test แยกที่ยืนยันว่ารายชื่อตรงกับเนื้อหาโฟลเดอร์ — ไฟล์ใหม่ที่ยังไม่ลงทะเบียน = fail)

- หนึ่ง **กรณี** = (ไฟล์, ลำดับใน array `tests`, initial state) · id: `<ไฟล์>#<ลำดับ>:<state>` เช่น `test3.test#412:RCDATA state` · ไม่มี `initialStates` → `Data state`
- `lastStartTag` → `Tokenizer::set_last_start_tag` · `doubleEscaped: true` → ถอด `\uXXXX` อีกชั้นทั้งใน `input` และ `output` (รวม surrogate เดี่ยว: `resincore_testutil::json` ต้องคืน string เป็นลำดับ UTF-16 code unit ได้ และ runner ข้ามกรณีที่ input มี surrogate เดี่ยวซึ่งแทนเป็น `&str` ไม่ได้ — กรณีเหล่านี้นับเป็น "ไม่เกี่ยวข้อง" ไม่ใช่ skip และจำนวนถูกพิมพ์)
- เทียบ: ลำดับ token หลังรวม `Characters`/`NullCharacter` ที่ติดกันเป็น `["Character", …]` เดียว (รูปแบบ output ของ html5lib: `["DOCTYPE", name, public, system, correctness]`, `["StartTag", name, {attrs}, selfClosing?]`, `["EndTag", name]`, `["Comment", data]`, `["Character", data]`)
- `errors`: เทียบ **รหัส** ตามลำดับ (gate); `line`/`col` ถูกเทียบและรายงานจำนวนที่ตรง แต่ **ไม่ gate** ใน M1.2
- ไฟล์ที่ไม่ใช้: `xmlViolation.test` (key `xmlViolationTests` — พฤติกรรมของ XML ไม่ใช่ของ HTML parser) ระบุใน runner พร้อมเหตุผล

**Tree construction** (`*.dat`): หนึ่ง `#[test]` ต่อไฟล์ เช่นเดียวกัน · parser ของรูปแบบอยู่ใน `resincore_testutil::dat`

- หนึ่ง **กรณี** = (ไฟล์, ลำดับของบล็อก `#data`, โหมด scripting) · id: `<ไฟล์>#<ลำดับ>:<on|off>`
- `#script-on` → รันเฉพาะ `scripting = true`; `#script-off` → เฉพาะ `false`; ไม่มีทั้งคู่ → รัน **ทั้งสองโหมด** (สองกรณี)
- `#document-fragment <context>` → `parse_fragment` (context `svg x`/`math x` = namespace นั้น)
- เทียบ: ผลของ `resincore_dom::debug::write_html5lib_tree` กับบล็อก `#document` แบบ string ตรงตัว
- `#errors`/`#new-errors`: ไม่เทียบในเฟส 1 (จำนวน error ของ tree builder ถูกบันทึกเพื่อดูแนวโน้ม)
- โฟลเดอร์ `scripted/`: ไม่อ่าน (ต้องรัน script)

**รายการยกเว้น** (`tests/expectations/*.skip`, กลไกใน `resincore_testutil::expect`): หนึ่งบรรทัด = `<case-id><TAB><เหตุผล>`; `#` = comment

- กรณีในรายการที่ **ผ่าน** → test fail ("stale expectation") — รายการไม่มีวันค้าง
- กรณีนอกรายการที่ fail → test fail พร้อม diff
- เหตุผลว่าง → test fail
- Runner พิมพ์สรุป `passed / skipped / not-applicable / total` ทุกครั้ง และ test `budget` ตรวจเพดาน: tokenizer = 0 รายการเมื่อปิด M1.2; tree construction ≤ 1% ของจำนวนกรณีเมื่อปิด M1.3; encoding prescan ไม่มีเพดานตายตัวแต่ทุกรายการต้องอ้างข้อของ spec ที่ทำให้ผลต่าง
- ระหว่างพัฒนา (ก่อนปิด milestone) รายการยาวได้ — สร้างครั้งแรกด้วย `RESINCORE_WRITE_EXPECTATIONS=1 cargo test` (เหตุผลเริ่มต้น `TODO`, ซึ่ง test `budget` ของ milestone จะไม่ยอมรับ)

### 11.3 Encoding

ตาม §5.4: index และ `encodings.json` ถูก vendor ใน `crates/resincore-encoding/data/` (ทั้งใช้สร้างตารางและให้ test อ่านตรง) · `cargo xtask gen encoding` → `crates/resincore-encoding/src/generated.rs`: ตาราง `[u16; 128]` ต่อ encoding (0xFFFF = ไม่มี → U+FFFD; ทุก code point ของ single-byte index อยู่ใน BMP — generator ยืนยัน), ตาราง label เรียงตามตัวอักษรสำหรับ binary search

### 11.4 `xtask`: generator และข้อมูลภายนอก

```
cargo xtask gen <atoms|entities|encoding|idna|width|all> [--check]
cargo xtask fetch-data [--only <name>]        ดึงไฟล์ใน data-sources.lock ที่ไม่ได้ vendor ลง target/data-cache/ + ตรวจ SHA-256
cargo xtask verify-unicode                    NormalizationTest.txt ทั้งไฟล์ (ต้องมี cache)
cargo xtask vendor-check [--write]            ตรวจ/เขียน MANIFEST.sha256 ของข้อมูลที่ vendor
cargo xtask bench-phase1 [--check benches/budgets.toml] [--json <out>] [--update-baseline]
```

- โครงไฟล์: `xtask/src/gen/{mod,atoms,entities,encoding,idna,width}.rs` — หนึ่งไฟล์ต่อ generator เพื่อให้แต่ละ work package แก้ไฟล์ของตัวเอง ไม่ชนกันใน `main.rs`
- ไฟล์ที่สร้างขึ้นต้นด้วย: `// @generated by: cargo xtask gen <name>` + `// source: <ไฟล์> sha256=<hash>` ต่อไฟล์ต้นทาง + (ถ้ามี) เวอร์ชัน · ผลต้อง deterministic (ไม่มีวันที่, ลำดับคงที่) และผ่าน `rustfmt` (generator เรียก `rustfmt` หรือเขียนในรูปที่ `fmt --check` ยอมรับ)
- `gen --check`: สร้างในหน่วยความจำแล้วเทียบกับไฟล์ใน repo · ต้นทางที่ vendor (`atoms`, `entities`, `encoding`) ตรวจได้เสมอ · ต้นทางที่ไม่ vendor (`idna`, `width`): ถ้ามี cache → ตรวจเต็ม; ถ้าไม่มี → ตรวจว่า hash ใน header ของไฟล์ที่สร้างตรงกับ `data-sources.lock` แล้วพิมพ์ `SKIPPED (run cargo xtask fetch-data)` — `cargo xtask ci` จึงยังทำงาน offline ได้
- `fetch-data` ใช้ `resincore-net` ของเราเอง (xtask พึ่งอยู่แล้วผ่าน `resincore-update`) — ใช้ของตัวเองเป็นการทดสอบอีกชั้น · เป็นคำสั่งเดียวใน repo ที่ออกเครือข่าย และไม่ถูกเรียกจาก `ci`
- `entities.json` อ่านด้วย `serde_json` ใน `xtask` (อนุญาตตาม ADR 0005 — เป็น input ของเครื่องมือ)
- `cargo xtask ci` เพิ่มขั้น: `gen all --check`, `vendor-check`, ตรวจ dependency ของ `resincore-shell` (§2), `bench-phase1 --check` (§12)

### 11.5 ชุด static-10

นิยามตาม [ADR 0012](../decisions/0012-measurement-definitions.md): หน้าบทความ 10 หน้า (ไทย 6, อังกฤษ 4), ไม่มี script ที่รันได้ · **เขียน markup เองทั้งหมด** เลียนโครงของเว็บจริงแต่ละประเภท; เนื้อหาเป็นข้อความที่ทีมเขียนเองหรือที่กฎหมายไม่คุ้มครองลิขสิทธิ์/หมดอายุแล้ว — ไม่คัดลอกหน้าเว็บจริง

| # | ไฟล์ | Encoding บนดิสก์ | สิ่งที่หน้านี้ทดสอบ | ที่มาของเนื้อหา |
|---|---|---|---|---|
| 1 | `th-news.html` | UTF-8 (`<meta charset>`) | โครงข่าว: `header`/`nav`/`article`/`aside`/`footer`, `figure` + `img alt`, รายการลิงก์ยาว | เขียนเอง |
| 2 | `th-gov-874.html` | **windows-874** (`<meta http-equiv … charset=TIS-620>`) | หน้าราชการรุ่นเก่า: จัดหน้าด้วยตาราง, `<font>`, `<center>`, attribute ไม่มี quote, tag ตัวพิมพ์ใหญ่ | ตัวบทกฎหมาย/ประกาศ (ไม่มีลิขสิทธิ์ตามมาตรา 7 พ.ร.บ.ลิขสิทธิ์ พ.ศ. 2537) |
| 3 | `th-wiki.html` | UTF-8 (BOM, ไม่มี meta) | สารานุกรม: สารบัญเป็น list ซ้อน, infobox เป็นตาราง, เชิงอรรถ, ลิงก์ inline หนาแน่น, character reference | เขียนเอง |
| 4 | `th-literature.html` | UTF-8 (ไม่มี BOM/meta — ต้องผ่าน UTF-8 heuristic) | ข้อความยาว: กลอนด้วย `<br>`, `blockquote`, ย่อหน้ายาวไม่มีช่องว่าง | วรรณคดีที่ลิขสิทธิ์หมดอายุ (เช่น นิราศภูเขาทอง ของสุนทรภู่) |
| 5 | `th-blog-874-nometa.html` | **windows-874** ไม่มี meta/BOM (อาศัย header จำลอง, และอีกรอบอาศัย TLD/locale) | markup ผิดรูป: tag ไม่ปิด, `<b><i>…</b></i>` (adoption agency), ข้อความในตารางผิดที่ (foster parenting), `<p>` ซ้อน | เขียนเอง |
| 6 | `th-docs.html` | UTF-8 | เอกสารเทคนิคไทยปนอังกฤษ: `h1`–`h6`, `pre`/`code`, `dl`, `details`, ตารางข้อมูล | เขียนเอง |
| 7 | `en-article.html` | UTF-8 | บทความยาว: ย่อหน้ายาว, `q`, `sup`, เชิงอรรถ, `<style>` และ `<script type="application/ld+json">` (ต้องไม่ถูกพิมพ์) | เขียนเอง |
| 8 | `en-reference.html` | UTF-8 | ตารางข้อมูล: `caption`, `thead`/`tbody`/`tfoot`, `colspan`, ตารางกว้างเกิน 80 คอลัมน์ | เขียนเอง |
| 9 | `en-legacy-1252.html` | windows-1252 (ไม่มี DOCTYPE → quirks; byte 0x91–0x97) | HTML ยุคเก่า: ตารางจัดหน้า, `<font>`, `<br>` เรียงกัน, entity ไม่มี `;` | สาธารณสมบัติ (ระบุแหล่งใน manifest) |
| 10 | `en-forms-misc.html` | UTF-8 | form control ทุกชนิด, `select`/`optgroup`, `template`, SVG และ MathML แบบ inline (foreign content), `noscript`, comment, `ruby` | เขียนเอง |

- ขนาด: หน้าละ 30–150 KiB, รวม ≤ 1 MiB · `MANIFEST.toml` ต่อหน้า: `file`, `sha256`, `encoding`, `content_type` (header จำลองที่ test ส่งเป็น `transport_label`; ว่างได้), `host` (จำลอง เช่น `example.co.th`), `expected_encoding`, `expected_source`, `text_source`, `license`
- `LICENSE.md`: markup และข้อความที่เขียนเองอยู่ใต้ license ของ repo; ข้อความสาธารณสมบัติระบุผู้แต่ง/ปี/เหตุที่ไม่มีลิขสิทธิ์รายหน้า
- **Golden:** `expected/<name>.tree` และ `expected/<name>.txt` — สร้างครั้งแรกด้วย `RESINCORE_BLESS=1 cargo test -p resincore-shell --test static10` หลัง parser/renderer ผ่านชุดทดสอบหลัก แล้ว **ตรวจด้วยคน**: `.tree` เทียบกับ DOM ที่ browser อ้างอิงสร้างจากไฟล์เดียวกัน (ขั้นตอนบันทึกใน `tests/data/static-10/README.md`), `.txt` อ่านทั้งหน้าว่าครบและเรียงถูก · การ bless ครั้งถัดไปต้องมี diff ที่ review ได้ใน PR
- ไฟล์ทดสอบเสริม (ไม่นับใน static-10): `tests/data/static-10/extra/` สำหรับกรณีขอบของ sniffing (เช่น `<meta>` ที่ byte 2000 → ต้อง restart)
- **Corpus 1 MiB สำหรับ benchmark:** ไม่ commit — `resincore_testutil::corpus::bench_1m()` สร้างแบบ deterministic โดยวนต่อ `<body>` ของหน้า static-10 ที่เป็น UTF-8 เข้าด้วยกันภายใน `<html>` เดียวจนถึง 1,048,576 byte (ตัดที่ขอบ element) · SHA-256 ของผลถูกตรึงใน `benches/baselines/phase-1.json` (หน้า static-10 เปลี่ยน = baseline ต้องอัปเดตใน PR เดียวกัน)

## 12. การวัดความเร็วและหน่วยความจำ

หลัก: gate ประจำคือ `cargo xtask ci` บนเครื่องนักพัฒนา (GitHub CI รันเมื่อสั่งเอง) จึงใช้โครง 3 ชั้นของ [ARCHITECTURE §16](../ARCHITECTURE.md#16-testing-และ-benchmark) ดังนี้ — **ตัวชี้วัด deterministic เป็นตัวจับ regression (+5%)**, wall-clock เป็น budget หลวม (2 เท่าของเป้า R1) กัน noise ของเครื่อง, ผลบน R1 ตัดสินการปิด milestone

### 12.1 เครื่องมือ

- **`resincore_testutil::alloc::AllocCounter`**: `GlobalAlloc` ที่ห่อ `System` นับ `allocs`, `bytes_allocated`, `live_bytes`, `peak_live_bytes` (atomic) + `reset()`/`snapshot()` · เป็นที่เดียวในเฟส 1 ที่มี `unsafe` (ข้อยกเว้นใน [ADR 0011](../decisions/0011-dependency-and-unsafe-policy.md) ข้อ C.2 ฉบับแก้, เหตุผลใน ADR 0015) และไม่มีทางเข้า binary ที่แจก
- **`resincore-bench`** (binary, build แบบ release ด้วย profile เดียวกับผลิตภัณฑ์, ติดตั้ง `AllocCounter` เป็น `#[global_allocator]`): `resincore-bench <scenario|all> [--runs N]` พิมพ์ JSON หนึ่ง object · scenario แต่ละตัวรันใน process เดียว: warm-up 2 รอบ → วัด N รอบ (ค่าเริ่มต้น 9) → รายงาน median/min ของเวลา และค่า deterministic จากรอบสุดท้าย
- **`cargo xtask bench-phase1`**: build `resincore-bench` + `resincore` แบบ release → รันทุก scenario → เทียบ `benches/budgets.toml` (ค่าสัมบูรณ์) และ `benches/baselines/phase-1.json` (ค่า deterministic ±) → ตาราง + exit code · `--update-baseline` เขียน baseline ใหม่ (PR ต้องให้เหตุผล) · ใช้เวลารวมไม่เกิน ~20 วินาที
- `benches/budgets.toml`: รูป `key = number` ต่อบรรทัด (parser ง่าย ๆ ใน xtask; ย้ายค่าคงที่ `MAX_BINARY_BYTES` และ budget ของ startup จากโค้ดมาไว้ที่นี่)
- Baseline แยกตาม `target_pointer_width` และบันทึกเวอร์ชัน `rustc` — จำนวน allocation ขึ้นกับนโยบายโตของ `Vec` ใน `std`; เมื่ออัปเดต toolchain แล้ว baseline ขยับ ให้อัปเดตใน PR ของ toolchain นั้น

### 12.2 ตัวชี้วัดและ gate

| Milestone | ตัวชี้วัด (key) | ชนิด | Gate ใน `xtask ci` | เป้าบน R1 (ROADMAP) |
|---|---|---|---|---|
| M1.1 | `atoms.static_lookup_allocs` | det. | = 0 | — |
| M1.1 | `enc.decode_874_mb_s`, `enc.decode_utf8_mb_s` | wall | ข้อมูลประกอบ | — |
| M1.2 | `tok.mb_s` — tokenize corpus 1 MiB (sink ที่นับ token อย่างเดียว) | wall | ≥ 50 | ≥ 100 MB/s |
| M1.2 | `tok.allocs`, `tok.tokens` | det. | allocs ≤ baseline + 5%; tokens = baseline | — |
| M1.3 | `tree.parse_1m_ms` — `parse_bytes` ของ corpus 1 MiB | wall | < 60 | < 30 ms |
| M1.3 | `tree.allocs`, `tree.alloc_bytes`, `tree.peak_live_bytes` | det. | ≤ baseline + 5% | — |
| M1.3 | `dom.bytes_per_node.mean` (และรายหน้า) บน static-10 | det. | ≤ 120 และ ≤ baseline + 5% | ≤ 120 byte/node |
| M1.3 | `dom.node_size` | det. | ≤ 48 (และ = 36 ใน unit test) | ≤ 48 |
| M1.4 | `inflate.mb_s` (static-10 ที่บีบระดับ 6) | wall | ข้อมูลประกอบ (คาด ≥ 150) | — |
| M1.4 | `inflate.bomb_peak_live_bytes` | det. | ≤ 2 MiB | — |
| M1.4 | `idna.ascii_fast_path_allocs` (host ASCII) | det. | ≤ baseline (ไม่เพิ่มจากเฟส 0) | — |
| M1.5 | `dump.total_1m_ms` — parse + render corpus 1 MiB ลง sink | wall | < 160 | < 80 ms |
| M1.5 | `dump.peak_live_bytes` (heap สูงสุดของทั้ง pipeline รวม buffer ของ input) | det. | ≤ 10 MiB และ ≤ baseline + 5% | peak RSS < 20 MB |
| M1.5 | `dump.rss_peak_bytes` — RSS จริงของ `resincore dump <corpus>` | OS | Linux: < 20 MB (gate) · Windows/macOS: รายงาน | < 20 MB |
| M1.5 | `startup.version_ms`, `binary.size` (เดิม) | wall / det. | ≤ 5 MiB (เดิม 4 MiB) | ไม่ถดถอย |

นิยาม:

- **`dom.bytes_per_node`** = `MemoryUsage::structural() / node_count` หลัง `Document::compact()` โดย `structural` = arena ของ node + `ElementData` + pool ของ attribute + ค่า attribute + record ของ text/doctype/rare + `AtomTable` (นับตาม capacity ที่จองจริง) · **ไม่รวม** byte ของเนื้อหา Text/Comment (`text_bytes`) ซึ่งเป็นเนื้อหาของหน้า ไม่ใช่ต้นทุนของโครงสร้าง — รายงานแยกเป็น `dom.text_bytes` · การตีความนี้คือความหมายของ "≤ 120 byte/node รวม attribute" ใน M1.3 (แก้ถ้อยคำใน ROADMAP แล้ว)
- **Budget หน่วยความจำของ `dump` 1 MiB (เป้าออกแบบ):** input 1 MiB + DOM โครงสร้าง ~25,000 node × ≤ 120 B ≈ 3 MiB + ข้อความ ≈ 0.8 MiB + buffer decode 64 KiB×3 + output buffer 64 KiB ≈ 5–6 MiB heap · ไม่มี `String` ของทั้งเอกสารที่ decode แล้ว (§8.2), render เขียนออกเป็น stream
- **RSS จริง:** Linux — `resincore` อ่าน `VmHWM` จาก `/proc/self/status` ตอนจบเมื่อมีตัวแปร `RESINCORE_BENCH_REPORT=<path>` (โค้ดอ่านไฟล์ธรรมดา ไม่มี FFI) · Windows — `xtask` เรียก PowerShell อ่าน `PeakWorkingSet64` ของ process ลูก; ถ้าเรียกไม่ได้ให้ข้ามพร้อมข้อความ · ตัวเลขทางการของ M1.5 คือค่าที่วัดบน R1 ด้วยวิธีนี้และบันทึกใน `docs/benchmarks/phase-1.md`
- จำนวน instruction (`perf`) ยังเป็นตัวชี้วัด deterministic บน Linux ตามเฟส 0 — รายงานเมื่อรันบน Linux, ไม่เป็น gate ในเครื่อง Windows
- wall-clock ทุกตัว: median ของ 9 รอบใน process เดียวหลัง warm-up; gate ใช้ค่า **min** เทียบ budget (ทน noise ได้ดีกว่า median บนเครื่องที่มีงานอื่นรัน) และรายงานทั้งคู่

### 12.3 การปิด milestone

ก่อนปิดแต่ละ milestone: รัน `cargo xtask bench-phase1 --json` บน R1 (release, ไฟเสียบ, ตาม ADR 0012) → commit ผลเป็น `docs/benchmarks/phase-1.md` (ตาราง + JSON ดิบ + commit SHA + เวอร์ชัน rustc) · milestone ผ่านเมื่อค่าบน R1 ถึงเป้าในคอลัมน์ขวา

## 13. Fuzz target

อยู่ใน `fuzz/` (workspace แยก, nightly + Linux เท่านั้น) · ในเครื่อง: `cargo xtask ci` ทำแค่ `cargo check --manifest-path fuzz/Cargo.toml` · การรันจริงอยู่ใน workflow ที่สั่งเอง · ทุก target ตรวจ invariant ไม่ใช่แค่ "ไม่ crash" · seed อยู่ใน `fuzz/seeds/<target>/` (คัดจากข้อมูลทดสอบ, ไฟล์เล็ก)

| Target | Crate | Input → invariant | เจ้าของ |
|---|---|---|---|
| `encoding_decode` | `resincore-encoding` | byte แรกเลือก encoding, byte ที่สองเลือกจุดแบ่ง → ผลของการป้อนแบ่ง = ป้อนทั้งก้อน; ความยาวผล ≤ `max_utf8_len` | WP-B |
| `encoding_sniff` | `resincore-encoding` | byte ใด ๆ → `sniff`/`prescan_meta` จบและคืน encoding ที่มีชื่อ; ผลไม่ขึ้นกับ byte หลังตำแหน่ง 1024 (ยกเว้นข้อ UTF-8 heuristic) | WP-B |
| `html_tokenizer` | `resincore-html` | byte → `str` (lossy) + จุดแบ่ง + initial state → จบ; ลำดับ token ของการป้อนแบ่ง = ทั้งก้อน; ผลรวมความยาว token ≤ c × input | WP-C |
| `html_tree` | `resincore-html` | byte → `parse_bytes` (scripting จาก bit แรก) → `check_invariants()`; `node_count` ≤ เพดาน; `write_html5lib_tree` ไม่ล้ม; parse ซ้ำได้ tree เท่าเดิม (deterministic) | WP-E |
| `html_fragment` | `resincore-html` | byte แรกเลือก context จากรายการ (`div`, `table`, `tr`, `select`, `template`, `svg`, `math`, `title`, `script`, …) → เหมือน `html_tree` | WP-E |
| `dom_mutation` | `resincore-dom` | byte เป็นลำดับคำสั่ง (create/append/insert/detach/destroy/set_attribute/…) บน id จากตารางที่ fuzz เลือก (รวม id ที่ตายแล้ว) → ไม่ panic; `check_invariants()`; id ตายถูกปฏิเสธเสมอ | WP-D |
| `dump_render` | `resincore-dump` | byte → parse → `render_text` (ความกว้างจาก byte แรก) → จบ; ขนาดผล ≤ เพดาน; ผลเป็น UTF-8 | WP-J |
| `inflate` | `resincore-inflate` | byte แรกเลือก format + ขนาด output buffer → ไม่ panic; `consumed ≤ input`; การป้อนแบ่ง = ทั้งก้อน | WP-G |
| `inflate_diff` | `resincore-inflate` | เทียบผล (สำเร็จ/ล้มเหลว และ byte ที่ได้) กับ decoder อ้างอิง (`miniz_oxide` — dependency ของ `fuzz/` เท่านั้น ซึ่งเป็น "เครื่องมือ build/test" ตาม ADR 0011) · ความต่างที่ตั้งใจ (ความเข้มงวดต่อ stream ผิดรูป) ถูก normalize ใน harness และบันทึกเป็น comment | WP-G |
| `http_response_seq` | `resincore-net` | byte = หลาย response ต่อกันบน `BufRead` เดียว → parser ไม่อ่านเกินขอบ response; การตัดสิน "reusable" คงเส้นคงวากับ framing | WP-H |
| `content_decode` | `resincore-net` | header `Content-Encoding` จาก byte แรก + body → ผล ≤ `max_body_bytes`; ratio cap ถูกบังคับ | WP-H |
| `url_idna` | `resincore-url` | `str` → `domain_to_ascii` → ผลเป็น ASCII; idempotent; `Url::parse("https://<x>/")` ไม่ panic | WP-I |
| `mime_content_type` | `resincore-net` | `str` → `parse_content_type` ไม่ panic; essence เป็น lowercase token | WP-H |

Target เดิม (`url_parse`, `http_response`, `update_manifest`, `github_release`) คงไว้ · crash ที่เจอ → เพิ่มเป็น regression test ใน crate นั้นก่อนแก้ (กติกาเดิม)

## 14. Work package

### 14.1 สิ่งที่เริ่มได้เมื่อไร

```
วันแรก:  P0 (โครง + ข้อมูล)  ───►  ทุก WP rebase บน P0 เมื่อ merge (WP เริ่มบน branch ได้ก่อน เพราะ API อยู่ในเอกสารนี้)

เริ่มทันที (ไม่พึ่งโค้ดของ WP อื่น):
  WP-A common      WP-B encoding     WP-C tokenizer     WP-F static-10
  WP-G inflate     WP-I UTS #46      WP-K measurement   WP-H (ส่วน pool + mime)

รอ I-PR:
  WP-D dom           ◄── I-PR ของ A (Atom, AtomTable, SlotArena, StrBuf)
  WP-E tree builder  ◄── I-PR ของ A, C (Token, TokenSink), D (Document API)      · ทดสอบเต็มเมื่อ C ผ่าน tokenizer tests
  WP-J dump          ◄── I-PR ของ D (API อ่าน)                                    · golden รอ E + F
  WP-H (ส่วน content decoding) ◄── I-PR ของ G (Inflater)
  WP-K (scenario)    ◄── I-PR ของ crate ที่วัด (เพิ่ม scenario ทีละตัวเมื่อ crate พร้อม)

ปิดท้าย:  WP-L รวม CLI `resincore dump` + golden + ผล R1   ◄── B, E, H, J, F, K
```

### 14.2 รายการ

| WP | ชื่อ | Crate / ไฟล์ที่เป็นเจ้าของ | รอ | ขนาด | Milestone |
|---|---|---|---|---|---|
| **P0** | โครงและข้อมูล | `Cargo.toml` (สมาชิกใหม่ทั้งหมด), โครง crate เปล่าที่ compile ได้, `.gitattributes`, `resincore-testutil` (`json`, `dat`, `expect`), vendor html5lib-tests + `entities.json` + index, `xtask/src/gen/mod.rs` + `data-sources.lock` + `vendor-check`, `fuzz/Cargo.toml` (dependency ใหม่) | — | S (1–2 วัน) | ทุกตัว |
| **A** | `resincore-common` | `crates/resincore-common`, `xtask/src/gen/atoms.rs`, `data/atoms.txt` | — | S | M1.1 |
| **B** | `resincore-encoding` | `crates/resincore-encoding`, `xtask/src/gen/encoding.rs`, fuzz `encoding_*` | — | S–M | M1.1 |
| **C** | Tokenizer | `crates/resincore-html/src/tokenizer/`, `xtask/src/gen/entities.rs`, `tests/tokenizer.rs`, fuzz `html_tokenizer` | — | M | M1.2 |
| **D** | `resincore-dom` | `crates/resincore-dom`, fuzz `dom_mutation` | A (I-PR) | M | M1.3 |
| **E** | Tree builder | `crates/resincore-html/src/tree/`, `src/lib.rs` (`parse_*`, `Parser`), `tests/tree_construction.rs`, fuzz `html_tree`, `html_fragment` | A, C, D (I-PR) | L (ชิ้นใหญ่สุดของเฟส — แบ่งได้ 2 คน: โหมดตาราง/foreign content/template แยกจาก in-body/formatting) | M1.3 |
| **F** | static-10 | `tests/data/static-10/` (หน้า, manifest, license, README ขั้นตอนตรวจ golden) | — | S–M | M1.3, M1.5 |
| **G** | `resincore-inflate` | `crates/resincore-inflate`, fuzz `inflate`, `inflate_diff` | — | S–M | M1.4 |
| **H** | เครือข่ายรอบสอง | `crates/resincore-net` (pool, `content`, `mime`, `Limits` ใหม่, error ใหม่), `resincore fetch --raw`, `resincore-update` (`accept_compressed(false)`), fuzz `http_response_seq`, `content_decode`, `mime_content_type` | G (I-PR) สำหรับ content | M | M1.4 |
| **I** | UTS #46 | `crates/resincore-url/src/idna/`, `xtask/src/gen/idna.rs`, `fetch-data`, `verify-unicode`, fuzz `url_idna` | — | M | M1.4 |
| **J** | Text renderer | `crates/resincore-dump`, `xtask/src/gen/width.rs`, fuzz `dump_render` | D (I-PR); `gen width` ใช้ `fetch-data` ของ I (ก่อนหน้านั้นใช้ตารางชั่วคราว: ทุก code point กว้าง 1) | M | M1.5 |
| **K** | การวัด | `resincore-testutil::{alloc, corpus}`, `crates/resincore-bench`, `xtask` `bench-phase1`, `benches/budgets.toml`, `benches/baselines/` | — (scenario รอ crate) | S–M | M1.2–M1.5 |
| **L** | รวมและปิดเฟส | `apps/resincore-shell/src/dump.rs`, test `static10`, golden, `docs/benchmarks/phase-1.md`, อัปเดต ROADMAP/phase-1 §สถานะ | B, E, F, H, J, K | S | M1.5 |

ไฟล์ที่หลาย WP แตะ (ลดการชน): `Cargo.toml` ราก และ `fuzz/Cargo.toml` — P0 ลงทะเบียนสมาชิก/target ทั้งหมดไว้ล่วงหน้า (target ที่ยังไม่มีเป็นไฟล์ `fuzz_target!(|_data: &[u8]| {})`) · `xtask/src/main.rs` — P0 ต่อ dispatch ไปยัง `gen/*.rs` ไว้ครบ WP อื่นแก้แค่ไฟล์ของตัวเอง · `apps/resincore-shell/src/main.rs` — เฉพาะ H (`fetch --raw`) และ L (`dump`)

### 14.3 Acceptance test ต่อ WP

| WP | ต้องผ่าน (ทั้งหมดรันใน `cargo xtask ci` เว้นแต่ระบุ) | ข้อมูล |
|---|---|---|
| P0 | workspace build + clippy ผ่านกับ crate เปล่า; `resincore_testutil::json` อ่านไฟล์ `.test` ทุกไฟล์และ `urltestdata.json` ได้ (รวม `\uD800` เดี่ยว); `dat` parser อ่าน `.dat` ทุกไฟล์โดยจำนวนกรณีตรงกับจำนวน `#data`; `vendor-check` ผ่าน; ไฟล์ที่มี CR ใน html5lib-tests ยังมี CR หลัง checkout ใหม่ | html5lib-tests, `MANIFEST.sha256` |
| A | static atom: round-trip ทุกบรรทัดของ `atoms.txt`, 0 allocation; `gen atoms --check`; dynamic: intern/resolve/เพดาน; `SlotArena`: id เก่าถูกปฏิเสธหลัง remove + reuse, slot ที่ generation เต็มถูกปลดระวาง (test ด้วย generation เริ่มต้นใกล้ `MAX`), ลำดับ insert/remove สุ่ม 100k ขั้นเทียบกับ model (`HashMap`); `StrBuf::extend_last` ทั้งกรณีต่อในที่และ copy; `BoundedVec` | `data/atoms.txt` |
| B | §5.4 ข้อ 1–6; ตาราง sniff 8 ข้อ + ลำดับความสำคัญ; `gen encoding --check`; label ของ CJK คืน `has_decoder() == false` | `index-*.txt`, `encodings.json`, `utf8-malformed.txt`, `utf16-malformed.txt`, html5lib `encoding/*.dat` |
| C | html5lib tokenizer 100% (skip ว่าง); property แบ่ง chunk; `gen entities --check`; ทุกชื่อใน `entities.json` decode ถูกทั้งแบบมี/ไม่มี `;` ตามกฎ; `tok.mb_s` ≥ 50 ใน `bench-phase1` | html5lib `tokenizer/*.test`, `entities.json` |
| D | `size_of::<Node>()` (assert ≤ 48, test = 36); id ตายถูกปฏิเสธทุก method; exhaustive `Op` → version + record; mutation สุ่ม 10k ขั้น + `check_invariants`; `HierarchyRequest` (cycle, แม่ซ้ำ); เพดาน `max_nodes`; `write_html5lib_tree` กับ tree ที่สร้างมือ (รวม namespace, template, doctype, attribute เรียง); `memory_usage` ตรงกับผลรวมที่ `AllocCounter` เห็น ±5% | (สร้างในโค้ด) |
| E | html5lib tree-construction ≥ 99% (นับทั้ง script-on/off, รวม fragment), skip ทุกรายการมีเหตุผล; streaming ทีละ code point = ทั้งก้อน; `<meta>` ช้า → `restarted`; เพดานความลึก 512 และ `max_nodes` → `truncated` ไม่ panic; input ก่อกวน (`<b>` ×100,000, `<table>` ซ้อน 10,000, attribute 50,000 ตัว) จบใน < 1 วินาที (debug build); `tree.parse_1m_ms`, `dom.bytes_per_node` ผ่าน gate | html5lib `tree-construction/*.dat`, static-10 |
| F | 10 หน้า + manifest ครบ field; hash ตรง; ทุกหน้า: byte บนดิสก์ decode ด้วย `expected_encoding` ได้โดยไม่มี U+FFFD (test เล็กใน `resincore-encoding` เมื่อ B พร้อม); ขนาดรวม ≤ 1 MiB; ไม่มี `<script>` ที่รันได้; ที่มา/license ครบทุกหน้า; review โดยคนที่อ่านไทยได้ | `tests/data/static-10/` |
| G | fixture ทุกไฟล์ byte ตรง; ตาราง error ทีละ variant; split-point ทุกตำแหน่ง + output 1 byte; `crc32`/`adler32` เทียบค่าที่รู้; bomb 1 KiB → 10 MiB ไม่ allocate เกิน window + buffer ของผู้เรียก | `crates/resincore-inflate/tests/data/` |
| H | รายการทดสอบท้าย §10.3 ทุกข้อ; `Content-Encoding` ทุกค่าใน §10.2 (รวม coding ที่ไม่รองรับ → error); `deflate` ทั้ง zlib และ raw; `max_decompression_ratio`; `parse_content_type` ตารางกรณี (quoted charset, ตัวพิมพ์, parameter ซ้ำ, ค่าผิดรูป); test เดิมของเฟส 0 ผ่านทั้งหมด; updater ยังส่ง `Accept-Encoding: identity` | server ใน process, fixture ของ G |
| I | `IdnaTestV2.json` 100%; `SKIP_TOASCII` ว่าง; `urltestdata.json` 915/915; `NormalizationTest-sample.txt` 100%; `verify-unicode` ผ่าน (รันมือ, บันทึกผล); `gen idna --check`; `http://ทดสอบ.ไทย/` + กรณีไทยที่เขียนมือ; `idna.ascii_fast_path_allocs` ไม่เพิ่ม; ขนาด binary ผ่าน gate | `IdnaTestV2.json`, `toascii.json`, `urltestdata.json`, `NormalizationTest-sample.txt` |
| J | unit ทุกแถวของตาราง §9.2; link: หมายเลข, URL ซ้ำ, `<base href>`, relative → absolute; ตาราง: พอดี/ไม่พอดี/ซ้อน; `display_width` กับข้อความไทยที่มีสระบน-ล่างและวรรณยุกต์ (เช่น "ที่นี่" = 2 คอลัมน์, "ที่นั่น" = 3 คอลัมน์); property `width = 0` เทียบ `80`; tree ลึก 512 ไม่ stack overflow; `gen width --check` | (สร้างในโค้ด), `expected/*.txt` เมื่อ L |
| K | `AllocCounter`: นับถูกกับลำดับ alloc/realloc/dealloc ที่รู้; `resincore-bench all` พิมพ์ JSON ที่ `xtask` อ่านได้; `bench-phase1 --check` fail เมื่อแก้ baseline ให้ต่ำลง 6% (test ของตัว gate เอง); `bench_1m()` ให้ SHA-256 คงที่; `cargo tree -p resincore-shell -e normal` ไม่มี `resincore-testutil` | static-10, `benches/` |
| L | `resincore dump tests/data/static-10/<name>.html` = golden `.txt` ทั้ง 10 หน้า; `--tree` = golden `.tree`; หน้า windows-874 ทั้งสอง: ทาง meta, ทาง header จำลอง, ทาง `--locale th`, ทาง host `.th`; integration กับ server ใน process: gzip + keep-alive + redirect + `Content-Type; charset=tis-620` → ข้อความไทยถูก; exit code 8; `--stats` เป็น JSON ที่ parse ได้; gate ทุกแถวของ §12.2; ผล R1 ใน `docs/benchmarks/phase-1.md` | ทั้งหมด |

### 14.4 ลำดับปิด milestone

M1.1 = A + B → M1.2 = C → M1.3 = D + E (+ F สำหรับ byte/node) → M1.4 = G + H + I (อิสระจาก M1.2–M1.3 ปิดก่อนได้) → M1.5 = J + K + L · เมื่อปิดแต่ละ milestone: ติ๊ก ROADMAP, บันทึกผล R1, เพิ่มแถวในตาราง "สถานะ implementation จริง" ท้ายเอกสารนี้ (รูปแบบเดียวกับ phase-0 §11)

## 15. ความเสี่ยง

| # | ความเสี่ยง | L / I | รับมือ |
|---|---|---|---|
| 1 | Tree builder (WP-E) ใหญ่กว่าที่ประเมิน และเป็นคอขวดของ M1.3/M1.5 | สูง / สูง | แบ่ง 2 คนตามกลุ่ม insertion mode; ความคืบหน้าเป็นตัวเลขรายวัน (จำนวนกรณีที่ผ่าน); J และ K ไม่รอ E (ทดสอบกับ DOM ที่สร้างมือ) |
| 2 | Spec ปัจจุบันกับ html5lib-tests ไม่ตรงกัน (เช่นการเปลี่ยน parsing ของ `<select>`) → ต้องเลือกว่าจะตามอะไร | กลาง / กลาง | ยึดชุดทดสอบที่ vendor (commit ที่ตรึง) ในเฟส 1; บันทึกความต่างใน `SOURCE.md`; อัปเดตชุดทดสอบเป็น PR แยกที่เห็นผลต่างของจำนวนกรณี |
| 3 | Tokenizer ไม่ถึง 100 MB/s โดยไม่มี `unsafe`/SIMD | กลาง / กลาง | ออกแบบ fast path ตั้งแต่ต้น (§6.3); gate ในเครื่องที่ 50; ถ้า R1 ไม่ถึง: profile → ปรับ → ถ้ายังไม่ถึงให้เสนอปรับเป้าหรือทางเลือกผ่าน ADR (ไม่แอบใส่ `unsafe`) |
| 4 | Interface ที่ตรึงในเอกสารนี้ผิดในรายละเอียด แล้ว WP ที่พึ่งต้องแก้ตาม | กลาง / กลาง | I-PR วันแรกทำให้ความผิดโผล่เร็ว; การเปลี่ยน signature ต้องแก้เอกสาร + แจ้งเจ้าของ WP ที่พึ่ง ใน PR เดียวกัน |
| 5 | `AtomTable` ต่อเอกสาร: atom dynamic จากคนละเอกสารถูกเทียบกันโดยไม่ตั้งใจ (ไม่มี type กันไว้) | ต่ำ / กลาง | ADR 0014: atom ออกนอก `Document` ได้เฉพาะ static หรือพร้อม `&Document`; `resolve` ไม่ panic; ทบทวนเมื่อมี stylesheet ที่แชร์ข้ามเอกสาร (เฟส 2) |
| 6 | Inflate ที่เขียนเองมี bug ความถูกต้อง (ไม่ใช่ memory safety — ไม่มี `unsafe`) → หน้าเพี้ยนหรือ error กับ server จริง | กลาง / กลาง | fuzz แบบ differential กับ decoder อ้างอิง, fixture หลายระดับการบีบ, CRC ตรวจทุก response; `--raw`/`accept_compressed(false)` เป็นทางหนี |
| 7 | ตาราง UTS #46/NFC ผิดหรือคนละเวอร์ชันกับชุดทดสอบ → host ผิด = ความเสี่ยงระดับ origin | ต่ำ / สูง | เวอร์ชันตรึงคู่กับ `IdnaTestV2.json`; `NormalizationTest.txt` ทั้งไฟล์; fast path ASCII ไม่แตะตาราง (host ของ updater ไม่ได้รับผล) |
| 8 | Connection reuse เปิดช่อง response desync (byte ค้างจาก response ก่อนถูกอ่านเป็นของ request ถัดไป) | ต่ำ / สูง | กฎ checkin เข้มงวด (§10.3): framing กำกวม/byte เกิน/error ใด ๆ = ปิด; fuzz `http_response_seq`; ไม่มี pipelining |
| 9 | Decompression bomb / input ก่อกวน (nesting ลึก, attribute มหาศาล, adoption agency ซ้ำ) ทำให้ CPU/แรมพุ่ง | กลาง / กลาง | เพดานทุกจุด (§8.5, §10.2), test ก่อกวนใน WP-E, ไม่มี recursion, fuzz ที่ตรวจเวลา/ขนาด |
| 10 | ข้อมูล vendor: license ไม่ชัดหรือมีคำต้องห้ามของ repo ปนในไฟล์ทดสอบ | ต่ำ / กลาง | ตรวจ license ต้นทางและ grep คำต้องห้ามก่อน commit (งานของ P0); `SOURCE.md` + hash ทุกไฟล์ |
| 11 | Gate wall-clock ในเครื่องนักพัฒนาแกว่ง → fail มั่วหรือถูกปิดทิ้ง | กลาง / กลาง | gate หลักเป็น deterministic; wall-clock ใช้ค่า min และ budget 2 เท่าของเป้า; ตัวเลขตัดสินมาจาก R1 |
| 12 | Text renderer ไม่ตัดคำไทย → บรรทัดยาวล้นใน terminal ทำให้ "อ่านได้" ของ M1.5 ถูกตั้งคำถาม | กลาง / ต่ำ | เป็นการตัดสินใจที่ประกาศ (§9.3): ข้อความครบและเรียงถูกคือเกณฑ์; terminal ตัดบรรทัดเอง; แก้จริงใน M2.3 |
| 13 | ขนาด binary โตเกิน gate 4 MiB จากตาราง (entity, IDNA, NFC) | ต่ำ / ต่ำ | เป้าขนาดต่อตารางในเอกสารนี้ (รวม ≈ 260 KiB); วัดทุก PR ด้วย gate เดิม |

## 16. สิ่งที่ต้องให้เจ้าของโปรเจกต์ตัดสิน

ไม่มีข้อใด block การเริ่มงาน — ทุกข้อมีค่าเริ่มต้นที่ทีมเดินต่อได้ และย้อนได้ด้วยต้นทุนที่ระบุ

1. **gzip/deflate เขียนเอง** ([ADR 0013](../decisions/0013-inflate-in-house.md)) — ค่าเริ่มต้น: เขียนเองใน `resincore-inflate` · ถ้าต้องการใช้ crate ภายนอกแทน (ADR 0009 ข้อ 2) สลับได้หลัง interface เดียวกัน · brotli/zstd ยังรอ ADR 0009
2. **ข้อมูลทดสอบ ~4–6 MiB ถูก commit เข้า repo สาธารณะ** (html5lib-tests MIT, ไฟล์ของ WHATWG, `IdnaTestV2.json` ของ WPT) — ค่าเริ่มต้น: vendor ตาม [ADR 0015](../decisions/0015-external-data-and-test-crates.md) · ทางเลือก: ดึงตอนทดสอบ (ขัดกับ gate ที่ต้อง offline)
3. **เนื้อหาของ static-10** — ค่าเริ่มต้น: เขียน markup เอง + ข้อความเขียนเอง/ตัวบทกฎหมาย/วรรณคดีหมดลิขสิทธิ์ (§11.5) · ถ้าต้องการให้เป็นสำเนาหน้าเว็บจริง ต้องมีการอนุญาตจากเจ้าของหน้าเป็นราย ๆ
4. **`unsafe` หนึ่งจุดใน `resincore-testutil`** (counting allocator, ไม่เข้า binary ที่แจก) — แก้รายการใน ADR 0011 ข้อ C.2 แล้ว · ถ้าไม่อนุญาต: เกณฑ์ "0 allocation" และ gate แบบ deterministic ของเฟส 1 ต้องเปลี่ยนเป็นการนับด้วยมือผ่าน `heap_bytes()` ซึ่งอ่อนกว่ามาก
5. **CJK encoding เลื่อนไป M6.5** — หน้า Shift_JIS/GBK/Big5/EUC-KR จะแสดงส่วน ASCII ได้และเตือน · ถ้าต้องการเร็วกว่านั้น เป็นงานขนาด M เพิ่ม (ตาราง ~600 KiB)
6. **[ADR 0012](../decisions/0012-measurement-definitions.md) ยัง Proposed** — เฟส 1 ใช้นิยาม R1 และชุด static-10 จาก ADR นั้นไปก่อน; การตีความ "byte/node" (ไม่นับเนื้อหาข้อความ, §12.2) เป็นของเฟสนี้และแก้ถ้อยคำใน ROADMAP แล้ว

## 17. สถานะ implementation จริง

สถานะเมื่อรวม WP-L (2026-12-07) · ผลวัดอยู่ใน [`docs/benchmarks/phase-1.md`](../benchmarks/phase-1.md) · ตารางนี้บันทึกเฉพาะจุดที่โค้ดต่างจากข้อกำหนด หรือยังไม่ปิด (รูปแบบเดียวกับ [phase-0 §11](phase-0.md#11-สถานะ-implementation-จริง-2026-12-06))

| หัวข้อ | ข้อกำหนด | ที่ทำจริง |
|---|---|---|
| ชื่อคำสั่ง | `resincore dump …` (§9.4) | `resincore dump …` เพราะ binary ของ shell ชื่อ `resincore` · flag, exit code และ `--stats` ตรงตาม §9.4 |
| คำเตือนใน stderr | ขึ้นต้น `resincore: warning:` | ขึ้นต้น `resincore: warning:` · เพิ่มคำเตือนกรณี HTTP status ≥ 400 และกรณี renderer ชนเพดาน (`truncated`) |
| Exit code | ตารางเฟส 0 + 8 | ตรงตามข้อกำหนด และมี test ครบทุกรหัส (`apps/resincore-shell/tests/dump_http.rs`) · URL ที่ scheme ไม่ใช่ http/https และมี `//` หรือเป็น `data:`/`about:`/`javascript:`/`mailto:`/`blob:` → 3 (นอกนั้นถือเป็น path) · `-` (stdin) → 2 · ไฟล์เกิน 64 MiB → 7 · คำสั่ง `fetch` ของเฟส 0 ยังคืน 1 ทุก error (ไม่ได้แตะใน WP-L) |
| Golden ของ `th-blog-874-nometa` | `resincore dump <page>` เทียบ golden ทั้ง 10 หน้า (§9.5) | หน้านี้ไม่มี BOM, meta, header หรือ host เมื่ออ่านจากไฟล์ จึงตกไปที่ windows-1252 ตามลำดับ sniff (§5.3) · golden ทำด้วย `--locale th` · test ยืนยันว่าทุกเส้นทาง (header, `.th`, locale, `RESINCORE_LOCALE`, `--charset`) ได้ข้อความเดียวกัน |
| Golden ตรวจด้วยคน | ผู้ตรวจอ่าน `.txt` และ diff `.tree` กับ browser อ้างอิง (§11.5) | golden ทั้ง 20 ไฟล์สร้างด้วยเครื่อง ผู้ implement อ่าน `.txt` ครบทุกหน้า (ภาษาไทยครบ ไม่มี mojibake ไม่มี tag หลุด ลิงก์มีหมายเลข) · **ยังรอ** คนอ่านภาษาไทยตรวจ 6 หน้าไทย และ diff `.tree` กับ browser อ้างอิง |
| ตารางที่มี `colspan`/`rowspan` | §9.2: นับทุก cell เป็นหนึ่ง cell | ตามข้อกำหนด แต่ผลจึงเหลื่อมคอลัมน์ในตารางพยัญชนะของ `th-wiki` และตารางแปลงหน่วย (ตารางที่ 5) ของ `en-reference` · ยังไม่ได้แก้ใน `resincore-dump` |
| ความกว้างบรรทัด | ≤ 80 คอลัมน์ ยกเว้นคำยาวที่ตัดไม่ได้ (§9.3) | บรรทัด title ไม่ถูกตัด จึงยาวเกิน 80 ได้ (`th-news`) · ข้อความไทยยาวที่ไม่มีช่องว่างล้นตามที่ §9.3 อนุญาต (การตัดคำไทยมาใน M2.3) |
| `<selectedcontent>` | แสดงค่าที่เลือกครั้งเดียว | `Role::Select` พิมพ์ `[label ▾]` และไม่ลงไปใน subtree จึงไม่ซ้ำ · มี test |
| `dom.bytes_per_node.*` | `parse_bytes` บน static-10 หลัง `compact()` | ส่ง encoding จาก `MANIFEST.toml` เป็น override (การ sniff มี test แยก) · `tree.*` / `dump.*` ใช้ corpus 1 MiB แบบไม่มี hint |
| `dump.rss_peak_bytes` | Linux: gate < 20 MB · Windows: รายงาน | Linux: shell อ่าน `VmHWM` เมื่อมี `RESINCORE_BENCH_REPORT` (ยังไม่ได้รันบน Linux) · Windows: `xtask` อ่าน `PeakWorkingSet64` ผ่าน PowerShell ขณะ process รอที่ stdin (`RESINCORE_BENCH_HOLD`) ได้ 10.9 MB · `--no-shell`/`--from` → unavailable |
| ผลวัดปิด milestone | ค่าบน R1 (§12.3) | ยังไม่มี · ตัวเลขใน `docs/benchmarks/phase-1.md` มาจากเครื่องนักพัฒนา Windows ที่มีงาน build อื่นรันพร้อมกัน ใช้เป็นตัวบอกแนวโน้มเท่านั้น (deterministic ใช้ได้, wall-clock และ RSS มี noise) |
| Fuzz 10 นาที | ทุก target รัน 10 นาทีไม่ crash | target `dump_render` ใช้ `parse_str` แล้ว · ทุก target compile ผ่าน แต่ยังไม่มีบันทึกการรัน 10 นาทีของเฟส 1 |
| Encoding html5lib (prescan) | §5.4 ข้อ 4 | 75/82 · 7 กรณี late meta (`tests1.dat#47–53`) ยังข้ามใน runner ของ `resincore-encoding` และผ่านทาง `parse_bytes` (82/82) |

**เหลือก่อนปิดเฟส 1:** ผล R1 ของ `cargo xtask bench-phase1 --json` (M1.2 tokenizer, M1.3 parse 1 MB, M1.5 dump 1 MB + RSS บน Linux) · คนอ่านภาษาไทยตรวจ golden `.txt` และ diff `.tree` กับ browser อ้างอิง · บันทึก fuzz 10 นาทีของ target เฟส 1
