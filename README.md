# Patina

**Patina** คือเว็บเบราว์เซอร์ที่เขียนด้วย Rust ตั้งแต่ศูนย์ ทั้ง HTML, CSS, layout, paint, DOM และ JavaScript engine เป็นของเราเอง
ไม่ใช้ Servo, WebKit, Blink, Gecko, V8, SpiderMonkey, QuickJS หรือ webview ใด ๆ

*Patina is a from-scratch web browser written in Rust: its own HTML/CSS/layout/paint/DOM and JavaScript engine, with no third-party browser engine or webview.*

## เป้าหมายที่ห้ามละเมิด

| | เป้าหมาย |
|---|---|
| ⚡ เปิดเร็ว | cold start < 300 ms, warm start < 100 ms |
| 🪶 แรมน้อย | แท็บเปล่า < 50 MB รวมทุก process, หน้า static < 30 MB/แท็บ |
| 🔒 ปลอดภัย | memory-safe, แยก process, sandbox renderer, fuzz ทุก parser |
| 🇹🇭 ภาษาไทยดีเยี่ยม | ตัดคำ, วางสระ/วรรณยุกต์, line breaking ถูกต้อง |

## สถานะ: เฟส 0 (Foundation)

| ส่วน | สถานะ |
|---|---|
| `patina-url` | WHATWG URL parser เขียนเอง ไม่มี dependency · ผ่าน WPT `urltestdata.json` 915/915 · รองรับ domain ไทย (IDNA แบบลดรูป) |
| `patina-net` | HTTP/1.1 client บน rustls (TLS 1.3, post-quantum key exchange `X25519MLKEM768`) · chunked, redirect, เพดานขนาดทุกจุด |
| `patina-update` | อัปเดตตัวเองจาก GitHub Releases · manifest ลงลายเซ็น ed25519 · ตรวจ SHA-256 · กันดาวน์เกรด · ทดสอบ binary ใหม่ก่อนสลับ |
| `patina` CLI | `patina fetch <url>`, `patina update check/apply` |

ผลวัดล่าสุด (Windows, release build): `patina --version` median **16 ms**, binary **2.6 MB**

แผนทั้งหมดอยู่ใน [docs/ROADMAP.md](docs/ROADMAP.md)

## Build และใช้งาน

ต้องมี Rust stable (1.85+) และ C compiler (สำหรับ `aws-lc-rs`; บน Windows ใช้ MSVC Build Tools)

```sh
cargo build --release
./target/release/patina fetch https://example.com/
./target/release/patina fetch -i https://example.com/ -o page.html
./target/release/patina update check
./target/release/patina update apply
```

ตรวจทั้งชุดบนเครื่องก่อน push หรือออก release (fmt, clippy, test, cargo-deny, fuzz targets, release build, startup และขนาด binary):

```sh
cargo xtask ci
```

GitHub CI (`.github/workflows/ci.yml`) ไม่รันอัตโนมัติเพื่อประหยัดค่า Actions ใช้กด *Run workflow* เองเมื่อต้องการตรวจบน Linux/macOS หรือรัน fuzz

## ระบบอัปเดต

Patina ตรวจและติดตั้งเวอร์ชันใหม่จาก [GitHub Releases](https://github.com/ResinCoreAI/ResinCore-Browser/releases) ของ repo นี้
GitHub และเครือข่ายถือเป็นช่องทางที่ไม่ไว้ใจ ติดตั้งได้ก็ต่อเมื่อ:

1. `patina-update.json` มีลายเซ็น ed25519 ที่ถูกต้องจาก key ที่ฝังไว้ใน binary
2. เวอร์ชันใน manifest ตรงกับ tag และใหม่กว่าที่รันอยู่ (ห้ามดาวน์เกรด)
3. ไฟล์ที่ดาวน์โหลดมีขนาดและ SHA-256 ตรงกับ manifest
4. binary ใหม่รัน `--version` ได้จริงบนเครื่องนั้นก่อนสลับ

ไม่มีการติดตั้งเงียบ ผู้ใช้เป็นคนสั่ง `apply` เสมอ ออก release ได้โดย push tag `vX.Y.Z` (หรือ `vX.Y.Z-beta.N` สำหรับช่อง beta) แล้ว CI จะ build, ลงลายเซ็น และเผยแพร่ให้เอง
รายละเอียดอยู่ใน [docs/design/auto-update.md](docs/design/auto-update.md)

## เอกสาร

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — สถาปัตยกรรม
- [docs/ROADMAP.md](docs/ROADMAP.md) — เฟสและเกณฑ์ผ่าน
- [docs/FEATURES.md](docs/FEATURES.md) — รายการฟีเจอร์ตามลำดับความสำคัญ
- [docs/RISKS.md](docs/RISKS.md) — ความเสี่ยง 10 อันดับแรก
- [docs/decisions/](docs/decisions/) — ADR

## License

[GNU Affero General Public License v3.0](LICENSE) (`AGPL-3.0-only`)
Copyright © 2026 Mrgunshi Studio
