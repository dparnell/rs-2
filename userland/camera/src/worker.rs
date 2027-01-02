//! The thread that gets the pictures: it finds the cameras, starts the one
//! wanted, turns its pictures into bitmaps and tells the window. What both
//! threads use is in [`Shared`], behind a lock.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use camera::device::{self, Info, Mode};

use crate::cam::{self, Driver};
use pmkit::{post, WM_USER};

/// Posted to the window: a new picture; something else has changed.
pub const WM_PICTURE: u32 = WM_USER + 1;
pub const WM_CHANGED: u32 = WM_USER + 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Looking,
    NoDriver,
    NoCamera,
    /// The camera does not start, or sends nothing: the error.
    Failed(u32),
    Busy,
    On,
}

/// What the user wants to see.
#[derive(Clone, Default)]
pub struct Want {
    /// The camera's name (they have no lasting number); any if empty or
    /// not there.
    pub camera: Vec<u8>,
    /// Which of those with that name.
    pub nth: usize,
    /// Format, width, height; the usual one if the camera has none such.
    pub mode: (u32, u32, u32),
    pub mirror: bool,
}

#[derive(Default)]
pub struct Shared {
    pub want: Want,
    /// `want` has changed: start again.
    pub again: bool,
    pub quit: bool,
    pub state: State,
    pub cameras: Vec<Info>,
    /// The camera shown, and the mode it runs in.
    pub current: Option<Info>,
    pub mode: Option<Mode>,
    /// The picture, bottom row first in B,G,R; its size.
    pub bgr: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The same as the camera sent it.
    pub raw: Vec<u8>,
    /// Pictures a second, times 10, and those lost.
    pub rate: u32,
    pub damaged: u32,
    /// A WM_PICTURE is on its way.
    posted: bool,
}

pub struct Lock {
    sem: AtomicU32,
    data: UnsafeCell<Option<Shared>>,
}

unsafe impl Sync for Lock {}

static SHARED: Lock = Lock { sem: AtomicU32::new(0), data: UnsafeCell::new(None) };
static WINDOW: AtomicU32 = AtomicU32::new(0);

pub struct Guard;

impl Deref for Guard {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        unsafe { (*SHARED.data.get()).as_ref().unwrap() }
    }
}

impl DerefMut for Guard {
    fn deref_mut(&mut self) -> &mut Shared {
        unsafe { (*SHARED.data.get()).as_mut().unwrap() }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe { os2::DosReleaseMutexSem(SHARED.sem.load(Ordering::Relaxed)) };
    }
}

pub fn shared() -> Guard {
    unsafe { os2::DosRequestMutexSem(SHARED.sem.load(Ordering::Relaxed), u32::MAX) };
    Guard
}

/// Start the thread; `window` is told.
pub fn start(window: u32, want: Want) -> u32 {
    let (mut sem, mut tid) = (0, 0);
    unsafe {
        *SHARED.data.get() = Some(Shared { want, ..Default::default() });
        os2::DosCreateMutexSem(core::ptr::null(), &mut sem, 0, 0);
        SHARED.sem.store(sem, Ordering::Relaxed);
        WINDOW.store(window, Ordering::Relaxed);
        os2::DosCreateThread(&mut tid, thread, 0, 0, 256 * 1024);
    }
    tid
}

/// End it, and with it the camera.
pub fn stop(mut tid: u32) {
    shared().quit = true;
    unsafe { os2::DosWaitThread(&mut tid, 0) };
}

fn tell(what: u32) {
    post(WINDOW.load(Ordering::Relaxed), what, 0, 0);
}

fn set_state(s: State) {
    let mut g = shared();
    if g.state != s {
        g.state = s;
        if s != State::On {
            g.mode = None;
            g.rate = 0;
        }
        drop(g);
        tell(WM_CHANGED);
    }
}

fn now() -> u32 {
    let mut ms = 0u32;
    // QSV_MS_COUNT.
    unsafe { os2::DosQuerySysInfo(14, 14, &mut ms, 4) };
    ms
}

/// Wait `ms`, or until something is asked for.
fn rest(ms: u32) {
    for _ in 0..ms / 50 {
        let g = shared();
        if g.quit || g.again {
            return;
        }
        drop(g);
        unsafe { os2::DosSleep(50) };
    }
}

unsafe extern "C" fn thread(_: u32) {
    while !shared().quit {
        shared().again = false;
        let Ok(d) = Driver::open() else {
            set_state(State::NoDriver);
            rest(2000);
            continue;
        };
        let (_, changes) = d.count().unwrap_or_default();
        let cameras = d.cameras();
        let (info, want) = {
            let mut g = shared();
            let w = g.want.clone();
            let info = cameras.iter().filter(|c| c.name.as_bytes() == w.camera).nth(w.nth).or(cameras.first()).cloned();
            g.cameras = cameras;
            g.current = info.clone();
            (info, w)
        };
        let Some(info) = info else {
            set_state(State::NoCamera);
            rest(500);
            continue;
        };
        let modes = d.modes(info.camera);
        let mode = modes.iter().find(|m| (m.format, m.width, m.height) == want.mode).or_else(|| cam::usual(&modes));
        let Some(mode) = mode else {
            set_state(State::Failed(device::ERROR_NOT_SUPPORTED));
            rest(2000);
            continue;
        };
        match d.start(info.camera, mode) {
            Ok((viewer, mode)) => {
                shared().mode = Some(mode.clone());
                let e = watch(&d, viewer, &mode, changes);
                d.stop(viewer);
                if let Some(s) = e {
                    set_state(s);
                    rest(1000);
                }
            }
            Err(device::ERROR_BUSY) => {
                set_state(State::Busy);
                rest(1000);
            }
            Err(e) => {
                set_state(State::Failed(e));
                rest(2000);
            }
        }
    }
}

/// Show the camera's pictures until something else is wanted (None) or it
/// stops.
fn watch(d: &Driver, viewer: u32, mode: &Mode, changes: u32) -> Option<State> {
    let (mut raw, mut bgr) = (Vec::new(), Vec::new());
    let (mut last, mut seen, mut looked) = (0, now(), now());
    // For the rate: since when, and the number then.
    let mut since: Option<(u32, u32)> = None;
    loop {
        let mirror = {
            let g = shared();
            if g.quit || g.again {
                return None;
            }
            g.want.mirror
        };
        let t = now();
        if t.wrapping_sub(looked) > 1000 {
            looked = t;
            if d.count().is_ok_and(|c| c.1 != changes) {
                // One came or went: perhaps the one wanted.
                let g = shared();
                let own = g.current.as_ref().map_or(0, |c| c.camera);
                drop(g);
                let list = d.cameras();
                if !list.iter().any(|c| c.camera == own) {
                    return Some(State::Looking);
                }
                shared().cameras = list;
            }
        }
        let p = match d.wait(viewer, last, 500) {
            Ok(p) => p,
            Err(device::ERROR_TIMEOUT) if t.wrapping_sub(seen) < 6000 => continue,
            Err(device::ERROR_GONE) => return Some(State::Looking),
            Err(e) => return Some(State::Failed(e)),
        };
        last = p.number;
        match d.read(viewer, &p, &mut raw) {
            Ok(()) => {}
            Err(device::ERROR_TOO_LATE) => continue,
            Err(device::ERROR_GONE) => return Some(State::Looking),
            Err(e) => return Some(State::Failed(e)),
        }
        seen = now();
        if !camera::pixels::to_bgr(mode.format, mode.width, mode.height, &raw, &mut bgr) {
            continue;
        }
        if mirror {
            turn(&mut bgr, mode.width);
        }
        let (from, number) = *since.get_or_insert((p.time, p.number));
        let mut g = shared();
        core::mem::swap(&mut g.bgr, &mut bgr);
        core::mem::swap(&mut g.raw, &mut raw);
        (g.width, g.height, g.damaged) = (mode.width, mode.height, p.damaged);
        let ms = p.time.wrapping_sub(from);
        let mut changed = g.state != State::On;
        if ms >= 2000 {
            g.rate = (p.number - number) * 10000 / ms;
            since = Some((p.time, p.number));
            changed = true;
        }
        g.state = State::On;
        let post = !core::mem::replace(&mut g.posted, true);
        drop(g);
        if changed {
            tell(WM_CHANGED);
        }
        if post {
            tell(WM_PICTURE);
        }
    }
}

/// The window has seen WM_PICTURE.
pub fn seen() {
    shared().posted = false;
}

/// Left and right swapped.
pub fn turn(bgr: &mut [u8], width: u32) {
    let w = width as usize;
    for row in bgr.chunks_exact_mut(camera::pixels::stride(width)) {
        let p = row[..w * 3].as_chunks_mut::<3>().0;
        p.reverse();
    }
}
