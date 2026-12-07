# Reviewed reference images

The reftest harness (`crates/resincore-render/tests/reftest.rs`) compares an image case
`name.html` with `images/name.png` only when that image has a row below. Images written by
`RESINCORE_BLESS=1` land in `pending/` (reftests) or `tests/data/pixels-10/pending/` and count as
nothing until a person has looked at them.

To review: open the pending PNG next to the HTML page. Check the layout, the text and, for
pages with Thai, that every mark sits on the right consonant without clipping or overlap (a
Thai reader must do those). If it is right, move the PNG to `images/` and add a row with your
name and the date. If it is wrong, file the problem instead; never review an image to make a
test pass.

## Waiting for review

| Image | What to check | Needs |
|---|---|---|
| `pending/thai-stacked-marks.png` | Tone marks over upper vowels (ปี่ ฟื้น ฝั่ง ปั้น), lower vowels under descenders (ญุ่ ฎีกา ฐู้), SARA AM (น้ำ), ฤๅ, underline under lower vowels | Thai reader |
| `pending/borders-and-lists.png` | Solid border, list markers, underline and line-through; the dashed border and the overline are not drawn in phase 2 | Anyone |
| `tests/data/pixels-10/pending/*.png` | The ten static-10 pages at 1280 px wide, whole page; six are Thai. Not committed (about 20 MB in all): `RESINCORE_BLESS=1 cargo test --release -p resincore-render --test pixels10` writes them, and the pinned hashes in `tests/data/pixels-10/SHA256SUMS` guarantee they are the pixels the test checks | Thai reader for the Thai pages |

## Reviewed

| Image | Reviewer | Date | Notes |
|---|---|---|---|
