//! Punycode (RFC 3492) encoding and decoding, used by IDNA.

const BASE: u32 = 36;
const T_MIN: u32 = 1;
const T_MAX: u32 = 26;
const SKEW: u32 = 38;
const DAMP: u32 = 700;
const INITIAL_BIAS: u32 = 72;
const INITIAL_N: u32 = 128;

fn adapt(mut delta: u32, num_points: u32, first_time: bool) -> u32 {
    delta /= if first_time { DAMP } else { 2 };
    delta += delta / num_points;
    let mut k = 0;
    while delta > ((BASE - T_MIN) * T_MAX) / 2 {
        delta /= BASE - T_MIN;
        k += BASE;
    }
    k + (((BASE - T_MIN + 1) * delta) / (delta + SKEW))
}

fn encode_digit(d: u32) -> char {
    // 0..=25 -> 'a'..='z', 26..=35 -> '0'..='9'
    let b = if d < 26 {
        b'a' + d as u8
    } else {
        b'0' + (d as u8 - 26)
    };
    char::from(b)
}

fn decode_digit(c: char) -> Option<u32> {
    match c {
        'a'..='z' => Some(c as u32 - 'a' as u32),
        'A'..='Z' => Some(c as u32 - 'A' as u32),
        '0'..='9' => Some(c as u32 - '0' as u32 + 26),
        _ => None,
    }
}

fn threshold(k: u32, bias: u32) -> u32 {
    if k <= bias {
        T_MIN
    } else if k >= bias + T_MAX {
        T_MAX
    } else {
        k - bias
    }
}

/// Encode a sequence of code points as Punycode (without the `xn--` prefix).
/// Returns `None` on arithmetic overflow.
pub(crate) fn encode(input: &[char]) -> Option<String> {
    let mut output: String = input.iter().filter(|c| c.is_ascii()).collect();
    let basic_len = u32::try_from(output.len()).ok()?;
    let input_len = u32::try_from(input.len()).ok()?;
    if basic_len > 0 {
        output.push('-');
    }
    let mut n = INITIAL_N;
    let mut delta: u32 = 0;
    let mut bias = INITIAL_BIAS;
    let mut handled = basic_len;
    while handled < input_len {
        let m = input.iter().map(|&c| c as u32).filter(|&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(handled + 1)?)?;
        n = m;
        for &c in input {
            let c = c as u32;
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = threshold(k, bias);
                    if q < t {
                        break;
                    }
                    output.push(encode_digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(encode_digit(q));
                bias = adapt(delta, handled + 1, handled == basic_len);
                delta = 0;
                handled += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(output)
}

/// Decode Punycode (without the `xn--` prefix) into code points.
/// Returns `None` if the input is malformed.
pub(crate) fn decode(input: &str) -> Option<Vec<char>> {
    // RFC 3492 section 6.2: the last delimiter is consumed only when at least
    // one basic code point precedes it, so a leading `-` is an invalid digit.
    let (basic, extended) = match input.rfind('-') {
        Some(pos) if pos > 0 => (&input[..pos], &input[pos + 1..]),
        _ => ("", input),
    };
    if !basic.is_ascii() {
        return None;
    }
    let mut output: Vec<char> = basic.chars().collect();
    let mut n = INITIAL_N;
    let mut i: u32 = 0;
    let mut bias = INITIAL_BIAS;
    let mut chars = extended.chars().peekable();
    while chars.peek().is_some() {
        let old_i = i;
        let mut w: u32 = 1;
        let mut k = BASE;
        loop {
            let digit = decode_digit(chars.next()?)?;
            i = i.checked_add(digit.checked_mul(w)?)?;
            let t = threshold(k, bias);
            if digit < t {
                break;
            }
            w = w.checked_mul(BASE - t)?;
            k += BASE;
        }
        let len = u32::try_from(output.len()).ok()? + 1;
        bias = adapt(i - old_i, len, old_i == 0);
        n = n.checked_add(i / len)?;
        i %= len;
        let c = char::from_u32(n)?;
        output.insert(i as usize, c);
        i += 1;
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(s: &str) -> String {
        encode(&s.chars().collect::<Vec<_>>()).unwrap()
    }
    fn dec(s: &str) -> Option<String> {
        decode(s).map(|v| v.into_iter().collect())
    }

    #[test]
    fn rfc3492_samples() {
        assert_eq!(enc("\u{e44}\u{e17}\u{e22}"), "o3cw4h");
        assert_eq!(enc("b\u{fc}cher"), "bcher-kva");
        assert_eq!(enc("m\u{fc}nchen"), "mnchen-3ya");
        assert_eq!(
            enc("\u{4ed6}\u{4eec}\u{4e3a}\u{4ec0}\u{4e48}\u{4e0d}\u{8bf4}\u{4e2d}\u{6587}"),
            "ihqwcrb4cv8a8dqg056pqjye"
        );
        assert_eq!(enc("abc"), "abc-");
        assert_eq!(enc(""), "");
    }

    #[test]
    fn round_trip() {
        for s in [
            "\u{e44}\u{e17}\u{e22}",
            "b\u{fc}cher",
            "\u{1f4a9}",
            "a\u{e9}b\u{e8}c",
        ] {
            assert_eq!(dec(&enc(s)).as_deref(), Some(s));
        }
        assert_eq!(dec("o3cw4h").as_deref(), Some("\u{e44}\u{e17}\u{e22}"));
    }

    #[test]
    fn malformed() {
        assert_eq!(dec("a-!"), None);
        assert_eq!(dec("99999999999"), None);
        assert_eq!(dec("\u{e9}-a"), None);
        assert_eq!(dec("-o3cw4h"), None);
        assert_eq!(dec("-"), None);
        assert_eq!(dec("--").as_deref(), Some("-"));
    }
}
