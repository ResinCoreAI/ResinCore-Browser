# เฟส 3 — สถานะและแผนส่งต่องาน (2026-12-08, อัปเดตหลัง merge wave C, Modern CSS และ JS WP-VM1 เข้า `main`)

เอกสารนี้สรุปทุกอย่างที่คนรับช่วงต้องรู้เพื่อทำเฟส 3 ต่อจนปิดเฟส อ่านคู่กับ [phase-3.md](phase-3.md) (design เต็ม) — โดยเฉพาะ §20 (work package), §23 + §23.1 (คำถามและคำตัดสินของเจ้าของ) และ §24 (สถานะรายงานจริงของทุก WP พร้อมช่องว่างที่ยังเหลือ)

## 1. สถานะของ branch และ PR

**Wave A และ wave B อยู่ใน `main` แล้ว** — PR #4 merge เป็น `9d18d5c`, PR #5 merge เป็น `dcae4cc` (2026-12-07) · งานใหม่ให้แตก branch จาก `main`

| สิ่ง | ที่อยู่ | สถานะ |
|---|---|---|
| Wave A (P0, P0.1, IP, NE, PL, ST, L0, IM, BR, IX, FT, L1, L3, L2, L4, L2b) | PR #4 (`feat/phase-3`) | merge แล้ว · CI เขียวครบ 3 OS บน `9a28342` (run 47799398638) |
| Wave B (P1, SH, MP, SB, MW, SF, SI, SW) + rename | PR #5 (`feat/phase-3b`) | merge แล้ว · CI เขียวครบ 3 OS บน head `bd623db` (run 47852608475) · การ merge SI เคยทำให้ compile ไม่ผ่าน (run 47837241303 — `TabContent::Error` ขาด `kind`) แก้ใน `dd813cf` |
| Branch ของแต่ละ WP | `wp-mp`, `wp-sb`, `wp-sh`, `wp-mw`, `wp-sf`, `wp-si`, `wp-sw`, `rename-resincore`, `feat/phase-3`, `feat/phase-3b` บน origin | merge หมดแล้ว เก็บไว้อ้างอิง |
| Wave C — LC (tab lifecycle + memory pressure) | PR #6 (`claude/wp-lc-7a7184`) | merge แล้ว เป็น `efe7873` |
| Wave C — BN (benchmark ปิดเฟส + perf) | PR #8 (`claude/wp-bn-f11c7b`) | merge แล้ว เป็น `2237212` · การรันบนเครื่อง R1 ยังต้องเป็นคน (§5 ข้อ 4) |
| Release ทุก OS/สถาปัตยกรรม + ชื่อไฟล์ package | PR #7, PR #9 | merge แล้ว · ออก `v0.2.0-beta.1` (pre-release) |
| Modern CSS (Grid, `color-mix`, decoration, logical property, `text-transform`, `letter-spacing`, transform) | PR #10 (`merge-css`) | merge แล้ว เป็น `575e8b3` · ตอน merge ทาง ASCII ของ BN ใน text building ข้าม `text-transform` — แก้ใน merge commit แล้ว |
| JS engine เฟส 4 WP-VM1 | PR #11 (`merge-js`) | merge แล้ว เป็น `f2602f3` · ยังไม่ผูกกับหน้าเว็บ (รอ B1 และ W0–W4 ใน phase-4.md §19) |
| UI rework (chrome ใหม่ + title bar ของหน้าต่างเอง) | PR #12 (`ui-rework`) | เปิดอยู่ รอ CI |
| Pre-review ของ `unsafe` | branch ที่ชื่อมี `unsafe-review` → `docs/reviews/unsafe-pre-review.md` | กำลังทำ · เป็นแค่ pre-review ไม่แทน review ของคนตาม ADR 0011 C.3 |

**ระวัง:** `feat/phase-3` และ branch ของ wave A ยังใช้ชื่อ `patina-*` · อย่าแตก branch ใหม่จากตรงนั้น

### 1.1 การเปลี่ยนชื่อ (`19d8a0a`)

- ชื่อที่ **ตั้งใจเก็บไว้** เพราะ build ≤ 0.1.0 ใช้อยู่: `patina-update.json` / `.sig` (`manifest::LEGACY_MANIFEST_NAME` และขั้นคัดลอกใน `release.yml`) · ไบต์ของ fixture `repeat` ใน `resincore-inflate` (ไฟล์ `.gz` สร้างจากข้อความเดิม) · หมายเหตุประวัติใน `docs/design/auto-update.md`
- Secret สำหรับลงลายเซ็นบน GitHub ยังชื่อ `PATINA_UPDATE_SIGNING_KEY` · `release.yml` อ่าน `RESINCORE_UPDATE_SIGNING_KEY` ก่อนแล้วถอยไปชื่อเดิม — เจ้าของควรสร้าง secret ชื่อใหม่ (ค่าเดิม) แล้วค่อยลบชื่อเดิมและบรรทัดถอยออก
- Windows: ชื่อ AppContainer profile เปลี่ยนตามชื่อใหม่ เครื่องที่เคยรันรุ่นเก่าจะมี profile ชื่อเดิมค้างอยู่ (ไม่กระทบการทำงาน)
- `ShellPage::from_url` เคยตัด prefix ด้วยความยาวตายตัว 9 ไบต์ (ยาวเท่า `patina://`) — แก้ให้ใช้ความยาวของ prefix เอง · `composite-basic` rebless แล้ว (หน้า fixture เขียนว่า "ResinCore") ตรวจภาพแล้ว

## 2. วิธีทำงานที่ใช้มาตลอด (ต้องรักษาไว้)

- **ทดสอบผ่าน GitHub CI** — เครื่องของเจ้าของ build Rust เต็มไม่ไหว จึงไม่รัน cargo build/test/clippy บนเครื่องนั้น (WP-SW และ rename รัน workspace test, clippy และ fuzz check บนเครื่อง Windows อีกเครื่องผ่านก่อนส่ง CI) · ถ้าเครื่องของคุณรับได้ `cargo xtask ci` รันชุดเดียวกับ CI · branch ที่ยังไม่มี PR สั่ง CI ได้ด้วย `gh workflow run CI --ref <branch>` (workflow มี `workflow_dispatch`) · CI ราว 8–12 นาทีต่อรอบ
- **กติกาของ engine:** Edition 2024 · engine crate ไม่มี dependency ภายนอกนอกจากที่ ADR 0020 อนุญาต · `unsafe_code = "forbid"` ยกเว้น module ชื่อ `ffi`/`shm` ใน `resincore-platform`/`resincore-sandbox` (ทุก block มี `// SAFETY:` และอยู่ใน `UNSAFE.md`) · ห้าม panic กับ input, ห้าม recursion ตามความลึกของ input, ทุกอย่างมีเพดาน · geometry เป็น fixed-point 1/64 px
- **Git:** ไม่ force push, ไม่ `--no-verify` · commit message ภาษาอังกฤษ · ห้ามมีชื่อเครื่องมือ AI หรือบรรทัด `Co-Authored-By` / "Generated with" ใน commit, PR และไฟล์ใน repo · ทุกครั้งที่ push เข้า branch ของ PR ให้แก้ body ของ PR ให้ครอบทุก commit (หัวข้อ What / Merge order / Checked / Not checked)
- **ภาพ golden** (pixels-10, static-10, reftest, `composite-basic`) เปลี่ยนได้เมื่อจำเป็น แต่คนต้องดูภาพก่อน/หลังทุกครั้ง
- **Budget:** key ใน `benches/budgets.toml` ที่ไม่มีผลวัดทำให้ `bench` ล้ม · gate แบบเวลาบน CI แค่เตือน, gate แบบ deterministic ล้มจริง

## 3. งานที่เหลือของเฟส 3

### 3.1 ปิด wave B (WP-SW — เสร็จ, อยู่ใน `main` แล้ว · เก็บรายการไว้อ้างอิง)

เป็นเจ้าของ `apps/resincore-shell/src/**`, `crates/resincore-browser/src/**`, การเพิ่ม message แบบ additive ใน `resincore-ipc/src/net.rs`

1. หน้าต่างใช้ profile จริง: `resincore open` เรียก `Profile::open(<--profile หรือ resincore_platform::dirs::profile_dir()>)` (ตอนนี้เป็น `Profile::ephemeral()` จึงไม่มีอะไรถูกบันทึก) · test ที่รัน binary ใช้ temp profile เสมอ · เปิด profile ไม่ได้ → ephemeral พร้อมแจ้ง ไม่ทำไฟล์ผู้ใช้หาย
2. หน้าต่างทำ `ShellEffect::System`: เช็กอัปเดตด้วย `resincore-update` ใน thread หลังเฟรมแรกแล้วส่ง `Command::UpdateResult` กลับ · restart เพื่ออัปเดต (ปิดลูกให้หมดก่อน) · เปิดโฟลเดอร์ download (Windows `ShellExecuteW`, macOS `open`, Linux `xdg-open`) · test ใช้ของปลอม
3. Network process รายงานระดับ sandbox: message ใหม่แบบ additive ใน `FromNet` ส่งหลัง lockdown แสดงใน `resincore://sandbox`
4. กฎ §10: ก่อนเฟรมแรกอ่าน session journal แค่ stub ≤ 4 KiB (จำนวนแท็บ, แท็บ active, URL/title) ส่วนที่เหลืออ่านหลังเฟรมแรก — ตอนนี้อ่านทั้งไฟล์
5. แยก error ชั่วคราวของ pipe/shared memory ออกจาก sandbox failure: retry แบบมีเพดาน (ตอนนี้ทุก error ที่ไม่ใช่ "หา exe ไม่เจอ" ถูกนับเป็น sandbox failure และหยุดลูกทั้งหมดจน restart) · sandbox failure จริงยัง fail closed
6. ข้อความ usage ใน `main.rs` (`open [--single-process] [--no-sandbox] [--profile <dir>]`) และเก็บกวาด `apps/resincore-shell/tests/headless.rs` (comment หัวไฟล์, test `open_presents_first_frame` ที่ `#[ignore]` ซ้ำกับ `tests/window.rs`)

### 3.2 ช่องว่างที่รู้แล้วใน wave B (จาก §24)

- Network process บน Windows ระดับ `Reduced("restricted token")`: ยังไม่จำกัดไฟล์ — ต้องใช้ restricted token หรือ LPAC (เจ้าของยังไม่ได้ตัดสินว่าต้องทำในเฟส 3 หรือไม่)
- Linux renderer ยังไม่มี pid/mount namespace จึงไม่เคยได้ `Full` (บน runner ได้ `Reduced("user namespace")` เพราะ AppArmor ปิด user namespace)
- Landlock คลุมเฉพาะ thread ที่ lockdown และ thread ที่สร้างหลังจากนั้น — `role.rs` ต้อง lockdown ก่อนสร้าง worker ทุกครั้ง (ตอนนี้ถูกต้อง ตรวจแล้วใน WP-MW)
- Blob ใหญ่ (`Bytes::Shared`) ส่งผ่าน pipe ไม่ใช่ shared memory · section tile 48 MiB ต่อ renderer process จองตั้งแต่ spawn (commit charge บน Windows) · เพดาน renderer 12 ตัวยังไม่บังคับ (ไม่รู้ว่า site ไหนมี cookie)
- Renderer สำรองรอ lockdown จนกว่าจะได้ Hello แรก
- ไม่มี HiDPI (DPI เปลี่ยน = resize) · clipboard บน Linux/macOS อยู่ในหน่วยความจำเท่านั้น
- Spawn บน Windows ลงทะเบียน AppContainer profile ถาวรต่อ user และใส่ ACE read/execute ให้ exe และโฟลเดอร์
- Test ที่ล้มแบบสุ่มครั้งเดียว (ผ่านในรอบถัดไป): `tls_failure` (`apps/resincore-shell/tests/dump_http.rs`, Windows), `pipe::tests::transport_works_with_channels_and_reports_close` (`resincore-ipc`, Linux)
- First frame ของ `open` ยังไม่เคยวัดใน release build (ตัวเลขที่มีเป็น debug)
- จาก WP-SW: build แบบ debug ไม่เช็กอัปเดต (ตอบ `Failed` ทันที) · พบอัปเดตแล้วติดตั้ง (stage) ทันทีโดยไม่ถามก่อน ผู้ใช้กด restart เอง · เปิดโฟลเดอร์ด้วย `explorer` / `open` / `xdg-open` แทน `ShellExecuteW` (ไม่ต้องเพิ่ม `unsafe`) · restart ใช้ path ของ exe ที่จับไว้ตอนเริ่ม หลังหน้าต่างปิดแล้ว · การ check/restart จริงยังไม่เคยลองกับ release ที่ลงลายเซ็น

### 3.3 Wave C (กำลังทำบน branch ของ LC และ BN — แต่ละ branch เติม design ของตัวเองใน phase-3.md ก่อนเขียนโค้ดตาม §20.4)

**LC — tab lifecycle + memory pressure** (§16, ARCHITECTURE §8.3–§8.4)

- สถานะแท็บ `active → background → frozen → discarded` ผ่าน `ToRenderer::SetLifecycle` (มีใน protocol แล้ว) · `TabContent::Discarded` มีแล้วจาก session restore ของ WP-SF — ใช้ต่อ
- ไม่ discard แท็บที่ pin, มีฟอร์มกรอกค้าง (`form_state`), กำลัง download
- Browser รวมแรมทุก process (ต้องเพิ่ม API วัดแรมของ process ลูกใน `resincore-platform`: Windows `GetProcessMemoryInfo`, Linux `/proc/<pid>/statm`, macOS `task_info`) แล้วส่ง `SetLifecycle` / สัญญาณทิ้ง cache เมื่อเกินเกณฑ์
- เพดาน renderer ผูกกับ RAM ของเครื่อง (ARCHITECTURE §3.3: 8 GB → 12 ตัว) และบังคับจริง (MP ยังไม่บังคับ) · ถึงเพดานแล้ว discard แท็บเบื้องหลังที่เก่าที่สุดก่อน แล้วจึงให้ site ที่ไม่มี cookie แชร์ process
- เกณฑ์: 20 แท็บ (static-10 ×2) รวม < 250 MB (`mem.tabs20_total`), `mem.blank_total` < 50 MB, `mem.static10_tab_mean` < 30 MB
- ไฟล์ที่น่าจะเป็นเจ้าของ: ส่วน lifecycle ใน `crates/resincore-browser/src/browser.rs` (ระวังชนกับส่วน renderer ของ MP), `runtime/process.rs`, `resincore-platform` (วัดแรม, `ffi`), `resincore-render/src/host.rs` (ทิ้ง cache เมื่อถูก freeze)

**BN — benchmark ปิดเฟส + R1**

- วัดทุก key ของ §17 ใน release build ทั้งหมด แล้วเติม `benches/budgets.toml` · key ที่ยังไม่มี: `startup.first_frame_cold_ms`/`_warm_ms` ของ `open` (ตอนนี้ startup job วัด `--version`), `mem.*`, `ipc.roundtrip_us` ข้าม process (debug ได้ 18–81 µs, เป้า < 50 µs ใน release)
- ลดเวลา `layout.incremental_text_ms` (4.3–6.6 ms, เป้า 2 ms — เจ้าของยอมรับให้เกินไว้ก่อน งานลดเวลาอยู่ที่นี่): เวลาส่วนใหญ่คือ rebuild box tree ทั้งต้น
- WebP lossy ≈ 55 ms/Mpx (เป้า 15) และ history open บนไฟล์เสียครึ่งหนึ่ง 23–32 ms (เป้า 20)
- รันบนเครื่อง R1 (ต้องเป็นคน) และบันทึกผล

### 3.4 งานค้างจากเฟส 2 (phase-3.md §21)

pixels-10 ต้องเป็นหน้าไทย 6 + หน้าไทยใหม่ 4 · reftest pending · first-frame และ wall-clock บน R1 · การเปิดหน้าต่างบน Linux/macOS ยังไม่เคยเห็นด้วยตา

## 4. สิ่งที่ต้องให้คนทำหรือเจ้าของตัดสิน

1. **ตรวจด้วยคน:**
   - หน้าต่างจริงบน 3 OS (Linux ทั้ง X11 และ Wayland): ทดสอบตามรายการในหัวข้อ "ตรวจด้วยคน" ข้างล่าง
   - ภาพ golden ของ pixels-10 และ `composite-basic.png`
   - ใช้เป็น browser หลัก 1 สัปดาห์โดย browser process ไม่ crash (เกณฑ์ปิดเฟส)
2. **ผู้ review module `unsafe`** ของ `resincore-platform` และ `resincore-sandbox` แยกจากคนเขียน (ADR 0011 ข้อ C.3)
3. **คำถามที่ยังเปิด:**
   - Network process บน Windows ต้องจำกัดไฟล์ในเฟส 3 หรือไม่
   - Error ตอน setup ที่ไม่ใช่ sandbox ควร fail closed ทั้งหมด หรือ retry ได้ — WP-SW ทำแบบ retry แล้ว (`ChildFailure::Setup`, `SETUP_ATTEMPTS = 3`) รอเจ้าของยืนยัน
   - การติดตั้งอัปเดตทันทีที่พบ (ไม่ถามก่อน) ตามที่ WP-SW ทำ — ใช่ที่ต้องการหรือไม่
   - `open` ถอยไป in-process เมื่อหา path ของ exe หรือคำนวณ build id ไม่ได้ — ตั้งใจให้เป็นแบบนี้หรือไม่
   - Clipboard ของ Linux/macOS ทำในเฟส 3 หรือไม่ (§23 ข้อ 11)
   - ADR 0016 (หน้าต่าง) และ 0017 (ฟอนต์) ยังเป็น Proposed
4. **Secret ชื่อใหม่** `RESINCORE_UPDATE_SIGNING_KEY` บน GitHub (ดู §1.1) — ต้องเป็นเจ้าของ repo ทำ
5. **ภาษาอื่นนอกจากไทย/ละติน:** เจ้าของต้องการให้รองรับทุกภาษา แต่ roadmap วางไว้ที่ M6.5 (เฟส 6): bidi เต็มรูปแบบ (Arabic/Hebrew), Indic, CJK line breaking + vertical text, encoding CJK แบบ multi-byte · ต้องตัดสินว่าจะเลื่อนขึ้นมาหรือไม่ · ข้อเสนอ: เขียน design doc + ADR สำหรับการรองรับภาษาก่อน แล้วทำทีละกลุ่มอักษร (bidi + Arabic/Hebrew → Indic → CJK → ที่เหลือ) · ตอนนี้อักษรอื่นนอกจากไทย/ละตินยังไม่มี shaping ที่ถูกต้อง
6. **ADR 0020** ต้องบันทึก feature ใหม่ของ `windows-sys` จาก WP-SB:
   - `resincore-platform`: `Win32_Security_Authorization`, `Win32_Security_Isolation`, `Win32_System_JobObjects`
   - `resincore-sandbox`: `Win32_Foundation`, `Win32_Security`, `Win32_System_JobObjects`, `Win32_System_Registry`, `Win32_System_Threading`
   - `resincore-sandbox` ใช้ `libc` บน unix เพิ่ม

**ตรวจด้วยคน — รายการทดสอบหน้าต่าง:**

- tab: Ctrl/Cmd+T, W, Tab, L
- back/forward ด้วย Alt+ลูกศรและปุ่มข้างเมาส์, scroll, resize, ย้ายข้ามจอที่ DPI ต่างกัน
- พิมพ์ไทยผ่าน IME ทั้งในช่อง address และฟอร์ม · preedit ของ IME จีน/ญี่ปุ่น
- copy/paste ภาษาไทยกับแอปอื่น
- cursor, title ของหน้าต่าง, การปิดหน้าต่าง, redraw หลัง minimize

## 5. ลำดับที่แนะนำ

1. รอ LC, BN และ pre-review ของ `unsafe` จบ ดูผล CI ของแต่ละ branch (อ่านด้วย `gh run view <id> --log-failed`) แล้วเปิด PR เข้า `main` ทีละอัน (LC ก่อน BN เพราะ key `mem.*` ของ BN ใช้ API วัดแรมของ LC)
2. สร้าง secret ชื่อใหม่ (§1.1) · ตัดสินคำถามใน §4 ข้อ 3 และเรื่องภาษา (§4 ข้อ 5)
3. ให้คนตรวจตาม §4 ข้อ 1 และ review `unsafe` ตาม ADR 0011 C.3 (ใช้ pre-review เป็นจุดเริ่ม)
4. รัน BN บนเครื่อง R1 (ต้องเป็นคน) และบันทึกผล
5. ปิดเฟส: เกณฑ์ §1 + §17 + การตรวจด้วยคน (§4) + อัปเดต §24
