use super::*;

fn draw(svg: &str) -> Image {
    render(svg.as_bytes(), &Limits::default()).expect("render")
}

fn px(img: &Image, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * img.width + x) * 4) as usize;
    [
        img.rgba[i],
        img.rgba[i + 1],
        img.rgba[i + 2],
        img.rgba[i + 3],
    ]
}

const RED: [u8; 4] = [255, 0, 0, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

#[test]
fn sniffing() {
    assert!(sniff(b"<svg/>"));
    assert!(sniff(
        b"\xEF\xBB\xBF<?xml version='1.0'?>\n<!-- hi --><!DOCTYPE svg><svg:svg>"
    ));
    assert!(!sniff(b"<html><svg>"));
    assert!(!sniff(b"\x89PNG"));
    assert!(!sniff(b"<!-- unterminated"));
    assert!(!sniff(b""));
}

#[test]
fn sizes() {
    let s = |src: &str| {
        Svg::parse(src.as_bytes(), &Limits::default())
            .unwrap()
            .size()
    };
    assert_eq!(s("<svg width='20' height='10'/>"), (20.0, 10.0));
    assert_eq!(s("<svg width='1in' viewBox='0 0 2 1'/>"), (96.0, 48.0));
    assert_eq!(s("<svg height='10' viewBox='0 0 2 1'/>"), (20.0, 10.0));
    assert_eq!(s("<svg viewBox='0 0 24 24'/>"), (24.0, 24.0));
    assert_eq!(s("<svg width='50%'/>"), (300.0, 150.0));
    assert_eq!(s("<svg width='-5' height='7'/>"), (300.0, 7.0));
    let big = Svg::parse(b"<svg width='100000' height='100000'/>", &Limits::default()).unwrap();
    let (w, h) = big.pixel_size(&Limits::default());
    assert!(w == h && u64::from(w) * u64::from(h) <= 16 << 20, "{w}x{h}");
    assert_eq!(
        Svg::parse(b"<html/>", &Limits::default()).unwrap_err(),
        SvgError::NotSvg
    );
    let tiny = Limits {
        max_bytes: 4,
        ..Limits::default()
    };
    assert_eq!(
        Svg::parse(b"<svg/>", &tiny).unwrap_err(),
        SvgError::TooComplex
    );
}

#[test]
fn rect_fill_and_viewbox() {
    let img = draw(
        "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20' viewBox='0 0 10 10'>\
         <rect x='5' width='5' height='5' fill='red'/></svg>",
    );
    assert_eq!((img.width, img.height), (20, 20));
    assert_eq!(px(&img, 15, 5), RED);
    assert_eq!(px(&img, 5, 5), CLEAR);
    assert_eq!(px(&img, 15, 15), CLEAR);
}

#[test]
fn default_fill_is_black_and_none_draws_nothing() {
    let img = draw(
        "<svg width='4' height='4'><rect width='2' height='4'/><rect x='2' width='2' height='4' fill='none'/></svg>",
    );
    assert_eq!(px(&img, 0, 0), [0, 0, 0, 255]);
    assert_eq!(px(&img, 3, 0), CLEAR);
}

#[test]
fn stroke_straddles_the_path() {
    let img = draw(
        "<svg width='10' height='10'><line x1='0' y1='5' x2='10' y2='5' stroke='#00f' stroke-width='2'/></svg>",
    );
    assert_eq!(px(&img, 5, 4), [0, 0, 255, 255]);
    assert_eq!(px(&img, 5, 5), [0, 0, 255, 255]);
    assert_eq!(px(&img, 5, 3), CLEAR);
    assert_eq!(px(&img, 5, 6), CLEAR);
}

#[test]
fn transforms_groups_and_inheritance() {
    let img = draw(
        "<svg width='10' height='10'><g fill='red' transform='translate(5 0)'>\
         <rect width='5' height='5'/><rect y='5' width='5' height='5' fill='lime'/></g></svg>",
    );
    assert_eq!(px(&img, 7, 2), RED);
    assert_eq!(px(&img, 7, 7), [0, 255, 0, 255]);
    assert_eq!(px(&img, 2, 2), CLEAR);
}

#[test]
fn style_precedence() {
    // Presentation attribute < sheet (by specificity) < style attribute.
    let img = draw(
        "<svg width='3' height='1'><style>rect{fill:blue} .a{fill:lime} #c{fill:red}</style>\
         <rect width='1' height='1' fill='black'/>\
         <rect x='1' width='1' height='1' class='a'/>\
         <rect x='2' width='1' height='1' class='a' id='c' style='fill:yellow'/></svg>",
    );
    assert_eq!(px(&img, 0, 0), [0, 0, 255, 255]);
    assert_eq!(px(&img, 1, 0), [0, 255, 0, 255]);
    assert_eq!(px(&img, 2, 0), [255, 255, 0, 255]);
}

#[test]
fn opacity_and_current_color() {
    let img = draw(
        "<svg width='2' height='1' color='red'><rect width='1' height='1' fill='currentColor' opacity='0.5'/>\
         <rect x='1' width='1' height='1' fill='#000' fill-opacity='0'/></svg>",
    );
    assert_eq!(px(&img, 0, 0), [128, 0, 0, 128]);
    assert_eq!(px(&img, 1, 0), CLEAR);
}

#[test]
fn use_and_symbol() {
    let img = draw(
        "<svg width='10' height='10'><defs><rect id='r' width='2' height='2' fill='red'/>\
         <symbol id='s' viewBox='0 0 1 1'><rect width='1' height='1' fill='lime'/></symbol></defs>\
         <use href='#r' x='4'/><use xlink:href='#s' y='5' width='5' height='5'/></svg>",
    );
    assert_eq!(px(&img, 0, 0), CLEAR, "defs are not drawn");
    assert_eq!(px(&img, 5, 1), RED);
    assert_eq!(px(&img, 2, 7), [0, 255, 0, 255]);
}

#[test]
fn recursive_use_terminates() {
    let img = draw(
        "<svg width='4' height='4'><g id='a'><use href='#b'/></g><g id='b'><use href='#a'/>\
         <rect width='1' height='1'/></g><use href='#nope'/><use href='other.svg#x'/></svg>",
    );
    assert_eq!(px(&img, 0, 0)[3], 255);
}

#[test]
fn even_odd_and_paths() {
    let img = draw(
        "<svg width='6' height='6'><path fill-rule='evenodd' d='M0 0H6V6H0Z M2 2H4V4H2Z'/></svg>",
    );
    assert_eq!(px(&img, 1, 1)[3], 255);
    assert_eq!(px(&img, 3, 3)[3], 0);
}

#[test]
fn circles_are_round() {
    let img = draw("<svg width='20' height='20'><circle cx='10' cy='10' r='8' fill='red'/></svg>");
    assert_eq!(px(&img, 10, 10), RED);
    assert_eq!(px(&img, 1, 1), CLEAR);
    assert_eq!(px(&img, 10, 3)[3], 255);
    assert_eq!(px(&img, 10, 1), CLEAR);
    let edge = px(&img, 4, 4)[3];
    assert!(edge < 255, "{edge}");
}

#[test]
fn linear_gradient() {
    let img = draw(
        "<svg width='100' height='1'><linearGradient id='g'><stop offset='0' stop-color='#000'/>\
         <stop offset='1' stop-color='#fff'/></linearGradient>\
         <linearGradient id='h' href='#g' spreadMethod='pad'/>\
         <rect width='100' height='1' fill='url(#h)'/></svg>",
    );
    assert!(px(&img, 0, 0)[0] < 10);
    let mid = px(&img, 50, 0)[0];
    assert!((120..=135).contains(&mid), "{mid}");
    assert!(px(&img, 99, 0)[0] > 245);
    assert_eq!(px(&img, 50, 0)[3], 255);
}

#[test]
fn radial_gradient_and_fallbacks() {
    let img = draw(
        "<svg width='20' height='20'><radialGradient id='g' gradientUnits='userSpaceOnUse' cx='10' cy='10' r='10'>\
         <stop offset='0' style='stop-color:red'/><stop offset='100%' stop-color='blue'/></radialGradient>\
         <rect width='20' height='20' fill='url(#g)'/>\
         <rect width='2' height='2' fill='url(#missing) lime'/></svg>",
    );
    let c = px(&img, 10, 10);
    assert!(c[0] > 230 && c[2] < 25, "{c:?}");
    assert_eq!(px(&img, 1, 1), [0, 255, 0, 255]);
}

#[test]
fn scripts_and_external_content_are_inert() {
    let img = draw(
        "<svg width='2' height='2' onload='alert(1)'><script>alert(1)</script>\
         <image href='https://example.com/a.png' width='2' height='2'/>\
         <foreignObject width='2' height='2'><div/></foreignObject></svg>",
    );
    assert!(img.rgba.iter().all(|&b| b == 0));
}

#[test]
fn preserve_aspect_ratio() {
    // A 2:1 viewBox in a square viewport is letterboxed in the middle.
    let img = draw(
        "<svg width='10' height='10' viewBox='0 0 2 1'><rect width='2' height='1' fill='red'/></svg>",
    );
    assert_eq!(px(&img, 5, 1), CLEAR);
    assert_eq!(px(&img, 5, 5), RED);
    let img = draw(
        "<svg width='10' height='10' viewBox='0 0 2 1' preserveAspectRatio='none'><rect width='2' height='1' fill='red'/></svg>",
    );
    assert_eq!(px(&img, 5, 1), RED);
}

#[test]
fn work_budget_bounds_huge_inputs() {
    let mut s = String::from("<svg width='512' height='512'>");
    for _ in 0..2000 {
        s.push_str("<rect width='512' height='512' fill='red'/>");
    }
    s.push_str("</svg>");
    let l = Limits {
        max_work: 1_000_000,
        ..Limits::default()
    };
    let start = std::time::Instant::now();
    let img = render(s.as_bytes(), &l).expect("render");
    assert_eq!(img.width, 512);
    assert!(start.elapsed().as_secs() < 5);
}

#[test]
fn title() {
    let svg = Svg::parse(b"<svg><title> Logo </title></svg>", &Limits::default()).unwrap();
    assert_eq!(svg.title(), Some("Logo"));
}

#[test]
fn hostile_inputs_keep_the_fuzzing_invariants() {
    let cases: &[&str] = &[
        "<svg width='1e308' height='-0'><path d='M1e308 1e308 L-1e308 -1e308 Z' stroke='red' stroke-width='1e308'/></svg>",
        "<svg viewBox='0 0 0 0'><rect width='1' height='1'/></svg>",
        "<svg viewBox='nan nan 1 1' transform='scale(1e308)'><circle r='1e300' transform='matrix(1e300 0 0 1e300 0 0)'/></svg>",
        "<svg><path d='M0 0A1e-300 1e300 720 1 1 1e300 1e-300' stroke='#000' stroke-linejoin='round' stroke-linecap='round'/></svg>",
        "<svg><path d='M0 0' stroke='red' stroke-linecap='square' stroke-width='9'/><line stroke='red' stroke-width='4' stroke-linecap='round'/></svg>",
        "<svg><linearGradient id='a' href='#b'/><linearGradient id='b' href='#a'/><rect width='9' height='9' fill='url(#a)'/></svg>",
        "<svg><radialGradient id='g' r='0' gradientTransform='scale(0)'><stop offset='nan'/><stop/></radialGradient><rect width='9' height='9' fill='url(#g)'/></svg>",
        "<svg><g id='x'><use href='#x'/><use href='#x'/><use href='#x'/><rect width='1' height='1'/></g></svg>",
        "<svg><style>@media{{{{ .a{fill:red} }}}} *{stroke:red;stroke-width:50%}</style><polygon points='0,0 300,150 0,150 300 0' class='a'/></svg>",
        "<svg width='300' height='150'><path d='M0,0 l1,1 1,-1 1,1 1,-1 1,1 1,-1 1,1 1,-1 1,1 1,-1 1,1 1,-1 1,1 1,-1' stroke='blue' stroke-miterlimit='1000' stroke-width='40'/></svg>",
    ];
    for c in cases {
        fuzzing::run(c.as_bytes());
    }
    let mut nested = String::from("<svg>");
    for i in 0..60 {
        nested.push_str(&format!(
            "<g id='g{i}' transform='rotate(7) scale(1.1)' opacity='.9'>"
        ));
    }
    nested.push_str("<rect width='40' height='40' fill='red'/>");
    fuzzing::run(nested.as_bytes());
    let mut fan = String::from("<svg><rect id='r0' width='300' height='150'/>");
    for i in 1..8 {
        fan.push_str(&format!(
            "<g id='r{i}'><use href='#r{0}'/><use href='#r{0}'/><use href='#r{0}'/></g>",
            i - 1
        ));
    }
    fan.push_str("</svg>");
    let start = std::time::Instant::now();
    fuzzing::run(fan.as_bytes());
    assert!(start.elapsed().as_secs() < 10);
}
