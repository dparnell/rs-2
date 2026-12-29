//! What a 16-bit program's calls need beside the Win32 functions: the
//! callbacks are WIN16's to make, and a header's far address (`token`) is
//! what the program is told of it. Everything else is flat.

use crate::host::{flat, Callback, CALL16, CALLBACK_TYPEMASK, CALLBACK_WINDOW};
use crate::sys::rd;
use crate::{midi_out, wavein, waveout};

fn callback(f: u32, inst: u32, flags: u32) -> Callback {
    let f = if flags & CALLBACK_TYPEMASK == CALLBACK_WINDOW { f & 0xffff } else { f };
    Callback::new(f as usize, inst as usize, flags | CALL16)
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmWaveOutOpen16(ph: *mut u32, id: u32, fmt: u32, cb: u32, inst: u32, flags: u32) -> u32 {
    waveout::open(ph as *mut usize, id, fmt as usize, callback(cb, inst, flags), flags)
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmWaveOutWrite16(h: u32, hdr: u32, token: u32) -> u32 {
    if hdr == 0 { crate::err::INVALPARAM } else { waveout::write(h, hdr as usize, token as usize, flat(rd(hdr as usize, 0)) as usize) }
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmWaveInOpen16(ph: *mut u32, id: u32, fmt: u32, cb: u32, inst: u32, flags: u32) -> u32 {
    wavein::open(ph as *mut usize, id, fmt as usize, callback(cb, inst, flags), flags)
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmWaveInAdd16(h: u32, hdr: u32, token: u32) -> u32 {
    if hdr == 0 { crate::err::INVALPARAM } else { wavein::add(h, hdr as usize, token as usize, flat(rd(hdr as usize, 0)) as usize) }
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmMidiOutOpen16(ph: *mut u32, id: u32, cb: u32, inst: u32, flags: u32) -> u32 {
    midi_out::open(ph as *mut usize, id, callback(cb, inst, flags), false)
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmMidiOutLong16(h: u32, hdr: u32, token: u32) -> u32 {
    if hdr == 0 { crate::err::INVALPARAM } else { midi_out::long_msg(h, hdr as usize, token as usize, flat(rd(hdr as usize, 0)) as usize) }
}
