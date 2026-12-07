# ResinCore Browser — ความเสี่ยง 10 อันดับแรก

> โอกาสเกิด (L) และผลกระทบ (I): สูง / กลาง / ต่ำ · เรียงตาม L × I
> ทบทวนทุกครั้งที่ปิดเฟส · ความเสี่ยงที่กลายเป็นจริงให้ย้ายไปเป็น issue พร้อมแผนแก้

| # | ความเสี่ยง | L | I |
|---|---|---|---|
| 1 | ขนาดงานของ engine เองทั้งหมดเกินกำลังทีม | สูง | สูง |
| 2 | ความเข้ากันได้กับเว็บจริงต่ำเป็นเวลานาน | สูง | สูง |
| 3 | เป้า RAM 50/30 MB หลุดเมื่อมี multi-process, JS, GPU | สูง | สูง |
| 4 | ความเร็ว JS แบบไม่มี JIT ไม่พอสำหรับเว็บสมัยใหม่ | สูง | กลาง |
| 5 | เป้า cold start 300 ms หลุดจากปัจจัยนอกการควบคุม | กลาง | สูง |
| 6 | คุณภาพภาษาไทยไม่ถึงระดับ "จุดขาย" | กลาง | สูง |
| 7 | ช่องโหว่ใน sandbox/IPC/`unsafe` หรือ logic bug ของ web security | กลาง | สูง |
| 8 | ช่องทางอัปเดตถูกยึด หรือ signing key รั่ว | ต่ำ | สูง |
| 9 | Supply chain และการพึ่ง crate/บริการภายนอก | กลาง | กลาง |
| 10 | Benchmark ไม่น่าเชื่อถือ ทำให้ regression หลุดหรือ CI fail มั่ว | สูง | กลาง |

---

## 1. ขนาดงานเกินกำลังทีม (L สูง / I สูง)

Engine ของ browser ที่ใช้ได้จริงคือ HTML + CSS + layout + text + JS + DOM API + network ซึ่งโครงการอื่นใช้คนหลักร้อยปี-คน งานที่ประเมินต่ำบ่อยที่สุด: layout (ตาราง, float, fragmentation), DOM API จำนวนมหาศาล, และ JS builtins

**รับมือ:**
- ทุกเฟสจบด้วยของที่รันได้และมีประโยชน์ในตัวเอง (CLI → text browser → reader → browser) โปรเจกต์มีค่าแม้หยุดกลางทาง
- ขับด้วยชุดทดสอบสาธารณะ (urltestdata, html5lib-tests, test262, WPT) แทนการอ่าน spec แล้วเดาว่าครบ — ความคืบหน้าเป็นตัวเลข
- จัดลำดับด้วย "รายการเว็บเป้าหมาย" (เว็บไทย 30 อันดับ) ไม่ใช่ความครบของ spec
- สร้างโค้ดจาก data เมื่อทำได้ (WebIDL → binding, ตาราง Unicode, property CSS)
- รายการ "จงใจไม่ทำ" ใน roadmap และต้องมี ADR ก่อนขยายขอบเขต

## 2. ความเข้ากันได้กับเว็บจริงต่ำ (L สูง / I สูง)

ก่อนเฟส 4 ไม่มี JS เลย หลังเฟส 4 ยังขาด API จำนวนมาก เว็บที่ตรวจ user agent หรือพึ่ง framework หนักจะพัง ผู้ใช้ทั่วไปเลิกใช้หลังเจอหน้าพังไม่กี่ครั้ง

**รับมือ:**
- วางตำแหน่งผลิตภัณฑ์ให้ตรงความจริงในแต่ละเฟส: เฟส 3 = "browser สำหรับอ่าน, เร็วและเบาที่สุด, ไทยสวยที่สุด" ไม่ใช่ตัวแทน browser หลัก
- ปุ่ม "เปิดใน browser ของระบบ" ทุกหน้า + รายงานหน้าที่พังได้ในคลิกเดียว (เก็บในเครื่อง ผู้ใช้เลือกส่ง)
- วัด compat เป็นตัวเลขทุกเฟส (รายการเว็บไทย + WPT) และใช้ตัวเลขนั้นจัดลำดับงาน
- Reader mode เป็นทางรอดสำหรับหน้าที่ layout พัง

## 3. เป้า RAM หลุด (L สูง / I สูง)

ต้นทุนคงที่ต่อ process, driver ของ GPU, heap ของ JS, tile ที่โตตามความละเอียดจอ และ fragmentation ล้วนดันตัวเลขขึ้น เป้า 50 MB รวมทุก process ต่ำกว่า browser หลัก 3–6 เท่า

**รับมือ:**
- Lean process model + raster ด้วย CPU + GPU แบบ lazy ([ADR 0008](decisions/0008-lean-process-model-and-software-first-rendering.md))
- Budget ราย subsystem ใน [ARCHITECTURE §8](ARCHITECTURE.md#8-memory-budget) + counting allocator + gate ใน CI ตั้งแต่เฟส 0
- ทุกอย่าง lazy: JS realm, devtools, extension, font, network config
- Tab lifecycle (freeze/discard) และเพดานจำนวน process
- นิยามการวัดที่ชัด ([ADR 0012](decisions/0012-measurement-definitions.md)) — และพูดตรง ๆ ว่าจอ 4K/GPU mode รายงานแยก
- ถ้าเฟส 3 วัดจริงแล้วเกิน: ลำดับการถอย คือ รวม network เข้า browser process (ประหยัด ~5 MB แลกกับการแยกที่อ่อนลง) → ลด prerender tile → เลิก renderer สำรอง

## 4. JS ไม่มี JIT ช้าเกินไป (L สูง / I กลาง)

Interpreter ที่ดีช้ากว่า JIT 5–30 เท่าบนงานคำนวณหนัก เว็บแอปขนาดใหญ่จะรู้สึกหน่วง

**รับมือ:**
- เทคนิค interpreter ที่ให้ผลมาก: inline cache, quickening, superinstruction, lazy parse, bytecode cache ([ADR 0010](decisions/0010-resincorescript-constraints.md))
- เวลาส่วนใหญ่ของหน้าเว็บทั่วไปอยู่ใน DOM/style/layout ไม่ใช่ JS ล้วน — ทำ binding และ engine ให้เร็วชดเชย
- เป้าเทียบกับ interpreter (โหมดไม่มี JIT ของ engine อื่น) ไม่ใช่กับ JIT
- ทบทวนเรื่อง JIT ด้วยข้อมูลจริงในเฟส 7 — เปิดไว้เป็นทางเลือก ไม่ปิดตาย

## 5. Cold start หลุดจากปัจจัยภายนอก (L กลาง / I สูง)

Antivirus สแกน binary, เวลา present ของ compositor ของ OS, การสร้างหน้าต่าง, และดิสก์ช้า อยู่นอกโค้ดของเรา เฟรมแรกผ่าน `winit` + OS อาจใช้ 40–80 ms โดยที่เราแก้ไม่ได้

**รับมือ:**
- Budget ภายใน 175 ms จากเป้า 300 ms ([ARCHITECTURE §9](ARCHITECTURE.md#9-startup-budget)) เหลือสำรอง 125 ms
- Binary เล็ก, import น้อย, ไม่มี GPU init และ process ลูกก่อนเฟรมแรก
- วัดแยกขั้นด้วย `--bench-startup` เพื่อรู้ว่าเวลาหายที่ไหน
- ถ้า `winit` เป็นคอขวด: สร้างหน้าต่างด้วย FFI ตรงเฉพาะ OS ที่มีปัญหา (ต้องมี ADR)
- Code signing ในเฟส 8 ลดปัญหา reputation ของ antivirus บางส่วน
- นิยาม cold start ไม่นับการรันครั้งแรกหลังติดตั้ง (ที่ถูกสแกน) และระบุเครื่องอ้างอิงเป็น SSD

## 6. คุณภาพภาษาไทยไม่ถึง (L กลาง / I สูง)

ตัดคำด้วย dictionary พลาดกับชื่อเฉพาะ คำใหม่ และคำกำกวม · ฟอนต์ไทยในเครื่องผู้ใช้มีคุณภาพ GPOS ต่างกันมาก · license ของรายการคำอาจใช้ไม่ได้ · ทีมอาจทดสอบด้วยฟอนต์ไม่กี่ตัว

**รับมือ:**
- ชุดทดสอบไทยเป็นของโปรเจกต์เอง (corpus + reftest) รันทุก commit; ตัดกลาง cluster = 0 เป็น gate แข็ง
- TCC เป็นตาข่ายรองรับ: ต่อให้ dictionary พลาด ก็ไม่ตัดกลางตัวอักษร
- Fallback shaper + ฟอนต์ไทยที่ฝังมา
- ตรวจ license ของ dictionary ก่อนเริ่มเฟส 2 และบันทึกใน ADR; เตรียมทางเลือกสำรอง 2 แหล่ง
- User dictionary + เครื่องมือ debug ขอบคำใน devtools + ช่องรายงานการตัดคำผิด
- ตรวจด้วยคน (เจ้าของภาษา) ทุกครั้งที่ปิดเฟสที่แตะ text

## 7. ช่องโหว่ sandbox/IPC/logic (L กลาง / I สูง)

Rust กัน memory corruption ใน engine แต่ไม่กัน: bug ใน `unsafe` ของ FFI, การตั้งค่า sandbox ผิด, IPC ที่ validate ไม่ครบ, logic bug ของ same-origin policy, และ bug ใน dependency ที่มี `unsafe` (`winit`, `wgpu`, และ crypto ของ RustCrypto/dalek ที่ใช้แทน `aws-lc-rs` ตั้งแต่ [ADR 0023](decisions/0023-pure-rust-crypto.md) — ส่วนใหญ่ไม่ผ่าน audit อิสระ)

**รับมือ:**
- `unsafe` จำกัดใน crate ที่ระบุ ([ADR 0011](decisions/0011-dependency-and-unsafe-policy.md)) + review แยก
- IPC: bounded type, state machine, origin lock, bad message = kill, fuzz ต่อ interface
- Escape test รันใน CI ทุก OS; lockdown ล้ม = fail closed
- บังคับ policy ที่ process ที่เชื่อถือได้ ไม่ใช่ที่ renderer
- Security review ภายนอกก่อน 1.0; มีช่องทางรับรายงานช่องโหว่ตั้งแต่ repo เป็นสาธารณะ (`SECURITY.md`)

## 8. ช่องทางอัปเดตถูกยึด / key รั่ว (L ต่ำ / I สูง)

Signing key อยู่ใน GitHub Actions secret: ใครที่แก้ workflow บน branch ที่เข้าถึง secret ได้ หรือยึดบัญชีที่มีสิทธิ์ สามารถลงนาม binary ร้ายแล้วส่งถึงผู้ใช้ทุกคน

**รับมือ:**
- Manifest ลงนาม + anti-downgrade + ตรวจ hash ([ADR 0004](decisions/0004-auto-update-github-releases.md)) กันกรณียึดแค่ CDN/release asset
- เก็บ secret ใน GitHub **Environment** ที่ต้องมีผู้อนุมัติ, จำกัดเฉพาะ workflow ของ tag `v*`, ป้องกัน tag, บังคับ 2FA, pin action ด้วย SHA
- Public key เป็น list → rotate ได้; มีขั้นตอนฉุกเฉินเป็นลายลักษณ์อักษร (ดู design doc)
- ไม่มี silent install: ผู้ใช้เห็น version และเลือกเวลา
- ทางพัฒนา: key หลักแบบ offline ที่รับรอง key ของ CI (คำถามเปิดใน design doc)

## 9. Supply chain และการพึ่งภายนอก (L กลาง / I กลาง)

Crate ที่ถูกยึด, crate ที่เลิกดูแล (`winit`, `wgpu` เปลี่ยน API บ่อย), GitHub เปลี่ยน API/rate limit หรือบัญชีถูกระงับ, ชื่อ `ResinCore Browser` ซ้ำกับเครื่องหมายการค้าอื่น

**รับมือ:**
- Dependency น้อยโดยนโยบาย; `cargo-deny`, `cargo-audit`, lockfile commit, ทบทวน diff ของ dependency ทุกครั้งที่อัปเดต
- ห่อ crate ภายนอกไว้หลัง interface ของเราเอง (windowing, GPU, TLS, codec) ให้เปลี่ยนได้
- Updater: ผูกกับ GitHub ผ่านจุดเดียว, URL ต้นทางเป็นค่าคงที่ที่เปลี่ยนได้ด้วย release ถัดไป (ย้ายแหล่งได้ตราบใดที่ key เดิมยังลงนาม)
- ตรวจชื่อ/เครื่องหมายการค้าก่อนประกาศสาธารณะ (งานของเจ้าของโปรเจกต์)

## 10. Benchmark ไม่น่าเชื่อถือ (L สูง / I กลาง)

Wall-clock บน CI runner แกว่ง 10–30% กฎ "ห้ามถดถอยเกิน 5%" จะ fail แบบสุ่มหรือถูกปิดทิ้ง แล้ว regression จริงก็หลุด

**รับมือ:**
- Gate 3 ชั้น ([ARCHITECTURE §16](ARCHITECTURE.md#16-testing-และ-benchmark)): ตัวชี้วัด deterministic ที่ 5%, budget สัมบูรณ์บน runner, รันจริงบน R1 ก่อนปิด milestone
- Baseline อยู่ใน repo; เปลี่ยนต้องมี PR พร้อมเหตุผล
- เครื่อง R1 จริง 1 เครื่องเป็น self-hosted runner เมื่อถึงเฟส 2 (ถ้าทำได้)
