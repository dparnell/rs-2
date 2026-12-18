//! Touch screens: what IBM's TOUCH.SYS does for its touch displays, for
//! the panels rs2's drivers find (virtio-input multitouch devices,
//! VIOINPUT.KMD; any module that registers an input device with
//! `INPUT_TOUCH` and calls `ddk_input_touch`).
//!
//! A report is a contact (or none), its raw position on the panel and its
//! pressure (0-255; devices that measure none report 255 while touched).
//! The layer turns reports into the pointer's motion and button 1, as
//! IBM's driver does with the settings of the Touch object (TCP.DLL's
//! pages, `docs/WPS.md`):
//!
//! - calibration: an affine map from the panel's raw position to the
//!   screen, which CALIBRAT.EXE measures with targets (identity until
//!   then);
//! - XY offset: where the pointer sits relative to the finger (in
//!   4095ths of the screen);
//! - thresholds: below On Screen the finger is not seen; above it the
//!   pointer follows; Button Down presses button 1, and it is released
//!   when the pressure falls below Button Up (On Screen < Button Up <
//!   Button Down);
//! - click locking: a press holds the pointer where it went down until the
//!   finger leaves the click-lock area (a square, its side in 4095ths of
//!   the screen), so that a click does not become a drag; double click
//!   locking puts a second press within the click-lock time and area on
//!   the first one's point, so double clicks land on one spot;
//! - filters (vibration): Default and Medium average positions lightly,
//!   Slow heavily, Fast not at all; report rate: Slow, Medium and Fast
//!   pass at most 25, 50 and 100 motions a second, Rapid all of them;
//! - mouse emulation: off, touches do not move the pointer (the raw
//!   reports stay readable from `TOUCH$`);
//! - sound feedback: a click from the PC speaker at each press.
//!
//! `\DEV\TOUCH$` (category 0x81) reads and sets all of it: functions
//! 0x40/0x41 the settings (IBM's 26-byte structure, TCP.DLL's order),
//! 0x42/0x43 the calibration (six i32, 16.16 fixed point), 0x44 the last
//! raw report (for CALIBRAT), 0x45 calibration mode (reports move nothing
//! while CALIBRAT measures; it ends by itself 60 s after the last 0x44).
//! The shell restores the saved settings at its start (PMWP, `PM_Touch`
//! in OS2.INI).

use crate::api::ioctl::{put_data, Req};
use crate::api::{err, Ctx};
use crate::sync::SpinLock;

/// IBM's settings (TCP.DLL's `tdd_settings`, 13 words), in its order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settings {
    /// Pressure thresholds, 0-255.
    pub on_screen: u16,
    pub button_up: u16,
    pub button_down: u16,
    /// The click-lock area's side, 4095ths of the screen (0-410).
    pub lock_area: u16,
    /// The click-lock time, ms (0-1000).
    pub lock_time: u16,
    /// 0 no click locking, 1 single, 2 double.
    pub lock_mode: u16,
    /// The pointer's offset from the finger, 4095ths of the screen (y
    /// down).
    pub x_offset: i16,
    pub y_offset: i16,
    pub reserved: u16,
    /// 0 Default, 1 Slow, 2 Medium, 3 Fast.
    pub filter: u16,
    /// 0 Slow, 1 Medium, 2 Fast, 3 Rapid.
    pub rate: u16,
    pub mouse_emulation: u16,
    pub sound: u16,
}

/// TCP.DLL's defaults (`def_tdd_settings`).
pub const DEFAULTS: Settings = Settings {
    on_screen: 46,
    button_up: 80,
    button_down: 96,
    lock_area: 300,
    lock_time: 500,
    lock_mode: 2,
    x_offset: 0,
    y_offset: 0,
    reserved: 0,
    filter: 0,
    rate: 3,
    mouse_emulation: 1,
    sound: 1,
};

impl Settings {
    pub fn bytes(&self) -> [u8; 26] {
        let w = [
            self.on_screen,
            self.button_up,
            self.button_down,
            self.lock_area,
            self.lock_time,
            self.lock_mode,
            self.x_offset as u16,
            self.y_offset as u16,
            self.reserved,
            self.filter,
            self.rate,
            self.mouse_emulation,
            self.sound,
        ];
        let mut b = [0u8; 26];
        for (i, v) in w.iter().enumerate() {
            b[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// From the structure; None when a value is out of range.
    pub fn from_bytes(b: &[u8]) -> Option<Settings> {
        if b.len() < 26 {
            return None;
        }
        let w = |i: usize| u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
        let s = Settings {
            on_screen: w(0),
            button_up: w(1),
            button_down: w(2),
            lock_area: w(3),
            lock_time: w(4),
            lock_mode: w(5),
            x_offset: w(6) as i16,
            y_offset: w(7) as i16,
            reserved: w(8),
            filter: w(9),
            rate: w(10),
            mouse_emulation: (w(11) != 0) as u16,
            sound: (w(12) != 0) as u16,
        };
        let ok = s.on_screen <= 255
            && s.button_up <= 255
            && s.button_down <= 255
            && s.on_screen < s.button_up
            && s.button_up < s.button_down
            && s.lock_area <= 4095
            && s.lock_time <= 10_000
            && s.lock_mode <= 2
            && (-4095..=4095).contains(&s.x_offset)
            && (-4095..=4095).contains(&s.y_offset)
            && s.filter <= 3
            && s.rate <= 3;
        ok.then_some(s)
    }
}

/// Raw panel position (0..=65535 both ways) to the screen (0..=65535):
/// x' = (a*x + b*y) / 65536 + c, y' = (d*x + e*y) / 65536 + f.
pub const IDENTITY: [i32; 6] = [65536, 0, 0, 0, 65536, 0];

struct State {
    settings: Settings,
    cal: [i32; 6],
    /// Calibration mode: reports move nothing (until this uptime, ms).
    calibrating_until: u64,
    /// The last raw report: sequence number, contact, pressure, position.
    seq: u32,
    raw_contact: bool,
    raw_z: u16,
    raw: (u32, u32),
    /// Touch devices that reported, and the last one's handle.
    devices: u32,
    last_handle: u32,
    // Tracking.
    touching: bool,
    down: bool,
    /// Filtered screen position (0..=65535, 8 fraction bits).
    filt: (i64, i64),
    /// Where the pointer was last put, and when.
    out: (u32, u32),
    out_at: u64,
    /// Click locking: the locked point while a press holds it.
    locked: Option<(u32, u32)>,
    /// Double click locking: the last press's point and its release time.
    last_click: Option<((u32, u32), u64)>,
    /// The speaker is on until this uptime (ms).
    beep_until: u64,
}

static STATE: SpinLock<State> = SpinLock::new(State {
    settings: DEFAULTS,
    cal: IDENTITY,
    calibrating_until: 0,
    seq: 0,
    raw_contact: false,
    raw_z: 0,
    raw: (0, 0),
    devices: 0,
    last_handle: 0,
    touching: false,
    down: false,
    filt: (0, 0),
    out: (0, 0),
    out_at: 0,
    locked: None,
    last_click: None,
    beep_until: 0,
});

const FULL: u32 = 65535;

/// Clamp to the screen.
fn clamp(v: i64) -> u32 {
    v.clamp(0, FULL as i64) as u32
}

/// The calibrated screen position of a raw one (both 0..=65535).
fn calibrate(cal: &[i32; 6], (x, y): (u32, u32)) -> (i64, i64) {
    let (x, y) = (x as i64, y as i64);
    let sx = (cal[0] as i64 * x + cal[1] as i64 * y) / 65536 + cal[2] as i64;
    let sy = (cal[3] as i64 * x + cal[4] as i64 * y) / 65536 + cal[5] as i64;
    (sx, sy)
}

/// 4095ths of the screen to 65535ths.
fn of_screen(v: i64) -> i64 {
    v * FULL as i64 / 4095
}

/// PC speaker on at `hz` (PIT channel 2).
fn speaker_on(hz: u32) {
    use crate::arch::{inb, outb};
    let div = (1_193_182 / hz.max(20)).min(0xffff) as u16;
    unsafe {
        outb(0x43, 0xb6);
        outb(0x42, div as u8);
        outb(0x42, (div >> 8) as u8);
        outb(0x61, inb(0x61) | 0x03);
    }
}

fn speaker_off() {
    use crate::arch::{inb, outb};
    unsafe { outb(0x61, inb(0x61) & !0x03) };
}

/// Timer tick: the click's sound ends.
pub fn tick() {
    let now = crate::irq::uptime_ms();
    let Some(mut s) = STATE.try_lock() else { return };
    if s.beep_until != 0 && now >= s.beep_until {
        s.beep_until = 0;
        drop(s);
        speaker_off();
    }
}

/// A report from a touch device (`ddk_input_touch`): raw position `x` in
/// 0..=`max_x`, `y` in 0..=`max_y`, pressure `z` 0..=255.
pub fn report(handle: u32, contact: bool, x: u32, y: u32, max_x: u32, max_y: u32, z: u32) {
    let now = crate::irq::uptime_ms();
    let raw = ((x as u64 * FULL as u64 / max_x as u64) as u32, (y as u64 * FULL as u64 / max_y as u64) as u32);
    let z = if contact { z.min(255) as u16 } else { 0 };
    let mut s = STATE.lock();
    s.seq = s.seq.wrapping_add(1);
    s.raw_contact = contact;
    s.raw_z = z;
    s.raw = raw;
    if s.last_handle != handle {
        if s.devices == 0 {
            crate::println!("touch: first report (device {handle})");
        }
        s.last_handle = handle;
        s.devices += 1;
    }
    let cfg = s.settings;
    if now < s.calibrating_until || cfg.mouse_emulation == 0 {
        // Nothing moves; a press under way is let go.
        let was_down = core::mem::replace(&mut s.down, false);
        s.touching = false;
        s.locked = None;
        let out = s.out;
        drop(s);
        if was_down {
            crate::mouse::motion_abs(0, out.0, out.1, FULL, FULL);
        }
        return;
    }
    if (z as u16) < cfg.on_screen {
        // The finger is gone (or too light to count).
        s.touching = false;
        let was_down = core::mem::replace(&mut s.down, false);
        let out = s.out;
        if was_down {
            if cfg.lock_mode == 2 {
                let at = s.locked.unwrap_or(out);
                s.last_click = Some((at, now));
            }
            s.locked = None;
            drop(s);
            crate::mouse::motion_abs(0, out.0, out.1, FULL, FULL);
        }
        return;
    }
    // The screen position: calibration, then the offset.
    let (sx, sy) = calibrate(&s.cal, raw);
    let (sx, sy) = (sx + of_screen(cfg.x_offset as i64), sy + of_screen(cfg.y_offset as i64));
    // Filtering: a new contact starts where it is.
    let (fx, fy) = (sx << 8, sy << 8);
    if !s.touching {
        s.filt = (fx, fy);
    } else {
        let keep = match cfg.filter {
            1 => 3, // Slow: 1/4 new
            3 => 0, // Fast: none
            _ => 1, // Default, Medium: 1/2 new
        };
        s.filt = ((s.filt.0 * keep + fx) / (keep + 1), (s.filt.1 * keep + fy) / (keep + 1));
    }
    s.touching = true;
    let mut pos = (clamp(s.filt.0 >> 8), clamp(s.filt.1 >> 8));
    // Button 1.
    let was_down = s.down;
    let mut down = was_down;
    if !was_down && z >= cfg.button_down {
        down = true;
    } else if was_down && z < cfg.button_up {
        down = false;
    }
    let half = (of_screen(cfg.lock_area as i64) / 2) as i64;
    let within = |a: (u32, u32), b: (u32, u32)| (a.0 as i64 - b.0 as i64).abs() <= half && (a.1 as i64 - b.1 as i64).abs() <= half;
    if down && !was_down {
        if cfg.lock_mode != 0 {
            let mut at = pos;
            if cfg.lock_mode == 2 {
                if let Some((p, t)) = s.last_click {
                    if now.saturating_sub(t) <= cfg.lock_time as u64 && within(p, pos) {
                        at = p;
                    }
                }
            }
            s.locked = Some(at);
        }
        if cfg.sound != 0 {
            s.beep_until = now + 30;
        }
    }
    if !down && was_down {
        if cfg.lock_mode == 2 {
            let at = s.locked.unwrap_or(pos);
            s.last_click = Some((at, now));
        }
        s.locked = None;
    }
    if let Some(l) = s.locked {
        if within(l, pos) {
            pos = l;
        } else {
            // Out of the area: the press becomes a drag.
            s.locked = None;
            s.last_click = None;
        }
    }
    // Report rate: motion is thinned, button changes always pass.
    let gap = [40u64, 20, 10, 0][cfg.rate.min(3) as usize];
    if down == was_down && (pos == s.out || now.saturating_sub(s.out_at) < gap) {
        return;
    }
    s.down = down;
    s.out = pos;
    s.out_at = now;
    let beep = down && !was_down && cfg.sound != 0;
    drop(s);
    if beep {
        speaker_on(2000);
    }
    crate::mouse::motion_abs(down as u8, pos.0, pos.1, FULL, FULL);
}

pub fn settings() -> Settings {
    STATE.lock().settings
}

/// DosDevIOCtl on `TOUCH$` (category 0x81).
pub(crate) fn ioctl(c: &mut Ctx, r: &Req) -> u32 {
    match r.function {
        0x40 => {
            let b = STATE.lock().settings.bytes();
            put_data(c, r, 0, &b)
        }
        0x41 => {
            let Some(p) = c.read_vec(r.params, 26) else { return err::INVALID_ADDRESS };
            let Some(new) = Settings::from_bytes(&p) else { return err::INVALID_PARAMETER };
            let mut s = STATE.lock();
            s.settings = new;
            s.locked = None;
            s.last_click = None;
            0
        }
        0x42 => {
            let cal = STATE.lock().cal;
            let mut b = [0u8; 24];
            for (i, v) in cal.iter().enumerate() {
                b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            put_data(c, r, 0, &b)
        }
        0x43 => {
            let Some(p) = c.read_vec(r.params, 24) else { return err::INVALID_ADDRESS };
            let mut cal = [0i32; 6];
            for (i, v) in cal.iter_mut().enumerate() {
                *v = i32::from_le_bytes([p[i * 4], p[i * 4 + 1], p[i * 4 + 2], p[i * 4 + 3]]);
            }
            // A map that squashes the screen to a line is refused.
            let det = cal[0] as i64 * cal[4] as i64 - cal[1] as i64 * cal[3] as i64;
            if det.abs() < (1i64 << 28) {
                return err::INVALID_PARAMETER;
            }
            STATE.lock().cal = cal;
            0
        }
        0x44 => {
            let now = crate::irq::uptime_ms();
            let mut s = STATE.lock();
            if s.calibrating_until != 0 {
                s.calibrating_until = now + 60_000;
            }
            let mut b = [0u8; 16];
            b[0..4].copy_from_slice(&s.seq.to_le_bytes());
            b[4..6].copy_from_slice(&(s.raw_contact as u16).to_le_bytes());
            b[6..8].copy_from_slice(&s.raw_z.to_le_bytes());
            b[8..10].copy_from_slice(&(s.raw.0 as u16).to_le_bytes());
            b[10..12].copy_from_slice(&(s.raw.1 as u16).to_le_bytes());
            let devices = s.devices;
            drop(s);
            // The touch screens registered, reported or not.
            let devices = crate::ddk::input_touch_count().max(devices);
            b[12..16].copy_from_slice(&devices.to_le_bytes());
            put_data(c, r, 0, &b)
        }
        0x45 => {
            let Some(p) = c.read_vec(r.params, 2) else { return err::INVALID_ADDRESS };
            let on = u16::from_le_bytes([p[0], p[1]]) != 0;
            STATE.lock().calibrating_until = if on { crate::irq::uptime_ms() + 60_000 } else { 0 };
            0
        }
        _ => err::INVALID_FUNCTION,
    }
}
