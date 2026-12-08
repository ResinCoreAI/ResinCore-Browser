# Design — work package pdf-viewer: เปิดไฟล์ PDF ในแท็บ

> สถานะ: **viewer รุ่นแรก implement แล้ว** (branch `pdf-viewer`) (ต่อจาก `image-documents` และ `static-svg`) · การตัดสินใจหลักบันทึกใน [ADR 0028](../decisions/0028-pdf-viewer.md)
> ไม่เพิ่ม dependency ภายนอก: parser, filter, font program และ rasterizer เป็นโค้ดของเราเอง ใช้ `resincore-inflate` (Flate) และ `resincore-image` (JPEG) ที่มีอยู่

## 1. เป้าหมายและสิ่งที่ไม่ทำ

**เป้าหมาย:** ลิงก์ไปไฟล์ PDF (`Content-Type: application/pdf`) เปิดในแท็บแทนการดาวน์โหลด แสดงทุกหน้าเรียงลงมาให้ scroll ได้ ซูมได้ (Ctrl + `+`/`-`/`0`, Ctrl + ล้อเมาส์) วาดข้อความด้วยฟอนต์ที่ฝังในไฟล์ เส้นและรูปทรง (vector) และรูป JPEG/Flate ได้ถูกต้องพอสำหรับเอกสารทั่วไป (ใบแจ้งหนี้ เอกสารราชการ บทความ LaTeX/Word/Chrome "Save as PDF")

**ทำทั้งหมดใน renderer (sandbox):** byte ของ PDF เป็น input ที่ไม่น่าเชื่อถือเหมือน HTML จึง parse และวาดในกระบวนการ renderer ซึ่งไม่มีสิทธิ์ไฟล์/เครือข่าย (phase-3 design §3) browser แค่ตัดสินว่า `application/pdf` "แสดงได้" (`renderable()`) แล้วส่ง body ให้ renderer เหมือนเอกสารอื่น

**ไม่ทำในงานนี้:** JavaScript ใน PDF (ไม่รันเด็ดขาด), form (AcroForm/XFA) ที่กรอกได้, annotation (วาดเฉพาะ appearance stream ไม่ได้ทำ), ลิงก์ที่คลิกได้, เลือก/คัดลอกข้อความ, ค้นหาในหน้า, outline/bookmark, พิมพ์, PDF ที่เข้ารหัส (แสดงข้อความว่าเปิดไม่ได้), shading (`sh`, pattern แบบ shading) ไม่วาด, transparency group/soft mask, blend mode, Type3 font, Type1 font (ไม่ใช่ CFF), JBIG2/JPX/CCITT image, ICC profile (ใช้จำนวน component เป็น Device*), overprint

## 2. ส่วนประกอบ

| ชั้น | ที่อยู่ | หน้าที่ |
|---|---|---|
| Vector | `crates/resincore-vector` (ใหม่) | ย้ายจาก `resincore-svg`: transform, path + flatten, stroke, scanline rasterizer (nonzero/even-odd, gradient) และเพิ่ม **clip mask** (coverage ต่อพิกเซล) ใช้ร่วมกันระหว่าง SVG และ PDF |
| Parser | `crates/resincore-pdf/src/{lexer,object,xref}.rs` | token และ object ของ PDF (null, bool, number, string, name, array, dict, stream, ref) · xref table, xref stream, object stream, `/Prev` (incremental update) · ถ้า xref เสีย: สแกนหา `N G obj` ทั้งไฟล์สร้างใหม่ (ไฟล์จริงจำนวนมากมี offset ผิด) |
| Filter | `filter.rs` | `FlateDecode` (+ PNG/TIFF predictor), `ASCIIHexDecode`, `ASCII85Decode`, `LZWDecode`, `RunLengthDecode`; `DCTDecode` ส่งต่อให้ `resincore-image` · เพดานขนาดหลัง decode ต่อ stream และรวมต่อเอกสาร |
| Document | `document.rs` | page tree (`/Kids`, `/Count`) พร้อม inheritance ของ `Resources`, `MediaBox`, `CropBox`, `Rotate` · กัน cycle ด้วยชุด ref ที่เยี่ยมแล้ว |
| Content | `content.rs` | interpreter ของ content stream: graphics state (CTM, สี Gray/RGB/CMYK, เส้น), path (`m l c v y h re`), painting (`S s f F f* B B* b b* n`), clip (`W W*`), text (`BT ET Tf Tm Td TD T* Tc Tw Tz TL Ts Tr Tj TJ ' "`), XObject (`Do`: image และ form ซ้อนได้จำกัดชั้น), inline image (`BI ID EI`), `q Q cm gs` (เฉพาะ `LW LC LJ ML CA ca`) |
| Font | `font/{mod,truetype,cff,encoding}.rs` | simple font (TrueType, Type1 ที่ฝังเป็น CFF) และ composite font (Type0 + CIDFontType0/2, `Identity-H/V`, `CIDToGIDMap`, `/W`) · encoding: Standard, WinAnsi, MacRoman, `/Differences` + ชื่อ glyph · glyph outline จาก `FontFile2` (glyf) และ `FontFile3` (CFF/Type1C/CIDFontType0C, Type 2 charstring) · ไม่ฝังหรืออ่านไม่ได้: ใช้ฟอนต์ที่ฝังใน browser ผ่าน `ToUnicode`/ชื่อ glyph/encoding (ความกว้างตาม `/Widths`) |
| Image | `image.rs` | image XObject และ inline image: 1/2/4/8/16 bit, Gray/RGB/CMYK/Indexed/Separation, `/Decode`, image mask (`/ImageMask` วาดด้วยสีปัจจุบัน), `/SMask` และ stencil `/Mask` เป็น alpha · วาดด้วยการแปลงพิกเซลปลายทางกลับเข้าพื้นที่รูป (bilinear; รูปที่ใหญ่กว่าพื้นที่บนจอเกินสองเท่าย่อด้วย box filter ก่อน) |
| Viewer | `crates/resincore-render/src/pdfview.rs` | ทำ PDF ให้เป็นเอกสาร HTML สังเคราะห์ (ดู §3) · วาดหน้าแบบ lazy ตามตำแหน่ง scroll · ซูม |
| Browser | `browser.rs` | `renderable("application/pdf") = true` (ยังดาวน์โหลดเมื่อ `Content-Disposition: attachment`) |

## 3. Viewer: เอกสารสังเคราะห์และการวาดแบบ lazy

แนวเดียวกับ image document (`media.rs`): renderer สร้าง HTML สั้น ๆ ที่มี `<img>` หนึ่งตัวต่อหน้า มี `width`/`height` ตามขนาดหน้า × zoom บนพื้นสีเทาเข้ม · layout, scroll, tile และ frame ใช้ของเดิมทั้งหมด ไม่มีเส้นทางวาดใหม่ใน browser

- รูปของแต่ละหน้าเป็น entry แบบ **local** ใน `ImageState`: `<img src="resincore-pdf-page:N">` จับคู่กับ entry ด้วยข้อความ `src` ตรงตัว (ไม่ resolve เป็น URL และไม่ถูกขอจากเครือข่ายเลย) · host ลงทะเบียนด้วย `Page::add_local_image` ให้ bitmap ด้วย `Page::set_local_image(name, Some(..))` และคืนด้วย `set_local_image(name, None)`
- ก่อนวาดทุก frame (`maybe_frame`) host ดูว่าหน้าไหนอยู่ในช่วง viewport ± หนึ่งหน้าจอ: หน้าที่ยังไม่มี bitmap ถูกวาด (หน้าละครั้งต่อ zoom), หน้าที่ไกลออกไปถูกทิ้ง · bitmap รวมไม่เกิน `MAX_PDF_BITMAP_BYTES` (96 MiB) ทิ้งหน้าที่ไกลที่สุดก่อน
- วาดไม่เกินสองหน้าต่อ frame เพื่อไม่ให้ scroll ค้าง ระหว่างที่ยังมีหน้าค้างวาด host รายงาน `Animating(true)` เพื่อให้ browser ส่ง `BeginFrame` ต่อ หน้าที่ยังไม่ได้วาดแสดงเป็นกล่องขาวขนาดถูกต้อง (layout ไม่ขยับเพราะขนาดมาจาก attribute)
- **Zoom:** ค่าเริ่มเป็น "พอดีความกว้าง" ไม่เกิน 100 % (1 pt = 96/72 CSS px) · Ctrl + `=`/`+`/`-`/`0` และ Ctrl + ล้อเมาส์ ถูกดักที่ host เฉพาะเอกสาร PDF แล้วสร้างเอกสารสังเคราะห์ใหม่ด้วยขนาดใหม่ คงตำแหน่งสัมพัทธ์ของ scroll ไว้ · ช่วง 25 %–400 %
- ชื่อแท็บ: `/Title` ใน `/Info` ถ้ามี ไม่เช่นนั้นชื่อไฟล์
- PDF ที่เปิดไม่ได้ (เสีย, เข้ารหัส, เกินเพดาน) แสดงหน้าข้อความสั้น ๆ พร้อมเหตุผลแทน (ยังดาวน์โหลดได้จากเมนูเดิม)

เหตุผลที่ไม่วาดทุกหน้าตอนโหลด: หน้า A4 ที่ 100 % คือ 794 × 1123 × 4 ≈ 3.6 MB เอกสาร 300 หน้าจะเกินงบหน่วยความจำของแท็บหลายเท่า และการวาดทุกหน้าทำให้หน้าแรกขึ้นช้า

## 4. เพดานและความปลอดภัย

ทุกเพดานอยู่ใน `resincore_pdf::Limits` (ค่าทดสอบ fuzz เล็กกว่ามาก):

| เพดาน | ค่า | กันอะไร |
|---|---|---|
| ขนาดไฟล์ | 32 MiB (เท่า `MAX_DOCUMENT_BYTES`) | หน่วยความจำ |
| จำนวน object ใน xref | 1,000,000 | ตาราง xref ปลอม |
| ความลึกของ array/dict ซ้อน | 64 | stack overflow ใน parser (parser ทำงานแบบ loop ไม่ recursive เกินชั้นนี้) |
| ขนาดหลัง decode ต่อ stream / รวม | 64 MiB / 256 MiB | decompression bomb (inflate รู้เพดานก่อนเขียน) |
| ความยาว ref chain / object stream ซ้อน | 32 / ไม่ซ้อน | ref วน, object stream ใน object stream |
| จำนวนหน้า | 10,000 | page tree ปลอม |
| operator ต่อหน้า | 2,000,000 | content stream ที่วนยาว |
| form XObject ซ้อน | 12 ชั้น (กัน ref วนด้วย stack) | recursion |
| พิกเซลของรูปต่อรูป | 64 Mpx | รูปปลอมขนาดใหญ่ |
| งานของ rasterizer ต่อหน้า | 400M หน่วย | path ที่ซับซ้อนเกิน |
| ขนาด bitmap ของหน้า | ด้านละ ≤ 8192, ≤ 32 Mpx | ซูมมากบนหน้าใหญ่ (ลด scale อัตโนมัติ) |
| glyph ที่ cache ต่อฟอนต์ | 4,096 | หน่วยความจำ |
| CFF: ความลึก subroutine / stack / hint | 10 / 48 / ข้าม hint | charstring ปลอม |

ไม่มี `unsafe` · ทุก parser มี fuzz target ใน CI matrix: `pdf_parse` (lexer/object/xref/filter และ page tree), `pdf_render` (วาดสองหน้าแรกที่ขนาดเล็ก), `pdf_font` (TrueType/CFF outline จาก byte ดิบ)

ไม่มีส่วนใดของ PDF ที่ทำให้ renderer ติดต่อภายนอก: ไม่มี external stream (`/F`), ไม่มี URI action, ไม่มี JavaScript, ไม่มี embedded file

## 5. ความถูกต้องและการทดสอบ

สิ่งที่รุ่นแรกยังไม่วาด (ตรงกับ §1 และ §6): shading (`sh` และ pattern แบบ shading) กับ tiling pattern ไม่วาดอะไร, dash ของเส้นวาดเป็นเส้นทึบ, ฟอนต์ Type1 ที่ไม่ใช่ CFF และฟอนต์ที่อ่านไม่ได้ใช้ฟอนต์ของ browser แทน, Type3 ขยับระยะแต่ไม่วาด glyph, CMap ของ Type0 ที่ไม่ใช่ `Identity-H/V` อ่านเป็นรหัสสองไบต์, การเขียนแนวตั้งวาดเป็นแนวนอน, `Tr` แบบ clip ไม่ clip

- unit test ต่อส่วน (lexer, xref ทั้งสามแบบ, filter + predictor, encoding, TrueType/CFF outline, image ทุก bit depth)
- PDF ทดสอบสร้างในโค้ด test (ไม่ vendor ไฟล์จากภายนอก): ข้อความด้วยฟอนต์ TrueType ที่ฝัง (สร้างจากฟอนต์ทดสอบที่มีใน repo), path, สี, รูป Flate, clip, form XObject, xref stream + object stream, หน้า rotate
- ตรวจพิกเซลของหน้าที่วาด (ไม่ใช่ golden image ทั้งหน้า) และ test ของ viewer: เปิด PDF ผ่าน host ได้หน้าตามจำนวน, วาดเฉพาะที่มองเห็น, ซูมแล้วขนาดเปลี่ยน, ไฟล์เสียแสดงข้อความ

## 6. งานต่อ

1. เลือก/คัดลอกข้อความและค้นหา (Ctrl+F) — ต้องเก็บตำแหน่ง glyph + Unicode ต่อหน้า
2. ลิงก์ (`/Annots` `/Link` ที่เป็น URI หรือปลายทางในเอกสาร) และ outline
3. Type1 (FontFile), Type3, shading/pattern, soft mask และ transparency group
4. วาดที่ความละเอียดของจอ (device scale) แทน CSS px
5. แถบเครื่องมือ (หน้าที่ / ทั้งหมด, ปุ่มซูม) วาดโดย shell
