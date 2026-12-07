# static-10

The ten article pages that phase 1 measures and renders (design: `docs/design/phase-1.md` §11.5,
definition: `docs/decisions/0012-measurement-definitions.md`). Six pages are Thai and four are
English; none has runnable script. Markup and text are hand-written; see `LICENSE.md`.

| File | Bytes on disk | What it exercises |
|---|---|---|
| `th-news.html` | UTF-8, `<meta charset>` | `header`/`nav`/`article`/`aside`/`footer`, `figure` + `img alt`, long link lists, Thai IRIs in `href` |
| `th-gov-874.html` | windows-874, `<meta http-equiv … charset=TIS-620>`, CRLF | table layout, `<FONT>`, `<CENTER>`, `<MARQUEE>`, unquoted attributes, uppercase tags, Thai digits |
| `th-wiki.html` | UTF-8 with BOM, no meta | nested-list TOC, infobox table, footnotes, dense inline links, numeric and named character references |
| `th-literature.html` | UTF-8, no BOM, no meta | verse with `<br>`, `blockquote`, long paragraphs with almost no spaces |
| `th-blog-874-nometa.html` | windows-874, no meta, no BOM | tag soup: unclosed tags, misnested formatting, foster parenting, nested `<p>`, XHTML doctype (limited quirks) |
| `th-docs.html` | UTF-8 | `h1`–`h6`, `pre`/`code` (with tabs), `dl`, `details`, data tables, `kbd`/`samp`/`var` |
| `en-article.html` | UTF-8 | long paragraphs, `q`, `sup` footnotes, `<style>`, `<script type="application/ld+json">` |
| `en-reference.html` | UTF-8 | `caption`, `thead`/`tbody`/`tfoot`, `colspan`/`rowspan`, a table wider than 80 columns, a nested table |
| `en-legacy-1252.html` | windows-1252, no DOCTYPE (quirks), CRLF | 1999-style layout tables, `<FONT>`, `<BR>` runs, entities without `;`, C1 numeric references |
| `en-forms-misc.html` | UTF-8 | every form control, `select`/`optgroup`, `template`, inline SVG and MathML, `noscript`, comments, `ruby` |

`MANIFEST.toml` records, per page, the SHA-256 of the bytes, the encoding, the simulated
`Content-Type` and host that tests pass to `resincore_encoding::sniff`, and the encoding and sniff
step that must win. The `expected_source` values assume no `--charset` override and no locale.

## Maintenance

The `.html` files are the source of truth. `tools/build.py` (Python 3.11+, standard library only)
checks them and keeps the manifest in step:

```
python tests/data/static-10/tools/build.py check     # sizes, hashes, strict decoding, no script, sniff order
python tests/data/static-10/tools/build.py update    # after editing a page: rewrite sha256 values, then check
```

The two windows-874 pages and the windows-1252 page cannot be edited safely in a UTF-8 editor.
Convert, edit, convert back:

```
python tests/data/static-10/tools/build.py decode th-gov-874.html /tmp/gov.html
#   ... edit /tmp/gov.html as UTF-8, using only characters that exist in windows-874 ...
python tests/data/static-10/tools/build.py encode /tmp/gov.html th-gov-874.html
python tests/data/static-10/tools/build.py update
```

`encode` fails if the text contains a character the target encoding cannot represent; write such
characters as references (`&copy;`, `&middot;`). Keep the CRLF line endings of `th-gov-874.html`
and `en-legacy-1252.html`; `.gitattributes` stores `tests/data/**` byte for byte.

Changing any UTF-8 page changes the 1 MiB benchmark corpus (`resincore_testutil::corpus::bench_1m`),
so the pinned corpus hash in `benches/baselines/phase-1.json` must be updated in the same PR.
Changing any page also requires re-reviewing its goldens (below).

## Goldens: human review procedure

The goldens are `expected/<name>.tree` (`resincore dump <page> --tree`: `#document` and the DOM
in html5lib test format, `resincore_dom::debug::write_html5lib_tree`) and `expected/<name>.txt`
(`resincore dump <page>`: text at width 80). `apps/resincore-shell/tests/static10.rs` runs the
`resincore` binary on each page and compares byte for byte. To regenerate them after an
intended change:

```
RESINCORE_BLESS=1 cargo test -p resincore-shell --test static10
```

The pages are dumped from disk, so there is no `Content-Type` header or host. Every page sniffs
correctly on its own except `th-blog-874-nometa.html` (no BOM, no meta, not UTF-8): on its own it
falls back to windows-1252, so its goldens are made with `--locale th` (the locale default,
design §5.3 step 7). The test also checks that every manifest sniff path (header, `.th` host,
locale, `--charset`) gives the same text for the two windows-874 pages.

**Review status.** The goldens committed with phase 1 (WP-L) are machine-generated. The
implementer read every `.txt` in full (Thai intact, no mojibake, no leaked markup, links numbered,
tables checked) and skimmed the `.tree` files; the findings are in the WP-L report and in
`docs/design/phase-1.md` §17. They still need the two human reviews below: a Thai reader for the
six Thai `.txt` files, and the reference-browser diff for every `.tree`. Until then, treat them
as regression pins, not as verified output.

A blessed golden is not trusted until a person has reviewed it as follows, and the review is noted
in the PR that adds it. Later re-blesses must show a reviewable diff in their PR and get the same
review for the changed parts.

### `expected/<name>.tree`: compare with a reference browser

1. Open the page from disk in a current mainstream browser with JavaScript disabled, so that the
   DOM is exactly what the parser built and `noscript` content is parsed as it is with scripting
   off (ResinCore's dump runs with scripting off). For the legacy pages, make sure the browser decodes
   the file as the manifest says: windows-874 for `th-gov-874.html` and `th-blog-874-nometa.html`,
   windows-1252 for `en-legacy-1252.html` (set the encoding by hand if the browser guesses
   otherwise; with a file URL there is no `Content-Type` header).
2. Serialise the browser's DOM to the same html5lib tree format: run a small tree-walking
   serialiser in the developer console (or a headless browser script on a throwaway profile) that
   prints `| ` lines with two spaces of indentation per level, `<tag>`, `<svg tag>`/`<math tag>` for
   foreign elements, `attr="value"` lines sorted by name, `"text"` for text nodes, `<!-- comment -->`,
   `<!DOCTYPE …>` and `content` for template contents. Keep the serialiser script next to the PR so
   the reviewer can rerun it.
3. Diff the result against `expected/<name>.tree`. Any difference must be either fixed in ResinCore or
   explained (for example, a spec change that the reference browser has not shipped yet) in an
   expectation note in the PR. Pay particular attention to the constructs listed below.
4. Check the document mode: `th-blog-874-nometa.html` must be limited-quirks, `en-legacy-1252.html`
   quirks, the others no-quirks (`document.compatMode` and the DOCTYPE give this in the browser).

### `expected/<name>.txt`: read it in full

1. Read the whole file, top to bottom, side by side with the page rendered in a browser.
2. Confirm that every piece of visible text is present, once, in reading order; that nothing from
   `<head>`, `<style>`, `<script type="application/ld+json">`, `<template>` or comments appears; and
   that link numbering and the link list at the end match.
3. For Thai pages, a reader of Thai confirms that no vowel sign or tone mark is separated from its
   consonant, that no line is broken inside a grapheme cluster, and that the windows-874 pages
   decoded correctly (no mojibake, `€ … “ ” ‘ ’ • – —` present where the page has them).
4. Check widths: no line exceeds 80 terminal columns, except where §9.3 of the design allows a long
   unbreakable run to overflow.

## Tricky constructs on purpose

- `th-wiki.html`: a UTF-8 BOM **and** a manifest `Content-Type` that says `charset=tis-620`; the BOM
  must win. Numeric references spell whole Thai words; `&#91;1&#93;` footnote markers; a zero width
  space (`&#x200B;`) and `<wbr>` example; combining marks shown on U+25CC in table cells.
- `th-literature.html`: no BOM, no meta and a `.th` host; the UTF-8 heuristic (step 5) must decide
  before the TLD default (step 6).
- `th-gov-874.html`: CRLF line endings, one raw NO-BREAK SPACE byte (0xA0), Word-style curly quotes,
  bullets, dashes, ellipsis and euro sign as raw windows-874 bytes, `&para=` inside an unquoted
  `href` (a legacy entity name followed by `=` in an attribute must not be decoded), unclosed
  `<TD>`/`<TH>`/`<P>`.
- `th-blog-874-nometa.html`: XHTML 1.0 Transitional doctype (limited quirks, so `<table>` closes an
  open `<p>`), `<div class="clear"/>` (the slash is ignored and the div stays open), `<b><i>…</b>…</i>`,
  an `<a>` nested in an `<a>`, text and `<b>` directly inside `<table>` (foster parenting), a `<td>`
  left open, `<p>` nested in `<p>` followed by a stray `</p>`, a `<form>` directly inside `<table>`,
  a bold left open across a comment and closed by a stray `</b>` in the next one, a stray
  `</span>`, `</br>`, a duplicate `src` attribute, `<!-- … --!>`, `&copy`/`&amp` without `;`, and
  a comment and an `<img>` after `</html>`.
- `en-legacy-1252.html`: no doctype (quirks), a `<META HTTP-EQUIV="Content-Type">` without charset
  (prescan finds nothing, the bytes are not UTF-8, the host is `.com`, so step 8 decides),
  `&#147;`/`&#148;`/`&#150;`/`&#151;`/`&#133;` (C1 numeric references that map to curly quotes, dashes
  and ellipsis), `&copy=1` in an `href`, `&notit;` (decodes as `¬it;`), `&copy`, `&amp`, `&trade`,
  `&pound` without `;`, `<SPACER>`, `<BLINK>`, `<NOBR>`, `<BASEFONT>`.
- `en-article.html`: JSON-LD containing `<p>` and `</div>` (only `</script` ends script data); a CSS
  comment containing `</p>` and `<title>`.
- `en-forms-misc.html`: `textarea` RCDATA with a leading newline and a fake end tag, `<input
  type="hidden">` directly inside `<table>` (not foster-parented), nested `<form>` (ignored),
  nested `<button>`, lowercase `viewbox`/`lineargradient` in SVG (case-adjusted), an HTML `<b>`
  that breaks out of `<svg>`, `foreignObject`, MathML `annotation-xml encoding="text/html"` and
  `mtext` integration points, `definitionurl` (adjusted to `definitionURL`), `<image>` (renamed to
  `img`), `xmp`/`noembed`/`noframes`/`iframe` raw text, `listing` leading newline, `<?php … ?>`
  (bogus comment), `<!---->`, a conditional comment, `template` in `<head>` and in a fieldset,
  unclosed `rt`/`rb` in `ruby`, `noscript` in `<head>` and `<body>` (parsed differently with
  scripting on and off).
