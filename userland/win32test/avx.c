/* AVX64.EXE and AVX32.EXE: programs that use the YMM registers
 * (docs/WIN64.md, "What stage 4 showed"). The registers must survive other
 * threads, exceptions whose handlers use them too, and Get/SetThreadContext
 * must show them. `AVX64 none`: the kernel runs with `noavx`. */
#define _WIN32_WINNT 0x0602
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <cpuid.h>
#ifndef XSTATE_MASK_AVX
#define XSTATE_LEGACY_SSE 1
#define XSTATE_AVX 2
#define XSTATE_MASK_AVX 4
#endif

#ifndef CONTEXT_XSTATE
#ifdef _WIN64
#define CONTEXT_XSTATE (CONTEXT_AMD64 | 0x40)
#else
#define CONTEXT_XSTATE (CONTEXT_i386 | 0x40)
#endif
#endif

#ifdef _WIN64
#define N 16
#define AX Rax
#else
#define N 8
#define AX Eax
#endif

typedef DWORD64 (WINAPI *ENABLED)(void);
typedef BOOL (WINAPI *INIT)(PVOID, DWORD, PCONTEXT *, PDWORD);
typedef PVOID (WINAPI *LOCATE)(PCONTEXT, DWORD, PDWORD);
typedef BOOL (WINAPI *SETMASK)(PCONTEXT, DWORD64);
static ENABLED enabled;
static INIT init;
static LOCATE locate;
static SETMASK setmask;

static int failures, checks;
static void check(const char *what, int ok, long v)
{
    checks++;
    if (!ok)
        failures++;
    printf("%s: %s (%ld)\n", ok ? "PASS" : "FAIL", what, v);
}

typedef struct { DWORD d[8]; } YMM;

#define R4(op, a, b, c, d, base) \
    op(a, base) op(b, base) op(c, base) op(d, base)
#define LOAD(i, base) "vmovdqu " #i "*32(%" #base "), %%ymm" #i "\n"
#define STORE(i, base) "vmovdqu %%ymm" #i ", " #i "*32(%" #base ")\n"
#ifdef _WIN64
#define ALL(op, base) R4(op, 0, 1, 2, 3, base) R4(op, 4, 5, 6, 7, base) R4(op, 8, 9, 10, 11, base) R4(op, 12, 13, 14, 15, base)
#define CLOBBER "xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5", "xmm6", "xmm7", "xmm8", "xmm9", "xmm10", "xmm11", "xmm12", "xmm13", "xmm14", "xmm15"
#else
#define ALL(op, base) R4(op, 0, 1, 2, 3, base) R4(op, 4, 5, 6, 7, base)
#define CLOBBER "xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5", "xmm6", "xmm7"
#endif

static void fill(YMM *y, DWORD seed)
{
    int i, k;
    for (i = 0; i < N; i++)
        for (k = 0; k < 8; k++)
            y[i].d[k] = seed * 1000003u + i * 257 + k * 65537 + 1;
}

/* In the registers through a loop that other threads interrupt. */
static DWORD WINAPI spin(LPVOID arg)
{
    YMM in[N], out[N];
    DWORD round, bad = 0, n;
    for (round = 0; round < 400; round++) {
        fill(in, (DWORD)(ULONG_PTR)arg * 1000 + round);
        memset(out, 0, sizeof out);
        n = 60000;
        __asm__ volatile(ALL(LOAD, 1) "1: decl %0\n jnz 1b\n" ALL(STORE, 2) "vzeroupper"
                         : "+r"(n) : "r"(in), "r"(out) : "memory", "cc", CLOBBER);
        if (memcmp(in, out, sizeof in))
            bad++;
        if (round % 50 == 0)
            Sleep(1);
    }
    return bad;
}

static DWORD good = 4711;
static int handled, seen;
static YMM expect[N];

static LONG CALLBACK veh(EXCEPTION_POINTERS *ep)
{
    YMM junk[N];
    DWORD len = 0;
    M128A *hi;
    if (ep->ExceptionRecord->ExceptionCode != EXCEPTION_ACCESS_VIOLATION)
        return EXCEPTION_CONTINUE_SEARCH;
    handled++;
    fill(junk, 99);
    __asm__ volatile(ALL(LOAD, 0) :: "r"(junk) : "memory", CLOBBER);
    hi = locate(ep->ContextRecord, XSTATE_AVX, &len);
    if (hi && len == N * 16 + (16 - N) * 16 && memcmp(&hi[3], &expect[3].d[4], 16) == 0)
        seen++;
    if (hi)
        memset(&hi[5], 0x5a, 16);
    ep->ContextRecord->AX = (ULONG_PTR)&good;
    return EXCEPTION_CONTINUE_EXECUTION;
}

static void faults(void)
{
    YMM out[N];
    ULONG_PTR p = 0;
    int i;
    DWORD v = 0;
    PVOID h = AddVectoredExceptionHandler(1, veh);
    fill(expect, 5);
    __asm__ volatile(ALL(LOAD, 2) "movl (%0), %1\n" ALL(STORE, 3) "vzeroupper"
                     : "+a"(p), "=&d"(v) : "r"(expect), "r"(out) : "memory", CLOBBER);
    check("an access violation is handled and gone on from", handled == 1 && v == 4711, v);
    check("the handler finds the upper halves in the CONTEXT", seen == 1, seen);
    memset(&expect[5].d[4], 0x5a, 16);
    for (i = 0; i < N * 8; i++)
        if (expect[i / 8].d[i % 8] != out[i / 8].d[i % 8])
            printf("ymm%d.%d: %08lx, not %08lx\n", i / 8, i % 8, out[i / 8].d[i % 8], expect[i / 8].d[i % 8]);
    check("the registers come back, with the one it changed", memcmp(expect, out, sizeof out) == 0, 0);
    RemoveVectoredExceptionHandler(h);
}

static volatile LONG stop, up;
static YMM held[N], left[N];

static DWORD WINAPI holder(LPVOID arg)
{
    (void)arg;
    fill(held, 77);
    __asm__ volatile(ALL(LOAD, 0) "movl $1, %2\n1: cmpl $0, %3\n je 1b\n" ALL(STORE, 1) "vzeroupper"
                     :: "r"(held), "r"(left), "m"(up), "m"(stop) : "memory", "cc", CLOBBER);
    return 0;
}

static void contexts(void)
{
    BYTE buf[4096];
    CONTEXT *cx = NULL;
    DWORD len = 0, n = 0;
    M128A *hi, *lo;
    HANDLE t;
    BOOL ok = init(NULL, CONTEXT_ALL | CONTEXT_XSTATE, NULL, &len);
    check("InitializeContext says how much", !ok && GetLastError() == ERROR_INSUFFICIENT_BUFFER && len > sizeof(CONTEXT) + 256 && len < sizeof buf, len);
    ok = init(buf, CONTEXT_ALL | CONTEXT_XSTATE, &cx, &len);
    check("InitializeContext", ok && cx, 0);
    if (!ok)
        return;
    t = CreateThread(NULL, 0, holder, NULL, 0, NULL);
    while (!up)
        Sleep(1);
    SuspendThread(t);
    setmask(cx, XSTATE_MASK_AVX);
    ok = GetThreadContext(t, cx);
    hi = locate(cx, XSTATE_AVX, &n);
    lo = locate(cx, XSTATE_LEGACY_SSE, NULL);
    check("GetThreadContext with CONTEXT_XSTATE", ok && hi && memcmp(&hi[N - 1], &held[N - 1].d[4], 16) == 0 && memcmp(&lo[2], &held[2].d[0], 16) == 0, GetLastError());
    if (hi) {
        memset(&hi[1], 0x33, 16);
        memset(&held[1].d[4], 0x33, 16);
        setmask(cx, XSTATE_MASK_AVX);
        ok = SetThreadContext(t, cx);
    }
    ResumeThread(t);
    stop = 1;
    WaitForSingleObject(t, INFINITE);
    check("SetThreadContext changes one", ok && memcmp(held, left, sizeof held) == 0, 0);
    CloseHandle(t);
}

int main(int argc, char **argv)
{
    unsigned a, b, c, d, lo = 0, hi = 0;
    HANDLE k = GetModuleHandleA("kernel32"), t[6];
    int i;
    DWORD bad = 0, code;
    int none = argc > 1 && strcmp(argv[1], "none") == 0;
    enabled = (ENABLED)(void *)GetProcAddress(k, "GetEnabledXStateFeatures");
    init = (INIT)(void *)GetProcAddress(k, "InitializeContext");
    locate = (LOCATE)(void *)GetProcAddress(k, "LocateXStateFeature");
    setmask = (SETMASK)(void *)GetProcAddress(k, "SetXStateFeaturesMask");
    __cpuid(1, a, b, c, d);
    if (none) {
        check("CPUID says the system has no XSAVE", !(c & bit_OSXSAVE), c);
        check("no PF_AVX, no AVX state", !IsProcessorFeaturePresent(39) && enabled() == 3, (long)enabled());
    } else {
        check("CPUID: XSAVE in use, AVX", (c & bit_OSXSAVE) && (c & bit_AVX), c);
        if (!(c & bit_OSXSAVE) || !(c & bit_AVX))
            return 1;
        __asm__ volatile("xgetbv" : "=a"(lo), "=d"(hi) : "c"(0));
        check("XCR0: x87, SSE and AVX", lo == 7 && hi == 0, lo);
        check("IsProcessorFeaturePresent: XSAVE, AVX; its state enabled", IsProcessorFeaturePresent(17) && IsProcessorFeaturePresent(39) && enabled() == 7, (long)enabled());
        for (i = 0; i < 6; i++)
            t[i] = CreateThread(NULL, 0, spin, (LPVOID)(ULONG_PTR)(i + 1), 0, NULL);
        for (i = 0; i < 6; i++) {
            WaitForSingleObject(t[i], INFINITE);
            GetExitCodeThread(t[i], &code);
            bad += code;
            CloseHandle(t[i]);
        }
        check("six threads keep their YMM registers", bad == 0, bad);
        faults();
        contexts();
    }
    printf("avx done: %d failure(s) in %d checks\n", failures, checks);
    fflush(stdout);
    return failures != 0;
}
