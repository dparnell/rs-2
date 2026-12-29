//! PlaySound and sndPlaySound: a sound from a file, memory, a resource or
//! WIN.INI's [sounds], one at a time in the process.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use mmfmt::wav;

use crate::format::Format;
use crate::host::{host16, win16, HOST_SOUND};
use crate::sys::*;
use crate::trace;

const SND_ASYNC: u32 = 1;
const SND_NODEFAULT: u32 = 2;
const SND_MEMORY: u32 = 4;
const SND_LOOP: u32 = 8;
const SND_NOSTOP: u32 = 0x10;
const SND_PURGE: u32 = 0x40;
const SND_ALIAS: u32 = 0x1_0000;
const SND_FILENAME: u32 = 0x2_0000;
const SND_RESOURCE: u32 = 0x4_0000;
const SND_ALIAS_ID: u32 = 0x10_0000;

/// Counts the sounds started and stopped: a sound plays while the number
/// is its own.
static TURN: AtomicU32 = AtomicU32::new(0);
/// The number of sounds playing.
static PLAYING: AtomicU32 = AtomicU32::new(0);

struct Sound {
    rate: u32,
    channels: u32,
    bits: u32,
    data: Vec<u8>,
    looped: bool,
    turn: u32,
}

/// Play it to the end, or until another one's turn.
fn play(s: &Sound) {
    let mut h = 0;
    if unsafe { Rs2AudioOpen(s.rate, s.channels, s.bits, &mut h) } != 0 {
        return;
    }
    let mine = || TURN.load(Ordering::Acquire) == s.turn;
    let piece = ((s.rate / 20).max(1) * s.channels * s.bits / 8) as usize;
    let mut at = 0;
    let mut written = 0u32;
    while mine() {
        let mut n = 0;
        unsafe { Rs2AudioQueryPos(h, &mut n) };
        let queued = written.wrapping_sub(n) as usize;
        if at == s.data.len() && s.looped && at != 0 {
            at = 0;
        }
        if at == s.data.len() {
            if queued == 0 {
                break;
            }
        } else if queued < 4 * piece {
            let m = piece.min(s.data.len() - at);
            unsafe { Rs2AudioWrite(h, s.data[at..].as_ptr(), m as u32) };
            at += m;
            written = written.wrapping_add(m as u32);
            continue;
        }
        unsafe { DosSleep(8) };
    }
    unsafe {
        if !mine() {
            Rs2AudioStop(h);
        }
        Rs2AudioClose(h);
    }
}

extern "stdcall" fn run(p: usize) -> u32 {
    urgent();
    let s = unsafe { Box::from_raw(p as *mut Sound) };
    play(&s);
    PLAYING.fetch_sub(1, Ordering::AcqRel);
    0
}

/// The file of WIN.INI's [sounds] entry `name`: "file, description".
fn alias(name: &str) -> Option<String> {
    let mut b = [0u8; 260];
    let k = z(name);
    unsafe { GetProfileStringA(c"sounds".as_ptr() as _, k.as_ptr(), c"".as_ptr() as _, b.as_mut_ptr(), 260) };
    let v = text_a(b.as_ptr() as usize);
    let f = v.split(',').next().unwrap_or("").trim();
    (!f.is_empty()).then(|| String::from(f))
}

/// A file, looked for as Windows does: the current directory, Windows'
/// own, the PATH; ".wav" goes without saying.
fn file(name: &str) -> Option<Vec<u8>> {
    let mut b = [0u8; 260];
    let n = z(name);
    if win16() {
        let found = host16(HOST_SOUND, n.as_ptr() as u32, b.as_mut_ptr() as u32, 0, 0, 0, 0) != 0;
        return if found { read_file(&text_a(b.as_ptr() as usize)) } else { None };
    }
    let mut part = 0;
    if unsafe { SearchPathA(core::ptr::null(), n.as_ptr(), c".wav".as_ptr() as _, 260, b.as_mut_ptr(), &mut part) } == 0 {
        return None;
    }
    read_file(&text_a(b.as_ptr() as usize))
}

/// What a WAVE file's bytes are to be played as.
fn sound(d: &[u8]) -> Option<(Format, Vec<u8>)> {
    let w = wav::parse(d).ok()?;
    let f = Format::of(w.format)?;
    Some((f, f.convert(w.data(d)).into_owned()))
}

/// The WAVE file in memory at `p`: as long as its header says.
fn memory(p: usize) -> &'static [u8] {
    if p == 0 || bytes(p, 4) != b"RIFF" { &[] } else { bytes(p, rd(p, 4).saturating_add(8)) }
}

/// The sound's bytes by its name and SND_ flags.
fn find(name: usize, module: usize, fl: u32, wide: bool) -> Option<(Format, Vec<u8>)> {
    if fl & SND_RESOURCE != 0 {
        let s = if name >> 16 == 0 { Vec::new() } else { z(&text(name, wide)) };
        let n = if name >> 16 == 0 { name as *const u8 } else { s.as_ptr() };
        unsafe {
            let r = FindResourceA(module, n, c"WAVE".as_ptr() as _);
            if r == 0 {
                return None;
            }
            let p = LockResource(LoadResource(module, r));
            return sound(bytes(p, SizeofResource(module, r)));
        }
    }
    if fl & SND_MEMORY != 0 {
        return sound(memory(name));
    }
    let n = if fl & SND_ALIAS_ID != 0 && fl & SND_ALIAS != 0 || name >> 16 == 0 {
        // sndAlias('S', '*') and the like.
        String::from(match (name >> 8) as u8 {
            b'*' => "SystemAsterisk",
            b'?' => "SystemQuestion",
            b'H' => "SystemHand",
            b'E' => "SystemExit",
            b'S' => "SystemStart",
            b'W' => "SystemWelcome",
            b'!' => "SystemExclamation",
            _ => "SystemDefault",
        })
    } else {
        text(name, wide)
    };
    trace!("PlaySound {n:?} {fl:x}");
    let by_alias = || alias(&n).and_then(|f| file(&f));
    let d = match (fl & SND_ALIAS != 0, fl & SND_FILENAME != 0) {
        (true, false) => by_alias(),
        (false, true) => file(&n),
        _ => by_alias().or_else(|| file(&n)),
    }?;
    sound(&d)
}

/// Stop the sound playing.
fn stop() -> u32 {
    TURN.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
}

pub fn play_sound(name: usize, module: usize, fl: u32, wide: bool) -> u32 {
    if name == 0 || fl & SND_PURGE != 0 {
        stop();
        return 1;
    }
    if !have_sound() {
        return 0;
    }
    if fl & SND_NOSTOP != 0 && PLAYING.load(Ordering::Acquire) != 0 {
        return 0;
    }
    let found = find(name, module, fl, wide).or_else(|| {
        // The default sound instead.
        (fl & SND_NODEFAULT == 0).then(|| alias("SystemDefault").and_then(|f| file(&f))).flatten().and_then(|d| sound(&d))
    });
    let Some((f, data)) = found else {
        if fl & SND_NODEFAULT == 0 {
            unsafe { MessageBeep(0) };
        }
        return 0;
    };
    let looped = fl & SND_LOOP != 0 && fl & SND_ASYNC != 0;
    let s = Sound { rate: f.dev.rate, channels: f.dev.channels as u32, bits: f.dev.bits as u32, data, looped, turn: stop() };
    PLAYING.fetch_add(1, Ordering::AcqRel);
    if fl & SND_ASYNC != 0 {
        let p = Box::into_raw(Box::new(s));
        if spawn(run, p as usize) {
            return 1;
        }
        drop(unsafe { Box::from_raw(p) });
        PLAYING.fetch_sub(1, Ordering::AcqRel);
        return 0;
    }
    play(&s);
    PLAYING.fetch_sub(1, Ordering::AcqRel);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PlaySoundA(name: usize, module: usize, fl: u32) -> u32 {
    play_sound(name, module, fl, false)
}

/// WINMM has it under both names.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PlaySound(name: usize, module: usize, fl: u32) -> u32 {
    play_sound(name, module, fl, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PlaySoundW(name: usize, module: usize, fl: u32) -> u32 {
    play_sound(name, module, fl, true)
}

/// sndPlaySound has only the flags below SND_ALIAS.
#[unsafe(no_mangle)]
pub extern "stdcall" fn sndPlaySoundA(name: usize, fl: u32) -> u32 {
    play_sound(name, 0, fl & 0x1f, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn sndPlaySoundW(name: usize, fl: u32) -> u32 {
    play_sound(name, 0, fl & 0x1f, true)
}
