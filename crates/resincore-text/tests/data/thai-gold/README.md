# Thai segmentation gold set (phase-2 design §11.2, ADR 0018)

Original text written for this repository and segmented by hand by the team. No sentence was
copied from an external corpus, web page or book. The files are under the repository license.

The segmentation was written before the segmenter existed and has not been changed to match its
output. It is one annotator's work and still needs review by a second Thai reader.

## Files

| File | Register |
|---|---|
| `news.txt` | news reports |
| `government.txt` | government notices and official letters |
| `colloquial.txt` | everyday spoken style, chat |
| `names.txt` | proper names: people, places, organisations, brands |
| `mixed.txt` | Thai mixed with English, numbers, dates, emoji |

## Format

- UTF-8, one sentence or short paragraph per line. Lines starting with `#` are comments.
- `|` marks a word boundary. Whitespace is also a boundary on both sides, so `|` is not written
  next to a space.
- Removing every `|` gives the plain text the segmenter sees.

## Conventions

1. Compositional noun + noun or noun + modifier phrases are split (`เรือ|ยาง`, `ภาค|เหนือ`).
2. Lexicalised compounds whose meaning is not the sum of the parts, fixed couplets and bound
   Pali/Sanskrit compounds are one word (`น้ำป่า`, `ช่วยเหลือ`, `ประชาชน`, `สาธารณสุข`,
   `โรงเรียน`, `เดินทาง`, `ทำงาน`).
3. `การ`, `ความ` and `ผู้` are separate words before a verb or adjective (`การ|ศึกษา`,
   `ความ|สุข`, `ผู้|ใช้`), except in compounds with a shifted meaning (`การบ้าน`, `การเมือง`,
   `ความดัน`).
4. `นัก` and `ชาว` are bound prefixes and stay with the next word (`นักข่าว`, `ชาวบ้าน`).
5. A spelled-out number is one word (`สามสิบห้า`, `ร้อยละ`).
6. `ๆ` stays with the word before it (`ดีๆ`). `ฯ` stays with the word before it.
7. Particles are separate words (`นะ`, `ครับ`, `ค่ะ`, `จ้ะ`).
8. A person's given name and surname are separate words. Titles are separate (`นาย|สมชาย`).
   Place names are written as they are used: `กรุงเทพมหานคร` and `เชียงใหม่` are one word each;
   `จังหวัด|เชียงใหม่` is two.
9. Fixed function expressions are one word (`ดังนี้`, `ดังต่อไปนี้`, `ดังกล่าว`, `เป็นต้นไป`,
   `ทั้งนี้`, `นอกจากนี้`, `อย่างไรก็ตาม`).
10. Office titles are one word (`ผู้อำนวยการ`, `ผู้ว่าราชการ`); rule 3 does not split them.

## Measuring

`crates/resincore-text/tests/segment_gold.rs` scores word boundaries that lie strictly inside a
Thai run (Thai letters on both sides). Boundaries at the edge of a Thai run (next to a space,
digit, Latin letter or punctuation) are not scored, because every segmenter gets them right.
