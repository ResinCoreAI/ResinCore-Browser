#![no_main]
//! Content decoding of hostile bodies: the first byte picks the
//! `Content-Encoding` value, the rest is the body. Never panics; the output
//! respects `max_body_bytes` and the decompression ratio cap; unsupported
//! or stacked codings are always rejected; no coding means no output.

use libfuzzer_sys::fuzz_target;
use resincore_net::{Error, Headers, Limits, decode_content};

const CODINGS: &[&str] = &[
    "gzip", "x-gzip", "deflate", "identity", "", "br", "gzip, deflate", "GZip", "identity, deflate",
    "zstd", "BR", "br, gzip",
];

fuzz_target!(|data: &[u8]| {
    let Some((&selector, body)) = data.split_first() else {
        return;
    };
    let coding = CODINGS[usize::from(selector) % CODINGS.len()];
    let mut headers = Headers::new();
    if !coding.is_empty() {
        headers.push("Content-Encoding", coding).expect("valid header");
    }
    let limits = Limits {
        max_body_bytes: 256 * 1024,
        max_decompression_ratio: 20,
        decompression_ratio_floor: 4096,
        ..Limits::default()
    };
    match decode_content(&headers, body, &limits) {
        Ok(Some(out)) => {
            assert!(!body.is_empty());
            assert!(out.len() <= limits.max_body_bytes);
            if out.len() > limits.decompression_ratio_floor {
                let ratio = u64::from(limits.max_decompression_ratio);
                assert!(out.len() as u64 <= ratio * body.len() as u64);
            }
            assert!(!matches!(coding, "" | "identity" | "zstd" | "br, gzip" | "gzip, deflate"));
        }
        Ok(None) => assert!(body.is_empty() || matches!(coding, "" | "identity")),
        Err(Error::Protocol("unsupported content coding")) => {
            assert!(matches!(coding, "zstd" | "br, gzip" | "gzip, deflate"));
        }
        Err(e) => {
            assert!(
                !matches!(coding, "" | "identity" | "zstd" | "br, gzip" | "gzip, deflate"),
                "{e:?}"
            );
            assert!(matches!(
                e,
                Error::Protocol(_) | Error::BodyTooLarge | Error::DecompressionLimit
            ));
        }
    }
});
