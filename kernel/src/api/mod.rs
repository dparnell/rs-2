//! The OS/2 API gate.
//!
//! Imports of kernel-implemented modules point at `int 0x99` stubs in the
//! gate object (see [`crate::loader::gate`]). This module identifies the
//! API from the stub address, gives the implementation access to its
//! arguments according to the calling convention, and emulates the return.
//!
//! * 32-bit `_System`: arguments at `ESP+4`, caller pops; result in EAX.
//! * 16-bit far `_Pascal`: arguments pushed left to right above the far
//!   return address, callee pops them; result in AX.
//! * 64-bit (long mode, docs/API64.md): System V, arguments in RDI, RSI,
//!   RDX, RCX, R8, R9 and then above the return address; result in RAX.

pub mod api64;
pub mod audio;
pub mod debug;
pub mod deldir;
pub mod doscalls;
pub mod exceptions;
pub mod exceptions64;
pub mod file;
pub mod filelock;
pub mod fsctl;
pub mod fslog;
pub mod gpu;
pub mod gpu3d;
pub mod gpu_i915;
pub mod gpu_nouveau;
pub mod svga;
pub mod ioctl;
pub mod cdioctl;
pub mod oemdev;
pub mod harderr;
pub mod kbdapi;
pub mod lan;
pub mod moncalls;
pub mod memx;
pub mod module;
pub mod mou;
pub mod msg;
pub mod nls;
pub mod perf;
pub mod npipe;
pub mod proc;
pub mod procinfo;
pub mod pty;
pub mod queue;
pub mod resource;
pub mod kmodapi;
pub mod rs2api;
pub mod signal;
pub mod sockets;
pub mod sem;
pub mod sesmgr;
pub mod shmem;
pub mod submem;
pub mod subsys;
pub mod sysctl;
pub mod sysstate;
pub mod thunk;
pub mod timer;
pub mod avio;
pub mod vio;
pub mod vdm;
pub mod viowin;
pub mod win16;
pub mod win32;
pub mod win64;
mod xstate;
pub mod wlan;
pub mod keychain;
pub mod xproc;
pub mod names;
mod names_gen;
mod names64_gen;
mod sigs;
mod sigs_retf;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::arch::idt::TrapFrame;
use crate::loader::gate;
use crate::sync::{SpinGuard, SpinLock};
use crate::task::thread::Thread;
use crate::task::{sched, Process};
use crate::vm::{self, AddressSpace};

/// Common OS/2 error codes.
pub mod err {
    pub const NO_ERROR: u32 = 0;
    pub const INVALID_FUNCTION: u32 = 1;
    pub const FILE_NOT_FOUND: u32 = 2;
    pub const PATH_NOT_FOUND: u32 = 3;
    pub const TOO_MANY_OPEN_FILES: u32 = 4;
    pub const ACCESS_DENIED: u32 = 5;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NOT_ENOUGH_MEMORY: u32 = 8;
    pub const INVALID_ACCESS: u32 = 12;
    pub const INVALID_DATA: u32 = 13;
    pub const INVALID_DRIVE: u32 = 15;
    pub const CURRENT_DIRECTORY: u32 = 16;
    pub const NOT_SAME_DEVICE: u32 = 17;
    pub const NO_MORE_FILES: u32 = 18;
    pub const WRITE_PROTECT: u32 = 19;
    pub const NOT_READY: u32 = 21;
    pub const SHARING_VIOLATION: u32 = 32;
    pub const HANDLE_EOF: u32 = 38;
    pub const NOT_SUPPORTED: u32 = 50;
    pub const FILE_EXISTS: u32 = 80;
    pub const CANNOT_MAKE: u32 = 82;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const INTERRUPT: u32 = 95;
    pub const SEM_IS_SET: u32 = 102;
    pub const TOO_MANY_SEM_REQUESTS: u32 = 103;
    pub const SEM_OWNER_DIED: u32 = 105;
    pub const DRIVE_LOCKED: u32 = 108;
    pub const BROKEN_PIPE: u32 = 109;
    pub const OPEN_FAILED: u32 = 110;
    pub const BUFFER_OVERFLOW: u32 = 111;
    pub const DISK_FULL: u32 = 112;
    pub const NO_MORE_SEARCH_HANDLES: u32 = 113;
    pub const INVALID_TARGET_HANDLE: u32 = 114;
    pub const INVALID_CATEGORY: u32 = 117;
    pub const INVALID_VERIFY_SWITCH: u32 = 118;
    pub const CALL_NOT_IMPLEMENTED: u32 = 120;
    pub const SEM_TIMEOUT: u32 = 121;
    pub const INSUFFICIENT_BUFFER: u32 = 122;
    pub const INVALID_NAME: u32 = 123;
    pub const INVALID_LEVEL: u32 = 124;
    pub const NO_VOLUME_LABEL: u32 = 125;
    pub const MOD_NOT_FOUND: u32 = 126;
    pub const PROC_NOT_FOUND: u32 = 127;
    pub const WAIT_NO_CHILDREN: u32 = 128;
    pub const CHILD_NOT_COMPLETE: u32 = 129;
    pub const NEGATIVE_SEEK: u32 = 131;
    pub const SEEK_ON_DEVICE: u32 = 132;
    pub const INVALID_SEGMENT_NUMBER: u32 = 180;
    pub const INVALID_ORDINAL: u32 = 182;
    pub const INVALID_FLAG_NUMBER: u32 = 186;
    pub const SEM_NOT_FOUND: u32 = 187;
    pub const INVALID_STARTING_CODESEG: u32 = 188;
    pub const INVALID_STACKSEG: u32 = 189;
    pub const ENVVAR_NOT_FOUND: u32 = 203;
    pub const NO_SIGNAL_SENT: u32 = 205;
    pub const FILENAME_EXCED_RANGE: u32 = 206;
    pub const META_EXPANSION_TOO_LONG: u32 = 208;
    pub const INVALID_SIGNAL_NUMBER: u32 = 209;
    pub const THREAD_1_INACTIVE: u32 = 210;
    pub const NO_DATA: u32 = 232;
    pub const INVALID_EA_NAME: u32 = 254;
    pub const EA_LIST_INCONSISTENT: u32 = 255;
    pub const EA_LIST_TOO_LONG: u32 = 256;
    pub const NO_MORE_ITEMS: u32 = 259;
    pub const SEARCH_STRUC_REUSED: u32 = 260;
    pub const EAS_DIDNT_FIT: u32 = 275;
    pub const EA_FILE_CORRUPT: u32 = 276;
    pub const EA_TABLE_FULL: u32 = 277;
    pub const INVALID_EA_HANDLE: u32 = 278;
    pub const EAS_NOT_SUPPORTED: u32 = 282;
    pub const NEED_EAS_FOUND: u32 = 283;
    pub const NOT_OWNER: u32 = 288;
    pub const TOO_MANY_POSTS: u32 = 298;
    pub const ALREADY_POSTED: u32 = 299;
    pub const ALREADY_RESET: u32 = 300;
    pub const SEM_BUSY: u32 = 301;
    pub const INVALID_PROCID: u32 = 303;
    pub const INVALID_PDELTA: u32 = 304;
    pub const NOT_DESCENDANT: u32 = 305;
    pub const NOT_SESSION_MANAGER: u32 = 306;
    pub const INVALID_PCLASS: u32 = 307;
    pub const INVALID_SCOPE: u32 = 308;
    pub const INVALID_THREADID: u32 = 309;
    pub const DOSSUB_SHRINK: u32 = 310;
    pub const DOSSUB_NOMEM: u32 = 311;
    pub const DOSSUB_OVERLAP: u32 = 312;
    pub const DOSSUB_BADSIZE: u32 = 313;
    pub const DOSSUB_BADFLAG: u32 = 314;
    pub const DOSSUB_BADSELECTOR: u32 = 315;
    pub const DOSSUB_CORRUPTED: u32 = 532;
    pub const MR_MSG_TOO_LONG: u32 = 316;
    pub const MR_MID_NOT_FOUND: u32 = 317;
    pub const MR_UN_ACC_MSGF: u32 = 318;
    pub const MR_INV_MSGF_FORMAT: u32 = 319;
    pub const MR_INV_IVCOUNT: u32 = 320;
    pub const MR_UN_PERFORM: u32 = 321;
    pub const TS_WAKEUP: u32 = 322;
    pub const TS_SEMHANDLE: u32 = 323;
    pub const TS_NOTIMER: u32 = 324;
    pub const TS_HANDLE: u32 = 326;
    pub const TS_DATETIME: u32 = 327;
    pub const SYS_INTERNAL: u32 = 328;
    pub const QUE_CURRENT_NAME: u32 = 329;
    pub const QUE_PROC_NOT_OWNED: u32 = 330;
    pub const QUE_PROC_OWNED: u32 = 331;
    pub const QUE_DUPLICATE: u32 = 332;
    pub const QUE_ELEMENT_NOT_EXIST: u32 = 333;
    pub const QUE_NO_MEMORY: u32 = 334;
    pub const QUE_INVALID_NAME: u32 = 335;
    pub const QUE_INVALID_PRIORITY: u32 = 336;
    pub const QUE_INVALID_HANDLE: u32 = 337;
    pub const QUE_LINK_NOT_FOUND: u32 = 338;
    pub const QUE_MEMORY_ERROR: u32 = 339;
    pub const QUE_PREV_AT_END: u32 = 340;
    pub const QUE_PROC_NO_ACCESS: u32 = 341;
    pub const QUE_EMPTY: u32 = 342;
    pub const QUE_NAME_NOT_EXIST: u32 = 343;
    pub const QUE_NOT_INITIALIZED: u32 = 344;
    pub const QUE_UNABLE_TO_ACCESS: u32 = 345;
    pub const QUE_UNABLE_TO_ADD: u32 = 346;
    pub const QUE_UNABLE_TO_INIT: u32 = 347;
    pub const VIO_INVALID_MASK: u32 = 349;
    pub const VIO_PTR: u32 = 350;
    pub const SMG_INVALID_SESSION_ID: u32 = 371;
    pub const SMG_START_IN_BACKGROUND: u32 = 457;
    pub const VIO_INVALID_HANDLE: u32 = 436;
    pub const VIO_INVALID_LENGTH: u32 = 438;
    pub const VIO_INVALID_PARMS: u32 = 421;
    pub const VIO_ROW: u32 = 358;
    pub const VIO_COL: u32 = 359;
    pub const KBD_INVALID_HANDLE: u32 = 447;
    pub const INVALID_ADDRESS: u32 = 487;
    pub const TIMEOUT: u32 = 640;
    pub const DUPLICATE_NAME: u32 = 285;
    pub const TOO_MANY_HANDLES: u32 = 290;
    pub const INVALID_HANDLE_SEM: u32 = 6;
    pub const SEM_OWNER: u32 = 105;
    pub const INTERRUPT_SEM: u32 = 95;
    pub const NOT_OWNER_SEM: u32 = 288;
}

/// The per-call context handed to API implementations.
pub struct Ctx<'a> {
    pub f: &'a mut TrapFrame,
    pub thread: Arc<Thread>,
    pub process: Arc<Process>,
    /// 16-bit `_Pascal` convention.
    pub is16: bool,
    /// Called from 64-bit code (api64).
    pub is64: bool,
    /// Argument sizes, left to right (16-bit only).
    sig: &'static [u8],
    /// Linear address of the first argument byte above the return address.
    args_at: u32,
    /// Set by implementations that already arranged the return (e.g. they
    /// switched the thread to a new context).
    pub no_return: bool,
    /// Override for the value placed in DX (16-bit APIs returning ULONG).
    pub dx: Option<u16>,
    /// Argument bytes a 32-bit API pops itself (the bound message segment
    /// that the DosGetMessage library stub pushes in front of the
    /// arguments of DosTrueGetMessage).
    pop32: u32,
    /// Pointer arguments above 4 GB (bit n: argument n) of a 64-bit call
    /// whose code knows only 32-bit addresses: it gets one in `HIGH_ARGS`,
    /// which `read` and `write` take back to the pointer.
    high_args: u16,
    /// The call is traced (`apitrace`): file calls also show their paths.
    pub trace: bool,
}

/// Where argument n's memory appears for `Ctx::high_args`: 4 MB each, above
/// the highest VIRTUALADDRESSLIMIT, where programs have no memory. (A
/// longer buffer fails as an invalid address.)
const HIGH_ARGS: u32 = vm::LIMIT_MAX_MB << 20;
const HIGH_ARG_SIZE: u32 = 0x40_0000;
const _: () = assert!(HIGH_ARGS as u64 + 16 * HIGH_ARG_SIZE as u64 == 1 << 32);

pub type Handler = fn(&mut Ctx) -> u32;

impl Ctx<'_> {
    /// Emulate the API's return to its caller now, with `result` in
    /// EAX/AX (the far return and argument pop for 16-bit APIs).
    pub fn complete_return(&mut self, result: u32) {
        let stack = self.args_at.wrapping_sub(4);
        if self.is64 {
            let mut b = [0u8; 8];
            let ok = self.uread(self.f.rsp, &mut b);
            let f = &mut *self.f;
            f.rip = if ok { u64::from_le_bytes(b) } else { 0 };
            f.rsp += 8;
            f.rax = result as u64;
            self.no_return = true;
            return;
        }
        let ret = self.read_u32(stack).unwrap_or(0);
        let f = &mut *self.f;
        if self.is16 {
            let argbytes: u32 = self.sig.iter().map(|&s| sigs::size(s)).sum();
            f.rip = (ret & 0xffff) as u64;
            f.cs = (ret >> 16) as u64;
            let sp = (f.rsp as u32 & 0xffff).wrapping_add(4 + argbytes) & 0xffff;
            f.rsp = (f.rsp & !0xffff) | sp as u64;
            f.rax = (f.rax & !0xffff) | (result & 0xffff) as u64;
            if let Some(dx) = self.dx {
                f.rdx = (f.rdx & !0xffff) | dx as u64;
            }
        } else {
            f.rip = ret as u64;
            f.rsp = (f.rsp as u32).wrapping_add(4 + self.pop32) as u64;
            f.rax = result as u64;
        }
        self.no_return = true;
    }

    /// Linear address of the first argument byte (above the return
    /// address).
    pub fn args_base(&self) -> u32 {
        self.args_at
    }

    pub fn space(&self) -> SpinGuard<'_, AddressSpace> {
        self.process.space.lock()
    }

    /// Bring `len` bytes of the program's memory in, to stay: they will be
    /// touched with a spin lock held, where a page cannot come from the
    /// swap file. False: the program may not write there.
    pub fn pin(&self, addr: u32, len: u32) -> bool {
        let mut sp = self.space();
        sp.fix(addr, len);
        sp.check(addr, len, true)
    }

    /// Argument `i` of a 64-bit call, all 64 bits (32-bit calls: `arg`).
    pub fn arg64(&self, i: usize) -> u64 {
        if !self.is64 {
            return self.arg(i) as u64;
        }
        let f = &*self.f;
        match i {
            0 => f.rdi,
            1 => f.rsi,
            2 => f.rdx,
            3 => f.rcx,
            4 => f.r8,
            5 => f.r9,
            _ => {
                // Above the return address; the stack may be above 4 GB.
                let mut b = [0u8; 8];
                let at = f.rsp.wrapping_add(8 + 8 * (i as u64 - 6));
                if self.uread(at, &mut b) { u64::from_le_bytes(b) } else { 0 }
            }
        }
    }

    /// Raw argument `i` (0 = leftmost); of a 64-bit call, its low 32 bits.
    /// A LONGLONG argument at `i`, and the index of the argument after it:
    /// one register for 64-bit callers, two stack slots for 32-bit ones.
    pub fn arg_ll(&self, i: usize) -> (u64, usize) {
        if self.is64 {
            (self.arg64(i), i + 1)
        } else {
            (self.arg(i) as u64 | (self.arg(i + 1) as u64) << 32, i + 2)
        }
    }

    pub fn arg(&self, i: usize) -> u32 {
        if self.is64 {
            if self.high_args >> i.min(15) & 1 != 0 {
                return HIGH_ARGS + i as u32 * HIGH_ARG_SIZE;
            }
            return self.arg64(i) as u32;
        }
        if self.is16 {
            let Some(&size) = self.sig.get(i) else { return 0 };
            let off: u32 = self.sig[i + 1..].iter().map(|&s| sigs::size(s)).sum();
            let at = self.args_at + off;
            if sigs::size(size) == 2 { self.read_u16(at).unwrap_or(0) as u32 } else { self.read_u32(at).unwrap_or(0) }
        } else {
            self.read_u32(self.args_at.wrapping_add(4 * i as u32)).unwrap_or(0)
        }
    }

    /// Argument `i` as a pointer, converted to a flat address (16:16 for
    /// 16-bit APIs). 0 stays 0.
    pub fn ptr(&self, i: usize) -> u32 {
        if self.is64 {
            // A pointer above 4 GB (the 64-bit arena, vm64.rs) is never
            // truncated: code that takes such pointers uses `uptr`; here
            // it is an invalid address. (api64 refuses such arguments to
            // calls not written for them before they run.)
            if self.high_args >> i.min(15) & 1 != 0 {
                return self.arg(i);
            }
            let v = self.arg64(i);
            return if v > u32::MAX as u64 { 0xffff_ffff } else { v as u32 };
        }
        let v = self.arg(i);
        if self.is16 { self.far16_to_flat(v) } else { v }
    }

    /// Convert a 16:16 pointer to a flat address.
    pub fn far16_to_flat(&self, v: u32) -> u32 {
        if v == 0 {
            return 0;
        }
        let sel = (v >> 16) as u16;
        let off = v & 0xffff;
        self.space().linear(sel, off).unwrap_or(0xffff_ffff)
    }

    /// Argument `i` as a user pointer of any width: all 64 bits of a
    /// 64-bit call (memory above 4 GB too), else as `ptr`. For the
    /// `u*` accessors below.
    pub fn uptr(&self, i: usize) -> u64 {
        if self.is64 { self.arg64(i) } else { self.ptr(i) as u64 }
    }

    /// `read` at any user address (above 4 GB: the 64-bit arena).
    pub fn uread(&self, addr: u64, out: &mut [u8]) -> bool {
        addr != 0 && self.space().read_bytes64(addr, out)
    }

    /// `write` at any user address.
    pub fn uwrite(&self, addr: u64, data: &[u8]) -> bool {
        addr != 0 && self.space().write_bytes64(addr, data)
    }

    pub fn uwrite_u32(&self, addr: u64, v: u32) -> bool {
        self.uwrite(addr, &v.to_le_bytes())
    }

    pub fn uread_vec(&self, addr: u64, len: u32) -> Option<Vec<u8>> {
        let mut v = Vec::new();
        v.try_reserve_exact(len as usize).ok()?;
        // (Written in full, or dropped.)
        unsafe { v.set_len(len as usize) };
        self.uread(addr, &mut v).then_some(v)
    }

    /// The pointer above 4 GB that `addr` stands for, if it is one.
    fn high(&self, addr: u32, len: usize) -> Option<u64> {
        let i = addr.checked_sub(HIGH_ARGS)? / HIGH_ARG_SIZE;
        let off = addr % HIGH_ARG_SIZE;
        let ok = self.high_args >> i & 1 != 0 && len <= (HIGH_ARG_SIZE - off) as usize;
        ok.then(|| self.arg64(i as usize) + off as u64)
    }

    /// The program's own address of `addr`, to use after the call, when
    /// its stand-ins (`high_args`) are gone.
    pub fn pointer(&self, addr: u32) -> u64 {
        self.high(addr, 1).unwrap_or(addr as u64)
    }

    pub fn read(&self, addr: u32, out: &mut [u8]) -> bool {
        if self.high_args != 0
            && let Some(a) = self.high(addr, out.len())
        {
            return self.uread(a, out);
        }
        addr != 0 && self.space().read_bytes(addr, out)
    }

    pub fn write(&self, addr: u32, data: &[u8]) -> bool {
        if self.high_args != 0
            && let Some(a) = self.high(addr, data.len())
        {
            return self.uwrite(a, data);
        }
        addr != 0 && self.space().write_bytes(addr, data)
    }

    pub fn read_u8(&self, addr: u32) -> Option<u8> {
        let mut b = [0u8; 1];
        self.read(addr, &mut b).then_some(b[0])
    }

    pub fn read_u16(&self, addr: u32) -> Option<u16> {
        let mut b = [0u8; 2];
        self.read(addr, &mut b).then(|| u16::from_le_bytes(b))
    }

    pub fn read_u32(&self, addr: u32) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read(addr, &mut b).then(|| u32::from_le_bytes(b))
    }

    pub fn write_u8(&self, addr: u32, v: u8) -> bool {
        self.write(addr, &[v])
    }

    pub fn write_u16(&self, addr: u32, v: u16) -> bool {
        self.write(addr, &v.to_le_bytes())
    }

    pub fn write_u32(&self, addr: u32, v: u32) -> bool {
        self.write(addr, &v.to_le_bytes())
    }

    /// `len` bytes at `addr`. The length is the program's: one there is no
    /// memory for must not end the kernel.
    pub fn read_vec(&self, addr: u32, len: u32) -> Option<Vec<u8>> {
        // (Not even the first and last byte there: nothing to allocate.)
        let last = addr.checked_add(len.saturating_sub(1))?;
        if len > 4096 && (self.read_u8(addr).is_none() || self.read_u8(last).is_none()) {
            return None;
        }
        let mut v = zeroed(len as usize)?;
        self.read(addr, &mut v).then_some(v)
    }

    /// Read a NUL-terminated string (at most `max` bytes).
    pub fn read_str(&self, addr: u32, max: usize) -> Option<String> {
        if addr == 0 {
            return None;
        }
        // A piece at a time, never across a page (so it fails where a byte
        // at a time would: at the first page that cannot be read).
        let mut s = Vec::new();
        let mut a = addr;
        let mut piece = [0u8; 128];
        'read: while s.len() < max {
            let n = (4096 - (a as usize & 4095)).min(max - s.len()).min(piece.len());
            if !self.read(a, &mut piece[..n]) {
                return None;
            }
            for &b in &piece[..n] {
                if b == 0 {
                    break 'read;
                }
                s.push(b);
            }
            a = a.wrapping_add(n as u32);
        }
        Some(s.iter().map(|&b| b as char).collect())
    }

    /// [`Ctx::write_str`] into a buffer of `cb` bytes: what fits.
    pub fn write_str_in(&self, addr: u32, s: &str, cb: u32) -> bool {
        if cb == 0 {
            return false;
        }
        let mut v = os2_bytes(s);
        v.truncate(cb as usize - 1);
        v.push(0);
        self.write(addr, &v)
    }

    /// Write a NUL-terminated string. Like `read_str`, one byte per
    /// character (OS/2 text in the code page: U+0080..U+00FF are its
    /// bytes 0x80..0xFF), not UTF-8.
    pub fn write_str(&self, addr: u32, s: &str) -> bool {
        let mut v = os2_bytes(s);
        v.push(0);
        self.write(addr, &v)
    }
}

/// `n` zero bytes, None when there is not enough memory (for sizes a
/// program chose: `vec!` would end the kernel).
pub fn zeroed(n: usize) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    v.resize(n, 0);
    Some(v)
}

/// OS/2 text as the kernel holds it (one character per byte, as
/// `Ctx::read_str` reads it) back to its bytes; characters beyond U+00FF
/// become '?'.
pub fn os2_bytes(s: &str) -> Vec<u8> {
    s.chars().map(|ch| u8::try_from(ch as u32).unwrap_or(b'?')).collect()
}

/// True if a gate entry uses the 16-bit convention.
pub fn is_16bit(module: u32, ordinal: u32) -> bool {
    names::is16(module as u8, ordinal as u16)
}

/// Log every API call to the serial port (`apitrace` on the command line).
pub static TRACE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// `apitrace=NAME` on the command line: trace the calls of programs whose
/// name starts with NAME (or one of a comma-separated list: `apitrace=CMD,PMSHELL`).
/// A process's name is its module's (CMD), so an extension given
/// (`apitrace=CMD.EXE`) is left out.
pub static TRACE_NAME: crate::sync::Once<alloc::string::String> = crate::sync::Once::new();

/// Whether `apitrace=NAME` names this process's program.
fn traced(p: &Process) -> bool {
    TRACE_NAME.get().is_some_and(|n| {
        let name = &p.exe().name;
        let base = name[name.rfind('\\').map_or(0, |i| i + 1)..].to_ascii_uppercase();
        n.split(',').map(|n| n.strip_suffix(".EXE").or_else(|| n.strip_suffix(".COM")).unwrap_or(n)).any(|n| !n.is_empty() && base.starts_with(n))
    })
}

/// True while `apitrace` is on (for the current thread's program with
/// `apitrace=NAME`).
pub fn tracing() -> bool {
    TRACE.load(core::sync::atomic::Ordering::Relaxed)
        || (TRACE_NAME.get().is_some()
            && crate::task::sched::current().process().is_some_and(|p| traced(&p)))
}

static WARNED: SpinLock<Vec<(u32, u32)>> = SpinLock::new(Vec::new());

/// Linear address of `cs:rip`.
fn code_linear(space: &AddressSpace, cs: u16, rip: u64) -> u32 {
    space.linear(cs, rip as u32).unwrap_or(rip as u32)
}

pub fn dispatch(f: &mut TrapFrame) {
    dispatch_with(f, true, None);
}

/// Run the API at the trapping gate slot. `route`: replacement subsystems
/// may take the call; `forced`: complete the call with this result instead
/// of running it (a replacement subsystem handled it).
pub fn dispatch_with(f: &mut TrapFrame, route: bool, forced: Option<u32>) {
    let thread = sched::current();
    let Some(process) = thread.process() else { return };
    let is64 = f.cs as u16 == crate::arch::gdt::USER_CS64;
    // The trapping instruction is the 2-byte `int 0x99` before RIP.
    let (linear, ss_big, stack_linear) = if is64 {
        // Code above 4 GB is never the gate (no truncation to a slot).
        let rip = f.rip.wrapping_sub(2);
        (u32::try_from(rip).unwrap_or(0), true, f.rsp as u32)
    } else if f.cs == crate::arch::gdt::USER_CS as u64 && f.ss == crate::arch::gdt::USER_DS as u64 {
        // The flat selectors: base 0, no table to look at.
        ((f.rip as u32).wrapping_sub(2), true, f.rsp as u32)
    } else {
        let space = process.space.lock();
        let lin = code_linear(&space, f.cs as u16, f.rip.wrapping_sub(2));
        let dss = space.descriptor(f.ss as u16);
        let big = vm::desc_big(dss);
        let sp = if big { f.rsp as u32 } else { f.rsp as u32 & 0xffff };
        (lin, big, vm::desc_base(dss).wrapping_add(sp))
    };
    let Some((module, ordinal)) = gate::decode(linear) else {
        // int 0x99 executed outside the gate: treat as a protection fault.
        f.vector = 13;
        f.error = 0x99 * 8 + 2;
        exceptions::deliver(f, &process, &thread);
        return;
    };

    if module == 0 && ordinal == 0 {
        // A 32-bit program returned from its entry point.
        let code = f.rax as u32;
        process.exit(0, code);
        return;
    }
    if module == 0 && ordinal == module::INIT_RETURN_ORDINAL {
        module::returned(f, &process, &thread);
        return;
    }
    if module == 0 && ordinal == module::INIT_WAIT_ORDINAL {
        module::init_wait(f, &process, &thread);
        return;
    }
    if module == 0 && ordinal == thunk::UNITHUNK_RETURN_ORDINAL {
        thunk::returned(f, thread.id);
        return;
    }
    if (1..=3).contains(&module) && ordinal == subsys::RETURN_ORDINAL {
        let tid = thread.id;
        drop(thread);
        drop(process);
        subsys::returned(f, tid);
        return;
    }
    if module == 0 && ordinal == win16::RETURN_ORDINAL {
        win16::returned(f, &process, &thread);
        return;
    }
    if module == 0 && ordinal == exceptions::HANDLER_RETURN_ORDINAL {
        exceptions::handler_returned(f, &process, &thread);
        return;
    }
    if module == 0 && ordinal == proc::EXITLIST_RETURN_ORDINAL {
        // An exit list routine returned: continue with the next one.
        if process.exitlist_tid.load(core::sync::atomic::Ordering::Relaxed) == thread.tid {
            process.exitlist_next.store(true, core::sync::atomic::Ordering::Relaxed);
        }
        return;
    }
    if module == 0 && ordinal == proc::THREAD_EXIT_ORDINAL {
        // A 32-bit thread function returned.
        let mut ctx = Ctx {
            f,
            thread: thread.clone(),
            process: process.clone(),
            is16: false,
            is64,
            sig: &[],
            args_at: stack_linear + if is64 { 8 } else { 4 },
            no_return: true,
            dx: None,
            pop32: 0,
            high_args: 0,
            trace: false,
        };
        proc::thread_returned(&mut ctx);
        return;
    }
    let (raw_module, raw_ordinal) = (module, ordinal);
    let (m8, o16) = names::canonical(module as u8, ordinal as u16);
    let (module, ordinal) = (m8 as u32, o16 as u32);

    let is16 = names::is16(module as u8, ordinal as u16);
    const WORDS: &[u8] = b"wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww";
    let sig: &'static [u8] = if is16 {
        match sigs::lookup(module as u8, ordinal as u16) {
            Some(s) => s,
            // Untyped fallback: right size, so the return is correct.
            None => match (raw_module, sigs::retf_bytes(raw_ordinal as u16)) {
                (0, Some(n)) => &WORDS[..(n as usize / 2).min(WORDS.len())],
                _ => &[],
            },
        }
    } else {
        &[]
    };
    let measured = raw_module == 0 && sigs::retf_bytes(raw_ordinal as u16).is_some();
    if is16 && sigs::lookup(module as u8, ordinal as u16).is_none() && !measured {
        let name = names::display(module as u8, ordinal as u16);
        crate::println!(
            "SYS3175: {} called 16-bit {}.{} ({}) which has no known signature",
            process.exe().name,
            gate::MODULES[module as usize],
            ordinal,
            name
        );
        process.exit(2, 0xffff);
        return;
    }

    let mut ctx = Ctx {
        f,
        thread: thread.clone(),
        process: process.clone(),
        is16,
        is64,
        sig,
        args_at: stack_linear + if is64 { 8 } else { 4 },
        no_return: false,
        dx: None,
        pop32: if !is16 && module == 4 && ordinal == 6 { 4 } else { 0 },
        high_args: 0,
        trace: false,
    };
    if is64 {
        ctx.high_args = api64::high_args(&ctx, module as u8, ordinal as u16);
    }
    let trace = TRACE.load(core::sync::atomic::Ordering::Relaxed) || traced(&process);
    ctx.trace = trace;
    if trace {
        let ret = ctx.read_u32(ctx.args_at - 4).unwrap_or(0);
        crate::trace!(
            "{} [{}:{}] {}.{} {} from {:x} sp {:x}",
            crate::irq::ticks(),
            process.pid,
            thread.tid,
            gate::MODULES[module as usize],
            ordinal,
            names::display(module as u8, ordinal as u16),
            ret,
            stack_linear
        );
    }
    // As IBM's router: the KBD and MOU calls first check the caller's
    // process type (a PM or detached process has no keyboard or mouse).
    let forced = forced.or_else(|| match gate::MODULES[module as usize] {
        "KBDCALLS" => kbdapi::refused(&ctx),
        "MOUCALLS" => mou::refused(&ctx),
        _ => None,
    });
    // Replacement subsystems are 32-bit code.
    if forced.is_none() && route && !is64 && subsys::route(&mut ctx, module as u8, ordinal as u16) {
        return;
    }
    let timed = crate::fs::iostat::begin();
    let forced = forced.or_else(|| if is64 { api64::refused(&ctx, module as u8, ordinal as u16) } else { None });
    let handler = if is64 { api64::handler(module as u8, ordinal as u16) } else { doscalls::handler(module as u8, ordinal as u16) };
    if is64 && handler.is_none() && forced.is_none() {
        let mut w = WARNED.lock();
        if !w.contains(&(module | 0x100, ordinal)) {
            w.push((module | 0x100, ordinal));
            crate::println!(
                "[API {}.{} {} is not available to 64-bit programs yet; called by {}]",
                gate::MODULES[module as usize],
                ordinal,
                names::display(module as u8, ordinal as u16),
                process.exe().name
            );
        }
    }
    let result = match (forced, handler) {
        (Some(r), _) => r,
        (None, Some(h)) => h(&mut ctx),
        (None, None) if is64 => err::CALL_NOT_IMPLEMENTED,
        (None, None) => {
            let mut w = WARNED.lock();
            if !w.contains(&(module, ordinal)) {
                w.push((module, ordinal));
                crate::println!(
                    "[unimplemented API {}.{} {} called by {}]",
                    gate::MODULES[module as usize],
                    ordinal,
                    names::display(module as u8, ordinal as u16),
                    process.exe().name
                );
            }
            err::CALL_NOT_IMPLEMENTED
        }
    };
    crate::fs::iostat::api(timed, module as u8, ordinal as u16);
    if is64 && result == 0 && forced.is_none() {
        api64::after(&ctx, module as u8, ordinal as u16);
    }
    if trace {
        crate::trace!("{}    -> {}", crate::irq::ticks(), result);
    }
    // A thread told to end does not return from the call, unless it is
    // running its exception handlers for the termination.
    let unwinding = thread.exit_unwind.load(core::sync::atomic::Ordering::Relaxed) == 1;
    // Inside a must-complete section the call returns: the thread ends
    // when it leaves the section (DosExitMustComplete).
    let must_complete = thread.must_complete.load(core::sync::atomic::Ordering::Relaxed) > 0;
    if ctx.no_return || (thread.exit_requested() && !unwinding && !must_complete) {
        return;
    }
    let _ = ss_big;
    ctx.complete_return(result);
}
