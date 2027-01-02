//! Cameras for web pages (docs/SERVO.md "Cameras").
//!
//! A [`Source`] is a camera that is on: a thread that takes its pictures. It
//! belongs to the page that asked. Each [`Track`] is a use of it that the page
//! can stop; with the last one the camera goes off. Players take the pictures
//! through a [`Viewer`].

mod choose;
#[cfg(feature = "device")]
mod driver;
#[cfg(not(feature = "device"))]
#[path = "made_up.rs"]
mod driver;
mod rights;
#[cfg(all(test, not(feature = "device")))]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Weak, mpsc};
use std::time::{Duration, Instant};

use camera::device::{self, Mode};

pub use choose::{Most, Name, Number, Refused, Setting, Wanted, choose, most};
use driver::Driver;
pub use rights::{Page, allowed, answer, ask, asked, forget_all};

/// No picture for so long: the camera is as good as gone.
const SILENT: Duration = Duration::from_secs(10);

pub(crate) fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    number: u32,
    pub name: String,
    /// What the site knows it by: another name for each site, so that two
    /// cannot tell that they have the same visitor.
    pub id: String,
    pub group: String,
    pub modes: Vec<Mode>,
}

static KEY: LazyLock<Mutex<(u64, u64)>> = LazyLock::new(|| {
    use std::hash::{BuildHasher, RandomState};
    Mutex::new((RandomState::new().hash_one(0), RandomState::new().hash_one(1)))
});

/// The secret that cameras' names for sites are made with. Keep it (see
/// [`set_key`]), and a site knows its camera again the next time.
pub fn key() -> (u64, u64) {
    *lock(&KEY)
}

pub fn set_key(k: (u64, u64)) {
    *lock(&KEY) = k;
}

#[allow(deprecated)]
fn name_for(site: &str, what: &str) -> String {
    use std::hash::{Hash, Hasher, SipHasher};
    let (a, b) = key();
    let half = |n: u8| {
        let mut h = SipHasher::new_with_keys(a, b);
        (n, site, what).hash(&mut h);
        h.finish()
    };
    format!("{:016x}{:016x}", half(0), half(1))
}

/// The cameras there are, as `p` may know them.
pub fn cameras(p: &Page) -> Vec<Camera> {
    let Ok(d) = Driver::open() else { return Vec::new() };
    // (A page without a site has names of its own.)
    let site = p.site.as_deref().unwrap_or(&p.page);
    let mut same: HashMap<(u16, u16), u32> = HashMap::new();
    let all = d.cameras().into_iter().map(|i| {
        let n = same.entry((i.vendor, i.product)).or_default();
        *n += 1;
        let what = format!("{:04x}:{:04x}:{n}", i.vendor, i.product);
        Camera { number: i.camera, id: name_for(site, &what), group: name_for(site, &format!("group {what}")), modes: d.modes(i.camera), name: i.name }
    });
    all.filter(|c| !c.modes.is_empty()).collect()
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// The top row first, 4 bytes a pel.
    pub bgra: Arc<Vec<u8>>,
    /// From 1.
    number: u64,
}

#[derive(Default)]
struct State {
    frame: Option<Arc<Frame>>,
    viewers: usize,
    /// The camera is to run so from now on.
    change: Option<Setting>,
    over: bool,
}

struct Source {
    page: Page,
    setting: Mutex<Setting>,
    state: Mutex<State>,
    changed: Condvar,
    stop: AtomicBool,
    tracks: Mutex<Vec<Weak<Track>>>,
}

static SOURCES: Mutex<Vec<Weak<Source>>> = Mutex::new(Vec::new());
static TRACKS: LazyLock<Mutex<HashMap<u128, Weak<Track>>>> = LazyLock::new(Mutex::default);
static USE: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

/// `f` is called when a camera goes on or off, by any thread.
pub fn on_use(f: impl Fn() + Send + 'static) {
    *lock(&USE) = Some(Box::new(f));
}

fn use_changed() {
    if let Some(f) = &*lock(&USE) {
        f();
    }
}

fn sources() -> Vec<Arc<Source>> {
    let mut all = lock(&SOURCES);
    all.retain(|s| s.strong_count() > 0);
    all.iter().filter_map(Weak::upgrade).filter(|s| !lock(&s.state).over).collect()
}

/// The pages that have a camera on, with the camera's name.
pub fn in_use() -> Vec<(Page, String)> {
    let mut all: Vec<_> = sources().iter().map(|s| (s.page.clone(), lock(&s.setting).camera.name.clone())).collect();
    all.sort_by(|a, b| (&a.0.view, &a.0.page, &a.1).cmp(&(&b.0.view, &b.0.page, &b.1)));
    all.dedup();
    all
}

impl Source {
    /// The camera goes off; the tracks end, and say so if `tell`.
    fn end(&self, tell: bool) {
        self.stop.store(true, Ordering::SeqCst);
        let tracks: Vec<_> = lock(&self.tracks).iter().filter_map(Weak::upgrade).collect();
        for t in tracks {
            let was = t.live.swap(false, Ordering::SeqCst);
            let f = lock(&t.ended).take();
            if was && tell && let Some(f) = f {
                f();
            }
        }
        self.changed.notify_all();
    }

    /// The thread. `ready` hears whether the camera went on.
    fn run(self: &Arc<Source>, ready: mpsc::Sender<Result<(), u32>>) {
        let setting = lock(&self.setting).clone();
        let on = Driver::open().and_then(|d| d.start(setting.camera.number, &setting.mode).map(|v| (d, v)));
        let (driver, mut running) = match on {
            Ok(v) => v,
            Err(e) => {
                lock(&self.state).over = true;
                let _ = ready.send(Err(e));
                return;
            }
        };
        lock(&SOURCES).push(Arc::downgrade(self));
        use_changed();
        // (Nobody waits any more: `stop` is set already.)
        let _ = ready.send(Ok(()));
        drop(ready);
        let (mut last, mut number, mut due) = (0, 0, Instant::now());
        let mut heard = Instant::now();
        let (mut raw, mut bgr) = (Vec::new(), Vec::new());
        while !self.stop.load(Ordering::SeqCst) {
            if let Some(s) = lock(&self.state).change.take() {
                driver.stop(running.0);
                last = 0;
                match driver.start(s.camera.number, &s.mode) {
                    Ok(v) => running = v,
                    Err(_) => {
                        self.end(true);
                        self.off();
                        return;
                    }
                }
            }
            let p = match driver.wait(running.0, last, 250) {
                Ok(p) => p,
                Err(device::ERROR_TIMEOUT) if heard.elapsed() < SILENT => continue,
                Err(_) => {
                    self.end(true);
                    break;
                }
            };
            (last, heard) = (p.number, Instant::now());
            let s = lock(&self.setting).clone();
            // Fewer pictures than the camera sends, if fewer were asked for.
            let every = Duration::from_secs_f64(1.0 / s.rate.clamp(0.01, 1000.0));
            if lock(&self.state).viewers == 0 || heard + every / 4 < due {
                continue;
            }
            due = (due + every).max(heard);
            let m = &running.1;
            // (Gone already, or damaged: the next one comes.)
            if driver.read(running.0, &p, &mut raw).is_err() || !camera::pixels::to_bgr(m.format, m.width, m.height, &raw, &mut bgr) {
                continue;
            }
            number += 1;
            let bgra = Arc::new(picture(&bgr, (m.width, m.height), (s.width, s.height)));
            lock(&self.state).frame = Some(Arc::new(Frame { width: s.width, height: s.height, bgra, number }));
            self.changed.notify_all();
        }
        driver.stop(running.0);
        self.off();
    }

    fn off(&self) {
        let mut s = lock(&self.state);
        (s.over, s.frame) = (true, None);
        drop(s);
        self.changed.notify_all();
        use_changed();
    }
}

/// A bitmap's rows (B,G,R, the bottom one first) as B,G,R,A from the top, the
/// middle of them in the other size's shape, scaled to it.
fn picture(bgr: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let row = camera::pixels::stride(from.0);
    let (w, h) = (from.0 as usize, from.1 as usize);
    let (tw, th) = (to.0 as usize, to.1 as usize);
    let mut out = vec![255; tw * th * 4];
    if from == to {
        for (d, s) in out.chunks_exact_mut(w * 4).zip(bgr.chunks_exact(row).rev()) {
            for (d, s) in d.as_chunks_mut::<4>().0.iter_mut().zip(s.as_chunks::<3>().0) {
                *d = [s[0], s[1], s[2], 255];
            }
        }
        return out;
    }
    // Places in 1/256 pels, each new pel a mix of four.
    let scale = (w as f64 / tw as f64).min(h as f64 / th as f64);
    let places = |n: usize, of: usize| -> Vec<(usize, usize, u32)> {
        let first = (of as f64 - n as f64 * scale) / 2.0;
        let at = |i: usize| ((first + (i as f64 + 0.5) * scale - 0.5).clamp(0.0, (of - 1) as f64) * 256.0) as usize;
        (0..n).map(at).map(|p| (p >> 8, ((p >> 8) + 1).min(of - 1), (p & 255) as u32)).collect()
    };
    let across = places(tw, w);
    for (line, (y0, y1, fy)) in out.chunks_exact_mut(tw * 4).zip(places(th, h)) {
        let (a, b) = (&bgr[(h - 1 - y0) * row..][..w * 3], &bgr[(h - 1 - y1) * row..][..w * 3]);
        for (d, &(x0, x1, fx)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&across) {
            for c in 0..3 {
                let mix = |l: &[u8]| l[x0 * 3 + c] as u32 * (256 - fx) + l[x1 * 3 + c] as u32 * fx;
                d[c] = ((mix(a) * (256 - fy) + mix(b) * fy) >> 16) as u8;
            }
        }
    }
    out
}

/// Why a camera did not go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// It was pulled out meanwhile.
    Gone,
    Busy,
    Error(u32),
}

/// A use of a camera: what a MediaStreamTrack stands for.
pub struct Track {
    number: u128,
    source: Arc<Source>,
    live: AtomicBool,
    enabled: AtomicBool,
    ended: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Track {
    fn new(number: u128, source: Arc<Source>, like: Option<&Track>) -> Arc<Track> {
        // (Under the lock: a track of a source that ends just now ends too.)
        let mut all = lock(&source.tracks);
        let live = like.is_none_or(Track::live) && !source.stop.load(Ordering::SeqCst);
        let t = Arc::new(Track { number, source: source.clone(), live: live.into(), enabled: like.is_none_or(Track::enabled).into(), ended: Mutex::new(None) });
        all.retain(|t| t.strong_count() > 0);
        all.push(Arc::downgrade(&t));
        drop(all);
        lock(&TRACKS).insert(number, Arc::downgrade(&t));
        t
    }

    /// Another use of the same camera. `number` is for [`track`].
    pub fn another(&self, number: u128) -> Arc<Track> {
        Track::new(number, self.source.clone(), Some(self))
    }

    pub fn live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }

    /// Stopped by the page: [`Track::on_end`] is not called.
    pub fn stop(&self) {
        self.live.store(false, Ordering::SeqCst);
        let f = lock(&self.ended).take();
        drop(f);
        // (Collected: one of them may be dropped here, which takes the lock.)
        let all: Vec<_> = lock(&self.source.tracks).iter().filter_map(Weak::upgrade).collect();
        if !all.iter().any(|t| t.live()) {
            self.source.end(false);
        }
        self.source.changed.notify_all();
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// One that is not enabled gives black pictures.
    pub fn enable(&self, on: bool) {
        self.enabled.store(on, Ordering::SeqCst);
    }

    /// `f` is called, by some thread, when the track ends by itself: the
    /// camera is gone, or the user switched it off.
    pub fn on_end(&self, f: impl FnOnce() + Send + 'static) {
        *lock(&self.ended) = Some(Box::new(f));
        if !self.live() && let Some(f) = lock(&self.ended).take() {
            f();
        }
    }

    pub fn setting(&self) -> Setting {
        lock(&self.source.setting).clone()
    }

    /// Other constraints for the camera that is on.
    pub fn apply(&self, wanted: &Wanted) -> Result<(), Refused> {
        let s = choose(&[self.setting().camera], wanted)?;
        let mut old = lock(&self.source.setting);
        if s.mode != old.mode {
            lock(&self.source.state).change = Some(s.clone());
        }
        *old = s;
        Ok(())
    }

    pub fn view(self: &Arc<Track>) -> Viewer {
        lock(&self.source.state).viewers += 1;
        Viewer { track: self.clone(), last: 0 }
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        lock(&TRACKS).remove(&self.number);
        if self.live() {
            self.stop();
        }
    }
}

/// The track that was made with this number.
pub fn track(number: u128) -> Option<Arc<Track>> {
    lock(&TRACKS).get(&number).and_then(Weak::upgrade)
}

/// Switch a camera on for `page`. Takes as long as the camera does.
pub fn open(page: &Page, setting: Setting, number: u128) -> Result<Arc<Track>, Failed> {
    let source = Arc::new(Source { page: page.clone(), setting: Mutex::new(setting), state: Mutex::default(), changed: Condvar::new(), stop: AtomicBool::new(false), tracks: Mutex::default() });
    let (ready, answer) = mpsc::channel();
    // (The thread must not keep what tracks keep: with the last of them gone
    // the camera goes off.)
    let s = source.clone();
    std::thread::Builder::new().name("camera".into()).spawn(move || s.run(ready)).map_err(|_| Failed::Error(8))?;
    match answer.recv().unwrap_or(Err(device::ERROR_FAILED)) {
        Ok(()) => Ok(Track::new(number, source, None)),
        Err(device::ERROR_GONE) => Err(Failed::Gone),
        Err(device::ERROR_BUSY) => Err(Failed::Busy),
        Err(e) => Err(Failed::Error(e)),
    }
}

/// Takes a track's pictures.
pub struct Viewer {
    track: Arc<Track>,
    last: u64,
}

pub enum Next {
    Frame(Arc<Frame>),
    /// Not within the time.
    Nothing,
    Ended,
}

impl Viewer {
    /// The newest picture, if there is one not seen yet, else the next.
    pub fn next(&mut self, at_most: Duration) -> Next {
        let until = Instant::now() + at_most;
        let mut s = lock(&self.track.source.state);
        loop {
            if s.over || !self.track.live() {
                return Next::Ended;
            }
            if let Some(f) = s.frame.clone().filter(|f| f.number != self.last) {
                drop(s);
                self.last = f.number;
                if self.track.enabled() {
                    return Next::Frame(f);
                }
                let black = [0, 0, 0, 255].repeat(f.bgra.len() / 4);
                return Next::Frame(Arc::new(Frame { bgra: Arc::new(black), ..*f }));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Next::Nothing;
            }
            s = self.track.source.changed.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        lock(&self.track.source.state).viewers -= 1;
    }
}

/// A page is not shown any more (but may be again): its cameras go off.
pub fn page_hidden(page: &str) {
    sources().iter().filter(|s| s.page.page == page).for_each(|s| s.end(true));
}

/// A page is gone, and what was said about it.
pub fn page_gone(page: &str) {
    page_hidden(page);
    rights::page_gone(page);
    lock(&WATCHERS).retain(|w| w.0 != page);
}

/// A tab is closed.
pub fn view_gone(view: &str) {
    sources().iter().filter(|s| s.page.view == view).for_each(|s| s.end(false));
}

/// The user switches off the cameras of a tab; its pages have to be loaded
/// again before they can ask again.
pub fn switch_off(view: &str) {
    for s in sources().iter().filter(|s| s.page.view == view) {
        rights::revoke(&s.page);
        s.end(true);
    }
}

/// All cameras go off, before the program ends.
pub fn end_all() {
    let all = sources();
    all.iter().for_each(|s| s.end(false));
    let until = Instant::now() + Duration::from_secs(2);
    while all.iter().any(|s| !lock(&s.state).over) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
}

type Watcher = (String, Box<dyn Fn() + Send>);
static WATCHERS: Mutex<Vec<Watcher>> = Mutex::new(Vec::new());

/// `f` is called when a camera is plugged in or out, until `page` is gone.
pub fn watch(page: &str, f: impl Fn() + Send + 'static) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    lock(&WATCHERS).push((page.into(), Box::new(f)));
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let look = || {
        let now = || Driver::open().and_then(|d| d.changes()).ok();
        let mut last = now();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if lock(&WATCHERS).is_empty() {
                continue;
            }
            let n = now();
            if n != last {
                last = n;
                lock(&WATCHERS).iter().for_each(|w| (w.1)());
            }
        }
    };
    let _ = std::thread::Builder::new().name("camera watch".into()).spawn(look);
}
