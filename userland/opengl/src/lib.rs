//! OPENGL.DLL: OS/2 Warp 4's OpenGL 1.1 for 32-bit programs (docs/GPU.md,
//! "PGL"): PGL (ordinals 1-19), GL (20-325) and GLU (326-369), with IBM's
//! ordinals (ordinals.txt).
//!
//! The work is done in long mode by OGL64.DLL (userland64/opengl: Mesa
//! behind it), which the first call loads into the program
//! (Rs2LoadModule64). Every entry point is a stub that puts its ordinal in
//! EAX and calls OGL64's `ogl_entry32` far, with CS 0x6B: it reads the
//! arguments from this stack (_System) and returns the result in EAX.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate os2;

use core::sync::atomic::{AtomicU32, Ordering};

unsafe extern "C" {
    /// RS2API 700: load a 64-bit DLL into this (32-bit) program.
    #[link_name = "RS2API.700"]
    fn Rs2LoadModule64(fail: *mut u8, cbfail: u32, name: *const u8, phmod: *mut u32) -> u32;
}

/// The far pointer to OGL64's `ogl_entry32`: offset, then the 64-bit code
/// selector (0 until OGL64 is loaded).
#[unsafe(no_mangle)]
static mut OGL64_ENTRY: [u32; 2] = [0, 0];

/// 0: OGL64 not loaded yet, 1: being loaded, 2: loaded, 3: failed.
static STATE: AtomicU32 = AtomicU32::new(0);

/// `name = ordinal,`: an entry point that calls ordinal `ordinal` of OGL64.
macro_rules! stubs {
    ($($name:ident = $ord:literal,)*) => {$(
        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        pub extern "C" fn $name() {
            core::arch::naked_asm!("mov eax, {o}", "jmp {c}", o = const $ord, c = sym crate::common);
        }
    )*};
}

mod exports;
mod font;

/// A _System export of a function here: the stack realigned to 16 bytes
/// for Rust and `n` arguments copied (the caller pops them).
macro_rules! own {
    ($name:ident => $f:path, $n:literal) => {
        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        pub extern "C" fn $name() {
            core::arch::naked_asm!(
                "push ebp",
                "mov ebp, esp",
                "push esi",
                "push edi",
                "and esp, -16",
                "sub esp, 32",
                "lea esi, [ebp + 8]",
                "mov edi, esp",
                "mov ecx, {n}",
                "cld",
                "rep movsd",
                "call {f}",
                "lea esp, [ebp - 8]",
                "pop edi",
                "pop esi",
                "pop ebp",
                "ret",
                n = const $n,
                f = sym $f,
            );
        }
    };
}

own!(pglUseFont => font::use_font, 7);
own!(pglUsePMBitmapFont => font::use_pm_bitmap_font, 5);
own!(pglGrabFrontBitmap => font::grab_front_bitmap, 3);
own!(pglReleaseFrontBitmap => font::release_front_bitmap, 1);

/// All entry points: EAX the ordinal, [ESP] the program's return address,
/// then its arguments. OGL64 is loaded on the first call (on a 16-byte
/// aligned stack, as Rust code expects); if it cannot be, calls return 0.
#[unsafe(naked)]
extern "C" fn common() {
    core::arch::naked_asm!(
        "cmp dword ptr [{e} + 4], 0",
        "jne 2f",
        "push ebp",
        "mov ebp, esp",
        "push eax",
        "and esp, -16",
        "call {load}",
        "mov eax, [ebp - 4]",
        "mov esp, ebp",
        "pop ebp",
        "cmp dword ptr [{e} + 4], 0",
        "jne 2f",
        "xor eax, eax",
        "ret",
        "2:",
        "call fword ptr [{e}]",
        "ret",
        e = sym OGL64_ENTRY,
        load = sym load,
    );
}

extern "C" fn load() {
    loop {
        match STATE.compare_exchange(0, 1, Ordering::Acquire, Ordering::Acquire) {
            Ok(_) => break,
            Err(1) => unsafe {
                os2::DosSleep(1);
            },
            Err(_) => return,
        }
    }
    let mut fail = [0u8; 32];
    let mut h = 0u32;
    let rc = unsafe { Rs2LoadModule64(fail.as_mut_ptr(), fail.len() as u32, c"OGL64".as_ptr().cast(), &mut h) };
    let mut entry = 0usize;
    let rc = if rc == 0 {
        unsafe { os2::DosQueryProcAddr(h, 0, c"ogl_entry32".as_ptr().cast(), &mut entry) }
    } else {
        rc
    };
    if rc != 0 || entry == 0 {
        let n = fail.iter().position(|&b| b == 0).unwrap_or(0);
        let what = core::str::from_utf8(&fail[..n]).unwrap_or("");
        os2::println!("OPENGL: cannot load OGL64.DLL (error {rc} {what})");
        STATE.store(3, Ordering::Release);
        return;
    }
    // The offset before the selector, which says the pointer is ready.
    unsafe {
        let p = &raw mut OGL64_ENTRY;
        core::ptr::write_volatile(&raw mut (*p)[0], entry as u32);
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
        core::ptr::write_volatile(&raw mut (*p)[1], 0x6b);
    }
    STATE.store(2, Ordering::Release);
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}
