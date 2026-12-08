//! The content stream interpreter (ISO 32000-1 §8, §9.4): graphics state, paths, painting,
//! clipping, text, images and form XObjects, drawn into a premultiplied RGBA pixmap.
//!
//! Not drawn: shadings (`sh`, shading patterns), tiling patterns, Type 3 glyphs, dash
//! patterns (lines are solid), soft masks in `gs`, blend modes and transparency groups.
//! Every page is bounded by [`Limits::max_ops`], [`Limits::max_work`] and
//! [`Limits::max_points`]: when one runs out, the page stops where it is.

use std::sync::Arc;

use resincore_vector::geom::{Poly, Pt, Seg, Transform, flatten};
use resincore_vector::raster::{self, Clip, FillRule, ImageSource, Mask, Pixmap, Source};
use resincore_vector::stroke::{Cap, Join, StrokeStyle, stroke};

use crate::color::{ColorSpace, color_space};
use crate::document::Document;
use crate::font::PdfFont;
use crate::image::{self, Rgba};
use crate::object::{Dict, Lexer, Object, Stream, Token, is_ws};
use crate::{Limits, PdfError};

/// Curve flattening tolerance in device pixels.
const TOLERANCE: f64 = 0.2;
/// Deepest `q` nesting kept (deeper saves are ignored, their restores too).
const MAX_SAVE_DEPTH: usize = 256;
/// Bytes of decoded images cached per document.
const MAX_IMAGE_CACHE: u64 = 128 << 20;

#[derive(Clone)]
struct ClipState {
    /// Device rectangle `[x0, y0, x1, y1]`.
    rect: [f64; 4],
    mask: Option<Arc<Mask>>,
}

#[derive(Clone)]
struct Gs {
    ctm: Transform,
    clip: ClipState,
    fill_cs: ColorSpace,
    fill: Option<[f32; 3]>,
    stroke_cs: ColorSpace,
    stroke: Option<[f32; 3]>,
    lw: f64,
    cap: Cap,
    join: Join,
    miter: f64,
    fill_alpha: f32,
    stroke_alpha: f32,
    font: Option<Arc<PdfFont>>,
    size: f64,
    tc: f64,
    tw: f64,
    th: f64,
    tl: f64,
    rise: f64,
    tr: i64,
}

struct Ctx<'a> {
    doc: &'a Document,
    limits: Limits,
    pm: Pixmap,
    work: u64,
    points: usize,
    ops: u64,
    stopped: bool,
    forms: Vec<u32>,
}

/// The size of page `index` in points, after `/Rotate`.
pub fn page_size(doc: &Document, index: usize) -> Option<(f64, f64)> {
    let p = doc.pages.get(index)?;
    let (w, h) = (p.crop[2] - p.crop[0], p.crop[3] - p.crop[1]);
    Some(if p.rotate % 180 == 90 { (h, w) } else { (w, h) })
}

/// Renders page `index` at `scale` device pixels per point (on white).
pub fn render_page(doc: &Document, index: usize, scale: f64) -> Result<Rgba, PdfError> {
    let page = doc.pages.get(index).ok_or(PdfError::NoSuchPage)?;
    let limits = doc.limits;
    let (pw, ph) = page_size(doc, index).ok_or(PdfError::NoSuchPage)?;
    let mut scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let side = f64::from(limits.max_side);
    scale = scale.min(side / pw).min(side / ph);
    let px = pw * ph * scale * scale;
    if px > limits.max_pixels as f64 {
        scale *= (limits.max_pixels as f64 / px).sqrt();
    }
    let w = ((pw * scale).round() as u32).max(1);
    let h = ((ph * scale).round() as u32).max(1);
    let mut pm = Pixmap::new(w, h);
    pm.data.iter_mut().for_each(|b| *b = 255);
    let [x0, y0, x1, y1] = page.crop;
    let s = scale;
    let base = match page.rotate {
        90 => Transform([0.0, s, s, 0.0, -y0 * s, -x0 * s]),
        180 => Transform([-s, 0.0, 0.0, s, x1 * s, -y0 * s]),
        270 => Transform([0.0, -s, -s, 0.0, y1 * s, x1 * s]),
        _ => Transform([s, 0.0, 0.0, -s, -x0 * s, y1 * s]),
    };
    doc.decoded.set(0);
    let mut ctx = Ctx {
        doc,
        limits,
        pm,
        work: limits.max_work,
        points: limits.max_points,
        ops: 0,
        stopped: false,
        forms: Vec::new(),
    };
    let gs = Gs {
        ctm: base,
        clip: ClipState {
            rect: [0.0, 0.0, f64::from(w), f64::from(h)],
            mask: None,
        },
        fill_cs: ColorSpace::Gray,
        fill: Some([0.0; 3]),
        stroke_cs: ColorSpace::Gray,
        stroke: Some([0.0; 3]),
        lw: 1.0,
        cap: Cap::Butt,
        join: Join::Miter,
        miter: 10.0,
        fill_alpha: 1.0,
        stroke_alpha: 1.0,
        font: None,
        size: 1.0,
        tc: 0.0,
        tw: 0.0,
        th: 1.0,
        tl: 0.0,
        rise: 0.0,
        tr: 0,
    };
    // Contents: one stream or an array whose streams are concatenated.
    let mut content = Vec::new();
    let contents = doc.resolve(&page.contents);
    let streams: Vec<Object> = match &contents {
        Object::Array(a) => a.iter().take(4096).map(|o| doc.resolve(o)).collect(),
        o => vec![o.clone()],
    };
    for s in streams {
        if let Object::Stream(s) = s
            && let Ok(d) = doc.decode(&s)
        {
            content.extend_from_slice(&d.data);
            content.push(b'\n');
        }
    }
    ctx.run(&content, &page.resources, gs);
    Ok(Rgba {
        width: w,
        height: h,
        data: ctx.pm.data,
    })
}

fn nums(ops: &[Object]) -> Vec<f64> {
    ops.iter().map(|o| o.as_f64().unwrap_or(0.0)).collect()
}

fn map_segs(path: &[Seg], m: &Transform) -> Vec<Seg> {
    path.iter()
        .map(|s| match *s {
            Seg::Move(p) => Seg::Move(m.apply(p)),
            Seg::Line(p) => Seg::Line(m.apply(p)),
            Seg::Quad(a, p) => Seg::Quad(m.apply(a), m.apply(p)),
            Seg::Cubic(a, b, p) => Seg::Cubic(m.apply(a), m.apply(b), m.apply(p)),
            Seg::Close => Seg::Close,
        })
        .collect()
}

/// The axis-aligned rectangle a single closed 4-point polygon describes, if it is one.
fn as_rect(polys: &[Poly]) -> Option<[f64; 4]> {
    let [p] = polys else { return None };
    let mut pts: Vec<Pt> = p.pts.clone();
    if pts.len() == 5 && pts[0] == pts[4] {
        pts.pop();
    }
    if pts.len() != 4 {
        return None;
    }
    let eq = |a: f64, b: f64| (a - b).abs() < 1e-6;
    let axis = (0..4).all(|i| {
        let (a, b) = (pts[i], pts[(i + 1) % 4]);
        eq(a.0, b.0) || eq(a.1, b.1)
    });
    if !axis {
        return None;
    }
    let xs = pts.iter().map(|p| p.0);
    let ys = pts.iter().map(|p| p.1);
    Some([
        xs.clone().fold(f64::MAX, f64::min),
        ys.clone().fold(f64::MAX, f64::min),
        xs.fold(f64::MIN, f64::max),
        ys.fold(f64::MIN, f64::max),
    ])
}

impl Ctx<'_> {
    fn device_polys(&mut self, path: &[Seg], ctm: &Transform) -> Vec<Poly> {
        let dev = map_segs(path, ctm);
        flatten(&dev, TOLERANCE, &mut self.points)
    }

    fn clip_of<'m>(&self, c: &'m ClipState) -> Clip<'m> {
        let (w, h) = (f64::from(self.pm.width), f64::from(self.pm.height));
        let r = [
            c.rect[0].round().clamp(0.0, w) as u32,
            c.rect[1].round().clamp(0.0, h) as u32,
            c.rect[2].round().clamp(0.0, w) as u32,
            c.rect[3].round().clamp(0.0, h) as u32,
        ];
        Clip {
            rect: Some(r),
            mask: c.mask.as_deref(),
        }
    }

    fn fill_polys(
        &mut self,
        gs: &Gs,
        polys: &[Vec<Pt>],
        rule: FillRule,
        src: &Source<'_>,
        alpha: f32,
    ) {
        if self.stopped {
            return;
        }
        let clip = self.clip_of(&gs.clip);
        if !raster::fill_clipped(&mut self.pm, polys, rule, src, alpha, clip, &mut self.work) {
            self.stopped = true;
        }
    }

    fn paint(&mut self, gs: &Gs, path: &[Seg], fill: Option<FillRule>, do_stroke: bool) {
        if path.is_empty() || self.stopped {
            return;
        }
        let polys = self.device_polys(path, &gs.ctm);
        if let (Some(rule), Some(c)) = (fill, gs.fill) {
            let pts: Vec<Vec<Pt>> = polys.iter().map(|p| p.pts.clone()).collect();
            let src = Source::Solid([c[0], c[1], c[2], 1.0]);
            self.fill_polys(gs, &pts, rule, &src, gs.fill_alpha);
        }
        if do_stroke && let Some(c) = gs.stroke {
            self.stroke_polys(gs, &polys, c);
        }
    }

    fn stroke_polys(&mut self, gs: &Gs, polys: &[Poly], c: [f32; 3]) {
        let [a, b, cc, d, ..] = gs.ctm.0;
        let scale = (a * d - b * cc).abs().sqrt();
        // Lines thinner than a pixel are drawn one pixel wide (zero width means thinnest).
        let width = (gs.lw * scale).max(1.0);
        let st = StrokeStyle {
            width,
            cap: gs.cap,
            join: gs.join,
            miter_limit: gs.miter.max(1.0),
        };
        let outline = stroke(polys, &st, TOLERANCE, &mut self.points);
        let src = Source::Solid([c[0], c[1], c[2], 1.0]);
        self.fill_polys(gs, &outline, FillRule::NonZero, &src, gs.stroke_alpha);
    }

    fn clip_to(&mut self, gs: &mut Gs, path: &[Seg], rule: FillRule) {
        if self.stopped {
            return;
        }
        let polys = self.device_polys(path, &gs.ctm);
        if let Some(r) = as_rect(&polys) {
            let c = &mut gs.clip.rect;
            *c = [
                c[0].max(r[0]),
                c[1].max(r[1]),
                c[2].min(r[2]),
                c[3].min(r[3]),
            ];
            return;
        }
        let pts: Vec<Vec<Pt>> = polys.into_iter().map(|p| p.pts).collect();
        match Mask::from_polys(self.pm.width, self.pm.height, &pts, rule, &mut self.work) {
            Some(mut m) => {
                if let Some(old) = &gs.clip.mask {
                    m.intersect(old);
                }
                gs.clip.mask = Some(Arc::new(m));
            }
            None => self.stopped = true,
        }
    }

    fn font(&self, res: &Dict, name: &[u8]) -> Option<Arc<PdfFont>> {
        let doc = self.doc;
        let fonts = doc.get_in(res, b"Font");
        let obj = fonts.as_dict()?.get(name)?.clone();
        let Object::Ref(r) = obj else {
            return PdfFont::load(doc, &obj).map(Arc::new);
        };
        if let Some(f) = doc.fonts.borrow().get(&r.num) {
            return f.clone();
        }
        let f = PdfFont::load(doc, &obj).map(Arc::new);
        let mut cache = doc.fonts.borrow_mut();
        if cache.len() < 4096 {
            cache.insert(r.num, f.clone());
        }
        f
    }

    fn show_text(&mut self, gs: &Gs, tm: &mut Transform, s: &[u8]) {
        let Some(font) = gs.font.clone() else { return };
        let draw = !matches!(gs.tr, 3 | 7);
        for code in font.codes(s) {
            if self.stopped {
                return;
            }
            let w0 = font.width(code);
            if draw && let Some(outline) = font.outline(code) {
                let trm = gs.ctm.then(tm).then(&Transform([
                    gs.size * gs.th,
                    0.0,
                    0.0,
                    gs.size,
                    0.0,
                    gs.rise,
                ]));
                let fill = matches!(gs.tr, 0 | 2 | 4 | 6);
                let do_stroke = matches!(gs.tr, 1 | 2 | 5 | 6);
                let polys = {
                    let dev = map_segs(&outline, &trm);
                    flatten(&dev, TOLERANCE, &mut self.points)
                };
                if fill && let Some(c) = gs.fill {
                    let pts: Vec<Vec<Pt>> = polys.iter().map(|p| p.pts.clone()).collect();
                    let src = Source::Solid([c[0], c[1], c[2], 1.0]);
                    self.fill_polys(gs, &pts, FillRule::NonZero, &src, gs.fill_alpha);
                }
                if do_stroke && let Some(c) = gs.stroke {
                    self.stroke_polys(gs, &polys, c);
                }
            }
            let space = if !font.composite && code == 32 {
                gs.tw
            } else {
                0.0
            };
            let tx = (w0 * gs.size + gs.tc + space) * gs.th;
            *tm = tm.then(&Transform::translate(tx, 0.0));
        }
    }

    fn draw_image(&mut self, gs: &Gs, img: &Rgba) {
        if self.stopped || img.width == 0 || img.height == 0 {
            return;
        }
        let corners: Vec<Pt> = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
            .iter()
            .map(|&p| gs.ctm.apply(p))
            .collect();
        // Reduce large images to about their device size first (box filter).
        let [a, b, c, d, ..] = gs.ctm.0;
        let (dw, dh) = ((a * a + b * b).sqrt(), (c * c + d * d).sqrt());
        let reduced;
        let mut src: &Rgba = img;
        if f64::from(img.width) > 2.0 * dw || f64::from(img.height) > 2.0 * dh {
            let tw = (dw.ceil().max(1.0) as u32).min(img.width);
            let th = (dh.ceil().max(1.0) as u32).min(img.height);
            let bm = resincore_image::Bitmap {
                width: img.width,
                height: img.height,
                rgba: img.data.clone(),
            };
            if let Some(r) = resincore_image::resample::box_reduce(&bm, tw, th) {
                reduced = Rgba {
                    width: r.width,
                    height: r.height,
                    data: r.rgba,
                };
                src = &reduced;
            }
        }
        let (w, h) = (f64::from(src.width), f64::from(src.height));
        let to_unit = Transform([1.0 / w, 0.0, 0.0, -1.0 / h, 0.0, 1.0]);
        let Some(inv) = gs.ctm.then(&to_unit).invert() else {
            return;
        };
        let is = ImageSource {
            inv,
            width: src.width,
            height: src.height,
            data: &src.data,
        };
        self.fill_polys(
            gs,
            &[corners],
            FillRule::NonZero,
            &Source::Image(&is),
            gs.fill_alpha,
        );
    }

    fn image_xobject(&mut self, gs: &Gs, num: Option<u32>, s: &Stream, res: &Dict) {
        let doc = self.doc;
        let is_mask = doc.get_in(&s.dict, b"ImageMask").as_bool().unwrap_or(false);
        if !is_mask
            && let Some(n) = num
            && let Some(cached) = doc.images.borrow().get(&n)
        {
            if let Some(img) = cached.clone() {
                self.draw_image(gs, &img);
            }
            return;
        }
        let fill = gs.fill.unwrap_or([0.0; 3]);
        let img = doc
            .decode(s)
            .ok()
            .and_then(|d| image::decode(doc, &s.dict, &d, Some(res), fill, 0))
            .map(Arc::new);
        if is_mask && gs.fill.is_none() {
            return;
        }
        if let Some(img) = &img {
            self.draw_image(gs, img);
        }
        if !is_mask && let Some(n) = num {
            let bytes = img.as_ref().map_or(0, |i| i.data.len() as u64);
            if doc.image_bytes.get() + bytes <= MAX_IMAGE_CACHE {
                doc.image_bytes.set(doc.image_bytes.get() + bytes);
                doc.images.borrow_mut().insert(n, img);
            }
        }
    }

    fn form_xobject(&mut self, gs: &Gs, num: Option<u32>, s: &Stream, res: &Dict) {
        if self.forms.len() >= self.limits.max_form_depth
            || num.is_some_and(|n| self.forms.contains(&n))
        {
            return;
        }
        let doc = self.doc;
        let mut g = gs.clone();
        if let Some(m) = doc.get_in(&s.dict, b"Matrix").as_array()
            && m.len() == 6
        {
            let v = nums(m);
            let t = Transform([v[0], v[1], v[2], v[3], v[4], v[5]]);
            if t.is_finite() {
                g.ctm = g.ctm.then(&t);
            }
        }
        if let Some(b) = doc.get_in(&s.dict, b"BBox").as_array()
            && b.len() == 4
        {
            let v = nums(b);
            let rect = vec![
                Seg::Move((v[0], v[1])),
                Seg::Line((v[2], v[1])),
                Seg::Line((v[2], v[3])),
                Seg::Line((v[0], v[3])),
                Seg::Close,
            ];
            self.clip_to(&mut g, &rect, FillRule::NonZero);
        }
        let own = doc.get_in(&s.dict, b"Resources");
        let res = own.as_dict().cloned().unwrap_or_else(|| res.clone());
        let Ok(data) = doc.decode(s) else { return };
        self.forms.push(num.unwrap_or(u32::MAX));
        self.run(&data.data, &res, g);
        self.forms.pop();
    }

    fn inline_image(&mut self, gs: &Gs, lx: &mut Lexer<'_>, res: &Dict) {
        let doc = self.doc;
        let mut dict = Dict::default();
        loop {
            match lx.token() {
                Some(Ok(Token::Obj(Object::Name(k)))) => {
                    let v = match lx.token() {
                        Some(Ok(Token::Obj(o))) => o,
                        _ => return,
                    };
                    dict.0.push((k, v));
                }
                Some(Ok(Token::Op(b"ID"))) => break,
                _ => return,
            }
            if dict.0.len() > 64 {
                return;
            }
        }
        let data = lx.s;
        let start = lx.pos + 1;
        if start > data.len() {
            return;
        }
        let filtered = dict.get2(&[b"Filter", b"F"]).is_some();
        let mut end = None;
        if !filtered {
            let w = dict
                .get2(&[b"Width", b"W"])
                .and_then(Object::as_i64)
                .unwrap_or(0);
            let h = dict
                .get2(&[b"Height", b"H"])
                .and_then(Object::as_i64)
                .unwrap_or(0);
            let mask = dict
                .get2(&[b"ImageMask", b"IM"])
                .and_then(Object::as_bool)
                .unwrap_or(false);
            let bpc = if mask {
                1
            } else {
                dict.get2(&[b"BitsPerComponent", b"BPC"])
                    .and_then(Object::as_i64)
                    .unwrap_or(8)
            };
            let n = if mask {
                1
            } else {
                dict.get2(&[b"ColorSpace", b"CS"])
                    .map(|c| color_space(doc, c, Some(res), 0).n())
                    .unwrap_or(1) as i64
            };
            if (1..=1 << 16).contains(&w) && (1..=1 << 16).contains(&h) && (1..=16).contains(&bpc) {
                let len = (w * n * bpc + 7) / 8 * h;
                if let Some(e) = start.checked_add(len as usize)
                    && e <= data.len()
                {
                    end = Some(e);
                }
            }
        }
        let end = match end {
            Some(e) => e,
            None => {
                let mut i = start;
                loop {
                    if i + 2 > data.len() {
                        break data.len();
                    }
                    if &data[i..i + 2] == b"EI"
                        && i > 0
                        && is_ws(data[i - 1])
                        && data.get(i + 2).is_none_or(|&b| is_ws(b))
                    {
                        break i - 1;
                    }
                    i += 1;
                }
            }
        };
        let raw = &data[start..end.max(start)];
        // Continue after `EI`.
        let mut p = end;
        while p + 2 <= data.len() && &data[p..p + 2] != b"EI" {
            p += 1;
        }
        lx.pos = (p + 2).min(data.len());
        let chain = crate::filter::chain(&dict, &|o| doc.resolve(o));
        let Ok(decoded) = doc.decode_with(raw, &chain) else {
            return;
        };
        let fill = gs.fill.unwrap_or([0.0; 3]);
        if let Some(img) = image::decode(doc, &dict, &decoded, Some(res), fill, 0) {
            self.draw_image(gs, &img);
        }
    }

    fn set_color(&self, cs: &ColorSpace, ops: &[Object]) -> Option<[f32; 3]> {
        if matches!(cs, ColorSpace::Pattern) || ops.last().is_some_and(|o| o.as_name().is_some()) {
            return None;
        }
        let v: Vec<f32> = ops
            .iter()
            .filter_map(Object::as_f64)
            .map(|x| x as f32)
            .collect();
        cs.rgb(&v)
    }

    /// Runs a content stream with `res` from graphics state `gs`.
    fn run(&mut self, content: &[u8], res: &Dict, gs: Gs) {
        let doc = self.doc;
        let mut gs = gs;
        let mut stack: Vec<Gs> = Vec::new();
        let mut path: Vec<Seg> = Vec::new();
        let mut cur: Pt = (0.0, 0.0);
        let mut start: Pt = (0.0, 0.0);
        let mut pending_clip: Option<FillRule> = None;
        let mut tm = Transform::IDENTITY;
        let mut tlm = Transform::IDENTITY;
        let mut ops: Vec<Object> = Vec::new();
        let mut lx = Lexer::new(content, 0, 16);
        lx.refs = false;
        while let Some(tok) = lx.token() {
            if self.stopped {
                return;
            }
            let op = match tok {
                Ok(Token::Obj(o)) => {
                    if ops.len() < 64 {
                        ops.push(o);
                    }
                    continue;
                }
                Ok(Token::Op(op)) => op,
                Err(_) => {
                    ops.clear();
                    continue;
                }
            };
            self.ops += 1;
            if self.ops > self.limits.max_ops {
                self.stopped = true;
                return;
            }
            let n = nums(&ops);
            let f = |i: usize| n.get(i).copied().unwrap_or(0.0);
            match op {
                b"q" => {
                    if stack.len() < MAX_SAVE_DEPTH {
                        stack.push(gs.clone());
                    }
                }
                b"Q" => {
                    if let Some(g) = stack.pop() {
                        gs = g;
                    }
                }
                b"cm" if n.len() >= 6 => {
                    let t = Transform([f(0), f(1), f(2), f(3), f(4), f(5)]);
                    if t.is_finite() {
                        gs.ctm = gs.ctm.then(&t);
                    }
                }
                b"w" => gs.lw = f(0).abs(),
                b"J" => {
                    gs.cap = match f(0) as i64 {
                        1 => Cap::Round,
                        2 => Cap::Square,
                        _ => Cap::Butt,
                    }
                }
                b"j" => {
                    gs.join = match f(0) as i64 {
                        1 => Join::Round,
                        2 => Join::Bevel,
                        _ => Join::Miter,
                    }
                }
                b"M" => gs.miter = f(0),
                b"gs" => {
                    if let Some(name) = ops.first().and_then(Object::as_name)
                        && let Some(ext) = doc.get_in(res, b"ExtGState").as_dict()
                        && let Some(e) = ext.get(name).map(|o| doc.resolve(o))
                        && let Some(e) = e.as_dict()
                    {
                        self.ext_gstate(&mut gs, e, res);
                    }
                }
                // Path construction.
                b"m" => {
                    cur = (f(0), f(1));
                    start = cur;
                    path.push(Seg::Move(cur));
                }
                b"l" => {
                    cur = (f(0), f(1));
                    path.push(Seg::Line(cur));
                }
                b"c" => {
                    cur = (f(4), f(5));
                    path.push(Seg::Cubic((f(0), f(1)), (f(2), f(3)), cur));
                }
                b"v" => {
                    let c1 = cur;
                    cur = (f(2), f(3));
                    path.push(Seg::Cubic(c1, (f(0), f(1)), cur));
                }
                b"y" => {
                    cur = (f(2), f(3));
                    path.push(Seg::Cubic((f(0), f(1)), cur, cur));
                }
                b"h" => {
                    path.push(Seg::Close);
                    cur = start;
                }
                b"re" => {
                    let (x, y, w, h) = (f(0), f(1), f(2), f(3));
                    path.extend([
                        Seg::Move((x, y)),
                        Seg::Line((x + w, y)),
                        Seg::Line((x + w, y + h)),
                        Seg::Line((x, y + h)),
                        Seg::Close,
                    ]);
                    cur = (x, y);
                    start = cur;
                }
                // Painting.
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                    if matches!(op, b"s" | b"b" | b"b*") {
                        path.push(Seg::Close);
                    }
                    let fill = match op {
                        b"f" | b"F" | b"B" | b"b" => Some(FillRule::NonZero),
                        b"f*" | b"B*" | b"b*" => Some(FillRule::EvenOdd),
                        _ => None,
                    };
                    let st = matches!(op, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
                    self.paint(&gs, &path, fill, st);
                    if let Some(rule) = pending_clip.take() {
                        self.clip_to(&mut gs, &path, rule);
                    }
                    path.clear();
                }
                b"W" => pending_clip = Some(FillRule::NonZero),
                b"W*" => pending_clip = Some(FillRule::EvenOdd),
                // Colour.
                b"g" => {
                    gs.fill_cs = ColorSpace::Gray;
                    gs.fill = ColorSpace::Gray.rgb(&[f(0) as f32]);
                }
                b"G" => {
                    gs.stroke_cs = ColorSpace::Gray;
                    gs.stroke = ColorSpace::Gray.rgb(&[f(0) as f32]);
                }
                b"rg" => {
                    gs.fill_cs = ColorSpace::Rgb;
                    gs.fill = ColorSpace::Rgb.rgb(&[f(0) as f32, f(1) as f32, f(2) as f32]);
                }
                b"RG" => {
                    gs.stroke_cs = ColorSpace::Rgb;
                    gs.stroke = ColorSpace::Rgb.rgb(&[f(0) as f32, f(1) as f32, f(2) as f32]);
                }
                b"k" => {
                    gs.fill_cs = ColorSpace::Cmyk;
                    gs.fill =
                        ColorSpace::Cmyk.rgb(&[f(0) as f32, f(1) as f32, f(2) as f32, f(3) as f32]);
                }
                b"K" => {
                    gs.stroke_cs = ColorSpace::Cmyk;
                    gs.stroke =
                        ColorSpace::Cmyk.rgb(&[f(0) as f32, f(1) as f32, f(2) as f32, f(3) as f32]);
                }
                b"cs" | b"CS" => {
                    if let Some(o) = ops.first() {
                        let cs = color_space(doc, o, Some(res), 0);
                        let init = cs.rgb(&cs.initial());
                        if op == b"cs" {
                            gs.fill_cs = cs;
                            gs.fill = init;
                        } else {
                            gs.stroke_cs = cs;
                            gs.stroke = init;
                        }
                    }
                }
                b"sc" | b"scn" => gs.fill = self.set_color(&gs.fill_cs, &ops),
                b"SC" | b"SCN" => gs.stroke = self.set_color(&gs.stroke_cs, &ops),
                // Text.
                b"BT" => {
                    tm = Transform::IDENTITY;
                    tlm = Transform::IDENTITY;
                }
                b"ET" => {}
                b"Tc" => gs.tc = f(0),
                b"Tw" => gs.tw = f(0),
                b"Tz" => gs.th = f(0) / 100.0,
                b"TL" => gs.tl = f(0),
                b"Ts" => gs.rise = f(0),
                b"Tr" => gs.tr = f(0) as i64,
                b"Tf" => {
                    if let Some(name) = ops.first().and_then(Object::as_name) {
                        gs.font = self.font(res, name);
                    }
                    gs.size = f(1);
                }
                b"Td" | b"TD" => {
                    if op == b"TD" {
                        gs.tl = -f(1);
                    }
                    tlm = tlm.then(&Transform::translate(f(0), f(1)));
                    tm = tlm;
                }
                b"Tm" if n.len() >= 6 => {
                    let t = Transform([f(0), f(1), f(2), f(3), f(4), f(5)]);
                    if t.is_finite() {
                        tlm = t;
                        tm = t;
                    }
                }
                b"T*" => {
                    tlm = tlm.then(&Transform::translate(0.0, -gs.tl));
                    tm = tlm;
                }
                b"Tj" | b"'" | b"\"" => {
                    if op == b"\"" {
                        gs.tw = f(0);
                        gs.tc = f(1);
                    }
                    if op != b"Tj" {
                        tlm = tlm.then(&Transform::translate(0.0, -gs.tl));
                        tm = tlm;
                    }
                    if let Some(s) = ops.last().and_then(Object::as_str) {
                        self.show_text(&gs, &mut tm, s);
                    }
                }
                b"TJ" => {
                    if let Some(a) = ops.first().and_then(Object::as_array) {
                        for item in a.iter() {
                            match item {
                                Object::Str(s) => self.show_text(&gs, &mut tm, s),
                                o => {
                                    if let Some(v) = o.as_f64() {
                                        let tx = -v / 1000.0 * gs.size * gs.th;
                                        tm = tm.then(&Transform::translate(tx, 0.0));
                                    }
                                }
                            }
                        }
                    }
                }
                // XObjects and inline images.
                b"Do" => {
                    if let Some(name) = ops.first().and_then(Object::as_name)
                        && let Some(xo) = doc.get_in(res, b"XObject").as_dict()
                        && let Some(entry) = xo.get(name).cloned()
                    {
                        let num = entry.as_ref().map(|r| r.num);
                        if let Object::Stream(s) = doc.resolve(&entry) {
                            match doc.get_in(&s.dict, b"Subtype").as_name() {
                                Some(b"Image") => self.image_xobject(&gs, num, &s, res),
                                Some(b"Form") => self.form_xobject(&gs, num, &s, res),
                                _ => {}
                            }
                        }
                    }
                }
                b"BI" => self.inline_image(&gs, &mut lx, res),
                _ => {}
            }
            ops.clear();
        }
    }

    fn ext_gstate(&mut self, gs: &mut Gs, e: &Dict, res: &Dict) {
        let doc = self.doc;
        let num = |k: &[u8]| doc.get_in(e, k).as_f64();
        if let Some(v) = num(b"LW") {
            gs.lw = v.abs();
        }
        if let Some(v) = num(b"LC") {
            gs.cap = match v as i64 {
                1 => Cap::Round,
                2 => Cap::Square,
                _ => Cap::Butt,
            };
        }
        if let Some(v) = num(b"LJ") {
            gs.join = match v as i64 {
                1 => Join::Round,
                2 => Join::Bevel,
                _ => Join::Miter,
            };
        }
        if let Some(v) = num(b"ML") {
            gs.miter = v;
        }
        if let Some(v) = num(b"CA") {
            gs.stroke_alpha = v.clamp(0.0, 1.0) as f32;
        }
        if let Some(v) = num(b"ca") {
            gs.fill_alpha = v.clamp(0.0, 1.0) as f32;
        }
        if let Some(a) = doc.get_in(e, b"Font").as_array()
            && a.len() == 2
        {
            gs.font = PdfFont::load(doc, &a[0]).map(Arc::new);
            gs.size = a[1].as_f64().unwrap_or(gs.size);
        }
        let _ = res;
    }
}
