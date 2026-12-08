use super::*;

/// zlib with one stored block.
pub(crate) fn zlib(data: &[u8]) -> Vec<u8> {
    assert!(data.len() < 65535);
    let len = data.len() as u16;
    let mut z = vec![0x78, 0x01, 1];
    z.extend(len.to_le_bytes());
    z.extend((!len).to_le_bytes());
    z.extend_from_slice(data);
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    z
}

pub(crate) fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut s = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    s.extend_from_slice(data);
    s.extend_from_slice(b"\nendstream");
    s
}

/// A PDF file from object bodies (object `i + 1` is `objs[i]`), with an xref table.
pub(crate) fn build(objs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).into_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).into_bytes());
    for o in offs {
        out.extend(format!("{o:010} 00000 n \n").into_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .into_bytes(),
    );
    out
}

/// Catalog (1), Pages (2), Info (3), Page (4) with `resources`, content (5), then `extra`
/// objects from number 6.
fn one_page(content: &[u8], resources: &str, page_extra: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 100 50] >>".to_vec(),
        b"<< /Title (Test \\(doc\\)) >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << {resources} >> {page_extra} >>")
            .into_bytes(),
        stream("", content),
    ];
    objs.extend_from_slice(extra);
    build(&objs)
}

fn px(img: &Rgba, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * img.width + x) * 4) as usize;
    img.data[i..i + 4].try_into().unwrap()
}

fn render(file: Vec<u8>, scale: f64) -> Rgba {
    let pdf = Pdf::parse(file, Limits::default()).expect("parse");
    pdf.render_page(0, scale).expect("render")
}

#[test]
fn paths_colours_and_the_page_box() {
    let file = one_page(
        b"1 0 0 rg 10 10 30 20 re f 0 0 1 RG 4 w 60 0 m 60 50 l S",
        "",
        "",
        &[],
    );
    let pdf = Pdf::parse(file.clone(), Limits::default()).unwrap();
    assert_eq!(pdf.page_count(), 1);
    assert_eq!(pdf.page_size(0), Some((100.0, 50.0)));
    assert_eq!(pdf.title().as_deref(), Some("Test (doc)"));
    let img = pdf.render_page(0, 2.0).unwrap();
    assert_eq!((img.width, img.height), (200, 100));
    // y is flipped: the rectangle spans device y 60..80.
    assert_eq!(px(&img, 40, 70), [255, 0, 0, 255]);
    assert_eq!(px(&img, 40, 20), [255, 255, 255, 255]);
    assert_eq!(px(&img, 120, 50), [0, 0, 255, 255]);
    assert!(sniff(&file));
    assert!(!sniff(b"<html>"));
}

#[test]
fn rotation_swaps_the_page() {
    let file = one_page(b"0 g 0 0 10 10 re f", "", "/Rotate 90", &[]);
    let pdf = Pdf::parse(file, Limits::default()).unwrap();
    assert_eq!(pdf.page_size(0), Some((50.0, 100.0)));
    let img = pdf.render_page(0, 1.0).unwrap();
    assert_eq!((img.width, img.height), (50, 100));
    // The bottom-left corner of the page goes to the top-left after a clockwise turn.
    assert_eq!(px(&img, 2, 2), [0, 0, 0, 255]);
    assert_eq!(px(&img, 2, 97), [255; 4]);
}

#[test]
fn clips_rect_and_path() {
    let img = render(
        one_page(
            b"q 0 0 50 50 re W n 1 0 0 rg 0 0 100 50 re f Q",
            "",
            "",
            &[],
        ),
        1.0,
    );
    assert_eq!(px(&img, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&img, 75, 25), [255; 4]);
    // A triangle clip: (0,0) (100,0) (0,50).
    let img = render(
        one_page(
            b"0 0 m 100 0 l 0 50 l h W n 0 g 0 0 100 50 re f",
            "",
            "",
            &[],
        ),
        1.0,
    );
    assert_eq!(px(&img, 5, 45), [0, 0, 0, 255]);
    assert_eq!(px(&img, 95, 5), [255; 4]);
}

#[test]
fn text_with_an_embedded_cff_font() {
    let font = crate::cff::tests::square_font();
    let extra = vec![
        b"<< /Type /Font /Subtype /Type1 /BaseFont /T /FirstChar 65 /LastChar 65 /Widths [600] /FontDescriptor 7 0 R >>"
            .to_vec(),
        b"<< /Type /FontDescriptor /FontName /T /Flags 32 /FontFile3 8 0 R >>".to_vec(),
        stream("/Subtype /Type1C", &font),
    ];
    // Two "A"s at 20 pt: squares of 10 × 10 pt starting at x = 10 and 22.
    let img = render(
        one_page(
            b"BT /F1 20 Tf 10 10 Td (AA) Tj ET",
            "/Font << /F1 6 0 R >>",
            "",
            &extra,
        ),
        1.0,
    );
    assert_eq!(px(&img, 15, 35), [0, 0, 0, 255]);
    assert_eq!(px(&img, 27, 35), [0, 0, 0, 255]);
    assert_eq!(px(&img, 21, 35), [255; 4]);
    assert_eq!(px(&img, 35, 35), [255; 4]);
}

#[test]
fn text_without_an_embedded_font_uses_the_built_in_face() {
    let extra = vec![b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()];
    let img = render(
        one_page(
            b"BT /F1 30 Tf 5 15 Td (HH) Tj ET",
            "/Font << /F1 6 0 R >>",
            "",
            &extra,
        ),
        1.0,
    );
    let dark = img.data.chunks_exact(4).filter(|p| p[0] < 128).count();
    assert!(dark > 50, "{dark}");
}

#[test]
fn flate_images_and_inline_images() {
    // A 2×1 RGB image (red, blue) drawn over the whole page.
    let data = zlib(&[255, 0, 0, 0, 0, 255]);
    let extra = vec![stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode",
        &data,
    )];
    let img = render(
        one_page(
            b"q 100 0 0 50 0 0 cm /Im1 Do Q",
            "/XObject << /Im1 6 0 R >>",
            "",
            &extra,
        ),
        1.0,
    );
    assert_eq!(px(&img, 10, 25), [255, 0, 0, 255]);
    assert_eq!(px(&img, 90, 25), [0, 0, 255, 255]);
    // Inline: a 1×1 grey image, then more content after EI.
    let mut content = b"q 50 0 0 50 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID ".to_vec();
    content.push(0);
    content.extend_from_slice(b" EI Q 1 0 0 rg 60 0 10 10 re f");
    let img = render(one_page(&content, "", "", &[]), 1.0);
    assert_eq!(px(&img, 25, 25), [0, 0, 0, 255]);
    assert_eq!(px(&img, 65, 45), [255, 0, 0, 255]);
}

#[test]
fn form_xobjects_nest_and_cycles_stop() {
    let extra = vec![stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Matrix [2 0 0 2 0 0] /Resources << /XObject << /Me 6 0 R >> >>",
        b"0 g 0 0 100 100 re f /Me Do",
    )];
    let img = render(
        one_page(b"/Fm Do", "/XObject << /Fm 6 0 R >>", "", &extra),
        1.0,
    );
    // Clipped to the BBox scaled by the matrix: 20 × 20.
    assert_eq!(px(&img, 10, 40), [0, 0, 0, 255]);
    assert_eq!(px(&img, 30, 40), [255; 4]);
}

#[test]
fn xref_streams_object_streams_and_rebuild() {
    // Objects 2 and 4 live in object stream 6; the xref is a stream (object 7).
    let content = stream("", b"0 g 0 0 100 50 re f");
    let objstm_body = b"2 0 4 65 << /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 100 50] >> << /Type /Page /Parent 2 0 R /Contents 5 0 R >>";
    let mut out = b"%PDF-1.5\n".to_vec();
    let o1 = out.len();
    out.extend_from_slice(b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
    let o5 = out.len();
    out.extend_from_slice(b"5 0 obj ");
    out.extend_from_slice(&content);
    out.extend_from_slice(b" endobj\n");
    let o6 = out.len();
    out.extend_from_slice(b"6 0 obj ");
    out.extend_from_slice(&stream("/Type /ObjStm /N 2 /First 9", objstm_body));
    out.extend_from_slice(b" endobj\n");
    let o7 = out.len();
    let mut rows = Vec::new();
    let mut row = |t: u8, a: usize, b: u8| {
        rows.push(t);
        rows.extend_from_slice(&(a as u32).to_be_bytes());
        rows.push(b);
    };
    row(0, 0, 255);
    row(1, o1, 0);
    row(2, 6, 0);
    row(0, 0, 0);
    row(2, 6, 1);
    row(1, o5, 0);
    row(1, o6, 0);
    row(1, o7, 0);
    out.extend_from_slice(b"7 0 obj ");
    out.extend_from_slice(&stream(
        "/Type /XRef /Size 8 /W [1 4 1] /Root 1 0 R /Filter /FlateDecode",
        &zlib(&rows),
    ));
    out.extend_from_slice(format!(" endobj\nstartxref\n{o7}\n%%EOF\n").as_bytes());
    let img = render(out.clone(), 1.0);
    assert_eq!(px(&img, 50, 25), [0, 0, 0, 255]);

    // A wrong startxref and a classic file with shifted offsets are both rebuilt.
    let mut broken = out.clone();
    let at = broken.len() - 10;
    broken.splice(at..at, b"999".iter().copied());
    let img = render(broken, 1.0);
    assert_eq!(px(&img, 50, 25), [0, 0, 0, 255]);
    let mut shifted = one_page(b"0 g 0 0 100 50 re f", "", "", &[]);
    shifted.splice(9..9, b"% junk that moves every offset\n".iter().copied());
    let img = render(shifted, 1.0);
    assert_eq!(px(&img, 50, 25), [0, 0, 0, 255]);
}

#[test]
fn errors() {
    assert_eq!(
        Pdf::parse(b"hello".to_vec(), Limits::default()).unwrap_err(),
        PdfError::NotPdf
    );
    let mut enc = one_page(b"", "", "", &[]);
    let t = enc.windows(7).rposition(|w| w == b"/Root 1").unwrap();
    enc.splice(t..t, b"/Encrypt << /Filter /Standard >> ".iter().copied());
    assert_eq!(
        Pdf::parse(enc, Limits::default()).unwrap_err(),
        PdfError::Encrypted
    );
    assert!(
        Pdf::parse(
            b"%PDF-1.4\n1 0 obj << >> endobj".to_vec(),
            Limits::default()
        )
        .is_err()
    );
    let pdf = Pdf::parse(one_page(b"", "", "", &[]), Limits::default()).unwrap();
    assert_eq!(pdf.render_page(3, 1.0).unwrap_err(), PdfError::NoSuchPage);
}

#[test]
fn hostile_inputs_finish() {
    let l = fuzzing::limits();
    // Deep nesting, a page tree that loops, a reference cycle, a huge operator count, a huge
    // page and image, truncated files.
    let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
    let cases: Vec<Vec<u8>> = vec![
        one_page(deep.as_bytes(), "", "", &[]),
        build(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [2 0 R 4 0 R] /Count 1 >>".to_vec(),
            b"<< >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /MediaBox 5 0 R >>".to_vec(),
            b"6 0 R".to_vec(),
            b"5 0 R".to_vec(),
        ]),
        one_page("q ".repeat(200_000).as_bytes(), "", "", &[]),
        one_page(
            b"0 0 1e30 1e30 re f 1e300 0 0 1e300 0 0 cm 0 0 1 1 re f",
            "",
            "/MediaBox [0 0 1e6 1e6]",
            &[],
        ),
        one_page(
            b"/Im Do",
            "/XObject << /Im 6 0 R >>",
            "",
            &[stream(
                "/Subtype /Image /Width 100000 /Height 100000 /BitsPerComponent 8",
                b"",
            )],
        ),
    ];
    for case in &cases {
        for n in [case.len(), case.len() / 2, case.len() * 3 / 4] {
            fuzzing::parse(&case[..n]);
            fuzzing::render(&case[..n]);
        }
    }
    let _ = l;
    fuzzing::font(&crate::cff::tests::square_font());
}
