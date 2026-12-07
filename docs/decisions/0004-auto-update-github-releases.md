# 0004 — Auto-update ผ่าน GitHub Releases ด้วย manifest ที่ลงนาม ed25519

- **Status:** Accepted
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team
- **รายละเอียดเต็ม:** [design/auto-update.md](../design/auto-update.md)

## Context

Browser ที่ไม่อัปเดตตัวเองคือ browser ที่มีช่องโหว่ค้าง ร่างแรกของแผนไม่มีระบบอัปเดต เราต้องการระบบที่:

- ใช้ได้ตั้งแต่เฟส 0 (CLI) และใช้ต่อใน shell UI โดยไม่เขียนใหม่
- ไม่ต้องดูแล server ของเราเอง
- ปลอดภัยแม้ช่องทางแจกจ่าย (CDN, release asset) ถูกแก้ไข
- ไม่แตะเส้นทาง startup และไม่ติดตั้งอะไรโดยผู้ใช้ไม่รู้

## Decision

1. **Crate `resincore-update`** — ใช้โดย CLI (`resincore update check`, `resincore update apply`, `--channel stable|beta`) และ shell UI ภายหลัง
2. **แหล่งความจริง:** GitHub Releases ของ `ResinCoreAI/ResinCore-Browser`
   - stable: `GET https://api.github.com/repos/ResinCoreAI/ResinCore-Browser/releases/latest`
   - beta: `GET .../releases?per_page=10` (รวม prerelease)
   - ใช้ `resincore-net` บน `rustls`; ตาม redirect; HTTPS เท่านั้น; host allowlist: `api.github.com`, `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`; มีเพดานขนาด response
3. **Asset ต่อ release:** binary ดิบต่อ target `resincore-<target-triple>[.exe]` + `resincore-update.json` (manifest) + `resincore-update.json.sig`
4. **Manifest:** `{"schema":1,"version":"0.1.0","channel":"stable","published_at":"<RFC3339>","assets":{"<target>":{"name":"…","size":N,"sha256":"<hex>"}}}`
5. **ลายเซ็น:** base64 ของลายเซ็น ed25519 บน **byte ของ manifest ตามที่เป็น** ตรวจด้วย `aws-lc-rs` (ตั้งแต่ [ADR 0023](0023-pure-rust-crypto.md): `ed25519-dalek`, ลายเซ็นและ key เดิมใช้ได้ทุก byte) กับ public key ที่ compile เข้า binary (เป็น list เพื่อรองรับการ rotate) · private key อยู่ใน GitHub Actions secret `RESINCORE_UPDATE_SIGNING_KEY` เท่านั้น (PKCS#8, base64) · เครื่องมือ: `cargo xtask keygen`, `cargo xtask sign-manifest` (ใช้ `aws-lc-rs` เช่นกัน — [ADR 0002](0002-tls-rustls-aws-lc-rs.md))
6. **การตรวจฝั่ง client (ต้องผ่านทุกข้อ):** ลายเซ็นถูกต้อง → version ใน manifest **มากกว่า** version ที่รันอยู่อย่างเคร่งครัด → version ใน manifest เท่ากับ tag ของ release → มี asset ของ target ที่รันอยู่ → ขนาดและ SHA-256 ของไฟล์ที่ดาวน์โหลดตรงกับ manifest
7. **ติดตั้ง:** ดาวน์โหลดเป็น temp file ข้าง executable → Windows: rename exe ที่รันอยู่เป็น `<name>.old` แล้วย้ายไฟล์ใหม่เข้าที่ (ลบ `.old` ตอนเริ่มครั้งถัดไป) · Unix: atomic rename ทับ exe · ล้มเหลวขั้นใด = rollback
8. **พฤติกรรม:** ตรวจเบื้องหลังไม่เกิน 1 ครั้งต่อ 24 ชั่วโมง บน background thread, ไม่ block startup/เฟรมแรก · state file อยู่ใน state dir ต่อผู้ใช้ · แจ้งผู้ใช้และให้ผู้ใช้เลือกเวลา apply (ไม่มี silent install) · มีตั้งค่าปิดการตรวจอัตโนมัติ
9. **CI:** workflow บน tag `v*` build ตาม matrix, คำนวณ SHA-256, สร้างและลงนาม manifest, สร้าง GitHub Release พร้อม asset ทั้งหมด
10. **งานอนาคต:** packaging เป็น installer/zip, Windows code signing, macOS notarization

## Consequences

- (+) ไม่มี infrastructure ของเราเอง; แหล่งดาวน์โหลดตรวจสอบได้โดยสาธารณะ
- (+) ความน่าเชื่อถือของ binary ผูกกับ signing key ไม่ใช่กับ GitHub/CDN/TLS: ผู้ที่แก้ release asset ได้แต่ไม่มี key ทำได้อย่างมากคือ **กันไม่ให้อัปเดต** (ดู freeze attack ใน design doc)
- (+) Anti-downgrade: manifest เก่าที่ลงนามถูกต้องถูกปฏิเสธเพราะ version ไม่มากกว่า
- (+) ใช้ HTTP client และ crypto library ชุดเดียวกับทั้งโปรเจกต์ (dogfooding `resincore-net`)
- (−) Signing key เป็น key "online" ใน CI: ผู้ที่ยึด workflow ที่เข้าถึง secret ได้ สามารถลงนามอะไรก็ได้ — ลดด้วย GitHub Environment ที่ต้องอนุมัติ, tag protection, pin action ด้วย SHA ([RISKS #8](../RISKS.md))
- (−) ผูกกับ GitHub: rate limit ของ API แบบไม่ authenticate (60 ครั้ง/ชั่วโมงต่อ IP), ต้องส่ง `User-Agent`, การเปลี่ยน host ของ asset ต้องออก release ใหม่เพื่อแก้ allowlist
- (−) Binary ดิบไม่มี code signing ของ OS: SmartScreen/Gatekeeper เตือนตอนติดตั้งครั้งแรก (ไม่กระทบการอัปเดตตัวเอง)
- (−) อัปเดตตัวเองได้เฉพาะเมื่อโฟลเดอร์ของ executable เขียนได้โดยผู้ใช้ปัจจุบัน
- (−) การตรวจอัปเดตเปิดเผย IP และ version/target ต่อ GitHub — บันทึกไว้ในเอกสารความเป็นส่วนตัว, ปิดได้
- คำถามที่ยังเปิด (ช่อง channel ใน manifest, freeze attack, key แบบ offline, การ spawn process ลูกหลัง apply ฯลฯ) อยู่ท้าย design doc — ADR นี้บันทึกการตัดสินใจตามที่ตกลงแล้ว ไม่ได้เปลี่ยนตามข้อเสนอเหล่านั้น

## Alternatives

- **Server อัปเดตของเราเอง** — ต้องดูแล uptime/ความปลอดภัยของ server; ไม่มีประโยชน์เพิ่มในขนาดปัจจุบัน
- **เชื่อ TLS + GitHub โดยไม่ลงนาม manifest** — บัญชี/asset ถูกยึด = ผู้ใช้ทุกคนถูกยึด
- **TUF เต็มรูปแบบ** (หลายบทบาท, threshold, expiry) — ปลอดภัยกว่าแต่ซับซ้อนเกินสำหรับเฟส 0; การออกแบบปัจจุบัน (manifest ลงนาม + list ของ key) ขยายไปทางนั้นได้
- **ลงนามแต่ละ binary แทน manifest** — ไม่ผูก version/channel/ชุด asset เข้าด้วยกัน, anti-downgrade ทำยากกว่า
- **minisign/sigstore/GPG** — เพิ่ม dependency หรือรูปแบบไฟล์ที่ไม่จำเป็น; ed25519 ดิบผ่าน `aws-lc-rs` เพียงพอและมีอยู่แล้วใน tree
- **Package manager ของ OS อย่างเดียว** (winget, Homebrew, apt) — ดีเป็นช่องทางเสริมภายหลัง แต่ไม่ครอบคลุมผู้ใช้ทุกคนและไม่อยู่ในการควบคุมเรื่องความเร็วของ security patch
- **Silent auto-install** — ปฏิเสธ: ผู้ใช้ต้องรู้และเลือกเวลา
