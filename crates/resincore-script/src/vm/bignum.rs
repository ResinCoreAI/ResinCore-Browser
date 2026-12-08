//! Arbitrary-precision integers for `BigInt` (phase-4 design §9.2 group 6, WP-B3).
//!
//! Sign and magnitude, with the magnitude in little-endian 32-bit limbs and no high zero
//! limbs (zero has no limbs and is never negative). Every result is bounded by
//! [`MAX_BITS`]: an operation whose result would be larger fails with [`TooBig`] before it
//! allocates, so the caller can throw a `RangeError`. The algorithms are the schoolbook ones
//! (Knuth vol. 2 §4.3.1); with the size bound the worst case stays well under a second.

use std::cmp::Ordering;

/// Largest magnitude in bits (V8 allows 2^30; this engine keeps the quadratic algorithms
/// cheap instead).
pub(crate) const MAX_BITS: u64 = 1 << 20;

/// The result would exceed [`MAX_BITS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooBig;

/// A BigInt value.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub(crate) struct BigInt {
    neg: bool,
    mag: Vec<u32>,
}

fn trim(v: &mut Vec<u32>) {
    while v.last() == Some(&0) {
        v.pop();
    }
}

fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    if a.len() != b.len() {
        return a.len().cmp(&b.len());
    }
    for (x, y) in a.iter().rev().zip(b.iter().rev()) {
        if x != y {
            return x.cmp(y);
        }
    }
    Ordering::Equal
}

fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let (a, b) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut out = Vec::with_capacity(a.len() + 1);
    let mut carry = 0u64;
    for (i, &x) in a.iter().enumerate() {
        let s = x as u64 + b.get(i).copied().unwrap_or(0) as u64 + carry;
        out.push(s as u32);
        carry = s >> 32;
    }
    if carry != 0 {
        out.push(carry as u32);
    }
    out
}

/// `a - b` for `|a| >= |b|`.
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, &x) in a.iter().enumerate() {
        let mut d = x as i64 - b.get(i).copied().unwrap_or(0) as i64 - borrow;
        if d < 0 {
            d += 1 << 32;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out.push(d as u32);
    }
    trim(&mut out);
    out
}

fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        if x == 0 {
            continue;
        }
        let mut carry = 0u64;
        for (j, &y) in b.iter().enumerate() {
            let k = i + j;
            let t = x as u64 * y as u64 + out[k] as u64 + carry;
            out[k] = t as u32;
            carry = t >> 32;
        }
        let mut k = i + b.len();
        while carry != 0 && k < out.len() {
            let t = out[k] as u64 + carry;
            out[k] = t as u32;
            carry = t >> 32;
            k += 1;
        }
    }
    trim(&mut out);
    out
}

/// Divide by one limb: quotient and remainder.
fn divrem_small(a: &[u32], d: u32) -> (Vec<u32>, u32) {
    let mut q = vec![0u32; a.len()];
    let mut r = 0u64;
    for i in (0..a.len()).rev() {
        let cur = (r << 32) | a[i] as u64;
        q[i] = (cur / d as u64) as u32;
        r = cur % d as u64;
    }
    trim(&mut q);
    (q, r as u32)
}

fn shl_mag(a: &[u32], n: u64) -> Vec<u32> {
    if a.is_empty() {
        return Vec::new();
    }
    let limbs = (n / 32) as usize;
    let bits = (n % 32) as u32;
    let mut out = vec![0u32; limbs];
    out.reserve(a.len() + 1);
    if bits == 0 {
        out.extend_from_slice(a);
    } else {
        let mut carry = 0u32;
        for &x in a {
            out.push((x << bits) | carry);
            carry = x >> (32 - bits);
        }
        if carry != 0 {
            out.push(carry);
        }
    }
    out
}

/// `a >> n` on the magnitude, and whether any 1 bit was shifted out.
fn shr_mag(a: &[u32], n: u64) -> (Vec<u32>, bool) {
    let limbs = (n / 32) as usize;
    if limbs >= a.len() {
        return (Vec::new(), !a.is_empty());
    }
    let bits = (n % 32) as u32;
    let mut lost = a[..limbs].iter().any(|&x| x != 0);
    let src = &a[limbs..];
    let mut out = Vec::with_capacity(src.len());
    if bits == 0 {
        out.extend_from_slice(src);
    } else {
        lost |= src[0] & ((1u32 << bits) - 1) != 0;
        for i in 0..src.len() {
            let hi = src.get(i + 1).copied().unwrap_or(0);
            out.push((src[i] >> bits) | (hi << (32 - bits)));
        }
    }
    trim(&mut out);
    (out, lost)
}

/// Knuth algorithm D: `(a / b, a % b)` on magnitudes, `b` non-empty.
fn divrem_mag(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if cmp_mag(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    if b.len() == 1 {
        let (q, r) = divrem_small(a, b[0]);
        let r = if r == 0 { Vec::new() } else { vec![r] };
        return (q, r);
    }
    let s = b.last().map_or(0, |x| x.leading_zeros()) as u64;
    let v = shl_mag(b, s);
    let mut u = shl_mag(a, s);
    if u.len() == a.len() {
        u.push(0);
    }
    let n = v.len();
    let m = u.len() - n - 1;
    let mut q = vec![0u32; m + 1];
    let vtop = v[n - 1] as u64;
    let vnext = v[n - 2] as u64;
    for j in (0..=m).rev() {
        let num = ((u[j + n] as u64) << 32) | u[j + n - 1] as u64;
        let mut qhat = num / vtop;
        let mut rhat = num % vtop;
        while qhat >= 1 << 32 || qhat * vnext > ((rhat << 32) | u[j + n - 2] as u64) {
            qhat -= 1;
            rhat += vtop;
            if rhat >= 1 << 32 {
                break;
            }
        }
        // u[j..=j+n] -= qhat * v
        let mut borrow = 0i64;
        let mut carry = 0u64;
        for i in 0..n {
            let p = qhat * v[i] as u64 + carry;
            carry = p >> 32;
            let t = u[i + j] as i64 - borrow - (p & 0xFFFF_FFFF) as i64;
            if t < 0 {
                u[i + j] = (t + (1 << 32)) as u32;
                borrow = 1;
            } else {
                u[i + j] = t as u32;
                borrow = 0;
            }
        }
        let t = u[j + n] as i64 - borrow - carry as i64;
        if t < 0 {
            u[j + n] = (t + (1 << 32)) as u32;
            // Added back: qhat was one too large.
            qhat -= 1;
            let mut c = 0u64;
            for i in 0..n {
                let s2 = u[i + j] as u64 + v[i] as u64 + c;
                u[i + j] = s2 as u32;
                c = s2 >> 32;
            }
            u[j + n] = (u[j + n] as u64 + c) as u32;
        } else {
            u[j + n] = t as u32;
        }
        q[j] = qhat as u32;
    }
    trim(&mut q);
    u.truncate(n);
    trim(&mut u);
    let (r, _) = shr_mag(&u, s);
    (q, r)
}

fn bits_of(mag: &[u32]) -> u64 {
    match mag.last() {
        None => 0,
        Some(&top) => (mag.len() as u64 - 1) * 32 + (32 - top.leading_zeros() as u64),
    }
}

fn check(mag: Vec<u32>) -> Result<Vec<u32>, TooBig> {
    if bits_of(&mag) > MAX_BITS {
        Err(TooBig)
    } else {
        Ok(mag)
    }
}

/// Two's-complement limbs of `x` over `n` limbs (`n` larger than the magnitude).
fn twos(x: &BigInt, n: usize) -> Vec<u32> {
    let mut out = x.mag.clone();
    out.resize(n, 0);
    if x.neg {
        let mut carry = 1u64;
        for l in &mut out {
            let t = (!*l) as u64 + carry;
            *l = t as u32;
            carry = t >> 32;
        }
    }
    out
}

/// The value of two's-complement limbs (sign from the top bit).
fn from_twos(mut v: Vec<u32>) -> BigInt {
    let neg = v.last().is_some_and(|&t| t & 0x8000_0000 != 0);
    if neg {
        let mut carry = 1u64;
        for l in &mut v {
            let t = (!*l) as u64 + carry;
            *l = t as u32;
            carry = t >> 32;
        }
    }
    BigInt::make(neg, v)
}

impl BigInt {
    fn make(neg: bool, mut mag: Vec<u32>) -> BigInt {
        trim(&mut mag);
        let neg = neg && !mag.is_empty();
        BigInt { neg, mag }
    }

    pub(crate) fn zero() -> BigInt {
        BigInt::default()
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.mag.is_empty()
    }

    pub(crate) fn is_negative(&self) -> bool {
        self.neg
    }

    /// Approximate heap size in bytes.
    pub(crate) fn approx_bytes(&self) -> usize {
        24 + self.mag.capacity() * 4
    }

    pub(crate) fn from_u64(n: u64) -> BigInt {
        BigInt::make(false, vec![n as u32, (n >> 32) as u32])
    }

    pub(crate) fn from_i64(n: i64) -> BigInt {
        let mut b = BigInt::from_u64(n.unsigned_abs());
        b.neg = n < 0 && !b.mag.is_empty();
        b
    }

    /// An integral, finite `f64` (the caller checks).
    pub(crate) fn from_f64(x: f64) -> BigInt {
        if x == 0.0 || !x.is_finite() {
            return BigInt::zero();
        }
        let bits = x.to_bits();
        let neg = bits >> 63 != 0;
        let exp = ((bits >> 52) & 0x7FF) as i64;
        let frac = bits & ((1 << 52) - 1);
        let (m, e) = if exp == 0 {
            (frac, -1074)
        } else {
            (frac | (1 << 52), exp - 1075)
        };
        let mag = if e >= 0 {
            shl_mag(&BigInt::from_u64(m).mag, e as u64)
        } else {
            shr_mag(&BigInt::from_u64(m).mag, (-e) as u64).0
        };
        BigInt::make(neg, mag)
    }

    /// The nearest `f64` (ties to even), ±∞ beyond the range.
    pub(crate) fn to_f64(&self) -> f64 {
        let bits = bits_of(&self.mag);
        let mag = if bits <= 64 {
            self.low_u64() as f64
        } else {
            let shift = bits - 64;
            let (top, lost) = shr_mag(&self.mag, shift);
            let mut m = top.first().copied().unwrap_or(0) as u64
                | (top.get(1).copied().unwrap_or(0) as u64) << 32;
            if lost {
                m |= 1;
            }
            if shift > 1100 {
                f64::INFINITY
            } else {
                (m as f64) * 2f64.powi(shift as i32)
            }
        };
        if self.neg { -mag } else { mag }
    }

    /// The low 64 bits of the magnitude.
    fn low_u64(&self) -> u64 {
        self.mag.first().copied().unwrap_or(0) as u64
            | (self.mag.get(1).copied().unwrap_or(0) as u64) << 32
    }

    /// `BigInt::asUintN(64, x)` as a `u64`.
    pub(crate) fn to_u64_wrapping(&self) -> u64 {
        let m = self.low_u64();
        if self.neg { m.wrapping_neg() } else { m }
    }

    /// The value as an `i64` when it fits.
    pub(crate) fn to_i64(&self) -> Option<i64> {
        if self.mag.len() > 2 {
            return None;
        }
        let m = self.low_u64();
        if self.neg {
            if m <= 1 << 63 {
                Some((m as i64).wrapping_neg())
            } else {
                None
            }
        } else {
            i64::try_from(m).ok()
        }
    }

    pub(crate) fn neg(&self) -> BigInt {
        BigInt::make(!self.neg, self.mag.clone())
    }

    pub(crate) fn add(&self, o: &BigInt) -> Result<BigInt, TooBig> {
        if self.neg == o.neg {
            return Ok(BigInt::make(self.neg, check(add_mag(&self.mag, &o.mag))?));
        }
        match cmp_mag(&self.mag, &o.mag) {
            Ordering::Equal => Ok(BigInt::zero()),
            Ordering::Greater => Ok(BigInt::make(self.neg, sub_mag(&self.mag, &o.mag))),
            Ordering::Less => Ok(BigInt::make(o.neg, sub_mag(&o.mag, &self.mag))),
        }
    }

    pub(crate) fn sub(&self, o: &BigInt) -> Result<BigInt, TooBig> {
        self.add(&o.neg())
    }

    pub(crate) fn mul(&self, o: &BigInt) -> Result<BigInt, TooBig> {
        if bits_of(&self.mag) + bits_of(&o.mag) > MAX_BITS + 1 {
            return Err(TooBig);
        }
        Ok(BigInt::make(
            self.neg != o.neg,
            check(mul_mag(&self.mag, &o.mag))?,
        ))
    }

    /// Truncating division and remainder; `None` when `o` is zero.
    pub(crate) fn divrem(&self, o: &BigInt) -> Option<(BigInt, BigInt)> {
        if o.is_zero() {
            return None;
        }
        let (q, r) = divrem_mag(&self.mag, &o.mag);
        Some((
            BigInt::make(self.neg != o.neg, q),
            BigInt::make(self.neg, r),
        ))
    }

    /// `self ** e` for `e >= 0`.
    pub(crate) fn pow(&self, e: &BigInt) -> Result<BigInt, TooBig> {
        if e.is_zero() {
            return Ok(BigInt::from_u64(1));
        }
        if self.is_zero() {
            return Ok(BigInt::zero());
        }
        let odd = e.mag[0] & 1 == 1;
        if self.mag.len() == 1 && self.mag[0] == 1 {
            return Ok(if self.neg && odd {
                self.clone()
            } else {
                BigInt::from_u64(1)
            });
        }
        let Some(n) = e.to_i64() else {
            return Err(TooBig);
        };
        let bits = bits_of(&self.mag);
        if (bits - 1).saturating_mul(n as u64) > MAX_BITS {
            return Err(TooBig);
        }
        // Powers of two: one shift.
        if self.mag.iter().rev().skip(1).all(|&x| x == 0)
            && self.mag[self.mag.len() - 1].is_power_of_two()
        {
            let mag = check(shl_mag(&[1], (bits - 1) * n as u64))?;
            return Ok(BigInt::make(self.neg && odd, mag));
        }
        let mut result = BigInt::from_u64(1);
        let mut base = self.clone();
        let mut k = n as u64;
        loop {
            if k & 1 == 1 {
                result = result.mul(&base)?;
            }
            k >>= 1;
            if k == 0 {
                break;
            }
            base = base.mul(&base)?;
        }
        Ok(result)
    }

    /// `self << n` (a negative `n` shifts right, rounding toward −∞).
    pub(crate) fn shl(&self, n: &BigInt) -> Result<BigInt, TooBig> {
        if n.neg {
            return Ok(self.shr_by(n.mag_u64().unwrap_or(u64::MAX)));
        }
        if self.is_zero() {
            return Ok(BigInt::zero());
        }
        let Some(k) = n.mag_u64() else {
            return Err(TooBig);
        };
        if k > MAX_BITS {
            return Err(TooBig);
        }
        Ok(BigInt::make(self.neg, check(shl_mag(&self.mag, k))?))
    }

    /// `self >> n` (sign-propagating).
    pub(crate) fn shr(&self, n: &BigInt) -> Result<BigInt, TooBig> {
        self.shl(&n.neg())
    }

    fn mag_u64(&self) -> Option<u64> {
        if self.mag.len() > 2 {
            None
        } else {
            Some(self.low_u64())
        }
    }

    fn shr_by(&self, k: u64) -> BigInt {
        let (q, lost) = shr_mag(&self.mag, k);
        let r = BigInt::make(self.neg, q);
        if self.neg && lost {
            // Floor toward −∞.
            r.sub(&BigInt::from_u64(1)).unwrap_or_default()
        } else {
            r
        }
    }

    fn bitwise(&self, o: &BigInt, f: impl Fn(u32, u32) -> u32) -> BigInt {
        let n = self.mag.len().max(o.mag.len()) + 1;
        let a = twos(self, n);
        let b = twos(o, n);
        from_twos(a.iter().zip(&b).map(|(&x, &y)| f(x, y)).collect())
    }

    pub(crate) fn and(&self, o: &BigInt) -> BigInt {
        self.bitwise(o, |x, y| x & y)
    }

    pub(crate) fn or(&self, o: &BigInt) -> BigInt {
        self.bitwise(o, |x, y| x | y)
    }

    pub(crate) fn xor(&self, o: &BigInt) -> BigInt {
        self.bitwise(o, |x, y| x ^ y)
    }

    /// `~x` = `-x - 1`.
    pub(crate) fn not(&self) -> BigInt {
        self.neg().sub(&BigInt::from_u64(1)).unwrap_or_default()
    }

    /// `BigInt.asUintN(bits, self)`.
    pub(crate) fn as_uint_n(&self, bits: u64) -> Result<BigInt, TooBig> {
        if bits == 0 {
            return Ok(BigInt::zero());
        }
        if !self.neg && bits_of(&self.mag) <= bits {
            return Ok(self.clone());
        }
        if bits > MAX_BITS {
            return Err(TooBig);
        }
        let n = bits.div_ceil(32) as usize;
        let mut v = twos(self, n.max(self.mag.len() + 1));
        v.truncate(n);
        let rem = bits % 32;
        if rem != 0 {
            if let Some(top) = v.last_mut() {
                *top &= (1u32 << rem) - 1;
            }
        }
        Ok(BigInt::make(false, v))
    }

    /// `BigInt.asIntN(bits, self)`.
    pub(crate) fn as_int_n(&self, bits: u64) -> Result<BigInt, TooBig> {
        if bits == 0 {
            return Ok(BigInt::zero());
        }
        // Fits already: -2^(bits-1) <= x < 2^(bits-1).
        let b = bits_of(&self.mag);
        if b < bits {
            return Ok(self.clone());
        }
        if self.neg
            && b == bits
            && self.mag.iter().rev().skip(1).all(|&x| x == 0)
            && self.mag.last().is_some_and(|t| t.is_power_of_two())
        {
            return Ok(self.clone());
        }
        let u = self.as_uint_n(bits)?;
        if bits_of(&u.mag) == bits {
            // Top bit set: subtract 2^bits.
            let p = BigInt::make(false, shl_mag(&[1], bits));
            u.sub(&p)
        } else {
            Ok(u)
        }
    }

    pub(crate) fn cmp(&self, o: &BigInt) -> Ordering {
        match (self.neg, o.neg) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => cmp_mag(&self.mag, &o.mag),
            (true, true) => cmp_mag(&o.mag, &self.mag),
        }
    }

    /// Compare with a number; `None` when `x` is NaN.
    pub(crate) fn cmp_f64(&self, x: f64) -> Option<Ordering> {
        if x.is_nan() {
            return None;
        }
        if x == f64::INFINITY {
            return Some(Ordering::Less);
        }
        if x == f64::NEG_INFINITY {
            return Some(Ordering::Greater);
        }
        let f = x.floor();
        match self.cmp(&BigInt::from_f64(f)) {
            Ordering::Equal if f != x => Some(Ordering::Less),
            o => Some(o),
        }
    }

    /// `ToString` in `radix` (2..=36).
    pub(crate) fn to_string_radix(&self, radix: u32) -> String {
        const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        if self.is_zero() {
            return "0".into();
        }
        // Largest power of the radix in one limb, and its digit count.
        let mut chunk = radix;
        let mut per = 1usize;
        while (chunk as u64) * (radix as u64) <= u32::MAX as u64 {
            chunk *= radix;
            per += 1;
        }
        let mut digits: Vec<u8> = Vec::new();
        let mut cur = self.mag.clone();
        while !cur.is_empty() {
            let (q, mut r) = divrem_small(&cur, chunk);
            cur = q;
            for _ in 0..per {
                digits.push(DIGITS[(r % radix) as usize]);
                r /= radix;
                if cur.is_empty() && r == 0 {
                    break;
                }
            }
        }
        while digits.len() > 1 && digits.last() == Some(&b'0') {
            digits.pop();
        }
        if self.neg {
            digits.push(b'-');
        }
        digits.reverse();
        String::from_utf8(digits).unwrap_or_default()
    }

    /// Digits in `radix` (no sign, no prefix, no separators); `None` on a bad digit or an
    /// empty string.
    pub(crate) fn parse_digits(digits: &[u16], radix: u32) -> Option<Result<BigInt, TooBig>> {
        if digits.is_empty() {
            return None;
        }
        let bits_per = 32 - (radix - 1).leading_zeros() as u64;
        if (digits.len() as u64).saturating_mul(bits_per) > MAX_BITS + 64 {
            // Leading zeros could still make it fit; strip them first.
            let first = digits.iter().position(|&c| c != b'0' as u16)?;
            if (digits.len() - first) as u64 * bits_per.saturating_sub(1).max(1) > MAX_BITS + 64 {
                return Some(Err(TooBig));
            }
        }
        let mut mag: Vec<u32> = Vec::new();
        for &c in digits {
            let d = char::from_u32(c as u32)?.to_digit(radix)?;
            // mag = mag * radix + d
            let mut carry = d as u64;
            for l in &mut mag {
                let t = *l as u64 * radix as u64 + carry;
                *l = t as u32;
                carry = t >> 32;
            }
            if carry != 0 {
                mag.push(carry as u32);
            }
        }
        Some(check(mag).map(|m| BigInt::make(false, m)))
    }

    /// `StringToBigInt` (§7.1.14): `None` when the string is not a valid integer literal.
    pub(crate) fn from_string(s: &[u16]) -> Option<Result<BigInt, TooBig>> {
        let s = super::numconv::trim_js(s);
        if s.is_empty() {
            return Some(Ok(BigInt::zero()));
        }
        let lower = |c: u16| c | 0x20;
        if s.len() > 2 && s[0] == b'0' as u16 {
            let radix = match lower(s[1]) {
                0x78 => Some(16), // x
                0x6F => Some(8),  // o
                0x62 => Some(2),  // b
                _ => None,
            };
            if let Some(r) = radix {
                return BigInt::parse_digits(&s[2..], r);
            }
        }
        let (neg, digits) = match s[0] {
            0x2D => (true, &s[1..]),
            0x2B => (false, &s[1..]),
            _ => (false, s),
        };
        let v = BigInt::parse_digits(digits, 10)?;
        Some(v.map(|b| if neg { b.neg() } else { b }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> BigInt {
        let u: Vec<u16> = s.encode_utf16().collect();
        BigInt::from_string(&u).unwrap().unwrap()
    }

    #[test]
    fn round_trip_and_arith() {
        let a = p("123456789012345678901234567890");
        assert_eq!(a.to_string_radix(10), "123456789012345678901234567890");
        assert_eq!(p("0x10").to_string_radix(10), "16");
        assert_eq!(p("-16").to_string_radix(16), "-10");
        let b = p("987654321098765432109876543210");
        assert_eq!(
            a.mul(&b).unwrap().to_string_radix(10),
            "121932631137021795226185032733622923332237463801111263526900"
        );
        let (q, r) = b.divrem(&a).unwrap();
        assert_eq!(q.to_string_radix(10), "8");
        assert_eq!(r.to_string_radix(10), "9000000000900000000090");
        let big = p("340282366920938463463374607431768211457");
        let d = p("18446744073709551617");
        let (q, r) = big.divrem(&d).unwrap();
        assert_eq!(q.to_string_radix(10), "18446744073709551615");
        assert_eq!(r.to_string_radix(10), "2");
        assert_eq!(p("-7").divrem(&p("2")).unwrap().1.to_string_radix(10), "-1");
        assert_eq!(p("-5").shr(&p("1")).unwrap().to_string_radix(10), "-3");
        assert_eq!(p("-1").and(&p("255")).to_string_radix(10), "255");
        assert_eq!(p("5").not().to_string_radix(10), "-6");
        assert_eq!(p("255").as_int_n(8).unwrap().to_string_radix(10), "-1");
        assert_eq!(
            p("-1").as_uint_n(64).unwrap().to_string_radix(16),
            "ffffffffffffffff"
        );
        assert_eq!(p("-128").as_int_n(8).unwrap().to_string_radix(10), "-128");
        assert_eq!(
            p("2").pow(&p("100")).unwrap().to_string_radix(16),
            format!("1{}", "0".repeat(25))
        );
        assert_eq!(p("3").pow(&p("5")).unwrap().to_string_radix(10), "243");
        assert_eq!(p("9007199254740993").to_f64(), 9007199254740992.0);
        assert_eq!(p("9007199254740995").to_f64(), 9007199254740996.0);
        assert_eq!(
            BigInt::from_f64(1e21).to_string_radix(10),
            "1000000000000000000000"
        );
        assert_eq!(p("1").cmp_f64(1.5), Some(Ordering::Less));
        assert_eq!(p("-2").cmp_f64(-1.5), Some(Ordering::Less));
        assert!(BigInt::from_string(&"1n".encode_utf16().collect::<Vec<_>>()).is_none());
        assert!(BigInt::from_string(&"-0x1".encode_utf16().collect::<Vec<_>>()).is_none());
    }
}
