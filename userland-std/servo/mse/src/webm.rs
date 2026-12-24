//! WebM (<https://www.w3.org/TR/mse-byte-stream-format-webm/>). Segments and
//! clusters are entered, not measured, so that ones of unknown size are
//! fine; the other elements are read whole or left out.

use std::sync::Arc;

use crate::mp4::opus_head;
use crate::{Desc, Frame, Item, Kind, Parser, be};

const LARGEST_ELEMENT: u64 = 64 << 20;

struct Track {
    number: u64,
    desc: Arc<Desc>,
    /// Microseconds of a frame, 0 when not told.
    duration: i64,
    /// CodecDelay.
    delay: i64,
    /// The last frame, whose duration is known only when the next comes.
    held: Option<Frame>,
    last: i64,
}

pub struct WebM {
    data: Vec<u8>,
    at: u64,
    /// Bytes to leave out.
    skip: u64,
    /// Nanoseconds of a tick.
    scale: u64,
    duration: Option<f64>,
    tracks: Vec<Track>,
    cluster: Option<i64>,
    /// Where the cluster ends, if it says so.
    cluster_end: u64,
}

impl Default for WebM {
    fn default() -> WebM {
        WebM { data: Vec::new(), at: 0, skip: 0, scale: 1_000_000, duration: None, tracks: Vec::new(), cluster: None, cluster_end: u64::MAX }
    }
}

/// An element's number and size (`None`: not known), and the header's size.
fn header(d: &[u8]) -> Result<Option<(u32, Option<u64>, usize)>, String> {
    let Some(&first) = d.first() else { return Ok(None) };
    let n = first.leading_zeros() as usize + 1;
    if n > 4 {
        return Err("not a WebM element".into());
    }
    let (Some(id), Some(&s)) = (be(d, 0, n), d.get(n)) else { return Ok(None) };
    let m = s.leading_zeros() as usize + 1;
    if m > 8 {
        return Err("an element without a size".into());
    }
    let Some(size) = be(d, n, m) else { return Ok(None) };
    let mask = (1u64 << (7 * m)) - 1;
    let size = size & mask;
    Ok(Some((id as u32, (size != mask).then_some(size), n + m)))
}

fn elements(data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let (id, size, h) = header(rest).ok()??;
        let end = h.checked_add(size? as usize)?;
        let body = rest.get(h..end)?;
        rest = &rest[end..];
        Some((id, body))
    })
}

fn number(d: &[u8]) -> u64 {
    be(d, 0, d.len().min(8)).unwrap_or(0)
}

fn float(d: &[u8]) -> f64 {
    match d.len() {
        4 => f32::from_bits(number(d) as u32) as f64,
        _ => f64::from_bits(number(d)),
    }
}

/// How long an Opus packet is (RFC 6716, 3.1).
fn opus_duration(d: &[u8]) -> i64 {
    let Some(&toc) = d.first() else { return 0 };
    let frame = match toc >> 3 {
        c @ 0..12 => [10_000, 20_000, 40_000, 60_000][c as usize & 3],
        c @ 12..16 => [10_000, 20_000][c as usize & 1],
        c => [2_500, 5_000, 10_000, 20_000][c as usize & 3],
    };
    let count = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => (d.get(1).copied().unwrap_or(1) & 63) as i64,
    };
    (frame * count).min(120_000)
}

impl WebM {
    fn tracks(&mut self, d: &[u8], out: &mut Vec<Item>) -> Result<(), String> {
        self.tracks.clear();
        for (_, entry) in elements(d).filter(|e| e.0 == 0xAE) {
            let mut kind = 0;
            let (mut id, mut private): (&[u8], &[u8]) = (&[], &[]);
            let (mut n, mut duration, mut delay) = (0, 0, 0);
            let (mut width, mut height, mut rate, mut channels) = (0, 0, 8000.0, 1);
            for (e, v) in elements(entry) {
                match e {
                    0xD7 => n = number(v),
                    0x83 => kind = number(v),
                    0x86 => id = v,
                    0x63A2 => private = v,
                    0x23E383 => duration = number(v) as i64 / 1000,
                    0x56AA => delay = number(v) as i64 / 1000,
                    0xE0 | 0xE1 => {
                        for (e, v) in elements(v) {
                            match e {
                                0xB0 => width = number(v) as u32,
                                0xBA => height = number(v) as u32,
                                0xB5 => rate = float(v),
                                0x9F => channels = number(v) as u32,
                                _ => {}
                            }
                        }
                    }
                    0x6D80 => return Err("encrypted or packed tracks".into()),
                    _ => {}
                }
            }
            let codec = match id {
                b"V_VP9" => "vp9",
                b"V_VP8" => "vp8",
                b"A_OPUS" => "opus",
                b"A_VORBIS" => "vorbis",
                _ => continue,
            };
            let kind = match kind {
                1 => Kind::Video,
                2 => Kind::Audio,
                _ => continue,
            };
            let mut extra = private.to_vec();
            if codec == "opus" && extra.is_empty() {
                extra = opus_head(channels as u8, 0, 48000, 0, &[0]);
            }
            if kind == Kind::Video {
                (rate, channels, extra) = (0.0, 0, Vec::new());
            }
            let desc = Desc { kind, codec, width, height, rate: rate as u32, channels, extra };
            self.tracks.push(Track { number: n, desc: Arc::new(desc), duration, delay, held: None, last: 0 });
        }
        if self.tracks.is_empty() {
            return Err("no track that can be played".into());
        }
        let duration = self.duration.map(|d| (d * self.scale as f64 / 1000.0) as i64);
        out.push(Item::Init(duration, self.tracks.iter().map(|t| (t.number, t.desc.clone())).collect()));
        Ok(())
    }

    /// A SimpleBlock, or the Block of a BlockGroup.
    fn block(&mut self, d: &[u8], key: Option<bool>, duration: Option<u64>, out: &mut Vec<Item>) -> Result<(), String> {
        let first = *d.first().ok_or("an empty block")?;
        let n = first.leading_zeros() as usize + 1;
        if n > 8 || d.len() < n + 3 {
            return Err("a damaged block".into());
        }
        let track = be(d, 0, n).unwrap() & ((1 << (7 * n)) - 1);
        let Some(t) = self.tracks.iter_mut().find(|t| t.number == track) else { return Ok(()) };
        let time = be(d, n, 2).unwrap() as u16 as i16 as i64 + self.cluster.ok_or("a block before its cluster's time")?;
        let flags = d[n + 2];
        if flags & 6 != 0 {
            return Err("laced blocks".into());
        }
        let data = &d[n + 3..];
        let pts = (time as i128 * self.scale as i128 / 1000) as i64 - t.delay;
        let known = match duration {
            Some(d) => (d as u128 * self.scale as u128 / 1000) as i64,
            None if t.desc.codec == "opus" => opus_duration(data),
            None => t.duration,
        };
        let key = key.unwrap_or(flags & 0x80 != 0) || t.desc.kind == Kind::Audio;
        let frame = Frame { pts, dts: pts, duration: known, key, data: data.into(), desc: t.desc.clone(), gop: 0 };
        if let Some(mut h) = t.held.take() {
            if frame.pts > h.pts {
                t.last = frame.pts - h.pts;
            }
            h.duration = t.last;
            out.push(Item::Frame(track, h));
        }
        match known {
            0 => t.held = Some(frame),
            _ => out.push(Item::Frame(track, frame)),
        }
        Ok(())
    }

    /// At the end of a cluster the held frames last as long as the ones
    /// before them.
    fn flush(&mut self, out: &mut Vec<Item>) {
        for t in &mut self.tracks {
            if let Some(mut h) = t.held.take() {
                h.duration = match (t.last, t.desc.kind) {
                    (0, Kind::Video) => 33_333,
                    (0, Kind::Audio) => 21_333,
                    (d, _) => d,
                };
                out.push(Item::Frame(t.number, h));
            }
        }
    }
}

impl Parser for WebM {
    fn push(&mut self, data: &[u8], out: &mut Vec<Item>) -> Result<(), String> {
        self.data.extend_from_slice(data);
        let mut done = 0;
        loop {
            let n = self.skip.min((self.data.len() - done) as u64);
            done += n as usize;
            self.skip -= n;
            if self.skip > 0 {
                break;
            }
            if self.at + done as u64 >= self.cluster_end {
                self.flush(out);
                self.cluster_end = u64::MAX;
            }
            let Some((id, size, h)) = header(&self.data[done..])? else { break };
            match id {
                0x18538067 => {
                    done += h;
                    continue;
                }
                0x1F43B675 => {
                    if self.tracks.is_empty() {
                        return Err("media before the initialization segment".into());
                    }
                    self.flush(out);
                    self.cluster = None;
                    done += h;
                    self.cluster_end = size.map_or(u64::MAX, |s| self.at + done as u64 + s);
                    continue;
                }
                _ => {}
            }
            let size = size.ok_or("an element of unknown size")?;
            if !matches!(id, 0x1549A966 | 0x1654AE6B | 0xE7 | 0xA3 | 0xA0) {
                // EBML's header, SeekHead, Cues, Tags, Void...
                if id == 0x1A45DFA3 {
                    self.flush(out);
                    self.duration = None;
                    self.scale = 1_000_000;
                }
                done += h;
                self.skip = size;
                continue;
            }
            if size > LARGEST_ELEMENT {
                return Err("an element too large".into());
            }
            let Some(body) = self.data.get(done + h..done + h + size as usize) else { break };
            let body = body.to_vec();
            done += h + size as usize;
            match id {
                0x1549A966 => {
                    for (e, v) in elements(&body) {
                        match e {
                            0x2AD7B1 => self.scale = number(v).max(1),
                            0x4489 => self.duration = Some(float(v)).filter(|d| *d > 0.0),
                            _ => {}
                        }
                    }
                }
                0x1654AE6B => self.tracks(&body, out)?,
                0xE7 => self.cluster = Some(number(&body) as i64),
                0xA3 => self.block(&body, None, None, out)?,
                _ => {
                    let get = |id| elements(&body).find(|e| e.0 == id).map(|e| e.1);
                    if let Some(b) = get(0xA1) {
                        self.block(b, Some(get(0xFB).is_none()), get(0x9B).map(number), out)?;
                    }
                }
            }
        }
        self.data.drain(..done);
        self.at += done as u64;
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<Item>) {
        self.flush(out);
    }

    fn reset(&mut self) {
        self.at += self.data.len() as u64;
        self.data.clear();
        self.skip = 0;
        self.cluster = None;
        self.cluster_end = u64::MAX;
        self.tracks.iter_mut().for_each(|t| t.held = None);
    }
}
