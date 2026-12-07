# Encoding Standard data (vendored)

Upstream: https://encoding.spec.whatwg.org/ — files copied unmodified, fetched 2026-12-06.

- `encodings.json` — https://encoding.spec.whatwg.org/encodings.json
- `index-<name>.txt` — https://encoding.spec.whatwg.org/index-<name>.txt for the 27 single-byte
  indexes (ISO-8859-8-I shares `index-iso-8859-8.txt`, giving 28 single-byte encodings).
  Each file records its own `Identifier` (SHA-256) and `Date` in its header.

Not vendored: the multi-byte CJK indexes (decoders deferred to M6.5) and `index-gb18030-ranges.txt`.

Licence: see `LICENSE-WHATWG.md`.
