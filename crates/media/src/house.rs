//! Audio decoding with the Remade With Rust codecs, for every format but Opus:
//!
//! - MPEG audio Layer I, II and III (MPEG-1/2/2.5): `rusty_mp3`;
//! - AAC in ADTS, MP4/M4A/MOV and Matroska/WebM: `rusty_aac` (MP4 and Matroska demuxed by our own
//!   `deckcraft-isobmff` / `deckcraft-matroska`);
//! - FLAC, native and in Matroska: `rusty_flac`;
//! - MP3 in Matroska: `rusty_mp3`;
//! - Vorbis in Ogg and Matroska/WebM: `rusty_vorbis`, through `rff-codec-vorbis`, demuxed by our
//!   own `deckcraft-ogg` / `deckcraft-matroska`. It outputs what FFmpeg's decoder does: `f32`, more
//!   than two channels in FFmpeg/WAV order, an Ogg stream cut at its final granule position and a
//!   Matroska track's DiscardPadding dropped. (symphonia, before, kept Vorbis channel order and
//!   the encoder's end padding.)
//! - PCM WAV (u8, s16, s24, f32): `rff-format-wav` and `rff-codec-pcm`;
//! - IMA ADPCM WAV: `rusty_esp_audio-core`.
//!
//! [`decode`] and [`probe`] answer `None` for what those readers don't take; [`decode_rff`] and
//! [`probe_rff`] read it with the rff demuxers (`rff-format-mp4`, `-mkv`, `-ogg`, `-wav`, `-aiff`,
//! `-caf`), the house decoders above, and the rff codec registry (`rff-codec-pcm` for PCM, G.711,
//! MS and IMA ADPCM; `rff-codec-alac`; `rff-codec-vorbis`): AIFF, CAF, FLAC in Ogg, ALAC, PCM and
//! MP3 in MP4 or Matroska, MP1/MP2 in Matroska, A-law/µ-law, MS ADPCM, 32/64-bit, RF64 and other
//! WAV layouts, an Ogg Vorbis file with a page that fails its CRC (dropped with the packets
//! through it, as FFmpeg drops it), and any file whose first reader fails on it (see
//! `audio::decode`). A packet a decoder refuses is skipped and counted; a file is an error only
//! when nothing in it decodes. (symphonia read all of these before remade_ffmpeg_rs#125.)
//!
//! The results follow what symphonia produced here before, so a file decodes to the same samples
//! and lengths either way: the same packets (the whole frames of a WAV data chunk that are in the
//! file; ADTS frames found by their `FFF1` sync), MP3 trimmed by its LAME tag and frame count (or
//! symphonia's bitrate estimate when there is no Xing frame), the first decoded packet fixing the
//! rate and channels, and the same `probe` fields. The samples themselves are FFmpeg's to within
//! float rounding; IMA ADPCM is the one format where that moves them noticeably, as symphonia's
//! IMA decoder was up to 64 LSB16 off FFmpeg's. Opus is not here: it already has our own decoder
//! (`deckcraft-opus`).

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use crate::audio::Pcm;

/// What `audio::probe_header` reports: codec short name, sample rate, channels, length in frames.
pub(crate) type ProbeInfo = (String, u32, u16, Option<u64>);

/// Container and codec of a file the house decoders read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// FLAC whose `fLaC` marker is at this offset (after ID3v2 tags, if any).
    Flac(usize),
    /// MPEG audio (Layer I, II or III) whose first frame is at this offset.
    Mp3(usize),
    /// AAC in ADTS frames from this offset.
    Adts(usize),
    /// AAC in MP4 / M4A / MOV.
    Mp4,
    /// AAC, FLAC, MP3 or Vorbis in Matroska / WebM.
    Matroska,
    /// Vorbis in Ogg (Opus is decoded before this, by `deckcraft-opus`).
    Ogg,
    /// PCM or IMA ADPCM in WAV.
    Wav,
}

/// Which house reader handles `b`, if any.
fn route(b: &[u8]) -> Option<Route> {
    let at = id3v2_end(b);
    let s = b.get(at..)?;
    if s.starts_with(b"fLaC") {
        return Some(Route::Flac(at));
    }
    if at == 0 {
        if s.get(4..8) == Some(b"ftyp") || s.get(4..8) == Some(b"moov") {
            return Some(Route::Mp4);
        }
        if s.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            return Some(Route::Matroska);
        }
        if s.starts_with(b"RIFF") && s.get(8..12) == Some(b"WAVE") {
            return Some(Route::Wav);
        }
        if s.starts_with(b"OggS") {
            return Some(Route::Ogg);
        }
    }
    // Symphonia's ADTS reader syncs on `FFF1` only (MPEG-4, no CRC).
    if s.starts_with(&[0xFF, 0xF1]) {
        return Some(Route::Adts(at));
    }
    mpeg_header(s).map(|_| Route::Mp3(at))
}

/// The offset after the chain of ID3v2 tags at the start of `b` (0 without one).
fn id3v2_end(b: &[u8]) -> usize {
    let mut at = 0usize;
    while b.get(at..at + 3) == Some(b"ID3") {
        let Some(size) = b.get(at + 6..at + 10) else { break };
        let size = size.iter().fold(0usize, |a, &x| (a << 7) | (x & 0x7f) as usize);
        let footer = if b.get(at + 5).is_some_and(|f| f & 0x10 != 0) { 10 } else { 0 };
        match at.checked_add(10 + size + footer) {
            Some(n) if n <= b.len() => at = n,
            _ => break,
        }
    }
    at
}

/// Run `f`, turning a panic inside a decoder into a failure (the caller tries the rff readers).
fn guarded<T>(f: impl FnOnce() -> Option<Result<T, String>>) -> Option<Result<T, String>> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Some(Err("a decoder failed on malformed input".into())))
}

/// Decode the audio of `bytes` with the house decoders; `None` when they don't cover it.
pub(crate) fn decode(bytes: &crate::Bytes) -> Option<Result<Pcm, String>> {
    guarded(|| {
        let b: &[u8] = bytes;
        Some(match route(b)? {
            Route::Flac(at) => decode_flac(b.get(at..).unwrap_or_default()),
            Route::Mp3(at) => decode_mp3(b, at),
            Route::Adts(at) => decode_adts(b, at),
            Route::Mp4 => decode_mp4(b)?,
            Route::Matroska => decode_mkv(b)?,
            Route::Ogg => decode_ogg_vorbis(b)?,
            Route::Wav => match wav_layout(b)? {
                Wav::Pcm(w) => decode_pcm_wav(bytes, &w),
                Wav::Ima(w) => decode_ima(b, &w),
            },
        })
    })
}

/// The header information symphonia's probe gave for the files the house decoders read: codec,
/// rate, channels and length. `None` for anything else (MP4/Matroska/Ogg, which our own demuxers
/// describe, and what [`probe_rff`] reads).
pub(crate) fn probe(bytes: &[u8]) -> Option<ProbeInfo> {
    catch_unwind(AssertUnwindSafe(|| match route(bytes)? {
        Route::Flac(at) => {
            let dec = rusty_flac::Decoder::new(bytes.get(at..)?).ok()?;
            let si = dec.streaminfo();
            let frames = (si.total_samples > 0).then_some(si.total_samples);
            Some(("flac".into(), si.sample_rate, u16::try_from(si.channels).ok()?, frames))
        }
        Route::Mp3(at) => {
            let s = bytes.get(at..)?;
            let h = mpeg_header(s)?;
            let frame = s.get(..h.frame_len.min(s.len()))?;
            let frames = mp3_layout(bytes, at, &h, frame).n_frames;
            let name = match h.layer {
                1 => "mp1",
                2 => "mp2",
                _ => "mp3",
            };
            Some((name.into(), h.sample_rate, h.channels, frames))
        }
        Route::Adts(at) => {
            let h = adts_header(bytes, at)?.ok()?;
            Some(("aac".into(), h.sample_rate, h.channels, adts_estimate(bytes, at)))
        }
        Route::Wav => match wav_layout(bytes)? {
            Wav::Pcm(w) => Some(("pcm".into(), w.rate, w.channels, Some(w.data_len / u64::from(w.block_align)))),
            Wav::Ima(w) => {
                let frames = w.data_len / u64::from(w.block_align) * u64::from(w.frames_per_block);
                Some(("adpcm_ima_wav".into(), w.rate, w.channels, Some(frames)))
            }
        },
        Route::Mp4 | Route::Matroska | Route::Ogg => None,
    }))
    .ok()
    .flatten()
}

// ---------------------------------------------------------------------------------------------
// Output

/// Decoded audio as it arrives, interleaved, after dropping `skip` leading frames and keeping at
/// most `room` more (the gapless trims symphonia applied per packet). As symphonia did here,
/// the first decoded block fixes the rate and channels, and blocks with another channel count are
/// dropped.
struct Sink {
    out: Vec<f32>,
    rate: u32,
    channels: usize,
    skip: u64,
    room: Option<u64>,
    /// Packets the decoder refused, and the last refusal.
    errors: usize,
    last_error: String,
    /// The frames the container says to expect (0: unknown), reserved once the channel count is
    /// known so the output isn't copied as it grows.
    hint: u64,
    /// Cap on that reservation, in samples, from the input's size (the header may lie).
    hint_cap: usize,
}

impl Sink {
    fn new() -> Self {
        Sink { out: Vec::new(), rate: 0, channels: 0, skip: 0, room: None, errors: 0, last_error: String::new(), hint: 0, hint_cap: 0 }
    }

    /// Expect about `frames` frames from an input of `input_len` bytes.
    fn expect(&mut self, frames: Option<u64>, input_len: usize) {
        self.hint = frames.unwrap_or(0);
        // No codec here packs more than 16 samples a byte at a size worth reserving for.
        self.hint_cap = input_len.saturating_mul(16);
    }

    /// The first block fixes the rate and channels; reserve the expected output then.
    fn first_block(&mut self, rate: u32, ch: usize) {
        self.rate = rate;
        self.channels = ch;
        let want = usize::try_from(self.hint.saturating_sub(self.skip)).unwrap_or(usize::MAX).saturating_mul(ch);
        self.out.reserve(want.min(self.hint_cap));
    }

    /// A packet the decoder refused: skipped and counted. The file is an error only when nothing
    /// decodes (see `finish`).
    fn packet_error(&mut self, e: impl std::fmt::Display) {
        self.errors += 1;
        self.last_error = e.to_string();
        log::debug!("damaged packet: {}", self.last_error);
    }

    /// The frames of a block of `n` frames to keep, after the trims.
    fn trim(&mut self, n: usize) -> (usize, usize) {
        let n = n as u64;
        let lo = self.skip.min(n);
        self.skip -= lo;
        let mut hi = n;
        if let Some(room) = self.room.as_mut() {
            hi = lo + (*room).min(n - lo);
            *room -= hi - lo;
        }
        (lo as usize, hi as usize)
    }

    /// A block of interleaved samples with `ch` channels at `rate`.
    fn interleaved(&mut self, s: &[f32], ch: usize, rate: u32) {
        let n = s.len() / ch.max(1);
        let (lo, hi) = self.trim(n);
        if self.rate == 0 {
            self.first_block(rate, ch);
        }
        if ch != self.channels || hi == lo {
            return;
        }
        if let Some(block) = s.get(lo * ch..hi * ch) {
            self.out.extend_from_slice(block);
        }
    }

    /// A planar block of `n` frames.
    fn planar(&mut self, chans: &[Vec<i32>], n: usize, rate: u32, scale: f32) {
        let ch = chans.len();
        let (lo, hi) = self.trim(n);
        if self.rate == 0 {
            self.first_block(rate, ch);
        }
        if ch != self.channels || hi == lo {
            return;
        }
        // Interleave channel by channel into the new tail (a channel cut short leaves zeros).
        let start = self.out.len();
        self.out.resize(start + (hi - lo) * ch, 0.0);
        let Some(dst) = self.out.get_mut(start..) else { return };
        match chans {
            [l, r] => {
                let (l, r) = (l.get(lo..hi).unwrap_or_default(), r.get(lo..hi).unwrap_or_default());
                for ((frame, &a), &b) in dst.as_chunks_mut::<2>().0.iter_mut().zip(l).zip(r) {
                    *frame = [a as f32 * scale, b as f32 * scale];
                }
            }
            _ => {
                for (c, src) in chans.iter().enumerate() {
                    let src = src.get(lo..hi).unwrap_or_default();
                    for (frame, &x) in dst.chunks_exact_mut(ch).zip(src) {
                        if let Some(d) = frame.get_mut(c) {
                            *d = x as f32 * scale;
                        }
                    }
                }
            }
        }
    }

    fn finish(self) -> Result<Pcm, String> {
        if self.rate == 0 {
            if self.errors > 0 {
                return Err(format!("no audio could be decoded: {} damaged packet(s), the last: {}", self.errors, self.last_error));
            }
            return Err("no audio could be decoded".into());
        }
        if self.errors > 0 {
            log::debug!("skipped {} damaged packet(s), the last: {}", self.errors, self.last_error);
        }
        let channels = u16::try_from(self.channels).map_err(|_| "too many channels".to_string())?;
        Ok(Pcm { rate: self.rate, channels: channels.max(1), samples: self.out })
    }
}

// ---------------------------------------------------------------------------------------------
// FLAC

fn decode_flac(data: &[u8]) -> Result<Pcm, String> {
    let mut sink = Sink::new();
    let mut dec = rusty_flac::Decoder::new(data).map_err(|e| e.to_string())?;
    let info = dec.streaminfo().clone();
    sink.expect((info.total_samples > 0).then_some(info.total_samples), data.len());
    let channels = info.channels as usize;
    // rusty_flac interleaves and scales to f32 itself, as `Sink::planar` does (x / 2^(bits - 1)).
    let mut frame: Vec<f32> = Vec::new();
    loop {
        frame.clear();
        match dec.next_frame_interleaved::<f32>(&mut frame) {
            Ok(Some(_)) => sink.interleaved(&frame, channels, info.sample_rate),
            Ok(None) => break,
            Err(e) if sink.rate == 0 => return Err(e.to_string()),
            Err(e) => {
                log::debug!("flac frame: {e}");
                recover_flac(data, &info, &mut sink);
                break;
            }
        }
    }
    sink.finish()
}

fn flac_scale(bits: u32) -> f32 {
    1.0 / (1u64 << (bits.clamp(1, 32) - 1)) as f32
}

/// After a frame that fails its checks, carry on as symphonia does: skip it and decode the frames
/// after it. The frames are found by their headers (sync code and CRC-8), from the first one at or
/// after the samples already decoded, and each is decoded on its own behind a copy of STREAMINFO;
/// a candidate that is really frame data merges into the frame before it.
fn recover_flac(data: &[u8], info: &rusty_flac::StreamInfo, sink: &mut Sink) {
    let (Some(start), Some(streaminfo)) = (flac_audio_start(data, 0), data.get(8..42)) else { return };
    let prefix = [&b"fLaC\x80\0\0\x22"[..], streaminfo].concat();
    let fixed = (info.min_block_size == info.max_block_size).then_some(u64::from(info.max_block_size));
    let region = data.get(start..).unwrap_or_default();
    let starts: Vec<(usize, u64)> = (0..region.len().saturating_sub(1))
        .filter(|&p| region.get(p) == Some(&0xFF) && region.get(p + 1).is_some_and(|&x| x & 0xFE == 0xF8))
        .filter_map(|p| flac_frame_position(region.get(p..)?, fixed).map(|at| (p, at)))
        .collect();
    let decoded = (sink.out.len() / sink.channels.max(1)) as u64;
    let mut i = starts.iter().position(|&(_, at)| at >= decoded).unwrap_or(starts.len());
    let scale = flac_scale(info.bits_per_sample);
    let mut chans: Vec<Vec<i32>> = Vec::new();
    let mut frame = Vec::new();
    while let Some(&(p, _)) = starts.get(i) {
        let mut next = i + 1;
        loop {
            let end = starts.get(next).map_or(region.len(), |&(q, _)| q);
            frame.clear();
            frame.extend_from_slice(&prefix);
            frame.extend_from_slice(region.get(p..end).unwrap_or_default());
            let result = rusty_flac::Decoder::new(&frame).and_then(|mut d| {
                chans.resize_with(d.streaminfo().channels as usize, Vec::new);
                chans.iter_mut().for_each(Vec::clear);
                d.next_frame(&mut chans)
            });
            match result {
                Ok(Some(n)) => {
                    sink.planar(&chans, n, info.sample_rate, scale);
                    i = next;
                    break;
                }
                // A false sync code inside the frame cut it short: take in the next piece.
                Err(_) if next < starts.len() && next - i < 8 => next += 1,
                Ok(None) => {
                    i = next;
                    break;
                }
                Err(e) => {
                    log::debug!("flac frame: {e}");
                    i += 1;
                    break;
                }
            }
        }
    }
}

/// The first sample of the FLAC frame whose header starts `b`, if the header is valid: its sync
/// code, reserved bits and CRC-8 check. Fixed-block streams number frames, variable-block ones
/// samples.
fn flac_frame_position(b: &[u8], fixed: Option<u64>) -> Option<u64> {
    let (b1, b2, b3) = (*b.get(1)?, *b.get(2)?, *b.get(3)?);
    if b2 >> 4 == 0 || b2 & 0xF == 15 || b3 >> 4 > 10 || (b3 >> 1) & 7 == 3 || b3 & 1 != 0 {
        return None;
    }
    // UTF-8-style coded frame or sample number.
    let first = *b.get(4)?;
    let extra = first.leading_ones() as usize;
    if extra == 1 || extra > 7 {
        return None;
    }
    let mut number = u64::from(first & (0x7F >> extra.max(1)));
    let mut p = 5;
    for _ in 1..extra.max(1) {
        let x = *b.get(p)?;
        if x & 0xC0 != 0x80 {
            return None;
        }
        number = number << 6 | u64::from(x & 0x3F);
        p += 1;
    }
    p += match b2 >> 4 {
        6 => 1,
        7 => 2,
        _ => 0,
    };
    p += match b2 & 0xF {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    let crc = b.get(..p)?.iter().fold(0u8, |c, &x| (0..8).fold(c ^ x, |c, _| if c & 0x80 != 0 { c << 1 ^ 0x07 } else { c << 1 }));
    if *b.get(p)? != crc {
        return None;
    }
    Some(if b1 & 1 == 1 { number } else { number.saturating_mul(fixed.unwrap_or(4096)) })
}

/// Where the audio frames of the FLAC stream at `at` start: after its last metadata block.
fn flac_audio_start(b: &[u8], at: usize) -> Option<usize> {
    let mut pos = at.checked_add(4)?;
    loop {
        let head = be_u32(b, pos)?;
        pos = pos.checked_add(4 + (head & 0x00ff_ffff) as usize)?;
        if head >> 31 == 1 {
            return Some(pos);
        }
    }
}

/// The 34-byte STREAMINFO body in a Matroska FLAC `CodecPrivate` (`fLaC` and metadata blocks).
fn flac_streaminfo(private: &[u8]) -> Option<&[u8]> {
    if private.len() == 34 {
        return Some(private);
    }
    let rest = private.strip_prefix(b"fLaC")?;
    let head = be_u32(rest, 0)?;
    let len = (head & 0x00ff_ffff) as usize;
    ((head >> 24) & 0x7f == 0 && len >= 34).then(|| rest.get(4..38)).flatten()
}

// ---------------------------------------------------------------------------------------------
// MP3

/// An MPEG audio frame header.
struct Mpeg {
    layer: u8,
    sample_rate: u32,
    channels: u16,
    has_crc: bool,
    /// Frame length in bytes, header included.
    frame_len: usize,
    /// Samples per frame.
    spf: u64,
    /// Side information length (Layer III).
    side_info: usize,
}

fn mpeg_header(b: &[u8]) -> Option<Mpeg> {
    let h = be_u32(b, 0)?;
    if h >> 21 != 0x7ff {
        return None;
    }
    let version = (h >> 19) & 3; // 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5
    let layer = match (h >> 17) & 3 {
        1 => 3,
        2 => 2,
        3 => 1,
        _ => return None,
    };
    let (bitrate, rate) = ((h >> 12) & 0xf, (h >> 10) & 3);
    if version == 1 || bitrate == 0 || bitrate == 15 || rate == 3 {
        return None;
    }
    let mpeg1 = version == 3;
    let sample_rate = [44_100, 48_000, 32_000][rate as usize]
        >> if mpeg1 {
            0
        } else if version == 2 {
            1
        } else {
            2
        };
    let mono = (h >> 6) & 3 == 3;
    let padding = ((h >> 9) & 1) as usize;
    const L3_V1: [usize; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const L3_V2: [usize; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let kbps = *if mpeg1 { &L3_V1 } else { &L3_V2 }.get(bitrate as usize)?;
    // The Layer III length: `frame_len` only bounds the Xing/Info frame, which Layer III alone has
    // (Layers I and II get their lengths from `symphonia_mpeg_frame`).
    let frame_len = if mpeg1 { 144_000 * kbps / sample_rate as usize } else { 72_000 * kbps / sample_rate as usize } + padding;
    Some(Mpeg {
        layer,
        sample_rate,
        channels: if mono { 1 } else { 2 },
        has_crc: (h >> 16) & 1 == 0,
        frame_len,
        spf: match layer {
            1 => 384,
            3 if !mpeg1 => 576,
            _ => 1152,
        },
        side_info: match (mpeg1, mono) {
            (true, true) => 17,
            (true, false) => 32,
            (false, true) => 9,
            (false, false) => 17,
        },
    })
}

/// What a Xing/Info frame says, read as symphonia reads it.
struct Xing {
    frames: Option<u32>,
    /// Leading samples to drop: the encoder delay plus the decoder's 529.
    delay: u32,
    /// Trailing samples to drop.
    padding: u32,
}

fn xing(frame: &[u8], h: &Mpeg) -> Option<Xing> {
    if h.layer != 3 {
        return None;
    }
    let at = 4 + h.side_info;
    if frame.len() < at + 8 || !matches!(frame.get(at..at + 4), Some(b"Xing" | b"Info")) {
        return None;
    }
    // The side information of a tag frame is zero.
    if frame.get(4..at)?.iter().any(|&x| x != 0) {
        return None;
    }
    let flags = be_u32(frame, at + 4)?;
    let mut p = at + 8;
    let frames = if flags & 1 != 0 {
        p += 4;
        Some(be_u32(frame, p - 4)?)
    } else {
        None
    };
    for (bit, len) in [(2, 4), (4, 100), (8, 4)] {
        if flags & bit != 0 {
            p += len;
            frame.get(..p)?;
        }
    }
    let (mut delay, mut padding) = (0, 0);
    // The LAME extension: encoder (9), revision, lowpass, peak (4), gains (4), flags, bitrate,
    // then delay and padding in 24 bits.
    if let Some(lame) = frame.get(p..p + 24) {
        let trim = u32::from(*lame.get(21)?) << 16 | u32::from(*lame.get(22)?) << 8 | u32::from(*lame.get(23)?);
        let known = matches!(lame.get(..4), Some(b"LAME" | b"Lavf" | b"Lavc"));
        let (d, pad) = if known { (529 + (trim >> 12), (trim & 0xfff).saturating_sub(529)) } else { (0, 0) };
        // With the rest of the extension present, a CRC over the frame up to it must match.
        let crc_ok = if frame.len() >= p + 36 && (h.has_crc || lame.get(..4) == Some(b"LAME")) {
            be_u16(frame, p + 34) == Some(crc16_arc(frame.get(..p + 34)?))
        } else {
            true
        };
        if crc_ok {
            (delay, padding) = (d, pad);
        }
    }
    Some(Xing { frames, delay, padding })
}

/// The MPEG frame count of a VBRI frame.
fn vbri_frames(frame: &[u8], h: &Mpeg) -> Option<u32> {
    (h.layer == 3 && frame.get(36..40) == Some(b"VBRI") && be_u16(frame, 40) == Some(1)).then(|| be_u32(frame, 50)).flatten()
}

/// CRC-16 with polynomial 0x8005, reflected, initial value 0 (the LAME tag's CRC).
fn crc16_arc(data: &[u8]) -> u16 {
    data.iter().fold(0u16, |crc, &b| (0..8).fold(crc ^ u16::from(b), |c, _| if c & 1 != 0 { (c >> 1) ^ 0xa001 } else { c >> 1 }))
}

/// How symphonia's MP3 reader (gapless on) lays out a file: its length in frames, the leading
/// frames dropped (the decoded Xing/VBRI frame, which `rusty_mp3` decodes as one frame of silence,
/// and the encoder delay) and the frames kept after them.
struct Mp3Layout {
    n_frames: Option<u64>,
    skip: u64,
    keep: Option<u64>,
}

fn mp3_layout(b: &[u8], at: usize, h: &Mpeg, frame: &[u8]) -> Mp3Layout {
    match (xing(frame, h), vbri_frames(frame, h)) {
        (Some(x), _) => {
            // symphonia subtracts without checking; a tag whose trims exceed its length wraps.
            let n = x.frames.map(|n| (u64::from(n) * h.spf).wrapping_sub(u64::from(x.delay)).wrapping_sub(u64::from(x.padding)));
            Mp3Layout { n_frames: n, skip: h.spf + u64::from(x.delay), keep: n }
        }
        (None, Some(n)) => {
            let total = u64::from(n) * h.spf;
            Mp3Layout { n_frames: Some(total), skip: h.spf, keep: Some(total) }
        }
        (None, None) => {
            let n = mp3_estimate(b, at).map(|n| n * h.spf);
            Mp3Layout { n_frames: n, skip: 0, keep: n }
        }
    }
}

/// symphonia's estimate of the MPEG frame count of a file without a Xing/VBRI frame: the file's
/// length after the first frame divided by the average length of its first 17 frames (or first
/// 16 KiB), counting from the first frame. `None` if a header in that span doesn't parse or the
/// file ends first.
fn mp3_estimate(b: &[u8], start: usize) -> Option<u64> {
    let total_len = (b.len() - start) as u64;
    let (mut pos, mut total_frame_len, mut total_frames) = (start, 0usize, 0u32);
    loop {
        let h = symphonia_mpeg_frame(b.get(pos..)?)?;
        let body = h.saturating_sub(4);
        total_frame_len += 4 + body;
        total_frames += 1;
        pos = pos.checked_add(4 + body).filter(|&p| p <= b.len())?;
        if total_frames > 16 || total_frame_len > 16 * 1024 {
            let avg = total_frame_len as f64 / f64::from(total_frames);
            return Some((total_len as f64 / avg) as u64);
        }
    }
}

/// The frame length of the MPEG audio header at the start of `b`, as symphonia's header parser
/// accepts it (any layer; free format refused).
fn symphonia_mpeg_frame(b: &[u8]) -> Option<usize> {
    let h = be_u32(b, 0)?;
    if h >> 21 != 0x7ff {
        return None;
    }
    let version = (h >> 19) & 3;
    let layer = (h >> 17) & 3;
    let (bitrate, rate) = ((h >> 12) & 0xf, (h >> 10) & 3);
    if version == 1 || layer == 0 || bitrate == 0 || bitrate == 15 || rate == 3 {
        return None;
    }
    let mpeg1 = version == 3;
    let sample_rate = [44_100usize, 48_000, 32_000][rate as usize]
        >> if mpeg1 {
            0
        } else if version == 2 {
            1
        } else {
            2
        };
    let padding = ((h >> 9) & 1) as usize;
    const L1_V1: [usize; 15] = [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448];
    const L2_V1: [usize; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
    const L3_V1: [usize; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const L1_V2: [usize; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
    const L23_V2: [usize; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let table = match (mpeg1, layer) {
        (true, 3) => &L1_V1,
        (true, 2) => &L2_V1,
        (true, _) => &L3_V1,
        (false, 3) => &L1_V2,
        (false, _) => &L23_V2,
    };
    let kbps = *table.get(bitrate as usize)?;
    Some(match (layer, mpeg1) {
        (3, _) => (12_000 * kbps / sample_rate + padding) * 4,
        (1, false) => 72_000 * kbps / sample_rate + padding,
        _ => 144_000 * kbps / sample_rate + padding,
    })
}

fn decode_mp3(b: &[u8], at: usize) -> Result<Pcm, String> {
    let s = b.get(at..).unwrap_or_default();
    let h = mpeg_header(s).ok_or("no MPEG audio frame")?;
    let frame = s.get(..h.frame_len.min(s.len())).unwrap_or_default();
    let layout = mp3_layout(b, at, &h, frame);
    let mut sink = Sink::new();
    sink.skip = layout.skip;
    sink.room = layout.keep;
    sink.expect(layout.keep.map(|k| k.saturating_add(layout.skip)), s.len());
    // The decoder finds the frames itself (and skips a trailing ID3v1 or APE tag, which hold no
    // frame sync).
    let mut dec = rusty_mp3::Mp3Decoder::new();
    for chunk in s.chunks(64 * 1024) {
        dec.push(chunk);
        drain_mp3(&mut dec, &mut sink);
    }
    dec.flush();
    drain_mp3(&mut dec, &mut sink);
    sink.finish()
}

fn drain_mp3(dec: &mut rusty_mp3::Mp3Decoder, sink: &mut Sink) {
    loop {
        match dec.next_frame() {
            Ok(f) => sink.interleaved(&f.samples, usize::from(f.channels), f.sample_rate),
            Err(rusty_mp3::Error::Again | rusty_mp3::Error::Eof) => return,
            Err(e) => sink.packet_error(format!("mp3: {e}")),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// AAC in ADTS

/// An ADTS header as symphonia reads it.
struct Adts {
    sample_rate: u32,
    channels: u16,
    /// Whole frame length, header included.
    frame_len: usize,
    /// Raw data blocks in the frame.
    blocks: u32,
}

const AAC_RATES: [u32; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];

/// The `FFF1` sync at or after `from`: the position of its first byte.
fn adts_sync(b: &[u8], from: usize) -> Option<usize> {
    let s = b.get(from..)?;
    s.windows(2).position(|w| w == [0xFF, 0xF1]).map(|p| from + p)
}

/// The ADTS header after the sync at `at`: `None` at the end of the data, `Err` for a header
/// symphonia refuses.
fn adts_header(b: &[u8], at: usize) -> Option<Result<Adts, &'static str>> {
    let h = b.get(at + 2..at + 7)?;
    let rate_index = (h[0] >> 2) & 0xF;
    let channels = u16::from((h[0] & 1) << 2 | h[1] >> 6);
    let frame_len = usize::from(h[1] & 3) << 11 | usize::from(h[2]) << 3 | usize::from(h[3] >> 5);
    let blocks = u32::from(h[4] & 3) + 1;
    let Some(&sample_rate) = AAC_RATES.get(usize::from(rate_index)) else { return Some(Err("adts: reserved sample rate")) };
    if frame_len < 7 {
        return Some(Err("adts: invalid adts frame length"));
    }
    Some(Ok(Adts { sample_rate, channels: if channels == 7 { 8 } else { channels }, frame_len, blocks }))
}

/// symphonia's estimate of an ADTS file's length in frames: the average frame size sampled at
/// three points of the file.
fn adts_estimate(b: &[u8], first: usize) -> Option<u64> {
    let original = first as u64;
    let total_len = b.len() as u64 - original;
    let step = total_len.checked_sub(original)? / 4;
    if step == 0 {
        return None;
    }
    let (mut parsed, mut n_bytes) = (0u64, 0u64);
    let mut point = original;
    let end = total_len.checked_sub(step)?;
    let mut first_point = true;
    while point < end {
        if !first_point {
            let mut pos = point as usize;
            for _ in 0..=100 {
                let Some(at) = adts_sync(b, pos) else { break };
                let Some(Ok(h)) = adts_header(b, at) else { break };
                if h.blocks > 1 {
                    break;
                }
                let next = at + h.frame_len;
                if next > b.len() {
                    break;
                }
                pos = next;
                parsed += 1;
                n_bytes += h.frame_len as u64;
            }
        }
        first_point = false;
        point += step;
    }
    (parsed > 0).then(|| total_len / (n_bytes / parsed) * 1024)
}

/// Read the ADTS frames as symphonia's reader does (sync on `FFF1`, skip refused headers, stop at
/// a frame cut short) and decode each with `rusty_aac`.
fn decode_adts(b: &[u8], at: usize) -> Result<Pcm, String> {
    let mut sink = Sink::new();
    sink.expect(adts_estimate(b, at), b.len());
    let mut dec = rusty_aac::AacDecoder::new();
    let (mut pos, mut errors) = (at, 0u32);
    while let Some(start) = adts_sync(b, pos) {
        let Some(h) = adts_header(b, start) else { break };
        pos = start + 7;
        let h = match h {
            Ok(h) => h,
            Err(e) => {
                log::debug!("audio demux: {e}");
                errors += 1;
                if errors > MAX_DEMUX_ERRORS {
                    break;
                }
                continue;
            }
        };
        if h.blocks > 1 {
            if sink.out.is_empty() {
                return Err("adts: only 1 aac frame per adts packet is supported".into());
            }
            break;
        }
        let Some(frame) = b.get(start..start + h.frame_len) else { break };
        errors = 0;
        pos = start + h.frame_len;
        match dec.decode(frame, None) {
            Ok(f) => sink.interleaved(&f.samples, usize::from(f.channels), f.sample_rate),
            Err(rusty_aac::Error::Again) => {}
            Err(e) => sink.packet_error(format!("aac: {e}")),
        }
    }
    sink.finish()
}

/// Demux errors in a row after which a file is taken to have no more audio (as in `audio`).
const MAX_DEMUX_ERRORS: u32 = 64;

// ---------------------------------------------------------------------------------------------
// MP4 and Matroska

/// A per-packet decoder for a demuxed track.
enum PacketDecoder {
    Aac(Box<rusty_aac::AacDecoder>),
    Mp3(Box<rusty_mp3::Mp3Decoder>),
    /// Vorbis: `rff-codec-vorbis` (`rusty_vorbis`), which outputs interleaved `f32` in FFmpeg's
    /// (WAV) channel order and trims an Ogg stream's last packet to its final granule position.
    Vorbis(Box<dyn rff_codec::Decoder>),
    /// FLAC frames, each decoded behind a copy of the stream's STREAMINFO.
    Flac {
        prefix: Vec<u8>,
        scratch: Vec<u8>,
        chans: Vec<Vec<i32>>,
        scale: f32,
        rate: u32,
    },
    /// The decoder the rff codec registry has for the codec (PCM, G.711, ADPCM, ALAC, and Vorbis
    /// from an rff demuxer), with any sample layout it emits.
    Registry(Box<dyn rff_codec::Decoder>),
}

/// An rff decoder's frame as interleaved f32, scaled as symphonia scaled integer PCM:
/// x / 2^(bits-1), and (x - 128) / 128 for unsigned 8-bit.
fn frame_samples(a: &rff_core::AudioFrame) -> Option<Vec<f32>> {
    use rff_core::SampleFormat as F;
    let first = a.planes.first()?;
    Some(match a.format {
        F::F32 => first.as_chunks::<4>().0.iter().map(|&x| f32::from_le_bytes(x)).collect(),
        F::F64 => first.as_chunks::<8>().0.iter().map(|&x| f64::from_le_bytes(x) as f32).collect(),
        F::S16 => first.as_chunks::<2>().0.iter().map(|&x| f32::from(i16::from_le_bytes(x)) / 32_768.0).collect(),
        F::S24 => first.as_chunks::<3>().0.iter().map(|&[x, y, z]| (i32::from_le_bytes([0, x, y, z]) >> 8) as f32 / 8_388_608.0).collect(),
        F::S32 => first.as_chunks::<4>().0.iter().map(|&x| i32::from_le_bytes(x) as f32 / 2_147_483_648.0).collect(),
        F::U8 => first.iter().map(|&x| (f32::from(x) - 128.0) / 128.0).collect(),
        F::F32Planar => {
            let planes: Vec<Vec<f32>> = a.planes.iter().map(|p| p.as_chunks::<4>().0.iter().map(|&x| f32::from_le_bytes(x)).collect()).collect();
            let n = planes.iter().map(Vec::len).min().unwrap_or(0);
            (0..n).flat_map(|i| planes.iter().map(move |p| p.get(i).copied().unwrap_or(0.0))).collect()
        }
        _ => return None,
    })
}

impl PacketDecoder {
    fn flac(private: &[u8]) -> Option<Self> {
        let si = flac_streaminfo(private)?;
        let bits = ((u32::from(*si.get(12)?) & 1) << 4 | u32::from(*si.get(13)?) >> 4) + 1;
        let rate = u32::from(*si.get(10)?) << 12 | u32::from(*si.get(11)?) << 4 | u32::from(*si.get(12)?) >> 4;
        let prefix = [&b"fLaC\x80\0\0\x22"[..], si].concat();
        Some(PacketDecoder::Flac { prefix, scratch: Vec::new(), chans: Vec::new(), scale: flac_scale(bits), rate })
    }

    /// A Vorbis decoder set up from the three header packets.
    fn vorbis(headers: &[Vec<u8>], sample_rate: u32, channels: u16) -> Result<Self, String> {
        let mut codecs = rff_codec::CodecRegistry::new();
        rff_codec_vorbis::register(&mut codecs);
        let mut dec = codecs.find_decoder(rff_core::CodecId::Vorbis).map_err(|e| e.to_string())?;
        // The headers packed as rff's demuxers pack them: u32 LE length, then the bytes, each.
        let mut extradata = Vec::new();
        for h in headers {
            extradata.extend_from_slice(&u32::try_from(h.len()).map_err(|_| "vorbis: header too long".to_string())?.to_le_bytes());
            extradata.extend_from_slice(h);
        }
        let params = rff_codec::CodecParams { codec_id: rff_core::CodecId::Vorbis, sample_rate, channels, extradata, ..Default::default() };
        dec.configure(&params).map_err(|e| e.to_string())?;
        Ok(PacketDecoder::Vorbis(dec))
    }

    /// Decode a packet that may carry an end position (Ogg's granule) and end-of-stream flag.
    fn decode_packet(&mut self, packet: &rff_core::Packet, sink: &mut Sink) {
        if let PacketDecoder::Registry(dec) = self {
            if let Err(e) = dec.send_packet(packet) {
                sink.packet_error(e);
                return;
            }
            drain_registry(dec.as_mut(), sink);
            return;
        }
        let PacketDecoder::Vorbis(dec) = self else {
            self.decode(&packet.data, sink);
            return;
        };
        if let Err(e) = dec.send_packet(packet) {
            sink.packet_error(format!("vorbis: {e}"));
            return;
        }
        while let Ok(rff_core::Frame::Audio(a)) = dec.receive_frame() {
            let Some(plane) = a.planes.first().filter(|_| a.format == rff_core::SampleFormat::F32) else { continue };
            let samples: Vec<f32> = plane.as_chunks::<4>().0.iter().map(|&x| f32::from_le_bytes(x)).collect();
            sink.interleaved(&samples, usize::from(a.channels), a.sample_rate);
        }
    }

    fn decode(&mut self, data: &[u8], sink: &mut Sink) {
        match self {
            PacketDecoder::Vorbis(_) | PacketDecoder::Registry(_) => self.decode_packet(&rff_core::Packet::from_data(0, data.to_vec()), sink),
            PacketDecoder::Aac(dec) => match dec.decode(data, None) {
                Ok(f) => sink.interleaved(&f.samples, usize::from(f.channels), f.sample_rate),
                Err(rusty_aac::Error::Again) => {}
                Err(e) => sink.packet_error(format!("aac: {e}")),
            },
            PacketDecoder::Mp3(dec) => {
                dec.push(data);
                drain_mp3(dec, sink);
            }
            PacketDecoder::Flac { prefix, scratch, chans, scale, rate } => {
                scratch.clear();
                scratch.extend_from_slice(prefix);
                scratch.extend_from_slice(data);
                let decoded = rusty_flac::Decoder::new(scratch).and_then(|mut d| {
                    chans.resize_with(d.streaminfo().channels as usize, Vec::new);
                    chans.iter_mut().for_each(Vec::clear);
                    d.next_frame(chans)
                });
                match decoded {
                    Ok(Some(n)) => sink.planar(chans, n, *rate, *scale),
                    Ok(None) => {}
                    Err(e) => sink.packet_error(format!("flac: {e}")),
                }
            }
        }
    }

    fn flush(&mut self, sink: &mut Sink) {
        match self {
            PacketDecoder::Mp3(dec) => {
                dec.flush();
                drain_mp3(dec, sink);
            }
            PacketDecoder::Registry(dec) => {
                dec.flush();
                drain_registry(dec.as_mut(), sink);
            }
            _ => {}
        }
    }
}

/// Take every frame a registry decoder has ready.
fn drain_registry(dec: &mut dyn rff_codec::Decoder, sink: &mut Sink) {
    loop {
        match dec.receive_frame() {
            Ok(rff_core::Frame::Audio(a)) => match frame_samples(&a) {
                Some(s) => sink.interleaved(&s, usize::from(a.channels), a.sample_rate),
                None => sink.packet_error(format!("decoder output {} is not audio this reads", a.format.name())),
            },
            Ok(_) => {}
            Err(rff_core::Error::Again | rff_core::Error::Eof) => return,
            Err(e) => {
                sink.packet_error(e);
                return;
            }
        }
    }
}

/// AAC or MP3 in MP4: `None` unless the file's first sound track is one of them (the rff reader
/// takes the rest: PCM, FLAC, ALAC).
fn decode_mp4(b: &[u8]) -> Option<Result<Pcm, String>> {
    use deckcraft_isobmff::{CodecConfig, TrackKind};
    let f = deckcraft_isobmff::open(b).ok()?;
    let ti = f.tracks.iter().position(|t| t.kind == TrackKind::Audio)?;
    let t = f.tracks.get(ti)?;
    if t.entries.len() != 1 || t.samples.is_empty() {
        return None;
    }
    let mut dec = match &t.entries.first()?.codec {
        CodecConfig::Aac(cfg) => match rusty_aac::AacDecoder::with_config_bytes(&cfg.asc) {
            Ok(d) => PacketDecoder::Aac(Box::new(d)),
            Err(e) => return Some(Err(e.to_string())),
        },
        // No priming trim and no edit list, as symphonia's MP4 reader read it; a Layer II track
        // under the MP3 object type decodes too (rusty_mp3 takes every layer).
        CodecConfig::Mp3 => PacketDecoder::Mp3(Box::default()),
        _ => return None,
    };
    let mut sink = Sink::new();
    // 1024 frames per AAC packet (twice that for HE-AAC, which then grows the output).
    sink.expect(Some(t.samples.len() as u64 * 1024), b.len());
    for i in 0..t.samples.len() {
        // A sample past the end of a file cut short ends the audio, as it ended symphonia's reading.
        let Ok(p) = f.read_sample(b, ti, i) else { break };
        dec.decode(&p, &mut sink);
    }
    dec.flush(&mut sink);
    Some(sink.finish())
}

/// AAC, FLAC or MP3 in Matroska: `None` unless the file's first audio track is one of them.
fn decode_mkv(b: &[u8]) -> Option<Result<Pcm, String>> {
    use deckcraft_matroska::{Codec, TrackKind};
    let f = deckcraft_matroska::open(b).ok()?;
    let ti = f.tracks.iter().position(|t| t.kind == TrackKind::Audio)?;
    let t = f.tracks.get(ti)?;
    let mut dec = match &t.codec {
        Codec::Aac { asc } => match rusty_aac::AacDecoder::with_config_bytes(asc) {
            Ok(d) => PacketDecoder::Aac(Box::new(d)),
            Err(e) => return Some(Err(e.to_string())),
        },
        Codec::Flac { private } => PacketDecoder::flac(private)?,
        Codec::Mp3 => PacketDecoder::Mp3(Box::default()),
        Codec::Vorbis { headers } => match PacketDecoder::vorbis(headers, 0, 0) {
            Ok(d) => d,
            Err(e) => return Some(Err(e)),
        },
        _ => return None,
    };
    let vorbis = matches!(dec, PacketDecoder::Vorbis(_));
    let mut sink = Sink::new();
    let last = t.samples.len().saturating_sub(1);
    for (i, sample) in t.samples.iter().enumerate() {
        let Ok(p) = f.read_sample(b, ti, i) else { break };
        if vorbis && i == last {
            // FFmpeg drops a Vorbis track's encoder padding, which Matroska records as the last
            // block's DiscardPadding. deckcraft-matroska's sample index doesn't carry it, so it is
            // read from the block and handed to rff-codec-vorbis on the packet, which drops it
            // when it fits in that packet's output and ignores it otherwise, as FFmpeg does.
            let mut packet = rff_core::Packet::from_data(0, p);
            let pad = mkv_discard_padding(b, sample.block_offset).filter(|&ns| ns > 0).map_or(0, |ns| ns_to_frames(ns, sink.rate));
            packet.discard_padding = u32::try_from(pad).unwrap_or(u32::MAX);
            dec.decode_packet(&packet, &mut sink);
        } else {
            dec.decode(&p, &mut sink);
        }
    }
    dec.flush(&mut sink);
    Some(sink.finish())
}

/// Vorbis in Ogg: `None` unless the file holds a Vorbis stream whose pages all pass their CRC
/// check (the rff reader takes the rest).
fn decode_ogg_vorbis(b: &[u8]) -> Option<Result<Pcm, String>> {
    let file = deckcraft_ogg::open(b).ok()?;
    let s = file.stream_of(deckcraft_ogg::Codec::Vorbis)?;
    let stream = file.streams.get(s)?;
    // A page that fails its CRC: `rff-format-ogg` drops it and the packets running through it and
    // reads on from the next page, the way FFmpeg does, as SoundCraft reads it
    // (Remade-With-Rust/remade_ffmpeg_rs#58, #59), so such a file goes to `decode_rff`. A page cut
    // short by the end of the file is left out by both, as by FFmpeg.
    if file.warnings.iter().any(|w| w.starts_with("bad CRC")) {
        return None;
    }
    let mut dec = match PacketDecoder::vorbis(&stream.headers, 0, 0) {
        Ok(d) => d,
        Err(e) => return Some(Err(e)),
    };
    let mut sink = Sink::new();
    sink.expect(stream.last_granule.and_then(|g| u64::try_from(g).ok()), b.len());
    for (i, p) in stream.packets.iter().enumerate() {
        let Ok(data) = file.read_packet(b, s, i) else { break };
        // As FFmpeg's Ogg reader (and rff-format-ogg) marks them: the packet completing a page
        // carries the page's granule position, and the one completing the end-of-stream page
        // ends the stream, which is where the decoder trims the encoder's end padding.
        let mut packet = rff_core::Packet::from_data(0, data);
        packet.end_position = p.granule;
        packet.flags.end_of_stream = p.eos && p.granule.is_some();
        dec.decode_packet(&packet, &mut sink);
    }
    Some(sink.finish())
}

/// The `DiscardPadding` (nanoseconds) of the Matroska block element at `at`, if it is a
/// BlockGroup that has one.
fn mkv_discard_padding(b: &[u8], at: u64) -> Option<i64> {
    const BLOCK_GROUP: u64 = 0xA0;
    const DISCARD_PADDING: u64 = 0x75A2;
    let at = usize::try_from(at).ok()?;
    let (id, size, body) = ebml_element(b, at)?;
    if id != BLOCK_GROUP {
        return None;
    }
    let end = usize::try_from(size).ok().and_then(|n| body.checked_add(n))?.min(b.len());
    let mut pos = body;
    while pos < end {
        let (id, size, child) = ebml_element(b, pos)?;
        let child_end = usize::try_from(size).ok().and_then(|n| child.checked_add(n)).filter(|&e| e <= end)?;
        if id == DISCARD_PADDING {
            return Some(ebml_int(b.get(child..child_end)?));
        }
        pos = child_end;
    }
    None
}

/// The EBML element at `pos`: its ID, its size (`u64::MAX` when unknown) and where its body starts.
fn ebml_element(b: &[u8], pos: usize) -> Option<(u64, u64, usize)> {
    let (id, n) = ebml_vint(b, pos, true)?;
    let (size, m) = ebml_vint(b, pos.checked_add(n)?, false)?;
    Some((id, size, pos + n + m))
}

/// An EBML variable-length integer at `pos` and its length: an ID keeps its length marker, a size
/// doesn't, and a size of all ones (unknown) reads as `u64::MAX`.
fn ebml_vint(b: &[u8], pos: usize, id: bool) -> Option<(u64, usize)> {
    let first = *b.get(pos)?;
    let len = first.leading_zeros() as usize + 1;
    let bytes = b.get(pos..pos.checked_add(len)?).filter(|_| len <= 8)?;
    let raw = bytes.iter().fold(0u64, |v, &x| v << 8 | u64::from(x));
    if id {
        return Some((raw, len));
    }
    let marker = 1u64 << (7 * len);
    let value = raw & (marker - 1);
    Some((if value == marker - 1 { u64::MAX } else { value }, len))
}

/// A big-endian signed EBML integer body (0 for an empty one).
fn ebml_int(b: &[u8]) -> i64 {
    let n = b.len().min(8);
    if n == 0 {
        return 0;
    }
    let raw = b.iter().take(n).fold(0u64, |v, &x| v << 8 | u64::from(x));
    let shift = 64 - 8 * n as u32;
    ((raw << shift) as i64) >> shift
}

/// Nanoseconds to frames at `rate`, rounded to the nearest (FFmpeg's `av_rescale_q`).
fn ns_to_frames(ns: i64, rate: u32) -> u64 {
    let frames = (i128::from(ns) * i128::from(rate) + 500_000_000) / 1_000_000_000;
    u64::try_from(frames).unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------
// WAV

/// A WAV file laid out as symphonia reads it.
enum Wav {
    Pcm(WavPcm),
    Ima(WavIma),
}

struct WavPcm {
    rate: u32,
    channels: u16,
    block_align: u16,
    /// Where the data chunk starts and what its header says it holds.
    data_start: usize,
    data_len: u64,
}

struct WavIma {
    rate: u32,
    channels: u16,
    block_align: u16,
    frames_per_block: u16,
    data_start: usize,
    data_len: u64,
}

/// Walk the RIFF chunks as symphonia does and describe the file, or `None` for anything the house
/// readers don't take (other codecs, extended layouts, or a header symphonia would refuse, so that
/// it reports the error as before).
fn wav_layout(b: &[u8]) -> Option<Wav> {
    let riff_len = le_u32(b, 4)?;
    let mut consumed: u32 = 4; // "WAVE"
    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16, u16, usize, u32)> = None;
    loop {
        if consumed & 1 == 1 {
            pos += 1;
            consumed += 1;
        }
        if consumed.checked_add(8)? > riff_len {
            return None;
        }
        let tag = b.get(pos..pos + 4)?;
        let len = le_u32(b, pos + 4)?;
        consumed += 8;
        pos += 8;
        if riff_len - consumed < len && !(riff_len == len && len == u32::MAX) {
            return None;
        }
        consumed = consumed.saturating_add(len);
        match tag {
            b"fmt " => {
                if len < 16 {
                    return None;
                }
                let tag = le_u16(b, pos)?;
                fmt = Some((tag, le_u16(b, pos + 2)?, le_u32(b, pos + 4)?, le_u16(b, pos + 12)?, le_u16(b, pos + 14)?, pos, len));
            }
            b"data" => {
                let (tag, channels, rate, block_align, bits, at, fmt_len) = fmt?;
                if channels == 0 || channels > 8 || block_align == 0 || rate == 0 {
                    return None;
                }
                let (data_start, data_len) = (pos, u64::from(len));
                let bytes = usize::from(bits / 8);
                let pcm = |ok: bool| -> Option<Wav> {
                    (ok && usize::from(block_align) == bytes * usize::from(channels)).then_some(Wav::Pcm(WavPcm {
                        rate,
                        channels,
                        block_align,
                        data_start,
                        data_len,
                    }))
                };
                return match tag {
                    1 => pcm(matches!(fmt_len, 16 | 18) && matches!(bits, 8 | 16 | 24)),
                    3 => pcm(matches!(fmt_len, 16 | 18) && bits == 32),
                    0xFFFE => {
                        // WAVE_FORMAT_EXTENSIBLE: valid bits, channel mask, then the sub-format GUID.
                        if fmt_len < 40 || le_u16(b, at + 16)? != 22 || le_u16(b, at + 18)? != bits {
                            return None;
                        }
                        let mask = le_u32(b, at + 20)?;
                        if mask.count_ones() != u32::from(channels) {
                            return None;
                        }
                        const GUID_TAIL: [u8; 14] = [0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71];
                        if b.get(at + 26..at + 40)? != GUID_TAIL {
                            return None;
                        }
                        match le_u16(b, at + 24)? {
                            1 => pcm(matches!(bits, 8 | 16 | 24)),
                            3 => pcm(bits == 32),
                            _ => None,
                        }
                    }
                    0x11 => {
                        // IMA ADPCM, 4 bits per sample: symphonia derives the block's frames from
                        // its size, rusty_esp_audio-core reads them from the header; take files
                        // where the two agree.
                        if bits != 4 || channels > 2 || fmt_len < 20 {
                            return None;
                        }
                        let fpb = (usize::from(block_align).checked_sub(4 * usize::from(channels))? * 8) / (4 * usize::from(channels)) + 1;
                        let declared = le_u16(b, at + 18)?;
                        (usize::from(declared) == fpb).then_some(Wav::Ima(WavIma {
                            rate,
                            channels,
                            block_align,
                            frames_per_block: declared,
                            data_start,
                            data_len,
                        }))
                    }
                    _ => None,
                };
            }
            // symphonia parses INFO lists and skips the rest; a `fact` only matters for compressed
            // data, which takes the frame count from the data chunk anyway.
            _ => {}
        }
        pos = pos.checked_add(usize::try_from(len).ok()?)?;
    }
}

/// How many blocks of `block` bytes symphonia reads from a data chunk of `data_len` bytes at
/// `start` in a file of `file_len` bytes: the whole blocks of the chunk that are in the file.
fn wav_blocks_read(start: usize, data_len: u64, block: u64, file_len: usize) -> u64 {
    data_len.min(file_len.saturating_sub(start) as u64) / block
}

/// A reader over shared media bytes, for the `rff` demuxer.
struct SharedBytes(crate::Bytes);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

fn decode_pcm_wav(bytes: &crate::Bytes, w: &WavPcm) -> Result<Pcm, String> {
    use rff_codec::CodecParams;
    use rff_core::{CodecId, Error as RffError, Frame, SampleFormat};
    let frames = wav_blocks_read(w.data_start, w.data_len, u64::from(w.block_align), bytes.len());
    let mut formats = rff_format::FormatRegistry::new();
    rff_format_wav::register(&mut formats);
    let mut codecs = rff_codec::CodecRegistry::new();
    rff_codec_pcm::register(&mut codecs);
    let input = Box::new(Cursor::new(SharedBytes(Arc::clone(bytes))));
    let mut demux = formats.open_demuxer("wav", input).map_err(|e| e.to_string())?;
    let stream = demux.read_header().map_err(|e| e.to_string())?.into_iter().next().ok_or("wav: no stream")?;
    if stream.codec_id != CodecId::Pcm || stream.channels != w.channels || stream.sample_rate != w.rate {
        return Err("wav: the demuxer read another layout".into());
    }
    let mut dec = codecs.find_decoder(CodecId::Pcm).map_err(|e| e.to_string())?;
    dec.configure(&CodecParams {
        codec_id: CodecId::Pcm,
        sample_rate: stream.sample_rate,
        channels: stream.channels,
        sample_format: stream.sample_format,
        ..Default::default()
    })
    .map_err(|e| e.to_string())?;
    let ch = usize::from(w.channels);
    let want = usize::try_from(frames).map_err(|_| "wav: too long".to_string())?.saturating_mul(ch);
    let mut out: Vec<f32> = Vec::with_capacity(want.min(bytes.len()));
    while out.len() < want {
        let packet = match demux.read_packet() {
            Ok(p) => p,
            Err(RffError::Eof) => break,
            Err(e) if out.is_empty() => return Err(e.to_string()),
            Err(e) => {
                log::debug!("wav: stopping after a demux error: {e}");
                break;
            }
        };
        if let Err(e) = dec.send_packet(&packet) {
            log::debug!("wav: damaged packet: {e}");
            continue;
        }
        while let Ok(Frame::Audio(af)) = dec.receive_frame() {
            let Some(plane) = af.planes.first() else { continue };
            let left = want - out.len();
            match af.format {
                SampleFormat::S16 => out.extend(plane.as_chunks::<2>().0.iter().take(left).map(|&x| f32::from(i16::from_le_bytes(x)) / 32_768.0)),
                SampleFormat::F32 => out.extend(plane.as_chunks::<4>().0.iter().take(left).map(|&x| f32::from_le_bytes(x))),
                other => return Err(format!("wav: {} samples", other.name())),
            }
        }
    }
    // Whole frames only.
    out.truncate(out.len() / ch * ch);
    if out.is_empty() {
        // symphonia decoded nothing either and reported it; let it.
        return Err("no audio could be decoded".into());
    }
    Ok(Pcm { rate: w.rate, channels: w.channels, samples: out })
}

fn decode_ima(b: &[u8], w: &WavIma) -> Result<Pcm, String> {
    use rusty_esp_audio_core::codec::adpcm_ima;
    let blocks = wav_blocks_read(w.data_start, w.data_len, u64::from(w.block_align), b.len());
    let channels = u8::try_from(w.channels).map_err(|_| "IMA ADPCM: too many channels".to_string())?;
    let mut dec = adpcm_ima::Decoder::new(channels, usize::from(w.frames_per_block)).map_err(|e| format!("IMA ADPCM: {e:?}"))?;
    let block = usize::from(w.block_align);
    let mut sink = Sink::new();
    sink.expect(Some(blocks.saturating_mul(u64::from(w.frames_per_block))), b.len());
    let mut pcm = vec![0u8; dec.pcm_bytes_per_block()];
    let mut samples = Vec::with_capacity(pcm.len() / 2);
    let data = b.get(w.data_start..).unwrap_or_default();
    for chunk in data.chunks_exact(block).take(usize::try_from(blocks).unwrap_or(usize::MAX)) {
        match dec.decode_block(chunk, &mut pcm) {
            Ok(n) => {
                samples.clear();
                samples.extend(pcm.get(..n).unwrap_or_default().as_chunks::<2>().0.iter().map(|&x| f32::from(i16::from_le_bytes(x)) / 32_768.0));
                sink.interleaved(&samples, usize::from(w.channels), w.rate);
            }
            Err(e) => sink.packet_error(format!("IMA ADPCM: {e:?}")),
        }
    }
    sink.finish()
}

// ---------------------------------------------------------------------------------------------
// The rff readers: what the readers above don't take, and files they fail on

/// Why [`decode_rff`] gave no audio.
pub(crate) enum Refusal {
    /// Not a format or codec these readers know.
    Unsupported(String),
    /// A known format that is damaged beyond reading.
    Corrupt(String),
    /// A container without an audio track (a video's, say).
    NoTrack,
}

fn refusal(e: rff_core::Error) -> Refusal {
    use rff_core::Error as E;
    match e {
        E::Unsupported(m) => Refusal::Unsupported(m),
        E::Unimplemented(m) => Refusal::Unsupported(m.into()),
        E::DecoderNotFound(id) => Refusal::Unsupported(format!("{id:?} audio")),
        E::DemuxerNotFound(name) => Refusal::Unsupported(name),
        other => Refusal::Corrupt(other.to_string()),
    }
}

/// The rff demuxer for a file, from its first bytes; `None` for raw streams (and anything else).
fn rff_container(b: &[u8]) -> Option<&'static str> {
    let wave = matches!(b.get(..4), Some(b"RIFF" | b"RF64" | b"BW64")) && b.get(8..12) == Some(b"WAVE");
    let aiff = b.get(..4) == Some(b"FORM") && matches!(b.get(8..12), Some(b"AIFF" | b"AIFC"));
    Some(match () {
        _ if b.starts_with(b"OggS") => "ogg",
        _ if matches!(b.get(4..8), Some(b"ftyp" | b"moov")) => "mp4",
        _ if b.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) => "matroska",
        _ if wave => "wav",
        _ if aiff => "aiff",
        _ if b.starts_with(b"caff") => "caf",
        _ => return None,
    })
}

/// The first audio stream of `bytes` in the rff demuxer `name`, the demuxer positioned after the
/// header.
fn rff_open(bytes: &crate::Bytes, name: &str) -> Result<(Box<dyn rff_format::Demuxer>, rff_format::Stream), Refusal> {
    let mut formats = rff_format::FormatRegistry::new();
    rff_format_mp4::register(&mut formats);
    rff_format_mkv::register(&mut formats);
    rff_format_ogg::register(&mut formats);
    rff_format_wav::register(&mut formats);
    rff_format_aiff::register(&mut formats);
    rff_format_caf::register(&mut formats);
    let input = Box::new(Cursor::new(SharedBytes(Arc::clone(bytes))));
    let mut demux = if name == "mp4" { formats.open_demuxer_seekable(name, input) } else { formats.open_demuxer(name, input) }.map_err(refusal)?;
    let stream = demux
        .read_header()
        .map_err(refusal)?
        .into_iter()
        .find(|s| s.media_type == rff_core::MediaType::Audio && s.codec_id != rff_core::CodecId::None)
        .ok_or(Refusal::NoTrack)?;
    Ok((demux, stream))
}

/// The house decoder for an rff stream: rusty_mp3, rusty_aac, rusty_flac, or the codec registry.
fn rff_decoder(stream: &rff_format::Stream) -> Result<PacketDecoder, Refusal> {
    use rff_core::CodecId;
    Ok(match stream.codec_id {
        // MP4 labels Layer I/II under its MP3 object types; rusty_mp3 takes every layer.
        CodecId::Mp3 | CodecId::Mp2 | CodecId::Mp1 => PacketDecoder::Mp3(Box::default()),
        CodecId::Aac => PacketDecoder::Aac(Box::new(rusty_aac::AacDecoder::with_config_bytes(&stream.extradata).map_err(|e| Refusal::Corrupt(format!("aac: {e}")))?)),
        CodecId::Flac => PacketDecoder::flac(&stream.extradata).ok_or_else(|| Refusal::Corrupt("flac: no STREAMINFO".into()))?,
        // Opus is deckcraft-opus's (`audio::decode`).
        CodecId::Opus => return Err(Refusal::Unsupported("Opus here".into())),
        id => {
            let mut codecs = rff_codec::CodecRegistry::new();
            rff_codec_pcm::register(&mut codecs);
            rff_codec_alac::register(&mut codecs);
            rff_codec_vorbis::register(&mut codecs);
            let mut dec = codecs.find_decoder(id).map_err(refusal)?;
            let params = rff_codec::CodecParams {
                codec_id: id,
                sample_rate: stream.sample_rate,
                channels: stream.channels,
                sample_format: stream.sample_format,
                extradata: stream.extradata.clone(),
                ..Default::default()
            };
            dec.configure(&params).map_err(refusal)?;
            PacketDecoder::Registry(dec)
        }
    })
}

/// Decode the first audio track of a container with the rff demuxers and the house decoders. No
/// MP4 edit list, Matroska CodecDelay or CAF `pakt` trim is applied (symphonia applied none); FLAC
/// in Ogg ends at the stream's final granule position. Damaged packets are skipped; a demux error
/// ends the audio, and is the answer only when nothing decoded.
pub(crate) fn decode_rff(bytes: &crate::Bytes) -> Result<Pcm, Refusal> {
    catch_unwind(AssertUnwindSafe(|| {
        let b: &[u8] = bytes;
        let name = rff_container(b).ok_or_else(|| Refusal::Unsupported("this audio format".into()))?;
        if name == "caf"
            && let Some((start, end)) = caf_mpeg_data(b)
        {
            return decode_mpeg_frames(b.get(start..end).unwrap_or_default());
        }
        let compat = if name == "aiff" { aiff_compat(b).map(Arc::new) } else { None };
        let (mut demux, stream) = rff_open(compat.as_ref().unwrap_or(bytes), name)?;
        let mut dec = rff_decoder(&stream)?;
        let mut sink = Sink::new();
        if name == "ogg" && stream.codec_id == rff_core::CodecId::Flac {
            sink.room = ogg_end_granule(b);
        }
        sink.expect(stream.duration.and_then(|d| u64::try_from(d).ok()).filter(|_| name == "caf"), b.len());
        loop {
            match demux.read_packet() {
                Ok(p) if p.stream_index == stream.index => dec.decode_packet(&p, &mut sink),
                Ok(_) => {}
                Err(rff_core::Error::Eof) => break,
                Err(e) if sink.rate == 0 && sink.errors == 0 => return Err(refusal(e)),
                Err(e) => {
                    log::debug!("audio demux: stopping after {e}");
                    break;
                }
            }
        }
        dec.flush(&mut sink);
        sink.finish().map_err(Refusal::Corrupt)
    }))
    .unwrap_or_else(|_| Err(Refusal::Corrupt("the audio could not be read".into())))
}

/// The granule position of the last page of an Ogg file's first stream, if it carries the
/// end-of-stream flag.
fn ogg_end_granule(b: &[u8]) -> Option<u64> {
    let (mut pos, mut serial, mut last) = (0usize, None, None);
    while let Some(page) = b.get(pos..).filter(|p| p.starts_with(b"OggS")) {
        let segments = usize::from(*page.get(26)?);
        let lacing = page.get(27..27 + segments)?;
        let len = 27 + segments + lacing.iter().map(|&l| usize::from(l)).sum::<usize>();
        let (flags, granule) = (*page.get(5)?, u64::from_le_bytes(page.get(6..14)?.try_into().ok()?));
        let id = le_u32(page, 14)?;
        if *serial.get_or_insert(id) == id && granule != u64::MAX {
            last = Some((granule, flags & 4 != 0));
        }
        pos += len;
    }
    last.filter(|&(_, eos)| eos).map(|(g, _)| g)
}

/// MPEG audio frames back to back (a CAF data chunk), decoded whole with rusty_mp3, untrimmed, as
/// symphonia read MPEG audio in CAF (`rff-format-caf` doesn't read it).
fn decode_mpeg_frames(s: &[u8]) -> Result<Pcm, Refusal> {
    let mut sink = Sink::new();
    let mut dec = rusty_mp3::Mp3Decoder::new();
    for chunk in s.chunks(64 * 1024) {
        dec.push(chunk);
        drain_mp3(&mut dec, &mut sink);
    }
    dec.flush();
    drain_mp3(&mut dec, &mut sink);
    sink.finish().map_err(Refusal::Corrupt)
}

/// The audio bytes of a CAF whose `desc` names MPEG audio (`.mp1`, `.mp2`, `.mp3`): the `data`
/// chunk after its edit count, to the chunk's end (or the file's, for a size of -1).
fn caf_mpeg_data(b: &[u8]) -> Option<(usize, usize)> {
    if b.get(8..12) != Some(b"desc") || !matches!(b.get(28..32), Some(b".mp1" | b".mp2" | b".mp3")) {
        return None;
    }
    let mut pos = 8usize;
    while let (Some(kind), Some(size)) = (b.get(pos..pos + 4), b.get(pos + 4..pos + 12).map(|s| u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))) {
        let body = pos + 12;
        if kind == b"data" {
            let start = body.checked_add(4)?.min(b.len());
            let end = if size == u64::MAX { b.len() } else { usize::try_from(size).ok().and_then(|n| body.checked_add(n)).map_or(b.len(), |e| e.min(b.len())) };
            return Some((start, end.max(start)));
        }
        pos = usize::try_from(size).ok().and_then(|n| body.checked_add(n))?;
    }
    None
}

/// An AIFF-C whose compression type `rff-format-aiff` takes under another spelling, with that
/// spelling: `none` and the upper-case forms symphonia accepted (`TWOS`, `SOWT`, `RAW `, `IN24`,
/// `IN32`), and `23ni` (32-bit little-endian), which is `sowt` at 32 bits. `None` when the file
/// needs nothing.
fn aiff_compat(b: &[u8]) -> Option<Vec<u8>> {
    if b.get(8..12) != Some(b"AIFC") {
        return None;
    }
    let mut pos = 12usize;
    while let (Some(kind), Some(len)) = (b.get(pos..pos + 4), be_u32(b, pos + 4)) {
        if kind == b"COMM" {
            // channels (2), frames (4), sample size (2), rate (10), then the compression type.
            let at = pos + 8 + 18;
            let tag: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
            let bits = be_u16(b, pos + 8 + 6)?;
            let to: &[u8; 4] = match &tag {
                b"none" => b"NONE",
                b"TWOS" => b"twos",
                b"SOWT" => b"sowt",
                b"RAW " => b"raw ",
                b"IN24" => b"in24",
                b"IN32" => b"in32",
                b"23ni" | b"23NI" if bits == 32 => b"sowt",
                _ => return None,
            };
            let mut out = b.to_vec();
            out.get_mut(at..at + 4)?.copy_from_slice(to);
            return Some(out);
        }
        let len = usize::try_from(len).ok()?;
        pos = pos.checked_add(8 + len + (len & 1))?;
    }
    None
}

/// The codec name symphonia gave a stream (what `probe::codec_label` maps).
fn rff_codec_name(id: rff_core::CodecId) -> &'static str {
    use rff_core::CodecId;
    match id {
        CodecId::Mp3 => "mp3",
        CodecId::Mp2 => "mp2",
        CodecId::Mp1 => "mp1",
        CodecId::Aac => "aac",
        CodecId::Flac => "flac",
        CodecId::Alac => "alac",
        CodecId::Vorbis => "vorbis",
        CodecId::Opus => "opus",
        CodecId::Pcm => "pcm",
        CodecId::PcmAlaw => "pcm_alaw",
        CodecId::PcmMulaw => "pcm_mulaw",
        CodecId::AdpcmMs => "adpcm_ms",
        CodecId::AdpcmImaWav => "adpcm_ima_wav",
        CodecId::AdpcmImaQt => "adpcm_ima_qt",
        _ => "unknown",
    }
}

/// [`probe`] for what the house readers don't describe: the rff demuxer's header. The length is
/// given only where the header states it in sample frames (a CAF packet table).
pub(crate) fn probe_rff(bytes: &crate::Bytes) -> Option<ProbeInfo> {
    catch_unwind(AssertUnwindSafe(|| {
        let name = rff_container(bytes)?;
        if name == "caf"
            && let Some((start, end)) = caf_mpeg_data(bytes)
        {
            let s = bytes.get(start..end)?;
            let h = (0..s.len().min(1 << 20)).find_map(|p| mpeg_header(s.get(p..)?))?;
            let name = match h.layer {
                1 => "mp1",
                2 => "mp2",
                _ => "mp3",
            };
            return Some((name.to_string(), h.sample_rate, h.channels, None));
        }
        let compat = if name == "aiff" { aiff_compat(bytes).map(Arc::new) } else { None };
        let (_, s) = rff_open(compat.as_ref().unwrap_or(bytes), name).ok()?;
        let rate = if s.codec_id == rff_core::CodecId::Opus { 48_000 } else { s.sample_rate };
        let frames = s.duration.filter(|_| s.time_base.num == 1 && u32::try_from(s.time_base.den).ok() == Some(rate)).and_then(|d| u64::try_from(d).ok());
        Some((rff_codec_name(s.codec_id).to_string(), rate, s.channels, frames))
    }))
    .ok()
    .flatten()
}

// ---------------------------------------------------------------------------------------------

fn be_u32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at.checked_add(4)?).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be_u16(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at.checked_add(2)?).map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn le_u32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at.checked_add(4)?).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn le_u16(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at.checked_add(2)?).map(|s| u16::from_le_bytes([s[0], s[1]]))
}
