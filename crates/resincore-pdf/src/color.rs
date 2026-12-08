//! Colour spaces (ISO 32000-1 §8.6): device spaces, `ICCBased` and `Cal*` by component count
//! (no colour management), `Indexed`, and `Separation` / `DeviceN` through an exponential
//! (type 2) tint transform, otherwise as a grey tint. `Lab` is treated as RGB of its scaled
//! components; `Pattern` paints nothing.

use std::sync::Arc;

use crate::document::Document;
use crate::object::{Dict, Object};

/// A colour space.
#[derive(Clone, Debug, PartialEq)]
pub enum ColorSpace {
    /// One component.
    Gray,
    /// Three components.
    Rgb,
    /// Four components.
    Cmyk,
    /// `Indexed`: base, highest index, lookup bytes.
    Indexed(Arc<ColorSpace>, u32, Arc<[u8]>),
    /// `Separation` / `DeviceN`: component count, alternate space, type 2 tint transform.
    Tint(usize, Arc<ColorSpace>, Option<Exponential>),
    /// `Pattern` (not painted).
    Pattern,
}

/// A type 2 (exponential interpolation) function.
#[derive(Clone, Debug, PartialEq)]
pub struct Exponential {
    c0: Vec<f32>,
    c1: Vec<f32>,
    n: f32,
}

impl ColorSpace {
    /// Number of components.
    pub fn n(&self) -> usize {
        match self {
            ColorSpace::Gray | ColorSpace::Indexed(..) | ColorSpace::Pattern => 1,
            ColorSpace::Rgb => 3,
            ColorSpace::Cmyk => 4,
            ColorSpace::Tint(n, ..) => *n,
        }
    }

    /// The initial colour (black, or index 0).
    pub fn initial(&self) -> Vec<f32> {
        match self {
            ColorSpace::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            ColorSpace::Tint(n, ..) => vec![1.0; *n],
            s => vec![0.0; s.n()],
        }
    }

    /// RGB (0–1) of `c`; `None` for `Pattern`.
    pub fn rgb(&self, c: &[f32]) -> Option<[f32; 3]> {
        let at = |i: usize| c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        Some(match self {
            ColorSpace::Gray => [at(0); 3],
            ColorSpace::Rgb => [at(0), at(1), at(2)],
            ColorSpace::Cmyk => {
                let k = at(3);
                [
                    (1.0 - at(0)) * (1.0 - k),
                    (1.0 - at(1)) * (1.0 - k),
                    (1.0 - at(2)) * (1.0 - k),
                ]
            }
            ColorSpace::Indexed(base, hival, lookup) => {
                let i = c
                    .first()
                    .copied()
                    .unwrap_or(0.0)
                    .round()
                    .clamp(0.0, *hival as f32) as usize;
                let n = base.n();
                let comps: Vec<f32> = (0..n)
                    .map(|k| f32::from(*lookup.get(i * n + k).unwrap_or(&0)) / 255.0)
                    .collect();
                return base.rgb(&comps);
            }
            ColorSpace::Tint(n, alt, func) => {
                if let Some(f) = func
                    && *n == 1
                {
                    let t = at(0);
                    let v: Vec<f32> =
                        f.c0.iter()
                            .zip(&f.c1)
                            .map(|(a, b)| a + t.powf(f.n) * (b - a))
                            .collect();
                    if v.len() == alt.n() {
                        return alt.rgb(&v);
                    }
                }
                let avg = (0..*n).map(at).sum::<f32>() / (*n).max(1) as f32;
                [1.0 - avg; 3]
            }
            ColorSpace::Pattern => return None,
        })
    }
}

fn space_of_name(n: &[u8]) -> Option<ColorSpace> {
    Some(match n {
        b"DeviceGray" | b"G" | b"CalGray" => ColorSpace::Gray,
        b"DeviceRGB" | b"RGB" | b"CalRGB" | b"Lab" => ColorSpace::Rgb,
        b"DeviceCMYK" | b"CMYK" => ColorSpace::Cmyk,
        b"Pattern" => ColorSpace::Pattern,
        _ => return None,
    })
}

/// Resolves a colour space operand or `/ColorSpace` entry. Names that are not device
/// spaces are looked up in the resources' `/ColorSpace` dictionary.
pub fn color_space(doc: &Document, o: &Object, resources: Option<&Dict>, depth: u32) -> ColorSpace {
    if depth > 4 {
        return ColorSpace::Gray;
    }
    let o = doc.resolve(o);
    match &o {
        Object::Name(n) => {
            if let Some(s) = space_of_name(n) {
                return s;
            }
            if let Some(res) = resources
                && let Some(cs) = doc.get_in(res, b"ColorSpace").as_dict()
                && let Some(v) = cs.get(n)
            {
                return color_space(doc, v, None, depth + 1);
            }
            ColorSpace::Gray
        }
        Object::Array(a) => {
            let Some(kind) = a.first().map(|k| doc.resolve(k)) else {
                return ColorSpace::Gray;
            };
            match kind.as_name().unwrap_or(b"") {
                b"ICCBased" => {
                    let s = a.get(1).map(|s| doc.resolve(s)).unwrap_or(Object::Null);
                    let d = s.as_dict();
                    match d.map(|d| doc.get_in(d, b"N")).and_then(|n| n.as_i64()) {
                        Some(1) => ColorSpace::Gray,
                        Some(4) => ColorSpace::Cmyk,
                        Some(3) => ColorSpace::Rgb,
                        _ => d
                            .and_then(|d| d.get(b"Alternate"))
                            .map(|alt| color_space(doc, alt, None, depth + 1))
                            .unwrap_or(ColorSpace::Rgb),
                    }
                }
                b"Indexed" | b"I" => {
                    let base = a
                        .get(1)
                        .map(|b| color_space(doc, b, resources, depth + 1))
                        .unwrap_or(ColorSpace::Rgb);
                    let hival = a
                        .get(2)
                        .and_then(|h| doc.resolve(h).as_i64())
                        .unwrap_or(0)
                        .clamp(0, 255) as u32;
                    let lookup: Arc<[u8]> = match a.get(3).map(|l| doc.resolve(l)) {
                        Some(Object::Str(s)) => s,
                        Some(Object::Stream(s)) => doc
                            .decode(&s)
                            .map(|d| d.data.into())
                            .unwrap_or_else(|_| Arc::from(&[][..])),
                        _ => Arc::from(&[][..]),
                    };
                    ColorSpace::Indexed(Arc::new(base), hival, lookup)
                }
                b"Separation" | b"DeviceN" => {
                    let n = if kind.as_name() == Some(b"DeviceN") {
                        a.get(1)
                            .map(|x| doc.resolve(x))
                            .and_then(|x| x.as_array().map(|v| v.len()))
                            .unwrap_or(1)
                            .clamp(1, 32)
                    } else {
                        1
                    };
                    let alt = a
                        .get(2)
                        .map(|b| color_space(doc, b, resources, depth + 1))
                        .unwrap_or(ColorSpace::Gray);
                    let func = a.get(3).and_then(|f| exponential(doc, f));
                    ColorSpace::Tint(n, Arc::new(alt), func)
                }
                b"Pattern" => ColorSpace::Pattern,
                other => space_of_name(other).unwrap_or(ColorSpace::Gray),
            }
        }
        _ => ColorSpace::Gray,
    }
}

fn exponential(doc: &Document, f: &Object) -> Option<Exponential> {
    let f = doc.resolve(f);
    let d = f.as_dict()?;
    if doc.get_in(d, b"FunctionType").as_i64()? != 2 {
        return None;
    }
    let arr = |k: &[u8], def: f32| -> Vec<f32> {
        doc.get_in(d, k)
            .as_array()
            .map(|a| {
                a.iter()
                    .take(32)
                    .map(|v| v.as_f64().unwrap_or(0.0) as f32)
                    .collect()
            })
            .unwrap_or_else(|| vec![def])
    };
    let c0 = arr(b"C0", 0.0);
    let c1 = arr(b"C1", 1.0);
    if c0.len() != c1.len() {
        return None;
    }
    let n = doc.get_in(d, b"N").as_f64().unwrap_or(1.0) as f32;
    Some(Exponential { c0, c1, n })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        assert_eq!(ColorSpace::Cmyk.rgb(&[0.0, 0.0, 0.0, 1.0]), Some([0.0; 3]));
        assert_eq!(
            ColorSpace::Cmyk.rgb(&[1.0, 0.0, 0.0, 0.0]),
            Some([0.0, 1.0, 1.0])
        );
        let idx = ColorSpace::Indexed(
            Arc::new(ColorSpace::Rgb),
            1,
            Arc::from(&[0, 0, 0, 255, 0, 0][..]),
        );
        assert_eq!(idx.rgb(&[1.0]), Some([1.0, 0.0, 0.0]));
        let sep = ColorSpace::Tint(
            1,
            Arc::new(ColorSpace::Cmyk),
            Some(Exponential {
                c0: vec![0.0; 4],
                c1: vec![0.0, 0.0, 0.0, 1.0],
                n: 1.0,
            }),
        );
        assert_eq!(sep.rgb(&[1.0]), Some([0.0; 3]));
        assert_eq!(ColorSpace::Pattern.rgb(&[0.0]), None);
    }
}
