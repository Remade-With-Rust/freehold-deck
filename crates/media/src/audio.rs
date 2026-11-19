//! Audio decoding to interleaved f32 PCM.
//!
//! Opus (Ogg, WebM / Matroska) uses our own decoder. Everything else uses the Remade With Rust
//! decoders (`house`): MP3, AAC (ADTS, M4A / MP4 / MOV, Matroska), FLAC, Vorbis (Ogg, Matroska),
//! PCM WAV and IMA ADPCM WAV through our own readers, and the rest — ALAC, AIFF, CAF, MP1/MP2,
//! FLAC in Ogg, MS ADPCM, G.711 and the other WAV layouts, PCM in MP4 / Matroska — and any file
//! a first reader fails on through the rff readers (`house::decode_rff`).

use crate::{Bytes, Container, MediaError, Result};

/// Decoded audio: interleaved f32 samples in −1..1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pcm {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

const MAX_PCM_SAMPLES: usize = 64 * 1024 * 1024;

impl Pcm {
    /// Sample frames (samples per channel).
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.rate.max(1) as f64
    }
    /// Sample `frame` of channel `ch` (0 past the end).
    pub fn at(&self, frame: usize, ch: usize) -> f32 {
        let c = self.channels.max(1) as usize;
        self.samples.get(frame * c + ch.min(c - 1)).copied().unwrap_or(0.0)
    }
    /// Root-mean-square level over all samples.
    pub fn rms(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        (self.samples.iter().map(|s| s * s).sum::<f32>() / self.samples.len() as f32).sqrt()
    }

    fn push_planar(planes: &[Vec<f32>], out: &mut Vec<f32>) {
        let n = planes.iter().map(Vec::len).min().unwrap_or(0);
        let remaining = MAX_PCM_SAMPLES.saturating_sub(out.len());
        let to_push = n.min(remaining / planes.len().max(1));
        out.reserve(to_push * planes.len());
        for i in 0..to_push {
            for p in planes {
                out.push(p[i]);
            }
        }
    }
}

/// Decode the audio of `bytes` (an audio file, or the audio track of a video) to PCM.
pub fn decode(bytes: &Bytes) -> Result<Pcm> {
    match Container::sniff(bytes) {
        Container::Asf => Err(MediaError::Unsupported("Windows Media Audio (WMA)".into())),
        Container::Ogg => match decode_ogg_opus(bytes) {
            Some(r) => r,
            None => house(bytes),
        },
        Container::Matroska => match decode_mkv_opus(bytes) {
            Some(r) => r,
            None => house(bytes),
        },
        Container::Mp4 if !crate::mp4guard::tables_fit(bytes) => Err(MediaError::Corrupt("the MP4's sample tables do not fit the file".into())),
        _ => house(bytes),
    }
}

/// Our own readers for the formats they take; the rff readers for the rest, and for a file our
/// readers fail on.
fn house(bytes: &Bytes) -> Result<Pcm> {
    match crate::house::decode(bytes) {
        Some(Ok(pcm)) => Ok(pcm),
        Some(Err(e)) => {
            log::debug!("house audio decoder: {e}; trying the rff readers");
            match crate::house::decode_rff(bytes) {
                Ok(pcm) => Ok(pcm),
                // The first reader's error says more about the file than "not a container".
                Err(crate::house::Refusal::Unsupported(_)) => Err(MediaError::Corrupt(e)),
                Err(r) => Err(refused(r)),
            }
        }
        None => crate::house::decode_rff(bytes).map_err(refused),
    }
}

fn refused(r: crate::house::Refusal) -> MediaError {
    match r {
        crate::house::Refusal::Unsupported(what) => MediaError::Unsupported(what),
        crate::house::Refusal::Corrupt(why) => MediaError::Corrupt(why),
        crate::house::Refusal::NoTrack => MediaError::Missing("audio track we can decode"),
    }
}

/// Ogg Opus with our decoder; `None` when the file holds no Opus stream.
fn decode_ogg_opus(bytes: &Bytes) -> Option<Result<Pcm>> {
    let src: &[u8] = bytes;
    let file = deckcraft_ogg::open(src).ok()?;
    let s = file.stream_of(deckcraft_ogg::Codec::Opus)?;
    let stream = file.streams.get(s)?;
    Some((|| {
        let head = stream.headers.first().ok_or(MediaError::Corrupt("Opus header missing".into()))?;
        let mut dec = deckcraft_opus::Decoder::new(head).map_err(|e| MediaError::Corrupt(e.to_string()))?;
        dec.set_trim_pre_skip(true);
        let channels = dec.channels() as u16;
        let timing = deckcraft_ogg::OpusTiming::of(stream, dec.pre_skip() as u32).map_err(|e| MediaError::Corrupt(e.to_string()))?;
        let mut out = Vec::new();
        for i in 0..stream.packets.len() {
            if MAX_PCM_SAMPLES.saturating_sub(out.len()) < channels.max(1) as usize {
                break;
            }
            let Ok(p) = file.read_packet(src, s, i) else { continue };
            if p.is_empty() {
                continue;
            }
            match dec.decode(Some(&p)) {
                Ok(planes) => Pcm::push_planar(&planes, &mut out),
                Err(e) => log::debug!("opus packet {i}: {e}"),
            }
        }
        // End trimming (RFC 7845 §4.5).
        let total = timing.total.max(0) as usize * channels.max(1) as usize;
        if total > 0 && total < out.len() {
            out.truncate(total);
        }
        Ok(Pcm { rate: 48_000, channels, samples: out })
    })())
}

/// WebM / Matroska Opus with our decoder; `None` when there is no Opus track.
fn decode_mkv_opus(bytes: &Bytes) -> Option<Result<Pcm>> {
    let src: &[u8] = bytes;
    let file = deckcraft_matroska::open(src).ok()?;
    let (ti, head) = file.tracks.iter().enumerate().find_map(|(i, t)| match &t.codec {
        deckcraft_matroska::Codec::Opus { head } => Some((i, head.clone())),
        _ => None,
    })?;
    Some((|| {
        let mut dec = deckcraft_opus::Decoder::new(&head).map_err(|e| MediaError::Corrupt(e.to_string()))?;
        dec.set_trim_pre_skip(true);
        let channels = dec.channels() as u16;
        let mut out = Vec::new();
        let n = file.tracks.get(ti).map(|t| t.samples.len()).unwrap_or(0);
        for i in 0..n {
            if MAX_PCM_SAMPLES.saturating_sub(out.len()) < channels.max(1) as usize {
                break;
            }
            let Ok(p) = file.read_sample(src, ti, i) else { continue };
            if p.is_empty() {
                continue;
            }
            match dec.decode(Some(&p)) {
                Ok(planes) => Pcm::push_planar(&planes, &mut out),
                Err(e) => log::debug!("opus packet {i}: {e}"),
            }
        }
        Ok(Pcm { rate: 48_000, channels, samples: out })
    })())
}

/// Codec, sample rate, channels and frame count from the container's header (no decoding): read
/// by our own readers for the formats they decode, by the rff demuxers for the rest.
pub(crate) fn probe_header(bytes: &Bytes, _ext: &str) -> Option<(String, u32, u16, Option<u64>)> {
    crate::house::probe(bytes).or_else(|| crate::house::probe_rff(bytes))
}

/// Interleaved PCM resampled (linear) to `rate`.
pub fn resample(pcm: &Pcm, rate: u32) -> Pcm {
    if pcm.rate == rate || pcm.rate == 0 || rate == 0 {
        return pcm.clone();
    }
    let c = pcm.channels.max(1) as usize;
    let n_in = pcm.frames();
    let n_out = (n_in as u64 * rate as u64 / pcm.rate as u64) as usize;
    let step = pcm.rate as f64 / rate as f64;
    let mut out = Vec::with_capacity(n_out * c);
    for i in 0..n_out {
        let x = i as f64 * step;
        let k = x as usize;
        let f = (x - k as f64) as f32;
        for ch in 0..c {
            let a = pcm.at(k, ch);
            let b = if k + 1 < n_in { pcm.at(k + 1, ch) } else { a };
            out.push(a + (b - a) * f);
        }
    }
    Pcm { rate, channels: pcm.channels, samples: out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_keeps_duration_and_shape() {
        let pcm = Pcm { rate: 100, channels: 1, samples: (0..100).map(|i| i as f32 / 100.0).collect() };
        let r = resample(&pcm, 200);
        assert_eq!(r.frames(), 200);
        assert!((r.duration() - 1.0).abs() < 1e-9);
        assert!((r.at(101, 0) - 0.505).abs() < 1e-3);
    }

    #[test]
    fn wma_is_reported_unsupported() {
        let mut b = crate::ASF_HEADER.to_vec();
        b.extend_from_slice(&[0; 64]);
        assert!(matches!(decode(&std::sync::Arc::new(b)), Err(MediaError::Unsupported(_))));
    }
}
