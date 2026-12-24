//! Signals in 64-bit programs: those of faults (SIGSEGV, SIGBUS, SIGILL,
//! SIGFPE, SIGTRAP), Ctrl+C and Ctrl+Break (SIGINT, on thread 1) and
//! `raise`. Each thread starts with an OS/2 exception handler, which calls
//! the function `sigaction` set with glibc's `siginfo_t` and `ucontext_t`;
//! registers the function changes there are the thread's when it goes on
//! after a fault (JIT compilers use that). With no function set, the next
//! handler, then OS/2's error message, as always.
//!
//! Not here: signals from other processes and to threads, masks, and
//! `sigaltstack` (functions run on the faulting stack).

use core::ffi::{c_int, c_void};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

use crate::errno::fail;

const SIGNALS: usize = 65;

struct Action {
    function: AtomicUsize,
    flags: AtomicI32,
}
static ACTIONS: [Action; SIGNALS] = [const { Action { function: AtomicUsize::new(libc::SIG_DFL), flags: AtomicI32::new(0) } }; SIGNALS];

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigaction(sig: c_int, act: *const libc::sigaction, old: *mut libc::sigaction) -> c_int {
    if sig <= 0 || sig as usize >= SIGNALS || (!act.is_null() && (sig == libc::SIGKILL || sig == libc::SIGSTOP)) {
        return fail(libc::EINVAL);
    }
    let a = &ACTIONS[sig as usize];
    unsafe {
        let new = if act.is_null() { None } else { Some(((*act).sa_sigaction, (*act).sa_flags)) };
        if !old.is_null() {
            core::ptr::write_bytes(old, 0, 1);
            (*old).sa_sigaction = a.function.load(Ordering::SeqCst);
            (*old).sa_flags = a.flags.load(Ordering::SeqCst);
            // "Ignored" for "OS/2's message and the end", which is what
            // both do: std sets up handlers and stacks of its own for
            // stack overflows if it finds SIG_DFL.
            if (sig == libc::SIGSEGV || sig == libc::SIGBUS) && (*old).sa_sigaction == libc::SIG_DFL {
                (*old).sa_sigaction = libc::SIG_IGN;
            }
        }
        if let Some((function, flags)) = new {
            a.flags.store(flags, Ordering::SeqCst);
            a.function.store(function, Ordering::SeqCst);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn signal(sig: c_int, h: libc::sighandler_t) -> libc::sighandler_t {
    unsafe {
        let mut act: libc::sigaction = core::mem::zeroed();
        let mut old: libc::sigaction = core::mem::zeroed();
        act.sa_sigaction = h;
        act.sa_flags = libc::SA_RESTART;
        if sigaction(sig, &act, &mut old) != 0 { libc::SIG_ERR } else { old.sa_sigaction }
    }
}

/// Call the function set for `sig`, if there is one.
unsafe fn call(sig: c_int, info: *mut libc::siginfo_t, context: *mut c_void) -> bool {
    let a = &ACTIONS[sig as usize];
    let function = a.function.load(Ordering::SeqCst);
    if function == libc::SIG_DFL || function == libc::SIG_IGN {
        return false;
    }
    let flags = a.flags.load(Ordering::SeqCst);
    if flags & libc::SA_RESETHAND != 0 {
        a.function.store(libc::SIG_DFL, Ordering::SeqCst);
    }
    unsafe {
        if flags & libc::SA_SIGINFO != 0 {
            core::mem::transmute::<usize, unsafe extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void)>(function)(sig, info, context);
        } else {
            core::mem::transmute::<usize, unsafe extern "C" fn(c_int)>(function)(sig);
        }
    }
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn raise(sig: c_int) -> c_int {
    if sig <= 0 || sig as usize >= SIGNALS {
        return fail(libc::EINVAL);
    }
    unsafe {
        let mut info: libc::siginfo_t = core::mem::zeroed();
        info.si_signo = sig;
        info.si_code = libc::SI_TKILL;
        let mut context: libc::ucontext_t = core::mem::zeroed();
        let ignored = matches!(sig, libc::SIGCHLD | libc::SIGCONT | libc::SIGURG | libc::SIGWINCH);
        if call(sig, &mut info, (&raw mut context).cast()) || ignored || ACTIONS[sig as usize].function.load(Ordering::SeqCst) == libc::SIG_IGN {
            return 0;
        }
        crate::start::_exit(128 + sig)
    }
}

/// libc's SIGRTMIN() and SIGRTMAX().
#[unsafe(no_mangle)]
pub extern "C" fn __libc_current_sigrtmin() -> c_int {
    34
}

#[unsafe(no_mangle)]
pub extern "C" fn __libc_current_sigrtmax() -> c_int {
    SIGNALS as c_int - 1
}

// ---- OS/2 exceptions (docs/API64.md, "Exceptions") ----

#[repr(C)]
pub struct Registration {
    previous: *mut Registration,
    handler: unsafe extern "C" fn(*const Report, *mut Registration, *mut Context, *mut c_void) -> u32,
}

#[repr(C)]
struct Report {
    number: u32,
    flags: u32,
    nested: *mut Report,
    address: usize,
    parameters: u32,
    reserved: u32,
    info: [usize; 4],
}

#[repr(C)]
struct Context {
    flags: u32,
    reserved: u32,
    /// rax rbx rcx rdx rsi rdi rbp rsp r8 ... r15 rip rflags
    regs: [u64; 18],
    segments: [u32; 6],
    reserved2: [u32; 4],
    fxsave: [u8; 512],
}

const CONTINUE_SEARCH: u32 = 0;
const CONTINUE_EXECUTION: u32 = 0xffff_ffff;
/// EH_UNWINDING | EH_EXIT_UNWIND | EH_STACK_INVALID
const NOT_A_FAULT: u32 = 2 | 4 | 8;
const EH_NESTED_CALL: u32 = 16;

/// Where glibc's `gregs` has each of [`Context::regs`].
const GREGS: [c_int; 18] = [
    libc::REG_RAX, libc::REG_RBX, libc::REG_RCX, libc::REG_RDX, libc::REG_RSI, libc::REG_RDI, libc::REG_RBP, libc::REG_RSP,
    libc::REG_R8, libc::REG_R9, libc::REG_R10, libc::REG_R11, libc::REG_R12, libc::REG_R13, libc::REG_R14, libc::REG_R15,
    libc::REG_RIP, libc::REG_EFL,
];

unsafe extern "C" fn exception(report: *const Report, _reg: *mut Registration, context: *mut Context, _: *mut c_void) -> u32 {
    let (r, c) = unsafe { (&*report, &mut *context) };
    let (sig, code) = match r.number {
        // XCPT_SIGNAL: Ctrl+C, Ctrl+Break. The next one comes when this one
        // is acknowledged.
        0xc001_0003 if r.flags & NOT_A_FAULT == 0 && matches!(r.info[0], 1 | 4) => {
            unsafe {
                let mut info: libc::siginfo_t = core::mem::zeroed();
                info.si_signo = libc::SIGINT;
                let mut u: libc::ucontext_t = core::mem::zeroed();
                let errno = crate::errno::__errno_location();
                let saved = *errno;
                let ignored = ACTIONS[libc::SIGINT as usize].function.load(Ordering::SeqCst) == libc::SIG_IGN;
                if !call(libc::SIGINT, &mut info, (&raw mut u).cast()) && !ignored {
                    return CONTINUE_SEARCH;
                }
                *errno = saved;
                crate::sys::DosAcknowledgeSignalException(r.info[0] as u32);
            }
            return CONTINUE_EXECUTION;
        }
        // Access violation, privileged instruction.
        0xc000_0005 => (libc::SIGSEGV, 1),
        0xc000_009d => (libc::SIGSEGV, 0x80),
        // In page error, misalignment.
        0xc000_0006 => (libc::SIGBUS, 2),
        0xc000_009e => (libc::SIGBUS, 1),
        0xc000_001c => (libc::SIGILL, 2),
        // Integer division by zero, overflow; floating point.
        0xc000_009b => (libc::SIGFPE, 1),
        0xc000_009c => (libc::SIGFPE, 2),
        0xc000_0094..=0xc000_009a => (libc::SIGFPE, 7),
        0xc000_009f | 0xc000_00a0 => (libc::SIGTRAP, 1),
        _ => return CONTINUE_SEARCH,
    };
    if r.flags & NOT_A_FAULT != 0 {
        return CONTINUE_SEARCH;
    }
    // A fault in the function itself ends the program, unless it asked not.
    if r.flags & EH_NESTED_CALL != 0 && ACTIONS[sig as usize].flags.load(Ordering::SeqCst) & libc::SA_NODEFER == 0 {
        return CONTINUE_SEARCH;
    }
    unsafe {
        let errno = crate::errno::__errno_location();
        let saved = *errno;
        let mut info: libc::siginfo_t = core::mem::zeroed();
        info.si_signo = sig;
        info.si_code = code;
        // si_addr: the address asked for, else the instruction's.
        let address = if r.number == 0xc000_0005 { r.info[1] } else { r.address };
        (&raw mut info).cast::<usize>().add(2).write(address);
        let mut u: libc::ucontext_t = core::mem::zeroed();
        for (reg, g) in c.regs.iter().zip(GREGS) {
            u.uc_mcontext.gregs[g as usize] = *reg as i64;
        }
        u.uc_mcontext.gregs[libc::REG_CR2 as usize] = address as i64;
        // (fxsave is a _libc_fpstate.)
        u.uc_mcontext.fpregs = (&raw mut c.fxsave).cast();
        if !call(sig, &mut info, (&raw mut u).cast()) {
            return CONTINUE_SEARCH;
        }
        for (reg, g) in c.regs.iter_mut().zip(GREGS) {
            *reg = u.uc_mcontext.gregs[g as usize] as u64;
        }
        *errno = saved;
    }
    CONTINUE_EXECUTION
}

impl Registration {
    pub const fn new() -> Registration {
        Registration { previous: null_mut(), handler: exception }
    }
    /// Turn the calling thread's faults into signals. `self` is in the frame
    /// the thread's whole run is called from.
    pub unsafe fn install(&mut self) {
        unsafe { crate::sys::DosSetExceptionHandler(self) };
    }
    pub unsafe fn remove(&mut self) {
        unsafe { crate::sys::DosUnsetExceptionHandler(self) };
    }
}
