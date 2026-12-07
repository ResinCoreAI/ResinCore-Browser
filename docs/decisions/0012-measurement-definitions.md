# 0012 — นิยามการวัด startup และ RAM

- **Status:** Proposed — ต้องการการยืนยันจาก Mrgunshi (เป็นการตีความ non-negotiable ข้อ 2 และ 3)
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team, Mrgunshi

## Context

แผนแม่บทกำหนด: cold start < 300 ms, warm start < 100 ms, แท็บเปล่า < 50 MB รวมทุก process, หน้า static < 30 MB/แท็บ แต่ไม่ได้นิยามว่า เริ่ม/หยุดนับเวลาตรงไหน, "cold" คืออะไร, "MB" วัดด้วยตัวชี้วัดใด, บนเครื่องและขนาดหน้าต่างใด ตัวเลขเดียวกันต่างกันได้หลายเท่าตามนิยาม ถ้าไม่ตรึง จะตัดสินไม่ได้ว่าเฟสใด "ผ่าน"

## Decision (ข้อเสนอ)

### เครื่องอ้างอิง

- **R1 (ทางการ):** x86-64 4 core / 8 thread ระดับ laptop ปี 2019 (เทียบเท่า Core i5-8250U), RAM 8 GB, SSD, Windows 11 ที่อัปเดตล่าสุด, antivirus ในตัวของ OS เปิด, ไฟเสียบ
- **R2 (CI):** GitHub Actions runner มาตรฐานของแต่ละ OS — ใช้จับ regression, ไม่ใช้ตัดสินเป้า
- ผล Linux/macOS บนเครื่องระดับเดียวกันรายงานประกอบ; เป้าทางการผูกกับ R1

### Startup

- **เริ่มนับ:** เวลาที่ OS สร้าง process (process creation time ที่ OS บันทึก ไม่ใช่เวลาเข้า `main`)
- **หยุดนับ:** เฟรมแรกของ UI shell ถูก present สำเร็จ โดยเฟรมนั้นต้องมี tab strip + address bar ครบและรับ keyboard input ได้ (ไม่ใช่หน้าต่างเปล่า)
- **Cold:** รันครั้งแรกหลัง reboot + รอระบบนิ่ง 60 วินาที; binary ไม่อยู่ใน page cache · **ไม่นับ** การรันครั้งแรกหลังติดตั้ง/อัปเดต (antivirus สแกนไฟล์ใหม่)
- **Warm:** รันครั้งที่ 2 เป็นต้นไป โดยไม่มี process ของ ResinCore Browser ค้าง
- **สถิติ:** median ของ 10 รอบ (cold: 5 รอบ) และรายงาน p90
- **Profile:** profile ที่มี history 10,000 รายการ, bookmark 500, session 20 แท็บ (เพื่อพิสูจน์ว่า startup ไม่ขึ้นกับขนาด profile) — และ profile เปล่า
- เฟส 0–1 (ยังไม่มีหน้าต่าง): ใช้ตัวแทน `resincore --version` (process creation → exit)

### RAM

- **ตัวชี้วัด:** ผลรวมหน่วยความจำ private ของ **ทุก process** ของ ResinCore Browser โดย shared memory ที่เราสร้างเอง (tile, buffer) นับครั้งเดียว และไม่นับ page แบบ file-backed ที่แชร์ได้ (โค้ดของ binary, ฟอนต์ที่ map)
  - Windows: Private Working Set ของแต่ละ process + ขนาด section ที่ map (นับครั้งเดียว)
  - Linux: ผลรวม PSS
  - macOS: ผลรวม `phys_footprint`
- **เวลาที่วัด:** หลังโหลดเสร็จ + idle 10 วินาที
- **หน้าต่างอ้างอิง:** 1280×800 logical pixel ที่ scale 1.0 (1x)
- **"แท็บเปล่า":** วัด 2 กรณี — หน้า New Tab ของ shell และ `about:blank` ใน renderer — ทั้งคู่ต้อง < 50 MB · นับ renderer สำรองและ network process ด้วย
- **"หน้า static":** ส่วนของ renderer ที่ถือแท็บนั้น (private + tile ของมัน) เฉลี่ยบนชุด **static-10** (หน้าบทความที่บันทึกใน repo: ไทย 6, อังกฤษ 4, ไม่มี script) และไม่มีหน้าใดเกิน 36 MB
- **โหมด:** เป้าผูกกับ **lean mode** ([ADR 0008](0008-lean-process-model-and-software-first-rendering.md)) · ค่าที่ความละเอียดอื่น (1920×1080 @1x, 4K @2x) และ GPU mode ถูกวัดและรายงานทุก release แต่ไม่เป็น gate

### Gate

ตาม [ARCHITECTURE §16](../ARCHITECTURE.md#16-testing-และ-benchmark): deterministic +5%, budget สัมบูรณ์บน R2, ผลจริงบน R1 ก่อนปิด milestone

## Consequences

- (+) "ผ่าน/ไม่ผ่าน" ตัดสินได้และทำซ้ำได้
- (+) วัดสิ่งที่ผู้ใช้รู้สึกจริง (เห็น UI ที่ใช้ได้) ไม่ใช่ตัวเลขที่โกงได้ด้วยหน้าต่างเปล่า
- (−) **เป็นการตีความที่ผ่อนกว่าการอ่านตามตัวอักษรในบางจุด:** ผูกกับขนาดหน้าต่างอ้างอิง, lean mode, ไม่นับ page ที่แชร์, ไม่นับการรันครั้งแรกหลังติดตั้ง — จึงต้องให้เจ้าของโปรเจกต์ยืนยัน
- (−) ผู้ใช้บนจอ 4K หรือเครื่องที่ช้ากว่า R1 จะเห็นตัวเลขสูงกว่าที่ประกาศ — เอกสารสาธารณะต้องระบุเงื่อนไขการวัดคู่กับตัวเลขเสมอ
- (−) ต้องมีเครื่อง R1 จริงและขั้นตอนรันด้วยมือ (หรือ self-hosted runner)

## Alternatives

- **วัดถึง "หน้าเว็บแรกโหลดเสร็จ"** — ขึ้นกับเครือข่ายและหน้าเว็บ; ใช้เป็นตัวชี้วัดรอง (เป้า < 500 ms ถึงพร้อมรับ URL)
- **RSS/Working Set รวม (นับ page ที่แชร์ซ้ำ)** — ลงโทษ multi-process เกินจริงเพราะนับโค้ด binary เดียวกันหลายรอบ
- **ไม่ผูกขนาดหน้าต่าง** — ตัวเลขขึ้นกับจอของผู้วัด; ที่ 4K เป้าเป็นไปไม่ได้ทางกายภาพใน lean mode (buffer เต็มจอ 1 ผืน = 33 MB)
- **ใช้ runner ของ CI เป็นเครื่องทางการ** — สเปกเปลี่ยนโดยไม่แจ้งและ noise สูง
