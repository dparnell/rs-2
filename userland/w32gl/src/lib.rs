//! W32GL.DLL: OPENGL32.DLL and GLU32.DLL for Win32 programs (docs/GPU.md,
//! "OPENGL32"): GL (every command of desktop GL's versions and
//! extensions, as wglGetProcAddress finds them), GLU and WGL.
//!
//! As OS/2's OPENGL.DLL (userland/opengl), the work is done in long mode
//! by OGL64.DLL, loaded on the first call (Rs2LoadModule64). Every entry
//! point is a stub that puts its OGL64 entry number in EAX and calls
//! `common`, which calls OGL64's `ogl_entry_w32` far (CS 0x6B); that reads
//! the arguments from this stack, past both return addresses. The stub
//! then returns as stdcall, popping them; results come in EDX:EAX.
//! wglGetProcAddress, wglUseFontBitmaps (font.rs) and wglUseFontOutlines
//! (outline.rs) are the functions here.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;
extern crate os2;

use core::sync::atomic::{AtomicU32, Ordering};

unsafe extern "C" {
    /// RS2API 700: load a 64-bit DLL into this (32-bit) program.
    #[link_name = "RS2API.700"]
    fn Rs2LoadModule64(fail: *mut u8, cbfail: u32, name: *const u8, phmod: *mut u32) -> u32;
}

/// The far pointer to OGL64's `ogl_entry_w32`: offset, then the 64-bit
/// code selector (0 until OGL64 is loaded).
#[unsafe(no_mangle)]
static mut W32GL_ENTRY: [u32; 2] = [0, 0];

/// W32USER's Rs2W32DcWindow, GetCurrentObject, GetPaletteEntries and
/// GetStockObject, for OGL64's WGL (ogl_w32_init).
static mut W32USER_FNS: [u32; 4] = [0; 4];

/// 0: OGL64 not loaded yet, 1: being loaded, 2: loaded, 3: failed.
static STATE: AtomicU32 = AtomicU32::new(0);
/// This DLL's module handle (wglGetProcAddress looks in its exports).
static HMOD: AtomicU32 = AtomicU32::new(0);

/// `name = entry / bytes,`: an entry point that calls OGL64's entry
/// `entry` and pops `bytes` of arguments.
macro_rules! stubs {
    ($($name:ident = $ord:literal / $bytes:literal,)*) => {$(
        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        pub extern "C" fn $name() {
            core::arch::naked_asm!("mov eax, {o}", "call {c}", "ret {n}",
                o = const $ord, c = sym crate::common, n = const $bytes);
        }
    )*};
}

mod exports;
mod font;
mod outline;

/// All entry points: EAX the entry, [ESP] the stub's return address,
/// then the program's, then its arguments. OGL64 is loaded on the first
/// call (on a 16-byte aligned stack, as Rust code expects); if it cannot
/// be, calls return 0.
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
        "xor edx, edx",
        "ret",
        "2:",
        "call fword ptr [{e}]",
        "ret",
        e = sym W32GL_ENTRY,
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
        unsafe { os2::DosQueryProcAddr(h, 0, c"ogl_entry_w32".as_ptr().cast(), &mut entry) }
    } else {
        rc
    };
    if rc != 0 || entry == 0 {
        let n = fail.iter().position(|&b| b == 0).unwrap_or(0);
        let what = core::str::from_utf8(&fail[..n]).unwrap_or("");
        os2::println!("W32GL: cannot load OGL64.DLL (error {rc} {what})");
        STATE.store(3, Ordering::Release);
        return;
    }
    // The offset before the selector, which says the pointer is ready.
    unsafe {
        let p = &raw mut W32GL_ENTRY;
        core::ptr::write_volatile(&raw mut (*p)[0], entry as u32);
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
        core::ptr::write_volatile(&raw mut (*p)[1], 0x6b);
    }
    // OGL64 finds a DC's window and palette through W32USER.
    let mut user = 0u32;
    unsafe {
        let t = &raw mut W32USER_FNS;
        if os2::DosLoadModule(fail.as_mut_ptr(), fail.len() as u32, c"W32USER".as_ptr().cast(), &mut user) == 0 {
            let names = [c"Rs2W32DcWindow", c"GetCurrentObject", c"GetPaletteEntries", c"GetStockObject"];
            for (i, n) in names.iter().enumerate() {
                let mut f = 0usize;
                os2::DosQueryProcAddr(user, 0, n.as_ptr().cast(), &mut f);
                (*t)[i] = f as u32;
            }
        }
        let init: extern "C" fn() = exports::ogl_w32_init;
        let init: extern "stdcall" fn(u32) -> u32 = core::mem::transmute(init);
        init(t as u32);
    }
    STATE.store(2, Ordering::Release);
}

/// wglGetProcAddress(name): an entry point here that OGL64 has (GL's
/// commands Mesa has, WGL's extensions); 0 for others.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub extern "C" fn wglGetProcAddress() {
    core::arch::naked_asm!(
        "push ebp",
        "mov ebp, esp",
        "and esp, -16",
        "sub esp, 16",
        "mov eax, [ebp + 8]",
        "mov [esp], eax",
        "call {f}",
        "mov esp, ebp",
        "pop ebp",
        "ret 4",
        f = sym get_proc,
    );
}

/// A stdcall export of a function here: the stack realigned to 16 bytes
/// for Rust, `n` arguments copied, then `extra` (a constant) after them.
macro_rules! own {
    ($name:ident => $f:path, $n:literal, $extra:literal) => {
        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        pub extern "C" fn $name() {
            core::arch::naked_asm!(
                "push ebp",
                "mov ebp, esp",
                "push esi",
                "push edi",
                "and esp, -16",
                "sub esp, {s}",
                "lea esi, [ebp + 8]",
                "mov edi, esp",
                "mov ecx, {n}",
                "cld",
                "rep movsd",
                "mov dword ptr [edi], {x}",
                "call {f}",
                "lea esp, [ebp - 8]",
                "pop edi",
                "pop esi",
                "pop ebp",
                "ret {b}",
                n = const $n,
                x = const $extra,
                b = const $n * 4,
                s = const ($n * 4 + 4 + 15) / 16 * 16,
                f = sym $f,
            );
        }
    };
}

own!(wglUseFontBitmapsA => font::use_font_bitmaps, 4, 0);
own!(wglUseFontBitmapsW => font::use_font_bitmaps, 4, 1);
own!(wglUseFontOutlinesA => outline::use_font_outlines, 8, 0);
own!(wglUseFontOutlinesW => outline::use_font_outlines, 8, 1);

extern "C" fn get_proc(name: *const u8) -> usize {
    if name.is_null() || (name as usize) < 0x10000 {
        return 0;
    }
    let mut p = 0usize;
    unsafe {
        if os2::DosQueryProcAddr(HMOD.load(Ordering::Relaxed), 0, name, &mut p) != 0 {
            return 0;
        }
        let has: extern "C" fn() = exports::ogl_w32_has;
        let has: extern "stdcall" fn(u32) -> u32 = core::mem::transmute(has);
        if has(name as u32) == 0 {
            return 0;
        }
    }
    p
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(hmod: u32, _flag: u32) -> u32 {
    HMOD.store(hmod, Ordering::Relaxed);
    1
}
