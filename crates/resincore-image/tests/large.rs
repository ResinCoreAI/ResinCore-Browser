//! Large images (bigger than the codecs' own allocation limits) decode under the design §7
//! caps: the codec limits must not be lower than ours.

use resincore_image::{Limits, decode, probe};

/// RGBA pixels of a `w × h` gradient.
fn pixels(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            v.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, 128, 255]);
        }
    }
    v
}

#[test]
fn png_over_codec_buffer_limit() {
    // 3000 × 2800 RGBA = 33.6 MB, above the 32 MiB the PNG codec may allocate for itself.
    let (w, h) = (3000, 2800);
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&pixels(w, h)).unwrap();
    }
    let b = decode(&out, None, &Limits::default()).unwrap();
    assert_eq!((b.width, b.height), (w, h));
    assert_eq!(&b.rgba[..8], &[0, 0, 128, 255, 1, 0, 128, 255]);
    let small = decode(&out, Some((300, 280)), &Limits::default()).unwrap();
    assert_eq!((small.width, small.height), (300, 280));
}

#[test]
fn webp_over_codec_memory_limit() {
    // 2100 × 2000 RGBA = 16.8 MB, above the 16 MiB metadata limit given to the WebP codec.
    let (w, h) = (2100, 2000);
    let mut out = Vec::new();
    image_webp::WebPEncoder::new(&mut out)
        .encode(&pixels(w, h), w, h, image_webp::ColorType::Rgba8)
        .unwrap();
    assert_eq!(probe(&out).map(|i| (i.width, i.height)), Ok((w, h)));
    let b = decode(&out, None, &Limits::default()).unwrap();
    assert_eq!((b.width, b.height), (w, h));
    assert_eq!(&b.rgba[..8], &[0, 0, 128, 255, 1, 0, 128, 255]);
}
