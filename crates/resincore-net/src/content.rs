//! Content decoding (`Content-Encoding: gzip`, `x-gzip`, `deflate`, `br`) on
//! top of `resincore-inflate` (phase-1 design §10.2) and `resincore-brotli`
//! (ADR 0027).
//!
//! The decoded size is bounded twice while decoding, never only at the end:
//! by [`Limits::max_body_bytes`] and, once the output passes
//! [`Limits::decompression_ratio_floor`], by
//! [`Limits::max_decompression_ratio`] output bytes per input byte. The
//! output buffer grows with what is actually produced (never sized from a
//! value in the stream, such as the gzip `ISIZE`) and by at most half its
//! length at a time, so a rejected bomb costs little memory. Brotli decodes
//! in one call with both bounds folded into one output limit (the whole
//! input is known, so the ratio bound is a fixed byte count).

use resincore_inflate::{Format, InflateError, Inflater, Status};

use crate::{Error, Headers, Limits};

/// A content coding this client can remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Coding {
    Gzip,
    Deflate,
    Brotli,
}

/// The `Accept-Encoding` value matching what [`decode_content`] supports.
pub(crate) const ACCEPT_COMPRESSED: &str = "gzip, deflate, br";

/// Output produced per [`Inflater::inflate`] call.
const STEP: usize = 16 * 1024;

/// Remove the content coding named by the `Content-Encoding` field(s) of
/// `headers` from `body`.
///
/// Returns `Ok(None)` when there is nothing to remove: no
/// `Content-Encoding`, only `identity`, or an empty body (servers send
/// `Content-Encoding: gzip` on empty responses). Returns `Ok(Some(decoded))`
/// for `gzip`, `x-gzip`, `deflate` (zlib-wrapped, or raw DEFLATE as some
/// servers send it) or `br`. Any other coding, or more than one coding applied in
/// sequence, is `Error::Protocol("unsupported content coding")`: this
/// client never asks for them. For gzip only the first member is decoded
/// and bytes after it are ignored, like other browsers do; the same holds
/// for bytes after the end of a brotli stream.
///
/// Errors: [`Error::BodyTooLarge`] past [`Limits::max_body_bytes`] (input
/// or output), [`Error::DecompressionLimit`] past the ratio limit, and
/// [`Error::Protocol`] for a malformed or truncated stream.
///
/// [`Client`](crate::Client) calls this itself when
/// [`accept_compressed`](crate::Client::accept_compressed) is on; it is
/// public for callers that received a body by other means.
pub fn decode_content(
    headers: &Headers,
    body: &[u8],
    limits: &Limits,
) -> Result<Option<Vec<u8>>, Error> {
    let Some(coding) = coding(headers)? else {
        return Ok(None);
    };
    if body.is_empty() {
        return Ok(None);
    }
    if body.len() > limits.max_body_bytes {
        return Err(Error::BodyTooLarge);
    }
    let format = match coding {
        Coding::Brotli => return brotli(body, limits).map(Some),
        Coding::Gzip => Format::Gzip,
        Coding::Deflate if is_zlib_header(body) => Format::Zlib,
        Coding::Deflate => Format::RawDeflate,
    };
    inflate(format, body, limits).map(Some)
}

/// The single non-identity coding named by `Content-Encoding`, if any.
fn coding(headers: &Headers) -> Result<Option<Coding>, Error> {
    const UNSUPPORTED: Error = Error::Protocol("unsupported content coding");
    let mut found = None;
    for token in headers
        .get_all("content-encoding")
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("identity"))
    {
        let coding = if token.eq_ignore_ascii_case("gzip") || token.eq_ignore_ascii_case("x-gzip") {
            Coding::Gzip
        } else if token.eq_ignore_ascii_case("deflate") {
            Coding::Deflate
        } else if token.eq_ignore_ascii_case("br") {
            Coding::Brotli
        } else {
            return Err(UNSUPPORTED);
        };
        if found.replace(coding).is_some() {
            return Err(UNSUPPORTED); // stacked codings
        }
    }
    Ok(found)
}

/// RFC 1950 header check: `CM = 8`, `CINFO <= 7`, `FCHECK` valid.
fn is_zlib_header(body: &[u8]) -> bool {
    match body {
        [cmf, flg, ..] => {
            cmf & 0x0F == 8 && cmf >> 4 <= 7 && (u16::from(*cmf) * 256 + u16::from(*flg)) % 31 == 0
        }
        _ => false,
    }
}

fn inflate(format: Format, body: &[u8], limits: &Limits) -> Result<Vec<u8>, Error> {
    let mut inflater = Inflater::new(format);
    let mut chunk = [0u8; STEP];
    let mut out: Vec<u8> = Vec::new();
    let mut input = body;
    let ratio = u64::from(limits.max_decompression_ratio);
    let floor = limits.decompression_ratio_floor as u64;
    loop {
        let progress = inflater
            .inflate(input, &mut chunk, true)
            .map_err(inflate_error)?;
        input = input.get(progress.consumed..).unwrap_or(&[]);
        let produced = chunk.get(..progress.produced).unwrap_or(&[]);

        let total_out = inflater.total_out();
        if total_out > limits.max_body_bytes as u64 {
            return Err(Error::BodyTooLarge);
        }
        if total_out > floor && total_out > ratio.saturating_mul(inflater.total_in()) {
            return Err(Error::DecompressionLimit);
        }
        if out.capacity() - out.len() < produced.len() {
            // Grow by half the current size (at least one step), never past
            // what the body limit allows.
            let room = limits.max_body_bytes.saturating_sub(out.len());
            let want = (out.len() / 2).max(STEP).min(room).max(produced.len());
            out.reserve_exact(want);
        }
        out.extend_from_slice(produced);

        match progress.status {
            Status::Done => return Ok(out),
            Status::OutputFull if progress.produced > 0 || progress.consumed > 0 => {}
            // `NeedsInput` cannot happen with `end_of_input`, and a call
            // that made no progress would loop forever: treat both as a
            // truncated stream.
            Status::OutputFull | Status::NeedsInput => {
                return Err(inflate_error(InflateError::UnexpectedEof));
            }
        }
    }
}

/// Decodes a `br` body: the output may reach `max_body_bytes`, and past
/// `decompression_ratio_floor` at most `max_decompression_ratio` bytes per
/// input byte.
fn brotli(body: &[u8], limits: &Limits) -> Result<Vec<u8>, Error> {
    use resincore_brotli::BrotliError as B;
    let ratio = u64::from(limits.max_decompression_ratio).saturating_mul(body.len() as u64);
    let ratio_cap = ratio.max(limits.decompression_ratio_floor as u64);
    let body_cap = limits.max_body_bytes as u64;
    let cap = usize::try_from(ratio_cap.min(body_cap)).unwrap_or(usize::MAX);
    resincore_brotli::decompress(body, cap).map_err(|e| match e {
        B::OutputLimit if body_cap <= ratio_cap => Error::BodyTooLarge,
        B::OutputLimit => Error::DecompressionLimit,
        B::UnexpectedEof => Error::Protocol("compressed body: truncated stream"),
        _ => Error::Protocol("compressed body: invalid brotli stream"),
    })
}

fn inflate_error(e: InflateError) -> Error {
    Error::Protocol(match e {
        InflateError::BadHeader => "compressed body: invalid zlib/gzip header",
        InflateError::BadBlockType => "compressed body: invalid DEFLATE block type",
        InflateError::BadStoredLength => "compressed body: stored block length mismatch",
        InflateError::BadCodeLengths => "compressed body: invalid Huffman code lengths",
        InflateError::BadSymbol => "compressed body: invalid Huffman symbol",
        InflateError::BadDistance => "compressed body: distance before start of stream",
        InflateError::ChecksumMismatch => "compressed body: checksum mismatch",
        InflateError::LengthMismatch => "compressed body: decoded length mismatch",
        InflateError::UnexpectedEof => "compressed body: truncated stream",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = "../resincore-inflate/tests/data";

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/{DATA}/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn headers(encodings: &[&str]) -> Headers {
        let mut h = Headers::new();
        for e in encodings {
            h.push("Content-Encoding", e).unwrap();
        }
        h
    }

    fn decode(encodings: &[&str], body: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        decode_content(&headers(encodings), body, &Limits::default())
    }

    #[test]
    fn every_supported_coding_and_level() {
        let read =
            |name: String| std::fs::read(format!("{}/{DATA}/{name}", env!("CARGO_MANIFEST_DIR")));
        for plain in [
            "text",
            "short",
            "repeat",
            "random",
            "one",
            "empty",
            "dist32768",
        ] {
            // Plain originals where vendored; otherwise the gzip copy (whose
            // CRC-32 the decoder checks) is the reference for the others.
            let expected = read(format!("{plain}.txt"))
                .or_else(|_| read(format!("{plain}.bin")))
                .unwrap_or_else(|_| {
                    let gz = read(format!("{plain}.l6.gz"))
                        .or_else(|_| read(format!("{plain}.gz")))
                        .unwrap();
                    decode(&["gzip"], &gz).unwrap().unwrap()
                });
            for level in ["l0.", "l1.", "l6.", "l9.", ""] {
                for (ext, codings) in [
                    ("gz", &["gzip", "x-gzip", "GZip"][..]),
                    ("zlib", &["deflate"][..]),
                    ("deflate", &["deflate", "Deflate"][..]),
                ] {
                    let name = format!("{plain}.{level}{ext}");
                    let path = format!("{}/{DATA}/{name}", env!("CARGO_MANIFEST_DIR"));
                    let Ok(body) = std::fs::read(&path) else {
                        continue;
                    };
                    for coding in codings {
                        let got = decode(&[coding], &body).unwrap().unwrap();
                        assert!(got == expected, "{name} as {coding}");
                    }
                }
            }
        }
    }

    #[test]
    fn identity_absent_and_empty() {
        let body = b"plain";
        assert_eq!(decode(&[], body).unwrap(), None);
        assert_eq!(decode(&["identity"], body).unwrap(), None);
        assert_eq!(decode(&["Identity", ""], body).unwrap(), None);
        assert_eq!(decode(&["gzip"], b"").unwrap(), None);
        let gz = fixture("short.l6.gz");
        assert_eq!(
            decode(&["identity, gzip"], &gz).unwrap().unwrap(),
            fixture("short.txt")
        );
    }

    fn brotli_fixture(name: &str) -> Vec<u8> {
        let path = format!(
            "{}/../resincore-brotli/tests/data/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    #[test]
    fn brotli_bodies() {
        let br = brotli_fixture("alice29.txt.compressed");
        let plain = brotli_fixture("alice29.txt");
        assert!(decode(&["br"], &br).unwrap().unwrap() == plain);
        assert!(decode(&["BR"], &br).unwrap().unwrap() == plain);
        // Bytes after the stream are ignored, like after a gzip member.
        let mut trailing = br.clone();
        trailing.extend_from_slice(b"junk");
        assert!(decode(&["br"], &trailing).unwrap().unwrap() == plain);
        assert!(matches!(
            decode(&["br"], &br[..br.len() / 2]),
            Err(Error::Protocol(_))
        ));
        assert!(matches!(
            decode(&["br"], &[0xFF, 0xFF]),
            Err(Error::Protocol(_))
        ));
        // Stacked with another coding: not supported.
        assert!(matches!(
            decode(&["br, gzip"], &br),
            Err(Error::Protocol("unsupported content coding"))
        ));
    }

    #[test]
    fn brotli_limits() {
        // 256 KiB of zeros from 13 bytes: past the ratio limit.
        let zeros = brotli_fixture("zeros.compressed");
        let n = brotli_fixture("zeros").len();
        let ratio_hit = Limits {
            max_body_bytes: n * 2,
            max_decompression_ratio: 10,
            decompression_ratio_floor: 1024,
            ..Limits::default()
        };
        assert!(matches!(
            decode_content(&headers(&["br"]), &zeros, &ratio_hit),
            Err(Error::DecompressionLimit)
        ));
        let body_hit = Limits {
            max_body_bytes: 4096,
            max_decompression_ratio: u32::MAX,
            ..Limits::default()
        };
        assert!(matches!(
            decode_content(&headers(&["br"]), &zeros, &body_hit),
            Err(Error::BodyTooLarge)
        ));
        let roomy = Limits {
            max_body_bytes: n,
            max_decompression_ratio: u32::MAX,
            ..Limits::default()
        };
        assert_eq!(
            decode_content(&headers(&["br"]), &zeros, &roomy)
                .unwrap()
                .unwrap()
                .len(),
            n
        );
    }

    #[test]
    fn unsupported_and_stacked_codings() {
        let gz = fixture("short.l6.gz");
        for encodings in [
            &["zstd"][..],
            &["compress"],
            &["gzip, gzip"],
            &["gzip", "deflate"],
            &["deflate, gzip"],
            &["gzip, br"],
        ] {
            assert!(
                matches!(
                    decode(encodings, &gz),
                    Err(Error::Protocol("unsupported content coding"))
                ),
                "{encodings:?}"
            );
        }
    }

    #[test]
    fn malformed_streams_are_errors() {
        let gz = fixture("text.l6.gz");
        let truncated = &gz[..gz.len() / 2];
        assert!(matches!(
            decode(&["gzip"], truncated),
            Err(Error::Protocol(_))
        ));
        let mut corrupt = gz.clone();
        let n = corrupt.len();
        corrupt[n - 6] ^= 0xFF; // CRC-32
        assert!(matches!(
            decode(&["gzip"], &corrupt),
            Err(Error::Protocol(_))
        ));
        assert!(matches!(
            decode(&["gzip"], b"not gzip"),
            Err(Error::Protocol(_))
        ));
        // Not a zlib header, so raw DEFLATE: block type 3 is invalid.
        assert!(matches!(
            decode(&["deflate"], &[0xFF]),
            Err(Error::Protocol(_))
        ));
    }

    #[test]
    fn first_gzip_member_only() {
        let both = fixture("two_members.gz");
        let first = decode(&["gzip"], &both).unwrap().unwrap();
        assert!(!first.is_empty());
        let mut trailing = fixture("short.l6.gz");
        trailing.extend_from_slice(b"garbage after the member");
        assert_eq!(
            decode(&["gzip"], &trailing).unwrap().unwrap(),
            fixture("short.txt")
        );
    }

    #[test]
    fn zlib_header_detection() {
        assert!(is_zlib_header(&[0x78, 0x9C]));
        assert!(is_zlib_header(&[0x78, 0x01]));
        assert!(is_zlib_header(&[0x78, 0xDA]));
        assert!(is_zlib_header(&[0x08, 0x1D])); // CINFO 0
        assert!(!is_zlib_header(&[0x78]));
        assert!(!is_zlib_header(&[0x78, 0x9D])); // FCHECK wrong
        assert!(!is_zlib_header(&[0x88, 0x98])); // CINFO 8
        assert!(!is_zlib_header(&[0x79, 0x9C])); // CM 9
    }

    #[test]
    fn ratio_limit() {
        let bomb = fixture("bomb.gz"); // ~10 KiB -> 10 MiB of zeros
        let limits = Limits::default();
        assert!(matches!(
            decode_content(&headers(&["gzip"]), &bomb, &limits),
            Err(Error::DecompressionLimit)
        ));
        // A generous ratio lets it through (the body limit still holds).
        let lenient = Limits {
            max_decompression_ratio: 2000,
            ..Limits::default()
        };
        let out = decode_content(&headers(&["gzip"]), &bomb, &lenient)
            .unwrap()
            .unwrap();
        assert_eq!(out.len(), 10 * 1024 * 1024);
        // Below the floor the ratio is not enforced.
        let repeat = fixture("repeat.l9.gz");
        let plain = decode(&["gzip"], &repeat).unwrap().unwrap();
        assert!(plain.len() > repeat.len() * 2);
        let strict = Limits {
            max_decompression_ratio: 1,
            decompression_ratio_floor: plain.len(),
            ..Limits::default()
        };
        assert!(decode_content(&headers(&["gzip"]), &repeat, &strict).is_ok());
        let stricter = Limits {
            decompression_ratio_floor: plain.len() - 1,
            ..strict
        };
        assert!(matches!(
            decode_content(&headers(&["gzip"]), &repeat, &stricter),
            Err(Error::DecompressionLimit)
        ));
    }

    #[test]
    fn body_limit_applies_after_decoding() {
        let gz = fixture("text.l9.gz");
        let plain = fixture("text.txt");
        let exact = Limits {
            max_body_bytes: plain.len(),
            ..Limits::default()
        };
        assert_eq!(
            decode_content(&headers(&["gzip"]), &gz, &exact)
                .unwrap()
                .unwrap(),
            plain
        );
        let short = Limits {
            max_body_bytes: plain.len() - 1,
            ..Limits::default()
        };
        assert!(matches!(
            decode_content(&headers(&["gzip"]), &gz, &short),
            Err(Error::BodyTooLarge)
        ));
    }
}
