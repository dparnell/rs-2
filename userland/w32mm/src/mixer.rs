//! The mixer: one device, the loudspeakers, with the kernel mixer's
//! master volume (which Volume Control sets too) and the volumes of this
//! program's waves and MIDI. No auxiliary devices and no joysticks.

use alloc::vec::Vec;

use crate::host::*;
use crate::sys::*;
use crate::waveout::new_handle;
use crate::{at, err, handle, midi_out, waveout};

const MIXERR_INVALLINE: u32 = 1024;
const MIXERR_INVALCONTROL: u32 = 1025;

const MM_MIXM_CONTROL_CHANGE: u32 = 0x3d1;

const LINE_OUT: u32 = 0xffff_0000;
const LINE_WAVE: u32 = 0;
const LINE_SYNTH: u32 = 0x1_0000;

const CT_VOLUME: u32 = 0x5003_0001;
const CT_MUTE: u32 = 0x2001_0002;

struct Line {
    id: u32,
    /// MIXERLINE_COMPONENTTYPE_.
    typ: u32,
    short: &'static str,
    name: &'static str,
    /// MIXERLINE_TARGETTYPE_.
    target: u32,
}

const LINES: [Line; 3] = [
    Line { id: LINE_OUT, typ: 4, short: "Volume", name: "Volume Control", target: 0 },
    Line { id: LINE_WAVE, typ: 0x1008, short: "Wave", name: "Wave", target: 1 },
    Line { id: LINE_SYNTH, typ: 0x1004, short: "Synth", name: "SW Synth", target: 3 },
];

/// Control `2 * line` is its volume, the next its mute.
fn control_line(id: u32) -> Option<usize> {
    let l = (id / 2) as usize;
    (l < LINES.len()).then_some(l)
}

struct State {
    open: Vec<(u32, Callback)>,
    /// Muted: the volume it comes back with.
    muted: [Option<u32>; 3],
}

static STATE: Global<State> = Global::new(State { open: Vec::new(), muted: [None; 3] });

/// The system's volume and mute are OS2.INI's (as WARP's volume control
/// keeps them); here when there is no profile to write.
static UNSAVED: Global<[Option<u32>; 2]> = Global::new([None; 2]);

fn system(mute: bool) -> Option<u32> {
    ini_number(if mute { c"Mute" } else { c"MasterVolume" }).or(UNSAVED.with(|u| u[mute as usize]))
}

fn set_system(mute: bool, v: u32) {
    UNSAVED.with(|u| u[mute as usize] = Some(v));
    set_ini_number(if mute { c"Mute" } else { c"MasterVolume" }, v);
}

fn master() -> u32 {
    system(false).unwrap_or(100).min(100)
}

/// A line's volume, muted or not (left in the low word).
fn volume(l: usize) -> u32 {
    if let Some(v) = STATE.with(|s| s.muted[l]) {
        return v;
    }
    match l {
        0 => {
            let v = (master() * 65535 + 50) / 100;
            v | v << 16
        }
        1 => waveout::device_volume(),
        _ => midi_out::device_volume(),
    }
}

fn is_muted(l: usize) -> bool {
    if l == 0 { system(true) == Some(1) } else { STATE.with(|s| s.muted[l].is_some()) }
}

fn set_volume(l: usize, v: u32) {
    let muted = is_muted(l);
    if l == 0 {
        let v = crate::format::kernel_volume(v);
        set_system(false, v);
        if !muted {
            unsafe { Rs2AudioSetVolume(0, v) };
        }
        return;
    }
    if muted {
        STATE.with(|s| s.muted[l] = Some(v));
    } else if l == 1 {
        waveout::set_device_volume(v);
    } else {
        midi_out::set_device_volume(v);
    }
}

fn set_mute(l: usize, on: bool) {
    if is_muted(l) == on {
        return;
    }
    if l == 0 {
        set_system(true, on as u32);
        unsafe { Rs2AudioSetVolume(0, if on { 0 } else { master() }) };
        return;
    }
    let v = volume(l);
    if on {
        if l == 1 { waveout::set_device_volume(0) } else { midi_out::set_device_volume(0) }
        STATE.with(|s| s.muted[l] = Some(v));
    } else {
        STATE.with(|s| s.muted[l] = None);
        set_volume(l, v);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetNumDevs() -> u32 {
    have_sound() as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerOpen(ph: *mut usize, _id: u32, cb: usize, inst: usize, fl: u32) -> u32 {
    if mixerGetNumDevs() == 0 {
        return err::BADDEVICEID;
    }
    let cb = Callback::new(cb, inst, fl);
    if ph.is_null() || !cb.valid() {
        return err::INVALPARAM;
    }
    let h = new_handle();
    STATE.with(|s| s.open.push((h, cb)));
    unsafe { ph.write_unaligned(handle(h)) };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerClose(h: u32) -> u32 {
    STATE.with(|s| match s.open.iter().position(|x| x.0 == h) {
        Some(i) => {
            s.open.remove(i);
            0
        }
        None => err::INVALHANDLE,
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetID(_h: u32, p: *mut u32, _fl: u32) -> u32 {
    if mixerGetNumDevs() == 0 {
        return err::NODRIVER;
    }
    if p.is_null() {
        return err::INVALPARAM;
    }
    unsafe { p.write_unaligned(0) };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerMessage(_h: u32, _m: u32, _a: usize, _b: usize) -> u32 {
    err::NOTSUPPORTED
}

/// MIXERCAPS.
fn caps(p: usize, cb: u32, wide: bool) -> u32 {
    if mixerGetNumDevs() == 0 {
        return err::BADDEVICEID;
    }
    if p == 0 {
        return err::INVALPARAM;
    }
    let mut c = [0u8; 80];
    let b = c.as_mut_ptr() as usize;
    let n = if wide { 72 } else { 40 };
    wr16(b, 0, 1);
    wr16(b, 2, 0x68);
    wr(b, 4, 0x500);
    give(b + 8, 32, "rs2 Mixer", wide);
    wr(b, n + 4, 1);
    put(p, cb.min(n as u32 + 8), &c);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetDevCapsA(_id: usize, p: usize, cb: u32) -> u32 {
    caps(p, cb, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetDevCapsW(_id: usize, p: usize, cb: u32) -> u32 {
    caps(p, cb, true)
}

/// Where MIXERLINE goes on after dwUser, which is 8 bytes in Win64.
const LINE: usize = at(24, 28);

/// MIXERLINE: the short name (16) at 40 (44), the name (64), then the
/// target.
fn line_info(p: usize, fl: u32, wide: bool) -> u32 {
    if mixerGetNumDevs() == 0 {
        return err::NODRIVER;
    }
    if p == 0 {
        return err::INVALPARAM;
    }
    let l = match fl & 0xf {
        0 if rd(p, 4) == 0 => 0,
        1 if rd(p, 4) == 0 && rd(p, 8) < 2 => 1 + rd(p, 8) as usize,
        k @ 2..=4 => {
            let target = LINE + 16 + if wide { 160 } else { 80 };
            let f = |l: &Line| match k {
                2 => l.id == rd(p, 12),
                3 => l.typ == rd(p, LINE),
                _ => l.target != 0 && l.target == rd(p, target),
            };
            match LINES.iter().position(f) {
                Some(l) => l,
                None => return MIXERR_INVALLINE,
            }
        }
        0 | 1 => return err::INVALPARAM,
        _ => return err::INVALFLAG,
    };
    let x = &LINES[l];
    wr(p, 4, 0);
    wr(p, 8, l.saturating_sub(1) as u32);
    wr(p, 12, x.id);
    // MIXERLINE_LINEF_ACTIVE, _SOURCE.
    wr(p, 16, 1 | if l > 0 { 0x8000_0000 } else { 0 });
    wrp(p, 20, 0);
    wr(p, LINE, x.typ);
    // Channels, connections, controls.
    wr(p, LINE + 4, 2);
    wr(p, LINE + 8, if l == 0 { LINES.len() as u32 - 1 } else { 0 });
    wr(p, LINE + 12, 2);
    let c = if wide { 2 } else { 1 };
    give(p + LINE + 16, 16, x.short, wide);
    give(p + LINE + 16 + 16 * c, 64, x.name, wide);
    let t = p + LINE + 16 + 80 * c;
    wr(t, 0, x.target);
    wr(t, 4, 0);
    wr16(t, 8, 1);
    wr16(t, 10, 0x68);
    wr(t, 12, 0x500);
    give(t + 16, 32, if l == 2 { "rs2 Synthesizer" } else { "rs2 Audio Output" }, wide);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetLineInfoA(_h: u32, p: usize, fl: u32) -> u32 {
    line_info(p, fl, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetLineInfoW(_h: u32, p: usize, fl: u32) -> u32 {
    line_info(p, fl, true)
}

/// MIXERCONTROL (148 bytes, W 228) for control `id`.
fn put_control(p: usize, id: u32, wide: bool) {
    let mute = id & 1 != 0;
    let c = if wide { 2 } else { 1 };
    wr(p, 0, 68 + 80 * c as u32);
    wr(p, 4, id);
    wr(p, 8, if mute { CT_MUTE } else { CT_VOLUME });
    // MIXERCONTROL_CONTROLF_UNIFORM: one switch for both sides.
    wr(p, 12, mute as u32);
    wr(p, 16, 0);
    give(p + 20, 16, if mute { "Mute" } else { "Volume" }, wide);
    give(p + 20 + 16 * c, 64, if mute { "Mute" } else { "Volume" }, wide);
    let b = p + 20 + 80 * c;
    for i in 0..12 {
        wr(b, 4 * i, 0);
    }
    wr(b, 4, if mute { 1 } else { 65535 });
    wr(b, 24, if mute { 0 } else { 100 });
}

/// MIXERLINECONTROLS: line 4, control or type 8, number 12, size of one
/// 16, where to 20.
fn line_controls(p: usize, fl: u32, wide: bool) -> u32 {
    if mixerGetNumDevs() == 0 {
        return err::NODRIVER;
    }
    if p == 0 || rdp(p, 20) == 0 {
        return err::INVALPARAM;
    }
    let line = LINES.iter().position(|l| l.id == rd(p, 4));
    let size = rd(p, 16);
    if size < if wide { 228 } else { 148 } {
        return err::INVALPARAM;
    }
    let to = rdp(p, 20);
    match fl & 0xf {
        0 => {
            let Some(l) = line else { return MIXERR_INVALLINE };
            for i in 0..rd(p, 12).min(2) {
                put_control(to + (i * size) as usize, 2 * l as u32 + i, wide);
            }
        }
        1 => {
            let Some(l) = control_line(rd(p, 8)) else { return MIXERR_INVALCONTROL };
            put_control(to, rd(p, 8), wide);
            wr(p, 4, LINES[l].id);
        }
        2 => {
            let Some(l) = line else { return MIXERR_INVALLINE };
            let k = match rd(p, 8) {
                CT_VOLUME => 0,
                CT_MUTE => 1,
                _ => return MIXERR_INVALCONTROL,
            };
            put_control(to, 2 * l as u32 + k, wide);
        }
        _ => return err::INVALFLAG,
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetLineControlsA(_h: u32, p: usize, fl: u32) -> u32 {
    line_controls(p, fl, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetLineControlsW(_h: u32, p: usize, fl: u32) -> u32 {
    line_controls(p, fl, true)
}

/// MIXERCONTROLDETAILS: control 4, channels 8, items 12 (or a window: 8
/// bytes in Win64), size 16 (20), where 20 (24).
fn details(p: usize, set: bool) -> u32 {
    if mixerGetNumDevs() == 0 {
        return err::NODRIVER;
    }
    if p == 0 {
        return err::INVALPARAM;
    }
    let id = rd(p, 4);
    let Some(l) = control_line(id) else { return MIXERR_INVALCONTROL };
    let (n, to) = (rd(p, 8), rdp(p, at(20, 24)));
    if to == 0 || rd(p, at(16, 20)) < 4 || n > 2 {
        return err::INVALPARAM;
    }
    let two = n == 2;
    match (id & 1 != 0, set) {
        (true, false) => (0..n.max(1)).for_each(|i| wr(to, 4 * i as usize, is_muted(l) as u32)),
        (true, true) => set_mute(l, rd(to, 0) != 0),
        (false, false) => {
            let v = volume(l);
            if two {
                wr(to, 0, v & 0xffff);
                wr(to, 4, v >> 16);
            } else {
                wr(to, 0, (v & 0xffff).max(v >> 16));
            }
        }
        (false, true) => {
            let a = rd(to, 0).min(65535);
            let b = if two { rd(to, 4).min(65535) } else { a };
            set_volume(l, a | b << 16);
        }
    }
    if set {
        let v: Vec<_> = STATE.with(|s| s.open.clone());
        for (h, cb) in v {
            cb.tell(h, MM_MIXM_CONTROL_CHANGE, id as usize, 0);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetControlDetailsA(_h: u32, p: usize, fl: u32) -> u32 {
    // MIXER_GETCONTROLDETAILSF_LISTTEXT: no control has a list.
    if fl & 0xf != 0 { err::NOTSUPPORTED } else { details(p, false) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerGetControlDetailsW(_h: u32, p: usize, fl: u32) -> u32 {
    if fl & 0xf != 0 { err::NOTSUPPORTED } else { details(p, false) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mixerSetControlDetails(_h: u32, p: usize, fl: u32) -> u32 {
    if fl & 0xf != 0 { err::NOTSUPPORTED } else { details(p, true) }
}

// ---- Auxiliary devices and joysticks: none ----

const JOYERR_UNPLUGGED: u32 = 167;

macro_rules! no_device {
    ($($n:ident($($a:ident),*) = $e:expr;)*) => { $(
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $n($($a: u32),*) -> u32 { $(let _ = $a;)* $e }
    )* };
}

no_device! {
    auxGetNumDevs() = 0;
    auxGetDevCapsA(id, p, cb) = err::BADDEVICEID;
    auxGetDevCapsW(id, p, cb) = err::BADDEVICEID;
    auxGetVolume(id, p) = err::BADDEVICEID;
    auxSetVolume(id, v) = err::BADDEVICEID;
    auxOutMessage(id, m, a, b) = err::BADDEVICEID;
    joyGetNumDevs() = 0;
    joyGetDevCapsA(id, p, cb) = err::NODRIVER;
    joyGetDevCapsW(id, p, cb) = err::NODRIVER;
    joyGetPos(id, p) = JOYERR_UNPLUGGED;
    joyGetPosEx(id, p) = JOYERR_UNPLUGGED;
    joyGetThreshold(id, p) = err::NODRIVER;
    joySetThreshold(id, v) = err::NODRIVER;
    joySetCapture(hwnd, id, period, changed) = JOYERR_UNPLUGGED;
    joyReleaseCapture(id) = JOYERR_UNPLUGGED;
    joyConfigChanged(fl) = 0;
}
