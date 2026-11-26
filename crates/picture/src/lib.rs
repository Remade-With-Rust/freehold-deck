//! Reading and writing the pictures a presentation carries, on Remade With Rust codecs: PNG with
//! `rusty_png`, JPEG with `rusty_jpeg`, GIF with `rusty_gif` and WebP with `rusty_webp`. Every
//! crate that reads a picture's size, decodes one (slides, thumbnails, EMF+ bitmaps, picture edits,
//! compression, animated GIFs) or writes a PNG, JPEG or GIF comes through here.
//!
//! `image` stays as the pixel container (`DynamicImage`), for picture edits and resizing, and for
//! BMP and TIFF. Decoding returns what `image` 0.25's own decoders returned (the same
//! `DynamicImage` variant: 16-bit PNGs stay 16-bit, a WebP without alpha is RGB, a JPEG is grey or
//! RGB, a GIF is its first frame on the full canvas) and honours the same `image::Limits`, so
//! everything downstream is unchanged. JPEG pixels differ from `image`'s (zune-jpeg) by a few
//! levels: the two decoders round the IDCT and the chroma upsampling differently. A JPEG whose
//! entropy-coded data is damaged, which rusty_jpeg 0.4.7 refused, still goes to `image`
//! (zune-jpeg): rusty_jpeg 0.4.9 and later recover such a file themselves and say what they
//! repaired, and [`jpeg_damage_kept`] sends it on as before.
//!
//! Layer 0: depends on no other DeckCraft crate. Builds for `wasm32-unknown-unknown`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::io::{Cursor, Write};

use image::{DynamicImage, ExtendedColorType, ImageBuffer, ImageFormat, Limits, Luma, LumaA, Rgb, Rgba, RgbaImage};

/// Width and height from the file's header, without decoding the pixels. `None` for data that
/// is not a picture `image` recognises, or whose header doesn't parse.
pub fn dimensions(data: &[u8]) -> Option<(u32, u32)> {
    match image::guess_format(data).ok()? {
        ImageFormat::Png => png_dimensions(data),
        ImageFormat::Gif => {
            let dec = rusty_gif::DecodeOptions::new().read_info(Cursor::new(data)).ok()?;
            Some((u32::from(dec.width()), u32::from(dec.height())))
        }
        ImageFormat::WebP => rusty_webp::WebPDecoder::new(Cursor::new(data)).ok().map(|d| d.dimensions()),
        ImageFormat::Jpeg => {
            let mut dec = rusty_jpeg::decode::Decoder::new(data);
            dec.read_info().ok()?;
            jpeg_takes(&dec).ok().map(|i| (u32::from(i.width), u32::from(i.height)))
        }
        _ => image::ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?.into_dimensions().ok(),
    }
}

/// Width and height from a PNG's header; `None` for anything that isn't a readable PNG. Like
/// `image`, the chunks before the pixel data are read too (palette, transparency and the rest),
/// so a PNG damaged there has no size, as before.
pub fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let max_bytes = usize::try_from(Limits::default().max_alloc.unwrap_or(u64::MAX)).unwrap_or(usize::MAX);
    let dec = rusty_png::Decoder::new_with_limits(Cursor::new(data), rusty_png::Limits { bytes: max_bytes });
    let reader = dec.read_info().ok()?;
    Some((reader.info().width, reader.info().height))
}

/// Decodes a picture of any supported format within `limits` (width, height and allocation caps,
/// as `image::ImageReader::limits` applied them).
pub fn decode(data: &[u8], limits: &Limits) -> Result<DynamicImage, String> {
    match image::guess_format(data).map_err(|e| e.to_string())? {
        ImageFormat::Png => decode_png(data, limits),
        ImageFormat::Gif => decode_gif(data, limits),
        ImageFormat::WebP => decode_webp(data, limits),
        ImageFormat::Jpeg => decode_jpeg(data, limits),
        _ => {
            let mut reader = image::ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
            reader.limits(limits.clone());
            reader.decode().map_err(|e| e.to_string())
        }
    }
}

/// [`decode`] with `image`'s default limits (what `image::load_from_memory` applied).
pub fn load(data: &[u8]) -> Result<DynamicImage, String> {
    decode(data, &Limits::default())
}

fn check_limits(limits: &Limits, width: u32, height: u32, bytes: u64) -> Result<(), String> {
    if limits.max_image_width.is_some_and(|m| width > m) || limits.max_image_height.is_some_and(|m| height > m) {
        return Err(format!("picture is {width}×{height}, over the size limit"));
    }
    if limits.max_alloc.is_some_and(|m| bytes > m) {
        return Err("picture cannot be decoded within the memory limit".into());
    }
    Ok(())
}

fn bad_size() -> String {
    "picture pixel buffer does not match its size".into()
}

/// Decodes a PNG (only) within `limits`.
pub fn decode_png(data: &[u8], limits: &Limits) -> Result<DynamicImage, String> {
    use rusty_png::{BitDepth, ColorType};
    let max_bytes = usize::try_from(limits.max_alloc.unwrap_or(u64::MAX)).unwrap_or(usize::MAX);
    let mut dec = rusty_png::Decoder::new_with_limits(Cursor::new(data), rusty_png::Limits { bytes: max_bytes });
    // EXPAND: palette to RGB(A), low bit depths to 8 and tRNS to alpha; 16-bit samples are kept.
    dec.set_transformations(rusty_png::Transformations::EXPAND);
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let (color, depth) = reader.output_color_type();
    let (width, height) = (reader.info().width, reader.info().height);
    check_limits(limits, width, height, reader.output_buffer_size() as u64)?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let out = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(out.buffer_size());
    let image = match (color, depth) {
        (ColorType::Grayscale, BitDepth::Eight) => {
            DynamicImage::ImageLuma8(ImageBuffer::<Luma<u8>, _>::from_raw(width, height, buf).ok_or_else(bad_size)?)
        }
        (ColorType::GrayscaleAlpha, BitDepth::Eight) => {
            DynamicImage::ImageLumaA8(ImageBuffer::<LumaA<u8>, _>::from_raw(width, height, buf).ok_or_else(bad_size)?)
        }
        (ColorType::Rgb, BitDepth::Eight) => DynamicImage::ImageRgb8(ImageBuffer::<Rgb<u8>, _>::from_raw(width, height, buf).ok_or_else(bad_size)?),
        (ColorType::Rgba, BitDepth::Eight) => {
            DynamicImage::ImageRgba8(ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, buf).ok_or_else(bad_size)?)
        }
        (color, BitDepth::Sixteen) => {
            // PNG samples are big-endian; image keeps them as native u16.
            let samples: Vec<u16> = buf.as_chunks::<2>().0.iter().map(|&c| u16::from_be_bytes(c)).collect();
            match color {
                ColorType::Grayscale => {
                    DynamicImage::ImageLuma16(ImageBuffer::<Luma<u16>, _>::from_raw(width, height, samples).ok_or_else(bad_size)?)
                }
                ColorType::GrayscaleAlpha => {
                    DynamicImage::ImageLumaA16(ImageBuffer::<LumaA<u16>, _>::from_raw(width, height, samples).ok_or_else(bad_size)?)
                }
                ColorType::Rgb => DynamicImage::ImageRgb16(ImageBuffer::<Rgb<u16>, _>::from_raw(width, height, samples).ok_or_else(bad_size)?),
                ColorType::Rgba => DynamicImage::ImageRgba16(ImageBuffer::<Rgba<u16>, _>::from_raw(width, height, samples).ok_or_else(bad_size)?),
                other => return Err(format!("unsupported PNG colour type {other:?}")),
            }
        }
        (other, depth) => return Err(format!("unsupported PNG colour type {other:?} at {depth:?}")),
    };
    Ok(image)
}

/// The first frame of a GIF on its full canvas as RGBA (what `image`'s GIF decoder returned):
/// the frame at its offset, transparent black around it, transparent pixels keeping their
/// palette colour with alpha 0.
fn decode_gif(data: &[u8], limits: &Limits) -> Result<DynamicImage, String> {
    let mut opts = rusty_gif::DecodeOptions::new();
    opts.set_color_output(rusty_gif::ColorOutput::RGBA);
    let mut dec = opts.read_info(Cursor::new(data)).map_err(|e| e.to_string())?;
    let (width, height) = (u32::from(dec.width()), u32::from(dec.height()));
    check_limits(limits, width, height, u64::from(width) * u64::from(height) * 4)?;
    let (cw, ch) = (width as usize, height as usize);
    let mut canvas = vec![0u8; cw * ch * 4];
    let frame = dec.read_next_frame().map_err(|e| e.to_string())?.ok_or("GIF without a frame")?;
    let (fl, ft, fw) = (usize::from(frame.left), usize::from(frame.top), usize::from(frame.width));
    if fw > 0 {
        for (y, row) in frame.buffer.chunks_exact(fw * 4).enumerate() {
            let cy = ft + y;
            if cy >= ch {
                break;
            }
            let n = fw.min(cw.saturating_sub(fl));
            let at = (cy * cw + fl) * 4;
            if let (Some(dst), Some(src)) = (canvas.get_mut(at..at + n * 4), row.get(..n * 4)) {
                dst.copy_from_slice(src);
            }
        }
    }
    Ok(DynamicImage::ImageRgba8(ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, canvas).ok_or_else(bad_size)?))
}

/// A WebP (still, or an animation's first frame): RGBA with alpha, RGB without.
fn decode_webp(data: &[u8], limits: &Limits) -> Result<DynamicImage, String> {
    let mut dec = rusty_webp::WebPDecoder::new(Cursor::new(data)).map_err(|e| e.to_string())?;
    let (width, height) = dec.dimensions();
    let alpha = dec.has_alpha();
    let len = dec.output_buffer_size().ok_or("WebP picture is too large")?;
    check_limits(limits, width, height, len as u64)?;
    let mut buf = vec![0u8; len];
    dec.read_image(&mut buf).map_err(|e| e.to_string())?;
    let image = if alpha {
        DynamicImage::ImageRgba8(ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, buf).ok_or_else(bad_size)?)
    } else {
        DynamicImage::ImageRgb8(ImageBuffer::<Rgb<u8>, _>::from_raw(width, height, buf).ok_or_else(bad_size)?)
    };
    Ok(image)
}

/// The header of a JPEG decoded here, once `read_info` has succeeded: the layouts rusty_jpeg 0.4.7
/// decoded, plus arithmetic coding at 8 bits (zune-jpeg refuses it, so such a file couldn't open
/// before). Samples wider than 8 bits stay where 0.4.7 left them: lossless grey is read here
/// (Luma16, as before), and 12-bit DCT, wide lossless colour and two-component lossless go to
/// `image` (zune-jpeg), as 0.4.7's refusal sent them. rusty_jpeg 0.4.14 decodes those, but with two
/// bytes a sample, which the 8-bit buffers below would misread.
fn jpeg_takes(dec: &rusty_jpeg::decode::Decoder<&[u8]>) -> Result<rusty_jpeg::decode::ImageInfo, rusty_jpeg::decode::Error> {
    use rusty_jpeg::decode::{CodingProcess, Error, UnsupportedFeature};
    let frame = dec.frame_header().ok_or_else(|| Error::Format("JPEG header without a frame".into()))?;
    if frame.precision > 8 && (frame.coding_process != CodingProcess::Lossless || frame.components != 1) {
        return Err(Error::Unsupported(UnsupportedFeature::SamplePrecision(frame.precision)));
    }
    dec.info().ok_or(Error::Unsupported(UnsupportedFeature::ComponentCount(frame.components)))
}

/// rusty_jpeg 0.4.9 and later recover every damaged stream, as libjpeg-turbo does, and list what
/// they repaired. A picture keeps the decoder it had with 0.4.7: a file cut short (0.4.7 read it
/// with the end-of-image retry in [`decode_jpeg`]), a scan that ends early and stray bytes between
/// segments (0.4.7 read past both without a word) stay with rusty_jpeg. Anything else, a bad
/// Huffman or arithmetic code, restart markers out of step or a component with no scan at all, is
/// what 0.4.7 refused, so the picture goes to `image` (zune-jpeg), as it did then.
fn jpeg_damage_kept(dec: &rusty_jpeg::decode::Decoder<&[u8]>) -> Result<(), rusty_jpeg::decode::Error> {
    use rusty_jpeg::decode::{Error, Warning};
    match dec.warnings().iter().find(|w| !matches!(w, Warning::Truncated | Warning::SegmentEndedEarly | Warning::ExtraneousBytes)) {
        Some(w) => Err(Error::Format(format!("damaged JPEG: {w}"))),
        None => Ok(()),
    }
}

/// A JPEG as `image` 0.25 returned it: grey stays grey, colour (YCbCr, RGB, CMYK, YCCK) is RGB.
/// Like `image`, a file cut short (often only its end-of-image marker is missing) still opens.
/// Where rusty_jpeg 0.4.7 stopped at damaged entropy-coded data, zune-jpeg (`image`) hides the
/// damage and still shows the picture: such a file goes to `image`, as it did before (see
/// [`jpeg_damage_kept`]).
fn decode_jpeg(data: &[u8], limits: &Limits) -> Result<DynamicImage, String> {
    use rusty_jpeg::decode::{Decoder, Error, ImageInfo, PixelFormat};
    // Set when the picture is refused for its size, which `image` must not then decode.
    let refused = std::cell::Cell::new(false);
    let run = |bytes: &[u8]| -> Result<(Vec<u8>, ImageInfo), Error> {
        // Not strict: damage is decoded, then judged by `jpeg_damage_kept`.
        let mut dec = Decoder::new(bytes);
        dec.read_info()?;
        let info = jpeg_takes(&dec)?;
        let bytes_per_pixel = match info.pixel_format {
            PixelFormat::L8 => 1,
            PixelFormat::L16 => 2,
            PixelFormat::RGB24 => 3,
            PixelFormat::CMYK32 => 4,
        };
        let bytes = u64::from(info.width) * u64::from(info.height) * bytes_per_pixel;
        check_limits(limits, u32::from(info.width), u32::from(info.height), bytes).map_err(|e| {
            refused.set(true);
            Error::Format(e)
        })?;
        if let Some(max) = limits.max_alloc {
            dec.set_max_decoding_buffer_size(usize::try_from(max).unwrap_or(usize::MAX));
        }
        let pixels = dec.decode()?;
        jpeg_damage_kept(&dec)?;
        let info = dec.info().ok_or_else(|| Error::Format("JPEG without a frame".into()))?;
        Ok((pixels, info))
    };
    let decoded = match run(data) {
        Err(Error::UnexpectedEof) => {
            let mut padded = Vec::with_capacity(data.len() + 2);
            padded.extend_from_slice(data);
            padded.extend_from_slice(&[0xFF, 0xD9]);
            run(&padded)
        }
        other => other,
    };
    let (pixels, info) = match decoded {
        Ok(d) => d,
        Err(e) if refused.get() => return Err(e.to_string()),
        Err(e) => {
            let mut reader = image::ImageReader::with_format(Cursor::new(data), ImageFormat::Jpeg);
            reader.limits(limits.clone());
            return reader.decode().map_err(|z| format!("{e}; {z}"));
        }
    };
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    let image = match info.pixel_format {
        PixelFormat::L8 => DynamicImage::ImageLuma8(ImageBuffer::<Luma<u8>, _>::from_raw(width, height, pixels).ok_or_else(bad_size)?),
        PixelFormat::L16 => {
            let samples: Vec<u16> = pixels.as_chunks::<2>().0.iter().map(|&c| u16::from_ne_bytes(c)).collect();
            DynamicImage::ImageLuma16(ImageBuffer::<Luma<u16>, _>::from_raw(width, height, samples).ok_or_else(bad_size)?)
        }
        PixelFormat::RGB24 => DynamicImage::ImageRgb8(ImageBuffer::<Rgb<u8>, _>::from_raw(width, height, pixels).ok_or_else(bad_size)?),
        PixelFormat::CMYK32 => {
            // rusty_jpeg returns ink amounts (0 = no ink); convert naively to RGB, without ICC.
            let rgb = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|&[c, m, y, k]| {
                    let k = 255 - u32::from(k);
                    let f = |ink: u8| ((255 - u32::from(ink)) * k / 255) as u8;
                    [f(c), f(m), f(y)]
                })
                .collect();
            DynamicImage::ImageRgb8(ImageBuffer::<Rgb<u8>, _>::from_raw(width, height, rgb).ok_or_else(bad_size)?)
        }
    };
    Ok(image)
}

/// 8-bit RGB as a baseline JPEG at `quality` (1-100), with `dpi` (when given) as its JFIF
/// density. Chroma is kept at full resolution (4:4:4), as `image` 0.25's encoder kept it.
pub fn encode_jpeg_rgb8(width: u32, height: u32, rgb: &[u8], quality: u8, dpi: Option<u16>) -> Result<Vec<u8>, String> {
    let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
        return Err(format!("a {width}×{height} picture is too large for JPEG"));
    };
    if rgb.len() as u64 != u64::from(width) * u64::from(height) * 3 {
        return Err(bad_size());
    }
    let mut out = Vec::new();
    let mut enc = rusty_jpeg::encode::Encoder::new(&mut out, quality.clamp(1, 100));
    enc.set_sampling_factor(rusty_jpeg::encode::SamplingFactor::R_4_4_4);
    if let Some(d) = dpi {
        enc.set_density(rusty_jpeg::encode::PixelDensity::dpi(d));
    }
    enc.encode(rgb, w, h, rusty_jpeg::encode::ColorType::Rgb).map_err(|e| e.to_string())?;
    Ok(out)
}

/// The frames of an animated GIF, composited onto its canvas one at a time as `image` 0.25's
/// `GifDecoder::into_frames` did: each frame is full-canvas RGBA, its transparent pixels show the
/// canvas under it, the disposal method applies after the frame is shown, and the GIF's background
/// colour is ignored (transparent black). Frames are decoded only as they are asked for.
pub struct GifFrames<'a> {
    dec: rusty_gif::Decoder<Cursor<&'a [u8]>>,
    width: u32,
    height: u32,
    /// The canvas without the frames that were disposed of.
    canvas: Vec<u8>,
    /// Allocation left after the canvas, under `image::Limits::default()`.
    budget: u64,
    end: bool,
}

/// One frame of [`GifFrames`]: full-canvas straight RGBA and how long it shows, in milliseconds.
pub struct GifFrame {
    pub image: RgbaImage,
    pub delay_ms: u32,
}

impl<'a> GifFrames<'a> {
    /// Open the GIF in `data`; `Err` if its header doesn't read.
    pub fn new(data: &'a [u8]) -> Result<Self, String> {
        let mut opts = rusty_gif::DecodeOptions::new();
        opts.set_color_output(rusty_gif::ColorOutput::RGBA);
        let dec = opts.read_info(Cursor::new(data)).map_err(|e| e.to_string())?;
        let (width, height) = (u32::from(dec.width()), u32::from(dec.height()));
        Ok(GifFrames { dec, width, height, canvas: Vec::new(), budget: 0, end: false })
    }

    /// The canvas size.
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Whether the animation loops forever (a NETSCAPE loop count of 0, as `image` reads it).
    pub fn loops_forever(&self) -> bool {
        matches!(self.dec.repeat(), rusty_gif::Repeat::Infinite | rusty_gif::Repeat::Finite(0))
    }
}

impl Iterator for GifFrames<'_> {
    type Item = Result<GifFrame, String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.end {
            return None;
        }
        let canvas_bytes = u64::from(self.width) * u64::from(self.height) * 4;
        if self.canvas.is_empty() && canvas_bytes > 0 {
            // The canvas counts against image's default 512 MiB allocation limit for good.
            let Some(budget) = Limits::default().max_alloc.unwrap_or(u64::MAX).checked_sub(canvas_bytes) else {
                return Some(Err("GIF canvas exceeds the memory limit".into()));
            };
            self.budget = budget;
            self.canvas = vec![0; canvas_bytes as usize];
        }
        let frame = match self.dec.read_next_frame() {
            Ok(Some(f)) => f,
            Ok(None) => return None,
            Err(e) => {
                if matches!(&e, rusty_gif::DecodingError::Io(io) if io.kind() == std::io::ErrorKind::UnexpectedEof) {
                    self.end = true;
                }
                return Some(Err(e.to_string()));
            }
        };
        let (cw, ch) = (self.width as usize, self.height as usize);
        let (fl, ft, fw, fh) = (usize::from(frame.left), usize::from(frame.top), usize::from(frame.width), usize::from(frame.height));
        let frame_bytes = (fw * fh * 4) as u64;
        let full = (fl, ft, fw, fh) == (0, 0, cw, ch);
        if frame_bytes > self.budget || (!full && frame_bytes + canvas_bytes > self.budget) {
            return Some(Err("GIF frame exceeds the memory limit".into()));
        }
        let delay_ms = u32::from(frame.delay) * 10;
        let dispose = frame.dispose;
        let mut out = self.canvas.clone();
        for y in 0..fh {
            let cy = ft + y;
            if cy >= ch {
                break;
            }
            for x in 0..fw {
                let cx = fl + x;
                if cx >= cw {
                    break;
                }
                let s = (y * fw + x) * 4;
                let d = (cy * cw + cx) * 4;
                let (Some(src), Some(prev)) = (frame.buffer.get(s..s + 4), self.canvas.get(d..d + 4)) else { continue };
                let mut px = [src[0], src[1], src[2], src[3]];
                if px[3] == 0 {
                    px.copy_from_slice(prev);
                }
                if let Some(o) = out.get_mut(d..d + 4) {
                    o.copy_from_slice(&px);
                }
                let keep = match dispose {
                    rusty_gif::DisposalMethod::Any | rusty_gif::DisposalMethod::Keep => Some(px),
                    rusty_gif::DisposalMethod::Background => Some([0, 0, 0, 0]),
                    rusty_gif::DisposalMethod::Previous => None,
                };
                if let (Some(k), Some(c)) = (keep, self.canvas.get_mut(d..d + 4)) {
                    c.copy_from_slice(&k);
                }
            }
        }
        let image = RgbaImage::from_raw(self.width, self.height, out)?;
        Some(Ok(GifFrame { image, delay_ms }))
    }
}

/// Writes an animated GIF frame by frame, as `image` 0.25's `GifEncoder` did: the screen takes the
/// first frame's size, each frame is quantised by `rusty_gif` at `speed` (1–30) and disposed to
/// the background.
pub struct GifWriter<W: Write> {
    out: Option<W>,
    enc: Option<rusty_gif::Encoder<W>>,
    speed: i32,
    repeat: Option<rusty_gif::Repeat>,
}

impl<W: Write> GifWriter<W> {
    pub fn new(out: W, speed: i32) -> Self {
        GifWriter { out: Some(out), enc: None, speed: speed.clamp(1, 30), repeat: None }
    }

    /// Loop forever. Without it the GIF has no repeat block, which means "play once".
    pub fn repeat_forever(&mut self) -> Result<(), String> {
        if let Some(enc) = self.enc.as_mut() {
            enc.set_repeat(rusty_gif::Repeat::Infinite).map_err(|e| e.to_string())?;
        }
        self.repeat = Some(rusty_gif::Repeat::Infinite);
        Ok(())
    }

    /// Add one frame of straight RGBA, shown for `delay_ms` milliseconds (in 10 ms steps).
    pub fn add_frame(&mut self, image: &RgbaImage, delay_ms: u32) -> Result<(), String> {
        let (w, h) = (u16::try_from(image.width()), u16::try_from(image.height()));
        let (Ok(w), Ok(h)) = (w, h) else { return Err("the picture is too large for a GIF".into()) };
        let mut px = image.as_raw().clone();
        let mut frame = rusty_gif::Frame::from_rgba_speed(w, h, &mut px, self.speed);
        frame.delay = u16::try_from(delay_ms / 10).unwrap_or(u16::MAX);
        frame.dispose = rusty_gif::DisposalMethod::Background;
        if self.enc.is_none() {
            let out = self.out.take().ok_or("GIF writer already failed")?;
            let mut enc = rusty_gif::Encoder::new(out, frame.width, frame.height, &[]).map_err(|e| e.to_string())?;
            if let Some(r) = self.repeat {
                enc.set_repeat(r).map_err(|e| e.to_string())?;
            }
            self.enc = Some(enc);
        }
        let enc = self.enc.as_mut().ok_or("GIF writer already failed")?;
        enc.write_frame(&frame).map_err(|e| e.to_string())
    }
}

/// Writes `pixels` (laid out as `image` lays out `color`: 16-bit samples native-endian) as a PNG
/// with the settings `image` 0.25 used by default (fast deflate, adaptive filter). 8- and 16-bit
/// grey, grey+alpha, RGB and RGBA, as `image`'s PNG encoder accepted.
pub fn write_png<W: Write>(w: W, width: u32, height: u32, color: ExtendedColorType, pixels: &[u8]) -> Result<(), String> {
    use rusty_png::{BitDepth, ColorType};
    let (ct, depth) = match color {
        ExtendedColorType::L8 => (ColorType::Grayscale, BitDepth::Eight),
        ExtendedColorType::La8 => (ColorType::GrayscaleAlpha, BitDepth::Eight),
        ExtendedColorType::Rgb8 => (ColorType::Rgb, BitDepth::Eight),
        ExtendedColorType::Rgba8 => (ColorType::Rgba, BitDepth::Eight),
        ExtendedColorType::L16 => (ColorType::Grayscale, BitDepth::Sixteen),
        ExtendedColorType::La16 => (ColorType::GrayscaleAlpha, BitDepth::Sixteen),
        ExtendedColorType::Rgb16 => (ColorType::Rgb, BitDepth::Sixteen),
        ExtendedColorType::Rgba16 => (ColorType::Rgba, BitDepth::Sixteen),
        other => return Err(format!("a {other:?} picture can't be written as PNG")),
    };
    let expected = u64::from(width) * u64::from(height) * u64::from(color.bits_per_pixel()) / 8;
    if pixels.len() as u64 != expected {
        return Err(bad_size());
    }
    let mut enc = rusty_png::Encoder::new(w, width, height);
    enc.set_color(ct);
    enc.set_depth(depth);
    enc.set_compression(rusty_png::Compression::Fast);
    enc.set_adaptive_filter(rusty_png::AdaptiveFilterType::Adaptive);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    if depth == BitDepth::Sixteen {
        // PNG samples are big-endian.
        let be: Vec<u8> = pixels.as_chunks::<2>().0.iter().flat_map(|&c| u16::from_ne_bytes(c).to_be_bytes()).collect();
        writer.write_image_data(&be).map_err(|e| e.to_string())?;
    } else {
        writer.write_image_data(pixels).map_err(|e| e.to_string())?;
    }
    writer.finish().map_err(|e| e.to_string())
}

/// `img` as PNG bytes (what `DynamicImage::write_to(.., ImageFormat::Png)` produced).
pub fn encode_png(img: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    write_png(&mut out, img.width(), img.height(), img.color().into(), img.as_bytes())?;
    Ok(out)
}

/// Writes `img` (any `image` buffer) as PNG to `w`: the replacement for
/// `write_to(w, ImageFormat::Png)`.
pub fn write_png_to<W: Write>(img: impl Into<DynamicImage>, w: W) -> Result<(), String> {
    let img = img.into();
    write_png(w, img.width(), img.height(), img.color().into(), img.as_bytes())
}

/// Straight 8-bit RGBA as PNG bytes.
pub fn encode_png_rgba8(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    write_png(&mut out, width, height, ExtendedColorType::Rgba8, pixels)?;
    Ok(out)
}

#[cfg(test)]
mod tests;
