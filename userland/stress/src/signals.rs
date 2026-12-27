//! Signals during blocking calls: DosSendSignalException to a child that
//! is reading a pipe or waiting on a semaphore, with and without a
//! handler; Ctrl+C from the keyboard (`STRESS ctrlc`).

use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering};

use os2::*;

use crate::api::*;
use crate::{check, start_child, wait_child};

static SIGNALS: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" fn sig_handler(
    rep: *mut ExceptionReportRecord,
    _reg: *mut ExceptionRegistrationRecord,
    _ctx: *mut ContextRecord,
    _d: *mut u8,
) -> u32 {
    unsafe {
        if (*rep).num == XCPT_SIGNAL {
            SIGNALS.fetch_add(1, Ordering::Relaxed);
            DosAcknowledgeSignalException((*rep).info[0]);
            return XCPT_CONTINUE_EXECUTION;
        }
    }
    XCPT_CONTINUE_SEARCH
}

fn parse(s: Option<&alloc::string::String>) -> u32 {
    s.and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// Child: with a signal handler, read pipe handle `args[0]`; the first
/// read is interrupted, the second gets data.
/// Exit code: signals * 1000 + first rc * 10 + (second read ok).
pub fn child_sig(args: &[alloc::string::String]) -> u32 {
    let h = parse(args.first());
    let mut rec = ExceptionRegistrationRecord { prev: null_mut(), handler: sig_handler };
    unsafe {
        DosSetExceptionHandler(&mut rec);
        let mut times = 0;
        DosSetSignalExceptionFocus(1, &mut times);
        let mut buf = [0u8; 8];
        let mut n = 0;
        let rc1 = DosRead(h, buf.as_mut_ptr(), 8, &mut n);
        let rc2 = DosRead(h, buf.as_mut_ptr(), 8, &mut n);
        let ok2 = (rc2 == 0 && n == 1 && buf[0] == b'x') as u32;
        DosUnsetExceptionHandler(&mut rec);
        SIGNALS.load(Ordering::Relaxed) * 1000 + rc1 * 10 + ok2
    }
}

/// Child: with a signal handler, wait on a private event (posted by
/// nobody); the wait is interrupted.
pub fn child_sigsem() -> u32 {
    let mut rec = ExceptionRegistrationRecord { prev: null_mut(), handler: sig_handler };
    unsafe {
        DosSetExceptionHandler(&mut rec);
        let mut ev = 0;
        DosCreateEventSem(null(), &mut ev, 0, 0);
        let rc = DosWaitEventSem(ev, 20_000);
        DosUnsetExceptionHandler(&mut rec);
        SIGNALS.load(Ordering::Relaxed) * 1000 + rc
    }
}

/// Child: a signal interrupts its DosExecPgm(EXEC_SYNC) of a program that
/// runs on a while. Once that has ended there is no child to wait for:
/// the exit code is DosWaitChild's, ERROR_WAIT_NO_CHILDREN (128).
pub fn child_interrupted() -> u32 {
    let mut rec = ExceptionRegistrationRecord { prev: null_mut(), handler: sig_handler };
    unsafe {
        DosSetExceptionHandler(&mut rec);
        let (cause, rc) = crate::run_child("hold");
        let mut last = 1000 + rc;
        if cause == 0xffff && rc == ERROR_INTERRUPT {
            for _ in 0..50 {
                let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
                let mut got = 0;
                last = DosWaitChild(DCWA_PROCESS, DCWW_NOWAIT, &mut res, &mut got, 0);
                // ERROR_CHILD_NOT_COMPLETE
                if last != 129 {
                    break;
                }
                DosSleep(100);
            }
        }
        DosUnsetExceptionHandler(&mut rec);
        last
    }
}

static KILLS: AtomicU32 = AtomicU32::new(0);

/// Continues XCPT_SIGNAL_KILLPROC without acknowledging it, as libcx's
/// interrupt service does.
unsafe extern "C" fn kill_continue(
    rep: *mut ExceptionReportRecord,
    _reg: *mut ExceptionRegistrationRecord,
    _ctx: *mut ContextRecord,
    _d: *mut u8,
) -> u32 {
    unsafe {
        if (*rep).num == XCPT_SIGNAL && (*rep).info[0] == 3 {
            KILLS.fetch_add(1, Ordering::Relaxed);
            return XCPT_CONTINUE_EXECUTION;
        }
    }
    XCPT_CONTINUE_SEARCH
}

/// Child: suspends its only thread; a kill makes it run again, not
/// only for its handler.
pub fn child_killheld() -> u32 {
    let mut rec = ExceptionRegistrationRecord { prev: null_mut(), handler: kill_continue };
    unsafe {
        DosSetExceptionHandler(&mut rec);
        crate::api::DosSuspendThread(1);
        DosSleep(1);
        DosUnsetExceptionHandler(&mut rec);
    }
    40 + KILLS.load(Ordering::Relaxed)
}

/// Child: survive DosKillProcess twice (the handler continues), then end
/// with the number of kills seen.
pub fn child_killcont() -> u32 {
    let mut rec = ExceptionRegistrationRecord { prev: null_mut(), handler: kill_continue };
    unsafe {
        DosSetExceptionHandler(&mut rec);
        let mut ev = 0;
        DosCreateEventSem(null(), &mut ev, 0, 0);
        for _ in 0..100 {
            if KILLS.load(Ordering::Relaxed) >= 2 {
                break;
            }
            DosWaitEventSem(ev, 100);
        }
        DosUnsetExceptionHandler(&mut rec);
        KILLS.load(Ordering::Relaxed)
    }
}

pub fn run() {
    unsafe {
        // DosKillProcess raises XCPT_SIGNAL_KILLPROC: a handler that
        // continues keeps the process, and the next kill comes too.
        let pid = start_child("killcont");
        DosSleep(300);
        let rc1 = DosKillProcess(1, pid);
        DosSleep(300);
        let rc2 = DosKillProcess(1, pid);
        let (_, cause, code, _) = wait_child(pid);
        check("DosKillProcess continued by a handler, twice", rc1 == 0 && rc2 == 0 && cause == 0 && code == 2);

        let pid = start_child("killheld");
        DosSleep(300);
        let rc = DosKillProcess(1, pid);
        let (_, cause, code, _) = wait_child(pid);
        check("DosKillProcess reaches a suspended thread", rc == 0 && cause == 0 && code == 41);

        let (mut r, mut w) = (0, 0);
        DosCreatePipe(&mut r, &mut w, 512);
        let pid = start_child(&alloc::format!("sig {r}"));
        DosSleep(300);
        let rc = DosSendSignalException(pid, XCPT_SIGNAL_INTR);
        DosSleep(200);
        let mut n = 0;
        DosWrite(w, b"x".as_ptr(), 1, &mut n);
        let (wrc, cause, code, _) = wait_child(pid);
        if code != 1951 {
            println!("  child result {code} (signals*1000 + first rc*10 + second read ok)");
        }
        check("signal interrupts a pipe read (ERROR_INTERRUPT), read again works", rc == 0 && wrc == 0 && cause == 0 && code == 1951);
        DosClose(r);
        DosClose(w);

        let pid = start_child("sigsem");
        DosSleep(300);
        let rc = DosSendSignalException(pid, XCPT_SIGNAL_BREAK);
        let (_, cause, code, _) = wait_child(pid);
        check("signal interrupts DosWaitEventSem", rc == 0 && cause == 0 && code == 1000 + ERROR_INTERRUPT);

        // No handler: the default action ends the process.
        let pid = start_child("block event");
        DosSleep(300);
        let rc = DosSendSignalException(pid, XCPT_SIGNAL_INTR);
        let (_, cause, _, _) = wait_child(pid);
        check("unhandled signal ends the child", rc == 0 && cause == 3);

        let (_, good) = crate::run_child("cmd");
        if good != 15 {
            println!("  CMD and Ctrl+C: {good:04b}");
        }
        check("CMD: Ctrl+C at the prompt, in batch files, then EXIT", good == 15);

        check("bad signal number fails", DosSendSignalException(pid, 2) != 0);
    }
}

const CMD_EXE: &[u8] = b"C:\\OS2\\CMD.EXE\0";
const CMD_BATCH: &[u8] = b"C:\\STRESSB.CMD\0";

/// Child: CMD.EXE reading its commands from a pipe, and Ctrl+C: at its
/// prompt, and while a batch file waits for a program (that CMD gets the
/// signal for, as for a PM program, or that a signal ended itself).
/// The exit code has a bit for each thing that went as it should.
pub fn child_cmd() -> u32 {
    let mut good = 0;
    unsafe {
        let (mut r, mut w) = (0, 0);
        DosCreatePipe(&mut r, &mut w, 512);
        DosSetFHState(w, OPEN_FLAGS_NOINHERIT);
        let (mut nul, mut act) = (0, 0);
        DosOpen(b"NUL\0".as_ptr(), &mut nul, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_WRITEONLY | OPEN_SHARE_DENYNONE, null_mut());
        for (from, to) in [(r, 0), (nul, 1), (nul, 2)] {
            let mut h = to;
            DosDupHandle(from, &mut h);
        }
        DosClose(r);
        DosClose(nul);
        let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
        let mut fail = [0u8; 64];
        if DosExecPgm(fail.as_mut_ptr(), 64, EXEC_ASYNCRESULT, b"CMD\0\0".as_ptr(), null(), &mut res, CMD_EXE.as_ptr()) != 0 {
            return 0;
        }
        let pid = res.code_terminate;
        let mut result = || {
            let mut got = 0;
            let rc = DosWaitChild(DCWA_PROCESS, DCWW_NOWAIT, &mut res, &mut got, pid);
            (rc, res.code_result)
        };
        let say = |t: &[u8]| {
            let mut n = 0;
            DosWrite(w, t.as_ptr(), t.len() as u32, &mut n);
        };
        let batch = |line: &str| {
            let (mut h, mut act, mut n) = (0, 0, 0);
            DosOpen(CMD_BATCH.as_ptr(), &mut h, &mut act, 0, 0, OPEN_ACTION_REPLACE_IF_EXISTS | OPEN_ACTION_CREATE_IF_NEW, OPEN_ACCESS_WRITEONLY | OPEN_SHARE_DENYNONE, null_mut());
            let t = alloc::format!("@C:\\RS2\\STRESS.EXE -child {line}\r\n@exit 9\r\n");
            DosWrite(h, t.as_ptr(), t.len() as u32, &mut n);
            DosClose(h);
            say(b"C:\\STRESSB\r\n");
        };
        // ERROR_CHILD_NOT_COMPLETE: it runs on.
        DosSleep(500);
        DosSendSignalException(pid, XCPT_SIGNAL_INTR);
        DosSleep(300);
        good |= (result().0 == 129) as u32;
        batch("selfkill");
        DosSleep(700);
        good |= ((result().0 == 129) as u32) << 1;
        batch("block event");
        DosSleep(700);
        DosSendSignalException(pid, XCPT_SIGNAL_INTR);
        DosSleep(300);
        good |= ((result().0 == 129) as u32) << 2;
        say(b"exit 42\r\n");
        for _ in 0..30 {
            match result() {
                (129, _) => DosSleep(100),
                (rc, code) => {
                    good |= ((rc == 0 && code == 42) as u32) << 3;
                    break;
                }
            };
        }
        if good & 8 == 0 {
            DosKillProcess(0, pid);
        }
        DosDelete(CMD_BATCH.as_ptr());
    }
    good
}

/// Child: ended as by a signal.
pub fn child_selfkill() -> u32 {
    let mut tib: *mut Tib = null_mut();
    let mut pib: *mut Pib = null_mut();
    unsafe {
        DosGetInfoBlocks(&mut tib, &mut pib);
        DosKillProcess(1, (*pib).pid);
    }
    1
}

/// `STRESS ctrlc`: wait in a pipe read for Ctrl+C.
pub fn ctrlc() -> u32 {
    let mut rec = ExceptionRegistrationRecord { prev: null_mut(), handler: sig_handler };
    unsafe {
        DosSetExceptionHandler(&mut rec);
        let (mut r, mut w) = (0, 0);
        DosCreatePipe(&mut r, &mut w, 512);
        println!("press Ctrl+C");
        let mut buf = [0u8; 8];
        let mut n = 0;
        let rc = DosRead(r, buf.as_mut_ptr(), 8, &mut n);
        println!("pipe read returned {rc} after {} signal(s)", SIGNALS.load(Ordering::Relaxed));
        let ok = rc == ERROR_INTERRUPT && SIGNALS.load(Ordering::Relaxed) == 1;
        println!("{} Ctrl+C interrupts a pipe read", if ok { "PASS" } else { "FAIL" });
        DosUnsetExceptionHandler(&mut rec);
        (!ok) as u32
    }
}
