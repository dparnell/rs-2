//! `CAMERA /SELFTEST`: the driver's interface and the pictures, with every
//! camera there is. What the pictures show is checked for the test camera
//! (tools/fakecam): eight colour bars, and the picture's number in the
//! lowest eighth. PASS/FAIL lines on the serial port.

use alloc::string::String;
use alloc::vec::Vec;

use camera::device::{self, Info, Mode};
use camera::pixels::{stride, to_bgr};

use crate::cam::{usual, Driver};
use crate::{photo, trace};

struct T {
    fails: u32,
}

impl T {
    fn check(&mut self, ok: bool, what: &str) {
        trace(&[if ok { b"PASS " } else { b"FAIL " }, what.as_bytes()].concat());
        self.fails += !ok as u32;
    }
}

/// As tools/fakecam/src/picture.rs draws them.
const BARS: [[u8; 3]; 8] = [[235, 235, 235], [220, 220, 20], [20, 220, 220], [20, 220, 20], [220, 20, 220], [220, 20, 20], [20, 20, 220], [20, 20, 20]];

/// Pel (x, y) from the top, R,G,B.
fn pel(bgr: &[u8], m: &Mode, x: u32, y: u32) -> [u8; 3] {
    let at = (m.height - 1 - y) as usize * stride(m.width) + x as usize * 3;
    [bgr[at + 2], bgr[at + 1], bgr[at]]
}

/// The number a picture of the test camera shows, if it is as it should
/// be.
fn number(bgr: &[u8], m: &Mode) -> Option<u32> {
    let grey = m.format == camera::GREY;
    let line_free = |y: u32, n: u32| y.abs_diff(m.height * 3 / 4 * n / 16) > m.height / 60 + 8;
    let mut n = 0;
    for i in 0..4 {
        let p = pel(bgr, m, m.width * (2 * i + 1) / 8, m.height * 15 / 16);
        n = n << 1 | (p[1] > 128) as u32;
    }
    let y = [m.height / 2, m.height / 4].into_iter().find(|y| line_free(*y, n))?;
    for (i, want) in BARS.iter().enumerate() {
        let p = pel(bgr, m, m.width * (2 * i as u32 + 1) / 16, y);
        let want = if grey { [(want.iter().map(|v| *v as u32).sum::<u32>() / 3) as u8; 3] } else { *want };
        if p.iter().zip(&want).any(|(a, b)| a.abs_diff(*b) > 24) {
            trace(alloc::format!("bar {i} is {p:?}, not {want:?}").as_bytes());
            return None;
        }
    }
    Some(n)
}

fn name(m: &Mode) -> String {
    alloc::format!("{} {}x{}", String::from_utf8_lossy(&m.format.to_le_bytes()), m.width, m.height)
}

fn mode(t: &mut T, d: &Driver, c: &Info, m: &Mode, test: bool) {
    let what = name(m);
    let (v, run) = match d.start(c.camera, m) {
        Ok(s) => s,
        Err(e) => return t.check(false, &alloc::format!("{what}: starts (error {e})")),
    };
    let (mut raw, mut bgr) = (Vec::new(), Vec::new());
    let (mut last, mut read, mut good, mut late, mut first) = (0, 0, 0, 0, None);
    let mut error = 0;
    let mut end = device::Picture::default();
    // Two seconds of it.
    loop {
        match d.wait(v, last, 2000) {
            Ok(p) => {
                last = p.number;
                end = p;
                let f = *first.get_or_insert(p);
                match d.read(v, &p, &mut raw) {
                    Ok(()) => {
                        read += 1;
                        if to_bgr(run.format, run.width, run.height, &raw, &mut bgr) && (!test || number(&bgr, &run) == Some((p.number + p.damaged + 15) % 16)) {
                            good += 1;
                        }
                    }
                    Err(device::ERROR_TOO_LATE) => late += 1,
                    Err(e) => error = e,
                }
                if p.time - f.time >= 2000 || error != 0 {
                    break;
                }
            }
            Err(e) => {
                error = e;
                break;
            }
        }
    }
    let f = first.unwrap_or_default();
    let rate = (end.number - f.number) * 10000 / (end.time - f.time).max(1);
    let same = (run.format, run.width, run.height) == (m.format, m.width, m.height) && run.intervals.len() == 1;
    t.check(
        same && error == 0 && read >= 3 && good == read,
        &alloc::format!("{what}: {good} of {read} pictures right, {}.{} a second of {}.{}, {late} too late, {} damaged, error {error}", rate / 10, rate % 10, run.rate10() / 10, run.rate10() % 10, end.damaged),
    );
    let jpeg = photo::file(&run, &raw).and_then(|f| mmimage::jpeg::decode(&f).ok());
    t.check(jpeg.is_some_and(|i| (i.width, i.height) == (run.width, run.height)), &alloc::format!("{what}: a photograph is a JPEG file"));
    d.stop(v);
    t.check(d.wait(v, 0, 0) == Err(device::ERROR_GONE), &alloc::format!("{what}: stopped"));
}

fn viewers(t: &mut T, d: &Driver, c: &Info, modes: &[Mode]) {
    let Some(m) = usual(modes) else { return };
    let Ok((a, first)) = d.start(c.camera, m) else { return t.check(false, "the usual mode starts") };
    let other = modes.iter().find(|o| o.width != m.width).unwrap_or(m);
    let b = d.start(c.camera, other);
    t.check(b.as_ref().is_ok_and(|b| b.0 != a && b.1 == first), "a second viewer gets the mode that runs");
    let count = |d: &Driver| d.cameras().iter().find(|o| o.camera == c.camera).map_or(0, |o| o.viewers);
    t.check(count(d) == 2, "two viewers are counted");
    d.stop(a);
    t.check(b.as_ref().is_ok_and(|b| d.wait(b.0, 0, 2000).is_ok()), "the camera stays on for the second");
    // Whoever does not ask is forgotten.
    unsafe { os2::DosSleep(device::LEASE_MS as u32 + 1500) };
    t.check(count(d) == 0 && b.is_ok_and(|b| d.wait(b.0, 0, 0) == Err(device::ERROR_GONE)), "a viewer that does not ask is forgotten");
    // Off and on again, quickly.
    let ok = (0..10).all(|_| d.start(c.camera, m).map(|(v, _)| (d.wait(v, 0, 2000).is_ok(), d.stop(v)).0).unwrap_or(false));
    t.check(ok, "ten times on and off");
}

fn controls(t: &mut T, d: &Driver, c: &Info, test: bool) {
    let all: Vec<u32> = (1..=device::CONTROLS).filter(|n| d.control(c.camera, *n).is_ok()).collect();
    trace(alloc::format!("controls: {all:?}").as_bytes());
    for &n in &all {
        let Ok(v) = d.control(c.camera, n) else { continue };
        t.check(v.min <= v.value && v.value <= v.max && v.min < v.max, &alloc::format!("control {n}: {} of {} to {}, default {}", v.value, v.min, v.max, v.default));
    }
    if test && !all.is_empty() {
        t.check(all == [1, 2, 4, 10, 11, 12, 13], "the test camera's controls");
        let set = d.set_control(c.camera, device::CONTROL_BRIGHTNESS, -20);
        t.check(set.is_ok() && d.control(c.camera, device::CONTROL_BRIGHTNESS).is_ok_and(|v| (v.value, v.min, v.max) == (-20, -64, 64)), "a negative brightness is set");
        t.check(d.set_control(c.camera, device::CONTROL_BRIGHTNESS, 500).is_err(), "one it does not have is refused");
        let _ = d.set_control(c.camera, device::CONTROL_BRIGHTNESS, 0);
        t.check(d.control(c.camera, device::CONTROL_ZOOM) == Err(device::ERROR_NOT_SUPPORTED), "no zoom");
    }
}

pub fn run() -> u32 {
    let mut t = T { fails: 0 };
    let Ok(d) = Driver::open() else {
        t.check(false, "the driver is there");
        return done(&t);
    };
    let list = d.cameras();
    t.check(!list.is_empty() && d.count().is_ok_and(|c| c.0 as usize == list.len()), &alloc::format!("{} camera(s)", list.len()));
    t.check(d.call(0x7f, &[], &mut []).is_err() && d.call(device::MODE, &[], &mut []).is_err(), "nonsense is refused");
    t.check(d.wait(12345, 0, 0) == Err(device::ERROR_GONE), "an unknown viewer");
    for c in &list {
        let modes = d.modes(c.camera);
        let test = (c.vendor, c.product) == (0x1b36, 0x3252);
        t.check(!modes.is_empty() && modes.len() == c.modes as usize, &alloc::format!("{}: {} modes", c.name, modes.len()));
        t.check(d.start(c.camera, &Mode { format: 1, width: 2, height: 3, ..Default::default() }) == Err(device::ERROR_PARAMETER), "a mode it does not have");
        controls(&mut t, &d, c, test);
        for m in &modes {
            mode(&mut t, &d, c, m, test);
        }
        viewers(&mut t, &d, c, &modes);
    }
    if let [a, b, ..] = &list[..] {
        // Two cameras in one device: one at a time.
        let (ma, mb) = (d.modes(a.camera), d.modes(b.camera));
        if let (true, Some(ma), Some(mb)) = ((a.vendor, a.product) == (b.vendor, b.product), ma.first(), mb.first()) {
            let va = d.start(a.camera, ma);
            t.check(va.is_ok() && d.start(b.camera, mb) == Err(device::ERROR_BUSY), "the other camera of a device that is on is busy");
            if let Ok((v, _)) = va {
                d.stop(v);
            }
            let vb = d.start(b.camera, mb);
            t.check(vb.is_ok(), "and starts after it");
            if let Ok((v, _)) = vb {
                d.stop(v);
            }
        }
    }
    done(&t)
}

fn done(t: &T) -> u32 {
    trace(alloc::format!("camera selftest done: {} failure(s)", t.fails).as_bytes());
    t.fails
}
