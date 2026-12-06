//! Host parsing and serialization (<https://url.spec.whatwg.org/#hosts-(domains-and-ip-addresses)>).

use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::percent_encoding::{self, percent_decode};
use crate::{Host, ParseErrorKind, idna};

/// Forbidden host code points.
pub(crate) fn is_forbidden_host_code_point(c: char) -> bool {
    matches!(
        c,
        '\0' | '\t'
            | '\n'
            | '\r'
            | ' '
            | '#'
            | '/'
            | ':'
            | '<'
            | '>'
            | '?'
            | '@'
            | '['
            | '\\'
            | ']'
            | '^'
            | '|'
    )
}

/// Forbidden domain code points.
pub(crate) fn is_forbidden_domain_code_point(c: char) -> bool {
    is_forbidden_host_code_point(c) || c <= '\u{1F}' || c == '%' || c == '\u{7F}'
}

/// The host parser. `is_opaque` is true for non-special schemes.
pub(crate) fn parse_host(input: &str, is_opaque: bool) -> Result<Host, ParseErrorKind> {
    if let Some(rest) = input.strip_prefix('[') {
        let inner = rest
            .strip_suffix(']')
            .ok_or(ParseErrorKind::InvalidIpv6Address)?;
        return parse_ipv6(inner).map(Host::Ipv6);
    }
    if is_opaque {
        return parse_opaque_host(input);
    }
    debug_assert!(!input.is_empty());
    // Without `%` the percent-decoded UTF-8 is the input itself: skip the copy.
    let decoded;
    let domain = if input.contains('%') {
        decoded = percent_decode(input);
        String::from_utf8_lossy(&decoded)
    } else {
        std::borrow::Cow::Borrowed(input)
    };
    let ascii_domain = idna::domain_to_ascii(&domain).map_err(|()| ParseErrorKind::IdnaError)?;
    if ascii_domain.chars().any(is_forbidden_domain_code_point) {
        return Err(ParseErrorKind::InvalidDomainCharacter);
    }
    if ends_in_a_number(&ascii_domain) {
        return parse_ipv4(&ascii_domain).map(Host::Ipv4);
    }
    Ok(Host::Domain(ascii_domain))
}

fn parse_opaque_host(input: &str) -> Result<Host, ParseErrorKind> {
    if input.chars().any(is_forbidden_host_code_point) {
        return Err(ParseErrorKind::InvalidHost);
    }
    if input.is_empty() {
        return Ok(Host::Empty);
    }
    let mut out = String::with_capacity(input.len());
    percent_encoding::encode_str(input, percent_encoding::c0_control, &mut out);
    Ok(Host::Opaque(out))
}

/// The "ends in a number" checker.
fn ends_in_a_number(input: &str) -> bool {
    let mut parts: Vec<&str> = input.split('.').collect();
    if parts.last() == Some(&"") {
        if parts.len() == 1 {
            return false;
        }
        parts.pop();
    }
    let last = parts.last().copied().unwrap_or("");
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    parse_ipv4_number(last).is_ok()
}

/// The IPv4 number parser. Values saturate at `u64::MAX`, which is always
/// out of range for the callers.
fn parse_ipv4_number(mut input: &str) -> Result<u64, ()> {
    if input.is_empty() {
        return Err(());
    }
    let mut radix = 10;
    if input.len() >= 2 && (input.starts_with("0x") || input.starts_with("0X")) {
        input = &input[2..];
        radix = 16;
    } else if input.len() >= 2 && input.starts_with('0') {
        input = &input[1..];
        radix = 8;
    }
    if input.is_empty() {
        return Ok(0);
    }
    let mut value: u64 = 0;
    for c in input.chars() {
        let d = c.to_digit(radix).ok_or(())?;
        value = value
            .saturating_mul(u64::from(radix))
            .saturating_add(u64::from(d));
    }
    Ok(value)
}

/// The IPv4 parser.
fn parse_ipv4(input: &str) -> Result<Ipv4Addr, ParseErrorKind> {
    let mut parts: Vec<&str> = input.split('.').collect();
    if parts.last() == Some(&"") && parts.len() > 1 {
        parts.pop();
    }
    if parts.len() > 4 {
        return Err(ParseErrorKind::InvalidIpv4Address);
    }
    let mut numbers = Vec::with_capacity(parts.len());
    for part in &parts {
        numbers.push(parse_ipv4_number(part).map_err(|()| ParseErrorKind::InvalidIpv4Address)?);
    }
    let (&last, rest) = numbers
        .split_last()
        .ok_or(ParseErrorKind::InvalidIpv4Address)?;
    if rest.iter().any(|&n| n > 255) {
        return Err(ParseErrorKind::InvalidIpv4Address);
    }
    let limit = 256u64.pow(5 - u32::try_from(numbers.len()).unwrap_or(4));
    if last >= limit {
        return Err(ParseErrorKind::InvalidIpv4Address);
    }
    let mut ipv4 = last;
    for (counter, &n) in rest.iter().enumerate() {
        ipv4 += n * 256u64.pow(3 - counter as u32);
    }
    let ipv4 = u32::try_from(ipv4).map_err(|_| ParseErrorKind::InvalidIpv4Address)?;
    Ok(Ipv4Addr::from(ipv4))
}

/// The IPv6 parser.
fn parse_ipv6(input: &str) -> Result<Ipv6Addr, ParseErrorKind> {
    const ERR: ParseErrorKind = ParseErrorKind::InvalidIpv6Address;
    let input: Vec<char> = input.chars().collect();
    let at = |p: usize| input.get(p).copied();
    let mut address = [0u16; 8];
    let mut piece_index = 0usize;
    let mut compress: Option<usize> = None;
    let mut pointer = 0usize;

    if at(pointer) == Some(':') {
        if at(pointer + 1) != Some(':') {
            return Err(ERR);
        }
        pointer += 2;
        piece_index += 1;
        compress = Some(piece_index);
    }

    while let Some(c) = at(pointer) {
        if piece_index == 8 {
            return Err(ERR);
        }
        if c == ':' {
            if compress.is_some() {
                return Err(ERR);
            }
            pointer += 1;
            piece_index += 1;
            compress = Some(piece_index);
            continue;
        }
        let mut value: u16 = 0;
        let mut length = 0;
        while length < 4 {
            let Some(d) = at(pointer).and_then(|c| c.to_digit(16)) else {
                break;
            };
            value = value * 0x10 + d as u16;
            pointer += 1;
            length += 1;
        }
        match at(pointer) {
            Some('.') => {
                if length == 0 {
                    return Err(ERR);
                }
                pointer -= length;
                if piece_index > 6 {
                    return Err(ERR);
                }
                let mut numbers_seen = 0;
                while at(pointer).is_some() {
                    let mut ipv4_piece: Option<u16> = None;
                    if numbers_seen > 0 {
                        if at(pointer) == Some('.') && numbers_seen < 4 {
                            pointer += 1;
                        } else {
                            return Err(ERR);
                        }
                    }
                    if !at(pointer).is_some_and(|c| c.is_ascii_digit()) {
                        return Err(ERR);
                    }
                    while let Some(d) = at(pointer).and_then(|c| c.to_digit(10)) {
                        let number = d as u16;
                        ipv4_piece = match ipv4_piece {
                            None => Some(number),
                            Some(0) => return Err(ERR),
                            Some(p) => Some(p * 10 + number),
                        };
                        if ipv4_piece.is_some_and(|p| p > 255) {
                            return Err(ERR);
                        }
                        pointer += 1;
                    }
                    address[piece_index] = address[piece_index] * 0x100 + ipv4_piece.unwrap_or(0);
                    numbers_seen += 1;
                    if numbers_seen == 2 || numbers_seen == 4 {
                        piece_index += 1;
                    }
                }
                if numbers_seen != 4 {
                    return Err(ERR);
                }
                break;
            }
            Some(':') => {
                pointer += 1;
                if at(pointer).is_none() {
                    return Err(ERR);
                }
            }
            Some(_) => return Err(ERR),
            None => {}
        }
        address[piece_index] = value;
        piece_index += 1;
    }

    if let Some(compress) = compress {
        let mut swaps = piece_index - compress;
        piece_index = 7;
        while piece_index != 0 && swaps > 0 {
            address.swap(piece_index, compress + swaps - 1);
            piece_index -= 1;
            swaps -= 1;
        }
    } else if piece_index != 8 {
        return Err(ERR);
    }
    Ok(Ipv6Addr::from(address))
}

/// The IPv6 serializer, without the surrounding brackets.
pub(crate) fn serialize_ipv6(addr: &Ipv6Addr, out: &mut String) {
    let pieces = addr.segments();
    // Find the first longest run of two or more zero pieces.
    let mut compress: Option<usize> = None;
    let mut best_len = 1;
    let mut i = 0;
    while i < 8 {
        if pieces[i] == 0 {
            let start = i;
            while i < 8 && pieces[i] == 0 {
                i += 1;
            }
            if i - start > best_len {
                best_len = i - start;
                compress = Some(start);
            }
        } else {
            i += 1;
        }
    }
    let mut ignore0 = false;
    for (index, &piece) in pieces.iter().enumerate() {
        if ignore0 && piece == 0 {
            continue;
        }
        ignore0 = false;
        if compress == Some(index) {
            out.push_str(if index == 0 { "::" } else { ":" });
            ignore0 = true;
            continue;
        }
        let _ = write!(out, "{piece:x}");
        if index != 7 {
            out.push(':');
        }
    }
}

/// The host serializer.
pub(crate) fn serialize_host(host: &Host, out: &mut String) {
    match host {
        Host::Domain(s) | Host::Opaque(s) => out.push_str(s),
        Host::Ipv4(addr) => {
            let _ = write!(out, "{addr}");
        }
        Host::Ipv6(addr) => {
            out.push('[');
            serialize_ipv6(addr, out);
            out.push(']');
        }
        Host::Empty => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(s: &str) -> Result<String, ParseErrorKind> {
        parse_host(s, false).map(|h| {
            let mut out = String::new();
            serialize_host(&h, &mut out);
            out
        })
    }

    #[test]
    fn domains() {
        assert_eq!(host("ExAmple.ORG").unwrap(), "example.org");
        assert_eq!(host("%45xample.org").unwrap(), "example.org");
        assert_eq!(host("\u{e44}\u{e17}\u{e22}.com").unwrap(), "xn--o3cw4h.com");
        assert_eq!(host("a%25b"), Err(ParseErrorKind::InvalidDomainCharacter));
        assert_eq!(host("a<b"), Err(ParseErrorKind::InvalidDomainCharacter));
        assert_eq!(host("a%00b"), Err(ParseErrorKind::InvalidDomainCharacter));
    }

    #[test]
    fn ipv4_forms() {
        assert_eq!(host("127.0.0.1").unwrap(), "127.0.0.1");
        assert_eq!(host("0x7f.1").unwrap(), "127.0.0.1");
        assert_eq!(host("0177.0.0.01").unwrap(), "127.0.0.1");
        assert_eq!(host("2130706433").unwrap(), "127.0.0.1");
        assert_eq!(host("192.168.257").unwrap(), "192.168.1.1");
        assert_eq!(host("1.2.3.4.").unwrap(), "1.2.3.4");
        assert_eq!(host("0x").unwrap(), "0.0.0.0");
        assert_eq!(host("256.0.0.1"), Err(ParseErrorKind::InvalidIpv4Address));
        assert_eq!(host("1.2.3.4.5"), Err(ParseErrorKind::InvalidIpv4Address));
        assert_eq!(host("4294967296"), Err(ParseErrorKind::InvalidIpv4Address));
        assert_eq!(host("1.2.3.09"), Err(ParseErrorKind::InvalidIpv4Address));
        assert_eq!(
            host("999999999999999999999999"),
            Err(ParseErrorKind::InvalidIpv4Address)
        );
        // Not a number at the end: a plain domain.
        assert_eq!(host("1.2.3.foo").unwrap(), "1.2.3.foo");
        assert_eq!(host("09.foo").unwrap(), "09.foo");
    }

    #[test]
    fn ipv6_forms() {
        assert_eq!(host("[::1]").unwrap(), "[::1]");
        assert_eq!(host("[0:0:0:0:0:0:0:1]").unwrap(), "[::1]");
        assert_eq!(host("[1:0::]").unwrap(), "[1::]");
        assert_eq!(host("[::]").unwrap(), "[::]");
        assert_eq!(host("[1:0:0:2:0:0:0:3]").unwrap(), "[1:0:0:2::3]");
        assert_eq!(host("[1:0:0:2:3:0:0:4]").unwrap(), "[1::2:3:0:0:4]");
        assert_eq!(host("[::ffff:192.168.0.1]").unwrap(), "[::ffff:c0a8:1]");
        assert_eq!(host("[ABCD::EF]").unwrap(), "[abcd::ef]");
        assert_eq!(host("[1:2:3:4:5:6:7:8]").unwrap(), "[1:2:3:4:5:6:7:8]");
        for bad in [
            "[::1",
            "[:1]",
            "[1:::2]",
            "[1:2:3:4:5:6:7:8:9]",
            "[::1.2.3]",
            "[::1.2.3.04]",
            "[1:2]",
            "[::g]",
            "[1:]",
        ] {
            assert_eq!(host(bad), Err(ParseErrorKind::InvalidIpv6Address), "{bad}");
        }
    }

    #[test]
    fn opaque_hosts() {
        let h = parse_host("EXAMPLE%2f\u{e9}", true).unwrap();
        assert_eq!(h, Host::Opaque("EXAMPLE%2f%C3%A9".into()));
        assert_eq!(parse_host("", true).unwrap(), Host::Empty);
        assert_eq!(parse_host("a b", true), Err(ParseErrorKind::InvalidHost));
    }
}
