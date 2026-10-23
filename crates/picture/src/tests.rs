#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

fn rgba(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| Rgba([(x * 13) as u8, (y * 29) as u8, (x * y) as u8, (255 - x) as u8]))
}

#[test]
fn png_round_trips_every_colour_type() {
    let base = DynamicImage::ImageRgba8(rgba(37, 21));
    for img in [
        DynamicImage::ImageLuma8(base.to_luma8()),
        DynamicImage::ImageLumaA8(base.to_luma_alpha8()),
        DynamicImage::ImageRgb8(base.to_rgb8()),
        base.clone(),
        DynamicImage::ImageLuma16(base.to_luma16()),
        DynamicImage::ImageLumaA16(base.to_luma_alpha16()),
        DynamicImage::ImageRgb16(base.to_rgb16()),
        DynamicImage::ImageRgba16(base.to_rgba16()),
    ] {
        let png = encode_png(&img).unwrap();
        assert_eq!(dimensions(&png), Some((37, 21)));
        let back = load(&png).unwrap();
        assert_eq!(back, img, "{:?}", img.color());
    }
}

#[test]
fn png_limits_are_honoured() {
    let png = encode_png_rgba8(40, 30, rgba(40, 30).as_raw()).unwrap();
    let mut limits = Limits::default();
    limits.max_image_width = Some(39);
    assert!(decode(&png, &limits).is_err());
    let mut limits = Limits::default();
    limits.max_alloc = Some(40 * 30 * 4 - 1);
    assert!(decode(&png, &limits).is_err());
    assert!(decode(&png, &Limits::default()).is_ok());
}

#[test]
fn a_png_damaged_before_its_pixels_has_no_size() {
    // A 2×1 palette PNG; then its PLTE chunk is damaged (CRC mismatch). `image` read every chunk
    // before the pixel data to report a size, so such a file had none; it still has none.
    let mut png = Vec::new();
    {
        let mut enc = rusty_png::Encoder::new(&mut png, 2, 1);
        enc.set_color(rusty_png::ColorType::Indexed);
        enc.set_depth(rusty_png::BitDepth::Eight);
        enc.set_palette(vec![255, 0, 0, 0, 0, 255]);
        enc.write_header().unwrap().write_image_data(&[0, 1]).unwrap();
    }
    assert_eq!(dimensions(&png), Some((2, 1)));
    assert_eq!(load(&png).unwrap().to_rgba8().get_pixel(1, 0).0, [0, 0, 255, 255]);
    let plte = png.windows(4).position(|w| w == b"PLTE").unwrap();
    png[plte + 4] ^= 0x40;
    assert_eq!(dimensions(&png), None);
    assert!(load(&png).is_err());
}

#[test]
fn wrong_sizes_and_float_pictures_are_errors_not_panics() {
    assert!(encode_png_rgba8(4, 4, &[0; 15]).is_err());
    assert!(encode_png(&DynamicImage::ImageRgb32F(image::Rgb32FImage::new(2, 2))).is_err());
    assert!(load(b"\x89PNG\r\n\x1a\n garbage").is_err());
    assert!(load(b"GIF89a garbage").is_err());
    assert!(load(b"RIFF\0\0\0\0WEBPVP8 garbage").is_err());
    assert_eq!(dimensions(b"not a picture"), None);
    assert!(GifFrames::new(b"GIF89a").is_err());
}

/// A 4×3 GIF: frame 1 is 2×2 at (1, 1), palette red/green with index 1 transparent, disposed to
/// the background; frame 2 covers the canvas in blue, its corner pixel transparent.
fn two_frame_gif() -> Vec<u8> {
    let mut gif = Vec::new();
    {
        let mut enc = rusty_gif::Encoder::new(&mut gif, 4, 3, &[]).unwrap();
        let frame = rusty_gif::Frame {
            left: 1,
            top: 1,
            width: 2,
            height: 2,
            delay: 7,
            dispose: rusty_gif::DisposalMethod::Keep,
            buffer: std::borrow::Cow::Borrowed(&[0, 1, 1, 0]),
            palette: Some(vec![255, 0, 0, 0, 255, 0]),
            transparent: Some(1),
            ..rusty_gif::Frame::default()
        };
        enc.write_frame(&frame).unwrap();
        let mut idx = vec![0u8; 12];
        idx[0] = 1;
        let frame = rusty_gif::Frame {
            width: 4,
            height: 3,
            delay: 2,
            buffer: std::borrow::Cow::Owned(idx),
            palette: Some(vec![0, 0, 255, 9, 9, 9]),
            transparent: Some(1),
            ..rusty_gif::Frame::default()
        };
        enc.write_frame(&frame).unwrap();
    }
    gif
}

#[test]
fn gif_first_frame_lands_on_its_canvas() {
    let gif = two_frame_gif();
    assert_eq!(dimensions(&gif), Some((4, 3)));
    let img = load(&gif).unwrap().into_rgba8();
    assert_eq!(img.dimensions(), (4, 3));
    assert_eq!(img.get_pixel(0, 0).0, [0, 0, 0, 0]);
    assert_eq!(img.get_pixel(1, 1).0, [255, 0, 0, 255]);
    assert_eq!(img.get_pixel(2, 1).0, [0, 255, 0, 0]);
    assert_eq!(img.get_pixel(2, 2).0, [255, 0, 0, 255]);
}

#[test]
fn gif_frames_composite_like_image() {
    let gif = two_frame_gif();
    let frames: Vec<GifFrame> = GifFrames::new(&gif).unwrap().map(Result::unwrap).collect();
    assert_eq!(frames.len(), 2);
    assert_eq!((frames[0].delay_ms, frames[1].delay_ms), (70, 20));
    let (a, b) = (&frames[0].image, &frames[1].image);
    // Frame 1: its transparent pixel shows the (empty) canvas.
    assert_eq!(a.get_pixel(2, 1).0, [0, 0, 0, 0]);
    assert_eq!(a.get_pixel(1, 1).0, [255, 0, 0, 255]);
    // Frame 2 is blue, but its transparent corner shows what frame 1 kept there (nothing), and
    // nothing else of frame 1 shows through.
    assert_eq!(b.get_pixel(0, 0).0, [0, 0, 0, 0]);
    assert_eq!(b.get_pixel(1, 1).0, [0, 0, 255, 255]);
}

#[test]
fn a_truncated_gif_keeps_its_complete_frames() {
    let gif = two_frame_gif();
    let cut = &gif[..gif.len() - 6];
    let mut frames = GifFrames::new(cut).unwrap();
    assert!(frames.next().unwrap().is_ok());
    assert!(frames.next().unwrap().is_err());
}

#[test]
fn gif_writer_writes_frames_that_read_back() {
    let mut out = Vec::new();
    {
        let mut w = GifWriter::new(&mut out, 10);
        w.repeat_forever().unwrap();
        let red = RgbaImage::from_pixel(5, 4, Rgba([255, 0, 0, 255]));
        let blue = RgbaImage::from_pixel(5, 4, Rgba([0, 0, 255, 255]));
        w.add_frame(&red, 500).unwrap();
        w.add_frame(&blue, 1000).unwrap();
    }
    let frames: Vec<GifFrame> = GifFrames::new(&out).unwrap().map(Result::unwrap).collect();
    assert_eq!(frames.len(), 2);
    assert_eq!((frames[0].delay_ms, frames[1].delay_ms), (500, 1000));
    assert_eq!(frames[0].image.get_pixel(4, 3).0, [255, 0, 0, 255]);
    assert_eq!(frames[1].image.get_pixel(0, 0).0, [0, 0, 255, 255]);
    let dec = rusty_gif::DecodeOptions::new().read_info(std::io::Cursor::new(&out)).unwrap();
    assert_eq!(dec.repeat(), rusty_gif::Repeat::Infinite);
}

#[test]
fn webp_lossless_round_trips() {
    let src = rgba(19, 7);
    let mut webp = Vec::new();
    rusty_webp::WebPEncoder::new(&mut webp).encode(src.as_raw(), 19, 7, rusty_webp::ColorType::Rgba8).unwrap();
    assert_eq!(dimensions(&webp), Some((19, 7)));
    assert_eq!(load(&webp).unwrap(), DynamicImage::ImageRgba8(src.clone()));
    let rgb = DynamicImage::ImageRgba8(src).to_rgb8();
    let mut webp = Vec::new();
    rusty_webp::WebPEncoder::new(&mut webp).encode(rgb.as_raw(), 19, 7, rusty_webp::ColorType::Rgb8).unwrap();
    assert_eq!(load(&webp).unwrap(), DynamicImage::ImageRgb8(rgb));
}
