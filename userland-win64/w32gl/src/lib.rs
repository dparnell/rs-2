//! The 64-bit W32GL.DLL: OPENGL32.DLL and GLU32.DLL for 64-bit Win32
//! programs (docs/GPU.md, "OPENGL32").
//!
//! OGL64.DLL does the work, as for 32-bit programs (userland/w32gl), but
//! nothing is in between: OGL64 has a table of its entries in Windows' x64
//! convention (userland64/opengl/dispatch64.c, numbered as the 32-bit
//! ones), and every entry point here jumps through it. Until the first
//! call the table is one of `first`, which loads OGL64. The list of entry
//! points and wglUseFontBitmaps and wglUseFontOutlines are the 32-bit
//! DLL's own files.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;
extern crate os2;

use core::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// OGL64's entries by number, or `first` for each until it is loaded.
static TABLE: AtomicPtr<Entry> = AtomicPtr::new(&raw const exports::FIRST as *mut Entry);
type Entry = unsafe extern "C" fn();
/// 0: OGL64 not loaded yet, 1: being loaded, 2: loaded, 3: failed.
static STATE: AtomicU32 = AtomicU32::new(0);

/// `name = entry / bytes,` (the bytes are the 32-bit DLL's): an entry
/// point that jumps to OGL64's entry `entry`, all registers but RAX and
/// R10 as the program set them.
macro_rules! stubs {
    ($($name:ident = $ord:literal / $bytes:literal,)*) => {
        $(
            #[unsafe(naked)]
            #[unsafe(no_mangle)]
            pub extern "C" fn $name() {
                core::arch::naked_asm!("mov eax, {o}", "mov r10, [rip + {t}]", "jmp [r10 + rax*8]",
                    o = const $ord, t = sym crate::TABLE);
            }
        )*
        /// One more than the last entry's number.
        pub const COUNT: usize = {
            let mut n = 0;
            $(if $ord >= n { n = $ord + 1; })*
            n
        };
        pub static FIRST: [crate::Entry; COUNT] = [crate::first; COUNT];
    };
}

#[path = "../../../userland/w32gl/src/exports.rs"]
mod exports;
#[path = "../../../userland/w32gl/src/font.rs"]
mod font;
#[path = "../../../userland/w32gl/src/outline.rs"]
mod outline;

/// Entry EAX before OGL64 is there: load it, then go to the entry with
/// the arguments as they came. If it cannot be loaded, calls return 0.
#[unsafe(naked)]
unsafe extern "C" fn first() {
    core::arch::naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "sub rsp, 96",
        "movups [rsp + 32], xmm0",
        "movups [rsp + 48], xmm1",
        "movups [rsp + 64], xmm2",
        "movups [rsp + 80], xmm3",
        "call {load}",
        "mov r10, rax",
        "movups xmm0, [rsp + 32]",
        "movups xmm1, [rsp + 48]",
        "movups xmm2, [rsp + 64]",
        "movups xmm3, [rsp + 80]",
        "add rsp, 96",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "test r10, r10",
        "jz 2f",
        "jmp [r10 + rax*8]",
        "2:",
        "xor eax, eax",
        "ret",
        load = sym load,
    );
}

/// The table of OGL64's entries (0 if it cannot be loaded).
extern "C" fn load() -> *mut Entry {
    loop {
        match STATE.compare_exchange(0, 1, Ordering::Acquire, Ordering::Acquire) {
            Ok(_) => break,
            Err(1) => unsafe {
                os2::DosSleep(1);
            },
            Err(2) => return TABLE.load(Ordering::Acquire),
            Err(_) => return core::ptr::null_mut(),
        }
    }
    let mut fail = [0u8; 32];
    let (mut h, mut start) = (0u32, 0usize);
    let rc = unsafe {
        match os2::DosLoadModule(fail.as_mut_ptr(), fail.len() as u32, c"OGL64".as_ptr().cast(), &mut h) {
            0 => os2::DosQueryProcAddr(h, 0, c"ogl_w64_start".as_ptr().cast(), &mut start),
            rc => rc,
        }
    };
    let failed = |what: &str| {
        os2::println!("W32GL: cannot use OGL64.DLL ({what}, error {rc})");
        STATE.store(3, Ordering::Release);
        core::ptr::null_mut()
    };
    if rc != 0 || start == 0 {
        let n = fail.iter().position(|&b| b == 0).unwrap_or(0);
        return failed(core::str::from_utf8(&fail[..n]).unwrap_or(""));
    }
    // OGL64 finds a DC's window and palette through W32USER.
    let mut fns = [0usize; 4];
    let mut user = 0u32;
    unsafe {
        if os2::DosLoadModule(fail.as_mut_ptr(), fail.len() as u32, c"W32USER".as_ptr().cast(), &mut user) == 0 {
            let names = [c"Rs2W32DcWindow", c"GetCurrentObject", c"GetPaletteEntries", c"GetStockObject"];
            for (n, f) in names.iter().zip(&mut fns) {
                os2::DosQueryProcAddr(user, 0, n.as_ptr().cast(), f);
            }
        }
    }
    let mut n = 0u32;
    let start: extern "sysv64" fn(*const usize, *mut u32) -> *mut Entry = unsafe { core::mem::transmute(start) };
    let table = start(fns.as_ptr(), &mut n);
    if (n as usize) < exports::COUNT {
        return failed("an older one");
    }
    TABLE.store(table, Ordering::Release);
    STATE.store(2, Ordering::Release);
    table
}

/// An entry point here that OGL64 has (GL's commands Mesa has, WGL's
/// extensions); 0 for others.
#[unsafe(no_mangle)]
pub extern "C" fn wglGetProcAddress(name: *const u8) -> usize {
    if (name as usize) < 0x10000 {
        return 0;
    }
    // (DllMain is given the image's address, not the handle.)
    let (mut h, mut p) = (0u32, 0usize);
    unsafe {
        if os2::DosQueryModuleHandle(c"W32GL".as_ptr().cast(), &mut h) != 0 || os2::DosQueryProcAddr(h, 0, name, &mut p) != 0 {
            return 0;
        }
        let has: extern "C" fn() = exports::ogl_w32_has;
        let has: extern "C" fn(*const u8) -> u32 = core::mem::transmute(has);
        if has(name) == 0 {
            return 0;
        }
    }
    p
}

#[unsafe(no_mangle)]
pub extern "C" fn wglUseFontBitmapsA(hdc: u32, first: u32, count: u32, base: u32) -> u32 {
    font::use_font_bitmaps(hdc, first, count, base, 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn wglUseFontBitmapsW(hdc: u32, first: u32, count: u32, base: u32) -> u32 {
    font::use_font_bitmaps(hdc, first, count, base, 1)
}

#[unsafe(no_mangle)]
pub extern "C" fn wglUseFontOutlinesA(hdc: u32, first: u32, count: u32, base: u32, dev: f32, ext: f32, format: u32, gmf: *mut f32) -> u32 {
    outline::use_font_outlines(hdc, first, count, base, dev, ext, format, gmf, 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn wglUseFontOutlinesW(hdc: u32, first: u32, count: u32, base: u32, dev: f32, ext: f32, format: u32, gmf: *mut f32) -> u32 {
    outline::use_font_outlines(hdc, first, count, base, dev, ext, format, gmf, 1)
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}
