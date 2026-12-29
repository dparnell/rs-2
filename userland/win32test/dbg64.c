/* DBG64.EXE and DBG32.EXE: a debugger's view of a program's registers
 * (docs/WIN64.md, "What stage 4 showed"). It debugs a copy of itself:
 * registers read and changed at a breakpoint, single steps, an exception
 * passed on to the program's handler, an unhandled one at first and at last
 * chance, a DLL loaded, an 8-byte data breakpoint, the YMM
 * registers; and programs of the other width, which cannot be debugged. */
#define _WIN32_WINNT 0x0602
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <cpuid.h>

#ifdef _WIN64
#define PC Rip
#define BX Rbx
#define AX Rax
#define V1 0x1111222233334444ull
#define V2 0x5555666677778888ull
#define OTHER "DBG32.EXE"
#ifndef CONTEXT_XSTATE
#define CONTEXT_XSTATE (CONTEXT_AMD64 | 0x40)
#endif
typedef BOOL (WINAPI *INIT)(PVOID, DWORD, PCONTEXT *, PDWORD);
typedef PVOID (WINAPI *LOCATE)(PCONTEXT, DWORD, PDWORD);
typedef BOOL (WINAPI *SETMASK)(PCONTEXT, DWORD64);
#else
#define PC Eip
#define BX Ebx
#define AX Eax
#define V1 0x33334444u
#define V2 0x77778888u
#define OTHER "DBG64.EXE"
#endif

static int failures, checks;
static void check(const char *what, int ok, long v)
{
    checks++;
    if (!ok)
        failures++;
    printf("%s: %s (%ld)\n", ok ? "PASS" : "FAIL", what, v);
    fflush(stdout);
}

static volatile LONGLONG wide;
static volatile int good;
static BYTE ymm[32], ymm_out[32];

static int have_avx(void)
{
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return (c & bit_OSXSAVE) && (c & bit_AVX);
}

static LONG CALLBACK veh(EXCEPTION_POINTERS *ep)
{
    return ep->ExceptionRecord->ExceptionCode == 0xE0001234 && ep->ExceptionRecord->ExceptionInformation[1] == 22
        ? EXCEPTION_CONTINUE_EXECUTION : EXCEPTION_CONTINUE_SEARCH;
}

static int child(void)
{
    ULONG_PTR bx = V1, args[2] = {11, 22}, ax = 8;
    int i, bad = 0;
    HMODULE h;
    for (i = 0; i < 32; i++)
        ymm[i] = i + 1;
    if (have_avx())
        __asm__ volatile("vmovdqu (%1), %%ymm6\n int3\n nop\n vmovdqu %%ymm6, (%2)\n vzeroupper"
                         : "+b"(bx) : "S"(ymm), "D"(ymm_out) : "memory", "xmm6");
    else
        __asm__ volatile("int3\n nop" : "+b"(bx));
    if (bx != V2)
        bad |= 1;
    /* The debugger steps over these five. */
    i = 0;
    __asm__ volatile("int3\n incl %0\n incl %0\n incl %0\n incl %0\n nop" : "+c"(i) :: "cc");
    if (i != 4)
        bad |= 2;
    AddVectoredExceptionHandler(1, veh);
    RaiseException(0xE0001234, 0, 2, args);
#ifdef _WIN64
    h = LoadLibraryA("cabinet.dll");
#else
    /* (rs2's own 32-bit DLLs are no PE files.) */
    h = LoadLibraryA("w32dll.dll");
#endif
    FreeLibrary(h);
    ((volatile DWORD *)&wide)[1] = 5;
    /* Nobody handles this; the debugger mends it at the last chance. */
    __asm__ volatile("movl $77, (%0)" : "+a"(ax) :: "memory");
    if (good != 77)
        bad |= 4;
    return 40 + bad;
}

int main(int argc, char **argv)
{
    char self[MAX_PATH], cmd[MAX_PATH + 16];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DEBUG_EVENT ev;
    CONTEXT ctx;
    HANDLE thread = NULL, process = NULL;
    int breaks = 0, steps = 0, first = 0, last = 0, raised = 0, loads = 0, watch = 0, code = -1, n = 0, regs = 0, avx = 0, info = 0, start = 0, teb = 0;
    ULONG_PTR at = 0, prev = 0;
    BOOL ok;
    SIZE_T got;

    if (argc > 1 && strcmp(argv[1], "child") == 0)
        return child();
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    strcpy(cmd, "C:\\RS2\\" OTHER " child");
    ok = CreateProcessA(NULL, cmd, NULL, NULL, FALSE, DEBUG_ONLY_THIS_PROCESS, NULL, NULL, &si, &pi);
    check("a program of the other width: ERROR_NOT_SUPPORTED", !ok && GetLastError() == ERROR_NOT_SUPPORTED, GetLastError());

    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(cmd, sizeof cmd, "\"%s\" child", self);
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, DEBUG_ONLY_THIS_PROCESS, NULL, NULL, &si, &pi)) {
        check("CreateProcess", 0, GetLastError());
        return 1;
    }
    while (n++ < 300 && WaitForDebugEvent(&ev, 15000)) {
        DWORD status = DBG_CONTINUE;
        EXCEPTION_RECORD *r = &ev.u.Exception.ExceptionRecord;
        memset(&ctx, 0, sizeof ctx);
        switch (ev.dwDebugEventCode) {
        case CREATE_PROCESS_DEBUG_EVENT: {
            NT_TIB tib;
            process = ev.u.CreateProcessInfo.hProcess;
            thread = ev.u.CreateProcessInfo.hThread;
            start = ev.u.CreateProcessInfo.lpStartAddress > ev.u.CreateProcessInfo.lpBaseOfImage;
            teb = ReadProcessMemory(process, ev.u.CreateProcessInfo.lpThreadLocalBase, &tib, sizeof tib, &got) && (LPVOID)tib.Self == ev.u.CreateProcessInfo.lpThreadLocalBase;
            CloseHandle(ev.u.CreateProcessInfo.hFile);
            break;
        }
        case LOAD_DLL_DEBUG_EVENT:
            CloseHandle(ev.u.LoadDll.hFile);
            loads += raised;
            break;
        case EXCEPTION_DEBUG_EVENT:
            switch (r->ExceptionCode) {
            case EXCEPTION_BREAKPOINT:
                breaks++;
                if (breaks == 1) {
#ifdef _WIN64
                    /* A watch of 8 bytes for writes. */
                    ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS;
                    ctx.Dr0 = (ULONG_PTR)&wide;
                    ctx.Dr7 = 1 | 1 << 16 | 2 << 18;
                    SetThreadContext(thread, &ctx);
#endif
                } else if (breaks == 2) {
                    ctx.ContextFlags = CONTEXT_FULL;
                    regs = GetThreadContext(thread, &ctx) && ctx.BX == V1 && ctx.PC == (ULONG_PTR)r->ExceptionAddress + 1;
                    ctx.BX = V2;
                    regs = regs && SetThreadContext(thread, &ctx);
#ifdef _WIN64
                    if (have_avx()) {
                        HANDLE k = GetModuleHandleA("kernel32");
                        BYTE buf[4096], *hi;
                        CONTEXT *cx;
                        DWORD len = sizeof buf, k6;
                        ((INIT)(void *)GetProcAddress(k, "InitializeContext"))(buf, CONTEXT_FLOATING_POINT | CONTEXT_XSTATE, &cx, &len);
                        avx = GetThreadContext(thread, cx);
                        hi = ((LOCATE)(void *)GetProcAddress(k, "LocateXStateFeature"))(cx, 2, &k6);
                        avx = avx && hi && memcmp(hi + 6 * 16, ymm, 0) == 0 && hi[6 * 16] == 17 && hi[6 * 16 + 15] == 32 && ((BYTE *)&cx->Xmm6)[0] == 1;
                        hi[6 * 16] = 99;
                        ((BYTE *)&cx->Xmm6)[0] = 98;
                        ((SETMASK)(void *)GetProcAddress(k, "SetXStateFeaturesMask"))(cx, 4);
                        avx = avx && SetThreadContext(thread, cx);
                    } else
                        avx = 2;
#endif
                } else if (breaks == 3) {
                    ctx.ContextFlags = CONTEXT_CONTROL;
                    GetThreadContext(thread, &ctx);
                    ctx.EFlags |= 0x100;
                    prev = ctx.PC;
                    SetThreadContext(thread, &ctx);
                }
                break;
            case EXCEPTION_SINGLE_STEP:
                ctx.ContextFlags = CONTEXT_CONTROL | CONTEXT_DEBUG_REGISTERS;
                GetThreadContext(thread, &ctx);
                if (ctx.Dr6 & 1) {
                    LONGLONG v = 0;
                    ReadProcessMemory(process, (LPVOID)&wide, &v, 8, &got);
                    watch += v == 0x500000000ll;
                    break;
                }
#ifdef _WIN64
                if (avx == 1) {
                    /* The program stored YMM6 by now. */
                    BYTE o[32];
                    ReadProcessMemory(process, ymm_out, o, 32, &got);
                    avx = o[0] == 98 && o[1] == 2 && o[16] == 99 && o[31] == 32 ? 2 : 0;
                }
#endif
                if (ctx.PC > prev && ctx.PC <= prev + 3 && (ULONG_PTR)r->ExceptionAddress == ctx.PC)
                    steps++;
                prev = ctx.PC;
                if (steps < 5) {
                    ctx.ContextFlags = CONTEXT_CONTROL;
                    ctx.EFlags |= 0x100;
                    SetThreadContext(thread, &ctx);
                }
                break;
            case 0xE0001234:
                raised += ev.u.Exception.dwFirstChance && r->NumberParameters == 2 && r->ExceptionInformation[0] == 11;
                status = DBG_EXCEPTION_NOT_HANDLED;
                break;
            case EXCEPTION_ACCESS_VIOLATION:
                ctx.ContextFlags = CONTEXT_FULL;
                GetThreadContext(thread, &ctx);
                if (ev.u.Exception.dwFirstChance) {
                    first++;
                    at = (ULONG_PTR)r->ExceptionAddress;
                    info = r->NumberParameters == 2 && r->ExceptionInformation[0] == 1 && r->ExceptionInformation[1] == 8 && ctx.PC == at && ctx.AX == 8;
                    status = DBG_EXCEPTION_NOT_HANDLED;
                } else {
                    last += (ULONG_PTR)r->ExceptionAddress == at && ctx.PC == at;
                    ctx.AX = (ULONG_PTR)&good;
                    SetThreadContext(thread, &ctx);
                    if (last > 1)
                        TerminateProcess(process, 1);
                }
                break;
            default:
                printf("exception %lx at %p\n", r->ExceptionCode, r->ExceptionAddress);
                status = DBG_EXCEPTION_NOT_HANDLED;
            }
            break;
        case EXIT_PROCESS_DEBUG_EVENT:
            code = ev.u.ExitProcess.dwExitCode;
            break;
        }
        ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, status);
        if (ev.dwDebugEventCode == EXIT_PROCESS_DEBUG_EVENT)
            break;
    }
    check("CREATE_PROCESS_DEBUG_EVENT: a start address, the thread's TEB", start && teb, start * 2 + teb);
    check("three breakpoints", breaks == 3, breaks);
    check("GetThreadContext, SetThreadContext at one", regs, 0);
    check("single steps, one instruction each", steps == 5, steps);
    check("RaiseException at first chance, with its parameters", raised == 1, raised);
    /* (rs2's FreeLibrary keeps a DLL until the program ends.) */
    check("LoadLibrary: LOAD_DLL_DEBUG_EVENT", loads >= 1, loads);
    check("an access violation at first chance, its parameters", first == 1 && info, first);
    check("at last chance, where it was", last == 1, last);
#ifdef _WIN64
    check("a data breakpoint of 8 bytes", watch == 1, watch);
    check("the YMM registers read and changed", avx == 2, avx);
#else
    (void)watch, (void)avx;
#endif
    check("the program's side: exit code 40", code == 40, code);
    printf("dbg done: %d failure(s) in %d checks\n", failures, checks);
    return failures != 0;
}
