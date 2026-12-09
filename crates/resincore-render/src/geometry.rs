//! What script reads of the layout (WP-W4, CSSOM View §6–7, CSSOM §9): an element's boxes,
//! borders, scroll state and offset parent, and its computed style serialized as CSS text.
//! The event loop asks for them with the page lent to it, styled and laid out for the
//! document as it is now (`event_loop::with_fresh_page`).

use resincore_css::{
    ComputedStyle, Display, DisplayInside, FontFamily, Length, LineHeight, NUMBER_SCALE, PX,
    Position, Rgba, Sides,
};
use resincore_dom::{NodeId, NodeKind};
use resincore_layout::FragmentKind;
use resincore_webapi::{CssRect, ElementGeometry};

use crate::Page;

/// 1/64 px to CSS px.
fn css(v: i32) -> f64 {
    f64::from(v) / f64::from(PX)
}

impl Page {
    /// The geometry of element `node` (viewport coordinates); `None` if it is not an element
    /// of the document. An element without a box has no rectangles.
    pub(crate) fn element_geometry(&self, node: NodeId) -> Option<ElementGeometry> {
        let n = self.doc.get(node)?;
        if n.kind() != NodeKind::Element {
            return None;
        }
        let scroll_y = self.root_scroll().saturating_mul(PX);
        let tree = self.tree.tree();
        let mut g = ElementGeometry::default();
        let mut first = true;
        for f in tree.fragments.iter().filter(|f| f.node == Some(node)) {
            let FragmentKind::Box {
                border_box, border, ..
            } = &f.kind
            else {
                continue;
            };
            let dy = if f.paint.fixed { 0 } else { scroll_y };
            g.rects.push(CssRect {
                x: css(border_box.x),
                y: css(border_box.y.saturating_sub(dy)),
                width: css(border_box.width),
                height: css(border_box.height),
            });
            if first {
                first = false;
                g.border = [
                    css(border.top),
                    css(border.right),
                    css(border.bottom),
                    css(border.left),
                ];
                let client_w = border_box.width - border.left - border.right;
                let client_h = border_box.height - border.top - border.bottom;
                match f.paint.scroll {
                    Some(s) => {
                        g.scroll = (css(s.offset.0), css(s.offset.1));
                        g.scroll_size = (
                            css(client_w.saturating_add(s.max.0)),
                            css(client_h.saturating_add(s.max.1)),
                        );
                    }
                    None => g.scroll_size = (css(client_w.max(0)), css(client_h.max(0))),
                }
                let origin = (border_box.x, border_box.y);
                g.offset_parent = self.offset_parent(node);
                g.offset = match g.offset_parent.and_then(|p| self.first_box(p)) {
                    Some((pb, pborder)) if !self.is_body(g.offset_parent) => (
                        css(origin.0 - pb.x - pborder.left),
                        css(origin.1 - pb.y - pborder.top),
                    ),
                    _ => (css(origin.0), css(origin.1)),
                };
            }
        }
        Some(g)
    }

    /// Border box and border widths of the first box of `node`, document coordinates.
    fn first_box(&self, node: NodeId) -> Option<(resincore_layout::Rect, resincore_layout::Edges)> {
        self.tree
            .tree()
            .fragments
            .iter()
            .find_map(|f| match &f.kind {
                FragmentKind::Box {
                    border_box, border, ..
                } if f.node == Some(node) => Some((*border_box, *border)),
                _ => None,
            })
    }

    fn is_body(&self, node: Option<NodeId>) -> bool {
        node.and_then(|n| self.doc.get(n))
            .is_some_and(|n| n.is_html(resincore_common::atoms::BODY))
    }

    /// CSSOM View §7 `offsetParent`: the nearest positioned ancestor, a `td`/`th`/`table`
    /// ancestor of a non-positioned element, or the body; none for the root, the body and
    /// fixed boxes.
    fn offset_parent(&self, node: NodeId) -> Option<NodeId> {
        use resincore_common::atoms;
        let n = self.doc.get(node)?;
        if n.is_html(atoms::BODY) || n.is_html(atoms::HTML) {
            return None;
        }
        let style = self.styles.get(node)?;
        if style.position == Position::Fixed {
            return None;
        }
        let positioned = style.position != Position::Static;
        let mut up = n.parent();
        while let Some(a) = up {
            if a.kind() != NodeKind::Element {
                return None;
            }
            if a.is_html(atoms::BODY) {
                return Some(a.id());
            }
            let s = self.styles.get(a.id());
            if s.is_some_and(|s| s.position != Position::Static) {
                return Some(a.id());
            }
            if !positioned
                && (a.is_html(atoms::TD) || a.is_html(atoms::TH) || a.is_html(atoms::TABLE))
            {
                return Some(a.id());
            }
            up = a.parent();
        }
        None
    }

    /// The computed style of `node` as `(property, value)` pairs (CSSOM "resolved values";
    /// `width` and `height` are the used content-box size when the element has a box).
    pub(crate) fn computed_style_pairs(&self, node: NodeId) -> Vec<(String, String)> {
        let Some(s) = self.styles.get(node) else {
            return Vec::new();
        };
        let mut out: Vec<(String, String)> = Vec::with_capacity(96);
        let mut put = |k: &str, v: String| out.push((k.to_owned(), v));
        put("display", display(s));
        put("position", kebab(&format!("{:?}", s.position)));
        put("float", kebab(&format!("{:?}", s.float)));
        put("clear", kebab(&format!("{:?}", s.clear)));
        put("visibility", kebab(&format!("{:?}", s.visibility)));
        put("opacity", trim(f64::from(s.opacity) / 255.0));
        put(
            "z-index",
            s.z_index.map_or_else(|| "auto".into(), |z| z.to_string()),
        );
        put("box-sizing", kebab(&format!("{:?}", s.box_sizing)));
        let (w, h) = self.content_size(node, s);
        put("width", w);
        put("height", h);
        put("min-width", length(s.min_width, "auto"));
        put("min-height", length(s.min_height, "auto"));
        put("max-width", length(s.max_width, "none"));
        put("max-height", length(s.max_height, "none"));
        sides(&mut put, "margin", "", &s.margin, |l| length(*l, "auto"));
        sides(&mut put, "padding", "", &s.padding, |l| length(*l, "0px"));
        sides(&mut put, "border", "-width", &s.border_width, |w| px(*w));
        sides(&mut put, "border", "-style", &s.border_style, |b| {
            kebab(&format!("{b:?}"))
        });
        sides(&mut put, "border", "-color", &s.border_color, |c| color(*c));
        put("top", length(s.inset.top, "auto"));
        put("right", length(s.inset.right, "auto"));
        put("bottom", length(s.inset.bottom, "auto"));
        put("left", length(s.inset.left, "auto"));
        put("color", color(s.color));
        put("background-color", color(s.background_color));
        put("font-family", font_family(&s.font_family));
        put("font-size", px(s.font_size));
        put("font-weight", s.font_weight.to_string());
        put("font-style", kebab(&format!("{:?}", s.font_style)));
        put(
            "line-height",
            match s.line_height {
                LineHeight::Normal => "normal".into(),
                LineHeight::Number(n) => px((i64::from(n) * i64::from(s.font_size) / 1024) as i32),
                LineHeight::Px(p) => px(p),
            },
        );
        put("text-align", kebab(&format!("{:?}", s.text_align)));
        put("white-space", kebab(&format!("{:?}", s.white_space)));
        put("word-break", kebab(&format!("{:?}", s.word_break)));
        put("overflow-wrap", kebab(&format!("{:?}", s.overflow_wrap)));
        put("overflow", kebab(&format!("{:?}", s.overflow)));
        put("overflow-x", kebab(&format!("{:?}", s.overflow_x)));
        put("overflow-y", kebab(&format!("{:?}", s.overflow_y)));
        put("vertical-align", kebab(&format!("{:?}", s.vertical_align)));
        put(
            "list-style-type",
            kebab(&format!("{:?}", s.list_style_type)),
        );
        put("flex-direction", kebab(&format!("{:?}", s.flex_direction)));
        put("flex-wrap", kebab(&format!("{:?}", s.flex_wrap)));
        put(
            "flex-grow",
            trim(f64::from(s.flex_grow) / f64::from(NUMBER_SCALE)),
        );
        put(
            "flex-shrink",
            trim(f64::from(s.flex_shrink) / f64::from(NUMBER_SCALE)),
        );
        put(
            "justify-content",
            kebab(&format!("{:?}", s.justify_content)),
        );
        put("align-items", kebab(&format!("{:?}", s.align_items)));
        put(
            "align-self",
            s.align_self
                .map_or_else(|| "auto".into(), |a| kebab(&format!("{a:?}"))),
        );
        put("align-content", kebab(&format!("{:?}", s.align_content)));
        put("order", s.order.to_string());
        put("row-gap", length(s.row_gap, "normal"));
        put("column-gap", length(s.column_gap, "normal"));
        put("cursor", kebab(&format!("{:?}", s.cursor)));
        put("pointer-events", kebab(&format!("{:?}", s.pointer_events)));
        put(
            "border-collapse",
            kebab(&format!("{:?}", s.border_collapse)),
        );
        put("table-layout", kebab(&format!("{:?}", s.table_layout)));
        put("text-decoration-line", text_decoration(s));
        put("transform", "none".into());
        put("transition-duration", "0s".into());
        put("animation-name", "none".into());
        put("animation-duration", "0s".into());
        put("direction", "ltr".into());
        put("writing-mode", "horizontal-tb".into());
        put("content", "normal".into());
        put("will-change", "auto".into());
        put("filter", "none".into());
        out
    }

    /// Used `width`/`height` (content box) when the element has a box; the computed value
    /// otherwise.
    fn content_size(&self, node: NodeId, s: &ComputedStyle) -> (String, String) {
        let Some((b, border)) = self.first_box(node) else {
            return (length(s.width, "auto"), length(s.height, "auto"));
        };
        let pad = |l: Length| match l {
            Length::Px(v) => v,
            _ => 0,
        };
        let w = b.width - border.left - border.right - pad(s.padding.left) - pad(s.padding.right);
        let h = b.height - border.top - border.bottom - pad(s.padding.top) - pad(s.padding.bottom);
        (px(w.max(0)), px(h.max(0)))
    }
}

/// `CamelCase` (a variant's `Debug` name) as `kebab-case`.
fn kebab(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() || c == '-' {
            out.push(c);
        } else {
            // A tuple variant's payload is not a keyword.
            break;
        }
    }
    out
}

/// A number without trailing zeros (`0.5`, `1`).
fn trim(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.to_owned()
    }
}

fn px(v: i32) -> String {
    format!("{}px", trim(css(v)))
}

fn length(l: Length, auto: &str) -> String {
    match l {
        Length::Auto => auto.into(),
        Length::Px(v) => px(v),
        Length::Percent(p) => format!("{}%", trim(css(p))),
        Length::Calc(v, p) => format!("calc({}% + {})", trim(css(p)), px(v)),
    }
}

fn color(c: Rgba) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            c.r,
            c.g,
            c.b,
            trim((f64::from(c.a) / 255.0 * 1000.0).round() / 1000.0)
        )
    }
}

fn sides<T>(
    put: &mut impl FnMut(&str, String),
    prefix: &str,
    suffix: &str,
    s: &Sides<T>,
    f: impl Fn(&T) -> String,
) {
    for (side, v) in [
        ("top", &s.top),
        ("right", &s.right),
        ("bottom", &s.bottom),
        ("left", &s.left),
    ] {
        put(&format!("{prefix}-{side}{suffix}"), f(v));
    }
}

fn display(s: &ComputedStyle) -> String {
    let inline = s.display == Display::InlineBlock || s.display == Display::Inline;
    match (s.display, s.display_inside) {
        (Display::None, _) => "none".into(),
        (_, DisplayInside::Contents) => "contents".into(),
        (_, DisplayInside::Flex) if inline => "inline-flex".into(),
        (_, DisplayInside::Flex) => "flex".into(),
        (_, DisplayInside::Grid) if inline => "inline-grid".into(),
        (_, DisplayInside::Grid) => "grid".into(),
        (_, DisplayInside::Table) if inline => "inline-table".into(),
        (_, DisplayInside::Flow | DisplayInside::FlowRoot)
            if s.display == Display::Block && s.display_inside == DisplayInside::FlowRoot =>
        {
            "flow-root".into()
        }
        (_, DisplayInside::Flow | DisplayInside::FlowRoot) => kebab(&format!("{:?}", s.display)),
        (_, inside) => kebab(&format!("{inside:?}")),
    }
}

fn font_family(list: &[FontFamily]) -> String {
    let names: Vec<String> = list
        .iter()
        .map(|f| match f {
            FontFamily::Serif => "serif".into(),
            FontFamily::SansSerif => "sans-serif".into(),
            FontFamily::Monospace => "monospace".into(),
            FontFamily::Cursive => "cursive".into(),
            FontFamily::Fantasy => "fantasy".into(),
            FontFamily::SystemUi => "system-ui".into(),
            FontFamily::OtherGeneric => "emoji".into(),
            FontFamily::Named(n) if n.contains(' ') => format!("\"{n}\""),
            FontFamily::Named(n) => n.to_string(),
        })
        .collect();
    names.join(", ")
}

fn text_decoration(s: &ComputedStyle) -> String {
    let d = format!("{:?}", s.text_decoration_line).to_ascii_lowercase();
    let mut parts = Vec::new();
    for w in ["underline", "overline", "line_through", "linethrough"] {
        if d.contains(w) {
            parts.push(if w.starts_with("line") {
                "line-through"
            } else {
                w
            });
        }
    }
    parts.dedup();
    if parts.is_empty() {
        "none".into()
    } else {
        parts.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_and_numbers() {
        assert_eq!(kebab("InlineBlock"), "inline-block");
        assert_eq!(kebab("SpaceBetween"), "space-between");
        assert_eq!(kebab("None"), "none");
        assert_eq!(trim(0.5), "0.5");
        assert_eq!(trim(1.0), "1");
        assert_eq!(px(64 * 12), "12px");
        assert_eq!(px(32), "0.5px");
        assert_eq!(
            color(Rgba {
                r: 1,
                g: 2,
                b: 3,
                a: 255
            }),
            "rgb(1, 2, 3)"
        );
        assert_eq!(
            color(Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0
            }),
            "rgba(0, 0, 0, 0)"
        );
    }
}
