//! W32STUB.DLL: the polite stubs of rs2's Win32 layer (docs/WIN32.md,
//! "Polite stubs"). It exports one stub per function of the Windows
//! system DLLs, named "DLL.Function" (table.rs, made by
//! tools/scripts/gen_w32_stubs.py from MinGW-w64's import libraries and
//! headers). The kernel's PE loader binds an import to it when a system
//! DLL rs2 implements lacks the function, or when rs2 has no DLL for that
//! system DLL yet (WIN32_MODULES maps those to W32STUB). A program that
//! only checks for a function, or calls one it can live without, then
//! loads and runs instead of failing with a missing import.
//!
//! A stub pops its arguments as stdcall (nothing for a cdecl function),
//! sets the last error to ERROR_CALL_NOT_IMPLEMENTED and returns the
//! failure value of its return type: E_NOTIMPL for an HRESULT, the error
//! for an LSTATUS, MMSYSERR_NOTSUPPORTED, SOCKET_ERROR, else 0. Its first
//! call is logged to the kernel log ("w32stub: OLE32.CoInitialize").

#![no_std]
#![cfg_attr(target_arch = "x86", no_main)]

extern crate os2;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

use core::sync::atomic::{AtomicU32, Ordering};

mod table;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
pub extern "C" fn DllMain(_h: usize, _reason: u32, _: usize) -> i32 {
    1
}

unsafe extern "C" {
    #[link_name = "RS2API.4"]
    fn Rs2DebugTrace(psz: *const u8) -> u32;
}

const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

/// The stubs called so far (each is logged once).
static CALLED: [AtomicU32; table::COUNT.div_ceil(32)] = [const { AtomicU32::new(0) }; table::COUNT.div_ceil(32)];

/// Rs2W32StubDll: the number (from 1) of a system DLL rs2 has only
/// these stubs for, by its name ("COMCTL32", upper case), else 0 (W32KERN:
/// LoadLibrary and GetModuleHandle of it).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Rs2W32StubDll(name: *const u8) -> u32 {
    let mut n = 0;
    while unsafe { *name.add(n) } != 0 {
        n += 1;
    }
    let s = unsafe { core::slice::from_raw_parts(name, n) };
    table::STUB_DLLS.iter().position(|d| d.as_bytes() == s).map_or(0, |i| i as u32 + 1)
}

/// Rs2W32StubDllName: the name of DLL number `i` (NUL-terminated), or
/// null.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32StubDllName(i: u32) -> *const u8 {
    static NAMES: [[u8; 16]; 64] = {
        let mut out = [[0u8; 16]; 64];
        let mut i = 0;
        while i < table::STUB_DLLS.len() && i < 64 {
            let b = table::STUB_DLLS[i].as_bytes();
            let mut j = 0;
            while j < b.len() && j < 15 {
                out[i][j] = b[j];
                j += 1;
            }
            i += 1;
        }
        out
    };
    match (i as usize).checked_sub(1) {
        Some(k) if k < table::STUB_DLLS.len() => NAMES[k].as_ptr(),
        _ => core::ptr::null(),
    }
}

/// The name of stub `id`.
fn name(id: usize) -> &'static str {
    table::NAMES.split('\0').nth(id).unwrap_or("?")
}

/// Stub `id` was called: log it the first time, set the last error and
/// return (edx:eax) its argument bytes and failure value.
extern "C" fn called(id: u32) -> u64 {
    let id = id as usize;
    if id >= table::COUNT {
        return 0;
    }
    let bit = 1 << (id % 32);
    if CALLED[id / 32].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        let mut b = [0u8; 128];
        let mut n = 0;
        for &c in b"w32stub: ".iter().chain(name(id).as_bytes()).chain(b" (not implemented)") {
            if n < b.len() - 1 {
                b[n] = c;
                n += 1;
            }
        }
        unsafe { Rs2DebugTrace(b.as_ptr()) };
    }
    unsafe {
        // The TEB's last error.
        #[cfg(target_arch = "x86")]
        core::arch::asm!("mov fs:[0x34], {:e}", in(reg) ERROR_CALL_NOT_IMPLEMENTED, options(nostack, preserves_flags));
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("mov gs:[0x68], {:e}", in(reg) ERROR_CALL_NOT_IMPLEMENTED, options(nostack, preserves_flags));
    }
    let value = table::VALUES[table::RET[id] as usize];
    let args = table::ARGS[id] as u32 * 4;
    // DBGHELP's version, which programs read without a look at the
    // pointer (Java's crash reports): API_VERSION's major, minor, revision.
    static IMAGEHLP: [u16; 4] = [4, 0, 5, 0];
    let value = if args == 0 && name(id) == "DBGHELP.ImagehlpApiVersion" { IMAGEHLP.as_ptr() as usize as u32 } else { value };
    (args as u64) << 32 | value as u64
}

/// The same on x64, where the caller has the arguments to remove.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub extern "C" fn common() {
    core::arch::naked_asm!(
        "sub rsp, 40",
        "mov ecx, eax",
        "call {f}",
        "mov eax, eax",
        "add rsp, 40",
        "ret",
        f = sym called,
    );
}

// The common stub, entered from __sN with N in eax and the caller's
// return address and arguments on the (4-byte aligned) stack.
#[cfg(target_arch = "x86")]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub extern "C" fn common() {
    core::arch::naked_asm!(
        "push ebp",
        "mov ebp, esp",
        "and esp, -16",
        "sub esp, 12",
        "push eax",
        "call {f}",
        "mov esp, ebp",
        "pop ebp",
        // Return, popping the arguments (edx bytes).
        "pop ecx",
        "add esp, edx",
        "jmp ecx",
        f = sym called,
    );
}
