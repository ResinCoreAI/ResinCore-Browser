# 0030 — I/O model ของเครือข่ายเมื่อมี HTTP/2 และ WebSocket: blocking ต่อไป + thread อ่าน 1 ตัวต่อ connection + แกน sans-IO

- **Status:** Accepted
- **Date:** 2026-12-08
- **Deciders:** ResinCore core team
- **เกี่ยวข้อง:** ทบทวน [ADR 0003](0003-blocking-networking-phase-0.md) ตามจุดทบทวนข้อ 5 · TLS ตาม [ADR 0002](0002-tls-rustls-aws-lc-rs.md) · dependency ตาม [ADR 0011](0011-dependency-and-unsafe-policy.md) · ROADMAP M5.2

## Context

ADR 0003 เลือก blocking `std::net` + 1 thread ต่อ request และนัดทบทวนเมื่อเริ่ม HTTP/2 เพราะ HTTP/2 ส่งหลาย stream บน connection เดียว: thread ที่ส่ง request ไม่ได้เป็นเจ้าของ socket อีกต่อไป และ frame ของ stream หนึ่งอาจมาถึงตอนที่ thread อื่นกำลังรออยู่ WebSocket (M5.2 เช่นกัน) มีปัญหาเดียวกัน: ฝั่ง JS ต้องส่งข้อความได้ระหว่างที่อีกฝั่งรอรับ

สิ่งที่มีอยู่แล้ว (เฟส 3):

- `NetService` มี worker thread จำนวนจำกัด (≤ 6 ต่อ host, รวม ≤ 32) แต่ละตัวเรียก `Client::send` แบบ blocking
- parser HTTP/1.1 เป็น sans-IO, API สาธารณะไม่เปิดเผย type ของ `std::net` (ADR 0003 ข้อ 3–4)
- `rustls` เองเป็น sans-IO (`read_tls`/`write_tls`/`process_new_packets`) ไม่ผูกกับ runtime ใด

ภาระงานจริงของ browser หนึ่งหน้า: connection HTTP/2 ส่วนใหญ่ 1 ตัวต่อ origin, หน้าหนึ่งมี origin ไม่กี่สิบ, WebSocket ไม่กี่ตัว ตัวเลขนี้ไม่ใช่ระดับ server ที่ต้องถือ socket หลักหมื่น

## Decision

1. **ยังไม่มี async runtime และยังไม่มี event loop บน readiness API** — `resincore-net` ยังเป็น blocking I/O ของ `std` + `rustls` แบบเดิม ไม่เพิ่ม dependency
2. **แกน protocol เป็น sans-IO ทั้งหมด** (ขยายข้อ 3 ของ ADR 0003):
   - `h2::frame` (codec), `h2::hpack` (decoder/encoder), `h2::Connection` (state machine ของ client: stream, flow control, settings, GOAWAY, เพดานทุกตัว) รับ byte เข้าทาง `receive(&[u8])` และให้ byte ออกทาง `take_output()`
   - `ws` codec (frame parser, ตัวประกอบข้อความ, handshake) ก็เป็น sans-IO เช่นกัน
   - ผลคือทดสอบแบบ h2spec และ fuzz ได้ตรง ๆ โดยไม่มี socket และย้าย I/O model ภายหลังได้โดยไม่แตะแกน
3. **Driver แบบ blocking: thread อ่าน 1 ตัวต่อ connection ที่ต้องอ่านพร้อมเขียน**
   - Transport แบ่งเป็นฝั่งอ่าน (TCP socket ที่ `try_clone` แล้ว) กับฝั่งเขียน ใช้ `rustls::ClientConnection` ร่วมกันใต้ `Mutex` · ฝั่งอ่านไม่ถือ lock ระหว่าง `read` ที่ block · ลำดับ lock ตายตัว (state ของ protocol → TLS → socket เขียน) จึงไม่มี deadlock จาก lock
   - HTTP/2: connection ละ 1 thread อ่าน (ชื่อ `resincore-h2`, stack 256 KiB) ป้อน byte เข้า `h2::Connection` แล้ว `notify_all` บน `Condvar` · worker ของ `NetService` ที่ส่ง request เขียน HEADERS/DATA เองใต้ lock แล้วรอ stream ของตนบน `Condvar` พร้อม timeout ของ `Client` · request ทั้งหมดไป origin เดียวกันใช้ connection เดียว (multiplex) · ปิด connection เมื่อ handle สุดท้ายถูก drop หรือว่างเกิน idle timeout ของ pool
   - WebSocket: ไม่มี thread ของตัวเอง ผู้เรียก `recv` เป็นคนอ่าน (thread ของผู้เรียก) ส่วน `send` เรียกได้จาก thread อื่นพร้อมกัน
4. **ALPN:** TLS เสนอ `h2`, `http/1.1` · handshake ทำให้เสร็จตอน connect เพื่อรู้ผล ALPN · ได้ `h2` → HTTP/2, อย่างอื่น → HTTP/1.1 เส้นทางเดิม · HTTP/2 เฉพาะบน TLS (ไม่มี h2c / prior knowledge เหมือน browser ทั่วไป) · server ตอบ `HTTP_1_1_REQUIRED` → จำ origin นั้นไว้ใน `Client` แล้วส่งซ้ำผ่าน HTTP/1.1 · `Client::http2(false)` ปิดได้ · WebSocket เสนอ `http/1.1` เท่านั้น (RFC 8441 ไว้ทีหลัง)
5. **เพดานแข็ง** (ทั้งหมดตรวจก่อน buffer): frame ≤ 16 KiB (ไม่เพิ่ม `SETTINGS_MAX_FRAME_SIZE`) · header list ≤ `Limits::max_head_bytes` และจำนวน field ≤ `Limits::max_headers` (ทั้ง HPACK decode และขนาด header block ระหว่างต่อ CONTINUATION) · dynamic table ≤ 4096 · stream ที่เปิดพร้อมกัน ≤ 100 (หรือค่าของ server ถ้าน้อยกว่า) · receive window 1 MiB ต่อ stream / 8 MiB ต่อ connection และคืน window เมื่อผู้เรียกรับข้อมูลไปแล้วเท่านั้น (memory ต่อ connection จึงมีเพดาน) · frame เปล่าตลอดอายุ connection ≤ 1024 · output ที่ค้างส่ง ≤ 1 MiB (กัน PING/SETTINGS flood) · server push ปิด · WebSocket: frame ≤ 16 MiB, ข้อความ ≤ 64 MiB (ปรับได้), control frame ≤ 125 byte

## ตัวเลข

- thread: เดิม 1 ต่อ request ที่กำลังวิ่ง (≤ 32) · ใหม่เพิ่ม 1 ต่อ connection HTTP/2 ที่เปิดอยู่ (หน้าทั่วไป: origin ไม่กี่สิบ → thread ไม่กี่สิบ, stack จองที่ 256 KiB แต่ commit จริงตามที่ใช้) · WebSocket ไม่เพิ่ม thread
- connection: HTTP/1.1 ≤ 6 ต่อ host · HTTP/2 1 ต่อ origin ลด TLS handshake ของหน้า 100 resource จากหลายตัวเหลือ 1
- memory ข้อมูลที่รับแล้วแต่ยังไม่ถูกอ่าน: ≤ 8 MiB ต่อ connection HTTP/2 (window ของ connection)
- latency ส่ง request ใหม่บน connection เดิม: ไม่มีการ poll — เขียนลง socket ทันทีใน thread ของผู้เรียก

## Consequences

- (+) ไม่มีต้นทุน startup/RAM ของ runtime, ไม่เพิ่ม dependency, debug ด้วย stack trace ปกติ
- (+) HTTP/2 ได้ multiplexing จริง: worker หลายตัวใช้ connection เดียวพร้อมกัน
- (+) แกน sans-IO ทำให้ชุดทดสอบ h2spec-style และ fuzz target (`h2_frame`, `hpack_decode`, `h2_conn`, `ws_frame`) ทำงานโดยไม่มี socket
- (−) การเขียนลง socket เกิดขณะถือ lock ของ connection: ถ้า peer ไม่อ่านเลย ผู้เขียนค้างจนถึง write timeout (30 วินาที) — flow control ของ HTTP/2 จำกัดสิ่งที่เราส่งได้อยู่แล้ว และ request body ของ browser เล็ก จึงยอมรับในตอนนี้
- (−) thread ต่อ connection ไม่ scale ถึงระดับ socket หลักพัน
- (−) ยกเลิก request = `RST_STREAM` ผ่าน `Connection::cancel` ได้ทันที แต่ thread ที่ block อยู่ใน `recv` ของ WebSocket ตื่นได้ด้วยการ `shutdown` socket เท่านั้น

## จุดทบทวน

ย้ายไป event loop ของเราเองบน readiness/completion API ของ OS (epoll/kqueue/IOCP ผ่าน `libc`/`windows-sys` ที่อยู่ใน tree แล้ว) เมื่อข้อใดข้อหนึ่งจริง: network process ถือ connection ที่ต้องอ่านค้างไว้ > 64 ตัวเป็นปกติ · มี HTTP/3/QUIC (UDP ต้องการ loop ของตัวเองอยู่แล้ว) · วัดได้ว่า thread ต่อ connection เป็นต้นทุนหลักของ RAM ใน network process เมื่อถึงตอนนั้นแกน sans-IO ย้ายไปทั้งก้อน เปลี่ยนแค่ driver

## Alternatives

- **`tokio` + `h2`/`hyper`** — ปัดตกด้วยเหตุผลเดิมของ ADR 0003 (startup/RAM/dependency) และ HTTP เป็นส่วนที่โปรเจกต์เขียนเอง
- **event loop ของเราเองตอนนี้ (mio หรือ epoll/kqueue/IOCP ตรง ๆ)** — ได้ thread น้อยที่สุด แต่ IOCP บน Windows เป็นงานใหญ่ (`unsafe` ที่ OS edge, ADR 0011) ขณะที่ภาระงานจริงไม่กี่สิบ connection ยังไม่ต้องการ · แกน sans-IO ทำให้ย้ายทีหลังได้ถูก
- **thread อ่านโดย poll ด้วย read timeout สั้น ๆ (เช่น 10 ms) ใน thread เดียวที่ทั้งอ่านและเขียน** — ง่ายกว่าเรื่อง lock แต่เพิ่ม latency ให้ทุก request ใหม่และปลุก CPU ตลอดเวลาที่ connection เปิด
- **ไม่ multiplex: 1 stream ต่อ connection HTTP/2** — ใช้โค้ด blocking เดิมได้ แต่ทิ้งประโยชน์หลักของ HTTP/2 (TLS handshake เดียว, HPACK ข้าม request)
