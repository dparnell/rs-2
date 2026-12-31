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
//! - wasapi.rs: MMDEVAPI, the sound of Windows since Vista;
//! - wavemix.rs: WAVEMIX's sessions and channels;
//! - driver.rs: installable drivers (there are none).
//!
//! Functions named Rs2Mm... are WIN16's: they take flat addresses, and
//! the 16:16 ones the program must get back beside them.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]
// (WIN16's part.)
#![cfg_attr(target_arch = "x86_64", allow(dead_code))]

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
#[cfg(target_arch = "x86")]
mod mm16;
#[cfg(target_arch = "x86")]
mod mmio16;
mod sound;
pub mod sys;
#[cfg(target_arch = "x86")]
mod thunks;
mod time;
mod wasapi;
mod wavein;
#[cfg(target_arch = "x86")]
mod wavemix;
mod waveout;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));
#[cfg(target_arch = "x86_64")]
#[path = "../../../userland-win64/w64build/src/callback.rs"]
mod callback;

/// The size of a pointer, handle, WPARAM or LPARAM (docs/WIN64.md).
pub const PTR: usize = size_of::<usize>();

/// An offset in a structure: in the 32-bit and in the 64-bit one.
pub const fn at(o32: usize, o64: usize) -> usize {
    if PTR == 8 { o64 } else { o32 }
}

/// A handle to return, or for a structure: sign-extended in Win64.
pub const fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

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

/// f32's `%` calls it; x64 Windows targets take it from the C library,
/// which these DLLs do without.
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
extern "C" fn fmodf(a: f32, b: f32) -> f32 {
    libm::fmodf(a, b)
}
