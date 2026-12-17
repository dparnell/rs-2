/* POOL32: the thread pool, timer queues, completion ports, fibers,
   interlocked lists, vectored handlers and thread contexts (what .NET's
   runtime uses). One line per test; the exit code counts failures. */
#define _WIN32_WINNT 0x0600
#include <windows.h>
#include <stdio.h>
#include <float.h>

static int bad;
static void check(const char *what, int ok) { printf("%s: %s\n", ok ? "ok" : "FAILED", what); bad += !ok; }

static volatile LONG hits, waits, timers;
static HANDLE done;
static DWORD WINAPI work(void *p) { Sleep((DWORD)(size_t)p); if (InterlockedIncrement(&hits) == 20) SetEvent(done); return 0; }
static VOID CALLBACK waited(void *p, BOOLEAN timeout) { InterlockedIncrement(timeout ? &timers : &waits); if (p) SetEvent((HANDLE)p); }
static VOID CALLBACK ticked(void *p, BOOLEAN t) { if (InterlockedIncrement(&timers) == (LONG)(size_t)p) SetEvent(done); }

static SLIST_HEADER list;
struct item { SLIST_ENTRY e; int n; };
static DWORD WINAPI pusher(void *p) {
    int i; struct item *t = p;
    for (i = 0; i < 1000; i++) { InterlockedPushEntrySList(&list, &t[i].e); if (i % 3 == 0) { SLIST_ENTRY *x = InterlockedPopEntrySList(&list); if (x) InterlockedPushEntrySList(&list, x); } }
    return 0;
}

static void *fmain, *f1; static int trail[8], nt;
static double fsum;
static VOID CALLBACK fiber(void *p) {
    trail[nt++] = (int)(size_t)p; fsum += 0.5; SwitchToFiber(fmain);
    trail[nt++] = (int)(size_t)p + 1; SwitchToFiber(fmain);
}
static DWORD WINAPI fiberhost(void *p) {
    int got = 0;
    fmain = ConvertThreadToFiber((void *)77);
    check("GetFiberData", GetFiberData() == (void *)77);
    f1 = CreateFiber(0, fiber, (void *)5);
    trail[nt++] = 1; SwitchToFiber(f1); trail[nt++] = 2; SwitchToFiber(f1); trail[nt++] = 3;
    check("fibers", nt == 5 && trail[0] == 1 && trail[1] == 5 && trail[2] == 2 && trail[3] == 6 && trail[4] == 3 && fsum == 0.5);
    DeleteFiber(f1);
    check("ConvertFiberToThread", ConvertFiberToThread());
    return 0;
}

static int veh;
static LONG CALLBACK vhandler(EXCEPTION_POINTERS *e) {
    if (e->ExceptionRecord->ExceptionCode == 0xC0000005) {
        veh++; e->ContextRecord->Eax = (DWORD)(size_t)&veh; return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

static volatile LONG spin, stop; static volatile double fres;
static DWORD WINAPI spinner(void *p) {
    double a = 1.0; spin = 1;
    __asm__ volatile("mov $0x12345678, %%esi\n1: lock; incl %0\n cmpl $0, %1\n je 1b\n mov %%esi, %2" : "+m"(spin) : "m"(stop), "m"(*(LONG *)p) : "esi", "memory");
    return 0;
}

static VOID WINAPI flsgone(void *p) { *(int *)p = 42; }
static DWORD fls; static int flsval;
static DWORD WINAPI flser(void *p) { FlsSetValue(fls, &flsval); return 0; }

int main(void) {
    int i; HANDLE h, t[4], q, port, e2; DWORD n; ULONG_PTR key; OVERLAPPED *ov, o; static struct item items[4000]; CONTEXT c; LONG esi = 0; char buf[64];
    done = CreateEventA(0, 0, 0, 0);
    for (i = 0; i < 20; i++) QueueUserWorkItem(work, (void *)(size_t)(i % 3), i & 1 ? WT_EXECUTELONGFUNCTION : 0);
    check("QueueUserWorkItem", WaitForSingleObject(done, 5000) == 0 && hits == 20);

    h = CreateEventA(0, 0, 0, 0); e2 = CreateEventA(0, 0, 0, 0);
    check("RegisterWaitForSingleObject", RegisterWaitForSingleObject(&q, h, waited, e2, INFINITE, WT_EXECUTEDEFAULT));
    SetEvent(h); WaitForSingleObject(e2, 2000); SetEvent(h); WaitForSingleObject(e2, 2000);
    check("the wait's callbacks", waits == 2);
    check("UnregisterWaitEx", UnregisterWaitEx(q, INVALID_HANDLE_VALUE));
    SetEvent(h); Sleep(50); check("no callback after it", waits == 2);

    q = CreateTimerQueue(); timers = 0; ResetEvent(done);
    check("CreateTimerQueueTimer", CreateTimerQueueTimer(&h, q, ticked, (void *)5, 20, 20, 0));
    check("the timer's callbacks", WaitForSingleObject(done, 3000) == 0);
    check("DeleteTimerQueueTimer", DeleteTimerQueueTimer(q, h, INVALID_HANDLE_VALUE));
    i = timers; Sleep(80); check("no tick after it", timers == i);
    check("DeleteTimerQueueEx", DeleteTimerQueueEx(q, INVALID_HANDLE_VALUE));

    InitializeSListHead(&list);
    for (i = 0; i < 4; i++) t[i] = CreateThread(0, 0, pusher, items + i * 1000, 0, 0);
    WaitForMultipleObjects(4, t, TRUE, INFINITE);
    check("QueryDepthSList", QueryDepthSList(&list) == 4000);
    { SLIST_ENTRY *x = InterlockedFlushSList(&list); for (n = 0; x; x = x->Next) n++; check("InterlockedFlushSList", n == 4000 && QueryDepthSList(&list) == 0); }

    port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, 0, 0, 0);
    PostQueuedCompletionStatus(port, 7, 8, (OVERLAPPED *)9);
    check("a posted packet", GetQueuedCompletionStatus(port, &n, &key, &ov, 1000) && n == 7 && key == 8 && ov == (OVERLAPPED *)9);
    check("the port's timeout", !GetQueuedCompletionStatus(port, &n, &key, &ov, 10) && GetLastError() == WAIT_TIMEOUT && !ov);
    GetTempPathA(40, buf); strcat(buf, "POOL32.TMP");
    h = CreateFileA(buf, GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, FILE_FLAG_OVERLAPPED | FILE_FLAG_DELETE_ON_CLOSE, 0);
    check("a file's port", CreateIoCompletionPort(h, port, 33, 0) == port);
    memset(&o, 0, sizeof o); WriteFile(h, "hello", 5, &n, &o);
    check("a write's packet", GetQueuedCompletionStatus(port, &n, &key, &ov, 1000) && n == 5 && key == 33 && ov == &o);
    o.Offset = 100; n = 0; i = ReadFile(h, buf, 5, &n, &o);
    check("a read past the end", !i && GetLastError() == ERROR_HANDLE_EOF);
    CloseHandle(h);

    h = CreateThread(0, 0, fiberhost, 0, 0, 0); WaitForSingleObject(h, 5000);

    { void *v = AddVectoredExceptionHandler(1, vhandler); int r;
      __asm__ volatile("mov $4, %%eax\n movl (%%eax), %%eax" : "=a"(r));
      check("a vectored handler", veh == 1 && r == 1); check("RemoveVectoredExceptionHandler", RemoveVectoredExceptionHandler(v)); }

    h = CreateThread(0, 0, spinner, &esi, 0, 0); while (spin < 1000) Sleep(1);
    check("SuspendThread", SuspendThread(h) == 0 && SuspendThread(h) == 1);
    i = spin; Sleep(30); check("the thread stands", spin == i);
    memset(&c, 0, sizeof c); c.ContextFlags = CONTEXT_FULL;
    check("GetThreadContext", GetThreadContext(h, &c) && c.Esi == 0x12345678 && c.Eip && c.Esp);
    c.Esi = 0x77; check("SetThreadContext", SetThreadContext(h, &c));
    check("ResumeThread", ResumeThread(h) == 2 && ResumeThread(h) == 1);
    Sleep(20); check("the thread runs", spin != i); stop = 1; WaitForSingleObject(h, 2000);
    check("the register set", esi == 0x77);

    fls = FlsAlloc(flsgone); h = CreateThread(0, 0, flser, 0, 0, 0); WaitForSingleObject(h, 2000);
    check("FlsAlloc's callback", flsval == 42);
    { void *bt[16]; check("RtlCaptureStackBackTrace", CaptureStackBackTrace(0, 16, bt, 0) > 0); }
    printf("%d failed\n", bad);
    return bad;
}
