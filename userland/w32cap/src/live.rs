//! A camera connected to a capture window: a thread reads it while its
//! pictures are wanted, and turns them into the format asked for.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

use camera::device::{self, Mode};

use crate::cam::{self, Driver};
use crate::pix;
use crate::sys::*;

/// To the window: there is a new picture; the camera does not answer.
pub const WM_NEW: u32 = 0x8000 + 0x1c8;
pub const WM_FAILED: u32 = 0x8000 + 0x1c9;
/// How long the camera goes on after a picture was asked for: a program
/// that asks for one after the other does not start it each time.
const IDLE_MS: u32 = 2500;

/// A format and a size.
pub type Form = (u32, u32, u32);

#[derive(Default)]
struct Shot {
    /// Counts the pictures.
    number: u32,
    /// In ms, since the camera started.
    time: u32,
    form: Form,
    data: Vec<u8>,
}

pub struct Live {
    pub camera: u32,
    pub modes: Vec<Mode>,
    hwnd: u32,
    form: Lock<Form>,
    shot: Lock<Shot>,
    /// Posted for each picture, and for a failure.
    came: Event,
    wake: Event,
    done: Event,
    quit: AtomicBool,
    /// Pictures are wanted all the time.
    hold: AtomicBool,
    until: AtomicU32,
    posted: AtomicBool,
    error: AtomicU32,
}

fn is_before(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

fn ticks() -> u32 {
    unsafe { GetTickCount() }
}

impl Live {
    pub fn new(camera: u32, hwnd: u32) -> Option<Arc<Live>> {
        let modes = Driver::open().ok()?.modes(camera);
        let u = cam::usual(&modes)?;
        // What Windows' own driver starts with.
        let vga = modes.iter().any(|m| (m.width, m.height) == (640, 480));
        let form = if vga { (pix::RGB24, 640, 480) } else { (pix::RGB24, u.width, u.height) };
        let l = Arc::new(Live {
            camera,
            hwnd,
            form: Lock::new(form),
            shot: Lock::default(),
            came: Event::new(),
            wake: Event::new(),
            done: Event::new(),
            quit: AtomicBool::new(false),
            hold: AtomicBool::new(false),
            until: AtomicU32::new(ticks()),
            posted: AtomicBool::new(false),
            error: AtomicU32::new(0),
            modes,
        });
        let t = l.clone();
        spawn(move || {
            t.serve();
            t.done.post();
        })
        .then_some(l)
    }

    pub fn end(&self) {
        self.quit.store(true, Release);
        self.wake.post();
        self.done.wait(5000);
    }

    pub fn form(&self) -> Form {
        self.form.with(|f| *f)
    }

    /// Whether the camera can be made to give a format.
    pub fn can(&self, f: Form) -> bool {
        if !pix::is_rgb(f.0) {
            return self.modes.iter().any(|m| (m.format, m.width, m.height) == f);
        }
        let (w, h) = self.modes.iter().fold((0, 0), |(w, h), m| (w.max(m.width), h.max(m.height)));
        (16..=w).contains(&f.1) && (16..=h).contains(&f.2)
    }

    pub fn set_form(&self, f: Form) {
        self.form.with(|o| *o = f);
        self.shot.with(|s| s.data.clear());
        self.wake.post();
    }

    pub fn set_hold(&self, on: bool) {
        self.hold.store(on, Release);
        if on {
            self.error.store(0, Release);
        }
        self.wake.post();
    }

    fn wanted(&self) -> bool {
        self.hold.load(Acquire) || is_before(ticks(), self.until.load(Acquire))
    }

    /// The window took its WM_NEW.
    pub fn taken(&self) {
        self.posted.store(false, Release);
    }

    pub fn number(&self) -> u32 {
        self.shot.with(|s| s.number)
    }

    /// The newest picture after number `after`: its number and time.
    pub fn newest(&self, after: u32, form: &mut Form, out: &mut Vec<u8>) -> Option<(u32, u32)> {
        self.shot.with(|s| {
            (s.number != after && !s.data.is_empty()).then(|| {
                *form = s.form;
                out.clear();
                out.extend_from_slice(&s.data);
                (s.number, s.time)
            })
        })
    }

    /// Ask for a picture after number `after` and wait for it.
    pub fn wait(&self, after: u32, ms: u32) -> bool {
        self.until.store(ticks().wrapping_add(IDLE_MS.max(ms)), Release);
        self.error.store(0, Release);
        self.wake.post();
        let end = ticks().wrapping_add(ms);
        loop {
            if self.shot.with(|s| s.number != after && !s.data.is_empty()) {
                self.until.store(ticks().wrapping_add(IDLE_MS), Release);
                return true;
            }
            if self.error.load(Acquire) != 0 || !is_before(ticks(), end) {
                return false;
            }
            self.came.wait(100);
        }
    }

    /// The camera's mode for a format: in its size, or the next larger.
    fn mode(&self, (f, w, h): Form) -> Option<Mode> {
        let it = self.modes.iter().filter(|m| pix::is_rgb(f) || m.format == f);
        it.min_by_key(|m| {
            let (larger, area) = (m.width >= w && m.height >= h, m.width * m.height);
            let size = if larger { area - w * h } else { u32::MAX - area };
            (!larger, size, m.rate10() < 240, m.format == camera::MJPG)
        })
        .cloned()
    }

    fn fail(&self, e: u32) {
        if self.error.swap(e.max(1), AcqRel) == 0 {
            crate::log!("the camera does not start: {e}");
            unsafe { PostMessageW(self.hwnd, WM_FAILED, 0, 0) };
        }
        self.came.post();
        self.wake.wait(500);
    }

    fn serve(&self) {
        let mut work = pix::Work::default();
        let (mut data, mut out) = (Vec::new(), Vec::new());
        // The driver, the viewer, the mode it runs in, the format it is for.
        let mut on: Option<(Driver, u32, Form, Form)> = None;
        let (mut last, mut began) = (0, 0);
        while !self.quit.load(Acquire) {
            let form = self.form();
            if !self.wanted() || on.as_ref().is_some_and(|o| o.3 != form) {
                if let Some((d, v, ..)) = on.take() {
                    d.stop(v);
                }
                if !self.wanted() {
                    self.wake.wait(1000);
                    continue;
                }
            }
            let Some((d, v, from, _)) = &on else {
                let started = match (Driver::open(), self.mode(form)) {
                    (Ok(d), Some(m)) => d.start(self.camera, &m).map(|(v, got)| (d, v, (got.format, got.width, got.height), form)),
                    (Err(e), _) => Err(e),
                    _ => Err(device::ERROR_NOT_SUPPORTED),
                };
                match started {
                    // (Another program's viewer can have the camera in some
                    // other mode: a picture of RGB is made from any.)
                    Ok(o) if pix::is_rgb(form.0) || o.2 == form => {
                        self.error.store(0, Release);
                        crate::log!("camera {}: {:?} for {form:?}", self.camera, o.2);
                        (last, began) = (0, ticks());
                        on = Some(o);
                    }
                    Ok(o) => {
                        o.0.stop(o.1);
                        self.fail(device::ERROR_BUSY);
                    }
                    Err(e) => self.fail(e),
                }
                continue;
            };
            match d.wait(*v, last, 300) {
                Ok(p) => {
                    last = p.number;
                    if d.read(*v, &p, &mut data).is_ok() && pix::convert(&mut work, *from, &data, form, &mut out) {
                        self.shot.with(|s| {
                            // (set_form empties it after it set the form: one
                            // in the old form does not come after that.)
                            if self.form() != form {
                                return;
                            }
                            s.number = s.number.wrapping_add(1).max(1);
                            s.time = ticks().wrapping_sub(began);
                            s.form = form;
                            core::mem::swap(&mut s.data, &mut out);
                        });
                        self.came.post();
                        if self.hold.load(Acquire) && !self.posted.swap(true, AcqRel) {
                            unsafe { PostMessageW(self.hwnd, WM_NEW, 0, 0) };
                        }
                    }
                }
                Err(device::ERROR_TIMEOUT) => {}
                // Forgotten, or gone: try it again.
                Err(_) => on = None,
            }
        }
        if let Some((d, v, ..)) = on {
            d.stop(v);
        }
    }
}
