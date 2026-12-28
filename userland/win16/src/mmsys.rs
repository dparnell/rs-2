//! MMSYSTEM (10000 + its ordinal): waves, MIDI, MCI, RIFF files and the
//! multimedia timers, all W32MM's (docs/WIN16.md, "Sound"). Here the
//! 16-bit structures are converted and the program's callbacks made.
//!
//! W32MM's threads call `host` below while the task runs: what a
//! callback may call at interrupt time on Windows (PostMessage,
//! timeGetTime, midiOutShortMsg...) goes without the Win16Lock.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use thunk16::{flat, Pascal, PascalCall};

macro_rules! w32mm {
    ($conv:literal: $($name:ident($($a:ident),*);)*) => {
        unsafe extern $conv {
            $(
                #[link_name = concat!("W32MM.", stringify!($name))]
                fn $name($($a: u32),*) -> u32;
            )*
        }
    };
}

w32mm! { "stdcall":
    sndPlaySoundA(name, fl);
    mmsystemGetVersion();
    waveOutGetNumDevs();
    waveOutGetDevCapsA(id, p, cb);
    waveOutGetErrorTextA(e, p, cc);
    waveOutClose(h);
    waveOutPrepareHeader(h, p, cb);
    waveOutUnprepareHeader(h, p, cb);
    waveOutPause(h);
    waveOutRestart(h);
    waveOutReset(h);
    waveOutBreakLoop(h);
    waveOutGetPosition(h, t, cb);
    waveOutGetPitch(h, p);
    waveOutSetPitch(h, v);
    waveOutGetVolume(h, p);
    waveOutSetVolume(h, v);
    waveOutGetPlaybackRate(h, p);
    waveOutSetPlaybackRate(h, v);
    waveOutGetID(h, p);
    waveOutMessage(h, m, a, b);
    waveInGetNumDevs();
    waveInGetDevCapsA(id, p, cb);
    waveInClose(h);
    waveInPrepareHeader(h, p, cb);
    waveInUnprepareHeader(h, p, cb);
    waveInStart(h);
    waveInStop(h);
    waveInReset(h);
    waveInGetPosition(h, t, cb);
    waveInGetID(h, p);
    waveInMessage(h, m, a, b);
    midiOutGetNumDevs();
    midiOutGetDevCapsA(id, p, cb);
    midiOutGetErrorTextA(e, p, cc);
    midiOutClose(h);
    midiOutPrepareHeader(h, p, cb);
    midiOutUnprepareHeader(h, p, cb);
    midiOutShortMsg(h, m);
    midiOutReset(h);
    midiOutGetVolume(h, p);
    midiOutSetVolume(h, v);
    midiOutCachePatches(h, bank, p, fl);
    midiOutCacheDrumPatches(h, patch, p, fl);
    midiOutGetID(h, p);
    midiOutMessage(h, m, a, b);
    timeGetTime();
    timeSetEvent(delay, res, f, user, fl);
    timeKillEvent(id);
    timeBeginPeriod(ms);
    timeEndPeriod(ms);
    mciGetDeviceIDA(name);
    mciGetErrorStringA(e, p, cc);
    mciSetYieldProc(id, f, data);
    mciGetYieldProc(id, data);
    mciDriverYield(id);
    mmioClose(h, fl);
    mmioRead(h, p, n);
    mmioWrite(h, p, n);
    mmioSeek(h, off, how);
    mmioSetBuffer(h, p, n, fl);
    mmioFlush(h, fl);
    mmioStringToFOURCCA(s, fl);
    mmioSendMessage(h, m, a, b);
    mmioDescend(h, ck, parent, fl);
    mmioAscend(h, ck, fl);
    mmioCreateChunk(h, ck, fl);
    mmioRenameA(from, to, info, fl);
}

w32mm! { "C":
    Rs2MmSetHost(f);
    Rs2MmWaveOutOpen16(ph, id, fmt, cb, inst, fl);
    Rs2MmWaveOutWrite16(h, hdr, token);
    Rs2MmWaveInOpen16(ph, id, fmt, cb, inst, fl);
    Rs2MmWaveInAdd16(h, hdr, token);
    Rs2MmMidiOutOpen16(ph, id, cb, inst, fl);
    Rs2MmMidiOutLong16(h, hdr, token);
    Rs2MmMciCommand16(id, m, fl, p);
    Rs2MmMciString16(s, ret, cc, hwnd);
    Rs2MmIoOpen16(name, info, fl);
    Rs2MmIoGetInfo16(h, p);
    Rs2MmIoSetInfo16(h, p);
    Rs2MmIoAdvance16(h, p, fl);
    Rs2MmIoInstall16(fcc, p, fl);
}

/// timeSetEvent's flag for a 16-bit callback (W32MM's host.rs).
const CALL16: u32 = 0x8000_0000;
const NOTSUPPORTED: u32 = 8;
const INVALPARAM: u32 = 11;
const BADDEVICEID: u32 = 2;
const INVALHANDLE: u32 = 5;
const JOYERR_UNPLUGGED: u32 = 167;

/// W32MM's messages to the program (its host.rs says what is what).
extern "C" fn host(what: u32, f: u32, a: u32, b: u32, c: u32, d: u32, e: u32) -> u32 {
    match what {
        1 => crate::user::post(f as u16, a as u16, b as u16, c) as u32,
        2 => crate::user::post_task(f as u16, a as u16, b as u16, c),
        // A driver's or a timer's callback (handle, message, instance,
        // param 1, param 2).
        3 => PascalCall::new().w(a as u16).w(b as u16).l(c).l(d).l(e).call(f),
        // An I/O procedure (MMIOINFO, message, lParam 1, lParam 2).
        4 => PascalCall::new().l(a).w(b as u16).l(c).l(d).call(f),
        5 => sound_file(f, a) as u32,
        _ => 0,
    }
}

/// sndPlaySound's file for `name`, to the 260 bytes at `to`: WIN.INI's
/// [sounds] ("file, description"), then a file in the current directory,
/// Windows' or along the PATH; ".WAV" goes without saying.
fn sound_file(name: u32, to: u32) -> bool {
    let name = unsafe { crate::cstr(name as *const u8) };
    let known = crate::profile::get(b"WIN.INI", b"sounds", name).map(|v| v.split(|&c| c == b',').next().unwrap_or(b"").trim_ascii().to_vec());
    let find = |n: &[u8]| -> Option<Vec<u8>> {
        let last = n.rsplit(|&c| c == b'\\' || c == b':').next().unwrap_or(n);
        let n = if last.contains(&b'.') { n.to_vec() } else { [n, b".WAV"].concat() };
        let there = |n: &[u8]| {
            let z = [&crate::kernel::oem(n)[..], b"\0"].concat();
            let mut b = [0u8; 24];
            unsafe { os2::DosQueryPathInfo(z.as_ptr(), 1, b.as_mut_ptr(), 24) == 0 }
        };
        if there(&n) {
            return Some(n);
        }
        if n.contains(&b'\\') || n.contains(&b':') {
            return None;
        }
        let mut v: *const u8 = core::ptr::null();
        let path = if unsafe { os2::DosScanEnv(b"PATH\0".as_ptr(), &mut v) } == 0 { unsafe { crate::cstr(v) } } else { b"" };
        let dirs = [crate::profile::WINDOWS_DIR, crate::profile::SYSTEM_DIR];
        dirs.into_iter().chain(path.split(|&c| c == b';')).filter(|d| !d.is_empty()).map(|d| [d, b"\\", &n].concat()).find(|n| there(n))
    };
    let Some(f) = known.filter(|k| !k.is_empty()).and_then(|k| find(&k)).or_else(|| find(name)) else { return false };
    if f.len() > 259 {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(f.as_ptr(), to as *mut u8, f.len());
        *((to as usize + f.len()) as *mut u8) = 0;
    }
    true
}

/// Before anything that may call back.
pub fn ready() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if !DONE.swap(true, Ordering::Relaxed) {
        unsafe { Rs2MmSetHost(host as extern "C" fn(u32, u32, u32, u32, u32, u32, u32) -> u32 as usize as u32) };
    }
}

fn w(a: &mut Pascal) -> u32 {
    a.w() as u32
}

/// A device ID: the mapper is -1.
fn device(a: &mut Pascal) -> u32 {
    a.i() as u32
}

fn fl(a: &mut Pascal) -> u32 {
    flat(a.l()) as u32
}

fn put16(p: u32, v: u32) {
    if p != 0 {
        unsafe { (p as *mut u16).write_unaligned(v as u16) };
    }
}

/// An open's handle, a word; there may be no place for one (a query).
fn opened(p: u32, open: impl FnOnce(u32) -> u32) -> u32 {
    let mut h = 0u32;
    let r = open(if p == 0 { 0 } else { &mut h as *mut u32 as u32 });
    if r == 0 {
        put16(p, h);
    }
    r
}

/// A device's ID, a word.
fn id_of(p: u32, get: impl FnOnce(u32) -> u32) -> u32 {
    if p == 0 {
        return INVALPARAM;
    }
    opened(p, get)
}

/// Capabilities: the 32-bit structure's version is a double word, and
/// `gap` bytes of padding come before its last field at `last`.
fn caps(id: u32, p: u32, cb: u32, last: usize, gap: usize, get: unsafe extern "stdcall" fn(u32, u32, u32) -> u32) -> u32 {
    if p == 0 {
        return INVALPARAM;
    }
    let mut b = [0u8; 64];
    let r = unsafe { get(id, b.as_mut_ptr() as u32, last as u32 + 4) };
    if r != 0 {
        return r;
    }
    let mut c = [0u8; 64];
    c[..6].copy_from_slice(&b[..6]);
    let n = last - gap - 8;
    c[6..6 + n].copy_from_slice(&b[8..8 + n]);
    c[6 + n..10 + n].copy_from_slice(&b[last..last + 4]);
    unsafe { core::ptr::copy_nonoverlapping(c.as_ptr(), p as *mut u8, (cb as usize).min(10 + n)) };
    0
}

/// MMTIME: the type is a word, the value follows it.
fn position(h: u32, p: u32, get: unsafe extern "stdcall" fn(u32, u32, u32) -> u32) -> u32 {
    if p == 0 {
        return INVALPARAM;
    }
    let mut t = [unsafe { (p as *const u16).read_unaligned() } as u32, 0, 0];
    let r = unsafe { get(h, t.as_mut_ptr() as u32, 12) };
    if r == 0 {
        put16(p, t[0]);
        unsafe { ((p + 2) as *mut [u32; 2]).write_unaligned([t[1], t[2]]) };
    }
    r
}

/// MMSYSTEM's function `idx - 10000`.
pub fn call(idx: u32, a: &mut Pascal) -> u32 {
    ready();
    unsafe {
        match idx - 10000 {
            2 => {
                let (p, f) = (fl(a), w(a));
                sndPlaySoundA(p, f)
            }
            5 => mmsystemGetVersion(),
            30 => {
                if let Some(s) = crate::far_str(a.l()) {
                    crate::trace(format_args!("{}", s.iter().map(|&c| c as char).collect::<alloc::string::String>()));
                }
                0
            }
            // DriverCallback(callback, flags, handle, msg, user, 1, 2)
            31 => {
                let (f, how, h, m, u, p1, p2) = (a.l(), w(a), w(a), w(a), a.l(), a.l(), a.l());
                match how & 7 {
                    1 => host(1, f, m, h, p1, 0, 0),
                    2 => host(2, f, m, h, p1, 0, 0),
                    3 => {
                        host(3, f, h, m, u, p1, p2);
                        1
                    }
                    _ => 0,
                }
            }

            // ---- Joysticks: none ----
            101 => 0,
            102..=107 => JOYERR_UNPLUGGED,

            // ---- MIDI output ----
            201 => midiOutGetNumDevs(),
            202 => {
                let (id, p, cb) = (device(a), fl(a), w(a));
                caps(id, p, cb, 48, 0, midiOutGetDevCapsA)
            }
            203 | 303 => {
                let (e, p, cc) = (w(a), fl(a), w(a));
                midiOutGetErrorTextA(e, p, cc)
            }
            // midiOutOpen(&handle, device, callback, instance, flags)
            204 => {
                let (p, id, cb, inst, f) = (fl(a), device(a), a.l(), a.l(), a.l());
                if p == 0 {
                    return INVALPARAM;
                }
                opened(p, |ph| Rs2MmMidiOutOpen16(ph, id, cb, inst, f))
            }
            205 => midiOutClose(w(a)),
            206 | 207 => {
                let (h, p, cb) = (w(a), fl(a), w(a));
                if idx == 10206 { midiOutPrepareHeader(h, p, cb) } else { midiOutUnprepareHeader(h, p, cb) }
            }
            208 => {
                let (h, m) = (w(a), a.l());
                midiOutShortMsg(h, m)
            }
            209 => {
                let (h, p) = (w(a), a.l());
                Rs2MmMidiOutLong16(h, flat(p) as u32, p)
            }
            210 => midiOutReset(w(a)),
            211 => {
                let (h, p) = (device(a), fl(a));
                midiOutGetVolume(h, p)
            }
            212 => {
                let (h, v) = (device(a), a.l());
                midiOutSetVolume(h, v)
            }
            213 | 214 => {
                let (h, b, p, f) = (w(a), w(a), fl(a), w(a));
                if idx == 10213 { midiOutCachePatches(h, b, p, f) } else { midiOutCacheDrumPatches(h, b, p, f) }
            }
            215 => {
                let (h, p) = (w(a), fl(a));
                id_of(p, |q| midiOutGetID(h, q))
            }
            216 => {
                let (h, m, p1, p2) = (w(a), w(a), a.l(), a.l());
                midiOutMessage(h, m, p1, p2)
            }

            // ---- MIDI input, auxiliary devices: none ----
            301 | 350 => 0,
            302 | 304 | 351..=354 => BADDEVICEID,
            305..=313 => INVALHANDLE,

            // ---- Wave output ----
            401 => waveOutGetNumDevs(),
            402 => {
                let (id, p, cb) = (device(a), fl(a), w(a));
                caps(id, p, cb, 48, 2, waveOutGetDevCapsA)
            }
            403 | 503 => {
                let (e, p, cc) = (w(a), fl(a), w(a));
                waveOutGetErrorTextA(e, p, cc)
            }
            // waveOutOpen(&handle, device, format, callback, instance,
            // flags)
            404 | 504 => {
                let (p, id, fmt, cb, inst, f) = (fl(a), device(a), fl(a), a.l(), a.l(), a.l());
                // WAVE_FORMAT_QUERY needs no handle.
                if p == 0 && f & 1 == 0 {
                    return INVALPARAM;
                }
                opened(p, |ph| if idx == 10404 { Rs2MmWaveOutOpen16(ph, id, fmt, cb, inst, f) } else { Rs2MmWaveInOpen16(ph, id, fmt, cb, inst, f) })
            }
            405 => waveOutClose(w(a)),
            406 | 407 => {
                let (h, p, cb) = (w(a), fl(a), w(a));
                if idx == 10406 { waveOutPrepareHeader(h, p, cb) } else { waveOutUnprepareHeader(h, p, cb) }
            }
            408 => {
                let (h, p) = (w(a), a.l());
                Rs2MmWaveOutWrite16(h, flat(p) as u32, p)
            }
            409 => waveOutPause(w(a)),
            410 => waveOutRestart(w(a)),
            411 => waveOutReset(w(a)),
            412 => {
                let (h, p) = (w(a), fl(a));
                position(h, p, waveOutGetPosition)
            }
            413 | 417 => {
                let (h, p) = (w(a), fl(a));
                if idx == 10413 { waveOutGetPitch(h, p) } else { waveOutGetPlaybackRate(h, p) }
            }
            414 | 418 => {
                let (h, v) = (w(a), a.l());
                if idx == 10414 { waveOutSetPitch(h, v) } else { waveOutSetPlaybackRate(h, v) }
            }
            415 => {
                let (h, p) = (device(a), fl(a));
                waveOutGetVolume(h, p)
            }
            416 => {
                let (h, v) = (device(a), a.l());
                waveOutSetVolume(h, v)
            }
            419 => waveOutBreakLoop(w(a)),
            420 => {
                let (h, p) = (w(a), fl(a));
                id_of(p, |q| waveOutGetID(h, q))
            }
            421 => {
                let (h, m, p1, p2) = (w(a), w(a), a.l(), a.l());
                waveOutMessage(h, m, p1, p2)
            }

            // ---- Wave input ----
            501 => waveInGetNumDevs(),
            502 => {
                let (id, p, cb) = (device(a), fl(a), w(a));
                // (The structure ends with the channels.)
                let mut b = [0u8; 48];
                let r = waveInGetDevCapsA(id, b.as_mut_ptr() as u32, 48);
                if r != 0 || p == 0 {
                    return if p == 0 { INVALPARAM } else { r };
                }
                b.copy_within(8..46, 6);
                core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, (cb as usize).min(44));
                0
            }
            505 => waveInClose(w(a)),
            506 | 507 => {
                let (h, p, cb) = (w(a), fl(a), w(a));
                if idx == 10506 { waveInPrepareHeader(h, p, cb) } else { waveInUnprepareHeader(h, p, cb) }
            }
            508 => {
                let (h, p) = (w(a), a.l());
                Rs2MmWaveInAdd16(h, flat(p) as u32, p)
            }
            509 => waveInStart(w(a)),
            510 => waveInStop(w(a)),
            511 => waveInReset(w(a)),
            512 => {
                let (h, p) = (w(a), fl(a));
                position(h, p, waveInGetPosition)
            }
            513 => {
                let (h, p) = (w(a), fl(a));
                id_of(p, |q| waveInGetID(h, q))
            }
            514 => {
                let (h, m, p1, p2) = (w(a), w(a), a.l(), a.l());
                waveInMessage(h, m, p1, p2)
            }

            // ---- Time ----
            601 => {
                let p = fl(a);
                if p == 0 {
                    return INVALPARAM;
                }
                // TIME_MS.
                put16(p, 1);
                ((p + 2) as *mut u32).write_unaligned(timeGetTime());
                0
            }
            // timeSetEvent(delay, resolution, callback, user, flags)
            602 => {
                let (d, r, f, u, k) = (w(a), w(a), a.l(), a.l(), w(a));
                timeSetEvent(d, r, f, u, k & 1 | CALL16)
            }
            603 => timeKillEvent(w(a)),
            604 => {
                let (p, _cb) = (fl(a), w(a));
                if p == 0 {
                    return INVALPARAM;
                }
                put16(p, 1);
                put16(p + 2, 65535);
                0
            }
            605 => timeBeginPeriod(w(a)),
            606 => timeEndPeriod(w(a)),
            607 => timeGetTime(),

            // ---- MCI ----
            701 => {
                let (id, m, f, p) = (w(a), w(a), a.l(), fl(a));
                Rs2MmMciCommand16(id, m, f, p)
            }
            702 => {
                let (s, p, cc, h) = (fl(a), fl(a), w(a), w(a));
                Rs2MmMciString16(s, p, cc, h)
            }
            703 => mciGetDeviceIDA(fl(a)),
            706 => {
                let (e, p, cc) = (a.l(), fl(a), w(a));
                mciGetErrorStringA(e, p, cc)
            }
            710 => mciDriverYield(w(a)),
            711 => {
                let (h, id, code) = (w(a), w(a), w(a));
                // MM_MCINOTIFY.
                host(1, h, 0x3b9, code, id, 0, 0)
            }
            712 => (Rs2MmMciString16(fl(a), 0, 0, 0) == 0) as u32,
            714 => {
                let (id, f, d) = (w(a), a.l(), a.l());
                mciSetYieldProc(id, f, d)
            }
            715 => 0,
            716 => {
                let (id, p) = (w(a), fl(a));
                mciGetYieldProc(id, p)
            }
            717 | 904 => crate::toolhelp::own_tdb() as u32,

            // ---- Installable drivers: none ----
            1100..=1103 => 0,
            // DefDriverProc(id, driver, message, 1, 2)
            1104 => {
                let (_id, _h, m) = (a.l(), a.w(), a.w());
                matches!(m, 1..=6 | 9 | 10) as u32
            }

            // ---- RIFF files ----
            1210 => {
                let (n, i, f) = (fl(a), fl(a), a.l());
                Rs2MmIoOpen16(n, i, f)
            }
            1211 => {
                let (h, f) = (w(a), w(a));
                mmioClose(h, f)
            }
            1212 | 1213 => {
                let (h, p, n) = (w(a), fl(a), a.l());
                if idx == 11212 { mmioRead(h, p, n) } else { mmioWrite(h, p, n) }
            }
            1214 => {
                let (h, off, how) = (w(a), a.l(), w(a));
                mmioSeek(h, off, how)
            }
            1215 | 1216 => {
                let (h, p) = (w(a), fl(a));
                if idx == 11215 { Rs2MmIoGetInfo16(h, p) } else { Rs2MmIoSetInfo16(h, p) }
            }
            1217 => {
                let (h, p, n, f) = (w(a), fl(a), a.l(), w(a));
                mmioSetBuffer(h, p, n, f)
            }
            1218 => {
                let (h, f) = (w(a), w(a));
                mmioFlush(h, f)
            }
            1219 => {
                let (h, p, f) = (w(a), fl(a), w(a));
                Rs2MmIoAdvance16(h, p, f)
            }
            1220 => {
                let (s, f) = (fl(a), w(a));
                mmioStringToFOURCCA(s, f)
            }
            1221 => {
                let (c, p, f) = (a.l(), a.l(), a.l());
                Rs2MmIoInstall16(c, p, f)
            }
            1222 => {
                let (h, m, mut p1, p2) = (w(a), w(a), a.l(), a.l());
                // MMIOM_READ, WRITE, WRITEFLUSH: memory.
                if matches!(m, 0 | 1 | 5) {
                    p1 = flat(p1) as u32;
                }
                mmioSendMessage(h, m, p1, p2)
            }
            1223 => {
                let (h, ck, up, f) = (w(a), fl(a), fl(a), w(a));
                mmioDescend(h, ck, up, f)
            }
            1224 | 1225 => {
                let (h, ck, f) = (w(a), fl(a), w(a));
                if idx == 11224 { mmioAscend(h, ck, f) } else { mmioCreateChunk(h, ck, f) }
            }
            1226 => {
                let (from, to) = (fl(a), fl(a));
                mmioRenameA(from, to, 0, 0)
            }
            _ => NOTSUPPORTED,
        }
    }
}
