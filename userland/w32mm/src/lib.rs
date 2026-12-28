//! W32MM.DLL: WINMM of rs2's Win32 layer (docs/WIN32.md, "Sound"), and
//! what WIN16.DLL's MMSYSTEM and WAVEMIX stand on (docs/WIN16.md).
//!
//! - sys.rs: the system calls, locks, threads, strings;
//! - kern.rs: KERNEL32's functions, or OS/2's in a Windows task;
//! - host.rs: how a program hears of something (window, thread, event or
//!   function, 32- or 16-bit);
//! - format.rs, waveout.rs, wavein.rs: the wave devices, on the kernel's
//!   streams;
//! - midi_out.rs: MIDI output (rs2's synthesizer) and MIDI streams;
//! - sound.rs: PlaySound;
//! - mixer.rs: the mixer, the auxiliary devices, the joysticks;
//! - time.rs: timeGetTime and the multimedia timers;
//! - mmio.rs: RIFF files; mmio16.rs: the same for 16-bit programs;
//! - mm16.rs: a 16-bit program's opens and headers;
//! - mci.rs: MCI, on rs2's MDM.DLL;
//! - wavemix.rs: WAVEMIX's sessions and channels;
//! - driver.rs: installable drivers (there are none).
//!
//! Functions named Rs2Mm... are WIN16's: they take flat addresses, and
//! the 16:16 ones the program must get back beside them.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod driver;
pub mod host;
mod kern;
mod mci;
mod format;
mod midi_out;
mod mixer;
mod mmio;
mod mm16;
mod mmio16;
mod sound;
pub mod sys;
mod thunks;
mod time;
mod wavein;
mod wavemix;
mod waveout;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

/// MMSYSERR_ codes.
pub mod err {
    pub const ERROR: u32 = 1;
    pub const BADDEVICEID: u32 = 2;
    pub const ALLOCATED: u32 = 4;
    pub const INVALHANDLE: u32 = 5;
    pub const NODRIVER: u32 = 6;
    pub const NOMEM: u32 = 7;
    pub const NOTSUPPORTED: u32 = 8;
    pub const BADERRNUM: u32 = 9;
    pub const INVALFLAG: u32 = 10;
    pub const INVALPARAM: u32 = 11;
    pub const BADFORMAT: u32 = 32;
    pub const STILLPLAYING: u32 = 33;
    pub const UNPREPARED: u32 = 34;
}
