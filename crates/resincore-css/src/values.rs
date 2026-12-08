//! Basic value types: colors, lengths in 1/64 px fixed point, units.

/// Number of fixed-point units per CSS pixel.
pub const PX: i32 = 64;

/// Largest magnitude of a computed length in 1/64 px (2^24 px, phase-2 design §13).
pub const MAX_LENGTH: i32 = (1 << 24) * PX;

/// A non-premultiplied sRGB color with 8 bits per channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Rgba {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// Alpha (255 = opaque).
    pub a: u8,
}

impl Rgba {
    /// Fully transparent black.
    pub const TRANSPARENT: Rgba = Rgba::new(0, 0, 0, 0);
    /// Opaque black.
    pub const BLACK: Rgba = Rgba::new(0, 0, 0, 255);
    /// Opaque white.
    pub const WHITE: Rgba = Rgba::new(255, 255, 255, 255);

    /// A color from its channels.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// A computed length.
///
/// - `Px` is in 1/64 CSS px (fixed point, so results are the same on every OS).
/// - `Percent` is in 1/64 of a percent (`Percent(6400)` = 100%); resolve it against the
///   containing block with [`Length::resolve`].
/// - `Auto` is `auto`; for `max-width`/`max-height` it means `none`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Length {
    /// `auto` (or `none` for `max-width`/`max-height`).
    #[default]
    Auto,
    /// A length in 1/64 px.
    Px(i32),
    /// A percentage in 1/64 %.
    Percent(i32),
    /// A computed `calc()` with both parts: 1/64 px plus 1/64 % (modern-css design §3).
    Calc(i32, i32),
}

impl Length {
    /// Zero pixels.
    pub const ZERO: Length = Length::Px(0);

    /// Resolve against `basis` (1/64 px). `None` for `auto`.
    pub fn resolve(self, basis: i32) -> Option<i32> {
        match self {
            Length::Auto => None,
            Length::Px(v) => Some(v),
            Length::Percent(p) => {
                let v = (basis as i64 * p as i64) / (100 * PX as i64);
                Some(v.clamp(-(MAX_LENGTH as i64), MAX_LENGTH as i64) as i32)
            }
            Length::Calc(px, p) => {
                let v = px as i64 + (basis as i64 * p as i64) / (100 * PX as i64);
                Some(v.clamp(-(MAX_LENGTH as i64), MAX_LENGTH as i64) as i32)
            }
        }
    }

    /// `true` for `auto`.
    pub fn is_auto(self) -> bool {
        self == Length::Auto
    }
}

/// Units of a specified length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Unit {
    Px,
    Em,
    Rem,
    Ex,
    Ch,
    Vw,
    Vh,
    Vmin,
    Vmax,
    Pt,
    Pc,
    In,
    Cm,
    Mm,
    Q,
    Percent,
}

impl Unit {
    /// Parse a dimension unit (ASCII case-insensitive).
    pub fn from_name(s: &str) -> Option<Unit> {
        let mut buf = [0u8; 4];
        let b = s.as_bytes();
        if b.len() > 4 {
            return None;
        }
        for (d, c) in buf.iter_mut().zip(b) {
            *d = c.to_ascii_lowercase();
        }
        Some(match &buf[..b.len()] {
            b"px" => Unit::Px,
            b"em" => Unit::Em,
            b"rem" => Unit::Rem,
            b"ex" => Unit::Ex,
            b"ch" => Unit::Ch,
            // The small, large and dynamic viewport units are the viewport units here: the
            // viewport has no retractable browser UI.
            b"vw" | b"svw" | b"lvw" | b"dvw" => Unit::Vw,
            b"vh" | b"svh" | b"lvh" | b"dvh" => Unit::Vh,
            b"vmin" => Unit::Vmin,
            b"vmax" => Unit::Vmax,
            b"pt" => Unit::Pt,
            b"pc" => Unit::Pc,
            b"in" => Unit::In,
            b"cm" => Unit::Cm,
            b"mm" => Unit::Mm,
            b"q" => Unit::Q,
            _ => return None,
        })
    }

    /// Lowercase name (used by the UA sheet compiler checks and debug output).
    #[allow(dead_code)]
    pub fn name(self) -> &'static str {
        match self {
            Unit::Px => "px",
            Unit::Em => "em",
            Unit::Rem => "rem",
            Unit::Ex => "ex",
            Unit::Ch => "ch",
            Unit::Vw => "vw",
            Unit::Vh => "vh",
            Unit::Vmin => "vmin",
            Unit::Vmax => "vmax",
            Unit::Pt => "pt",
            Unit::Pc => "pc",
            Unit::In => "in",
            Unit::Cm => "cm",
            Unit::Mm => "mm",
            Unit::Q => "q",
            Unit::Percent => "%",
        }
    }
}

/// Round `v` (in px) to 1/64 px, clamped to ±[`MAX_LENGTH`]. NaN becomes 0.
pub(crate) fn to_fixed(v: f64) -> i32 {
    let f = (v * PX as f64).round();
    if f.is_nan() {
        0
    } else {
        f.clamp(-(MAX_LENGTH as f64), MAX_LENGTH as f64) as i32
    }
}

/// Lowercase ASCII `s` into `buf`; `None` if it does not fit.
pub(crate) fn lower_into<'b>(s: &str, buf: &'b mut [u8]) -> Option<&'b str> {
    let b = s.as_bytes();
    if b.len() > buf.len() {
        return None;
    }
    let out = buf.get_mut(..b.len())?;
    for (d, c) in out.iter_mut().zip(b) {
        *d = c.to_ascii_lowercase();
    }
    core::str::from_utf8(out).ok()
}
