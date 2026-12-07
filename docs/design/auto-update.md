# Design — Auto-update

> สถานะ: ใช้งาน (กำลัง implement) · ผู้ดูแล: ResinCore core team
> การตัดสินใจ: [ADR 0004](../decisions/0004-auto-update-github-releases.md) · Crypto: [ADR 0002](../decisions/0002-tls-rustls-aws-lc-rs.md) · JSON: [ADR 0005](../decisions/0005-serde-json-scope.md)
>
> §1–§9 บันทึกสิ่งที่ตกลงแล้วและกำลังเขียนโค้ด · §10 คือคำถามเปิดและข้อเสนอที่ **ยังไม่ได้ตัดสิน** — ห้ามถือว่าเป็นส่วนของ spec จนกว่าจะย้ายขึ้นมา

## 1. เป้าหมาย

1. ผู้ใช้ได้ security patch เร็ว โดยไม่ต้องดาวน์โหลดเองจากหน้าเว็บ
2. Binary ที่ถูกติดตั้งต้องเป็นของที่ทีมลงนามเท่านั้น แม้ช่องทางแจกจ่ายถูกแก้ไข
3. ไม่ downgrade, ไม่ติดตั้งเงียบ, ไม่กระทบ startup
4. ล้มเหลวกลางทาง = ยังมี binary เดิมที่รันได้
5. ไม่มี server ของเราเอง

ไม่ใช่เป้าในตอนนี้: delta update, installer, code signing ของ OS, อัปเดตแบบบังคับ, อัปเดต component แยก (dictionary, filter list)

## 2. ส่วนประกอบ

```
┌─ resincore-update (crate) ───────────────────────────────────────┐
│ channel   เลือก release จาก GitHub API ตามช่อง                    │
│ manifest  parse + ตรวจ schema                                   │
│ verify    ed25519 (ed25519-dalek), SHA-256 (sha2), กฎ version   │
│ download  ผ่าน resincore-net ด้วย policy เข้มสุด                      │
│ install   สลับ binary + rollback ต่อ OS                          │
│ state     state file, กฎ 24 ชม.                                 │
└──────────────────────────────────────────────────────────────┘
   ▲ ใช้โดย: CLI `resincore update …` (ตอนนี้), shell UI (ภายหลัง)
xtask: keygen, sign-manifest      .github/workflows/release.yml
```

Dependency ของ `resincore-update`: `resincore-net`, `resincore-url`, `ed25519-dalek`, `sha2`, `serde`/`serde_json` เท่านั้น (เดิม `aws-lc-rs`; [ADR 0023](../decisions/0023-pure-rust-crypto.md))

## 3. CLI

```
resincore update check [--channel stable|beta]
resincore update apply [--channel stable|beta]
```

- `check`: ติดต่อ GitHub, ตรวจ manifest + ลายเซ็น, พิมพ์ผล — ไม่ดาวน์โหลด binary, ไม่แก้ไฟล์ใดนอกจาก state file
- `apply`: ทำ `check` ใหม่ทั้งหมด (ไม่เชื่อผลเก่าใน state file) → ดาวน์โหลด → ตรวจ → ติดตั้ง
- `--channel` ไม่ระบุ = `stable` (หรือค่าที่ผู้ใช้ตั้งไว้ใน config)

Exit code (ช่วง 10–19 ตาม [phase-0.md §5](phase-0.md#5-cli)):

| Code | ความหมาย |
|---|---|
| 0 | `check`: เป็นเวอร์ชันล่าสุดแล้ว หรือมีอัปเดต (ดูข้อความ) · `apply`: ติดตั้งสำเร็จหรือไม่มีอะไรต้องทำ |
| 10 | เครือข่าย/GitHub ใช้ไม่ได้ (รวม rate limit) |
| 11 | manifest หรือลายเซ็นไม่ผ่านการตรวจ |
| 12 | ไม่มี asset สำหรับ target นี้ |
| 13 | ดาวน์โหลดไม่ตรง (ขนาด/SHA-256) |
| 14 | ติดตั้งล้มเหลว (rollback แล้ว) |
| 15 | ติดตั้งล้มเหลวและ rollback ล้มเหลว (ข้อความบอกตำแหน่งไฟล์ให้กู้ด้วยมือ) |
| 16 | ไม่มีสิทธิ์เขียนโฟลเดอร์ของ executable |

## 4. แหล่งข้อมูลและการเชื่อมต่อ

| ช่อง | Request |
|---|---|
| stable | `GET https://api.github.com/repos/ResinCoreAI/ResinCore-Browser/releases/latest` |
| beta | `GET https://api.github.com/repos/ResinCoreAI/ResinCore-Browser/releases?per_page=10` (รวม prerelease) |

Policy ของทุก request ใน updater (บังคับที่ `resincore-net` ผ่าน `RedirectPolicy`/`Limits`):

- **HTTPS เท่านั้น** ทุก hop — redirect ไป `http` = error
- **Host allowlist** ตรวจทุก hop (เทียบ host ที่ parse แล้วแบบตรงตัว ไม่ใช่ suffix): `api.github.com`, `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`
- **เพดานขนาด response** (ค่าเริ่มต้น — เป็นค่าคงที่ในโค้ด):

| Response | เพดาน |
|---|---|
| GitHub API (JSON) | 4 MiB |
| `resincore-update.json` | 64 KiB |
| `resincore-update.json.sig` | 1 KiB |
| Binary | 256 MiB **และ** ต้องเท่ากับ `size` ใน manifest พอดี |

- Header: `User-Agent: ResinCore/<version>` (GitHub API ปฏิเสธ request ที่ไม่มี `User-Agent`), `Accept: application/vnd.github+json` สำหรับ API · **ไม่ส่งตัวระบุผู้ใช้/เครื่องใด ๆ** และไม่ส่ง token
- Endpoint และ allowlist เป็นค่าคงที่ตอน compile — **ไม่มี environment variable/flag ที่เปลี่ยนได้ใน release build** (กันการชี้ updater ไป server อื่น) · test ใช้ transport ที่ inject ผ่าน trait ภายใน crate
- HTTP 403/429 (rate limit) → code 10 พร้อมข้อความ; ไม่ retry รัว

**การเลือก release:**

- stable: release ที่ API คืนจาก `/releases/latest` (GitHub ไม่รวม draft/prerelease)
- beta: จาก 10 รายการ ตัด draft ออก เลือกตัวที่ **version สูงสุด** ตามกฎเทียบ version (§6) — ไม่ใช่ตัวแรกของ list
- จาก release ที่เลือก: ใช้ `tag_name` และ URL ดาวน์โหลดของ asset ชื่อ `resincore-update.json`, `resincore-update.json.sig`, และ (ตอน `apply`) asset ที่ชื่อตรงกับ `assets.<target>.name` ใน manifest
- ข้อมูลจาก GitHub API **ไม่ได้ลงนาม**: ใช้เพื่อ "หาไฟล์" เท่านั้น ทุกการตัดสินใจมาจาก manifest ที่ตรวจลายเซ็นแล้ว

## 5. Asset, manifest, ลายเซ็น

Asset ของแต่ละ release:

```
resincore-x86_64-pc-windows-msvc.exe
resincore-x86_64-unknown-linux-gnu
resincore-aarch64-apple-darwin
…(target อื่นเมื่อเพิ่มใน matrix)
resincore-update.json
resincore-update.json.sig
patina-update.json        (สำเนาไบต์เดียวกัน สำหรับ build ≤ 0.1.0)
patina-update.json.sig
```

> **ชื่อเดิม:** ก่อน 2026-12-06 ผลิตภัณฑ์ชื่อ Patina — build ≤ 0.1.0 มองหาเฉพาะ `patina-update.json` / `.sig` · ทุก release จึงเผยแพร่ manifest ที่ลงลายเซ็นเดียวกันภายใต้ชื่อเดิมด้วย (workflow `release.yml` คัดลอกหลังลงลายเซ็น) และ client รุ่นใหม่ถอยไปอ่านชื่อเดิมเมื่อ release นั้นไม่มีชื่อใหม่ (`manifest::LEGACY_MANIFEST_NAME`) · binary ที่ติดตั้งแล้วถูกแทนที่ในตำแหน่งเดิม จึงยังชื่อ `patina.exe` บนเครื่องที่อัปเดตมาจาก 0.1.0

Manifest:

```json
{
  "schema": 1,
  "version": "0.1.0",
  "channel": "stable",
  "published_at": "2026-12-06T12:00:00Z",
  "assets": {
    "x86_64-pc-windows-msvc": {
      "name": "resincore-x86_64-pc-windows-msvc.exe",
      "size": 1234567,
      "sha256": "<hex 64 ตัว>"
    }
  }
}
```

| Field | กฎ |
|---|---|
| `schema` | ต้องเท่ากับ `1`; ค่าอื่น = ปฏิเสธ พร้อมข้อความให้อัปเดตด้วยมือ |
| `version` | semver `MAJOR.MINOR.PATCH[-prerelease]` ไม่มี `v` นำหน้า |
| `channel` | `"stable"` หรือ `"beta"` |
| `published_at` | RFC 3339; ใช้แสดงผล (ดู §10 ข้อ 2) |
| `assets.<target>` | key = target triple; `name` ต้องไม่มีตัวคั่น path; `size` > 0; `sha256` = hex ตัวเล็ก 64 ตัว |

ลายเซ็น:

- `resincore-update.json.sig` = base64 (มาตรฐาน, มี padding) ของลายเซ็น ed25519 ขนาด 64 byte บน **byte ของไฟล์ manifest ตามที่ดาวน์โหลดมา** — ไม่ canonicalize, ไม่ parse ก่อน
- Client: ตัด whitespace ท้ายไฟล์ `.sig` → decode base64 → ต้องได้ 64 byte พอดี → ตรวจด้วย `ed25519-dalek` (RFC 8032, ผลเท่ากับ `aws-lc-rs` เดิม) กับ public key แต่ละตัวใน list ที่ compile เข้า binary; ผ่านตัวใดตัวหนึ่ง = ผ่าน
- **ลำดับสำคัญ:** ตรวจลายเซ็นบน byte ดิบ **ก่อน** ส่งเข้า JSON parser — parser ไม่เคยเห็น manifest ที่ไม่ได้ลงนาม
- Public key: array ของ key ed25519 ดิบ 32 byte ในซอร์ส (`resincore-update`) พร้อม comment วันที่เริ่มใช้ของแต่ละ key
- Private key: PKCS#8 เข้ารหัส base64 ใน GitHub Actions secret `RESINCORE_UPDATE_SIGNING_KEY` เท่านั้น — ไม่อยู่ใน repo, ไม่อยู่ในเครื่องนักพัฒนาหลังสร้างเสร็จ (`.gitignore` กัน `*.pk8`, `*.pk8.b64`, `/keys` ไว้แล้ว และ CI ตรวจซ้ำ)

เครื่องมือ (`xtask`, ใช้ `ed25519-dalek`; key PKCS#8 v2 รูปแบบเดียวกับที่ `aws-lc-rs` เขียน):

- `cargo xtask keygen` → สร้างคู่ key, พิมพ์ public key ในรูปที่วางในซอร์สได้ และ private key (PKCS#8 base64) สำหรับใส่ใน secret
- `cargo xtask sign-manifest <manifest> [--out <sig>]` → อ่าน key จาก environment `RESINCORE_UPDATE_SIGNING_KEY`, เขียน `.sig` และตรวจลายเซ็นที่เพิ่งสร้างกับ public key ที่ฝังในซอร์ส (กัน key ไม่ตรงคู่ก่อนปล่อย release)

## 6. การตรวจฝั่ง client

ทำตามลำดับ ล้มข้อใด = หยุดและไม่แตะ binary:

| # | ตรวจ | กันอะไร |
|---|---|---|
| 1 | ลายเซ็น ed25519 ของ manifest ถูกต้องกับ key ที่ฝังมา | manifest ปลอม/ถูกแก้ |
| 2 | parse ได้, `schema == 1`, field ครบและถูกรูป | manifest รุ่นที่ไม่เข้าใจ |
| 3 | `manifest.version` **มากกว่า** version ที่รันอยู่อย่างเคร่งครัด | downgrade, replay ของ manifest เก่า |
| 4 | `manifest.version` เท่ากับ tag ของ release (`tag_name` ตัด `v` นำหน้า) | manifest ที่ลงนามถูกต้องของ release อื่นถูกนำมาแปะ |
| 5 | มี `assets[<target ที่รันอยู่>]` | ติดตั้ง binary ผิด platform |
| 6 | ขนาดไฟล์ที่ดาวน์โหลด = `size` | ไฟล์ขาด/ถูกสลับ |
| 7 | SHA-256 ของไฟล์ที่ดาวน์โหลด = `sha256` | binary ถูกแก้ |

กฎเทียบ version: semver precedence — เทียบ `MAJOR.MINOR.PATCH` เป็นตัวเลข, เวอร์ชันที่มี prerelease **ต่ำกว่า** เวอร์ชันเดียวกันที่ไม่มี (`0.2.0-beta.1 < 0.2.0`), prerelease เทียบทีละ identifier ตาม semver · version ที่ parse ไม่ได้ = ปฏิเสธ

- Version ที่รันอยู่ = `CARGO_PKG_VERSION` ที่ compile เข้ามา (ไม่อ่านจาก state file — state file เขียนได้โดยผู้ใช้/โปรแกรมอื่น จึง **ไม่ใช้ในการตัดสินใจด้านความปลอดภัย**)
- Target ที่รันอยู่ = target triple ที่ฝังตอน build (จาก `TARGET` ใน build script)
- ข้อ 6 ตรวจ `Content-Length` ก่อนเริ่มรับ (ปฏิเสธเร็ว) และตรวจขนาดจริงหลังรับครบ; SHA-256 คำนวณแบบ streaming ระหว่างเขียนไฟล์

## 7. การติดตั้ง

ตัวแปร: `exe` = path ของ executable ที่รันอยู่ (resolve symlink แล้ว), `dir` = โฟลเดอร์ของมัน

**ร่วมทุก OS:**

1. ตรวจว่า `dir` เขียนได้ — ไม่ได้ = code 16 พร้อมคำอธิบาย (ไม่ขอสิทธิ์ยกระดับเอง)
2. ถือ lock file ใน state dir กัน `apply` ซ้อนกัน
3. ดาวน์โหลดไป `dir/<name>.new-<สุ่ม>` (ต้องอยู่ filesystem เดียวกับ `exe` เพื่อให้ rename เป็น atomic) เปิดด้วย create-new
4. ตรวจข้อ 6–7 ของ §6 · flush + sync ไฟล์
5. Unix: ตั้ง mode ให้เท่ากับของ `exe` เดิม (อย่างน้อยรันได้)

**Windows** (ลบ/เขียนทับ exe ที่รันอยู่ไม่ได้ แต่ rename ได้):

6. ลบ `exe.old` ถ้าค้างจากครั้งก่อน
7. rename `exe` → `<name>.old`
8. rename ไฟล์ใหม่ → `exe`
9. ถ้าข้อ 8 ล้ม: rename `<name>.old` กลับเป็น `exe` (rollback) → code 14 · ถ้า rollback ล้ม → code 15 พร้อม path ของทั้งสองไฟล์
10. `<name>.old` ถูกลบตอนเริ่มครั้งถัดไป (best effort, หลังเฟรมแรก/นอกเส้นทาง startup)

**Unix:**

6. rename ไฟล์ใหม่ทับ `exe` (atomic) · process ที่รันอยู่ยังใช้ inode เดิมต่อไปได้
7. sync โฟลเดอร์

**ทุกกรณีล้มเหลว:** ลบไฟล์ `.new-*` ที่สร้าง · ตอนเริ่มโปรแกรม: เก็บกวาด `.new-*` ที่ค้าง (นอกเส้นทาง startup)

หลังสำเร็จ: พิมพ์/แจ้งว่า "ติดตั้งแล้ว จะมีผลเมื่อเปิด ResinCore Browser ครั้งถัดไป" — ไม่ restart ให้เอง

## 8. การตรวจเบื้องหลัง

- ไม่เกิน **1 ครั้งต่อ 24 ชั่วโมง** (เทียบกับ `last_check` ใน state file; ถ้านาฬิกาถอยหลังให้ถือว่าครบกำหนด)
- ทำบน **background thread** ที่เริ่มหลังเฟรมแรก — ไม่อยู่ในเส้นทาง startup, ล้มเหลวเงียบ (บันทึกใน state, ไม่ขึ้น dialog)
- เจออัปเดต → **แจ้งผู้ใช้** พร้อม version; ผู้ใช้เลือกเวลา apply เอง — **ไม่มี silent install และไม่ดาวน์โหลด binary ล่วงหน้า**
- ตั้งค่าปิดการตรวจอัตโนมัติได้ (การตรวจด้วยมือยังใช้ได้)
- State file: `update-state.json` ใน state dir ต่อผู้ใช้

| OS | State dir |
|---|---|
| Windows | `%LOCALAPPDATA%\ResinCore\state\` |
| Linux | `$XDG_STATE_HOME/resincore/` (ค่าเริ่ม `~/.local/state/resincore/`) |
| macOS | `~/Library/Application Support/ResinCore/state/` |

เนื้อหา state (เขียนแบบ atomic: temp + rename): `last_check`, `last_result`, `available_version`, `channel`, ตัวเลือก `auto_check` · state file เสียหาย/อ่านไม่ได้ = ถือว่าไม่มี (ไม่ error)

## 9. Release pipeline (CI)

Workflow `release.yml` ทำงานเมื่อ push tag `v*`:

1. **ตรวจ:** tag = `v` + version ใน `Cargo.toml` ของ workspace (ไม่ตรง = fail) · tag ที่มี prerelease (`-beta.N`) → channel `beta` + GitHub prerelease; ไม่งั้น `stable`
2. **Build matrix:** `x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin` ด้วย release profile → ตั้งชื่อ `resincore-<target>[.exe]`
3. **Test:** รัน test suite บนแต่ละ target ก่อน (release ไม่ออกถ้า test ไม่ผ่าน)
4. **Manifest:** job เดียวรวม artifact ทั้งหมด → คำนวณขนาด + SHA-256 → เขียน `resincore-update.json`
5. **Sign:** `cargo xtask sign-manifest` ด้วย secret `RESINCORE_UPDATE_SIGNING_KEY` → `resincore-update.json.sig` → ตรวจลายเซ็นกลับ
6. **Publish:** สร้าง GitHub Release พร้อม asset ทั้งหมดในครั้งเดียว (ถ้าทำได้ สร้างเป็น draft → อัป asset ครบ → publish เพื่อไม่ให้ client เห็น release ที่ asset ยังไม่ครบ)

ข้อกำหนดความปลอดภัยของ workflow: secret ถูกอ่านเฉพาะใน job `sign`; job นั้นไม่รันโค้ดจาก PR; action pin ด้วย SHA; `permissions: contents: write` เฉพาะ job publish

**งานอนาคต (ไม่อยู่ในเฟส 0):** packaging เป็น installer/zip, Windows code signing (Authenticode), macOS code signing + notarization, target เพิ่ม (`aarch64-pc-windows-msvc`, `x86_64-apple-darwin`, `aarch64-unknown-linux-gnu`, musl), delta update, ช่องทาง package manager

## 10. คำถามเปิดและข้อเสนอ (ยังไม่ตัดสิน)

> **สถานะ 2026-12-06 (หลัง implement เฟส 0):**
> - ข้อ 1 channel: **ทำแล้ว** — stable รับเฉพาะ `channel == "stable"` ที่ไม่ใช่ pre-release; beta รับทั้งสอง
> - ข้อ 3 การตรวจเบื้องหลัง: **ทำตามข้อเสนอ** — `spawn_background_check` มีใน library พร้อม test แต่ CLI ไม่เรียกโดยปริยาย
> - ข้อ 4 smoke test: **ทำแล้วบางส่วน** — ก่อนสลับ รัน `<ไฟล์ใหม่> --version` (timeout 10 วินาที) และต้องพบ `manifest.version` ในผลลัพธ์; `.old` ถูกลบตอนเริ่มครั้งถัดไป · ยังไม่มี `resincore update rollback` และ Unix ยังไม่เก็บ `.old`
> - ข้อ 5 portability: **ทำแล้ว** — Linux build บน `ubuntu-22.04`, Windows ใช้ static CRT (`.cargo/config.toml`)
> - ข้อ 9 key: **ทำแล้วบางส่วน** — ฝัง public key สำรองแบบ offline ตั้งแต่ release แรก (private key ไม่อยู่ใน CI) · การย้าย secret ไปไว้ใน GitHub Environment ที่ต้องมีผู้อนุมัติ รอผู้ดูแลตัดสิน
> - ข้อ 12 release ไม่ครบ: **ทำแล้ว** — release ที่ไม่มี `resincore-update.json` หรือ `.sig` ถือเป็น "ยังไม่มีอัปเดต"
> - HTTP 403/429 แสดงข้อความ rate limit; 404 ของ `releases/latest` (ยังไม่มี release) ถือเป็น "ล่าสุดแล้ว"
>
> **ส่วนที่โค้ดต่างจาก §3 และ §7 (งานถัดไป):** ไฟล์ staging ชื่อ `<stem>.new[.exe]` (ไม่ใช่ `.new-<สุ่ม>` และไม่ได้เปิดแบบ create-new) · ยังไม่มี lock file กัน `apply` ซ้อน · ยังไม่ตรวจสิทธิ์เขียนตั้งแต่ `check` · CLI คืน exit code 1 ทุกกรณีล้มเหลว (ยังไม่ใช้ code 10–19) · binary ถูกดาวน์โหลดเข้าหน่วยความจำก่อนเขียน (ยังไม่ streaming)

เรียงตามความเร่งด่วนต่อโค้ดที่กำลังเขียน

### กระทบโค้ดตอนนี้

1. **ตรวจ `channel` ใน manifest หรือไม่** — spec ปัจจุบันไม่มีข้อนี้ในรายการตรวจ ผลคือ manifest ของ beta (ลงนามถูกต้อง, version สูงกว่า) ถูกเสิร์ฟให้ผู้ใช้ stable ได้ถ้าผู้โจมตีแก้ release/asset ได้ ("channel confusion") **ข้อเสนอ:** เพิ่มกฎ — ผู้ใช้ stable รับเฉพาะ `channel == "stable"`; ผู้ใช้ beta รับได้ทั้งสอง
2. **Freeze attack / ไม่มีวันหมดอายุ** — ผู้ที่ควบคุมช่องทางสามารถเสิร์ฟ manifest เก่า (ที่ยังใหม่กว่าของผู้ใช้) หรือไม่เสิร์ฟอะไรเลย ทำให้ผู้ใช้ค้างที่เวอร์ชันมีช่องโหว่โดยไม่รู้ `published_at` ช่วยไม่ได้เพราะไม่มีกำหนดหมดอายุ **ข้อเสนอ:** ยอมรับในเฟส 0; ใน UI แสดง "ตรวจสำเร็จล่าสุดเมื่อ…" และเตือนเมื่อ build ที่รันอยู่เก่ากว่า N วันโดยไม่เคยตรวจสำเร็จ
3. **การตรวจเบื้องหลังในเฟส 0** — CLI เป็น process อายุสั้น **ข้อเสนอ:** คำสั่ง CLI (`fetch` ฯลฯ) ไม่ตรวจอัปเดตโดยปริยายเลย; การตรวจเบื้องหลังเริ่มเมื่อมี shell UI (เฟส 2–3) · เฟส 0 implement ตรรกะ 24 ชม. + state file ใน library พร้อม test แต่ยังไม่มีผู้เรียกอัตโนมัติ
4. **Smoke test ก่อนสลับ** — binary ใหม่ที่ลงนามถูกต้องแต่รันไม่ได้บนเครื่องผู้ใช้ (เช่น glibc เก่ากว่าที่ build) จะทำให้ผู้ใช้ไม่มี binary ที่ใช้ได้ และ `.old` ถูกลบเมื่อไรก็ไม่มีทางกลับ **ข้อเสนอ:** หลังตรวจ SHA-256 ผ่าน ให้รัน `<ไฟล์ใหม่> --version` แล้วเทียบผลกับ `manifest.version` ก่อนสลับ; ลบ `.old` เฉพาะเมื่อเวอร์ชันใหม่เริ่มสำเร็จแล้ว; Unix เก็บ `.old` ด้วย (hard link ก่อน rename) เพื่อให้มี `resincore update rollback` ได้
5. **Linux glibc** — binary `x86_64-unknown-linux-gnu` ที่ build บน runner ล่าสุดผูกกับ glibc ใหม่ **ข้อเสนอ:** build บน runner/container ที่ glibc เก่าที่สุดที่ยอมรับ หรือเพิ่ม target musl แบบ static · Windows: static CRT (ระบุแล้วใน phase-0.md)
6. **ช่วงเวลาที่ไม่มี exe บน Windows** — ระหว่าง rename ขั้น 7 กับ 8 ถ้า process ถูกฆ่า/ไฟดับ จะไม่มีไฟล์ที่ path เดิม **ข้อเสนอ:** ยอมรับ (ช่วงสั้นมาก) + ตัว launcher/shortcut ในอนาคตตรวจและกู้จาก `.old`; บันทึกไว้ในเอกสารผู้ใช้
7. **การติดตั้งที่ผู้ใช้เขียนไม่ได้ / ติดตั้งผ่าน package manager** — **ข้อเสนอ:** ตรวจสิทธิ์เขียนตั้งแต่ `check` แล้วบอกวิธีอัปเดต; มี marker ตอน build (feature หรือไฟล์ข้าง exe) ที่ปิด self-update สำหรับ build ที่แจกผ่าน package manager

### กระทบเฟสถัดไป

8. **Process ลูกหลัง apply (เฟส 3)** — browser ที่ยังรันอยู่จะ spawn renderer จาก path เดิมซึ่งตอนนี้เป็น binary ใหม่ → build id ไม่ตรง, IPC handshake ล้ม **ข้อเสนอ:** เก็บ binary เก่าไว้เป็น `.old` บนทุก OS และให้ browser ที่รันอยู่ spawn process ลูกจาก `.old` จนกว่าจะ restart (Linux ใช้ `/proc/self/exe` ได้ด้วย) พร้อมแถบ "restart เพื่อเสร็จสิ้นการอัปเดต"
9. **Key online ตัวเดียวใน CI** — ถูกยึด = ลงนามได้ทุกอย่าง และการถอน key ทำได้ผ่าน release ที่ลงนามด้วย key ที่ยังเชื่อได้เท่านั้น **ข้อเสนอ:** (ก) ทันที: secret อยู่ใน GitHub Environment `release` ที่ต้องมีผู้อนุมัติ + tag protection + 2FA; (ข) ภายหลัง: root key แบบ offline ที่ลงนามรับรอง key ของ CI ซึ่งมีวันหมดอายุ (ต้องเพิ่ม field ใน manifest → `schema: 2`); (ค) เขียนขั้นตอนฉุกเฉินเมื่อ key รั่ว: ออก release ที่ถอด key เก่าออกจาก list โดยลงนามด้วย key สำรองที่ฝังไว้ล่วงหน้า — **จึงควรฝัง public key สำรอง (ที่ private key เก็บ offline) ตั้งแต่ release แรก**
10. **ทางเลือกที่ไม่ใช้ GitHub API สำหรับ stable** — `https://github.com/ResinCoreAI/ResinCore-Browser/releases/latest/download/resincore-update.json` redirect ไปไฟล์โดยตรง: ไม่ติด rate limit ของ API, ไม่ต้อง parse JSON ของ API (ลดพื้นที่ parse ของ input ที่ไม่ได้ลงนาม) แต่จะไม่มี `tag_name` ให้ทำข้อ 4 ของ §6 ตรง ๆ (ต้องอ่านจาก URL ปลายทางของ redirect หรือดาวน์โหลด binary ด้วย URL ที่สร้างจาก `manifest.version`) **ข้อเสนอ:** ใช้เป็น fallback เมื่อ API ตอบ 403/429
11. **ความเป็นส่วนตัว** — การตรวจเปิดเผย IP + version (ใน `User-Agent`) ต่อ GitHub **ข้อเสนอ:** บันทึกในเอกสารความเป็นส่วนตัว; พิจารณาตัด version ออกจาก `User-Agent` ของ updater
12. **Release ที่ asset ยังไม่ครบ** — ถ้า publish ก่อนอัป asset ครบ client จะเจอ release ที่ไม่มี manifest → ต้องถือเป็น "ยังไม่มีอัปเดต" ไม่ใช่ error ถาวร (และ CI ควรใช้ draft → publish)
13. **macOS** — binary ที่ดาวน์โหลดโดย updater เองไม่ติด quarantine และ binary `aarch64` ถูก ad-hoc sign โดย linker อยู่แล้ว จึงรันได้; แต่การติดตั้งครั้งแรกผ่าน browser อื่นจะเจอ Gatekeeper จนกว่าจะมี notarization (งานอนาคต)

## 11. ทดสอบ

- **Unit:** ทุกแถวของตาราง §6 มีกรณีผ่านและกรณีล้ม; ลายเซ็น: ถูก, แก้ 1 bit ใน manifest, แก้ 1 bit ในลายเซ็น, base64 ผิด, ความยาวผิด, key ไม่อยู่ใน list, key ตัวที่สองใน list (rotation); version: เท่ากัน, ต่ำกว่า, prerelease, parse ไม่ได้
- **Policy:** redirect ไป host นอก allowlist, redirect ไป `http`, response เกินเพดาน, `Content-Length` ≠ `size`
- **Install:** ทดสอบใน temp dir ด้วย "exe" ปลอม — สำเร็จ, ล้มที่แต่ละขั้น (inject ความล้มเหลว) แล้วตรวจว่าไฟล์เดิมยังอยู่และรันได้, ไฟล์ค้างถูกเก็บกวาด; บน Windows ทดสอบกับ exe ที่กำลังรันจริง
- **State:** กฎ 24 ชม., นาฬิกาถอยหลัง, state file เสีย
- **Fuzz:** `update_manifest` (byte → parser → validator ไม่ panic)
- **End-to-end:** release จริง `v0.1.0` → `v0.1.1` บน 3 OS (acceptance ของ M0.5)
