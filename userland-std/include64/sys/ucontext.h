/* <sys/ucontext.h> with glibc's x86-64 layout. */
#ifndef _RS2STD_SYS_UCONTEXT_H
#define _RS2STD_SYS_UCONTEXT_H
#include <signal.h>
_RS2_BEGIN
typedef long long greg_t;
#define NGREG 23
typedef greg_t gregset_t[NGREG];
enum {
    REG_R8, REG_R9, REG_R10, REG_R11, REG_R12, REG_R13, REG_R14, REG_R15,
    REG_RDI, REG_RSI, REG_RBP, REG_RBX, REG_RDX, REG_RAX, REG_RCX, REG_RSP,
    REG_RIP, REG_EFL, REG_CSGSFS, REG_ERR, REG_TRAPNO, REG_OLDMASK, REG_CR2
};
#define REG_R8 REG_R8
#define REG_RIP REG_RIP
struct _libc_fpxreg { unsigned short significand[4], exponent, __pad[3]; };
struct _libc_xmmreg { unsigned element[4]; };
struct _libc_fpstate { /* FXSAVE64's */
    unsigned short cwd, swd, ftw, fop;
    unsigned long rip, rdp;
    unsigned mxcsr, mxcr_mask;
    struct _libc_fpxreg _st[8];
    struct _libc_xmmreg _xmm[16];
    unsigned __pad[24];
};
typedef struct _libc_fpstate *fpregset_t;
typedef struct {
    gregset_t gregs;
    fpregset_t fpregs;
    unsigned long long __reserved1[8];
} mcontext_t;
typedef struct ucontext_t {
    unsigned long uc_flags;
    struct ucontext_t *uc_link;
    stack_t uc_stack;
    mcontext_t uc_mcontext;
    sigset_t uc_sigmask;
    struct _libc_fpstate __fpregs_mem;
    unsigned long long __ssp[4];
} ucontext_t;
_RS2_END
#endif
