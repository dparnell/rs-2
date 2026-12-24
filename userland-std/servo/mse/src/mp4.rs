//! Fragmented MP4 (<https://www.w3.org/TR/mse-byte-stream-format-isobmff/>):
//! `moov` with the tracks, then `moof` + `mdat` pairs. Frames come out as
//! soon as their bytes are there, not only at the end of an `mdat`.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::{Desc, Frame, Item, Kind, Parser, be, us};

/// Boxes other than `mdat` are kept until they are whole.
const LARGEST_BOX: u64 = 64 << 20;

struct Track {
    id: u64,
    scale: u64,
    /// What the edit list adds to presentation times (in `scale`).
    shift: i64,
    desc: Arc<Desc>,
    /// `trex`: duration, size and flags of samples that do not say.
    defaults: [u32; 3],
}

struct Sample {
    offset: u64,
    size: usize,
    track: usize,
    pts: i64,
    dts: i64,
    duration: i64,
    key: bool,
}

#[derive(Default)]
pub struct Mp4 {
    data: Vec<u8>,
    /// Where `data` begins in all that was appended.
    at: u64,
    tracks: Vec<Track>,
    samples: VecDeque<Sample>,
    /// Bytes of an `mdat` still to come, or of a box to leave out.
    body: u64,
    /// A decode time for the next fragment without one.
    next: Vec<i64>,
}

/// The boxes in `data`: name and contents.
fn boxes(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let (name, header, size) = header(rest)?;
        let size = if size == 0 { rest.len() } else { usize::try_from(size).ok()? };
        let body = rest.get(header..size)?;
        rest = &rest[size..];
        Some((name, body))
    })
}

fn find<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |d, name| boxes(d).find(|b| b.0 == **name).map(|b| b.1))
}

/// Name, size of the header and of the whole (0: to the end).
fn header(d: &[u8]) -> Option<([u8; 4], usize, u64)> {
    let name = d.get(4..8)?.try_into().ok()?;
    match be(d, 0, 4)? {
        1 => Some((name, 16, be(d, 8, 8)?)),
        n => Some((name, 8, n)),
    }
}

/// A full box's version, flags and the rest.
fn full(d: &[u8]) -> Option<(u8, u32, &[u8])> {
    Some((*d.first()?, be(d, 1, 3)? as u32, d.get(4..)?))
}

/// The descriptor `tag` of an `esds` box (which has others in it).
fn descriptor(mut d: &[u8], tag: u8) -> Option<&[u8]> {
    while d.len() >= 2 {
        let t = d[0];
        let (mut n, mut i) = (0usize, 1);
        loop {
            let b = *d.get(i)?;
            n = n << 7 | (b & 0x7f) as usize;
            i += 1;
            if b & 0x80 == 0 || i > 4 {
                break;
            }
        }
        let body = &d[i..d.len().min(i + n)];
        if t == tag {
            return Some(body);
        }
        // ES_Descriptor (3) and DecoderConfigDescriptor (4): fields, then
        // more descriptors.
        let skip = match t {
            3 => {
                let flags = *body.get(2)?;
                let url = if flags & 0x40 != 0 { 1 + *body.get(3 + if flags & 0x80 != 0 { 2 } else { 0 })? as usize } else { 0 };
                3 + url + if flags & 0x80 != 0 { 2 } else { 0 } + if flags & 0x20 != 0 { 2 } else { 0 }
            }
            4 => 13,
            _ => {
                d = d.get(i + n..)?;
                continue;
            }
        };
        if let Some(found) = descriptor(body.get(skip..)?, tag) {
            return Some(found);
        }
        d = d.get(i + n..)?;
    }
    None
}

/// `dOps` as the header an Ogg file has, which FFmpeg reads.
pub(crate) fn opus_head(channels: u8, skip: u16, rate: u32, gain: u16, mapping: &[u8]) -> Vec<u8> {
    let mut h = b"OpusHead\x01".to_vec();
    h.push(channels);
    h.extend(skip.to_le_bytes());
    h.extend(rate.to_le_bytes());
    h.extend(gain.to_le_bytes());
    h.extend(mapping);
    h
}

fn sample_entry(name: [u8; 4], d: &[u8]) -> Option<Desc> {
    let video = |codec, extra: &[u8]| {
        let (width, height) = (be(d, 24, 2)? as u32, be(d, 26, 2)? as u32);
        Some(Desc { kind: Kind::Video, codec, width, height, rate: 0, channels: 0, extra: extra.to_vec() })
    };
    // (Version 1 and 2 are QuickTime's.)
    let audio = |codec, extra: Vec<u8>| {
        let (channels, rate) = (be(d, 16, 2)? as u32, be(d, 24, 2)? as u32);
        Some(Desc { kind: Kind::Audio, codec, width: 0, height: 0, rate, channels, extra })
    };
    let video_boxes = d.get(78..).unwrap_or(&[]);
    let audio_boxes = d.get(28..).unwrap_or(&[]);
    match &name {
        b"avc1" | b"avc3" => video("h264", find(video_boxes, &[b"avcC"]).unwrap_or(&[])),
        b"vp09" => video("vp9", &[]),
        b"vp08" => video("vp8", &[]),
        b"mp4a" => {
            let es = find(audio_boxes, &[b"esds"])?.get(4..)?;
            match descriptor(es, 4)?.first()? {
                0x40 | 0x66..=0x68 => audio("aac", descriptor(es, 5)?.to_vec()),
                0x69 | 0x6b => audio("mp3", Vec::new()),
                _ => None,
            }
        }
        b"Opus" => {
            let o = find(audio_boxes, &[b"dOps"])?;
            let head = opus_head(*o.get(1)?, be(o, 2, 2)? as u16, be(o, 4, 4)? as u32, be(o, 8, 2)? as u16, o.get(10..)?);
            audio("opus", head).map(|a| Desc { rate: 48000, ..a })
        }
        b"fLaC" => {
            // Metadata blocks; the first is STREAMINFO.
            let f = find(audio_boxes, &[b"dfLa"])?;
            audio("flac", f.get(8..8 + 34)?.to_vec())
        }
        _ => None,
    }
}

impl Mp4 {
    fn moov(&mut self, moov: &[u8], out: &mut Vec<Item>) -> Result<(), String> {
        let mut scale = 1000;
        let mut duration = None;
        if let Some((v, _, h)) = find(moov, &[b"mvhd"]).and_then(full) {
            let (s, d) = if v == 1 { (be(h, 16, 4), be(h, 20, 8)) } else { (be(h, 8, 4), be(h, 12, 4)) };
            scale = s.unwrap_or(1000).max(1);
            duration = d.filter(|d| *d != 0 && *d != u32::MAX as u64 && *d != u64::MAX);
        }
        let extends = find(moov, &[b"mvex"]).ok_or("the file is not fragmented (no mvex box)")?;
        if let Some((v, _, h)) = find(extends, &[b"mehd"]).and_then(full) {
            duration = be(h, 0, if v == 1 { 8 } else { 4 }).filter(|d| *d != 0).or(duration);
        }
        self.tracks.clear();
        self.samples.clear();
        for (_, t) in boxes(moov).filter(|b| b.0 == *b"trak") {
            if let Some(t) = self.trak(t, extends, scale) {
                self.tracks.push(t);
            }
        }
        if self.tracks.is_empty() {
            return Err("no track that can be played".into());
        }
        self.next = vec![0; self.tracks.len()];
        let tracks = self.tracks.iter().map(|t| (t.id, t.desc.clone())).collect();
        out.push(Item::Init(duration.map(|d| us(d as i64, scale)), tracks));
        Ok(())
    }

    fn trak(&self, trak: &[u8], extends: &[u8], movie_scale: u64) -> Option<Track> {
        let (v, _, h) = full(find(trak, &[b"tkhd"])?)?;
        let id = be(h, if v == 1 { 16 } else { 8 }, 4)?;
        let (v, _, h) = full(find(trak, &[b"mdia", b"mdhd"])?)?;
        let scale = be(h, if v == 1 { 16 } else { 8 }, 4)?.max(1);
        let entries = find(trak, &[b"mdia", b"minf", b"stbl", b"stsd"])?.get(8..)?;
        let desc = boxes(entries).find_map(|(name, body)| sample_entry(name, body))?;
        // Edits: empty ones, then the first that has media.
        let mut shift = 0;
        if let Some((v, _, h)) = find(trak, &[b"edts", b"elst"]).and_then(full) {
            let size = if v == 1 { 20 } else { 12 };
            for i in 0..be(h, 0, 4)? as usize {
                let e = h.get(4 + i * size..4 + (i + 1) * size)?;
                let (length, media) = match v {
                    1 => (be(e, 0, 8)?, be(e, 8, 8)? as i64),
                    _ => (be(e, 0, 4)?, be(e, 4, 4)? as u32 as i32 as i64),
                };
                if media >= 0 {
                    shift -= media;
                    break;
                }
                shift += (length as u128 * scale as u128 / movie_scale as u128) as i64;
            }
        }
        let trex = boxes(extends).filter(|b| b.0 == *b"trex").filter_map(|b| full(b.1)).find(|t| be(t.2, 0, 4) == Some(id));
        let defaults = trex.map_or([0; 3], |t| [8, 12, 16].map(|i| be(t.2, i, 4).unwrap_or(0) as u32));
        Some(Track { id, scale, shift, desc: Arc::new(desc), defaults })
    }

    /// `at`: where the box begins.
    fn moof(&mut self, moof: &[u8], at: u64) -> Option<()> {
        // Without an offset a run follows the one before it.
        let mut follow = at;
        for (_, traf) in boxes(moof).filter(|b| b.0 == *b"traf") {
            let (_, flags, h) = full(find(traf, &[b"tfhd"])?)?;
            let id = be(h, 0, 4)?;
            let mut i = 4;
            let mut field = |bit: u32, n: usize| {
                (flags & bit != 0).then(|| {
                    i += n;
                    be(h, i - n, n)
                })
            };
            let base = field(1, 8);
            field(2, 4);
            let [duration, size, sample_flags] = [8, 16, 32].map(|b| field(b, 4));
            let base = match base {
                Some(b) => b?,
                None if flags & 0x20000 != 0 => at,
                None => follow,
            };
            let Some(index) = self.tracks.iter().position(|t| t.id == id) else { continue };
            let t = &self.tracks[index];
            let or = |v: Option<Option<u64>>, i: usize| v.flatten().map_or(t.defaults[i], |v| v as u32);
            let (duration, size, sample_flags) = (or(duration, 0), or(size, 1), or(sample_flags, 2));
            let mut dts = match find(traf, &[b"tfdt"]).and_then(full) {
                Some((v, _, h)) => be(h, 0, if v == 1 { 8 } else { 4 })? as i64,
                None => self.next[index],
            };
            let mut place = base;
            for (_, run) in boxes(traf).filter(|b| b.0 == *b"trun") {
                let (v, flags, h) = full(run)?;
                let count = be(h, 0, 4)?;
                let mut i = 4;
                if flags & 1 != 0 {
                    place = base.checked_add_signed(be(h, i, 4)? as u32 as i32 as i64)?;
                    i += 4;
                }
                let first = if flags & 4 != 0 {
                    i += 4;
                    Some(be(h, i - 4, 4)? as u32)
                } else {
                    None
                };
                for n in 0..count {
                    let mut field = |bit: u32| {
                        if flags & bit == 0 {
                            return Some(None);
                        }
                        i += 4;
                        be(h, i - 4, 4).map(|v| Some(v as u32))
                    };
                    let duration = field(0x100)?.unwrap_or(duration) as i64;
                    let size = field(0x200)?.unwrap_or(size) as usize;
                    let own = field(0x400)?;
                    let f = if n == 0 { first.or(own) } else { own }.unwrap_or(sample_flags);
                    let offset = match field(0x800)? {
                        Some(c) if v == 0 => c as i64,
                        Some(c) => c as i32 as i64,
                        None => 0,
                    };
                    let (from, to) = (dts + t.shift, dts + t.shift + offset);
                    self.samples.push_back(Sample {
                        offset: place,
                        size,
                        track: index,
                        pts: us(to, t.scale),
                        dts: us(from, t.scale),
                        duration: us(to + duration, t.scale) - us(to, t.scale),
                        // "is a non-sync sample"
                        key: f & 0x10000 == 0,
                    });
                    dts += duration;
                    place += size as u64;
                }
            }
            follow = place;
            self.next[index] = dts;
        }
        self.samples.make_contiguous().sort_by_key(|s| s.offset);
        Some(())
    }

    fn frames(&mut self, out: &mut Vec<Item>) {
        while let Some(s) = self.samples.front() {
            let Some(from) = s.offset.checked_sub(self.at) else {
                // Its bytes are gone: a wrong offset.
                self.samples.pop_front();
                continue;
            };
            let from = from as usize;
            let Some(data) = self.data.get(from..from + s.size) else { break };
            let t = &self.tracks[s.track];
            let frame = Frame { pts: s.pts, dts: s.dts, duration: s.duration, key: s.key, data: data.into(), desc: t.desc.clone(), gop: 0 };
            out.push(Item::Frame(t.id, frame));
            self.samples.pop_front();
        }
    }
}

impl Parser for Mp4 {
    fn push(&mut self, data: &[u8], out: &mut Vec<Item>) -> Result<(), String> {
        self.data.extend_from_slice(data);
        let mut done = 0;
        loop {
            if self.body > 0 {
                // In an mdat: its frames, then what no frame needs any more.
                let here = (self.data.len() - done).min(self.body.min(usize::MAX as u64) as usize);
                self.frames(out);
                let end = self.at + (done + here) as u64;
                let keep = self.samples.front().map_or(end, |s| s.offset.clamp(self.at + done as u64, end));
                let n = (keep - self.at) as usize - done;
                done += n;
                self.body -= n as u64;
                if self.body > 0 {
                    break;
                }
            }
            let rest = &self.data[done..];
            let Some((name, h, size)) = header(rest) else { break };
            if size < h as u64 {
                return Err("a box without an end".into());
            }
            if name == *b"mdat" {
                done += h;
                self.body = size - h as u64;
                continue;
            }
            if !matches!(&name, b"moov" | b"moof") {
                // The others that may be there, none of them needed.
                const OTHERS: &[&[u8; 4]] = &[
                    b"ftyp", b"styp", b"sidx", b"ssix", b"emsg", b"free", b"skip", b"wide", b"pdin", b"bloc", b"meta", b"mfra", b"prft", b"uuid", b"udta",
                ];
                if !OTHERS.contains(&&name) {
                    return Err("not an MP4 segment".into());
                }
                self.samples.clear();
                done += h;
                self.body = size - h as u64;
                continue;
            }
            if size > LARGEST_BOX {
                return Err("a box too large".into());
            }
            if (rest.len() as u64) < size {
                break;
            }
            let (at, whole) = (self.at + done as u64, rest[h..size as usize].to_vec());
            done += size as usize;
            if name == *b"moov" {
                self.moov(&whole, out)?;
            } else if self.tracks.is_empty() {
                return Err("media before the initialization segment".into());
            } else {
                self.samples.clear();
                self.moof(&whole, at).ok_or("a damaged moof box")?;
            }
        }
        self.data.drain(..done);
        self.at += done as u64;
        Ok(())
    }

    fn finish(&mut self, _: &mut Vec<Item>) {}

    fn reset(&mut self) {
        self.at += self.data.len() as u64;
        self.data.clear();
        self.samples.clear();
        self.body = 0;
    }
}
