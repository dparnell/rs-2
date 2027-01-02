//! What plays a media element's film or sound. Threads: one for each of
//! picture and sound (decode, wait for the time, show or play) and one that
//! watches over them and tells the element. The clock follows the sound's
//! device when there is sound.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use capture::Viewer;
use malloc_size_of_derive::MallocSizeOf;
use mse::source::{seconds, time};
use mse::{Cursor, Desc, Frame, Kind, Next, Source};
use servo_base::generic_channel::GenericCallback;
use servo_media::MediaInstanceError;
use servo_media_player::audio::AudioRenderer;
use servo_media_player::metadata::Metadata;
use servo_media_player::video::{Buffer, VideoFrame, VideoFrameData, VideoFrameRenderer};
use servo_media_player::{PlaybackState, PlayerError, PlayerEvent};
use servo_media_streams::registry::MediaStreamId;
use servo_media_traits::{ClientContextId, MediaInstance};

use crate::dll::{Decoder, RmFrame, Sent};
use crate::file::File;
use crate::sound::{Output, to_i16};

/// Sound that waits in the mixer, in milliseconds.
const QUEUE_MS: u64 = 200;
/// What the mixer has given to the hardware is heard this much later.
const LATENCY: i64 = 50_000;
/// After running dry this much has to be there to go on.
const RESUME: i64 = 1_000_000;
/// A picture is shown this long after its time, no later (unless nothing
/// was shown for LONGEST).
const LATE: i64 = 40_000;
const LONGEST: Duration = Duration::from_millis(300);

enum Input {
    /// A camera (docs/SERVO.md "Cameras"), once the element has named it.
    Camera(Mutex<Option<Viewer>>),
    File(Arc<File>),
    Source(Arc<Source>),
}

#[derive(Clone, Copy, Default)]
struct Track {
    there: bool,
    /// Something to show or play is ready.
    primed: bool,
    /// Everything was shown or played.
    done: bool,
}

struct State {
    stop: bool,
    playing: bool,
    suspended: bool,
    muted: bool,
    silenced: bool,
    volume: f64,
    rate: f64,
    /// A new number with each seek.
    epoch: u32,
    start: i64,
    seeking: bool,
    /// Both tracks can go on.
    ready: bool,
    clock: i64,
    since: Option<Instant>,
    tracks: [Track; 2],
}

impl State {
    fn now(&self) -> i64 {
        self.clock + self.since.map_or(0, |s| (s.elapsed().as_micros() as f64 * self.rate) as i64)
    }

    fn set_clock(&mut self, t: i64) {
        self.clock = t;
        self.since = self.since.map(|_| Instant::now());
    }

    /// Starts or stops the clock as the rest says.
    fn update(&mut self) {
        let run = self.playing && self.ready && !self.suspended && !self.stop;
        if run != self.since.is_some() {
            self.clock = self.now();
            self.since = run.then(Instant::now);
        }
    }

    fn all(&self, f: impl Fn(&Track) -> bool) -> bool {
        self.tracks.iter().filter(|t| t.there).all(f)
    }

    fn volume(&self) -> u32 {
        if self.muted || self.silenced { 0 } else { (self.volume * 100.0).round() as u32 }
    }
}

struct Shared {
    id: usize,
    state: Mutex<State>,
    changed: Condvar,
    element: Mutex<GenericCallback<PlayerEvent>>,
    picture: Option<Arc<Mutex<dyn VideoFrameRenderer>>>,
    graph: Option<Arc<Mutex<dyn AudioRenderer>>>,
    input: Input,
}

/// Sent to the threads when they have to begin anew, or to end.
struct Changed;

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tell(&self, e: PlayerEvent) {
        let _ = self.element.lock().unwrap_or_else(|e| e.into_inner()).send(e);
    }

    /// `f` with the state, unless there was a seek after `epoch`.
    fn with<R>(&self, epoch: u32, f: impl FnOnce(&mut State) -> R) -> Result<R, Changed> {
        let mut s = self.lock();
        if s.stop || s.epoch != epoch {
            return Err(Changed);
        }
        Ok(f(&mut s))
    }

    fn wait(&self, epoch: u32, ms: u64) -> Result<(), Changed> {
        let s = self.lock();
        if !s.stop && s.epoch == epoch {
            drop(self.changed.wait_timeout(s, Duration::from_millis(ms)));
        }
        self.with(epoch, |_| ())
    }

    fn next(&self, kind: Kind, c: &mut Cursor, epoch: u32) -> Next {
        match &self.input {
            Input::Camera(_) => Next::End,
            Input::File(f) => f.next(kind, epoch),
            Input::Source(s) => s.next(kind, c),
        }
    }

    fn duration(&self) -> Option<i64> {
        match &self.input {
            Input::Camera(_) => None,
            Input::File(f) => f.duration(),
            Input::Source(s) => s.duration().filter(|d| d.is_finite()).map(time),
        }
    }

    fn track(&self, epoch: u32, kind: Kind, f: impl FnOnce(&mut Track)) -> Result<(), Changed> {
        self.with(epoch, |s| f(&mut s.tracks[(kind == Kind::Audio) as usize]))?;
        self.changed.notify_all();
        Ok(())
    }

    /// The thread for a camera: there is only now, no seeking and no end
    /// that is known before.
    fn live(&self, camera: &Mutex<Option<Viewer>>) {
        let mut viewer = loop {
            if let Some(v) = camera.lock().unwrap_or_else(|e| e.into_inner()).take() {
                break v;
            }
            let s = self.lock();
            if s.stop {
                return;
            }
            drop(self.changed.wait_timeout(s, Duration::from_millis(50)));
        };
        let mut first = true;
        let mut told = Instant::now();
        let mut sent = InFlight::default();
        loop {
            let next = viewer.next(Duration::from_millis(100));
            let (stop, playing) = {
                let s = self.lock();
                (s.stop, s.playing && !s.suspended)
            };
            if stop {
                return;
            }
            match next {
                // (The first one is shown before it plays, too.)
                capture::Next::Frame(f) if playing || first => {
                    let (w, h) = (f.width as i32, f.height as i32);
                    if first {
                        self.tell(PlayerEvent::MetadataUpdated(Metadata {
                            duration: None,
                            width: f.width,
                            height: f.height,
                            format: "camera".into(),
                            is_seekable: false,
                            video_tracks: vec!["camera".into()],
                            audio_tracks: Vec::new(),
                            is_live: true,
                            title: None,
                        }));
                    }
                    if !sent.room(f.width, &f.bgra) {
                        // (The next one is newer.)
                    } else if let (Some(p), Some(to)) = (VideoFrame::new(w, h, Arc::new(Picture(f.bgra.clone()))), &self.picture) {
                        to.lock().unwrap_or_else(|e| e.into_inner()).render(p);
                        self.tell(PlayerEvent::VideoFrameUpdated);
                    }
                    if std::mem::take(&mut first) {
                        let mut s = self.lock();
                        s.ready = true;
                        s.update();
                        let now = if s.playing { PlaybackState::Playing } else { PlaybackState::Paused };
                        drop(s);
                        self.tell(PlayerEvent::StateChanged(now));
                    }
                }
                capture::Next::Ended => {
                    let mut s = self.lock();
                    s.ready = false;
                    s.update();
                    let now = s.now().max(0);
                    drop(s);
                    self.tell(PlayerEvent::DurationChanged(Some(Duration::from_micros(now as u64))));
                    self.tell(PlayerEvent::PositionChanged(seconds(now)));
                    return self.tell(PlayerEvent::EndOfStream);
                }
                _ => {}
            }
            if playing && !first && told.elapsed() >= Duration::from_millis(100) {
                told = Instant::now();
                let now = self.lock().now();
                self.tell(PlayerEvent::PositionChanged(seconds(now)));
            }
        }
    }

    /// The thread that watches.
    fn run(self: &Arc<Shared>) {
        if let Input::Camera(c) = &self.input {
            return self.live(c);
        }
        let descs = loop {
            let there = match &self.input {
                Input::Camera(_) => return,
                Input::File(f) => f.descs(),
                Input::Source(s) => Ok(s.descs()),
            };
            match there {
                Ok(Some(d)) => break d,
                Err(e) => return self.tell(PlayerEvent::Error(e)),
                Ok(None) => {}
            }
            let s = self.lock();
            if s.stop {
                return;
            }
            drop(self.changed.wait_timeout(s, Duration::from_millis(50)));
        };
        let (width, height) = descs[0].as_ref().map_or((0, 0), |d| (d.width, d.height));
        let name = |i: usize| descs[i].iter().map(|d: &Arc<Desc>| d.codec.to_string()).collect::<Vec<_>>();
        self.tell(PlayerEvent::MetadataUpdated(Metadata {
            duration: self.duration().map(|d| Duration::from_micros(d.max(0) as u64)),
            width,
            height,
            format: name(0).into_iter().chain(name(1)).collect::<Vec<_>>().join("+"),
            is_seekable: true,
            video_tracks: name(0),
            audio_tracks: name(1),
            is_live: false,
            title: None,
        }));
        {
            let mut s = self.lock();
            s.tracks[0].there = descs[0].is_some() && self.picture.is_some();
            s.tracks[1].there = descs[1].is_some();
            for (i, name) in ["media picture", "media sound"].into_iter().enumerate() {
                if !s.tracks[i].there {
                    continue;
                }
                let this = self.clone();
                let run = move || if i == 0 { this.show() } else { this.play() };
                if std::thread::Builder::new().name(name.into()).spawn(run).is_err() {
                    s.tracks[i].there = false;
                }
            }
        }
        let mut told = Instant::now();
        let mut dry = false;
        let mut ended = None;
        loop {
            let mut events = Vec::new();
            let mut s = self.lock();
            if s.stop {
                return;
            }
            let primed = s.all(|t| t.primed || t.done);
            if s.ready && !primed {
                s.ready = false;
                s.update();
                dry = true;
                events.push(PlayerEvent::StateChanged(PlaybackState::Buffering));
            } else if !s.ready && primed {
                let now = s.now();
                dry &= !s.seeking;
                let enough = !dry || {
                    drop(s);
                    let ahead = match &self.input {
                        Input::Camera(_) => RESUME,
                        Input::File(f) => f.ahead(),
                        Input::Source(m) => m.ahead(now),
                    };
                    s = self.lock();
                    ahead >= RESUME
                };
                if enough && s.all(|t| t.primed || t.done) {
                    s.ready = true;
                    dry = false;
                    s.update();
                    if std::mem::take(&mut s.seeking) {
                        events.push(PlayerEvent::SeekDone(seconds(s.start)));
                    }
                    events.push(PlayerEvent::StateChanged(if s.playing { PlaybackState::Playing } else { PlaybackState::Paused }));
                }
            }
            let now = s.now();
            if let Input::Source(m) = &self.input {
                m.set_position(now);
            }
            if s.ready && s.playing && s.all(|t| t.done) && ended != Some(s.epoch) {
                ended = Some(s.epoch);
                s.ready = false;
                s.update();
                match self.duration() {
                    Some(d) => events.push(PlayerEvent::PositionChanged(seconds(d))),
                    None => {
                        events.push(PlayerEvent::DurationChanged(Some(Duration::from_micros(now.max(0) as u64))));
                        events.push(PlayerEvent::PositionChanged(seconds(now)));
                    }
                }
                events.push(PlayerEvent::EndOfStream);
            } else if s.since.is_some() && told.elapsed() >= Duration::from_millis(100) {
                told = Instant::now();
                let now = self.duration().map_or(now, |d| now.min(d));
                events.push(PlayerEvent::PositionChanged(seconds(now)));
            }
            drop(s);
            if !events.is_empty() {
                events.into_iter().for_each(|e| self.tell(e));
                self.changed.notify_all();
            }
            let s = self.lock();
            // (Played to the end: only a seek goes on.)
            if ended == Some(s.epoch) && !s.stop {
                drop(self.changed.wait_timeout(s, Duration::from_secs(1)));
            } else if !s.stop {
                drop(self.changed.wait_timeout(s, Duration::from_millis(20)));
            }
        }
    }

    /// The thread for pictures.
    fn show(&self) {
        let mut p = Pictures { sh: self, decoder: None, skip_to: 0, primed: false, end: 0, last: None };
        loop {
            let (epoch, start) = {
                let s = self.lock();
                if s.stop {
                    return;
                }
                (s.epoch, s.start)
            };
            let _: Result<(), Changed> = p.epoch(epoch, start);
        }
    }

    /// The thread for sound.
    fn play(&self) {
        let rate = if self.graph.is_some() { 44100 } else { 48000 };
        let mut p = Sound {
            sh: self,
            decoder: None,
            out: Output::open(rate, self.graph.is_some()),
            rate,
            skip_to: 0,
            pending: VecDeque::new(),
            phase: 0.0,
            origin: (0, 0),
            expected: None,
            speed: 1.0,
        };
        loop {
            let (epoch, start) = {
                let s = self.lock();
                if s.stop {
                    return;
                }
                (s.epoch, s.start)
            };
            let _: Result<(), Changed> = p.epoch(epoch, start);
        }
    }
}

struct Picture(Arc<Vec<u8>>);

/// The pictures of a camera that Servo still has. It queues all that it gets:
/// where drawing takes longer than the camera, the page would show what was
/// some time ago, later and later, and the memory would fill up.
#[derive(Default)]
struct InFlight {
    sent: Vec<Weak<Vec<u8>>>,
    width: u32,
    last: Option<Instant>,
}

impl InFlight {
    /// May `p` be sent now? Servo keeps the picture it shows; if there is
    /// another one, the last is still on its way to the screen.
    fn room(&mut self, width: u32, p: &Arc<Vec<u8>>) -> bool {
        if self.width != width || self.sent.last().is_some_and(|l| l.upgrade().is_some_and(|l| l.len() != p.len())) {
            // (Servo gives back those of another size only after the next ones.)
            self.sent.clear();
            self.width = width;
        }
        self.sent.retain(|s| s.strong_count() > 0);
        if self.sent.last().is_some_and(|l| l.as_ptr() == Arc::as_ptr(p)) {
            return false;
        }
        // (Should one never come back, the picture is slow, but does not stop.)
        if self.sent.len() > 1 && self.last.is_some_and(|l| l.elapsed() < Duration::from_secs(2)) {
            return false;
        }
        self.sent.push(Arc::downgrade(p));
        self.last = Some(Instant::now());
        true
    }
}

impl malloc_size_of::MallocSizeOf for Picture {
    fn size_of(&self, _: &mut malloc_size_of::MallocSizeOfOps) -> usize {
        self.0.len()
    }
}

impl Buffer for Picture {
    fn to_vec(&self) -> Option<VideoFrameData> {
        Some(VideoFrameData::Raw(self.0.clone()))
    }
}

/// Sends a frame, or the end, and gives what comes out to `f`.
fn decode<T>(
    this: &mut T,
    decoder: impl Fn(&mut T) -> Option<&mut Decoder>,
    frame: Option<&Frame>,
    mut f: impl FnMut(&mut T, RmFrame) -> Result<(), Changed>,
) -> Result<(), Changed> {
    loop {
        let Some(d) = decoder(this) else { return Ok(()) };
        let sent = d.send(frame);
        while let Some(out) = decoder(this).and_then(Decoder::receive) {
            f(this, out)?;
        }
        if sent != Sent::Full {
            return Ok(());
        }
    }
}

fn open(d: &Arc<Desc>) -> Option<Decoder> {
    Decoder::open(d.clone()).inspect_err(|e| log::warn!("{e}")).ok()
}

struct Pictures<'a> {
    sh: &'a Shared,
    decoder: Option<Decoder>,
    skip_to: i64,
    primed: bool,
    /// When the last picture was over.
    end: i64,
    last: Option<Instant>,
}

impl Pictures<'_> {
    fn epoch(&mut self, epoch: u32, start: i64) -> Result<(), Changed> {
        let mut c = Cursor::at(start);
        if let Some(d) = &mut self.decoder {
            d.flush();
        }
        (self.skip_to, self.primed, self.end) = (start, false, start);
        loop {
            self.sh.with(epoch, |_| ())?;
            match self.sh.next(Kind::Video, &mut c, epoch) {
                Next::Frame(f) => self.frame(&f, epoch)?,
                Next::Jump(f) => {
                    if let Some(d) = &mut self.decoder {
                        d.flush();
                    }
                    self.skip_to = c.start;
                    self.frame(&f, epoch)?;
                }
                Next::Wait => {
                    let end = self.end;
                    let dry = self.primed && self.sh.with(epoch, |s| s.now() >= end)?;
                    if dry {
                        self.primed = false;
                        self.sh.track(epoch, Kind::Video, |t| t.primed = false)?;
                    }
                    self.sh.wait(epoch, 30)?;
                }
                Next::End => {
                    self.drain(epoch)?;
                    while self.sh.with(epoch, |s| s.now() < self.end && s.tracks.iter().any(|t| t.there && !t.done))? {
                        if !self.primed {
                            break;
                        }
                        self.sh.wait(epoch, 20)?;
                    }
                    self.sh.track(epoch, Kind::Video, |t| t.done = true)?;
                    loop {
                        self.sh.wait(epoch, 1000)?;
                    }
                }
            }
        }
    }

    /// What the decoder still has.
    fn drain(&mut self, epoch: u32) -> Result<(), Changed> {
        decode(self, |t| t.decoder.as_mut(), None, |t, f| t.picture(f, epoch))?;
        if let Some(d) = &mut self.decoder {
            d.flush();
        }
        Ok(())
    }

    fn frame(&mut self, f: &Frame, epoch: u32) -> Result<(), Changed> {
        if self.decoder.as_ref().is_none_or(|d| !Arc::ptr_eq(&d.desc, &f.desc) && d.desc != f.desc) {
            self.drain(epoch)?;
            self.decoder = open(&f.desc);
        }
        decode(self, |t| t.decoder.as_mut(), Some(f), |t, f| t.picture(f, epoch))
    }

    fn picture(&mut self, f: RmFrame, epoch: u32) -> Result<(), Changed> {
        let duration = if f.duration > 0 { f.duration } else { 33_333 };
        let end = f.pts.saturating_add(duration);
        if end <= self.skip_to + 1000 {
            return Ok(());
        }
        if self.primed {
            loop {
                let mut s = self.sh.lock();
                if s.stop || s.epoch != epoch {
                    return Err(Changed);
                }
                let now = s.now();
                if s.since.is_some() && now >= f.pts {
                    break;
                }
                let ms = if s.since.is_some() { ((f.pts - now) as f64 / s.rate / 1000.0).clamp(1.0, 50.0) } else { 50.0 };
                s = self.sh.changed.wait_timeout(s, Duration::from_micros((ms * 1000.0) as u64)).unwrap_or_else(|e| e.into_inner()).0;
                drop(s);
            }
            let now = self.sh.with(epoch, |s| s.now())?;
            if now > end + LATE && self.last.is_some_and(|l| l.elapsed() < LONGEST) {
                self.end = end;
                return Ok(());
            }
        }
        let (w, h) = (f.width.max(1) as usize, f.height.max(1) as usize);
        let picture = self.decoder.as_mut().and_then(|d| d.bgra(w, h)).map(|p| Arc::new(Picture(Arc::new(p))));
        if let (Some(p), Some(to)) = (picture.and_then(|p| VideoFrame::new(w as i32, h as i32, p)), &self.sh.picture) {
            self.sh.with(epoch, |_| ())?;
            to.lock().unwrap_or_else(|e| e.into_inner()).render(p);
            self.sh.tell(PlayerEvent::VideoFrameUpdated);
        }
        self.last = Some(Instant::now());
        self.end = end;
        if !self.primed {
            self.primed = true;
            self.sh.track(epoch, Kind::Video, |t| t.primed = true)?;
        }
        Ok(())
    }
}

struct Sound<'a> {
    sh: &'a Shared,
    decoder: Option<Decoder>,
    out: Output,
    rate: u32,
    skip_to: i64,
    /// Decoded samples, not yet given to the mixer.
    pending: VecDeque<f32>,
    /// For other speeds: the place between two samples.
    phase: f64,
    /// The mixer's frame that is this time of the media.
    origin: (u64, i64),
    /// The time of the next sample, if the last frame was followed by it.
    expected: Option<i64>,
    speed: f64,
}

impl Sound<'_> {
    fn epoch(&mut self, epoch: u32, start: i64) -> Result<(), Changed> {
        let mut c = Cursor::at(start);
        if let Some(d) = &mut self.decoder {
            d.flush();
        }
        self.out.pause(true);
        self.out.discard();
        self.pending.clear();
        self.skip_to = start;
        self.origin = (self.out.written(), start);
        self.expected = None;
        self.speed = self.sh.with(epoch, |s| s.rate)?;
        loop {
            self.sh.with(epoch, |_| ())?;
            match self.sh.next(Kind::Audio, &mut c, epoch) {
                Next::Frame(f) | Next::Jump(f) => self.frame(&f, epoch)?,
                Next::Wait => {
                    self.tick(epoch)?;
                    if self.out.queued() == 0 {
                        self.sh.with(epoch, |s| s.tracks[1].primed).and_then(|p| match p {
                            true => self.sh.track(epoch, Kind::Audio, |t| t.primed = false),
                            false => Ok(()),
                        })?;
                    }
                    self.sh.wait(epoch, 20)?;
                }
                Next::End => {
                    self.drain(epoch)?;
                    self.write(epoch, true)?;
                    if self.out.queued() > 0 {
                        self.sh.track(epoch, Kind::Audio, |t| t.primed = true)?;
                    }
                    while self.out.queued() > 0 {
                        self.tick(epoch)?;
                        self.sh.wait(epoch, 20)?;
                    }
                    self.sh.track(epoch, Kind::Audio, |t| t.done = true)?;
                    loop {
                        self.sh.wait(epoch, 1000)?;
                    }
                }
            }
        }
    }

    fn drain(&mut self, epoch: u32) -> Result<(), Changed> {
        decode(self, |t| t.decoder.as_mut(), None, |t, f| t.sound(f, epoch))?;
        if let Some(d) = &mut self.decoder {
            d.flush();
        }
        Ok(())
    }

    fn frame(&mut self, f: &Frame, epoch: u32) -> Result<(), Changed> {
        if self.decoder.as_ref().is_none_or(|d| !Arc::ptr_eq(&d.desc, &f.desc) && d.desc != f.desc) {
            self.drain(epoch)?;
            self.decoder = open(&f.desc);
            if let Some(d) = &mut self.decoder {
                d.sound(self.rate, 2);
            }
        }
        decode(self, |t| t.decoder.as_mut(), Some(f), |t, f| t.sound(f, epoch))
    }

    fn sound(&mut self, f: RmFrame, epoch: u32) -> Result<(), Changed> {
        let Some(d) = &mut self.decoder else { return Ok(()) };
        let mut pcm = d.pcm(&f, 2);
        let rate = self.rate as i64;
        let mut pts = if f.pts == i64::MIN { self.expected.unwrap_or(self.skip_to) } else { f.pts };
        // From the seek's place on.
        let early = (self.skip_to - pts).max(0) * rate / 1_000_000;
        if early > 0 {
            if early as usize * 2 >= pcm.len() {
                return Ok(());
            }
            pcm.drain(..early as usize * 2);
            pts = self.skip_to;
        }
        // A hole is silence; small differences are rounding.
        let hole = pts - self.expected.unwrap_or(self.skip_to);
        if hole > 20_000 && hole < 2_000_000 {
            self.pending.extend(std::iter::repeat_n(0.0, (hole * rate / 1_000_000) as usize * 2));
        }
        self.expected = Some(pts + pcm.len() as i64 / 2 * 1_000_000 / rate);
        self.pending.extend(pcm);
        self.write(epoch, false)
    }

    /// Gives decoded sound to the mixer, as much as belongs in its queue,
    /// and waits for room for the rest.
    fn write(&mut self, epoch: u32, all: bool) -> Result<(), Changed> {
        let block = self.rate as usize / 50;
        while self.pending.len() / 2 > (block as f64 * self.speed) as usize + 1 || all && self.pending.len() >= 4 {
            self.tick(epoch)?;
            if self.out.queued() >= self.rate as u64 * QUEUE_MS / 1000 {
                self.sh.with(epoch, |s| s.tracks[1].primed).and_then(|p| match p {
                    false => self.sh.track(epoch, Kind::Audio, |t| t.primed = true),
                    true => Ok(()),
                })?;
                self.sh.wait(epoch, 15)?;
                continue;
            }
            let samples = self.take(block);
            if let Some(g) = &self.sh.graph {
                let mut g = g.lock().unwrap_or_else(|e| e.into_inner());
                let volume = self.sh.with(epoch, |s| s.volume())? as f32 / 100.0;
                for c in 0..2 {
                    let one: Vec<f32> = samples.iter().skip(c).step_by(2).map(|s| s * volume).collect();
                    g.render(Box::new(one), 1 << c);
                }
                self.out.write(&vec![0; samples.len()]);
            } else {
                let samples: Vec<i16> = to_i16(samples).collect();
                self.out.write(&samples);
            }
        }
        Ok(())
    }

    /// At most `n` frames for the mixer, played faster or slower as wanted
    /// (the pitch changes with it).
    fn take(&mut self, n: usize) -> Vec<f32> {
        if self.speed == 1.0 {
            let n = (n * 2).min(self.pending.len() & !1);
            return self.pending.drain(..n).collect();
        }
        let mut out = Vec::with_capacity(n * 2);
        while out.len() < n * 2 {
            let i = self.phase as usize;
            if (i + 1) * 2 + 1 >= self.pending.len() {
                break;
            }
            let t = (self.phase - i as f64) as f32;
            for c in 0..2 {
                let (a, b) = (self.pending[i * 2 + c], self.pending[i * 2 + 2 + c]);
                out.push(a + (b - a) * t);
            }
            self.phase += self.speed;
        }
        let used = (self.phase as usize).min(self.pending.len() / 2 - 1);
        self.pending.drain(..used * 2);
        self.phase -= used as f64;
        if out.is_empty() {
            // The last sample has none to go to.
            self.pending.clear();
            self.phase = 0.0;
        }
        out
    }

    /// Volume, pause and speed as wanted now; the clock by the sound.
    fn tick(&mut self, epoch: u32) -> Result<(), Changed> {
        let (run, volume, speed) = self.sh.with(epoch, |s| (s.since.is_some(), s.volume(), s.rate))?;
        self.out.volume(volume);
        self.out.pause(!run);
        let played = self.out.played();
        let media = |o: (u64, i64), speed: f64, at: u64| o.1 + (at.saturating_sub(o.0) as f64 * speed * 1e6 / self.rate as f64) as i64;
        if speed != self.speed {
            // What is in the mixer still has the old speed: a small error
            // of the time while it plays.
            let written = self.out.written();
            self.origin = (written, media(self.origin, self.speed, written));
            self.speed = speed;
        }
        if run && played > self.origin.0 && self.out.queued() > 0 {
            let heard = (media(self.origin, self.speed, played) - (LATENCY as f64 * speed) as i64).max(self.origin.1);
            self.sh.with(epoch, |s| {
                let off = heard - s.now();
                // Far off: there at once; else a little at a time, so
                // that pictures do not jump.
                let now = s.now();
                s.set_clock(if off.abs() > 100_000 { heard } else { now + off / 8 });
            })?;
        }
        Ok(())
    }
}

/// Servo's player.
#[derive(MallocSizeOf)]
pub struct Player {
    #[ignore_malloc_size_of = "threads"]
    shared: Arc<Shared>,
}

/// The players that there are, for what is said to all of a page's.
static PLAYERS: Mutex<Vec<(ClientContextId, Weak<Shared>)>> = Mutex::new(Vec::new());

fn of(id: &ClientContextId, f: impl Fn(&mut State)) {
    let mut all = PLAYERS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|p| p.1.strong_count() > 0);
    for p in all.iter().filter(|p| p.0 == *id).filter_map(|p| p.1.upgrade()) {
        let mut s = p.lock();
        f(&mut s);
        s.update();
        drop(s);
        p.changed.notify_all();
    }
}

pub fn silence(id: &ClientContextId, silent: bool) {
    of(id, |s| s.silenced = silent);
}

pub fn suspend(id: &ClientContextId, suspended: bool) {
    of(id, |s| s.suspended = suspended);
}

impl Player {
    pub fn new(
        context: &ClientContextId,
        stream: bool,
        element: GenericCallback<PlayerEvent>,
        picture: Option<Arc<Mutex<dyn VideoFrameRenderer>>>,
        graph: Option<Arc<Mutex<dyn AudioRenderer>>>,
    ) -> Player {
        static IDS: AtomicUsize = AtomicUsize::new(1);
        let shared = Arc::new_cyclic(|weak: &Weak<Shared>| {
            let weak = weak.clone();
            let waker = weak.clone();
            let wake = move || {
                if let Some(s) = waker.upgrade() {
                    s.changed.notify_all();
                }
            };
            let input = match mse::take_source() {
                _ if stream => Input::Camera(Mutex::new(None)),
                Some(s) => {
                    s.on_change(Arc::new(wake));
                    Input::Source(s)
                }
                None => {
                    let send = move |e| {
                        if let Some(s) = weak.upgrade() {
                            s.tell(e);
                        }
                    };
                    Input::File(File::new(Box::new(send), Box::new(wake)))
                }
            };
            let state = State {
                stop: false,
                playing: false,
                suspended: false,
                muted: false,
                silenced: false,
                volume: 1.0,
                rate: 1.0,
                epoch: 0,
                start: 0,
                seeking: false,
                ready: false,
                clock: 0,
                since: None,
                tracks: [Track::default(); 2],
            };
            Shared {
                id: IDS.fetch_add(1, Ordering::Relaxed),
                state: Mutex::new(state),
                changed: Condvar::new(),
                element: Mutex::new(element),
                picture,
                graph,
                input,
            }
        });
        PLAYERS.lock().unwrap_or_else(|e| e.into_inner()).push((*context, Arc::downgrade(&shared)));
        if let Input::File(f) = &shared.input {
            f.start();
        }
        let s = shared.clone();
        let _ = std::thread::Builder::new().name("media player".into()).spawn(move || s.run());
        Player { shared }
    }

    fn change<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut s = self.shared.lock();
        let r = f(&mut s);
        s.update();
        drop(s);
        self.shared.changed.notify_all();
        r
    }

    fn file(&self) -> Result<&File, PlayerError> {
        match &self.shared.input {
            Input::File(f) => Ok(f),
            _ => Err(PlayerError::Backend("not a file".into())),
        }
    }

    fn end(&self) {
        self.change(|s| s.stop = true);
        if let Input::File(f) = &self.shared.input {
            f.stop();
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.end();
    }
}

type Done = Result<(), PlayerError>;

impl servo_media_player::Player for Player {
    fn play(&self) -> Done {
        if self.change(|s| !std::mem::replace(&mut s.playing, true) && s.ready) {
            self.shared.tell(PlayerEvent::StateChanged(PlaybackState::Playing));
        }
        Ok(())
    }

    fn pause(&self) -> Done {
        if self.change(|s| std::mem::replace(&mut s.playing, false) && s.ready) {
            self.shared.tell(PlayerEvent::StateChanged(PlaybackState::Paused));
        }
        Ok(())
    }

    fn paused(&self) -> bool {
        !self.shared.lock().playing
    }

    fn can_resume(&self) -> bool {
        true
    }

    fn stop(&self) -> Done {
        self.end();
        Ok(())
    }

    fn seek(&self, to: f64) -> Done {
        if let Input::Camera(_) = self.shared.input {
            // (Nowhere to go; the element waits for the answer.)
            self.shared.tell(PlayerEvent::SeekDone(to));
            return Ok(());
        }
        let to = time(to.max(0.0));
        self.change(|s| {
            s.epoch = s.epoch.wrapping_add(1);
            s.start = to;
            s.since = None;
            s.clock = to;
            s.seeking = true;
            s.ready = false;
            for t in &mut s.tracks {
                (t.primed, t.done) = (false, false);
            }
            // (Within the lock: the threads ask for frames of this epoch.)
            match &self.shared.input {
                Input::Camera(_) => {}
                Input::File(f) => f.seek(to, s.epoch),
                Input::Source(m) => m.set_position(to),
            }
        });
        Ok(())
    }

    fn seekable(&self) -> Vec<Range<f64>> {
        match &self.shared.input {
            Input::Camera(_) => Vec::new(),
            Input::File(_) => {
                self.shared.duration().filter(|d| *d > 0).map(|d| 0.0..seconds(d)).into_iter().collect()
            }
            Input::Source(m) => m.seekable(),
        }
    }

    fn set_mute(&self, muted: bool) -> Done {
        self.change(|s| s.muted = muted);
        Ok(())
    }

    fn muted(&self) -> bool {
        self.shared.lock().muted
    }

    fn set_volume(&self, volume: f64) -> Done {
        self.change(|s| s.volume = volume.clamp(0.0, 1.0));
        Ok(())
    }

    fn volume(&self) -> f64 {
        self.shared.lock().volume
    }

    fn set_input_size(&self, size: u64) -> Done {
        self.file()?.set_size(size);
        Ok(())
    }

    fn set_seekable(&self, seekable: bool) -> Done {
        self.file()?.set_can_seek(seekable);
        Ok(())
    }

    fn set_download_buffering_enabled(&self, _: bool) -> Done {
        Ok(())
    }

    fn set_playback_rate(&self, rate: f64) -> Done {
        // (0 stands still; backwards is not done.)
        let rate = if rate > 0.0 { rate.clamp(0.0625, 16.0) } else { 1e-6 };
        self.change(|s| {
            let now = s.now();
            s.set_clock(now);
            s.rate = rate;
        });
        Ok(())
    }

    fn playback_rate(&self) -> f64 {
        self.shared.lock().rate
    }

    fn push_data(&self, data: Vec<u8>) -> Done {
        self.file()?.push(data)
    }

    fn end_of_stream(&self) -> Done {
        self.file()?.end();
        Ok(())
    }

    fn buffered(&self) -> Vec<Range<f64>> {
        match &self.shared.input {
            Input::Camera(_) => Vec::new(),
            Input::File(f) => f.ranges(),
            Input::Source(m) => m.ranges(),
        }
    }

    /// One of the element's tracks: the first camera's is shown.
    fn set_stream(&self, id: &MediaStreamId, _: bool) -> Done {
        let (Input::Camera(c), Some(t)) = (&self.shared.input, capture::track(id.id().as_u128())) else {
            log::info!("not a camera's track");
            return Err(PlayerError::SetStreamFailed);
        };
        let mut c = c.lock().unwrap_or_else(|e| e.into_inner());
        if c.is_none() {
            *c = Some(t.view());
        }
        drop(c);
        self.shared.changed.notify_all();
        Ok(())
    }

    fn render_use_gl(&self) -> bool {
        false
    }

    fn set_audio_track(&self, _: i32, _: bool) -> Done {
        Ok(())
    }

    fn set_video_track(&self, _: i32, _: bool) -> Done {
        Ok(())
    }
}

impl MediaInstance for Player {
    fn get_id(&self) -> usize {
        self.shared.id
    }

    fn mute(&self, muted: bool) -> Result<(), MediaInstanceError> {
        self.change(|s| s.silenced = muted);
        Ok(())
    }

    fn suspend(&self) -> Result<(), MediaInstanceError> {
        self.change(|s| s.suspended = true);
        Ok(())
    }

    fn resume(&self) -> Result<(), MediaInstanceError> {
        self.change(|s| s.suspended = false);
        Ok(())
    }
}
