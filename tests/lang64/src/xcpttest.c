/* Rs2SetExceptionStack, Rs2SignalThread, Rs2VmMap (docs/API64.md): what
 * SBCL's signals are made of. */
#include <os2.h>
#include <bsexcpt.h>
#include <process.h>
#include <stdio.h>
#include <string.h>

extern ULONG Rs2VmMap(void **p, void *hint, size_t cb, ULONG prot, ULONG fixed) __asm__("RS2API.722");
extern ULONG Rs2VmProtect(void *p, size_t cb, ULONG prot) __asm__("RS2API.724");
extern ULONG Rs2SetExceptionStack(void *end) __asm__("RS2API.727");
extern ULONG Rs2SignalThread(TID tid) __asm__("RS2API.728");

static int bad;
static void check(const char *what, int ok) {
    printf("%s: %s\n", what, ok ? "ok" : "FAILED");
    bad += !ok;
}
static char alt[65536] __attribute__((aligned(16)));
static char *guard;
static volatile int faults, on_alt, signals;
static volatile ULONG waited = 1;
static int here(void *p) { return (char *)p >= alt && (char *)p < alt + sizeof alt; }

static ULONG handler(PEXCEPTIONREPORTRECORD r, PEXCEPTIONREGISTRATIONRECORD g, PCONTEXTRECORD c, PVOID x) {
    (void)g; (void)x;
    if (r->ExceptionNum == 0x4001F001) {
        signals++;
        return XCPT_CONTINUE_EXECUTION;
    }
    if (r->ExceptionNum != XCPT_ACCESS_VIOLATION)
        return XCPT_CONTINUE_SEARCH;
    faults++;
    on_alt += here(&r) && here(c);
    Rs2VmProtect(guard, 0x8000, PAG_READ | PAG_WRITE);
    return XCPT_CONTINUE_EXECUTION;
}

/* On its own stack, whose lower part is protected. */
__attribute__((noinline)) static int deep(int n) {
    volatile char a[1000];
    a[n % 1000] = (char)n;
    return n ? deep(n - 1) + a[n % 1000] * 0 : 7;
}
static int result;
static void run_deep(void) { result = deep(80); }

static void sleeper(void *arg) {
    EXCEPTIONREGISTRATIONRECORD reg = {0, handler};
    (void)arg;
    DosSetExceptionHandler(&reg);
    HEV ev;
    DosCreateEventSem(0, &ev, 0, 0);
    waited = DosWaitEventSem(ev, 20000);
    DosUnsetExceptionHandler(&reg);
}

int main(void) {
    EXCEPTIONREGISTRATIONRECORD reg = {0, handler};
    setvbuf(stdout, 0, _IONBF, 0);
    DosSetExceptionHandler(&reg);
    void *p = (void *)0x1000000000;
    check("map at 64 GB", !Rs2VmMap(&p, p, 0x40000, 7, 0) && p == (void *)0x1000000000);
    /* 256 KB of stack: [guard 32 KB][free 192 KB]... the depth needs ~85 KB,
     * so start 48 KB above the guard. */
    guard = (char *)p + 0x20000;
    check("protect", !Rs2VmProtect(guard, 0x8000, 0));
    check("exception stack", !Rs2SetExceptionStack(alt + sizeof alt));
    char *top = guard + 0x8000 + 0xc000;
    __asm__ volatile("mov %%rsp, %%rbx\n mov %0, %%rsp\n call *%1\n mov %%rbx, %%rsp" : : "r"(top), "r"(run_deep)
                     : "rbx", "rax", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11", "memory", "cc");
    check("stack overflow handled on the other stack", result == 7 && faults == 1 && on_alt == 1);
    check("back to one stack", !Rs2SetExceptionStack(0));
    Rs2VmProtect(guard, 0x8000, 0);
    *(volatile char *)guard = 1;
    check("handler on the interrupted stack", faults == 2 && on_alt == 1);
    int tid = _beginthread(sleeper, 0, 65536, 0);
    DosSleep(300);
    ULONG a, b;
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &a, 4);
    check("Rs2SignalThread", !Rs2SignalThread(tid));
    TID w = tid;
    DosWaitThread(&w, DCWW_WAIT);
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &b, 4);
    check("the wait ended with ERROR_INTERRUPT", waited == 95 && signals == 1 && b - a < 5000);
    DosUnsetExceptionHandler(&reg);
    printf("xcpttest done: %d failure(s)\n", bad);
    return bad != 0;
}
