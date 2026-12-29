/* signal and raise. One exception handler, registered by _start, turns
 * OS/2 exceptions into signals: Ctrl+C and Ctrl+Break (XCPT_SIGNAL) into
 * SIGINT and SIGBREAK, DosKillProcess into SIGTERM, faults into SIGSEGV,
 * SIGILL and SIGFPE. A handler runs after the exception is dismissed (the
 * exception handler sends the thread to a trampoline), so it may return
 * or longjmp out. SIGCHLD comes from rs2's kernel, once a program has a
 * handler for it, and is the one signal that can be blocked. */
#include "libc.h"
#include <pthread.h>
#include <signal.h>
#include <string.h>
#include <stdlib.h>

static volatile __sighandler_t handlers[NSIG];
static int sigflags[NSIG];
static sigset_t sigmasks[NSIG];
static int focus;
static volatile int child_pending;   /* a SIGCHLD that is blocked */
static volatile int handled;         /* handlers run (sigsuspend) */

extern APIRET Rs2ChildSignal(ULONG on) __asm__("RS2API.729");
#define XCPT_RS2_CHILD 0x4001F002
#define BIT(sig) (1UL << (sig))

/* Calls sig's handler; the signal is blocked meanwhile. */
static void run(int sig) {
    struct _rs2_thread *t = _rs2_self();
    __sighandler_t h = handlers[sig];
    int flags = sigflags[sig], e = errno;
    if (h == SIG_DFL || h == SIG_IGN)
        return;
    sigset_t mask = t->sigmask;
    t->sigmask |= BIT(sig) | sigmasks[sig];
    if (flags & SA_RESETHAND)
        signal(sig, SIG_DFL);
    if (flags & SA_SIGINFO) {
        siginfo_t info = {.si_signo = sig};
        ((void (*)(int, siginfo_t *, void *))h)(sig, &info, 0);
    } else
        h(sig);
    t->sigmask = mask;
    t->restart = sig == SIGCHLD && flags & SA_RESTART;
    handled++;
    errno = e;
}

/* Runs the handler of a SIGCHLD that waited, if it is not blocked. */
static void unblocked(void) {
    while (!(_rs2_self()->sigmask & BIT(SIGCHLD)) && __atomic_exchange_n(&child_pending, 0, __ATOMIC_SEQ_CST))
        run(SIGCHLD);
}

/* What the trampoline calls. */
static void deliver(int sig) {
    run(sig);
    unblocked();
}

__sighandler_t signal(int sig, __sighandler_t h) {
    if (sig <= 0 || sig >= NSIG || sig == SIGKILL) {
        errno = EINVAL;
        return SIG_ERR;
    }
    __sighandler_t old = handlers[sig];
    sigflags[sig] = SA_RESTART;
    sigmasks[sig] = 0;
    handlers[sig] = h;
    if (sig == SIGCHLD)
        Rs2ChildSignal(h != SIG_DFL && h != SIG_IGN);
    if ((sig == SIGINT || sig == SIGBREAK) && h != SIG_DFL && !focus) {
        /* Ctrl+C reaches the program even when it is not the session's
         * foreground process. */
        ULONG times;
        DosSetSignalExceptionFocus(1, &times);
        focus = 1;
    }
    return old;
}

int raise(int sig) {
    if (sig <= 0 || sig >= NSIG) {
        errno = EINVAL;
        return -1;
    }
    __sighandler_t h = handlers[sig];
    if (h == SIG_IGN || (sig == SIGCHLD && h == SIG_DFL))
        return 0;
    if (sig == SIGCHLD) {
        child_pending = 1;
        unblocked();
        return 0;
    }
    if (h == SIG_DFL) {
        if (sig == SIGABRT)
            return 0;   /* abort() goes on to end the process */
        if (sig != SIGINT && sig != SIGTERM) {
            static const char msg[] = "Program ended by a signal\r\n";
            ULONG n;
            DosWrite(2, msg, sizeof msg - 1, &n);
        }
        DosExit(EXIT_PROCESS, 3);
    }
    run(sig);
    return 0;
}

extern void _rs2_sigtramp(void);
extern HIDDEN char _rs2_sigtramp_copied[];

/* Context record offsets (64-bit). */
#define CTX_REGS 8
#define CTX_RIP 136
#define CTX_RFLAGS 144

ULONG _rs2_xcpt_handler(PEXCEPTIONREPORTRECORD rep, PEXCEPTIONREGISTRATIONRECORD reg, PCONTEXTRECORD ctx, PVOID p) {
    (void)reg;
    (void)p;
    if (rep->fHandlerFlags & 0x06)   /* unwinding */
        return XCPT_CONTINUE_SEARCH;
    int sig = 0, async = 0;
    switch (rep->ExceptionNum) {
    case XCPT_SIGNAL:
        async = 1;
        switch (rep->ExceptionInfo[0]) {
        case XCPT_SIGNAL_INTR: sig = SIGINT; break;
        case XCPT_SIGNAL_BREAK: sig = SIGBREAK; break;
        case XCPT_SIGNAL_KILLPROC: sig = SIGTERM; break;
        }
        break;
    case XCPT_RS2_CHILD: sig = SIGCHLD; break;
    case XCPT_ACCESS_VIOLATION: case XCPT_ARRAY_BOUNDS_EXCEEDED: sig = SIGSEGV; break;
    case XCPT_ILLEGAL_INSTRUCTION: case XCPT_PRIVILEGED_INSTRUCTION: sig = SIGILL; break;
    case XCPT_INTEGER_DIVIDE_BY_ZERO: case XCPT_INTEGER_OVERFLOW:
    case XCPT_FLOAT_DIVIDE_BY_ZERO: case XCPT_FLOAT_INVALID_OPERATION: case XCPT_FLOAT_OVERFLOW:
    case XCPT_FLOAT_UNDERFLOW: case XCPT_FLOAT_INEXACT_RESULT: case XCPT_FLOAT_DENORMAL_OPERAND:
    case XCPT_FLOAT_STACK_CHECK:
        sig = SIGFPE;
        break;
    }
    if (!sig)
        return XCPT_CONTINUE_SEARCH;
    __sighandler_t h = handlers[sig];
    if (sig == SIGCHLD) {
        if (h == SIG_DFL || h == SIG_IGN)
            return XCPT_CONTINUE_EXECUTION;
        unsigned long at;
        memcpy(&at, (unsigned char *)ctx + CTX_RIP, 8);
        struct _rs2_thread *t = _rs2_self();
        if (t->sigmask & BIT(SIGCHLD) || at - (unsigned long)_rs2_sigtramp <= (unsigned long)(_rs2_sigtramp_copied - (char *)_rs2_sigtramp)) {
            child_pending = 1;
            t->restart = 1;
            return XCPT_CONTINUE_EXECUTION;
        }
    }
    if (h == SIG_DFL)
        return XCPT_CONTINUE_SEARCH;
    if (async)
        DosAcknowledgeSignalException((ULONG)rep->ExceptionInfo[0]);
    if (h == SIG_IGN)
        return async ? XCPT_CONTINUE_EXECUTION : XCPT_CONTINUE_SEARCH;
    /* Save the interrupted registers and send the thread to the
     * trampoline, below the interrupted code's red zone. */
    unsigned char *c = (unsigned char *)ctx;
    unsigned long *save = _rs2_self()->sigregs;
    memcpy(save, c + CTX_REGS, 16 * 8);
    memcpy(save + 16, c + CTX_RIP, 8);
    memcpy(save + 17, c + CTX_RFLAGS, 8);
    unsigned long *regs = (unsigned long *)(c + CTX_REGS);
    unsigned long rsp = regs[7];
    regs[7] = (rsp - 128 - 64) & ~15UL;   /* rsp */
    regs[5] = (unsigned long)sig;        /* rdi */
    regs[4] = (unsigned long)deliver;    /* rsi */
    regs[3] = (unsigned long)save;       /* rdx */
    unsigned long rip = (unsigned long)_rs2_sigtramp;
    memcpy(c + CTX_RIP, &rip, 8);
    return XCPT_CONTINUE_EXECUTION;
}

int sigaction(int sig, const struct sigaction *__restrict act, struct sigaction *__restrict old) {
    if (sig <= 0 || sig >= NSIG || sig == SIGKILL) {
        errno = EINVAL;
        return -1;
    }
    struct sigaction was = {.sa_handler = handlers[sig], .sa_mask = sigmasks[sig], .sa_flags = sigflags[sig]};
    if (act) {
        sigset_t mask = _rs2_self()->sigmask;
        _rs2_self()->sigmask |= BIT(SIGCHLD);   /* until it is all set */
        struct sigaction a = *act;
        signal(sig, a.sa_handler);
        sigflags[sig] = a.sa_flags;   /* (siginfo_t: the signal's number alone) */
        sigmasks[sig] = a.sa_mask;
        _rs2_self()->sigmask = mask;
        unblocked();
    }
    if (old)
        *old = was;
    return 0;
}
int sigemptyset(sigset_t *s) { *s = 0; return 0; }
int sigfillset(sigset_t *s) { *s = ~0UL; return 0; }
int sigaddset(sigset_t *s, int n) { *s |= 1UL << n; return 0; }
int sigdelset(sigset_t *s, int n) { *s &= ~(1UL << n); return 0; }
int sigismember(const sigset_t *s, int n) { return *s >> n & 1; }
int sigprocmask(int how, const sigset_t *__restrict s, sigset_t *__restrict old) {
    struct _rs2_thread *t = _rs2_self();
    sigset_t was = t->sigmask;
    if (s) {
        if (how == SIG_BLOCK)
            t->sigmask = was | *s;
        else if (how == SIG_UNBLOCK)
            t->sigmask = was & ~*s;
        else if (how == SIG_SETMASK)
            t->sigmask = *s;
        else {
            errno = EINVAL;
            return -1;
        }
        unblocked();
    }
    if (old)
        *old = was;
    return 0;
}
int sigpending(sigset_t *s) {
    *s = child_pending ? BIT(SIGCHLD) : 0;
    return 0;
}
/* A signal that comes between the look and the sleep would not end the
 * sleep: it is short. */
int sigsuspend(const sigset_t *s) {
    struct _rs2_thread *t = _rs2_self();
    sigset_t was = t->sigmask;
    int seen = handled;
    t->sigmask = *s;
    unblocked();
    while (handled == seen)
        DosSleep(20);
    t->sigmask = was;
    errno = EINTR;
    return -1;
}
/* A signal runs on the thread that raises it, so no other can be sent one. */
int pthread_kill(pthread_t t, int sig) {
    if (!sig)
        return 0;
    if (!pthread_equal(t, pthread_self()))
        return ENOTSUP;
    return raise(sig) ? errno : 0;
}
int pthread_sigmask(int how, const sigset_t *__restrict s, sigset_t *__restrict old) { return sigprocmask(how, s, old) ? EINVAL : 0; }
