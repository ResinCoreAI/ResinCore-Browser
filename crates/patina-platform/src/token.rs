//! Parsing of the command-line tokens that name handles passed to a child process.
//!
//! Tokens come from the parent (trusted), but they are still parsed strictly: digits only,
//! bounded length, no panics.

use std::io;

/// An `InvalidInput` error with a fixed message.
pub(crate) fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

/// A decimal `u64` with no sign, no spaces and at most 20 digits.
pub(crate) fn parse_u64(s: &str) -> io::Result<u64> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("malformed handle token"));
    }
    s.parse::<u64>()
        .map_err(|_| invalid("malformed handle token"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_u64_is_strict() {
        assert_eq!(parse_u64("0").unwrap(), 0);
        assert_eq!(parse_u64("18446744073709551615").unwrap(), u64::MAX);
        for bad in [
            "",
            "+1",
            "-1",
            " 1",
            "1 ",
            "0x10",
            "18446744073709551616",
            "1.5",
            "\u{661}",
        ] {
            assert!(parse_u64(bad).is_err(), "{bad:?}");
        }
    }
}
