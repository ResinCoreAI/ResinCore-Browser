# Design — เฟส 0: Foundation

> สถานะ: ใช้งาน (โค้ดกำลังเขียนตามเอกสารนี้) · ผู้ดูแล: ResinCore core team
> ขอบเขต: workspace, `resincore-url`, `resincore-net`, CLI `resincore fetch`, CI, fuzzing, startup benchmark
> ระบบอัปเดตมีเอกสารแยก: [auto-update.md](auto-update.md)
> Acceptance criteria: [ROADMAP เฟส 0](../ROADMAP.md#เฟส-0--foundation)
>
> เอกสารนี้กำหนด **พฤติกรรมและข้อกำหนด** · ชื่อ type/ฟังก์ชันด้านล่างเป็นแนวทาง ถ้าโค้ดจริงต่างในรายละเอียดของ API ให้แก้เอกสารใน PR เดียวกัน แต่พฤติกรรมด้านความปลอดภัย (เพดาน, การปฏิเสธ, fail closed) ต้องตรงตามนี้

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**ทำ:** ได้ binary `resincore` ที่ `resincore fetch <url>` ดึงเอกสารผ่าน HTTP/1.1 (รวม HTTPS) ด้วยโค้ดของเราเอง, อัปเดตตัวเองได้, มี CI/fuzz/benchmark เป็นฐานของทุกเฟสถัดไป

**ไม่ทำในเฟส 0:** connection reuse, compression, cookie, cache, proxy, HTTP/2, IDN, การ render ใด ๆ, หน้าต่าง, multi-process

## 2. Workspace

ตาม [ADR 0001](../decisions/0001-workspace-layout.md):

```
Cargo.toml                 workspace, release profile, lints
crates/resincore-url          ไม่มี dependency
crates/resincore-net          resincore-url, rustls (aws-lc-rs), webpki-roots
crates/resincore-update       resincore-net, resincore-url, aws-lc-rs, serde/serde_json
apps/resincore-shell          binary `resincore`
xtask                      keygen, sign-manifest, bench-startup, ci helpers
fuzz/                      workspace แยกของ cargo-fuzz
benches/budgets.toml       budget ของ benchmark
tests/data/                urltestdata.json และ fixture อื่น
```

Release profile: `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` ตามแผน · งานที่ต้องวัดในเฟสนี้: เทียบ `opt-level = 3` กับ `"s"` ต่อขนาด binary และเวลา startup แล้วบันทึกผล (ขนาด binary กระทบ cold start โดยตรง)

Windows: build แบบ static CRT (`-C target-feature=+crt-static`) เพื่อให้ binary ดิบที่แจกผ่าน release รันได้โดยไม่ต้องติดตั้ง runtime เพิ่ม

## 3. `resincore-url`

### 3.1 ข้อกำหนด

- ทำตาม [URL Standard](https://url.spec.whatwg.org) ส่วน *URL parsing* (state machine ทั้งหมด), *host parsing* (domain แบบ ASCII, IPv4 รวมรูป hex/octal/ย่อ, IPv6 รวม IPv4-in-IPv6, opaque host), *percent-encode set* ทุกชุด, และ *URL serializing*
- Special scheme: `http`, `https`, `ws`, `wss`, `ftp`, `file` พร้อม default port
- IDNA: แบบลดรูปตาม [ADR 0007](../decisions/0007-idna-uts46-scope.md) (ข้อ 1 ฉบับปรับ)
- ไม่อยู่ในเฟส 0: setter API (`set_host` ฯลฯ), `URLSearchParams`, `blob:` origin

### 3.2 การแทนข้อมูล

```
pub struct Url {
    serialization: String,       // รูป canonical ทั้งก้อน
    // offset (u32) ของแต่ละส่วนใน serialization:
    scheme_end, username_end, host_start, host_end,
    path_start, query_start: Option<u32>, fragment_start: Option<u32>,
    port: Option<u16>,
    host: HostInternal,          // None | Domain | Ipv4 | Ipv6 | Opaque | Empty
}
```

- String เดียว + offset: accessor ทุกตัวคืน `&str` โดยไม่ allocate; `Url` หนึ่งตัว = 1 heap allocation
- ความยาว input จำกัดที่ `u32::MAX`; ผู้เรียกระดับสูงตั้งเพดานที่เล็กกว่า (CLI/network: 64 KiB — ยาวกว่านั้นปฏิเสธก่อน parse)
- `Url` เป็น immutable ในเฟส 0; `PartialEq`/`Hash` บน serialization
- เพิ่ม `Url::origin()` (scheme, host, port) เพราะ `resincore-net` (redirect) และ `resincore-update` (allowlist) ต้องใช้การเปรียบเทียบ origin/host ที่ถูกต้องจุดเดียว

### 3.3 Error

`ParseError { kind }` ตามที่มีใน API ปัจจุบัน · spec แยก "validation error" (ไม่ fatal) กับ "failure": เฟส 0 คืนเฉพาะ failure; validation error ถูกนับภายใน (สำหรับ devtools ภายหลัง) แต่ไม่เปิดใน API

### 3.4 ทดสอบ

- `urltestdata.json` (commit สำเนาพร้อม hash และวันที่ดึง) — runner เทียบทุก field: `href`, `protocol`, `username`, `password`, `host`, `hostname`, `port`, `pathname`, `search`, `hash` และกรณี `failure`
- ไฟล์ `tests/data/url-expected-failures.txt`: กรณีที่ยกเว้น (IDNA) พร้อมเหตุผล · test **fail ถ้ากรณีในรายการกลับมาผ่าน** (บังคับให้ลบออกจากรายการ)
- Property: idempotence (`parse(u.as_str()) == u`), `join` กับ absolute URL = `parse`, ไม่ panic บน `&str` ใด ๆ
- Fuzz: `url_parse` (byte → `str` → parse → ตรวจ idempotence), `url_join` (base, relative)

## 4. `resincore-net`

### 4.1 ชั้นของโค้ด

```
client      Client, Request, Response, RedirectPolicy, Limits     ← API สาธารณะ
transport   Connector: DNS → TCP (timeout) → TLS (rustls)          ← I/O แบบ blocking
h1::write   เขียน request line + header
h1::parse   status line, header block                               ← sans-IO, fuzz ได้
h1::body    BodyDecoder: Length(n) | Chunked | UntilClose           ← sans-IO, fuzz ได้
```

`h1::parse` และ `h1::body` รับ `&[u8]` คืน `(สถานะ, จำนวน byte ที่ใช้)` ไม่แตะ socket ([ADR 0003](../decisions/0003-blocking-networking-phase-0.md))

### 4.2 API (แนวทาง)

```
let client = Client::new(ClientConfig::default());
let resp = client.execute(Request::get(url).limits(limits).redirect(policy))?;
resp.status(); resp.headers(); resp.url();      // URL สุดท้ายหลัง redirect
let mut body = resp.into_body();                 // impl std::io::Read, streaming
```

- Body เป็น streaming เสมอ; helper `read_to_vec(max)` สำหรับผู้เรียกที่อยากได้ทั้งก้อนพร้อมเพดาน
- Type สาธารณะไม่เปิดเผย `std::net`/`rustls` (เปลี่ยนภายในได้)
- `Client` ถือ `Arc<rustls::ClientConfig>` ที่สร้างแบบ lazy ครั้งแรกที่มี request `https` (ไม่จ่ายถ้าไม่ใช้)

### 4.3 Request

- เมธอด: `GET`, `HEAD` (เฟส 0)
- Header ที่ส่งเสมอ: `Host` (รวม port ถ้าไม่ใช่ default), `User-Agent: ResinCore/<version>`, `Accept: */*`, `Accept-Encoding: identity`, `Connection: close`
- Request target: origin-form (`path?query`); fragment ไม่ถูกส่ง
- Header จากผู้เรียก: ชื่อต้องเป็น token ตาม RFC 9110, ค่าห้ามมี CR/LF/NUL — ผิด = error ก่อนเปิด connection (กัน header injection)
- Userinfo ใน URL (`user:pass@`) ไม่ถูกแปลงเป็น `Authorization` ในเฟส 0 และถูกตัดออกจาก `Host`

### 4.4 Transport

| ขั้น | พฤติกรรม | ค่าเริ่มต้น |
|---|---|---|
| DNS | `ToSocketAddrs` (blocking) | ไม่มี timeout ของตัวเองในเฟส 0 (ข้อจำกัดที่บันทึกไว้) |
| TCP | ลองทีละ address ตามลำดับที่ได้ ด้วย `connect_timeout`; `TCP_NODELAY` เปิด | 10 วินาที/address, รวมไม่เกิน deadline ของ request |
| TLS | `rustls` provider `aws-lc-rs`, TLS 1.2 + 1.3, SNI = host, ALPN `http/1.1`, root จาก `webpki-roots` ([ADR 0002](../decisions/0002-tls-rustls-aws-lc-rs.md)) | — |
| Read/Write | `set_read_timeout`/`set_write_timeout` | idle 30 วินาที |
| Deadline รวม | นับตั้งแต่เริ่ม `execute` ครอบทุก redirect | 60 วินาที (ปรับได้; updater ตั้งยาวกว่าสำหรับ binary) |

- Host ที่เป็น IP literal: เชื่อมตรง; TLS ตรวจ certificate ด้วย IP SAN
- **ไม่มีทางปิดการตรวจ certificate** ใน API สาธารณะ (ไม่มี flag `--insecure` ใน release build) · test ใช้ root ที่ inject ผ่าน constructor ที่เป็น `#[cfg(test)]`/feature `test-util` เท่านั้น
- เฟส 0 ไม่มี happy eyeballs, ไม่มี proxy

### 4.5 Response parsing (เข้มงวด)

Status line: `HTTP/1.0` หรือ `HTTP/1.1` + SP + ตัวเลข 3 หลัก + (SP + reason)? + CRLF · อย่างอื่น = `Error::InvalidResponse`

Header block:

| กฎ | ค่า |
|---|---|
| ขนาด header block สูงสุด | 64 KiB |
| จำนวน header สูงสุด | 128 |
| ชื่อ header | token ตาม RFC 9110; ช่องว่างก่อน `:` = error |
| ค่า header | ตัด OWS หัวท้าย; NUL/CR/LF เดี่ยว = error; obs-fold (บรรทัดต่อที่ขึ้นต้นด้วย SP/HTAB) = error |
| ตัวจบบรรทัด | CRLF; ยอมรับ LF เดี่ยวด้วย (RFC 9112 §2.2 อนุญาต และ browser หลักทำเช่นนี้; ไม่มีผลต่อการตัดสินขอบเขต body) |
| การเทียบชื่อ | ASCII case-insensitive; เก็บลำดับและค่าซ้ำไว้ครบ |

Response 1xx (ยกเว้น 101) ถูกข้ามแล้วอ่าน response ถัดไป (สูงสุด 8 ครั้ง)

### 4.6 Body framing (RFC 9112 §6.3)

ลำดับการตัดสิน:

1. Response ต่อ `HEAD`, status 1xx/204/304 → ไม่มี body
2. มี `Transfer-Encoding`: coding สุดท้ายต้องเป็น `chunked` (ค่าเดียวที่รองรับคือ `chunked` ล้วน) → chunked · coding อื่น = `Error::UnsupportedEncoding` · ถ้ามี `Content-Length` ร่วมด้วย: ใช้ chunked และ**ไม่ reuse connection** (เฟส 0 ปิดเสมออยู่แล้ว)
3. มี `Content-Length`: ต้องเป็นเลขฐานสิบล้วน (ไม่มีเครื่องหมาย, ไม่ overflow `u64`) · หลายค่า: ยอมได้เฉพาะเมื่อทุกค่าเท่ากัน ไม่งั้น `Error::InvalidResponse`
4. ไม่มีทั้งสอง → อ่านจน connection ปิด

Chunked decoder:

- ขนาด chunk: hex 1–16 หลัก; chunk extension (`;...`) ถูกข้ามโดยจำกัดความยาวบรรทัด 4 KiB
- ต้องมี CRLF หลังข้อมูลของ chunk; chunk สุดท้ายขนาด 0 ตามด้วย trailer section (ข้าม, จำกัด 16 KiB) แล้ว CRLF
- Connection ปิดก่อนครบ = `Error::UnexpectedEof` (ทั้ง chunked และ `Content-Length`) — **ไม่คืน body ที่ขาดเป็นความสำเร็จ**
- TLS: การปิดที่ไม่มี `close_notify` ในโหมดอ่านจนปิด = error (กัน truncation attack); ในโหมดที่รู้ความยาวและครบแล้ว ไม่ถือเป็น error

เพดาน body: `Limits::max_body_bytes` (ค่าเริ่มต้นของ CLI: ไม่จำกัดเมื่อ stream ออก stdout/ไฟล์; ผู้เรียกแบบ library ต้องระบุ) — ตรวจกับ `Content-Length` ก่อนอ่าน และตรวจสะสมระหว่างอ่าน

### 4.7 Redirect

- ตาม: 301, 302, 303, 307, 308 ที่มี `Location` · สูงสุด **20** ครั้ง (ตาม Fetch Standard) เกิน = `Error::TooManyRedirects`
- `Location` resolve เทียบ URL ปัจจุบันด้วย `Url::join`; parse ไม่ได้ = `Error::InvalidRedirect`
- เมธอด: เฟส 0 มีแต่ `GET`/`HEAD` จึงคงเมธอดเดิม (กฎเปลี่ยน `POST`→`GET` มาพร้อมเฟสที่มี `POST`)
- Scheme ปลายทางต้องเป็น `http`/`https` · `RedirectPolicy` ควบคุม: `https → http` (ค่าเริ่มต้นของ CLI: อนุญาตพร้อมคำเตือนใน stderr; updater: ห้าม), allowlist ของ host (updater), จำนวนสูงสุด
- Header ที่ผู้เรียกใส่เองซึ่งเป็นความลับ (`Authorization`, `Cookie`) ถูกตัดเมื่อ origin เปลี่ยน
- Fragment: ถ้า `Location` ไม่มี fragment ให้สืบทอดจาก URL เดิม (ตาม Fetch)
- Body ของ response ที่เป็น redirect ถูกทิ้ง (อ่านไม่เกิน 64 KiB แล้วปิด)

### 4.8 Error

`enum Error` (non-exhaustive) แยกชนิดให้ผู้เรียกตัดสินใจได้: `InvalidUrl`, `UnsupportedScheme`, `Dns`, `Connect`, `Tls` (แยก `CertificateInvalid` ออกมา), `Timeout { phase }`, `InvalidResponse { reason }`, `UnsupportedEncoding`, `LimitExceeded { which }`, `TooManyRedirects`, `InvalidRedirect`, `PolicyViolation { which }`, `UnexpectedEof`, `Io`

### 4.9 ทดสอบ

- **Unit (sans-IO):** ตารางกรณีของ status line/header/chunked รวมกรณีผิดรูปทุกกฎใน §4.5–4.6
- **Split-point test:** response ตัวอย่างทุกตัวถูกป้อนโดยแบ่งที่ **ทุกตำแหน่ง byte** → ผลต้องเหมือนป้อนทั้งก้อน
- **Integration:** server ทดสอบใน process (`TcpListener` บน `127.0.0.1:0`) ที่เล่นบทตาม script (ส่ง byte ตามกำหนด, หน่วง, ปิดกลางทาง) — ไม่ออกเครือข่าย
- **TLS:** server ทดสอบด้วย `rustls` ฝั่ง server + certificate ที่สร้างใน fixture: ถูกต้อง, หมดอายุ, ชื่อไม่ตรง, self-signed, ปิดไม่มี `close_notify`
- **เครือข่ายจริง:** job แยกที่ไม่ gate PR (`resincore fetch https://example.com`)
- **Fuzz:** `http_response_head`, `chunked_decoder` (ตรวจด้วยว่า decoder ไม่คืน byte มากกว่า input และไม่วนไม่จบ)

## 5. CLI

```
resincore fetch <url> [-o <file>] [-i|--include] [-I|--head] [-L <n>|--max-redirects <n>]
                   [--max-size <bytes>] [--timeout <secs>] [-v]
resincore update check|apply [--channel stable|beta]
resincore --version | -V
resincore --help | -h
```

- `fetch`: body → stdout (หรือ `-o`); ข้อมูลประกอบ/คำเตือน/`-v` → stderr; `-i` พิมพ์ status line + header ก่อน body; ไม่แปลง encoding (byte ตามที่ได้)
- URL ที่ไม่มี scheme: เฟส 0 เป็น error (การเดา `https://` เป็นหน้าที่ของ address bar ในเฟส 2)
- Parser ของ argument เขียนเอง (เล็ก, ไม่มี dependency) — เส้นทาง `--version` ต้องไม่แตะ TLS/เครือข่าย/heap เกินจำเป็น
- **CLI ไม่ทำการเชื่อมต่อเครือข่ายที่ผู้ใช้ไม่ได้สั่ง** (รวมถึงไม่ตรวจอัปเดตเบื้องหลังระหว่าง `fetch`)

Exit code:

| Code | ความหมาย |
|---|---|
| 0 | สำเร็จ (HTTP status ใดก็ตามที่ได้ response ครบ; `--fail` ภายหลังถ้าต้องการ) |
| 1 | error ทั่วไป/ภายใน |
| 2 | argument ผิด |
| 3 | URL ผิด/scheme ไม่รองรับ |
| 4 | DNS/connect ล้มเหลว |
| 5 | TLS/certificate ล้มเหลว |
| 6 | response ผิดรูป/ขาด |
| 7 | เกินเพดาน (ขนาด, redirect, timeout) |
| 10–19 | สงวนสำหรับ `update` (ดู [auto-update.md](auto-update.md)) |

ข้อความ error: ภาษาอังกฤษในเฟส 0 (ภาษาไทยมาพร้อมระบบ localization ในเฟส 2) หนึ่งบรรทัด ขึ้นต้น `resincore: `

## 6. CI

Workflow `ci.yml` (ทุก PR และ push ไป `main`):

| Job | OS | ทำอะไร |
|---|---|---|
| `lint` | Linux | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo doc` (warning = error) |
| `test` | Windows, Linux, macOS | `cargo test --workspace` |
| `deny` | Linux | `cargo-deny check`, `cargo-audit` |
| `fuzz-smoke` | Linux (nightly toolchain) | ทุก fuzz target 60 วินาที ด้วย corpus เริ่มต้นใน repo |
| `bench` | Windows, Linux | build release → `cargo xtask bench-startup --check benches/budgets.toml` |
| `policy` | Linux | ตรวจคำต้องห้ามตามนโยบาย repo, ตรวจว่าไม่มีไฟล์ key (`*.pk8` ฯลฯ) |

Workflow `fuzz-nightly.yml`: ทุก target 30 นาที, อัป artifact เมื่อเจอ crash, เปิด issue · Workflow `release.yml`: ดู [auto-update.md](auto-update.md)

กฎของ workflow: action ของ third party pin ด้วย commit SHA, `permissions:` ขั้นต่ำต่อ job, ไม่มี secret ใน job ของ PR, cache เฉพาะ `~/.cargo` และ `target`

## 7. Fuzzing

- `cargo-fuzz` (libFuzzer) รันบน Linux + nightly เท่านั้น; `fuzz/` เป็น workspace แยก ไม่กระทบ build ปกติบน stable/Windows
- Target ของเฟส 0: `url_parse`, `url_join`, `http_response_head`, `chunked_decoder`, `update_manifest`
- ทุก target ตรวจ **invariant** ไม่ใช่แค่ "ไม่ crash": idempotence ของ URL, decoder ใช้ input ไม่เกินที่ให้, ผลของการป้อนแบบแบ่ง chunk = ป้อนทั้งก้อน
- Build ของ fuzz ใช้ `panic = "unwind"` ตามที่ libFuzzer ต้องการ + `debug-assertions` + overflow check เปิด
- Corpus เริ่มต้น (เล็ก, คัดแล้ว) อยู่ใน `fuzz/seeds/<target>/`; corpus ที่โตจากการรันไม่ commit (`.gitignore` มีอยู่แล้ว)
- Crash ที่เจอ: เพิ่มเป็น regression test แบบ unit ใน crate นั้นก่อนแก้

## 8. Startup benchmark

`cargo xtask bench-startup [--runs N] [--check <budgets.toml>] [--json <out>]`

- วัด `resincore --version`: เวลาจาก spawn ถึง exit, N = 50 รอบหลัง warm-up 5 รอบ → รายงาน min/median/p90
- วัดประกอบ: ขนาด binary, peak RSS ของ `resincore fetch` กับ server ทดสอบในเครื่องที่ส่ง body 10 MiB
- ตัวชี้วัด deterministic (Linux): จำนวน instruction ของ `resincore --version` และจำนวน allocation (build ที่เปิด counting allocator)
- `benches/budgets.toml` (ค่าเริ่มต้น — ปรับด้วย PR ที่มีเหตุผล):

| ตัวชี้วัด | Budget บน CI | เป้าบน R1 |
|---|---|---|
| `--version` median | < 30 ms | < 10 ms |
| ขนาด binary release | < 8 MB (ชั่วคราว — ดูหมายเหตุ) | เท่ากัน |
| Peak RSS ของ fetch 10 MiB | < 12 MB | เท่ากัน |
| Instruction count ของ `--version` | baseline + 5% | — |

หมายเหตุขนาด binary: ตัวเลข 8 MB เป็นค่าตั้งต้นที่ยังไม่ได้วัดกับ `aws-lc-rs` — วัดจริงเมื่อ CLI แรก build ได้ แล้วตรึง budget เป็น "ค่าที่วัดได้ + 10%" ใน PR เดียวกัน

เมื่อมีหน้าต่าง (เฟส 2): เพิ่ม `resincore --bench-startup` ที่พิมพ์ timestamp ของแต่ละขั้นและออกหลังเฟรมแรก ตามนิยามใน [ADR 0012](../decisions/0012-measurement-definitions.md)

## 9. ลำดับงานที่แนะนำ

1. Workspace + CI (`lint`, `test`, `deny`, `policy`)
2. `resincore-url` + runner ของ `urltestdata.json` + fuzz target
3. `h1::parse`/`h1::body` (sans-IO) + unit/split-point test + fuzz target
4. Transport + TLS + `Client` + integration test
5. CLI `fetch` + `bench-startup` + job `bench`
6. `resincore-update` + `xtask keygen/sign-manifest` + `release.yml` (ตาม [auto-update.md](auto-update.md))
7. Release `v0.1.0` → `v0.1.1` เพื่อทดสอบอัปเดตจริง → บันทึกผล R1 → ปิดเฟส

## 10. ข้อจำกัดที่รู้ของเฟส 0

- DNS ไม่มี timeout และไม่มี cache
- ไม่มี connection reuse (TLS handshake ใหม่ทุก request และทุก redirect)
- ไม่มี compression → server ที่บังคับส่ง gzip จะได้ `UnsupportedEncoding`
- ไม่มี revocation check, ไม่เห็น CA ที่ติดตั้งในเครื่อง
- IDN แบบลดรูป: ยังไม่มี NFC/ตาราง UTS #46 เต็ม (ADR 0007)
- ไม่มี proxy

## 11. สถานะ implementation จริง (2026-12-06)

สิ่งที่โค้ดในเฟส 0 ต่างจากข้อกำหนดข้างบน (ต้องปิดหรือยืนยันใน PR ถัดไป):

| หัวข้อ | ข้อกำหนด | ที่ทำจริง |
|---|---|---|
| IDNA | fail closed | แบบลดรูป, WPT URL 915/915 (ADR 0007 ปรับแล้ว) |
| LF เดี่ยว | error | ยอมรับ (ดู §4.5) |
| Body ของ CLI | stream ออก stdout/ไฟล์ ไม่จำกัด | เก็บในหน่วยความจำ เพดาน 64 MiB (`Limits::default`) — stream เป็นงานถัดไป |
| ชื่อ error | `InvalidResponse`, `UnsupportedEncoding`, `UnexpectedEof` | `Error::Protocol(&str)`, `Error::Io` — พฤติกรรมการปฏิเสธตรงตามข้อกำหนด |
| TLS test ด้วย server ใน fixture | มี | ยังไม่มี; ทดสอบกับเครือข่ายจริงด้วยมือ (badssl.com หมดอายุ → ปฏิเสธ, Cloudflare PQ → `kex=X25519MLKEM768`) |
| ขนาด binary | < 8 MB ชั่วคราว | วัดได้ 2.6 MB (Windows, static CRT) → CI gate 4 MiB จนกว่าจะวัดครบทุก OS |
| CI | รันทุก commit/PR | ผู้ดูแลตัดสินใจ 2026-12-06: GitHub CI รันเมื่อกดเองเท่านั้น (ค่าใช้จ่าย) · gate ประจำคือ `cargo xtask ci` บนเครื่อง · workflow release build 3 OS โดยไม่รัน test ซ้ำ · CI รันครั้งแรกบน PR #1: test ผ่านทั้ง 3 OS, fuzz 4 target ผ่าน, deny/audit ผ่าน, startup Linux median 0.6 ms |
| Startup `resincore --version` | ดู §8 | median 16 ms, p95 25 ms (Windows, release, 30 รอบ) |
