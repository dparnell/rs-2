//! A MediaSource's buffers: filled by the page's thread, read by the
//! player's. The rules for appended frames are "coded frame processing"
//! (<https://www.w3.org/TR/media-source-2/#sourcebuffer-coded-frame-processing>).

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::types::{self, Container};
use crate::{Frame, Item, Kind, Parser, mp4::Mp4, webm::WebM};

/// What a SourceBuffer may hold, in bytes. Frames that were played go
/// first; then the page is told (QuotaExceededError).
const QUOTA: usize = 48 << 20;
/// How far behind the playing position frames stay.
const BEHIND: i64 = 5_000_000;
/// Ranges closer than this are one, and playing goes on over the gap.
const GAP: i64 = 120_000;

#[derive(Debug, PartialEq, Eq)]
pub enum AppendError {
    /// The segment parser failed.
    Decode(String),
}

/// Frames of one track by their decode time.
struct Track {
    id: u64,
    kind: Kind,
    desc: Arc<crate::Desc>,
    frames: BTreeMap<i64, Frame>,
    bytes: usize,
    last_dts: Option<i64>,
    last_duration: i64,
    highest_end: Option<i64>,
    need_key: bool,
    gop: u64,
    ranges: Option<Vec<Range<i64>>>,
}

static GOPS: AtomicU64 = AtomicU64::new(1);

impl Track {
    fn restart(&mut self) {
        self.last_dts = None;
        self.highest_end = None;
        self.need_key = true;
    }

    /// Takes away the frames shown in `times`, and those after them that
    /// need them. Not the group of frames `but`.
    fn remove(&mut self, times: Range<i64>, but: u64) {
        // (Decode times are before the presentation times, but for edit
        // lists.)
        let from = times.start.saturating_sub(10_000_000);
        let to = times.end.saturating_add(1_000_000);
        let mut dead = Vec::new();
        let mut broken = false;
        for (dts, f) in self.frames.range(from..) {
            if f.gop == but {
                continue;
            }
            if f.key {
                if *dts > to {
                    break;
                }
                broken = false;
            } else if *dts > to && !broken {
                break;
            }
            if broken || (f.pts < times.end && f.end() > times.start && f.pts >= times.start) {
                broken = f.desc.kind == Kind::Video;
                dead.push(*dts);
            }
        }
        for d in dead {
            self.drop_frame(d);
        }
    }

    fn drop_frame(&mut self, dts: i64) {
        if let Some(f) = self.frames.remove(&dts) {
            self.bytes -= f.data.len();
            self.ranges = None;
        }
    }

    fn insert(&mut self, f: Frame) {
        // Another group's frame in this one's place: that group ends here.
        if let Some(old) = self.frames.get(&f.dts)
            && old.gop != f.gop
        {
            let (gop, video) = (old.gop, old.desc.kind == Kind::Video);
            let dead: Vec<_> = self.frames.range(f.dts..).take_while(|o| o.1.gop == gop).map(|o| *o.0).collect();
            for d in dead.into_iter().take(if video { usize::MAX } else { 1 }) {
                self.drop_frame(d);
            }
        }
        self.drop_frame(f.dts);
        self.bytes += f.data.len();
        self.ranges = None;
        self.frames.insert(f.dts, f);
    }

    fn ranges(&mut self) -> &[Range<i64>] {
        let frames = &self.frames;
        self.ranges.get_or_insert_with(|| {
            let mut all: Vec<_> = frames.values().map(|f| f.pts..f.end()).collect();
            all.sort_by_key(|r| r.start);
            let mut ranges: Vec<Range<i64>> = Vec::new();
            for r in all {
                match ranges.last_mut() {
                    Some(l) if r.start <= l.end + GAP => l.end = l.end.max(r.end),
                    _ => ranges.push(r),
                }
            }
            ranges
        })
    }

    /// Frees whole groups of frames that ended before `time` until `bytes`
    /// are gone.
    fn evict(&mut self, time: i64, mut bytes: usize) -> usize {
        let before = self.bytes;
        while bytes > 0 {
            let Some((_, first)) = self.frames.first_key_value() else { break };
            let gop = first.gop;
            let group: Vec<_> = self.frames.iter().take_while(|f| f.1.gop == gop).map(|f| (*f.0, f.1.end(), f.1.data.len())).collect();
            if group.iter().any(|f| f.1 >= time) || gop == self.gop {
                break;
            }
            for (dts, _, n) in group {
                bytes = bytes.saturating_sub(n);
                self.drop_frame(dts);
            }
        }
        before - self.bytes
    }
}

struct Buffer {
    id: u32,
    container: Container,
    parser: Box<dyn Parser>,
    tracks: Vec<Track>,
    initialized: bool,
    offset: i64,
    window: Range<i64>,
    sequence: bool,
    group_start: Option<i64>,
    group_end: i64,
}

fn parser(container: Container) -> Box<dyn Parser> {
    match container {
        Container::WebM => Box::<WebM>::default(),
        _ => Box::<Mp4>::default(),
    }
}

impl Buffer {
    /// An initialization segment.
    fn init(&mut self, tracks: Vec<(u64, Arc<crate::Desc>)>) -> Result<(), String> {
        if self.initialized {
            // The same kinds of tracks as the first time, in their order.
            let same = tracks.len() == self.tracks.len() && tracks.iter().zip(&self.tracks).all(|(n, o)| n.1.kind == o.kind);
            if !same {
                return Err("other tracks than in the first initialization segment".into());
            }
            for ((id, desc), t) in tracks.into_iter().zip(&mut self.tracks) {
                t.id = id;
                // (A page may append the same one again and again.)
                if *t.desc != *desc {
                    t.desc = desc;
                }
                t.need_key = true;
            }
        } else {
            self.tracks = tracks
                .into_iter()
                .map(|(id, desc)| Track {
                    id,
                    kind: desc.kind,
                    desc,
                    frames: BTreeMap::new(),
                    bytes: 0,
                    last_dts: None,
                    last_duration: 0,
                    highest_end: None,
                    need_key: true,
                    gop: 0,
                    ranges: None,
                })
                .collect();
            self.initialized = true;
        }
        Ok(())
    }

    fn frame(&mut self, id: u64, mut f: Frame) {
        let Some(i) = self.tracks.iter().position(|t| t.id == id) else { return };
        let (pts, dts) = (f.pts, f.dts);
        // Sequence mode: this frame goes where the group before ended.
        if self.sequence
            && let Some(start) = self.group_start.take()
        {
            self.offset = start - pts;
            self.group_end = start;
            self.tracks.iter_mut().for_each(|t| t.need_key = true);
        }
        f.pts = pts + self.offset;
        f.dts = dts + self.offset;
        let t = &self.tracks[i];
        if let Some(last) = t.last_dts
            && (f.dts < last || f.dts - last > (2 * t.last_duration).max(500_000))
        {
            // A new group of frames without a word (Discontinuity).
            if self.sequence {
                self.offset = self.group_end - pts;
                f.pts = pts + self.offset;
                f.dts = dts + self.offset;
            } else {
                self.group_end = f.pts;
            }
            self.tracks.iter_mut().for_each(Track::restart);
        }
        let t = &mut self.tracks[i];
        // Sound may begin a little before the window (a codec's delay).
        let early = match f.desc.kind {
            Kind::Video => f.pts < self.window.start,
            Kind::Audio => f.end() <= self.window.start,
        };
        if early || f.end() > self.window.end {
            t.need_key = true;
            return;
        }
        if t.need_key {
            if !f.key {
                return;
            }
            t.need_key = false;
        }
        if f.key {
            t.gop = GOPS.fetch_add(1, Ordering::Relaxed);
        }
        f.gop = t.gop;
        // The one description of all frames made with it.
        if *t.desc == *f.desc {
            f.desc = t.desc.clone();
        }
        let end = f.end();
        let new = t.highest_end.unwrap_or(f.pts);
        if end > new {
            t.remove(new..end, t.gop);
        }
        t.last_dts = Some(f.dts);
        t.last_duration = f.duration;
        t.highest_end = Some(new.max(end));
        self.group_end = self.group_end.max(end);
        t.insert(f);
    }

    fn ranges(&mut self, ended: bool) -> Vec<Range<i64>> {
        // What all tracks have; after the end the shorter ones count as
        // long as the longest.
        let longest = self.tracks.iter_mut().filter_map(|t| t.ranges().last().map(|r| r.end)).max().unwrap_or(0);
        let mut all: Option<Vec<Range<i64>>> = None;
        for t in &mut self.tracks {
            let mut r = t.ranges().to_vec();
            if ended && let Some(l) = r.last_mut() {
                l.end = longest;
            }
            all = Some(match all {
                Some(a) => intersect(&a, &r),
                None => r,
            });
        }
        all.unwrap_or_default()
    }

    fn bytes(&self) -> usize {
        self.tracks.iter().map(|t| t.bytes).sum()
    }
}

pub fn intersect(a: &[Range<i64>], b: &[Range<i64>]) -> Vec<Range<i64>> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            let r = x.start.max(y.start)..x.end.min(y.end);
            if r.start < r.end {
                out.push(r);
            }
        }
    }
    out
}

#[derive(Default)]
struct State {
    buffers: Vec<Buffer>,
    next_id: u32,
    duration: Option<f64>,
    ended: bool,
    position: i64,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    live: Option<Range<f64>>,
}

#[derive(Default)]
pub struct Source(Mutex<State>);

/// Where a player reads a track.
#[derive(Clone, Default)]
pub struct Cursor {
    /// Decode time and group of the last frame.
    last: Option<(i64, u64)>,
    end: i64,
    /// Where to begin, after a seek.
    pub start: i64,
}

impl Cursor {
    pub fn at(start: i64) -> Cursor {
        Cursor { last: None, end: start, start }
    }
}

pub enum Next {
    Frame(Frame),
    /// The decoder has to go back to this key frame: the frames that
    /// followed the last one were replaced. Pictures before `Cursor::start`
    /// are not to be shown.
    Jump(Frame),
    /// Not there yet.
    Wait,
    End,
}

impl Source {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tells the player that something changed.
    fn wake(&self, s: MutexGuard<'_, State>) {
        let w = s.wake.clone();
        drop(s);
        if let Some(w) = w {
            w();
        }
    }

    // For the page.

    /// A SourceBuffer for `mime`; `None` if that cannot be played.
    pub fn add(&self, mime: &str) -> Option<u32> {
        let container = types::segments(mime)?.container;
        let mut s = self.lock();
        s.next_id += 1;
        let id = s.next_id;
        s.buffers.push(Buffer {
            id,
            container,
            parser: parser(container),
            tracks: Vec::new(),
            initialized: false,
            offset: 0,
            window: 0..i64::MAX,
            sequence: false,
            group_start: None,
            group_end: 0,
        });
        Some(id)
    }

    pub fn drop_buffer(&self, id: u32) {
        let mut s = self.lock();
        s.buffers.retain(|b| b.id != id);
        self.wake(s);
    }

    fn with<R>(&self, id: u32, f: impl FnOnce(&mut Buffer) -> R) -> Option<R> {
        self.lock().buffers.iter_mut().find(|b| b.id == id).map(f)
    }

    /// Makes room for `size` bytes ("coded frame eviction"); false if there
    /// is none.
    pub fn make_room(&self, id: u32, size: usize) -> bool {
        let time = self.lock().position - BEHIND;
        self.with(id, |b| {
            let mut over = (b.bytes() + size).saturating_sub(QUOTA);
            for t in &mut b.tracks {
                over = over.saturating_sub(t.evict(time, over));
            }
            // (One append larger than all there may be: let it in alone.)
            over == 0 || b.bytes() == 0
        })
        .unwrap_or(false)
    }

    /// Appends; returns the duration if an initialization segment came.
    pub fn append(&self, id: u32, data: &[u8]) -> Result<Option<Option<i64>>, AppendError> {
        let mut s = self.lock();
        let Some(b) = s.buffers.iter_mut().find(|b| b.id == id) else { return Ok(None) };
        let mut items = Vec::new();
        let mut result = b.parser.push(data, &mut items);
        let mut duration = None;
        for i in items {
            match i {
                Item::Init(d, tracks) => match b.init(tracks) {
                    Ok(()) => duration = Some(d),
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                },
                Item::Frame(track, f) => b.frame(track, f),
            }
        }
        self.wake(s);
        result.map(|()| duration).map_err(AppendError::Decode)
    }

    /// abort(), and what an append error does ("reset parser state").
    pub fn reset_parser(&self, id: u32) {
        self.with(id, |b| {
            let mut left = Vec::new();
            b.parser.finish(&mut left);
            for i in left {
                if let Item::Frame(track, f) = i {
                    b.frame(track, f);
                }
            }
            // A new one, which has to know the tracks: the page may go on
            // with media of the last initialization segment.
            b.parser.reset();
            b.tracks.iter_mut().for_each(Track::restart);
            if b.sequence {
                b.group_start = Some(b.group_end);
            }
        });
    }

    pub fn remove(&self, id: u32, from: f64, to: f64) {
        self.with(id, |b| {
            for t in &mut b.tracks {
                t.remove(time(from)..time(to), 0);
            }
        });
        let s = self.lock();
        self.wake(s);
    }

    pub fn change_type(&self, id: u32, mime: &str) -> bool {
        let Some(t) = types::segments(mime) else { return false };
        self.with(id, |b| {
            b.container = t.container;
            b.parser = parser(b.container);
            b.tracks.iter_mut().for_each(Track::restart);
        });
        true
    }

    pub fn set_offset(&self, id: u32, seconds: f64) {
        self.with(id, |b| {
            b.offset = time(seconds);
            if b.sequence {
                b.group_start = Some(b.offset);
            }
        });
    }

    pub fn offset(&self, id: u32) -> f64 {
        self.with(id, |b| seconds(b.offset)).unwrap_or(0.0)
    }

    pub fn set_window(&self, id: u32, from: f64, to: f64) {
        self.with(id, |b| b.window = time(from)..time(to));
    }

    pub fn set_sequence(&self, id: u32, sequence: bool) {
        self.with(id, |b| {
            b.sequence = sequence;
            if sequence {
                b.group_start = Some(b.group_end);
            }
        });
    }

    pub fn buffer_ranges(&self, id: u32) -> Vec<Range<f64>> {
        let ended = self.lock().ended;
        self.with(id, |b| b.ranges(ended)).unwrap_or_default().into_iter().filter(|r| r.end > 0).map(|r| seconds(r.start.max(0))..seconds(r.end)).collect()
    }

    /// The kinds of a buffer's tracks, once there are any.
    pub fn kinds(&self, id: u32) -> Vec<Kind> {
        self.with(id, |b| b.tracks.iter().map(|t| t.kind).collect()).unwrap_or_default()
    }

    pub fn set_duration(&self, seconds: Option<f64>) {
        let mut s = self.lock();
        s.duration = seconds;
        self.wake(s);
    }

    pub fn duration(&self) -> Option<f64> {
        self.lock().duration
    }

    /// Where a live stream can be played, whatever is buffered.
    pub fn set_live(&self, range: Option<Range<f64>>) {
        self.lock().live = range;
    }

    /// Where the player may be sent to.
    pub fn seekable(&self) -> Vec<Range<f64>> {
        match self.duration() {
            Some(d) if d.is_finite() => (d > 0.0).then_some(0.0..d).into_iter().collect(),
            Some(_) => {
                let live = self.lock().live.clone();
                let ranges = self.ranges();
                let end = ranges.last().map(|r| r.end);
                match live {
                    Some(l) => vec![end.map_or(l.start, |_| l.start.min(ranges[0].start))..end.map_or(l.end, |e| e.max(l.end))],
                    None => end.map(|e| 0.0..e).into_iter().collect(),
                }
            }
            None => Vec::new(),
        }
    }

    /// The end of all buffered frames, in seconds.
    pub fn highest_end(&self) -> f64 {
        let mut s = self.lock();
        let ends = s.buffers.iter_mut().flat_map(|b| &mut b.tracks).filter_map(|t| t.ranges().last().map(|r| r.end));
        seconds(ends.max().unwrap_or(0))
    }

    /// endOfStream(), or appending after it.
    pub fn set_ended(&self, ended: bool) {
        let mut s = self.lock();
        s.ended = ended;
        if ended {
            for b in &mut s.buffers {
                let mut left = Vec::new();
                b.parser.finish(&mut left);
                for i in left {
                    if let Item::Frame(track, f) = i {
                        b.frame(track, f);
                    }
                }
            }
        }
        self.wake(s);
    }

    // For the player.

    pub fn on_change(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.lock().wake = Some(wake);
    }

    pub fn set_position(&self, position: i64) {
        self.lock().position = position;
    }

    /// The first tracks of both kinds, once every buffer has its
    /// initialization segment.
    pub fn descs(&self) -> Option<[Option<Arc<crate::Desc>>; 2]> {
        let s = self.lock();
        if s.buffers.is_empty() || s.buffers.iter().any(|b| !b.initialized) {
            return None;
        }
        Some([Kind::Video, Kind::Audio].map(|k| s.buffers.iter().flat_map(|b| &b.tracks).find(|t| t.kind == k).map(|t| t.desc.clone())))
    }

    /// The media element's ranges: what every buffer has.
    pub fn ranges(&self) -> Vec<Range<f64>> {
        let mut s = self.lock();
        let ended = s.ended;
        let highest = s.buffers.iter_mut().filter_map(|b| b.ranges(ended).last().map(|r| r.end)).max().unwrap_or(0);
        let mut all: Option<Vec<Range<i64>>> = None;
        for b in s.buffers.iter_mut().filter(|b| b.initialized) {
            let mut r = b.ranges(ended);
            if ended && let Some(l) = r.last_mut() {
                l.end = highest;
            }
            all = Some(match all {
                Some(a) => intersect(&a, &r),
                None => r,
            });
        }
        all.unwrap_or_default().into_iter().filter(|r| r.end > 0).map(|r| seconds(r.start.max(0))..seconds(r.end)).collect()
    }

    /// How much there is to play from `time` on; everything if that goes
    /// to the end.
    pub fn ahead(&self, time: i64) -> i64 {
        let at = seconds(time);
        let left = self.ranges().iter().find(|r| r.start <= at + seconds(GAP) && r.end > at).map_or(0, |r| self::time(r.end) - time);
        let s = self.lock();
        match s.duration {
            _ if s.ended => i64::MAX,
            Some(d) if time + left + GAP >= self::time(d) => i64::MAX,
            _ => left,
        }
    }

    /// The frame after `c`'s.
    pub fn next(&self, kind: Kind, c: &mut Cursor) -> Next {
        let mut s = self.lock();
        let ended = s.ended;
        let Some(t) = s.buffers.iter_mut().flat_map(|b| &mut b.tracks).find(|t| t.kind == kind) else {
            return if ended { Next::End } else { Next::Wait };
        };
        let Some((dts, gop)) = c.last else {
            // The last key frame before the start, if there is something
            // at the start.
            let start = c.start;
            let there = t.ranges().iter().any(|r| r.start <= start + GAP && r.end > start);
            let past = t.ranges().last().is_none_or(|r| r.end <= start);
            if !there {
                return if ended && past { Next::End } else { Next::Wait };
            }
            let to = start.saturating_add(GAP + 10_000_000);
            let key = t.frames.range(..to).rev().find(|f| f.1.key && f.1.pts <= start);
            let key = key.or_else(|| t.frames.iter().find(|f| f.1.key && f.1.end() > start));
            let Some((_, f)) = key else { return Next::Wait };
            c.last = Some((f.dts, f.gop));
            c.end = f.end();
            return Next::Frame(f.clone());
        };
        let after = t.frames.range((std::ops::Bound::Excluded(dts), std::ops::Bound::Unbounded)).next();
        let Some((_, f)) = after else { return if ended { Next::End } else { Next::Wait } };
        // (Reordered frames: some pictures lie between.)
        if f.key && f.pts > c.end + GAP {
            return Next::Wait;
        }
        if !f.key && f.gop != gop {
            let of = f.gop;
            let Some((_, k)) = t.frames.range(..f.dts).rev().find(|k| k.1.key && k.1.gop == of) else { return Next::Wait };
            c.start = c.end;
            c.last = Some((k.dts, k.gop));
            return Next::Jump(k.clone());
        }
        c.last = Some((f.dts, f.gop));
        c.end = c.end.max(f.end());
        Next::Frame(f.clone())
    }
}

/// Seconds as microseconds; infinity is the largest number.
pub fn time(seconds: f64) -> i64 {
    (seconds * 1e6).round() as i64
}

pub fn seconds(time: i64) -> f64 {
    time as f64 / 1e6
}
