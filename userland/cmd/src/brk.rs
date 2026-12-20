//! Ctrl+C and Ctrl+Break. They go to the program in front of the session:
//! to CMD itself at its prompt, in an internal command, and while it waits
//! for a PM program, whose session is another. The command being run is
//! given up, with the batch files it came from, and CMD asks for the next.

use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

use os2::*;

const XCPT_SIGNAL: u32 = 0xC001_0003;
const XCPT_SIGNAL_INTR: u32 = 1;
const XCPT_SIGNAL_BREAK: u32 = 4;
pub const ERROR_INTERRUPT: u32 = 95;
const DKP_PROCESSTREE: u32 = 0;
/// codeTerminate of a program a signal or DosKillProcess ended.
pub const TC_KILLPROCESS: u32 = 3;

unsafe extern "C" {
    #[link_name = "DOSCALLS.418"]
    fn DosAcknowledgeSignalException(sig: u32) -> u32;
}

/// Signals since the last [`take`].
static SIGNALS: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" fn handler(
    rep: *mut ExceptionReportRecord,
    _reg: *mut ExceptionRegistrationRecord,
    _ctx: *mut ContextRecord,
    _d: *mut u8,
) -> u32 {
    unsafe {
        if (*rep).num == XCPT_SIGNAL && matches!((*rep).info[0], XCPT_SIGNAL_INTR | XCPT_SIGNAL_BREAK) {
            SIGNALS.fetch_add(1, Ordering::Relaxed);
            DosAcknowledgeSignalException((*rep).info[0]);
            return XCPT_CONTINUE_EXECUTION;
        }
    }
    XCPT_CONTINUE_SEARCH
}

/// The message about the program has been shown.
static TOLD: AtomicU32 = AtomicU32::new(0);

/// Run `f` with the signals counted instead of ending CMD.
pub fn guarded<R>(f: impl FnOnce() -> R) -> R {
    let mut rec = ExceptionRegistrationRecord { prev: null_mut(), handler };
    unsafe { DosSetExceptionHandler(&mut rec) };
    let r = f();
    unsafe { DosUnsetExceptionHandler(&mut rec) };
    r
}

/// Has the command being run been cancelled?
pub fn hit() -> bool {
    SIGNALS.load(Ordering::Relaxed) > 0
}

/// Say once per command that its programs were cancelled: the programs of
/// a pipe end together.
pub fn told() -> bool {
    TOLD.swap(1, Ordering::Relaxed) != 0
}

/// Give up the command being run.
pub fn cancel() {
    SIGNALS.fetch_max(1, Ordering::Relaxed);
}

/// Was it cancelled? The next one starts afresh.
pub fn take() -> bool {
    TOLD.store(0, Ordering::Relaxed);
    SIGNALS.swap(0, Ordering::Relaxed) > 0
}

/// Wait for the program `pid`: how it ended and its code. A signal that
/// comes to CMD meanwhile ends the program (and those it started); one
/// that does not let itself be ended is left alone at the next.
pub fn wait(pid: u32) -> (u32, u32) {
    let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
    let mut got = 0;
    let mut killed = None;
    loop {
        let n = SIGNALS.load(Ordering::Relaxed);
        match killed {
            None if n > 0 => {
                unsafe { DosKillProcess(DKP_PROCESSTREE, pid) };
                killed = Some(n);
            }
            Some(before) if n > before => return (TC_KILLPROCESS, 0),
            _ => {}
        }
        match unsafe { DosWaitChild(DCWA_PROCESS, DCWW_WAIT, &mut res, &mut got, pid) } {
            0 => return (res.code_terminate, res.code_result),
            ERROR_INTERRUPT => {}
            _ => return (0, 0),
        }
    }
}
