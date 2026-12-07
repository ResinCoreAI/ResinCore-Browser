//! Number ↔ string conversions of ECMA-262: `Number::toString` (§6.1.6.1.20), radix output,
//! `StringToNumber`, `parseFloat`, and the exact decimal expansion behind `toFixed`,
//! `toExponential` and `toPrecision`.

/// Shortest round-trip decimal digits of a finite, positive `x` and the exponent `n` such that
/// `x = 0.d1d2… × 10^n`.
fn shortest_digits(x: f64) -> (Vec<u8>, i32) {
    // `{:e}` prints the shortest representation that round-trips, as `d.ddde[-]x`.
    let s = format!("{x:e}");
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: Vec<u8> = mant
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    let mut digits = digits;
    while digits.len() > 1 && digits.last() == Some(&0) {
        digits.pop();
    }
    (digits, exp + 1)
}

fn push_digits(out: &mut String, d: &[u8]) {
    out.extend(d.iter().map(|&d| (b'0' + d) as char));
}

/// `Number::toString(x)` in base 10.
pub(crate) fn number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    let (d, n) = shortest_digits(x.abs());
    let k = d.len() as i32;
    if k <= n && n <= 21 {
        push_digits(&mut out, &d);
        out.extend(std::iter::repeat_n('0', (n - k) as usize));
    } else if 0 < n && n <= 21 {
        push_digits(&mut out, &d[..n as usize]);
        out.push('.');
        push_digits(&mut out, &d[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-n) as usize));
        push_digits(&mut out, &d);
    } else {
        push_digits(&mut out, &d[..1]);
        if k > 1 {
            out.push('.');
            push_digits(&mut out, &d[1..]);
        }
        out.push('e');
        out.push(if n > 0 { '+' } else { '-' });
        out.push_str(&(n - 1).abs().to_string());
    }
    out
}

const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

fn next_up(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return x;
    }
    if x == 0.0 {
        return f64::from_bits(1);
    }
    let bits = x.to_bits();
    if x > 0.0 {
        f64::from_bits(bits + 1)
    } else {
        f64::from_bits(bits - 1)
    }
}

/// `Number.prototype.toString(radix)` for radix 2..=36 other than 10 (V8's algorithm:
/// fraction digits until the value is uniquely identified).
pub(crate) fn number_to_radix_string(x: f64, radix: u32) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let negative = x < 0.0;
    let value = x.abs();
    let r = radix as f64;
    let mut integer = value.floor();
    let mut fraction = value - integer;
    let mut delta = 0.5 * (next_up(value) - value);
    delta = delta.max(next_up(0.0));
    let mut frac_digits: Vec<u8> = Vec::new();
    if fraction >= delta {
        loop {
            fraction *= r;
            delta *= r;
            let digit = fraction as u32;
            frac_digits.push(digit as u8);
            fraction -= digit as f64;
            if (fraction > 0.5 || (fraction == 0.5 && digit & 1 == 1)) && fraction + delta > 1.0 {
                // Round up and propagate the carry.
                loop {
                    match frac_digits.pop() {
                        None => {
                            integer += 1.0;
                            break;
                        }
                        Some(d) if (d as u32) + 1 < radix => {
                            frac_digits.push(d + 1);
                            break;
                        }
                        Some(_) => {}
                    }
                }
                break;
            }
            if fraction < delta || frac_digits.len() > 1100 {
                break;
            }
        }
    }
    let mut int_digits: Vec<u8> = Vec::new();
    // Beyond 2^53 the low digits are not significant: emit zeros like V8.
    while integer / r >= 9_007_199_254_740_992.0 {
        integer = (integer / r).floor();
        int_digits.push(0);
    }
    loop {
        let rem = integer % r;
        int_digits.push(rem as u8);
        integer = (integer - rem) / r;
        if integer < 1.0 {
            break;
        }
    }
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    for &d in int_digits.iter().rev() {
        out.push(DIGITS[d as usize] as char);
    }
    if !frac_digits.is_empty() {
        out.push('.');
        for &d in &frac_digits {
            out.push(DIGITS[d as usize] as char);
        }
    }
    out
}

/// JS white space or line terminator (`StrWhiteSpaceChar`).
pub(crate) fn is_js_space(c: u16) -> bool {
    matches!(
        c,
        0x09 | 0x0A | 0x0B | 0x0C | 0x0D | 0x20 | 0xA0 | 0x1680 | 0x2000
            ..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF
    )
}

pub(crate) fn trim_js(s: &[u16]) -> &[u16] {
    let start = s.iter().position(|&c| !is_js_space(c)).unwrap_or(s.len());
    let end = s
        .iter()
        .rposition(|&c| !is_js_space(c))
        .map_or(start, |e| e + 1);
    s.get(start..end).unwrap_or(&[])
}

/// Length of the longest prefix of `s` that is a `StrUnsignedDecimalLiteral` (without
/// `Infinity`); 0 if none.
fn decimal_prefix(s: &[u8]) -> usize {
    let mut i = 0;
    let int_start = i;
    while s.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let mut digits = i - int_start;
    if s.get(i) == Some(&b'.') {
        let mut j = i + 1;
        let frac_start = j;
        while s.get(j).is_some_and(u8::is_ascii_digit) {
            j += 1;
        }
        digits += j - frac_start;
        if digits > 0 {
            i = j;
        }
    }
    if digits == 0 {
        return 0;
    }
    if matches!(s.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(s.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exp_start = j;
        while s.get(j).is_some_and(u8::is_ascii_digit) {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    i
}

fn ascii(s: &[u16]) -> Option<Vec<u8>> {
    s.iter()
        .map(|&c| if c < 0x80 { Some(c as u8) } else { None })
        .collect()
}

fn parse_radix_int(s: &[u8], radix: u32) -> Option<f64> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0f64;
    for &b in s {
        let d = (b as char).to_digit(radix)?;
        v = v * radix as f64 + d as f64;
    }
    Some(v)
}

/// `StringToNumber`.
pub(crate) fn string_to_number(s: &[u16]) -> f64 {
    let t = trim_js(s);
    if t.is_empty() {
        return 0.0;
    }
    let Some(b) = ascii(t) else {
        return f64::NAN;
    };
    if b.len() > 2 && b[0] == b'0' {
        let radix = match b[1] {
            b'x' | b'X' => 16,
            b'o' | b'O' => 8,
            b'b' | b'B' => 2,
            _ => 0,
        };
        if radix != 0 {
            return parse_radix_int(&b[2..], radix).unwrap_or(f64::NAN);
        }
    }
    let (sign, body) = match b.first() {
        Some(b'-') => (-1.0, &b[1..]),
        Some(b'+') => (1.0, &b[1..]),
        _ => (1.0, &b[..]),
    };
    if body == b"Infinity" {
        return sign * f64::INFINITY;
    }
    let n = decimal_prefix(body);
    if n == 0 || n != body.len() {
        return f64::NAN;
    }
    let text = std::str::from_utf8(body).unwrap_or("");
    text.parse::<f64>().map(|v| sign * v).unwrap_or(f64::NAN)
}

/// `parseFloat`.
pub(crate) fn parse_float(s: &[u16]) -> f64 {
    let start = s.iter().position(|&c| !is_js_space(c)).unwrap_or(s.len());
    let rest = s.get(start..).unwrap_or(&[]);
    let b: Vec<u8> = rest
        .iter()
        .take_while(|&&c| c < 0x80)
        .map(|&c| c as u8)
        .collect();
    let (sign, body) = match b.first() {
        Some(b'-') => (-1.0, &b[1..]),
        Some(b'+') => (1.0, &b[1..]),
        _ => (1.0, &b[..]),
    };
    if body.starts_with(b"Infinity") {
        return sign * f64::INFINITY;
    }
    let n = decimal_prefix(body);
    if n == 0 {
        return f64::NAN;
    }
    let text = std::str::from_utf8(&body[..n]).unwrap_or("");
    text.parse::<f64>().map(|v| sign * v).unwrap_or(f64::NAN)
}

/// Arbitrary-precision unsigned integer, little-endian base 2^32 (only what the exact
/// decimal expansion needs).
struct BigNat(Vec<u32>);

impl BigNat {
    fn from_u64(v: u64) -> BigNat {
        let mut b = BigNat(vec![v as u32, (v >> 32) as u32]);
        b.trim();
        b
    }

    fn trim(&mut self) {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }

    fn mul_small(&mut self, m: u32) {
        let mut carry = 0u64;
        for limb in &mut self.0 {
            let v = *limb as u64 * m as u64 + carry;
            *limb = v as u32;
            carry = v >> 32;
        }
        if carry > 0 {
            self.0.push(carry as u32);
        }
    }

    fn shl(&mut self, bits: u32) {
        let words = (bits / 32) as usize;
        let rem = bits % 32;
        if rem > 0 {
            let mut carry = 0u32;
            for limb in &mut self.0 {
                let v = ((*limb as u64) << rem) | carry as u64;
                *limb = v as u32;
                carry = (v >> 32) as u32;
            }
            if carry > 0 {
                self.0.push(carry);
            }
        }
        if words > 0 {
            let mut v = vec![0u32; words];
            v.append(&mut self.0);
            self.0 = v;
        }
    }

    /// Divide by `d`, returning the remainder.
    fn div_small(&mut self, d: u32) -> u32 {
        let mut rem = 0u64;
        for limb in self.0.iter_mut().rev() {
            let cur = (rem << 32) | *limb as u64;
            *limb = (cur / d as u64) as u32;
            rem = cur % d as u64;
        }
        self.trim();
        rem as u32
    }

    fn is_zero(&self) -> bool {
        self.0.is_empty()
    }

    fn decimal_digits(mut self) -> Vec<u8> {
        if self.is_zero() {
            return vec![0];
        }
        let mut chunks = Vec::new();
        while !self.is_zero() {
            chunks.push(self.div_small(1_000_000_000));
        }
        let mut out = Vec::new();
        for (i, c) in chunks.iter().rev().enumerate() {
            let s = if i == 0 {
                c.to_string()
            } else {
                format!("{c:09}")
            };
            out.extend(s.bytes().map(|b| b - b'0'));
        }
        out
    }
}

/// Exact decimal expansion of a finite positive `x`: digits (no leading zero) and `n` with
/// `x = 0.d1d2… × 10^n`.
fn exact_digits(x: f64) -> (Vec<u8>, i32) {
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (mant, exp) = if exp_bits == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), exp_bits - 1075)
    };
    let mut n = BigNat::from_u64(mant);
    let (mut digits, point) = if exp >= 0 {
        n.shl(exp as u32);
        let digits = n.decimal_digits();
        let point = digits.len() as i32;
        (digits, point)
    } else {
        // mant / 2^k = mant * 5^k / 10^k
        let k = (-exp) as u32;
        for _ in 0..k {
            n.mul_small(5);
        }
        let digits = n.decimal_digits();
        let point = digits.len() as i32 - k as i32;
        (digits, point)
    };
    let lead = digits.iter().position(|&d| d != 0).unwrap_or(0);
    digits.drain(..lead);
    let point = point - lead as i32;
    while digits.len() > 1 && digits.last() == Some(&0) {
        digits.pop();
    }
    (digits, point)
}

/// Round `digits` (value `0.d… × 10^point`) to `keep` significant digits, half up. Returns
/// exactly `keep` digits (zero-padded), or `[1]` with `point + 1` when `keep` is 0 and the
/// value rounds up, and the new point.
fn round_to(digits: &[u8], point: i32, keep: usize) -> (Vec<u8>, i32) {
    let mut out: Vec<u8> = digits.iter().copied().take(keep).collect();
    out.resize(keep, 0);
    let mut point = point;
    if digits.get(keep).is_some_and(|&d| d >= 5) {
        let mut i = out.len();
        loop {
            if i == 0 {
                out.insert(0, 1);
                if keep > 0 {
                    out.pop();
                }
                point += 1;
                break;
            }
            i -= 1;
            if out[i] == 9 {
                out[i] = 0;
            } else {
                out[i] += 1;
                break;
            }
        }
    }
    (out, point)
}

/// `Number.prototype.toFixed(f)` for finite `x` with `|x| < 1e21`.
pub(crate) fn to_fixed(x: f64, f: u32) -> String {
    let ax = x.abs();
    // n = round-half-up(ax × 10^f) as decimal digits.
    let mut n: Vec<u8> = if ax == 0.0 {
        vec![]
    } else {
        let (digits, point) = exact_digits(ax);
        let keep = point + f as i32;
        if keep < 0 {
            vec![]
        } else {
            let (d, p) = round_to(&digits, point, keep as usize);
            let len = (p + f as i32).max(0) as usize;
            let mut d = d;
            d.resize(len, 0);
            d
        }
    };
    let lead = n.iter().position(|&d| d != 0).unwrap_or(n.len());
    n.drain(..lead);
    let f = f as usize;
    if n.len() < f + 1 {
        let pad = f + 1 - n.len();
        n.splice(0..0, std::iter::repeat_n(0, pad));
    }
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    let split = n.len() - f;
    push_digits(&mut out, &n[..split]);
    if f > 0 {
        out.push('.');
        push_digits(&mut out, &n[split..]);
    }
    out
}

/// `Number.prototype.toExponential(f)`; `f = None` means "as many digits as necessary".
pub(crate) fn to_exponential(x: f64, f: Option<u32>) -> String {
    let neg = x < 0.0;
    let ax = x.abs();
    let (d, n) = if ax == 0.0 {
        (vec![0; f.unwrap_or(0) as usize + 1], 1)
    } else {
        match f {
            None => shortest_digits(ax),
            Some(f) => {
                let (digits, point) = exact_digits(ax);
                round_to(&digits, point, f as usize + 1)
            }
        }
    };
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    push_digits(&mut out, &d[..1]);
    if d.len() > 1 {
        out.push('.');
        push_digits(&mut out, &d[1..]);
    }
    let e = if ax == 0.0 { 0 } else { n - 1 };
    out.push('e');
    out.push(if e >= 0 { '+' } else { '-' });
    out.push_str(&e.abs().to_string());
    out
}

/// `Number.prototype.toPrecision(p)` for finite `x`.
pub(crate) fn to_precision(x: f64, p: u32) -> String {
    let neg = x < 0.0;
    let ax = x.abs();
    let (d, n) = if ax == 0.0 {
        (vec![0; p as usize], 1)
    } else {
        let (digits, point) = exact_digits(ax);
        round_to(&digits, point, p as usize)
    };
    let e = n - 1;
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if e < -6 || e >= p as i32 {
        push_digits(&mut out, &d[..1]);
        if p > 1 {
            out.push('.');
            push_digits(&mut out, &d[1..]);
        }
        out.push('e');
        out.push(if e >= 0 { '+' } else { '-' });
        out.push_str(&e.abs().to_string());
        return out;
    }
    if e == p as i32 - 1 {
        push_digits(&mut out, &d);
    } else if e >= 0 {
        push_digits(&mut out, &d[..(e + 1) as usize]);
        out.push('.');
        push_digits(&mut out, &d[(e + 1) as usize..]);
    } else {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-(e + 1)) as usize));
        push_digits(&mut out, &d);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn to_string() {
        for (x, s) in [
            (1.0, "1"),
            (-1.5, "-1.5"),
            (0.1, "0.1"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (123456789012345680000.0, "123456789012345680000"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (1.2345e-7, "1.2345e-7"),
            (5e-324, "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (0.1 + 0.2, "0.30000000000000004"),
        ] {
            assert_eq!(number_to_string(x), s);
        }
    }

    #[test]
    fn radix() {
        assert_eq!(number_to_radix_string(255.0, 16), "ff");
        assert_eq!(number_to_radix_string(-255.0, 2), "-11111111");
        assert_eq!(number_to_radix_string(0.5, 2), "0.1");
        assert_eq!(number_to_radix_string(3.25, 4), "3.1");
    }

    #[test]
    fn parse() {
        assert_eq!(string_to_number(&u("  12  ")), 12.0);
        assert_eq!(string_to_number(&u("0x1F")), 31.0);
        assert_eq!(string_to_number(&u("")), 0.0);
        assert!(string_to_number(&u("1e")).is_nan());
        assert!(string_to_number(&u("-0x1")).is_nan());
        assert_eq!(string_to_number(&u("-Infinity")), f64::NEG_INFINITY);
        assert!(string_to_number(&u("inf")).is_nan());
        assert_eq!(string_to_number(&u(".5")), 0.5);
        assert_eq!(string_to_number(&u("5.")), 5.0);
        assert!(string_to_number(&u(".")).is_nan());
        assert_eq!(parse_float(&u("  2.5abc")), 2.5);
        assert_eq!(parse_float(&u("1e5x")), 1e5);
        assert_eq!(parse_float(&u("1ex")), 1.0);
        assert!(parse_float(&u("x")).is_nan());
    }

    #[test]
    fn fixed_and_friends() {
        assert_eq!(to_fixed(0.5, 0), "1");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(1000000000000000128.0, 0), "1000000000000000128");
        assert_eq!(to_fixed(0.000001, 2), "0.00");
        assert_eq!(to_fixed(-1.5, 0), "-2");
        assert_eq!(to_fixed(123.456, 2), "123.46");
        assert_eq!(to_fixed(0.0, 2), "0.00");
        assert_eq!(to_fixed(9.995, 2), "9.99");
        assert_eq!(to_fixed(99.5, 0), "100");
        assert_eq!(to_exponential(123456.0, Some(2)), "1.23e+5");
        assert_eq!(to_exponential(0.0, None), "0e+0");
        assert_eq!(to_exponential(1.0, None), "1e+0");
        assert_eq!(to_exponential(-1.5e-7, Some(3)), "-1.500e-7");
        assert_eq!(to_precision(123.456, 4), "123.5");
        assert_eq!(to_precision(0.000123, 2), "0.00012");
        assert_eq!(to_precision(123456.0, 2), "1.2e+5");
        assert_eq!(to_precision(1e-7, 1), "1e-7");
        assert_eq!(to_precision(99.99, 3), "100");
        assert_eq!(to_precision(0.0, 3), "0.00");
    }
}
