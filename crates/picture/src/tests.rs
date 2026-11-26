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
fn jpeg_round_trips_and_a_missing_end_marker_still_opens() {
    let rgb = image::RgbImage::from_fn(40, 24, |x, y| Rgb([(x * 6) as u8, (y * 10) as u8, 128]));
    let jpeg = encode_jpeg_rgb8(40, 24, rgb.as_raw(), 92, Some(144)).unwrap();
    assert_eq!(dimensions(&jpeg), Some((40, 24)));
    // JFIF density: units 1 (dots per inch), 144 × 144.
    let app0 = jpeg.windows(5).position(|w| w == b"JFIF\0").unwrap();
    assert_eq!(&jpeg[app0 + 7..app0 + 12], &[1, 0, 144, 0, 144]);
    let back = load(&jpeg).unwrap();
    assert_eq!((back.color(), back.width(), back.height()), (image::ColorType::Rgb8, 40, 24));
    let worst = back.as_bytes().iter().zip(rgb.as_raw()).map(|(&a, &b)| a.abs_diff(b)).max().unwrap();
    assert!(worst <= 12, "{worst}");
    // Without its end-of-image marker the picture decodes to the same pixels.
    assert_eq!(load(&jpeg[..jpeg.len() - 2]).unwrap(), back);
    let mut limits = Limits::default();
    limits.max_image_width = Some(39);
    assert!(decode(&jpeg, &limits).is_err());
    assert!(encode_jpeg_rgb8(70_000, 1, &[0; 210_000], 80, None).is_err());
    assert!(encode_jpeg_rgb8(4, 4, &[0; 47], 80, None).is_err());
    assert!(load(b"\xFF\xD8\xFF\xD9").is_err());
}

#[test]
fn a_jpeg_with_damaged_data_still_opens() {
    let rgb = image::RgbImage::from_fn(64, 48, |x, y| Rgb([((x * 37) ^ (y * 11)) as u8, (y * 29) as u8, (x * y) as u8]));
    let jpeg = encode_jpeg_rgb8(64, 48, rgb.as_raw(), 85, None).unwrap();
    // Flip a bit in the entropy-coded data until rusty_jpeg reports damage that 0.4.7 refused
    // (rusty_jpeg 0.4.9 and later recover it and say so).
    let sos = jpeg.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
    let damaged = (sos + 20..jpeg.len() - 2)
        .map(|i| {
            let mut d = jpeg.clone();
            d[i] ^= 0x10;
            d
        })
        .find(|d| refused_by_0_4_7(d))
        .unwrap();
    // zune-jpeg (through image) still shows it, as before.
    let img = load(&damaged).unwrap();
    assert_eq!((img.width(), img.height()), (64, 48));
    assert_eq!(img, zune(&damaged));
    // A size limit is not bypassed by that fallback.
    let mut limits = Limits::default();
    limits.max_image_height = Some(47);
    assert!(decode(&damaged, &limits).is_err());
}

/// Whether rusty_jpeg, recovering as it does by default, reports damage that 0.4.7 refused (and so
/// sent to zune-jpeg): anything but a cut-short file, a scan that ends early or stray bytes.
fn refused_by_0_4_7(data: &[u8]) -> bool {
    use rusty_jpeg::decode::Warning;
    let mut dec = rusty_jpeg::decode::Decoder::new(data);
    dec.decode().is_err() || dec.warnings().iter().any(|w| !matches!(w, Warning::Truncated | Warning::SegmentEndedEarly | Warning::ExtraneousBytes))
}

/// `data` decoded by `image`'s own JPEG decoder (zune-jpeg), with its default limits.
fn zune(data: &[u8]) -> DynamicImage {
    image::ImageReader::with_format(Cursor::new(data), ImageFormat::Jpeg).decode().unwrap()
}

/// `data` decoded by rusty_jpeg on its own, recovering what it can, as 8-bit RGB.
fn rusty_rgb(data: &[u8]) -> (Vec<u8>, Vec<rusty_jpeg::decode::Warning>) {
    let mut dec = rusty_jpeg::decode::Decoder::new(data);
    let pixels = dec.decode().unwrap();
    assert_eq!(dec.info().unwrap().pixel_format, rusty_jpeg::decode::PixelFormat::RGB24);
    (pixels, dec.warnings().to_vec())
}

/// A 64×64 colour gradient as JPEG, with a restart marker after every MCU when `restart`.
fn gradient_jpeg(restart: bool) -> Vec<u8> {
    let mut rgb = Vec::new();
    for y in 0..64u32 {
        for x in 0..64u32 {
            rgb.extend_from_slice(&[(x * 4) as u8, (y * 4) as u8, ((x + y) * 2) as u8]);
        }
    }
    let mut out = Vec::new();
    let mut enc = rusty_jpeg::encode::Encoder::new(&mut out, 90);
    if restart {
        enc.set_restart_interval(1);
    }
    enc.encode(&rgb, 64, 64, rusty_jpeg::encode::ColorType::Rgb).unwrap();
    out
}

/// Offsets of the first SOS marker and of the first byte of its entropy-coded data.
fn first_scan(j: &[u8]) -> (usize, usize) {
    let sos = j.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
    (sos, sos + 2 + usize::from(u16::from_be_bytes([j[sos + 2], j[sos + 3]])))
}

#[test]
fn a_jpeg_cut_short_or_with_stray_bytes_stays_with_rusty_jpeg_as_with_0_4_7() {
    use rusty_jpeg::decode::Warning;
    let whole = gradient_jpeg(false);
    let picture = load(&whole).unwrap();
    // Cut in the middle of the scan: rusty_jpeg recovers it, and that is what Deck shows.
    let (sos, data) = first_scan(&whole);
    let cut = &whole[..data + (whole.len() - data) / 2];
    let (pixels, warnings) = rusty_rgb(cut);
    assert!(warnings.contains(&Warning::Truncated), "{warnings:?}");
    assert_eq!(load(cut).unwrap().as_bytes(), &pixels[..]);
    // Bytes between two segments: skipped, the same picture as the whole file.
    let stray = [&whole[..sos], &[0x5A; 16][..], &whole[sos..]].concat();
    assert!(rusty_rgb(&stray).1.contains(&Warning::ExtraneousBytes));
    assert_eq!(load(&stray).unwrap(), picture);
}

#[test]
fn a_corrupt_jpeg_goes_to_zune_jpeg_though_rusty_jpeg_recovers_it() {
    use rusty_jpeg::decode::Warning;
    // Entropy data of all one bits: no Huffman code is all ones.
    let whole = gradient_jpeg(false);
    let (_, data) = first_scan(&whole);
    let mut bad_code = whole.clone();
    for i in (data + 8..data + 40).step_by(2) {
        bad_code[i] = 0xFF;
        bad_code[i + 1] = 0x00;
    }
    let (recovered, warnings) = rusty_rgb(&bad_code);
    assert!(warnings.contains(&Warning::BadHuffmanCode), "{warnings:?}");
    let shown = load(&bad_code).unwrap();
    assert_eq!(shown, zune(&bad_code));
    assert_ne!(shown.as_bytes(), &recovered[..], "rusty_jpeg's own recovery is not what Deck shows");
    // The first two restart markers swapped.
    let mut swapped = gradient_jpeg(true);
    let (_, data) = first_scan(&swapped);
    let rst: Vec<usize> = (data..swapped.len() - 1).filter(|&i| swapped[i] == 0xFF && (0xD0..=0xD7).contains(&swapped[i + 1])).take(2).collect();
    assert_eq!(rst.len(), 2);
    swapped.swap(rst[0] + 1, rst[1] + 1);
    assert!(rusty_rgb(&swapped).1.contains(&Warning::RestartMarkerMismatch));
    // Whatever zune-jpeg makes of it (a picture, or a refusal) is what Deck gives.
    let by_zune = image::ImageReader::with_format(Cursor::new(&swapped[..]), ImageFormat::Jpeg).decode().ok();
    assert_eq!(load(&swapped).ok(), by_zune);
}

#[test]
fn a_12_bit_jpeg_goes_to_zune_jpeg_as_with_0_4_7() {
    // The 8-bit file relabelled as extended sequential (SOF1) at 12 bits: rusty_jpeg 0.4.14 reads
    // that header and would hand back two bytes a sample, which 0.4.7 refused (no size, and the
    // picture to zune-jpeg).
    let mut twelve = gradient_jpeg(false);
    let sof = twelve.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    twelve[sof + 1] = 0xC1;
    twelve[sof + 4] = 12;
    let mut dec = rusty_jpeg::decode::Decoder::new(&twelve[..]);
    dec.read_info().expect("rusty_jpeg 0.4.14 reads a 12-bit header");
    assert_eq!(dec.frame_header().map(|f| f.precision), Some(12));
    assert_eq!(dimensions(&twelve), None);
    let by_zune = image::ImageReader::with_format(Cursor::new(&twelve[..]), ImageFormat::Jpeg).decode().ok();
    assert_eq!(load(&twelve).ok(), by_zune);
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
