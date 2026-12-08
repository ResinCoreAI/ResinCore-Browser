//! The tree walk: computes each element's style (presentation attributes, then `<style>`
//! rules by specificity, then the `style` attribute; inherited properties from the parent),
//! turns shapes into paths and paints them.

use std::collections::HashMap;

use crate::Limits;
use crate::geom::{
    Poly, Pt, Seg, Transform, ellipse_path, flatten, parse_path, parse_transform, points_path,
    rect_path,
};
use crate::parse::{self, Color, ColorValue, Length, Paint, Rule, length, number_list};
use crate::raster::{self, FillRule, GradientKind, Pixmap, Shader, Source, Spread};
use crate::stroke::{Cap, Join, StrokeStyle, stroke};
use crate::xml::{Element, Tree};

/// Properties read from attributes and style declarations.
const PROPERTIES: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "opacity",
    "display",
    "visibility",
    "color",
    "stop-color",
    "stop-opacity",
];

/// Most `<style>` rules used.
const MAX_RULES: usize = 4096;
/// Deepest `<use>` nesting.
const MAX_USE_DEPTH: usize = 8;
/// Longest `href` chain between gradients.
const MAX_GRADIENT_CHAIN: usize = 8;
/// Flattening tolerance in device pixels.
const TOLERANCE: f64 = 0.2;

#[derive(Clone, Debug)]
struct Style {
    fill: Paint,
    fill_opacity: f32,
    fill_rule: FillRule,
    stroke: Paint,
    stroke_width: Length,
    stroke_opacity: f32,
    cap: Cap,
    join: Join,
    miter_limit: f64,
    color: Color,
    visible: bool,
    // Not inherited.
    opacity: f32,
    display: bool,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            fill: Paint::Color(ColorValue::Color(Color::BLACK)),
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            stroke: Paint::None,
            stroke_width: Length::Px(1.0),
            stroke_opacity: 1.0,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 4.0,
            color: Color::BLACK,
            visible: true,
            opacity: 1.0,
            display: true,
        }
    }
}

fn opacity_value(v: &str) -> Option<f32> {
    let v = v.trim();
    let x: f64 = match v.strip_suffix('%') {
        Some(p) => p.trim().parse::<f64>().ok()? / 100.0,
        None => v.parse().ok()?,
    };
    x.is_finite().then_some(x.clamp(0.0, 1.0) as f32)
}

impl Style {
    /// The style of a child: inherited properties kept, the others reset.
    fn inherit(&self) -> Style {
        Style {
            opacity: 1.0,
            display: true,
            ..self.clone()
        }
    }

    fn apply(&mut self, name: &str, value: &str) {
        let v = value.trim();
        if v.eq_ignore_ascii_case("inherit") {
            return;
        }
        match name {
            "fill" => {
                if let Some(p) = parse::paint(v) {
                    self.fill = p;
                }
            }
            "stroke" => {
                if let Some(p) = parse::paint(v) {
                    self.stroke = p;
                }
            }
            "fill-opacity" => self.fill_opacity = opacity_value(v).unwrap_or(self.fill_opacity),
            "stroke-opacity" => {
                self.stroke_opacity = opacity_value(v).unwrap_or(self.stroke_opacity);
            }
            "opacity" => self.opacity = opacity_value(v).unwrap_or(self.opacity),
            "fill-rule" => match v {
                "nonzero" => self.fill_rule = FillRule::NonZero,
                "evenodd" => self.fill_rule = FillRule::EvenOdd,
                _ => {}
            },
            "stroke-width" => {
                if let Some(l) = length(v).filter(|l| match l {
                    Length::Px(x) | Length::Percent(x) => *x >= 0.0,
                }) {
                    self.stroke_width = l;
                }
            }
            "stroke-linecap" => match v {
                "butt" => self.cap = Cap::Butt,
                "round" => self.cap = Cap::Round,
                "square" => self.cap = Cap::Square,
                _ => {}
            },
            "stroke-linejoin" => match v {
                "miter" | "miter-clip" | "arcs" => self.join = Join::Miter,
                "round" => self.join = Join::Round,
                "bevel" => self.join = Join::Bevel,
                _ => {}
            },
            "stroke-miterlimit" => {
                if let Ok(m) = v.parse::<f64>() {
                    if m >= 1.0 && m.is_finite() {
                        self.miter_limit = m;
                    }
                }
            }
            "color" => {
                if let Some(ColorValue::Color(c)) = parse::color(v) {
                    self.color = c;
                }
            }
            "display" => self.display = v != "none",
            "visibility" => self.visible = !matches!(v, "hidden" | "collapse"),
            _ => {}
        }
    }
}

/// Rendering state.
pub struct Ctx<'a> {
    tree: &'a Tree,
    rules: Vec<Rule>,
    ids: HashMap<&'a str, usize>,
    pm: Pixmap,
    work: u64,
    points: usize,
    elements: usize,
    use_depth: usize,
    /// Current viewport size (user units), for percentages.
    viewport: (f64, f64),
    stopped: bool,
    limits: &'a Limits,
}

/// Renders `tree` into a `width × height` pixmap, mapping the root viewport (`intrinsic`
/// user units) to it.
pub fn render(
    tree: &Tree,
    intrinsic: (f64, f64),
    width: u32,
    height: u32,
    limits: &Limits,
) -> Pixmap {
    let mut ids = HashMap::new();
    let mut rules = Vec::new();
    for (i, e) in tree.elements.iter().enumerate() {
        if let Some(id) = e.attr("id") {
            // The first element with an id wins.
            ids.entry(id).or_insert(i);
        }
        if e.name == "style" && rules.len() < MAX_RULES {
            let ty = e.attr("type").unwrap_or("text/css");
            if ty.is_empty() || ty.eq_ignore_ascii_case("text/css") {
                rules.extend(parse::stylesheet(&e.text, MAX_RULES - rules.len()));
            }
        }
    }
    rules.sort_by_key(|r| (r.selector.specificity(), r.order));
    let mut ctx = Ctx {
        tree,
        rules,
        ids,
        pm: Pixmap::new(width, height),
        work: limits.max_work,
        points: limits.max_points,
        elements: 0,
        use_depth: 0,
        viewport: intrinsic,
        stopped: false,
        limits,
    };
    let root = &tree.elements[0];
    let scale = Transform::scale(
        f64::from(width) / intrinsic.0.max(1e-9),
        f64::from(height) / intrinsic.1.max(1e-9),
    );
    let style = ctx.style_of(root, &Style::default());
    if style.display {
        let vb = view_box(root);
        let m = scale.then(&viewbox_transform(root, vb, intrinsic));
        if let Some((_, _, w, h)) = vb {
            ctx.viewport = (w, h);
        }
        ctx.children(root, &style, &m, style.opacity);
    }
    ctx.pm
}

/// `viewBox` as (x, y, w, h); `None` if missing or invalid (w or h ≤ 0).
pub fn view_box(e: &Element) -> Option<(f64, f64, f64, f64)> {
    match number_list(e.attr("viewBox")?)?.as_slice() {
        &[x, y, w, h] if w > 0.0 && h > 0.0 => Some((x, y, w, h)),
        _ => None,
    }
}

/// The viewBox → viewport transform (`preserveAspectRatio`), identity without a viewBox.
fn viewbox_transform(e: &Element, vb: Option<(f64, f64, f64, f64)>, size: (f64, f64)) -> Transform {
    let Some((x, y, w, h)) = vb else {
        return Transform::IDENTITY;
    };
    let par = e.attr("preserveAspectRatio").unwrap_or("xMidYMid meet");
    let mut words = par.split_ascii_whitespace();
    let align = words.next().unwrap_or("xMidYMid");
    let slice = words.next() == Some("slice");
    let (sx, sy) = (size.0 / w, size.1 / h);
    if align == "none" {
        return Transform([sx, 0.0, 0.0, sy, -x * sx, -y * sy]);
    }
    let s = if slice { sx.max(sy) } else { sx.min(sy) };
    let (ax, ay) = match align.get(..4).zip(align.get(4..)) {
        Some((ax, ay)) => (ax, ay),
        None => ("xMid", "YMid"),
    };
    let fx = match ax {
        "xMin" => 0.0,
        "xMax" => 1.0,
        _ => 0.5,
    };
    let fy = match ay {
        "YMin" => 0.0,
        "YMax" => 1.0,
        _ => 0.5,
    };
    let tx = (size.0 - w * s) * fx - x * s;
    let ty = (size.1 - h * s) * fy - y * s;
    Transform([s, 0.0, 0.0, s, tx, ty])
}

impl Ctx<'_> {
    fn style_of(&self, e: &Element, parent: &Style) -> Style {
        let mut s = parent.inherit();
        for (n, v) in &e.attrs {
            if PROPERTIES.contains(&n.as_str()) {
                s.apply(n, v);
            }
        }
        if !self.rules.is_empty() {
            let classes: Vec<&str> = e
                .attr("class")
                .map(|c| c.split_ascii_whitespace().collect())
                .unwrap_or_default();
            let id = e.attr("id");
            for r in &self.rules {
                let sel = &r.selector;
                let ok = sel.tag.as_deref().is_none_or(|t| t == e.name)
                    && sel.id.as_deref().is_none_or(|i| Some(i) == id)
                    && sel.classes.iter().all(|c| classes.contains(&c.as_str()));
                if ok {
                    for (n, v) in &r.decls {
                        s.apply(n, v);
                    }
                }
            }
        }
        if let Some(st) = e.attr("style") {
            for (n, v) in parse::declarations(st) {
                s.apply(&n, &v);
            }
        }
        s
    }

    fn length_attr(&self, e: &Element, name: &str, axis: u8, default: f64) -> f64 {
        let reference = match axis {
            0 => self.viewport.0,
            1 => self.viewport.1,
            _ => diag(self.viewport),
        };
        e.attr(name)
            .and_then(length)
            .map_or(default, |l| l.resolve(reference))
    }

    fn children(&mut self, e: &Element, style: &Style, m: &Transform, opacity: f32) {
        for &c in &e.children {
            if self.stopped {
                return;
            }
            self.element(c, style, m, opacity);
        }
    }

    fn element(&mut self, idx: usize, parent: &Style, m: &Transform, opacity: f32) {
        self.elements += 1;
        if self.elements > self.limits.max_elements * 4 {
            self.stopped = true;
            return;
        }
        let e = &self.tree.elements[idx];
        let style = self.style_of(e, parent);
        if !style.display {
            return;
        }
        let m = match e.attr("transform") {
            Some(t) => m.then(&parse_transform(t)),
            None => *m,
        };
        let opacity = opacity * style.opacity;
        if opacity <= 0.0 {
            return;
        }
        match e.name.as_str() {
            "g" | "a" | "switch" => self.children(e, &style, &m, opacity),
            "svg" => self.viewport_element(e, None, &style, &m, opacity),
            "use" => self.use_element(e, &style, &m, opacity),
            "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => {
                let segs = self.shape(e);
                if !segs.is_empty() && style.visible {
                    self.draw(&segs, &style, &m, opacity);
                }
            }
            _ => {}
        }
    }

    /// A nested `<svg>`, or a `<symbol>` instantiated by `<use>` (with the `use` size).
    fn viewport_element(
        &mut self,
        e: &Element,
        size: Option<(f64, f64)>,
        style: &Style,
        m: &Transform,
        opacity: f32,
    ) {
        let x = self.length_attr(e, "x", 0, 0.0);
        let y = self.length_attr(e, "y", 1, 0.0);
        let (w, h) = size.unwrap_or_else(|| {
            (
                self.length_attr(e, "width", 0, self.viewport.0),
                self.length_attr(e, "height", 1, self.viewport.1),
            )
        });
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let vb = view_box(e);
        let inner = m
            .then(&Transform::translate(x, y))
            .then(&viewbox_transform(e, vb, (w, h)));
        let saved = self.viewport;
        self.viewport = vb.map_or((w, h), |(_, _, vw, vh)| (vw, vh));
        self.children(e, style, &inner, opacity);
        self.viewport = saved;
    }

    fn use_element(&mut self, e: &Element, style: &Style, m: &Transform, opacity: f32) {
        let Some(id) = e.href().and_then(|h| h.strip_prefix('#')) else {
            return;
        };
        let Some(&target) = self.ids.get(id) else {
            return;
        };
        if self.use_depth >= MAX_USE_DEPTH {
            return;
        }
        let x = self.length_attr(e, "x", 0, 0.0);
        let y = self.length_attr(e, "y", 1, 0.0);
        let m = m.then(&Transform::translate(x, y));
        self.use_depth += 1;
        let t = &self.tree.elements[target];
        if t.name == "symbol" {
            let ts = self.style_of(t, style);
            if ts.display {
                let w = self.length_attr(e, "width", 0, self.viewport.0);
                let h = self.length_attr(e, "height", 1, self.viewport.1);
                let m = match t.attr("transform") {
                    Some(tr) => m.then(&parse_transform(tr)),
                    None => m,
                };
                self.viewport_element(t, Some((w, h)), &ts, &m, opacity * ts.opacity);
            }
        } else if t.name != "svg" || target != 0 {
            self.element(target, style, &m, opacity);
        }
        self.use_depth -= 1;
    }

    fn shape(&self, e: &Element) -> Vec<Seg> {
        let max = self.limits.max_points;
        let num = |n: &str, axis: u8| self.length_attr(e, n, axis, 0.0);
        match e.name.as_str() {
            "path" => e.attr("d").map(|d| parse_path(d, max)).unwrap_or_default(),
            "rect" => {
                let (w, h) = (num("width", 0), num("height", 1));
                if w <= 0.0 || h <= 0.0 {
                    return Vec::new();
                }
                let rx = e
                    .attr("rx")
                    .and_then(length)
                    .map(|l| l.resolve(self.viewport.0));
                let ry = e
                    .attr("ry")
                    .and_then(length)
                    .map(|l| l.resolve(self.viewport.1));
                let (rx, ry) = match (rx.filter(|v| *v >= 0.0), ry.filter(|v| *v >= 0.0)) {
                    (Some(x), Some(y)) => (x, y),
                    (Some(x), None) => (x, x),
                    (None, Some(y)) => (y, y),
                    (None, None) => (0.0, 0.0),
                };
                rect_path(
                    num("x", 0),
                    num("y", 1),
                    w,
                    h,
                    rx.min(w / 2.0),
                    ry.min(h / 2.0),
                )
            }
            "circle" => {
                let r = num("r", 2);
                if r <= 0.0 {
                    return Vec::new();
                }
                ellipse_path(num("cx", 0), num("cy", 1), r, r)
            }
            "ellipse" => {
                let (rx, ry) = (num("rx", 0), num("ry", 1));
                if rx <= 0.0 || ry <= 0.0 {
                    return Vec::new();
                }
                ellipse_path(num("cx", 0), num("cy", 1), rx, ry)
            }
            "line" => vec![
                Seg::Move((num("x1", 0), num("y1", 1))),
                Seg::Line((num("x2", 0), num("y2", 1))),
            ],
            "polyline" | "polygon" => {
                points_path(e.attr("points").unwrap_or(""), e.name == "polygon", max)
            }
            _ => Vec::new(),
        }
    }

    fn draw(&mut self, segs: &[Seg], style: &Style, m: &Transform, opacity: f32) {
        let scale = m.max_scale();
        if scale.is_nan() || scale <= 0.0 || !m.is_finite() {
            return;
        }
        let tol = TOLERANCE / scale;
        let polys = flatten(segs, tol, &mut self.points);
        let bbox = bounds(&polys);
        if !matches!(style.fill, Paint::None) {
            let shader = self.paint(&style.fill, style, style.fill_opacity, bbox, m);
            if let Some(src) = shader {
                let dev: Vec<Vec<Pt>> = polys
                    .iter()
                    .map(|p| p.pts.iter().map(|&q| m.apply(q)).collect())
                    .collect();
                self.fill(&dev, style.fill_rule, &src, opacity);
            }
        }
        if !matches!(style.stroke, Paint::None) {
            let width = style.stroke_width.resolve(diag(self.viewport));
            if width > 0.0 {
                if let Some(src) = self.paint(&style.stroke, style, style.stroke_opacity, bbox, m) {
                    let st = StrokeStyle {
                        width,
                        cap: style.cap,
                        join: style.join,
                        miter_limit: style.miter_limit,
                    };
                    let outline = stroke(&polys, &st, tol, &mut self.points);
                    let dev: Vec<Vec<Pt>> = outline
                        .iter()
                        .map(|p| p.iter().map(|&q| m.apply(q)).collect())
                        .collect();
                    self.fill(&dev, FillRule::NonZero, &src, opacity);
                }
            }
        }
        if self.points == 0 {
            self.stopped = true;
        }
    }

    fn fill(&mut self, polys: &[Vec<Pt>], rule: FillRule, src: &Paintable, opacity: f32) {
        let source = match src {
            Paintable::Solid(c) => Source::Solid(*c),
            Paintable::Gradient(g) => Source::Gradient(g),
        };
        if !raster::fill(&mut self.pm, polys, rule, &source, opacity, &mut self.work) {
            self.stopped = true;
        }
    }

    /// What `paint` resolves to for a shape with user-space bounding box `bbox`.
    fn paint(
        &self,
        paint: &Paint,
        style: &Style,
        alpha: f32,
        bbox: Option<(f64, f64, f64, f64)>,
        m: &Transform,
    ) -> Option<Paintable> {
        let solid = |c: &ColorValue| {
            let c = match c {
                ColorValue::Color(c) => *c,
                ColorValue::Current => style.color,
            };
            let a = c.a * alpha;
            (a > 0.0).then(|| {
                Paintable::Solid([
                    f32::from(c.r) / 255.0 * a,
                    f32::from(c.g) / 255.0 * a,
                    f32::from(c.b) / 255.0 * a,
                    a,
                ])
            })
        };
        match paint {
            Paint::None => None,
            Paint::Color(c) => solid(c),
            Paint::Url(id, fallback) => {
                let target = self.ids.get(id.as_str()).map(|&i| &self.tree.elements[i]);
                match target {
                    Some(g) if g.name == "linearGradient" || g.name == "radialGradient" => {
                        self.gradient(g, style, alpha, bbox, m)
                    }
                    _ => fallback.as_ref().and_then(solid),
                }
            }
        }
    }

    /// The gradient attribute `name`, following `href` to other gradients.
    fn gradient_attr<'t>(&'t self, g: &'t Element, name: &str) -> Option<&'t str> {
        let mut cur = g;
        for _ in 0..MAX_GRADIENT_CHAIN {
            if let Some(v) = cur.attr(name) {
                return Some(v);
            }
            cur = self.gradient_href(cur)?;
        }
        None
    }

    fn gradient_href<'t>(&'t self, g: &Element) -> Option<&'t Element> {
        let id = g.href()?.strip_prefix('#')?;
        let t = &self.tree.elements[*self.ids.get(id)?];
        (t.name == "linearGradient" || t.name == "radialGradient").then_some(t)
    }

    /// Stops of `g` (or of the first gradient in its `href` chain that has any):
    /// offset and premultiplied-later color with alpha.
    fn stops(&self, g: &Element, style: &Style) -> Vec<(f32, Color)> {
        let mut cur = g;
        for _ in 0..MAX_GRADIENT_CHAIN {
            let stops: Vec<&Element> = cur
                .children
                .iter()
                .map(|&c| &self.tree.elements[c])
                .filter(|c| c.name == "stop")
                .collect();
            if !stops.is_empty() {
                let mut out = Vec::new();
                let mut last = 0f32;
                for s in stops.into_iter().take(256) {
                    let off = s
                        .attr("offset")
                        .and_then(opacity_value)
                        .unwrap_or(0.0)
                        .max(last);
                    last = off;
                    let mut color = Color::BLACK;
                    let mut op = 1.0f32;
                    let mut decl = |n: &str, v: &str| match n {
                        "stop-color" => match parse::color(v) {
                            Some(ColorValue::Color(c)) => color = c,
                            Some(ColorValue::Current) => color = style.color,
                            None => {}
                        },
                        "stop-opacity" => op = opacity_value(v).unwrap_or(op),
                        _ => {}
                    };
                    for (n, v) in &s.attrs {
                        decl(n, v);
                    }
                    let classes: Vec<&str> = s
                        .attr("class")
                        .map(|c| c.split_ascii_whitespace().collect())
                        .unwrap_or_default();
                    for r in &self.rules {
                        let sel = &r.selector;
                        if sel.tag.as_deref().is_none_or(|t| t == "stop")
                            && sel.id.as_deref().is_none_or(|i| Some(i) == s.attr("id"))
                            && sel.classes.iter().all(|c| classes.contains(&c.as_str()))
                        {
                            for (n, v) in &r.decls {
                                decl(n, v);
                            }
                        }
                    }
                    if let Some(st) = s.attr("style") {
                        for (n, v) in parse::declarations(st) {
                            decl(&n, &v);
                        }
                    }
                    color.a *= op;
                    out.push((off, color));
                }
                return out;
            }
            match self.gradient_href(cur) {
                Some(n) => cur = n,
                None => break,
            }
        }
        Vec::new()
    }

    fn gradient(
        &self,
        g: &Element,
        style: &Style,
        alpha: f32,
        bbox: Option<(f64, f64, f64, f64)>,
        m: &Transform,
    ) -> Option<Paintable> {
        let stops = self.stops(g, style);
        let premul = |c: Color| {
            let a = c.a * alpha;
            [
                f32::from(c.r) / 255.0 * a,
                f32::from(c.g) / 255.0 * a,
                f32::from(c.b) / 255.0 * a,
                a,
            ]
        };
        match stops.as_slice() {
            [] => return None,
            [(_, c)] => return Some(Paintable::Solid(premul(*c))),
            _ => {}
        }
        let user_space = self.gradient_attr(g, "gradientUnits") == Some("userSpaceOnUse");
        let space = if user_space {
            Transform::IDENTITY
        } else {
            let (x, y, w, h) = bbox?;
            if w <= 0.0 || h <= 0.0 {
                return None;
            }
            Transform([w, 0.0, 0.0, h, x, y])
        };
        let gt = self
            .gradient_attr(g, "gradientTransform")
            .map(parse_transform)
            .unwrap_or_default();
        let full = m.then(&space).then(&gt);
        // Device pixel centres are sampled at (x + ½, y + ½).
        let inv = full.invert()?;
        let coord = |name: &str, default: &str, axis: u8| -> f64 {
            let l = self
                .gradient_attr(g, name)
                .and_then(length)
                .or_else(|| length(default))
                .unwrap_or(Length::Px(0.0));
            if user_space {
                let reference = match axis {
                    0 => self.viewport.0,
                    1 => self.viewport.1,
                    _ => diag(self.viewport),
                };
                l.resolve(reference)
            } else {
                l.resolve(1.0)
            }
        };
        let kind = if g.name == "linearGradient" {
            GradientKind::Linear {
                p1: (coord("x1", "0%", 0), coord("y1", "0%", 1)),
                p2: (coord("x2", "100%", 0), coord("y2", "0%", 1)),
            }
        } else {
            GradientKind::Radial {
                c: (coord("cx", "50%", 0), coord("cy", "50%", 1)),
                r: coord("r", "50%", 2),
            }
        };
        let spread = match self.gradient_attr(g, "spreadMethod") {
            Some("reflect") => Spread::Reflect,
            Some("repeat") => Spread::Repeat,
            _ => Spread::Pad,
        };
        let mut ramp = Box::new([[0f32; 4]; 256]);
        for (i, slot) in ramp.iter_mut().enumerate() {
            let t = i as f32 / 255.0;
            let j = stops.iter().position(|(o, _)| *o >= t);
            let c = match j {
                None => stops[stops.len() - 1].1,
                Some(0) => stops[0].1,
                Some(j) => {
                    let (o0, c0) = stops[j - 1];
                    let (o1, c1) = stops[j];
                    let f = if o1 > o0 { (t - o0) / (o1 - o0) } else { 1.0 };
                    let lerp = |a: u8, b: u8| {
                        (f32::from(a) + (f32::from(b) - f32::from(a)) * f).round() as u8
                    };
                    Color {
                        r: lerp(c0.r, c1.r),
                        g: lerp(c0.g, c1.g),
                        b: lerp(c0.b, c1.b),
                        a: c0.a + (c1.a - c0.a) * f,
                    }
                }
            };
            *slot = premul(c);
        }
        Some(Paintable::Gradient(Shader {
            inv,
            kind,
            spread,
            ramp,
        }))
    }
}

enum Paintable {
    Solid([f32; 4]),
    Gradient(Shader),
}

/// `sqrt((w² + h²) / 2)`: the reference length of percentages on neither axis.
fn diag((w, h): (f64, f64)) -> f64 {
    ((w * w + h * h) / 2.0).sqrt()
}

fn bounds(polys: &[Poly]) -> Option<(f64, f64, f64, f64)> {
    let mut it = polys.iter().flat_map(|p| p.pts.iter());
    let first = *it.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.0, first.1, first.0, first.1);
    for &(x, y) in it {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}
