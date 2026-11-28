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
#![no_main]

extern crate os2;

use core::sync::atomic::{AtomicU32, Ordering};

mod table;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

unsafe extern "C" {
    #[link_name = "RS2API.4"]
    fn Rs2DebugTrace(psz: *const u8) -> u32;
}

const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
const TEB_LAST_ERROR: u32 = 0x34;

/// The stubs called so far (each is logged once).
static CALLED: [AtomicU32; table::COUNT.div_ceil(32)] = [const { AtomicU32::new(0) }; table::COUNT.div_ceil(32)];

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
        let teb: u32;
        core::arch::asm!("mov {}, fs:[0x18]", out(reg) teb, options(nostack, readonly, preserves_flags));
        ((teb + TEB_LAST_ERROR) as *mut u32).write_volatile(ERROR_CALL_NOT_IMPLEMENTED);
    }
    let value = table::VALUES[table::RET[id] as usize];
    let args = table::ARGS[id] as u32 * 4;
    (args as u64) << 32 | value as u64
}

// The common stub, entered from __sN with N in eax and the caller's
// return address and arguments on the (4-byte aligned) stack.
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
