//! Box decoration values (modern-css design §5): `background-image` gradients, `box-shadow`
//! and `border-*-radius`.
//!
//! Like grid values, these are kept in the sheet as items ([`crate::sheet::Value::Tokens`]) and
//! parsed again when computed, with lengths and colors computed then: the parsers take a
//! length converter ([`LenFn`]) and a color converter ([`ColorFn`]); validation at parse time
//! passes converters that only check the type.
//!
//! Supported: `linear-gradient()`, `radial-gradient()` and their `repeating-` forms with
//! color stops (one or two positions each; transition hints are ignored), several layers
//! (the `background` shorthand's layers too); `url()` layers ([`Gradient::Image`]). Every
//! layer has its own placement ([`BgPlace`]): `background-position`, `-size`, `-repeat`,
//! `-origin` and `-clip` (longhands, whose lists repeat over the layers, or the shorthand's
//! components of the same layer). `conic-gradient()`, `image-set()` and
//! interpolation color spaces (`in oklab`) are not supported: such a layer draws nothing.

use std::sync::{Arc, OnceLock};

use crate::syntax::{BlockKind, Item, Token, next_sibling};
use crate::values::{Length, Rgba};

/// Most layers, stops and shadows kept (more are ignored).
pub const MAX_LAYERS: usize = 32;
/// Most color stops per gradient.
pub const MAX_STOPS: usize = 64;

/// Converts the item at an index to a `<length-percentage>` (`None` if it is not one).
pub(crate) type LenFn<'a> = &'a dyn Fn(&[Item], usize) -> Option<Length>;
/// Converts the item at an index to a color (`None` if it is not one).
pub(crate) type ColorFn<'a> = &'a dyn Fn(&[Item], usize) -> Option<Rgba>;

/// A color stop: a color and an optional position along the gradient line (or ray).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorStop {
    /// The color.
    pub color: Rgba,
    /// Position (`None` = spread evenly between its neighbours).
    pub pos: Option<Length>,
}

/// Direction of a linear gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinearDir {
    /// An angle in 1/64 degree (0 = towards the top, clockwise).
    Angle(i32),
    /// `to <corner>`: towards the right (else left) and the bottom (else top) corner.
    Corner {
        /// Right corner.
        right: bool,
        /// Bottom corner.
        bottom: bool,
    },
}

/// Size of a radial gradient's ending shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RadialSize {
    /// `closest-side`.
    ClosestSide,
    /// `farthest-side`.
    FarthestSide,
    /// `closest-corner`.
    ClosestCorner,
    /// `farthest-corner` (the default).
    FarthestCorner,
    /// Explicit radii (a circle has the same length twice).
    Radii(Length, Length),
}

/// `background-repeat` along one axis (`space` and `round` repeat like `repeat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Repeat {
    /// `repeat` (also `space` and `round`).
    #[default]
    Repeat,
    /// `no-repeat`.
    NoRepeat,
}

/// `background-size`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BgSize {
    /// `cover`.
    Cover,
    /// `contain`.
    Contain,
    /// Width and height; `Length::Auto` is `auto`.
    Explicit(Length, Length),
}

impl Default for BgSize {
    fn default() -> Self {
        BgSize::Explicit(Length::Auto, Length::Auto)
    }
}

/// A box of `background-origin` and `background-clip` (`<visual-box>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BgBox {
    /// `border-box`.
    Border,
    /// `padding-box`.
    Padding,
    /// `content-box`.
    Content,
}

/// How one background layer is placed: `background-position`, `-size`, `-repeat`,
/// `-origin` and `-clip` of that layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BgPlace {
    /// `background-position` (x, y), percentages of the room left by the tile.
    pub position: [Length; 2],
    /// `background-size`.
    pub size: BgSize,
    /// `background-repeat` (x, y).
    pub repeat: [Repeat; 2],
    /// `background-origin` (the positioning area).
    pub origin: BgBox,
    /// `background-clip` (the painting area; `text` clips like `border-box`).
    pub clip: BgBox,
}

impl Default for BgPlace {
    fn default() -> Self {
        BgPlace {
            position: [Length::Percent(0), Length::Percent(0)],
            size: BgSize::default(),
            repeat: [Repeat::Repeat; 2],
            origin: BgBox::Padding,
            clip: BgBox::Border,
        }
    }
}

/// A `url()` background layer and how it is placed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BgImage {
    /// The URL as written (relative URLs resolve against the document).
    pub url: Arc<str>,
    /// Position, size, repeat, origin and clip.
    pub place: BgPlace,
}

/// Most bytes of a background URL kept (longer ones draw nothing).
pub const MAX_URL: usize = 8192;

/// One background image layer: a gradient or a `url()` image, with its placement.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Gradient {
    /// `url()`.
    Image(Arc<BgImage>),
    /// `linear-gradient()`.
    Linear {
        /// Direction.
        dir: LinearDir,
        /// Color stops (at least two).
        stops: Arc<[ColorStop]>,
        /// `repeating-linear-gradient()`.
        repeating: bool,
        /// Position, size, repeat, origin and clip of the layer.
        place: BgPlace,
    },
    /// `radial-gradient()`.
    Radial {
        /// `circle` (else ellipse).
        circle: bool,
        /// Size.
        size: RadialSize,
        /// Center (`at <position>`), percentages of the box.
        at: [Length; 2],
        /// Color stops (at least two).
        stops: Arc<[ColorStop]>,
        /// `repeating-radial-gradient()`.
        repeating: bool,
        /// Position, size, repeat, origin and clip of the layer.
        place: BgPlace,
    },
}

impl Gradient {
    /// How the layer is placed.
    pub fn place(&self) -> &BgPlace {
        match self {
            Gradient::Image(bg) => &bg.place,
            Gradient::Linear { place, .. } | Gradient::Radial { place, .. } => place,
        }
    }

    fn place_mut(&mut self) -> &mut BgPlace {
        match self {
            Gradient::Image(bg) => &mut Arc::make_mut(bg).place,
            Gradient::Linear { place, .. } | Gradient::Radial { place, .. } => place,
        }
    }
}

/// One `box-shadow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shadow {
    /// Horizontal and vertical offset, 1/64 px.
    pub offset: [i32; 2],
    /// Blur radius (≥ 0), 1/64 px.
    pub blur: i32,
    /// Spread distance, 1/64 px.
    pub spread: i32,
    /// Color.
    pub color: Rgba,
    /// `inset`.
    pub inset: bool,
}

/// The decorations of one computed style that paint needs beyond colors and borders.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BoxDecor {
    /// `background-image` layers, top first.
    pub images: Arc<[Option<Gradient>]>,
    /// The final layer's `background-clip`, which clips `background-color` too.
    pub color_clip: BgBox,
    /// `box-shadow`, first on top.
    pub shadows: Arc<[Shadow]>,
    /// Corner radii (top-left, top-right, bottom-right, bottom-left), horizontal and vertical.
    pub radii: [[Length; 2]; 4],
    /// 3D placement (a 3D transform or a `perspective` for the children).
    pub space: Option<Arc<crate::transform::Space3d>>,
}

impl BoxDecor {
    /// The decorations of `cs`, `None` when it has none.
    pub fn of(cs: &crate::ComputedStyle) -> Option<BoxDecor> {
        let zero = |l: &Length| matches!(l, Length::Px(0) | Length::Percent(0));
        let none = cs.background_image.iter().all(Option::is_none)
            && cs.box_shadow.is_empty()
            && cs.border_radius.iter().flatten().all(zero)
            && cs.background_clip == BgBox::Border;
        let space = crate::transform::Space3d::of(cs).map(Arc::new);
        (!none || space.is_some()).then(|| BoxDecor {
            images: cs.background_image.clone(),
            color_clip: cs.background_clip,
            shadows: cs.box_shadow.clone(),
            radii: cs.border_radius,
            space,
        })
    }
}

/// The empty layer list (`none`).
pub fn no_images() -> Arc<[Option<Gradient>]> {
    static V: OnceLock<Arc<[Option<Gradient>]>> = OnceLock::new();
    V.get_or_init(|| Arc::from(Vec::new())).clone()
}

/// No shadows.
pub fn no_shadows() -> Arc<[Shadow]> {
    static V: OnceLock<Arc<[Shadow]>> = OnceLock::new();
    V.get_or_init(|| Arc::from(Vec::new())).clone()
}

fn is_ws(it: &Item) -> bool {
    it.is_ws()
}

fn is_comma(it: &Item) -> bool {
    matches!(it, Item::Token(Token::Comma))
}

fn ident(items: &[Item], k: usize) -> Option<&str> {
    match items.get(k)? {
        Item::Token(Token::Ident(i)) => Some(i),
        _ => None,
    }
}

fn is_ident(items: &[Item], k: usize, name: &str) -> bool {
    ident(items, k).is_some_and(|i| i.eq_ignore_ascii_case(name))
}

/// Non-whitespace sibling components of `s..e`.
fn comps(items: &[Item], s: usize, e: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut k = s;
    let e = e.min(items.len());
    while k < e {
        if !is_ws(&items[k]) {
            out.push(k);
        }
        k = next_sibling(items, k);
    }
    out
}

/// Comma-separated groups of components.
fn groups(items: &[Item], c: &[usize]) -> Vec<Vec<usize>> {
    c.split(|&k| is_comma(&items[k]))
        .map(<[usize]>::to_vec)
        .collect()
}

/// `background-image` or the `background` shorthand: one entry per layer (top first), a
/// gradient or `None` (`none`, `url()` or an unsupported image). With `shorthand`, components
/// other than images are skipped (positions, sizes, repeat, colors); otherwise each layer
/// must be exactly one image or `none`.
pub(crate) fn parse_images(
    items: &[Item],
    s: usize,
    e: usize,
    shorthand: bool,
    len: LenFn<'_>,
    color: ColorFn<'_>,
) -> Option<Vec<Option<Gradient>>> {
    let c = comps(items, s, e);
    if c.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for layer in groups(items, &c) {
        if layer.is_empty() {
            return None;
        }
        let mut image = None;
        let mut found = false;
        // Shorthand components other than the image (position, size, repeat, ...).
        let mut rest = Vec::new();
        for &k in &layer {
            let it = &items[k];
            match it {
                Item::Block {
                    kind: BlockKind::Function(name),
                    ..
                } => {
                    let lower = name.to_ascii_lowercase();
                    let img = match lower.as_str() {
                        "linear-gradient" => Some(linear(items, k, false, len, color)),
                        "repeating-linear-gradient" => Some(linear(items, k, true, len, color)),
                        "radial-gradient" => Some(radial(items, k, false, len, color)),
                        "repeating-radial-gradient" => Some(radial(items, k, true, len, color)),
                        "url" => Some(url_function(items, k).and_then(url_layer)),
                        "conic-gradient"
                        | "repeating-conic-gradient"
                        | "image-set"
                        | "-webkit-image-set"
                        | "cross-fade"
                        | "image" => Some(None),
                        _ => None,
                    };
                    match img {
                        Some(g) if !found => {
                            // An unparsable linear or radial gradient makes the value invalid.
                            if g.is_none() && lower.ends_with("ar-gradient")
                                || g.is_none() && lower.ends_with("al-gradient")
                            {
                                return None;
                            }
                            image = g;
                            found = true;
                        }
                        Some(_) => return None,
                        None if shorthand => rest.push(k),
                        None => return None,
                    }
                }
                Item::Token(Token::Url(u)) if !found => {
                    image = url_layer(u);
                    found = true;
                }
                _ if is_ident(items, k, "none") && !found => found = true,
                _ if shorthand => rest.push(k),
                _ => return None,
            }
        }
        if shorthand {
            if let Some(g) = &mut image {
                *g.place_mut() = layer_geometry(items, &rest, len);
            }
        }
        if !found && !shorthand {
            return None;
        }
        if out.len() < MAX_LAYERS {
            out.push(image);
        }
    }
    Some(out)
}

/// Color stops from the comma groups `groups` (each `<color> <pos>? <pos>?` or a hint).
fn stops(
    items: &[Item],
    groups: &[Vec<usize>],
    len: LenFn<'_>,
    color: ColorFn<'_>,
) -> Option<Arc<[ColorStop]>> {
    let mut out = Vec::new();
    let mut colors = 0;
    for g in groups {
        let mut col = None;
        let mut pos = Vec::new();
        for &k in g {
            if let Some(l) = len(items, k) {
                if pos.len() >= 2 {
                    return None;
                }
                pos.push(l);
            } else if col.is_none() {
                col = Some(color(items, k)?);
            } else {
                return None;
            }
        }
        match col {
            Some(c) => {
                colors += 1;
                if pos.is_empty() {
                    out.push(ColorStop {
                        color: c,
                        pos: None,
                    });
                }
                for p in pos {
                    out.push(ColorStop {
                        color: c,
                        pos: Some(p),
                    });
                }
            }
            // A transition hint: a single position between two color stops (ignored).
            None if pos.len() == 1 && colors > 0 => {}
            None => return None,
        }
        if out.len() > MAX_STOPS {
            out.truncate(MAX_STOPS);
        }
    }
    if colors < 2 && out.len() < 2 {
        return None;
    }
    Some(Arc::from(out))
}

/// The URL of a `url("...")` function (its first string), if any.
fn url_function(items: &[Item], k: usize) -> Option<&str> {
    let (s, e) = crate::syntax::block_contents(items, k);
    comps(items, s, e)
        .into_iter()
        .find_map(|j| match &items[j] {
            Item::Token(Token::String(v)) => Some(&**v),
            _ => None,
        })
}

/// A `url()` layer with the initial position, size and repeat; `None` (draws nothing) for an
/// empty or overlong URL.
fn url_layer(url: &str) -> Option<Gradient> {
    let url = url.trim();
    (!url.is_empty() && url.len() <= MAX_URL).then(|| {
        Gradient::Image(Arc::new(BgImage {
            url: Arc::from(url),
            place: BgPlace::default(),
        }))
    })
}

/// The placement among the components `c` of a `background` shorthand layer
/// (`<position> [ / <size> ]? || <repeat-style> || <visual-box> || <visual-box>`, other
/// components ignored); what is missing or not understood keeps its initial value. One box
/// sets both the origin and the clip; with two, the first is the origin.
fn layer_geometry(items: &[Item], c: &[usize], len: LenFn<'_>) -> BgPlace {
    let slash = c
        .iter()
        .position(|&k| matches!(items[k], Item::Token(Token::Delim('/'))));
    let (before, after) = match slash {
        Some(p) => (&c[..p], &c[p + 1..]),
        None => (c, &c[c.len()..]),
    };
    let mut pos = Vec::new();
    let mut rep = Vec::new();
    let mut boxes = Vec::new();
    for &k in before {
        if position_part(items, k, len).is_some() {
            pos.push(k);
        } else if repeat_word(items, k).is_some() {
            rep.push(k);
        } else if let Some(b) = box_word(items, k) {
            boxes.push(b);
        }
    }
    let mut size_parts = Vec::new();
    for &k in after {
        if size_part(items, k, len).is_some() && size_parts.len() < 2 {
            size_parts.push(k);
        } else if repeat_word(items, k).is_some() {
            rep.push(k);
        } else if let Some(b) = box_word(items, k) {
            boxes.push(b);
        }
    }
    let init = BgPlace::default();
    let (origin, clip) = match boxes[..] {
        [b] => (b, b),
        [o, c, ..] => (o, c),
        [] => (init.origin, init.clip),
    };
    BgPlace {
        position: bg_position(items, &pos, len).unwrap_or(init.position),
        size: size(items, &size_parts, len).unwrap_or_default(),
        repeat: repeat(items, &rep).unwrap_or(init.repeat),
        origin,
        clip,
    }
}

/// The `background-clip` of the final layer of a `background` shorthand value (its last
/// `<visual-box>` keyword when it has two, else its only one), `border-box` without one.
pub(crate) fn final_layer_clip(items: &[Item], s: usize, e: usize) -> BgBox {
    let c = comps(items, s, e);
    let last = c
        .iter()
        .rposition(|&k| is_comma(&items[k]))
        .map_or(0, |p| p + 1);
    let boxes: Vec<BgBox> = c[last..]
        .iter()
        .filter_map(|&k| box_word(items, k))
        .collect();
    boxes
        .get(1)
        .or(boxes.first())
        .copied()
        .unwrap_or(BgBox::Border)
}

/// A `<visual-box>` keyword (`text`, only valid in `background-clip`, clips like
/// `border-box`).
fn box_word(items: &[Item], k: usize) -> Option<BgBox> {
    Some(match ident(items, k)?.to_ascii_lowercase().as_str() {
        "border-box" | "text" => BgBox::Border,
        "padding-box" => BgBox::Padding,
        "content-box" => BgBox::Content,
        _ => return None,
    })
}

/// A `background-repeat` keyword: (x, y) for one word.
fn repeat_word(items: &[Item], k: usize) -> Option<[Repeat; 2]> {
    use Repeat::{NoRepeat, Repeat as R};
    Some(match ident(items, k)?.to_ascii_lowercase().as_str() {
        "repeat" | "space" | "round" => [R, R],
        "no-repeat" => [NoRepeat, NoRepeat],
        "repeat-x" => [R, NoRepeat],
        "repeat-y" => [NoRepeat, R],
        _ => return None,
    })
}

/// `<repeat-style>` from one or two keywords.
fn repeat(items: &[Item], c: &[usize]) -> Option<[Repeat; 2]> {
    match c {
        [k] => repeat_word(items, *k),
        [a, b] => {
            let one = |k: usize| match ident(items, k)?.to_ascii_lowercase().as_str() {
                "repeat" | "space" | "round" => Some(Repeat::Repeat),
                "no-repeat" => Some(Repeat::NoRepeat),
                _ => None,
            };
            Some([one(*a)?, one(*b)?])
        }
        _ => None,
    }
}

/// A position component: a keyword (with its axis: 0 x, 1 y, 2 either) or a length.
fn position_part(items: &[Item], k: usize, len: LenFn<'_>) -> Option<(u8, Length)> {
    if let Some(w) = ident(items, k) {
        let pct = |p: i32| Length::Percent(p * 64);
        return Some(match w.to_ascii_lowercase().as_str() {
            "left" => (0, pct(0)),
            "right" => (0, pct(100)),
            "top" => (1, pct(0)),
            "bottom" => (1, pct(100)),
            "center" => (2, pct(50)),
            _ => return None,
        });
    }
    len(items, k).map(|l| (2, l))
}

/// `<bg-position>` from one to four components (x, y).
fn bg_position(items: &[Item], c: &[usize], len: LenFn<'_>) -> Option<[Length; 2]> {
    let parts: Vec<(u8, Length, bool)> = c
        .iter()
        .map(|&k| {
            position_part(items, k, len).map(|(axis, l)| (axis, l, ident(items, k).is_some()))
        })
        .collect::<Option<_>>()?;
    let center = Length::Percent(50 * 64);
    match parts.as_slice() {
        [] => None,
        [(axis, l, _)] => Some(if *axis == 1 {
            [center, *l]
        } else {
            [*l, center]
        }),
        [(a0, l0, _), (a1, l1, _)] => {
            if *a0 == 1 || *a1 == 0 {
                // `top left`, `center left`: y first. Two keywords of one axis are invalid.
                (*a0 != 0 && *a1 != 1).then_some([*l1, *l0])
            } else {
                Some([*l0, *l1])
            }
        }
        _ => {
            // Edge offsets: `right 10px bottom 5px`, `left 4px top`, ...
            let mut out = [center, center];
            let mut i = 0;
            while i < parts.len() {
                let (axis, l, kw) = parts[i];
                if !kw {
                    return None;
                }
                let offset = match parts.get(i + 1) {
                    Some(&(_, o, false)) => {
                        i += 1;
                        Some(o)
                    }
                    _ => None,
                };
                let far = l == Length::Percent(100 * 64);
                let v = match offset {
                    None => l,
                    Some(o) if far => match o {
                        Length::Px(p) => Length::Calc(-p, 100 * 64),
                        Length::Percent(p) => Length::Percent(100 * 64 - p),
                        Length::Calc(p, q) => Length::Calc(-p, 100 * 64 - q),
                        Length::Auto => return None,
                    },
                    Some(o) => o,
                };
                let slot = if axis == 2 {
                    usize::from(out[0] != center)
                } else {
                    usize::from(axis)
                };
                out[slot.min(1)] = v;
                i += 1;
            }
            Some(out)
        }
    }
}

/// A size component: `auto`, `cover`, `contain` or a non-negative length.
fn size_part(items: &[Item], k: usize, len: LenFn<'_>) -> Option<BgSize> {
    if let Some(w) = ident(items, k) {
        return match w.to_ascii_lowercase().as_str() {
            "cover" => Some(BgSize::Cover),
            "contain" => Some(BgSize::Contain),
            "auto" => Some(BgSize::default()),
            _ => None,
        };
    }
    let l = len(items, k)?;
    match l {
        Length::Px(v) | Length::Percent(v) if v < 0 => None,
        _ => Some(BgSize::Explicit(l, Length::Auto)),
    }
}

/// `<bg-size>` from one or two components.
fn size(items: &[Item], c: &[usize], len: LenFn<'_>) -> Option<BgSize> {
    match c {
        [k] => size_part(items, *k, len),
        [a, b] => {
            let w = match size_part(items, *a, len)? {
                BgSize::Explicit(w, _) => w,
                _ => return None,
            };
            let h = match size_part(items, *b, len)? {
                BgSize::Explicit(h, _) => h,
                _ => return None,
            };
            Some(BgSize::Explicit(w, h))
        }
        _ => None,
    }
}

/// Which background longhand a comma list is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BgLonghand {
    /// `background-position`.
    Position,
    /// `background-size`.
    Size,
    /// `background-repeat`.
    Repeat,
    /// `background-origin`.
    Origin,
    /// `background-clip`.
    Clip,
}

/// One value per layer of a placement longhand (`None` if invalid).
pub(crate) fn parse_bg_longhand(
    which: BgLonghand,
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Vec<BgPlace>> {
    let c = comps(items, s, e);
    if c.is_empty() {
        return None;
    }
    let one_box = |layer: &[usize]| match layer {
        [k] => box_word(items, *k),
        _ => None,
    };
    let mut out = Vec::new();
    for layer in groups(items, &c) {
        let mut g = BgPlace::default();
        match which {
            BgLonghand::Position => g.position = bg_position(items, &layer, len)?,
            BgLonghand::Size => g.size = size(items, &layer, len)?,
            BgLonghand::Repeat => g.repeat = repeat(items, &layer)?,
            BgLonghand::Origin => {
                if layer.len() == 1 && is_ident(items, layer[0], "text") {
                    return None;
                }
                g.origin = one_box(&layer)?;
            }
            BgLonghand::Clip => g.clip = one_box(&layer)?,
        }
        if out.len() < MAX_LAYERS {
            out.push(g);
        }
    }
    Some(out)
}

/// Applies longhand values to the layers of `layers` (value `i % n` to layer `i`: the list
/// repeats up to the number of layers, CSS Backgrounds 3 §2.2).
pub(crate) fn apply_bg_longhand(
    layers: &[Option<Gradient>],
    which: BgLonghand,
    values: &[BgPlace],
) -> Option<Arc<[Option<Gradient>]>> {
    if values.is_empty() || layers.iter().all(Option::is_none) {
        return None;
    }
    let out: Vec<Option<Gradient>> = layers
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let mut g = l.clone()?;
            let v = values[i % values.len()];
            let p = g.place_mut();
            match which {
                BgLonghand::Position => p.position = v.position,
                BgLonghand::Size => p.size = v.size,
                BgLonghand::Repeat => p.repeat = v.repeat,
                BgLonghand::Origin => p.origin = v.origin,
                BgLonghand::Clip => p.clip = v.clip,
            }
            Some(g)
        })
        .collect();
    Some(Arc::from(out))
}

/// The placement of every layer of `layers` (for `inherit`; a layer that draws nothing has
/// the initial placement).
pub(crate) fn layer_places(layers: &[Option<Gradient>]) -> Vec<BgPlace> {
    layers
        .iter()
        .map(|l| l.as_ref().map_or_else(BgPlace::default, |g| *g.place()))
        .collect()
}

/// `linear-gradient([<angle> | to <side-or-corner>]? , <color-stop-list>)`.
fn linear(
    items: &[Item],
    k: usize,
    repeating: bool,
    len: LenFn<'_>,
    color: ColorFn<'_>,
) -> Option<Gradient> {
    let (s, e) = crate::syntax::block_contents(items, k);
    let c = comps(items, s, e);
    let mut g = groups(items, &c);
    let mut dir = LinearDir::Angle(180 * 64);
    if let Some(first) = g.first() {
        if let Some(d) = direction(items, first) {
            dir = d;
            g.remove(0);
        } else if first.iter().any(|&x| is_ident(items, x, "in")) {
            // A color interpolation method alone (`in oklab`): unsupported.
            return None;
        }
    }
    Some(Gradient::Linear {
        dir,
        stops: stops(items, &g, len, color)?,
        repeating,
        place: BgPlace::default(),
    })
}

pub(crate) fn angle(items: &[Item], k: usize) -> Option<i32> {
    match items.get(k)? {
        Item::Token(Token::Dimension(n, u)) => {
            let f = match u.to_ascii_lowercase().as_str() {
                "deg" => 1.0,
                "grad" => 0.9,
                "rad" => 180.0 / std::f64::consts::PI,
                "turn" => 360.0,
                _ => return None,
            };
            let v = (n.value * f).rem_euclid(360.0);
            v.is_finite().then(|| (v * 64.0).round() as i32)
        }
        Item::Token(Token::Number(n)) if n.value == 0.0 => Some(0),
        _ => None,
    }
}

fn direction(items: &[Item], g: &[usize]) -> Option<LinearDir> {
    if let [k] = g {
        return angle(items, *k).map(LinearDir::Angle);
    }
    if g.first().is_none_or(|&k| !is_ident(items, k, "to")) || g.len() > 3 {
        return None;
    }
    let (mut h, mut v) = (None, None);
    for &k in &g[1..] {
        match ident(items, k)?.to_ascii_lowercase().as_str() {
            "left" if h.is_none() => h = Some(false),
            "right" if h.is_none() => h = Some(true),
            "top" if v.is_none() => v = Some(false),
            "bottom" if v.is_none() => v = Some(true),
            _ => return None,
        }
    }
    Some(match (h, v) {
        (Some(r), Some(b)) => LinearDir::Corner {
            right: r,
            bottom: b,
        },
        (Some(true), None) => LinearDir::Angle(90 * 64),
        (Some(false), None) => LinearDir::Angle(270 * 64),
        (None, Some(true)) => LinearDir::Angle(180 * 64),
        (None, Some(false)) => LinearDir::Angle(0),
        (None, None) => return None,
    })
}

/// `radial-gradient([<shape> || <size>]? [at <position>]? , <color-stop-list>)`.
fn radial(
    items: &[Item],
    k: usize,
    repeating: bool,
    len: LenFn<'_>,
    color: ColorFn<'_>,
) -> Option<Gradient> {
    let (s, e) = crate::syntax::block_contents(items, k);
    let c = comps(items, s, e);
    let mut g = groups(items, &c);
    let mut circle = None;
    let mut size = None;
    let mut at = [Length::Percent(50 * 64), Length::Percent(50 * 64)];
    let first_is_prelude = g.first().is_some_and(|f| {
        f.iter().any(|&x| {
            ident(items, x).is_some_and(|i| {
                matches!(
                    i.to_ascii_lowercase().as_str(),
                    "circle"
                        | "ellipse"
                        | "at"
                        | "closest-side"
                        | "farthest-side"
                        | "closest-corner"
                        | "farthest-corner"
                )
            })
        }) || (f.len() == 2 && f.iter().all(|&x| len(items, x).is_some()))
    });
    if first_is_prelude {
        let pre = g.remove(0);
        let at_k = pre.iter().position(|&x| is_ident(items, x, "at"));
        let (shape, pos) = match at_k {
            Some(i) => (&pre[..i], &pre[i + 1..]),
            None => (&pre[..], &[][..]),
        };
        let mut lens = Vec::new();
        for &x in shape {
            match ident(items, x).map(str::to_ascii_lowercase).as_deref() {
                Some("circle") if circle.is_none() => circle = Some(true),
                Some("ellipse") if circle.is_none() => circle = Some(false),
                Some("closest-side") if size.is_none() => size = Some(RadialSize::ClosestSide),
                Some("farthest-side") if size.is_none() => size = Some(RadialSize::FarthestSide),
                Some("closest-corner") if size.is_none() => size = Some(RadialSize::ClosestCorner),
                Some("farthest-corner") if size.is_none() => {
                    size = Some(RadialSize::FarthestCorner)
                }
                Some(_) => return None,
                None => lens.push(len(items, x)?),
            }
        }
        match lens[..] {
            [] => {}
            [r] if size.is_none() && circle != Some(false) => {
                if matches!(r, Length::Percent(_)) {
                    return None;
                }
                circle = Some(true);
                size = Some(RadialSize::Radii(r, r));
            }
            [a, b] if size.is_none() && circle != Some(true) => {
                circle = Some(false);
                size = Some(RadialSize::Radii(a, b));
            }
            _ => return None,
        }
        if at_k.is_some() {
            at = position(items, pos, len)?;
        }
    }
    Some(Gradient::Radial {
        circle: circle.unwrap_or(false),
        size: size.unwrap_or(RadialSize::FarthestCorner),
        at,
        stops: stops(items, &g, len, color)?,
        repeating,
        place: BgPlace::default(),
    })
}

/// A `<position>` of one or two values (keywords, lengths, percentages).
fn position(items: &[Item], c: &[usize], len: LenFn<'_>) -> Option<[Length; 2]> {
    let kw = |k: usize| -> Option<(Option<bool>, Length)> {
        // (Some(true) = horizontal only, Some(false) = vertical only, None = either)
        Some(match ident(items, k)?.to_ascii_lowercase().as_str() {
            "left" => (Some(true), Length::Percent(0)),
            "right" => (Some(true), Length::Percent(100 * 64)),
            "top" => (Some(false), Length::Percent(0)),
            "bottom" => (Some(false), Length::Percent(100 * 64)),
            "center" => (None, Length::Percent(50 * 64)),
            _ => return None,
        })
    };
    let center = Length::Percent(50 * 64);
    match c {
        [a] => {
            if let Some((axis, v)) = kw(*a) {
                return Some(if axis == Some(false) {
                    [center, v]
                } else {
                    [v, center]
                });
            }
            Some([len(items, *a)?, center])
        }
        [a, b] => {
            let va = kw(*a)
                .map(Ok)
                .unwrap_or_else(|| len(items, *a).map(|l| (None, l)).ok_or(()));
            let vb = kw(*b)
                .map(Ok)
                .unwrap_or_else(|| len(items, *b).map(|l| (None, l)).ok_or(()));
            let ((xa, la), (xb, lb)) = (va.ok()?, vb.ok()?);
            if xa == Some(false) || xb == Some(true) {
                // `top left`: swapped keywords.
                if xa == Some(true) || xb == Some(false) {
                    return None;
                }
                return Some([lb, la]);
            }
            Some([la, lb])
        }
        _ => None,
    }
}

/// `box-shadow`: `none` or a list of `inset? <length>{2,4} <color>?`. `current` is the color
/// used when none is given.
pub(crate) fn parse_shadows(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
    color: ColorFn<'_>,
    current: Rgba,
) -> Option<Vec<Shadow>> {
    let c = comps(items, s, e);
    if let [k] = c[..] {
        if is_ident(items, k, "none") {
            return Some(Vec::new());
        }
    }
    let mut out = Vec::new();
    for g in groups(items, &c) {
        let mut inset = false;
        let mut col = None;
        let mut lens = Vec::new();
        let mut lens_done = false;
        for &k in &g {
            if is_ident(items, k, "inset") && !inset {
                inset = true;
                if !lens.is_empty() {
                    lens_done = true;
                }
                continue;
            }
            if let Some(l) = len(items, k) {
                if lens_done || lens.len() >= 4 {
                    return None;
                }
                lens.push(l);
                continue;
            }
            if col.is_some() {
                return None;
            }
            col = Some(color(items, k)?);
            if !lens.is_empty() {
                lens_done = true;
            }
        }
        if lens.len() < 2 {
            return None;
        }
        let px = |l: &Length| match l {
            Length::Px(v) => Some(*v),
            _ => None,
        };
        let blur = lens.get(2).map_or(Some(0), px)?;
        if blur < 0 {
            return None;
        }
        if out.len() < MAX_LAYERS {
            out.push(Shadow {
                offset: [px(&lens[0])?, px(&lens[1])?],
                blur,
                spread: lens.get(3).map_or(Some(0), px)?,
                color: col.unwrap_or(current),
                inset,
            });
        }
    }
    Some(out)
}

/// One `border-*-radius` longhand: one or two non-negative `<length-percentage>`s.
pub(crate) fn parse_radius(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<[Length; 2]> {
    let c = comps(items, s, e);
    let ok = |l: Length| match l {
        Length::Px(v) | Length::Percent(v) => v >= 0,
        Length::Calc(..) => true,
        Length::Auto => false,
    };
    match c[..] {
        [a] => {
            let l = len(items, a).filter(|&l| ok(l))?;
            Some([l, l])
        }
        [a, b] => Some([
            len(items, a).filter(|&l| ok(l))?,
            len(items, b).filter(|&l| ok(l))?,
        ]),
        _ => None,
    }
}

/// The `border-radius` shorthand: `[h]{1,4} [/ [v]{1,4}]?` as the component ranges of the
/// four corners (top-left, top-right, bottom-right, bottom-left), each `(h, v)` item index.
pub(crate) fn radius_shorthand(items: &[Item], s: usize, e: usize) -> Option<[(usize, usize); 4]> {
    let c = comps(items, s, e);
    let mut parts = c.split(|&k| matches!(items[k], Item::Token(Token::Delim('/'))));
    let h = parts.next()?.to_vec();
    let v = parts
        .next()
        .map(<[usize]>::to_vec)
        .unwrap_or_else(|| h.clone());
    if parts.next().is_some() || h.is_empty() || h.len() > 4 || v.is_empty() || v.len() > 4 {
        return None;
    }
    let four = |l: &[usize]| -> [usize; 4] {
        match l.len() {
            1 => [l[0]; 4],
            2 => [l[0], l[1], l[0], l[1]],
            3 => [l[0], l[1], l[2], l[1]],
            _ => [l[0], l[1], l[2], l[3]],
        }
    };
    let (h, v) = (four(&h), four(&v));
    Some([(h[0], v[0]), (h[1], v[1]), (h[2], v[2]), (h[3], v[3])])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize_items;

    fn len(items: &[Item], k: usize) -> Option<Length> {
        match items.get(k)? {
            Item::Token(Token::Dimension(n, u)) if &**u == "px" => {
                Some(Length::Px((n.value * 64.0) as i32))
            }
            Item::Token(Token::Percentage(n)) => Some(Length::Percent((n.value * 64.0) as i32)),
            Item::Token(Token::Number(n)) if n.value == 0.0 => Some(Length::Px(0)),
            _ => None,
        }
    }

    fn color(items: &[Item], k: usize) -> Option<Rgba> {
        crate::color::parse_one(items, k)?.to_rgba()
    }

    fn images(src: &str, shorthand: bool) -> Option<Vec<Option<Gradient>>> {
        let (items, _) = tokenize_items(src, 4096, 16);
        parse_images(&items, 0, items.len(), shorthand, &len, &color)
    }

    #[test]
    fn linear_gradients() {
        let g = images("linear-gradient(130deg,#2ef2ff12,#6b2bff33)", false).unwrap();
        let Some(Gradient::Linear {
            dir,
            stops,
            repeating,
            ..
        }) = &g[0]
        else {
            panic!("{g:?}")
        };
        assert_eq!(*dir, LinearDir::Angle(130 * 64));
        assert_eq!(stops.len(), 2);
        assert!(!repeating);
        let g = images(
            "linear-gradient(to right bottom, red, blue 50%, lime)",
            false,
        )
        .unwrap();
        let Some(Gradient::Linear { dir, stops, .. }) = &g[0] else {
            panic!()
        };
        assert_eq!(
            *dir,
            LinearDir::Corner {
                right: true,
                bottom: true
            }
        );
        assert_eq!(stops[1].pos, Some(Length::Percent(50 * 64)));
        // Two-position stops and a hint.
        let g = images(
            "repeating-linear-gradient(112deg,#2ef2ff0d 0 1px,#0000 1px 26px)",
            false,
        )
        .unwrap();
        let Some(Gradient::Linear {
            stops, repeating, ..
        }) = &g[0]
        else {
            panic!()
        };
        assert!(*repeating);
        assert_eq!(stops.len(), 4);
        assert!(images("linear-gradient(red, 30%, blue)", false).is_some());
        assert!(images("linear-gradient(red)", false).is_none());
        assert!(images("linear-gradient(to middle, red, blue)", false).is_none());
    }

    #[test]
    fn radial_gradients_and_layers() {
        let g = images(
            "radial-gradient(70% 90% at 16%,#2ef2ff33,#0000 70%),repeating-linear-gradient(112deg,#2ef2ff0d 0 1px,#0000 1px 26px),#07051c",
            true,
        )
        .unwrap();
        assert_eq!(g.len(), 3);
        let Some(Gradient::Radial {
            circle, size, at, ..
        }) = &g[0]
        else {
            panic!("{g:?}")
        };
        assert!(!circle);
        assert_eq!(
            *size,
            RadialSize::Radii(Length::Percent(70 * 64), Length::Percent(90 * 64))
        );
        assert_eq!(at, &[Length::Percent(16 * 64), Length::Percent(50 * 64)]);
        assert!(g[2].is_none());
        let g = images(
            "radial-gradient(circle at 50% 46%, red, transparent 68%)",
            false,
        )
        .unwrap();
        let Some(Gradient::Radial { circle, at, .. }) = &g[0] else {
            panic!()
        };
        assert!(*circle);
        assert_eq!(at[1], Length::Percent(46 * 64));
        let g = images("radial-gradient(ellipse at 0 0, red, blue)", false).unwrap();
        assert!(matches!(
            &g[0],
            Some(Gradient::Radial {
                at: [Length::Px(0), Length::Px(0)],
                ..
            })
        ));
        let g = images("url(a.png), none", false).unwrap();
        assert!(matches!(&g[0], Some(Gradient::Image(bg)) if &*bg.url == "a.png"));
        assert!(g[1].is_none());
        assert!(images("red", false).is_none());
    }

    fn bg(src: &str) -> BgImage {
        match images(src, true).unwrap().into_iter().next() {
            Some(Some(Gradient::Image(b))) => (*b).clone(),
            other => panic!("{src}: {other:?}"),
        }
    }

    #[test]
    fn url_layers_in_the_shorthand() {
        let pct = |p: i32| Length::Percent(p * 64);
        let b = bg("url('i.svg') no-repeat right 2px bottom / 10px auto #fff");
        assert_eq!(&*b.url, "i.svg");
        assert_eq!(b.place.repeat, [Repeat::NoRepeat; 2]);
        assert_eq!(
            b.place.position,
            [Length::Calc(-2 * 64, 100 * 64), pct(100)]
        );
        assert_eq!(
            b.place.size,
            BgSize::Explicit(Length::Px(10 * 64), Length::Auto)
        );
        let b = bg("center / cover url(x.png) repeat-x");
        assert_eq!(b.place.position, [pct(50), pct(50)]);
        assert_eq!(b.place.size, BgSize::Cover);
        assert_eq!(b.place.repeat, [Repeat::Repeat, Repeat::NoRepeat]);
        let b = bg("url(x.png) top left");
        assert_eq!(b.place.position, [pct(0), pct(0)]);
        let b = bg("url(x.png) bottom");
        assert_eq!(b.place.position, [pct(50), pct(100)]);
        let b = bg("url(x.png)");
        assert_eq!(b.place.position, [pct(0), pct(0)]);
        assert_eq!(b.place.size, BgSize::default());
        assert_eq!(b.place.repeat, [Repeat::Repeat; 2]);
        // An empty URL draws nothing.
        assert_eq!(images("url('')", true).unwrap(), vec![None]);
    }

    #[test]
    fn placement_longhands() {
        let (items, _) = tokenize_items("10px 20%, left top", 4096, 16);
        let v = parse_bg_longhand(BgLonghand::Position, &items, 0, items.len(), &len).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].position, [Length::Px(640), Length::Percent(20 * 64)]);
        let (items, _) = tokenize_items("contain, 5px 6px", 4096, 16);
        let v = parse_bg_longhand(BgLonghand::Size, &items, 0, items.len(), &len).unwrap();
        assert_eq!(v[0].size, BgSize::Contain);
        assert_eq!(
            v[1].size,
            BgSize::Explicit(Length::Px(320), Length::Px(384))
        );
        let (items, _) = tokenize_items("-1px", 4096, 16);
        assert!(parse_bg_longhand(BgLonghand::Size, &items, 0, items.len(), &len).is_none());
        for bad in ["cover cover", "top bottom", "repeat no-repeat repeat", ""] {
            let (items, _) = tokenize_items(bad, 4096, 16);
            let all = [BgLonghand::Position, BgLonghand::Size, BgLonghand::Repeat];
            assert!(
                all.iter()
                    .all(|w| parse_bg_longhand(*w, &items, 0, items.len(), &len).is_none()),
                "{bad}"
            );
        }
        let layers = images("url(a.png), linear-gradient(red, blue), url(b.png)", false).unwrap();
        let (items, _) = tokenize_items("no-repeat", 4096, 16);
        let v = parse_bg_longhand(BgLonghand::Repeat, &items, 0, items.len(), &len).unwrap();
        let out = apply_bg_longhand(&layers, BgLonghand::Repeat, &v).unwrap();
        // Every layer, gradients too.
        for l in out.iter() {
            assert_eq!(l.as_ref().unwrap().place().repeat, [Repeat::NoRepeat; 2]);
        }
        assert!(matches!(out[1], Some(Gradient::Linear { .. })));
        assert!(apply_bg_longhand(&[None], BgLonghand::Repeat, &v).is_none());
    }

    #[test]
    fn gradient_grid_layers() {
        // The graph-paper grid of rscraft.resincore.tech: four tiled layers.
        let src = "linear-gradient(rgba(11,103,160,.1) 1px, transparent 1px), \
                   linear-gradient(90deg, rgba(11,103,160,.1) 1px, transparent 1px), \
                   linear-gradient(rgba(11,103,160,.05) 1px, transparent 1px), \
                   linear-gradient(90deg, rgba(11,103,160,.05) 1px, transparent 1px)";
        let layers = images(src, false).unwrap();
        assert_eq!(layers.len(), 4);
        let Some(Gradient::Linear { dir, stops, .. }) = &layers[1] else {
            panic!("{layers:?}")
        };
        assert_eq!(*dir, LinearDir::Angle(90 * 64));
        assert_eq!(stops[0].pos, Some(Length::Px(64)));
        assert_eq!(stops[1].pos, Some(Length::Px(64)));
        assert_eq!(stops[1].color.a, 0);
        let (items, _) = tokenize_items("96px 96px, 96px 96px, 24px 24px, 24px 24px", 4096, 16);
        let v = parse_bg_longhand(BgLonghand::Size, &items, 0, items.len(), &len).unwrap();
        let out = apply_bg_longhand(&layers, BgLonghand::Size, &v).unwrap();
        let sizes: Vec<_> = out
            .iter()
            .map(|l| l.as_ref().unwrap().place().size)
            .collect();
        let sq = |p: i32| BgSize::Explicit(Length::Px(p * 64), Length::Px(p * 64));
        assert_eq!(sizes, [sq(96), sq(96), sq(24), sq(24)]);
        // A shorter list repeats.
        let (items, _) = tokenize_items("content-box, padding-box", 4096, 16);
        let v = parse_bg_longhand(BgLonghand::Clip, &items, 0, items.len(), &len).unwrap();
        let out = apply_bg_longhand(&out, BgLonghand::Clip, &v).unwrap();
        let clips: Vec<_> = out
            .iter()
            .map(|l| l.as_ref().unwrap().place().clip)
            .collect();
        assert_eq!(
            clips,
            [
                BgBox::Content,
                BgBox::Padding,
                BgBox::Content,
                BgBox::Padding
            ]
        );
        // The inherited placement is every layer's.
        assert_eq!(layer_places(&out).len(), 4);
        // Shorthand layers carry their own size and boxes.
        let g = images(
            "linear-gradient(red 1px, blue 1px) 0 0 / 24px 24px content-box, \
             linear-gradient(red, blue) padding-box border-box no-repeat",
            true,
        )
        .unwrap();
        let p0 = g[0].as_ref().unwrap().place();
        assert_eq!(p0.size, sq(24));
        assert_eq!((p0.origin, p0.clip), (BgBox::Content, BgBox::Content));
        let p1 = g[1].as_ref().unwrap().place();
        assert_eq!((p1.origin, p1.clip), (BgBox::Padding, BgBox::Border));
        assert_eq!(p1.repeat, [Repeat::NoRepeat; 2]);
        let (items, _) = tokenize_items("text", 4096, 16);
        assert!(parse_bg_longhand(BgLonghand::Origin, &items, 0, items.len(), &len).is_none());
        assert!(parse_bg_longhand(BgLonghand::Clip, &items, 0, items.len(), &len).is_some());
    }

    #[test]
    fn shadows_and_radii() {
        let (items, _) = tokenize_items(
            "0 0 24px #2ef2ff55, inset 0 1px 0 rgb(255 255 255 / 10%)",
            4096,
            16,
        );
        let s = parse_shadows(
            &items,
            0,
            items.len(),
            &len,
            &color,
            Rgba::new(0, 0, 0, 255),
        )
        .unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].blur, 24 * 64);
        assert!(s[1].inset);
        let (items, _) = tokenize_items("1px", 64, 16);
        assert!(parse_shadows(&items, 0, items.len(), &len, &color, Rgba::TRANSPARENT).is_none());
        let (items, _) = tokenize_items("10px 5% / 2px", 64, 16);
        let c = radius_shorthand(&items, 0, items.len()).unwrap();
        assert_eq!(
            parse_radius(&items, c[1].0, c[1].0 + 1, &len),
            Some([Length::Percent(5 * 64); 2])
        );
        let (items, _) = tokenize_items("-1px", 64, 16);
        assert!(parse_radius(&items, 0, items.len(), &len).is_none());
    }
}
