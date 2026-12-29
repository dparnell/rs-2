//! Window procedures of the 64-bit W32USER as the 32-bit PMWIN calls them
//! (compat.rs has the calls the other way; userland64/pmwin does the same
//! for 64-bit OS/2 programs).
//!
//! Each procedure gets a 32-bit stub that jumps into long mode with the
//! procedure's number in EAX. An exception inside is looked for beyond
//! PM's frames too, as in a 32-bit program: the unwinder cannot read
//! those, so the entry leaves a machine frame that has it go on in
//! `rs2_w64_call32`, whose call into PM led here.

use core::sync::atomic::{AtomicU32, Ordering};

pub type Proc = extern "C" fn(u32, u32, u32, u32) -> u32;

const SLOTS: usize = 64;
const STUB: usize = 16;

static PROCS: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static PAGE: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);

/// A procedure (its code is below 4 GB, as every image) as PMWIN can call
/// it: the same stub for the same procedure; 0 if there is none left.
pub fn to32(f: Proc) -> u32 {
    let f = f as usize as u32;
    while LOCK.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe { os2::DosSleep(0) };
    }
    let r = stub(f);
    LOCK.store(0, Ordering::Release);
    r
}

fn stub(f: u32) -> u32 {
    let mut page = PAGE.load(Ordering::Relaxed);
    if page == 0 {
        let mut m: *mut u8 = core::ptr::null_mut();
        let fl = os2::PAG_READ | os2::PAG_WRITE | os2::PAG_EXECUTE | os2::PAG_COMMIT;
        if unsafe { os2::DosAllocMem(&mut m, (SLOTS * STUB) as u32, fl) } != 0 {
            return 0;
        }
        page = m as usize as u32;
        PAGE.store(page, Ordering::Relaxed);
    }
    let Some(i) = PROCS.iter().position(|p| matches!(p.load(Ordering::Relaxed), 0) || p.load(Ordering::Relaxed) == f) else { return 0 };
    let at = page as usize + i * STUB;
    if PROCS[i].swap(f, Ordering::Relaxed) == 0 {
        // mov eax, i; jmp far 0x6b:rs2_w64_entry
        let mut b = [0u8; 12];
        b[0] = 0xb8;
        b[1..5].copy_from_slice(&(i as u32).to_le_bytes());
        b[5] = 0xea;
        b[6..10].copy_from_slice(&(&raw const rs2_w64_entry as usize as u32).to_le_bytes());
        b[10] = 0x6b;
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), at as *mut u8, b.len()) };
    }
    at as u32
}

/// Call a procedure of PM's, or one of the stubs above.
pub fn call32(f: u32, args: &[u32]) -> u32 {
    let mut a = [0u32; 16];
    a[..args.len()].copy_from_slice(args);
    unsafe { rs2_w64_call32(f, a.as_ptr()) }
}

/// What a 32-bit function takes: the lower half of anything.
pub trait Arg32 {
    fn arg32(self) -> u32;
}

impl Arg32 for u32 {
    fn arg32(self) -> u32 {
        self
    }
}

impl Arg32 for i32 {
    fn arg32(self) -> u32 {
        self as u32
    }
}

impl<T> Arg32 for *const T {
    fn arg32(self) -> u32 {
        self as usize as u32
    }
}

impl<T> Arg32 for *mut T {
    fn arg32(self) -> u32 {
        self as usize as u32
    }
}

/// `fn32!(address, [names] [types] [])`: the 32-bit function there as a
/// closure with arguments of these types; it gives a u32.
#[allow(unused_macros)]
macro_rules! fn32 {
    ($f:expr, [$n:ident $($ns:ident)*] [$t:ty $(, $ts:ty)*] [$($a:ident $at:ty,)*]) => {
        $crate::callback::fn32!($f, [$($ns)*] [$($ts),*] [$($a $at,)* $n $t,])
    };
    ($f:expr, [$($ns:ident)*] [] [$($a:ident $at:ty,)*]) => {{
        let address = $f as u32;
        move |$($a: $at),*| $crate::callback::call32(address, &[$($crate::callback::Arg32::arg32($a)),*])
    }};
}
#[allow(unused_imports)]
pub(crate) use fn32;

unsafe extern "C" {
    static rs2_w64_entry: u8;
    fn rs2_w64_call32(f: u32, args: *const u32) -> u32;
}

extern "C" fn dispatch(slot: u32, h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    let f = PROCS[slot as usize].load(Ordering::Relaxed) as usize;
    unsafe { core::mem::transmute::<usize, Proc>(f)(h, m, mp1, mp2) }
}

// rs2_w64_entry: [ESP] is the 32-bit return address, then hwnd, msg, mp1
// and mp2. The part up to rs2_w64_in64 makes the frame its unwind
// information describes: the machine frame (SS, RSP, EFLAGS, CS, RIP) of
// rs2_w64_call32 at the place its call comes back to, then its RBP. Back
// to 32-bit code through a RET at `2`.
core::arch::global_asm!(
    ".globl rs2_w64_entry",
    "rs2_w64_entry:",
    "mov esp, esp",
    "push rbx",
    "push rbp",
    "push rsi",
    "push rdi",
    "mov rbx, rsp",
    "and rsp, -16",
    "mov rbp, gs:[0x150]",
    "lea r10, [rip + rs2_w64_from32]",
    "push 0",
    "push rbp",
    "push 0x202",
    "push 0x6b",
    "push r10",
    ".def rs2_w64_in64; .scl 3; .type 32; .endef",
    ".seh_proc rs2_w64_in64",
    "rs2_w64_in64:",
    ".seh_pushframe",
    "push rbp",
    ".seh_pushreg rbp",
    "sub rsp, 48",
    ".seh_stackalloc 48",
    ".seh_endprologue",
    "mov ecx, eax",
    "mov edx, [rbx + 36]",
    "mov r8d, [rbx + 40]",
    "mov r9d, [rbx + 44]",
    "mov eax, [rbx + 48]",
    "mov [rsp + 32], eax",
    "cld",
    "call {dispatch}",
    "mov gs:[0x150], rbp",
    "mov rsp, rbx",
    "pop rdi",
    "pop rsi",
    "pop rbp",
    "pop rbx",
    "sub rsp, 16",
    "lea rcx, [rip + 2f]",
    "mov [rsp], rcx",
    "mov qword ptr [rsp + 8], 0x5b",
    "retfq",
    "2:",
    ".byte 0xc3",
    ".seh_endproc",
    dispatch = sym dispatch,
);
