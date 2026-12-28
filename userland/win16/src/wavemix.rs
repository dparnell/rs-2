//! WAVEMIX.DLL (11300 + its ordinal): Microsoft's mixer of eight channels
//! that came with the Windows games of its time. The mixing is the
//! kernel's, the queues W32MM's (its wavemix.rs); a program's own copy of
//! the DLL is not used (docs/WIN16.md, "Sound").

use thunk16::{flat, Pascal};

use crate::kernel::{global_alloc, global_free};
use crate::res::Name;

unsafe extern "C" {
    #[link_name = "W32MM.Rs2MixInit"]
    fn Rs2MixInit() -> u32;
    #[link_name = "W32MM.Rs2MixActivate"]
    fn Rs2MixActivate(h: u32, on: u32) -> u32;
    #[link_name = "W32MM.Rs2MixOpenFile"]
    fn Rs2MixOpenFile(h: u32, token: u32, name: u32) -> u32;
    #[link_name = "W32MM.Rs2MixOpenMemory"]
    fn Rs2MixOpenMemory(h: u32, token: u32, p: u32, n: u32) -> u32;
    #[link_name = "W32MM.Rs2MixFreeWave"]
    fn Rs2MixFreeWave(h: u32, token: u32) -> u32;
    #[link_name = "W32MM.Rs2MixOpenChannel"]
    fn Rs2MixOpenChannel(h: u32, n: u32, fl: u32) -> u32;
    #[link_name = "W32MM.Rs2MixFlushChannel"]
    fn Rs2MixFlushChannel(h: u32, n: u32, fl: u32, close: u32) -> u32;
    #[link_name = "W32MM.Rs2MixPlay"]
    fn Rs2MixPlay(h: u32, n: u32, token: u32, hwnd: u32, fl: u32, loops: u32) -> u32;
    #[link_name = "W32MM.Rs2MixClose"]
    fn Rs2MixClose(h: u32) -> u32;
}

const INVALPARAM: u32 = 11;

/// WaveMixOpenWave(session, name or memory, instance, WMIX_FILE,
/// _RESOURCE or _MEMORY): the wave, a far pointer to memory of its own
/// (whose contents are nobody's business).
fn open_wave(s: u32, name: u32, inst: u16, fl: u32) -> u32 {
    let h = global_alloc(0x40, 32);
    if h == 0 {
        return 0;
    }
    let token = (h as u32 | 7) << 16;
    let ok = unsafe {
        match fl & 7 {
            2 => {
                let wave = Name::from_bytes(b"WAVE");
                match Name::of(name).and_then(|n| crate::res::find_type(inst, &wave, &n)) {
                    Some(b) => Rs2MixOpenMemory(s, token, b.as_ptr() as u32, b.len() as u32),
                    None => 0,
                }
            }
            // (The RIFF header says how long it is.)
            4 => Rs2MixOpenMemory(s, token, flat(name) as u32, u32::MAX),
            _ => Rs2MixOpenFile(s, token, flat(name) as u32),
        }
    };
    if ok == 0 {
        global_free(h);
        return 0;
    }
    token
}

/// WAVEMIXINFO: size, version, date, the formats it mixes to.
fn info(p: *mut u8) -> u32 {
    const SIZE: u16 = 20;
    if p.is_null() {
        return SIZE as u32;
    }
    unsafe {
        if (p as *const u16).read_unaligned() != SIZE {
            return SIZE as u32;
        }
        *p.add(2) = 2;
        *p.add(3) = 3;
        core::ptr::copy_nonoverlapping(b"Dec 28 2026\0".as_ptr(), p.add(4), 12);
        // WAVE_FORMAT_1M08 to _4S16.
        (p.add(16) as *mut u32).write_unaligned(0xfff);
    }
    0
}

pub fn call(idx: u32, a: &mut Pascal) -> u32 {
    crate::mmsys::ready();
    unsafe {
        match idx - 11300 {
            // WEP
            1 => 1,
            3 => Rs2MixInit(),
            4 => {
                let (h, on) = (a.w(), a.w());
                Rs2MixActivate(h as u32, on as u32)
            }
            5 => {
                let (h, n, inst, f) = (a.w(), a.l(), a.w(), a.l());
                open_wave(h as u32, n, inst, f)
            }
            6 => {
                let (h, n, f) = (a.w(), a.w(), a.l());
                Rs2MixOpenChannel(h as u32, n as u32, f)
            }
            // MIXPLAYPARAMS: size 0, session 2, channel 4, wave 6, window
            // 10, flags 12, loops 16.
            7 => {
                let p = a.p();
                if p.is_null() {
                    return INVALPARAM;
                }
                let w = |o: usize| (p.add(o) as *const u16).read_unaligned() as u32;
                let l = |o: usize| (p.add(o) as *const u32).read_unaligned();
                Rs2MixPlay(w(2), w(4), l(6), w(10), l(12), w(16))
            }
            8 | 9 => {
                let (h, n, f) = (a.w(), a.w(), a.l());
                Rs2MixFlushChannel(h as u32, n as u32, f, (idx == 11309) as u32)
            }
            10 => {
                let (h, t) = (a.w(), a.l());
                let r = Rs2MixFreeWave(h as u32, t);
                if r == 0 {
                    global_free((t >> 16) as u16);
                }
                r
            }
            11 => Rs2MixClose(a.w() as u32),
            // WaveMixPump: nothing waits for it.
            12 => 0,
            14 => info(a.p()),
            // WaveMixConfigureInit(MIXCONFIG): size, flags, channels,
            // rate. The kernel mixes in the device's own format.
            15 => Rs2MixInit(),
            _ => 0,
        }
    }
}
