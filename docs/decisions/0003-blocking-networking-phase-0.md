# 0003 — เครือข่ายเฟส 0: blocking `std::net` + 1 thread ต่อ request, ไม่มี async runtime

- **Status:** Accepted (ทบทวนแล้วเมื่อเริ่ม HTTP/2: ขยายโดย [ADR 0030](0030-network-io-model.md))
- **Date:** 2026-12-06
- **Deciders:** ResinCore core team

## Context

เฟส 0 ต้องการ HTTP/1.1 client สำหรับ `resincore fetch` และ `resincore-update` งานคือ request ทีละไม่กี่ตัว ไม่มี multiplexing ทางเลือกหลักคือใช้ async runtime (`tokio`) หรือ blocking I/O ของ `std`

ข้อพิจารณาตาม non-negotiables:

- **Startup:** async runtime ต้องสร้าง reactor + thread pool ก่อนใช้ และเพิ่มโค้ดที่ต้อง page-in
- **RAM:** runtime + thread pool มีต้นทุนคงที่ต่อ process ซึ่งคูณด้วยจำนวน process
- **ขนาด binary/เวลา build:** `tokio` + ecosystem (`hyper`, `h2`, `tower`) เพิ่ม dependency หลายสิบตัว และ `hyper`/`h2` ทับซ้อนกับสิ่งที่เราต้องเขียนเองอยู่แล้ว (HTTP เป็นส่วนของ `resincore-net`)
- **Supply chain:** dependency น้อย = พื้นที่ตรวจน้อย

## Decision

1. เฟส 0–4: `resincore-net` ใช้ `std::net::TcpStream` แบบ blocking + `rustls::StreamOwned` · 1 request = 1 thread ของผู้เรียก (หรือ thread ที่ผู้เรียก spawn เอง) · ไม่มี async runtime ใน workspace
2. Timeout ทุกขั้นใช้ `connect_timeout`, `set_read_timeout`, `set_write_timeout` + deadline รวมของ request
3. **Parser เป็น sans-IO:** การ parse status line/header/chunked เป็น state machine บน `&[u8]` ที่ไม่รู้จัก socket → ย้าย I/O model ได้โดยไม่แตะ parser และ fuzz ได้ตรง ๆ
4. API สาธารณะของ `resincore-net` ต้องไม่เปิดเผยว่าข้างใต้เป็น blocking thread (ไม่คืน type ของ `std::net`) เพื่อให้เปลี่ยนภายในได้
5. จุดทบทวน: เมื่อเริ่ม HTTP/2 (multiplexing หลาย stream ต่อ connection ทำให้ thread ต่อ request ไม่เหมาะ) — ทิศทางที่คาด: event loop ของเราเองบน readiness API ของ OS ใน network process (ไม่ใช่ async runtime ทั่วไป) ตัดสินด้วย ADR ใหม่พร้อมตัวเลข

## Consequences

- (+) ไม่มีต้นทุน startup/RAM จาก runtime; binary เล็ก; dependency tree ของ `resincore-net` คือ `rustls` + `webpki-roots` + `resincore-url`
- (+) โค้ดตรงไปตรงมา, stack trace อ่านง่าย, debug ง่าย
- (−) Thread ต่อ request ไม่ scale กับหน้าเว็บที่มี resource หลักร้อย: เฟส 3 ต้องมี thread pool ที่มีเพดาน (เช่น 6 connection ต่อ host, รวม ≤ 32 thread) และ stack size ที่ตั้งเล็ก (256 KiB) ใน network process
- (−) ยกเลิก request ที่ค้างใน `read` ทำได้ผ่าน timeout หรือ `shutdown` socket จาก thread อื่น — ต้องออกแบบ cancellation ให้ชัดในเฟส 3
- (−) DNS ผ่าน `ToSocketAddrs` (`getaddrinfo`) block และไม่มี timeout ของตัวเอง — เฟส 0 ยอมรับ, เฟส 3 ย้าย DNS ไป thread เฉพาะพร้อม cache
- (−) จะมีงานเขียน I/O layer ใหม่ที่เฟส 5 — ลดผลกระทบด้วยข้อ 3 และ 4

## Alternatives

- **`tokio` + `hyper`** — เร็วที่สุดในการได้ของใช้ แต่ `hyper`/`h2` คือส่วน HTTP ที่โปรเจกต์ตั้งใจเขียนเอง และต้นทุน startup/RAM/dependency ขัดกับเป้า
- **`tokio` อย่างเดียว (เขียน HTTP เองบน async)** — ยังจ่ายต้นทุน runtime โดยที่เฟส 0 ไม่ได้ประโยชน์จาก concurrency
- **`mio` ตั้งแต่ตอนนี้** — เป็นทิศทางที่น่าจะใช้ในเฟส 5 แต่เฟส 0 ไม่มี workload ที่ต้องการ และจะตรึงการออกแบบก่อนเข้าใจความต้องการของ HTTP/2
- **`ureq`/`minreq` หรือ HTTP client สำเร็จรูป** — ขัดกับเป้าที่ `resincore-net` เป็นของเราเอง และควบคุมเพดาน/นโยบายได้ไม่ละเอียดพอสำหรับ updater
