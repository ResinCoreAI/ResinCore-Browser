//! Deterministic box-filter reduction (design §7: "box filter, the same result on every OS").
//!
//! Each output pixel is the area-weighted mean of the source pixels it covers. Everything is
//! integer arithmetic, so the output is bit-identical on every OS and CPU:
//!
//! - Along an axis of `n` source pixels reduced to `m` (`m <= n`), source pixel `j` spans
//!   `[j·m, (j+1)·m)` and output pixel `i` spans `[i·n, (i+1)·n)` in the same integer units;
//!   the weight of `j` in `i` is the length of the overlap, and the weights of `i` sum to `n`.
//! - The horizontal pass keeps 8 fractional bits: `h = round(256 · Σ v·w / n)` (≤ 65,280).
//! - The vertical pass rounds to 8 bits: `out = round(Σ h·w / (256 · n'))`.
//! - Rounding is half up (`(x + d/2) / d`). Both passes are monotone and use the same weights
//!   for every channel, so premultiplied input (each colour ≤ alpha) stays premultiplied.
//!
//! Work is `O(width · height)` of the source per pass; memory is one intermediate of
//! `out_width × src_height × 4` `u16`.

use crate::Bitmap;

/// Weights of one output pixel: source index of the first contributor and the overlaps.
struct Taps {
    first: usize,
    weights: Vec<u32>,
}

/// Taps for reducing `n` source pixels to `m` (`1 <= m <= n`). The weights of each output
/// pixel sum to `n`.
fn taps(n: usize, m: usize) -> Vec<Taps> {
    (0..m)
        .map(|i| {
            let lo = i * n; // output span in units where one source pixel is `m` long
            let hi = lo + n;
            let first = lo / m;
            let last = (hi - 1) / m; // inclusive
            let weights = (first..=last)
                .map(|j| {
                    let s = (j * m).max(lo);
                    let e = ((j + 1) * m).min(hi);
                    (e - s) as u32
                })
                .collect();
            Taps { first, weights }
        })
        .collect()
}

/// `src` reduced to `width × height` (each at most the source size and at least 1), or `None`
/// if the request is invalid (enlarging, zero size, or a source whose buffer does not match
/// its size).
pub fn box_reduce(src: &Bitmap, width: u32, height: u32) -> Option<Bitmap> {
    let (sw, sh) = (src.width as usize, src.height as usize);
    let (dw, dh) = (width as usize, height as usize);
    if dw == 0 || dh == 0 || dw > sw || dh > sh || src.rgba.len() != sw.checked_mul(sh)? * 4 {
        return None;
    }
    if (dw, dh) == (sw, sh) {
        return Some(src.clone());
    }
    // Horizontal: sw → dw for each of the sh rows; 8 fractional bits.
    let tx = taps(sw, dw);
    let mut mid = vec![0u16; dw * sh * 4];
    let half_x = sw as u64 / 2;
    for y in 0..sh {
        let row = src.rgba.get(y * sw * 4..(y + 1) * sw * 4)?;
        let out = mid.get_mut(y * dw * 4..(y + 1) * dw * 4)?;
        for (o, t) in out.chunks_exact_mut(4).zip(&tx) {
            let mut acc = [0u64; 4];
            for (k, &w) in t.weights.iter().enumerate() {
                let p = (t.first + k) * 4;
                let px = row.get(p..p + 4)?;
                for c in 0..4 {
                    acc[c] += u64::from(px[c]) * u64::from(w);
                }
            }
            for c in 0..4 {
                o[c] = ((acc[c] * 256 + half_x) / sw as u64) as u16;
            }
        }
    }
    // Vertical: sh → dh for each of the dw columns; back to 8 bits.
    let ty = taps(sh, dh);
    let mut rgba = vec![0u8; dw * dh * 4];
    let div = 256 * sh as u64;
    let half_y = div / 2;
    for (y, t) in ty.iter().enumerate() {
        let out = rgba.get_mut(y * dw * 4..(y + 1) * dw * 4)?;
        for (x, o) in out.chunks_exact_mut(4).enumerate() {
            let mut acc = [0u64; 4];
            for (k, &w) in t.weights.iter().enumerate() {
                let p = ((t.first + k) * dw + x) * 4;
                let px = mid.get(p..p + 4)?;
                for c in 0..4 {
                    acc[c] += u64::from(px[c]) * u64::from(w);
                }
            }
            for c in 0..4 {
                o[c] = ((acc[c] + half_y) / div).min(255) as u8;
            }
        }
    }
    Some(Bitmap {
        width,
        height,
        rgba,
    })
}

/// FNV-1a 64 of `bytes` (fixed-hash tests of the resampler; not for security).
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(width: u32, height: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Bitmap {
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&f(x, y));
            }
        }
        Bitmap {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn taps_sum_to_source_length() {
        for n in 1..40 {
            for m in 1..=n {
                let t = taps(n, m);
                assert_eq!(t.len(), m);
                for tp in &t {
                    assert_eq!(tp.weights.iter().sum::<u32>() as usize, n, "{n}->{m}");
                    assert!(tp.first + tp.weights.len() <= n);
                    assert!(tp.weights.iter().all(|&w| w > 0));
                }
            }
        }
    }

    #[test]
    fn exact_means() {
        // 2×1 → 1×1: mean of 10 and 21 = 15.5 → 16 (half up).
        let b = bitmap(2, 1, |x, _| [10 + 11 * x as u8, 0, 255, 255]);
        let r = box_reduce(&b, 1, 1).unwrap();
        assert_eq!(r.rgba, vec![16, 0, 255, 255]);
        // 3×1 → 2×1: output 0 = (2·a + 1·b) / 3, output 1 = (1·b + 2·c) / 3.
        let b = bitmap(3, 1, |x, _| [[0, 90, 255][x as usize], 0, 0, 255]);
        let r = box_reduce(&b, 2, 1).unwrap();
        assert_eq!(r.rgba, vec![30, 0, 0, 255, 200, 0, 0, 255]);
        // 4×4 → 2×2 checkerboard of 0/255 gives 128 (127.5 rounds up) everywhere.
        let b = bitmap(4, 4, |x, y| {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            [v, v, v, 255]
        });
        let r = box_reduce(&b, 2, 2).unwrap();
        assert!(r.rgba.chunks_exact(4).all(|p| p == [128, 128, 128, 255]));
    }

    #[test]
    fn constant_stays_constant_and_premultiplied_stays_valid() {
        let b = bitmap(37, 23, |_, _| [77, 33, 200, 211]);
        for (w, h) in [(1, 1), (5, 7), (36, 22), (37, 1), (1, 23)] {
            let r = box_reduce(&b, w, h).unwrap();
            assert_eq!(r.rgba.len(), (w * h * 4) as usize);
            assert!(r.rgba.chunks_exact(4).all(|p| p == [77, 33, 200, 211]));
        }
        // Premultiplied noise: every channel ≤ alpha before, so after.
        let b = bitmap(53, 41, |x, y| {
            let a = ((x * 31 + y * 17) % 256) as u8;
            let c = |k: u32| ((u32::from(a) * ((x * k + y) % 256)) / 255) as u8;
            [c(3), c(5), c(7), a]
        });
        for (w, h) in [(1, 1), (7, 3), (26, 20), (52, 40)] {
            let r = box_reduce(&b, w, h).unwrap();
            for p in r.rgba.chunks_exact(4) {
                assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "{p:?}");
            }
        }
    }

    #[test]
    fn refuses_bad_requests() {
        let b = bitmap(4, 4, |_, _| [0, 0, 0, 0]);
        assert!(box_reduce(&b, 0, 1).is_none());
        assert!(box_reduce(&b, 5, 1).is_none());
        assert!(box_reduce(&b, 1, 5).is_none());
        let bad = Bitmap {
            width: 4,
            height: 4,
            rgba: vec![0; 3],
        };
        assert!(box_reduce(&bad, 1, 1).is_none());
        assert_eq!(box_reduce(&b, 4, 4).unwrap(), b);
    }

    /// Fixed hashes: the integer filter gives these bytes on every OS and CPU (CI runs this on
    /// Windows, Linux and macOS). A change here is a change of output and needs a reason.
    #[test]
    fn fixed_hashes() {
        let src = bitmap(257, 129, |x, y| {
            let a = ((x * 7 + y * 13) % 256) as u8;
            let c = |k: u32| ((u32::from(a) * ((x * k + y * 3) % 256)) / 255) as u8;
            [c(1), c(2), c(5), a]
        });
        assert_eq!(fnv1a64(&src.rgba), 0xf0fd_4d3a_6ed6_b297, "source");
        let cases: [(u32, u32, u64); 5] = [
            (128, 64, 0xfb0b_53f6_acfe_d021),
            (100, 100, 0x51d7_9755_409f_060a),
            (1, 1, 0x7215_3023_5b22_a491),
            (256, 3, 0xff15_7e79_296d_4a73),
            (17, 129, 0xa0c7_f7fd_57fd_c7bd),
        ];
        for (w, h, want) in cases {
            let r = box_reduce(&src, w, h).unwrap();
            assert_eq!(fnv1a64(&r.rgba), want, "{w}x{h}");
        }
    }
}
