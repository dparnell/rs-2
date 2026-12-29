/* W32TEST: checks of rs2's Win32 layer (docs/WIN32.md), stage 1.
   Prints a line per failed check and ends with "w32test done: N
   failure(s)"; the exit code is the number of failures. "W32TEST GROUP..."
   runs only the named groups: BASIC FILE MEM THREAD SEH PROC STR TIME
   CON DLL RTTI. W32TST64 is its x64 build (build.sh). */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <excpt.h>
#include <stdarg.h>

#ifdef _WIN64
#define PROGRAM "W32TST64"
#define DLLNAME "W32DLL64.DLL"
/* Clang's; it guards calls only, so what faults is in functions. */
#define _try __try
#define _except __except
#define _finally __finally
#define DLLADD "W32DllAdd"
extern IMAGE_DOS_HEADER __ImageBase;
#define IMAGE_BASE ((HMODULE)&__ImageBase)
#define OUTLINE __attribute__((noinline))
#else
#define PROGRAM "W32TEST"
#define DLLNAME "W32DLL.DLL"
#define DLLADD "_W32DllAdd@8"
#define IMAGE_BASE ((HMODULE)0x400000)
#define OUTLINE
#endif

/* W32DLL.DLL's exports (bound at load time). */
__declspec(dllimport) extern LONG W32DllAttaches;
__declspec(dllimport) extern LONG W32DllThreadAttaches;
int WINAPI W32DllAdd(int a, int b);
HMODULE WINAPI W32DllSelf(void);

static int failures = 0;
static int checks = 0;
static const char *group = "";

static void check(int ok, const char *what)
{
    checks++;
    if (!ok) {
        failures++;
        printf("FAIL %s: %s (GetLastError %lu)\n", group, what, GetLastError());
    }
}

/* ---- BASIC ---- */

static void t_basic(void)
{
    static char cmdline[1024];
    DWORD v = GetVersion();
    OSVERSIONINFOA vi;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD n = 0;
    check((v & 0x80000000) == 0, "GetVersion says NT");
    check((v & 0xff) >= 4, "GetVersion major >= 4");
    vi.dwOSVersionInfoSize = sizeof vi;
    check(GetVersionExA(&vi), "GetVersionExA");
    check(vi.dwPlatformId == VER_PLATFORM_WIN32_NT, "platform NT");
    {
        /* No Terminal Server (IE 5's setup asks): VER_SUITENAME, VER_AND. */
        OSVERSIONINFOEXA x;
        memset(&x, 0, sizeof x);
        x.dwOSVersionInfoSize = sizeof x;
        x.wSuiteMask = VER_SUITE_TERMINAL;
        check(!VerifyVersionInfoA(&x, VER_SUITENAME, VerSetConditionMask(0, VER_SUITENAME, VER_AND)), "VerifyVersionInfo: no Terminal Server");
        x.dwMajorVersion = 5;
        check(VerifyVersionInfoA(&x, VER_MAJORVERSION, VerSetConditionMask(0, VER_MAJORVERSION, VER_GREATER_EQUAL)), "VerifyVersionInfo: 5 or more");
    }
    check(out != INVALID_HANDLE_VALUE && out != NULL, "GetStdHandle(output)");
    check(WriteFile(out, "", 0, &n, NULL), "WriteFile of nothing");
    SetLastError(1234);
    check(GetLastError() == 1234, "SetLastError/GetLastError");
    check(GetCurrentProcessId() != 0, "GetCurrentProcessId");
    check(GetCurrentThreadId() != 0, "GetCurrentThreadId");
    check(GetCommandLineA() != NULL && strstr(_strupr(strcpy(cmdline, GetCommandLineA())), PROGRAM) != NULL, "GetCommandLineA has the program");
    check(GetModuleHandleA(NULL) == IMAGE_BASE, "GetModuleHandle(NULL) is the image base");
    check(GetModuleHandleA("KERNEL32.DLL") != NULL, "GetModuleHandle(KERNEL32)");
    check(GetProcAddress(GetModuleHandleA("KERNEL32"), "GetTickCount") == (FARPROC)GetTickCount, "GetProcAddress(GetTickCount)");
    check(GetProcAddress(GetModuleHandleA("KERNEL32"), "NoSuchFunction") == NULL, "GetProcAddress of a missing name");
}

/* ---- FILE ---- */

static void t_file(void)
{
    char buf[MAX_PATH], buf2[MAX_PATH];
    HANDLE h;
    DWORD n, attr;
    WIN32_FIND_DATAA fd;
    int found = 0;
    FILE *f;

    check(GetCurrentDirectoryA(sizeof buf, buf) > 0, "GetCurrentDirectoryA");
    check(GetTempPathA(sizeof buf2, buf2) > 0, "GetTempPathA");
    DeleteFileA("W32T.TMP");
    DeleteFileA("W32T2.TMP");
    h = CreateFileA("W32T.TMP", GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    check(h != INVALID_HANDLE_VALUE, "CreateFileA CREATE_NEW");
    check(GetFileType(h) == FILE_TYPE_DISK, "GetFileType disk");
    check(WriteFile(h, "hello, world", 12, &n, NULL) && n == 12, "WriteFile 12 bytes");
    check(GetFileSize(h, NULL) == 12, "GetFileSize");
    check(SetFilePointer(h, 7, NULL, FILE_BEGIN) == 7, "SetFilePointer");
    memset(buf, 0, sizeof buf);
    check(ReadFile(h, buf, sizeof buf, &n, NULL) && n == 5 && memcmp(buf, "world", 5) == 0, "ReadFile from 7");
    check(ReadFile(h, buf, sizeof buf, &n, NULL) && n == 0, "ReadFile at the end");
    check(CloseHandle(h), "CloseHandle");
    h = CreateFileA("W32T.TMP", GENERIC_READ, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    check(h == INVALID_HANDLE_VALUE && GetLastError() == ERROR_FILE_EXISTS, "CREATE_NEW of an existing file");
    h = CreateFileA("NOSUCH.TMP", GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    check(h == INVALID_HANDLE_VALUE && GetLastError() == ERROR_FILE_NOT_FOUND, "OPEN_EXISTING of a missing file");
    // Names FAT would refuse as too long are only missing.
    h = CreateFileA("C:\\no such directory\\settings.dat", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    check(h == INVALID_HANDLE_VALUE && GetLastError() == ERROR_PATH_NOT_FOUND, "CREATE_ALWAYS in a missing directory with a long name");
    h = CreateFileA("C:\\no such file here.dat", GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    check(h == INVALID_HANDLE_VALUE && GetLastError() == ERROR_FILE_NOT_FOUND, "OPEN_EXISTING of a missing file with a long name");
    check(GetFileAttributesA("C:\\no such file here.dat") == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND, "GetFileAttributesA of a missing file with a long name");
    check(!DeleteFileA("C:\\no such directory\\x.dat") && GetLastError() == ERROR_PATH_NOT_FOUND, "DeleteFileA in a missing directory with a long name");
    check(!CreateDirectoryA("C:\\no such directory\\x", NULL) && GetLastError() == ERROR_PATH_NOT_FOUND, "CreateDirectoryA in a missing directory with a long name");
    attr = GetFileAttributesA("W32T.TMP");
    check(attr != INVALID_FILE_ATTRIBUTES && !(attr & FILE_ATTRIBUTE_DIRECTORY), "GetFileAttributesA");
    check(MoveFileA("W32T.TMP", "W32T2.TMP"), "MoveFileA");
    check(GetFileAttributesA("W32T.TMP") == INVALID_FILE_ATTRIBUTES, "moved away");
    h = FindFirstFileA("W32T*.TMP", &fd);
    check(h != INVALID_HANDLE_VALUE, "FindFirstFileA");
    if (h != INVALID_HANDLE_VALUE) {
        do {
            if (_stricmp(fd.cFileName, "W32T2.TMP") == 0 && fd.nFileSizeLow == 12)
                found = 1;
        } while (FindNextFileA(h, &fd));
        check(GetLastError() == ERROR_NO_MORE_FILES, "FindNextFileA ends with ERROR_NO_MORE_FILES");
        check(FindClose(h), "FindClose");
    }
    check(found, "FindFirstFile found W32T2.TMP with its size");
    check(DeleteFileA("W32T2.TMP"), "DeleteFileA");
    check(CreateDirectoryA("W32TDIR", NULL), "CreateDirectoryA");
    attr = GetFileAttributesA("W32TDIR");
    check(attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY), "directory attributes");
    check(SetCurrentDirectoryA("W32TDIR"), "SetCurrentDirectoryA");
    check(GetCurrentDirectoryA(sizeof buf2, buf2) > 0 && strstr(buf2, "W32TDIR") != NULL, "in W32TDIR");
    check(SetCurrentDirectoryA(".."), "SetCurrentDirectoryA(..)");
    check(RemoveDirectoryA("W32TDIR"), "RemoveDirectoryA");
    check(GetFullPathNameA("X.TXT", sizeof buf2, buf2, NULL) > 0 && buf2[1] == ':' && strstr(buf2, "X.TXT") != NULL, "GetFullPathNameA");

    /* The C runtime's files. */
    f = fopen("W32T3.TMP", "w");
    check(f != NULL, "fopen w");
    if (f) {
        fprintf(f, "line one\nline two\n");
        fclose(f);
    }
    f = fopen("W32T3.TMP", "r");
    check(f != NULL && fgets(buf, sizeof buf, f) && strcmp(buf, "line one\n") == 0, "fopen r, fgets");
    if (f)
        fclose(f);
    check(remove("W32T3.TMP") == 0, "remove");
}

/* ---- MEM ---- */

static void t_mem(void)
{
    char *p;
    MEMORY_BASIC_INFORMATION mbi;
    HANDLE heap;
    void *a, *b;
    DWORD old;
    HGLOBAL g;

    p = VirtualAlloc(NULL, 0x20000, MEM_RESERVE, PAGE_NOACCESS);
    check(p != NULL && ((ULONG_PTR)p & 0xffff) == 0, "VirtualAlloc MEM_RESERVE (64 KB aligned)");
    check(VirtualAlloc(p, 0x1000, MEM_COMMIT, PAGE_READWRITE) == p, "VirtualAlloc MEM_COMMIT of a page");
    p[0] = 1;
    p[0xfff] = 2;
    check(VirtualQuery(p, &mbi, sizeof mbi) == sizeof mbi, "VirtualQuery");
    check(mbi.AllocationBase == p && mbi.State == MEM_COMMIT && mbi.RegionSize == 0x1000, "VirtualQuery: committed page");
    check(VirtualQuery(p + 0x1000, &mbi, sizeof mbi) == sizeof mbi && mbi.State == MEM_RESERVE, "VirtualQuery: reserved rest");
    check(VirtualProtect(p, 0x1000, PAGE_READONLY, &old) && old == PAGE_READWRITE, "VirtualProtect");
    check(VirtualFree(p, 0, MEM_RELEASE), "VirtualFree MEM_RELEASE");
    p = VirtualAlloc(NULL, 100000, MEM_COMMIT, PAGE_READWRITE);
    check(p != NULL, "VirtualAlloc MEM_COMMIT 100000");
    if (p) {
        p[99999] = 3;
        check(VirtualFree(p, 0, MEM_RELEASE), "VirtualFree");
    }
    heap = GetProcessHeap();
    check(heap != NULL, "GetProcessHeap");
    a = HeapAlloc(heap, HEAP_ZERO_MEMORY, 100);
    check(a != NULL && ((char *)a)[99] == 0, "HeapAlloc zeroed");
    check(HeapSize(heap, 0, a) >= 100, "HeapSize");
    b = HeapReAlloc(heap, 0, a, 5000);
    check(b != NULL && HeapSize(heap, 0, b) >= 5000, "HeapReAlloc");
    check(HeapFree(heap, 0, b), "HeapFree");
    heap = HeapCreate(0, 0x10000, 0);
    check(heap != NULL, "HeapCreate");
    if (heap) {
        a = HeapAlloc(heap, 0, 1000000);
        check(a != NULL, "HeapAlloc 1 MB in a private heap");
        check(HeapDestroy(heap), "HeapDestroy");
    }
    g = GlobalAlloc(GMEM_FIXED | GMEM_ZEROINIT, 64);
    check(g != NULL && ((char *)g)[63] == 0, "GlobalAlloc");
    check(GlobalFree(g) == NULL, "GlobalFree");
    a = LocalAlloc(LPTR, 32);
    check(a != NULL, "LocalAlloc");
    check(LocalFree(a) == NULL, "LocalFree");
    a = malloc(3000000);
    check(a != NULL, "malloc 3 MB");
    free(a);
}

/* ---- THREAD ---- */

static volatile LONG counter = 0;
static CRITICAL_SECTION cs;
static int shared_total = 0;
static DWORD tls_index;
static HANDLE go_event;

static DWORD WINAPI worker(LPVOID arg)
{
    int i;
    TlsSetValue(tls_index, arg);
    WaitForSingleObject(go_event, INFINITE);
    for (i = 0; i < 1000; i++) {
        InterlockedIncrement(&counter);
        EnterCriticalSection(&cs);
        shared_total++;
        LeaveCriticalSection(&cs);
    }
    return TlsGetValue(tls_index) == arg ? (DWORD)(ULONG_PTR)arg : 0;
}

static DWORD WINAPI deep(LPVOID arg)
{
    /* Grows the stack by 200 KB: guard pages, and the C runtime's probe. */
    char big[200000];
    (void)arg;
    big[0] = 1;
    big[sizeof big - 1] = 2;
    return big[0] + big[sizeof big - 1];
}

static void t_thread(void)
{
    HANDLE th[4], m, sem, ev;
    DWORD code, tid, r;
    int i, ok;

    InitializeCriticalSection(&cs);
    tls_index = TlsAlloc();
    check(tls_index != TLS_OUT_OF_INDEXES, "TlsAlloc");
    check(TlsSetValue(tls_index, (LPVOID)99) && TlsGetValue(tls_index) == (LPVOID)99, "TlsSetValue/TlsGetValue");
    go_event = CreateEventA(NULL, TRUE, FALSE, NULL);
    check(go_event != NULL, "CreateEventA (manual)");
    for (i = 0; i < 4; i++) {
        th[i] = CreateThread(NULL, 0, worker, (LPVOID)(i + 1), 0, &tid);
        check(th[i] != NULL && tid != 0, "CreateThread");
    }
    Sleep(50);
    check(counter == 0, "threads wait for the event");
    check(SetEvent(go_event), "SetEvent");
    r = WaitForMultipleObjects(4, th, TRUE, 20000);
    check(r < WAIT_OBJECT_0 + 4, "WaitForMultipleObjects (all)");
    check(counter == 4000, "InterlockedIncrement from four threads");
    check(shared_total == 4000, "critical sections");
    ok = 1;
    for (i = 0; i < 4; i++) {
        if (!GetExitCodeThread(th[i], &code) || code != (DWORD)(i + 1))
            ok = 0;
        CloseHandle(th[i]);
    }
    check(ok, "GetExitCodeThread (and TLS per thread)");
    check(TlsGetValue(tls_index) == (LPVOID)99, "thread 1's TLS value kept");
    check(TlsFree(tls_index), "TlsFree");
    DeleteCriticalSection(&cs);

    ev = CreateEventA(NULL, FALSE, TRUE, NULL);
    check(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0, "auto-reset event signalled");
    check(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT, "auto-reset event reset by the wait");
    check(WaitForSingleObject(ev, 100) == WAIT_TIMEOUT, "wait with a timeout");
    CloseHandle(ev);
    m = CreateMutexA(NULL, TRUE, NULL);
    check(m != NULL, "CreateMutexA owned");
    check(WaitForSingleObject(m, 0) == WAIT_OBJECT_0, "mutex is recursive for its owner");
    check(ReleaseMutex(m) && ReleaseMutex(m), "ReleaseMutex twice");
    check(!ReleaseMutex(m), "ReleaseMutex when not owned fails");
    CloseHandle(m);
    sem = CreateSemaphoreA(NULL, 2, 5, NULL);
    check(sem != NULL, "CreateSemaphoreA");
    check(WaitForSingleObject(sem, 0) == WAIT_OBJECT_0 && WaitForSingleObject(sem, 0) == WAIT_OBJECT_0, "two semaphore waits");
    check(WaitForSingleObject(sem, 0) == WAIT_TIMEOUT, "third wait times out");
    check(ReleaseSemaphore(sem, 1, (LONG *)&code) && code == 0, "ReleaseSemaphore");
    CloseHandle(sem);

    th[0] = CreateThread(NULL, 0, deep, NULL, 0, &tid);
    check(th[0] != NULL && WaitForSingleObject(th[0], 20000) == WAIT_OBJECT_0, "a thread with a deep stack ends");
    check(GetExitCodeThread(th[0], &code) && code == 3, "deep stack's result");
    CloseHandle(th[0]);
}

/* ---- SEH ---- */

static int finally_ran = 0;
static LONG filter_code = 0;

static LONG WINAPI top_filter(EXCEPTION_POINTERS *ep)
{
    (void)ep;
    return EXCEPTION_CONTINUE_SEARCH;
}

static int filter(DWORD code)
{
    filter_code = code;
    return EXCEPTION_EXECUTE_HANDLER;
}

static int raise_filter(EXCEPTION_POINTERS *ep, DWORD *n, LONG *i0, LONG *i1)
{
    *n = ep->ExceptionRecord->NumberParameters;
    *i0 = (LONG)ep->ExceptionRecord->ExceptionInformation[0];
    *i1 = (LONG)ep->ExceptionRecord->ExceptionInformation[1];
    return filter(ep->ExceptionRecord->ExceptionCode);
}

static void inner_finally(void)
{
    _try {
        RaiseException(0xE0001234, 0, 0, NULL);
    } _finally {
        finally_ran = 1;
    }
}

static volatile int zero = 0;
static volatile int *null_ptr = NULL;
static char *fix_target;
static char fix_page[16];

#ifdef _WIN64
#define AX Rax
/* Writes through a null pointer in RAX; what RAX is then. */
OUTLINE static ULONG_PTR write_ax(void)
{
    ULONG_PTR r;
    __asm__ volatile("xorl %%eax, %%eax\n\tmovb $7, (%%rax)" : "=a"(r) : : "memory");
    return r;
}
#else
#define AX Eax
static ULONG_PTR write_ax(void)
{
    ULONG_PTR r;
    _asm {
        xor eax, eax
        mov byte ptr [eax], 7
        mov r, eax
    }
    return r;
}
#endif

OUTLINE static void write_null(void)
{
    *null_ptr = 1;
}

OUTLINE static int divide(void)
{
    volatile int r = 10 / zero;
    return r;
}

static LONG fixer(EXCEPTION_POINTERS *ep)
{
    if (ep->ExceptionRecord->ExceptionCode == EXCEPTION_ACCESS_VIOLATION && ep->ContextRecord->AX == 0) {
        ep->ContextRecord->AX = (ULONG_PTR)fix_page;
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

static void t_seh(void)
{
    volatile int caught = 0;
    ULONG_PTR r = 0;
    ULONG_PTR args[2] = { 11, 22 };
    LONG info0 = 0, info1 = 0;
    DWORD nparams = 0;

    _try {
        write_null();
    } _except (filter(GetExceptionCode())) {
        caught = 1;
    }
    check(caught && filter_code == EXCEPTION_ACCESS_VIOLATION, "access violation caught by _except");

    caught = 0;
    _try {
        r = divide();
    } _except (filter(GetExceptionCode())) {
        caught = 1;
    }
    check(caught && filter_code == EXCEPTION_INT_DIVIDE_BY_ZERO, "divide by zero caught");

    caught = 0;
    _try {
        RaiseException(0xE0000001, 0, 2, args);
    } _except (raise_filter(GetExceptionInformation(), &nparams, &info0, &info1)) {
        caught = 1;
    }
    check(caught && filter_code == 0xE0000001, "RaiseException caught");
    check(nparams == 2 && info0 == 11 && info1 == 22, "RaiseException's parameters");

    caught = 0;
    finally_ran = 0;
    _try {
        inner_finally();
    } _except (EXCEPTION_EXECUTE_HANDLER) {
        caught = 1;
    }
    check(caught && finally_ran, "_finally runs while unwinding to _except");

    caught = 0;
    _try {
        _try {
            RaiseException(0xE0000002, 0, 0, NULL);
        } _except (EXCEPTION_CONTINUE_SEARCH) {
            caught = 2;
        }
    } _except (EXCEPTION_EXECUTE_HANDLER) {
        caught = caught == 0 ? 1 : 3;
    }
    check(caught == 1, "EXCEPTION_CONTINUE_SEARCH passes to the outer handler");

    /* EXCEPTION_CONTINUE_EXECUTION with a context the filter fixed. */
    r = 0;
    _try {
        r = write_ax();
    } _except (fixer(GetExceptionInformation())) {
        r = 1;
    }
    check(r == (ULONG_PTR)fix_page && fix_page[0] == 7, "EXCEPTION_CONTINUE_EXECUTION with a changed context");

    check(SetUnhandledExceptionFilter(top_filter) != top_filter, "SetUnhandledExceptionFilter");
}

/* ---- PROC ---- */

static void t_proc(void)
{
    char buf[MAX_PATH];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DWORD code = 0;
    SYSTEM_INFO sys;

    check(GetModuleFileNameA(NULL, buf, sizeof buf) > 0 && strstr(buf, PROGRAM ".EXE") != NULL, "GetModuleFileNameA(NULL)");
    GetSystemInfo(&sys);
    check(sys.dwPageSize == 4096 && sys.dwAllocationGranularity == 65536 && sys.dwNumberOfProcessors >= 1, "GetSystemInfo");
    check(SetEnvironmentVariableA("W32TESTVAR", "value1"), "SetEnvironmentVariableA");
    check(GetEnvironmentVariableA("W32TESTVAR", buf, sizeof buf) == 6 && strcmp(buf, "value1") == 0, "GetEnvironmentVariableA");
    check(GetEnvironmentVariableA("W32TESTNONE", buf, sizeof buf) == 0 && GetLastError() == ERROR_ENVVAR_NOT_FOUND, "missing variable");
    check(getenv("W32TESTVAR") == NULL || strcmp(getenv("W32TESTVAR"), "value1") == 0, "getenv agrees");
    check(ExpandEnvironmentStringsA("[%W32TESTVAR%]", buf, sizeof buf) > 0 && strcmp(buf, "[value1]") == 0, "ExpandEnvironmentStringsA");
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    GetModuleFileNameA(NULL, buf, sizeof buf);
    strcpy(strrchr(buf, '\\') + 1, "HELLO32.EXE one \"two three\"");
    check(CreateProcessA(NULL, buf, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi), "CreateProcessA HELLO32");
    if (pi.hProcess) {
        check(WaitForSingleObject(pi.hProcess, 30000) == WAIT_OBJECT_0, "WaitForSingleObject on a process");
        check(GetExitCodeProcess(pi.hProcess, &code) && code == 3, "GetExitCodeProcess is HELLO32's 3");
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
    }
    /* A compatibility layer (inherited): the child reports Windows NT 4.0 SP5. */
    SetEnvironmentVariableA("__COMPAT_LAYER", "NT4SP5");
    GetModuleFileNameA(NULL, buf, sizeof buf);
    strcat(buf, " VERSION");
    memset(&pi, 0, sizeof pi);
    check(CreateProcessA(NULL, buf, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi), "CreateProcessA W32TEST VERSION");
    SetEnvironmentVariableA("__COMPAT_LAYER", NULL);
    if (pi.hProcess) {
        WaitForSingleObject(pi.hProcess, 30000);
        check(GetExitCodeProcess(pi.hProcess, &code) && code == 4051, "__COMPAT_LAYER=NT4SP5: NT 4.0 build 1381 SP5");
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
    }
    /* One for a newer Windows reaches RtlGetVersion too (Java 8's
     * installers ask there): 7, against XP without a layer. */
    {
        typedef LONG(WINAPI * GETVER)(OSVERSIONINFOW *);
        GETVER get = (GETVER)(void *)GetProcAddress(GetModuleHandleA("ntdll"), "RtlGetVersion");
        OSVERSIONINFOW v = {sizeof v};
#ifdef _WIN64
        check(get && get(&v) == 0 && v.dwMajorVersion == 6 && v.dwMinorVersion == 1, "RtlGetVersion: 6.1");
#else
        check(get && get(&v) == 0 && v.dwMajorVersion == 5 && v.dwMinorVersion == 1, "RtlGetVersion: 5.1");
#endif
    }
    SetEnvironmentVariableA("__COMPAT_LAYER", "WIN7RTM");
    GetModuleFileNameA(NULL, buf, sizeof buf);
    strcat(buf, " RTLVERSION");
    memset(&pi, 0, sizeof pi);
    check(CreateProcessA(NULL, buf, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi), "CreateProcessA W32TEST RTLVERSION");
    SetEnvironmentVariableA("__COMPAT_LAYER", NULL);
    if (pi.hProcess) {
        WaitForSingleObject(pi.hProcess, 30000);
        check(GetExitCodeProcess(pi.hProcess, &code) && code == 61, "__COMPAT_LAYER=WIN7RTM: 6.1 from RtlGetVersion");
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
    }
}

/* ---- STR ---- */

/* FormatMessage with a va_list, as programs' message helpers call it. */
static DWORD fmt_va(char *buf, DWORD size, const char *tmpl, ...)
{
    va_list ap;
    DWORD n;
    va_start(ap, tmpl);
    n = FormatMessageA(FORMAT_MESSAGE_FROM_STRING, tmpl, 0, 0, buf, size, &ap);
    va_end(ap);
    return n;
}

static void t_str(void)
{
    WCHAR w[64];
    char a[64];
    int n;

    n = MultiByteToWideChar(CP_ACP, 0, "Hello", -1, w, 64);
    check(n == 6 && w[0] == L'H' && w[5] == 0, "MultiByteToWideChar");
    n = WideCharToMultiByte(CP_ACP, 0, L"World", -1, a, sizeof a, NULL, NULL);
    check(n == 6 && strcmp(a, "World") == 0, "WideCharToMultiByte");
    check(lstrlenA("abc") == 3 && lstrlenW(L"abcd") == 4, "lstrlenA/W");
    {
        DWORD_PTR arr[3];
        char m[128];
        WCHAR wm[64];
        arr[0] = 42; arr[1] = (DWORD_PTR)"28.8"; arr[2] = 255;
        FormatMessageA(FORMAT_MESSAGE_FROM_STRING | FORMAT_MESSAGE_ARGUMENT_ARRAY, "%1!d! seconds over %2", 0, 0, m, sizeof m, (va_list *)arr);
        check(strcmp(m, "42 seconds over 28.8") == 0, "FormatMessageA with an argument array");
        fmt_va(m, sizeof m, "%1!d! seconds over %2", 7, "33.6");
        check(strcmp(m, "7 seconds over 33.6") == 0, "FormatMessageA with a va_list");
        FormatMessageA(FORMAT_MESSAGE_FROM_STRING | FORMAT_MESSAGE_ARGUMENT_ARRAY, "[%1!5d!][%1!-4d!][%1!03d!][%3!#x!][%2!.2s!][%2!6s!]%0tail", 0, 0, m, sizeof m, (va_list *)arr);
        check(strcmp(m, "[   42][42  ][042][0xff][28][  28.8]") == 0, "FormatMessageA's widths, precision and %0");
        arr[1] = (DWORD_PTR)L"wide";
        FormatMessageW(FORMAT_MESSAGE_FROM_STRING | FORMAT_MESSAGE_ARGUMENT_ARRAY, L"%2 %1!u!%%", 0, 0, wm, 64, (va_list *)arr);
        check(lstrcmpW(wm, L"wide 42%") == 0, "FormatMessageW with an argument array");
    }
    lstrcpyA(a, "one");
    lstrcatA(a, "two");
    check(lstrcmpA(a, "onetwo") == 0, "lstrcpyA/lstrcatA/lstrcmpA");
    check(lstrcmpiA("ABC", "abc") == 0, "lstrcmpiA");
    strcpy(a, "mixed Case");
    CharUpperA(a);
    check(strcmp(a, "MIXED CASE") == 0, "CharUpperA");
    check(GetACP() == 1252 || GetACP() == 437 || GetACP() == 850, "GetACP");
    check(CompareStringA(LOCALE_USER_DEFAULT, NORM_IGNORECASE, "abc", -1, "ABC", -1) == CSTR_EQUAL, "CompareStringA");
}

/* ---- TIME ---- */

/* GetDateFormat, GetTimeFormat and the calendar (US English). */
static int era_seen;

static BOOL CALLBACK era_enum(LPSTR s)
{
    era_seen = lstrcmpA(s, "A.D.") == 0;
    return TRUE;
}

typedef int (WINAPI *GetCalendarInfoA_t)(LCID, DWORD, DWORD, LPSTR, int, LPDWORD);

static void t_datefmt(void)
{
    SYSTEMTIME d;
    char b[64];
    WCHAR w[64];
    int n;

    memset(&d, 0, sizeof d);
    d.wYear = 2026; d.wMonth = 12; d.wDay = 3; d.wDayOfWeek = 0;
    d.wHour = 7; d.wMinute = 5; d.wSecond = 9;
    n = GetDateFormatA(0x409, DATE_SHORTDATE, &d, NULL, b, sizeof b);
    check(n == 10 && strcmp(b, "12/3/2026") == 0, "GetDateFormatA short date");
    GetDateFormatA(0x409, DATE_LONGDATE, &d, NULL, b, sizeof b);
    check(strcmp(b, "Thursday, December 03, 2026") == 0, "GetDateFormatA long date (weekday from the date)");
    GetDateFormatA(0x409, 0, &d, "ddd d MMM yy 'o''clock' gg", b, sizeof b);
    check(strcmp(b, "Thu 3 Dec 26 o'clock A.D.") == 0, "GetDateFormatA picture, quotes, era");
    check(GetDateFormatA(0x409, 0, &d, "yyyy", NULL, 0) == 5, "GetDateFormatA size needed");
    check(GetDateFormatA(0x409, 0, &d, "yyyy", b, 3) == 0 && GetLastError() == ERROR_INSUFFICIENT_BUFFER, "GetDateFormatA small buffer");
    check(GetDateFormatA(0x409, DATE_SHORTDATE, &d, "d", b, sizeof b) == 0 && GetLastError() == ERROR_INVALID_FLAGS, "GetDateFormatA flags with a picture");
    d.wDay = 31; d.wMonth = 11;
    check(GetDateFormatA(0x409, 0, &d, "d", b, sizeof b) == 0 && GetLastError() == ERROR_INVALID_PARAMETER, "GetDateFormatA 31 November");
    d.wDay = 3; d.wMonth = 12;
    check(GetDateFormatA(0x409, DATE_SHORTDATE, NULL, NULL, b, sizeof b) > 8, "GetDateFormatA today");
    GetDateFormatW(0x409, 0, &d, L"MMMM d", w, 64);
    check(lstrcmpW(w, L"December 3") == 0, "GetDateFormatW");
    GetTimeFormatA(0x409, 0, &d, NULL, b, sizeof b);
    check(strcmp(b, "7:05:09 AM") == 0, "GetTimeFormatA default");
    d.wHour = 0;
    GetTimeFormatA(0x409, 0, &d, "hh:mm tt", b, sizeof b);
    check(strcmp(b, "12:05 AM") == 0, "GetTimeFormatA midnight is 12 AM");
    d.wHour = 19;
    GetTimeFormatA(0x409, TIME_NOSECONDS, &d, NULL, b, sizeof b);
    check(strcmp(b, "7:05 PM") == 0, "GetTimeFormatA TIME_NOSECONDS");
    GetTimeFormatA(0x409, TIME_FORCE24HOURFORMAT | TIME_NOTIMEMARKER, &d, NULL, b, sizeof b);
    check(strcmp(b, "19:05:09") == 0, "GetTimeFormatA 24 hours, no marker");
    GetTimeFormatW(0x409, 0, &d, L"H'h'mm t", w, 64);
    check(lstrcmpW(w, L"19h05 P") == 0, "GetTimeFormatW");
    d.wHour = 24;
    check(GetTimeFormatA(0x409, 0, &d, NULL, b, sizeof b) == 0, "GetTimeFormatA hour 24");
    check(SetThreadLocale(0x409), "SetThreadLocale US English");
    {
        /* (Not in Open Watcom's headers.) */
        GetCalendarInfoA_t gci = (GetCalendarInfoA_t)GetProcAddress(GetModuleHandleA("KERNEL32.DLL"), "GetCalendarInfoA");
        check(gci && gci(0x409, CAL_GREGORIAN, CAL_SCALNAME, b, sizeof b, NULL) > 0 && strcmp(b, "Gregorian Calendar") == 0, "GetCalendarInfoA");
    }
    era_seen = 0;
    check(EnumCalendarInfoA(era_enum, 0x409, 0xffffffff, CAL_SERASTRING) && era_seen, "EnumCalendarInfoA era");
}

static void t_time(void)
{
    SYSTEMTIME st, lt;
    FILETIME ft;
    DWORD t0, t1;
    LARGE_INTEGER f, c0, c1;

    GetSystemTime(&st);
    check(st.wYear >= 2020 && st.wMonth >= 1 && st.wMonth <= 12, "GetSystemTime");
    GetLocalTime(&lt);
    check(lt.wYear >= 2020, "GetLocalTime");
    GetSystemTimeAsFileTime(&ft);
    check(ft.dwHighDateTime > 0x01d00000, "GetSystemTimeAsFileTime after 2015");
    check(FileTimeToSystemTime(&ft, &lt) && lt.wYear == st.wYear, "FileTimeToSystemTime");
    t0 = GetTickCount();
    Sleep(200);
    t1 = GetTickCount();
    check(t1 - t0 >= 150 && t1 - t0 < 2000, "Sleep(200) and GetTickCount");
    check(QueryPerformanceFrequency(&f) && f.QuadPart > 0, "QueryPerformanceFrequency");
    QueryPerformanceCounter(&c0);
    Sleep(20);
    QueryPerformanceCounter(&c1);
    check(c1.QuadPart > c0.QuadPart, "QueryPerformanceCounter goes on");
    t_datefmt();
}

/* ---- CON ---- */

static void type_keys(HANDLE in, const char *s)
{
    for (; *s; s++) {
        INPUT_RECORD r;
        DWORD n;
        memset(&r, 0, sizeof r);
        r.EventType = KEY_EVENT;
        r.Event.KeyEvent.bKeyDown = TRUE;
        r.Event.KeyEvent.wRepeatCount = 1;
        r.Event.KeyEvent.uChar.AsciiChar = *s;
        WriteConsoleInputA(in, &r, 1, &n);
    }
}

/* Input without echo (how programs ask for a password) and without lines. */
static void t_con_input(HANDLE out)
{
    HANDLE in = GetStdHandle(STD_INPUT_HANDLE);
    CONSOLE_SCREEN_BUFFER_INFO b0, b1;
    DWORD mode, n;
    char b[40];

    if (GetFileType(in) != FILE_TYPE_CHAR) {
        printf("(CON input skipped: input is not a console)\n");
        return;
    }
    check(GetConsoleMode(in, &mode) && (mode & 7) == 7, "the console's input mode");
    check(SetConsoleMode(in, ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT), "SetConsoleMode without echo");
    GetConsoleScreenBufferInfo(out, &b0);
    type_keys(in, "abx\bc\r");
    memset(b, 0, sizeof b);
    check(ReadConsoleA(in, b, sizeof b, &n, NULL) && n == 5 && !memcmp(b, "abc\r\n", 5), "ReadConsole without echo");
    GetConsoleScreenBufferInfo(out, &b1);
    check(b0.dwCursorPosition.X == b1.dwCursorPosition.X && b0.dwCursorPosition.Y == b1.dwCursorPosition.Y, "nothing shows");
    type_keys(in, "hello\r");
    check(ReadFile(in, b, 3, &n, NULL) && n == 3 && !memcmp(b, "hel", 3), "the first part of a line");
    check(ReadFile(in, b, sizeof b, &n, NULL) && n == 4 && !memcmp(b, "lo\r\n", 4), "the rest of it");
    check(SetConsoleMode(in, 0), "SetConsoleMode(0)");
    type_keys(in, "q");
    check(ReadConsoleA(in, b, sizeof b, &n, NULL) && n == 1 && b[0] == 'q', "a key without Enter");
    SetConsoleMode(in, mode);
}

static void t_con(void)
{
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    CONSOLE_SCREEN_BUFFER_INFO bi;
    DWORD n, mode;
    COORD at;

    if (GetFileType(out) != FILE_TYPE_CHAR) {
        printf("(CON skipped: output is not a console)\n");
        return;
    }
    check(GetConsoleMode(out, &mode), "GetConsoleMode");
    check(GetConsoleScreenBufferInfo(out, &bi), "GetConsoleScreenBufferInfo");
    check(bi.dwSize.X >= 40 && bi.dwSize.Y >= 20, "screen buffer size");
    check(SetConsoleTextAttribute(out, FOREGROUND_GREEN | FOREGROUND_INTENSITY), "SetConsoleTextAttribute");
    check(WriteConsoleA(out, "green text\r\n", 12, &n, NULL) && n == 12, "WriteConsoleA");
    check(WriteConsoleW(out, L"wide text\r\n", 11, &n, NULL) && n == 11, "WriteConsoleW");
    SetConsoleTextAttribute(out, bi.wAttributes);
    check(GetConsoleScreenBufferInfo(out, &bi), "GetConsoleScreenBufferInfo again");
    at.X = 0;
    at.Y = bi.dwCursorPosition.Y;
    check(SetConsoleCursorPosition(out, at), "SetConsoleCursorPosition");
    check(FillConsoleOutputCharacterA(out, '*', 5, at, &n) && n == 5, "FillConsoleOutputCharacterA");
    check(SetConsoleTitleA("W32TEST"), "SetConsoleTitleA");
    printf("\n");
    t_con_input(out);
}

/* ---- DLL ---- */

static void t_dll(void)
{
    HMODULE h;
    int (WINAPI *add)(int, int);

    check(W32DllAttaches == 1, "W32DLL's DllMain ran once (DLL_PROCESS_ATTACH)");
    check(W32DllAdd(2, 3) == 5, "a call into W32DLL");
    h = GetModuleHandleA(DLLNAME);
    check(h != NULL && h == W32DllSelf(), "GetModuleHandle(W32DLL) is its base");
    h = LoadLibraryA(DLLNAME);
    check(h != NULL && h == W32DllSelf(), "LoadLibrary of a loaded DLL");
    /* Open Watcom exports stdcall names decorated, as Windows' own
       GetProcAddress needs them. */
    add = (int (WINAPI *)(int, int))GetProcAddress(h, DLLADD);
    check(add != NULL && add(4, 5) == 9, "GetProcAddress in W32DLL");
    check(W32DllAttaches == 1, "no second DLL_PROCESS_ATTACH");
    check(FreeLibrary(h), "FreeLibrary");
    check(LoadLibraryA("NOSUCH32.DLL") == NULL && GetLastError() == ERROR_MOD_NOT_FOUND, "LoadLibrary of a missing DLL");
}

struct group {
    const char *name;
    void (*fn)(void);
};

/* MSVC's RTTI as its compiler lays it out, made by hand (Open Watcom's C++
 * has its own): class D : public B1, public B2, private B3. */
typedef struct { void *vft; void *spare; char name[16]; } TypeDesc;
static TypeDesc td_d = { NULL, NULL, ".?AVD@@" }, td_b1 = { NULL, NULL, ".?AVB1@@" },
    td_b2 = { NULL, NULL, ".?AVB2@@" }, td_b2_other = { NULL, NULL, ".?AVB2@@" },
    td_b3 = { NULL, NULL, ".?AVB3@@" }, td_x = { NULL, NULL, ".?AVX@ns@@" };
#ifdef _WIN64
/* On x64 the tables hold offsets in the image: filled in by rtti_init. */
#define TI_NAME "?name@type_info@@QEBAPEBDXZ"
#define TI_EQ "??8type_info@@QEBAHAEBV0@@Z"
#define TI_NE "??9type_info@@QEBAHAEBV0@@Z"
typedef struct { DWORD td, contained; int mdisp, pdisp, vdisp; DWORD attr, h; } BaseDesc;
typedef struct { DWORD sig, attr, count, bases; } Hierarchy;
typedef struct { DWORD sig; int offset, cd; DWORD td, h, self; } Locator;
static BaseDesc bd[4] = { { 0, 3, 0, -1, 0, 0 }, { 0, 0, 0, -1, 0, 0 }, { 0, 0, 16, -1, 0, 0 }, { 0, 0, 32, -1, 0, 1 } };
static DWORD bases_d[4];
static Hierarchy h_d = { 0, 1, 4 };
static Locator col_d0 = { 1, 0 }, col_d8 = { 1, 16 }, col_d16 = { 1, 32 };
static DWORD rva(void *p) { return (DWORD)((char *)p - (char *)GetModuleHandleA(NULL)); }
static void rtti_init(void)
{
    TypeDesc *td[4] = { &td_d, &td_b1, &td_b2, &td_b3 };
    Locator *col[3] = { &col_d0, &col_d8, &col_d16 };
    int i;
    for (i = 0; i < 4; i++) {
        bd[i].td = rva(td[i]);
        bases_d[i] = rva(&bd[i]);
    }
    h_d.bases = rva(bases_d);
    for (i = 0; i < 3; i++) {
        col[i]->td = rva(&td_d);
        col[i]->h = rva(&h_d);
        col[i]->self = rva(col[i]);
    }
}
#else
#define TI_NAME "?name@type_info@@QBEPBDXZ"
#define TI_EQ "??8type_info@@QBEHABV0@@Z"
#define TI_NE "??9type_info@@QBEHABV0@@Z"
#define rtti_init()
typedef struct { void *td; DWORD contained; int mdisp, pdisp, vdisp; DWORD attr; } BaseDesc;
typedef struct { DWORD sig, attr, count; BaseDesc **bases; } Hierarchy;
typedef struct { DWORD sig; int offset, cd; TypeDesc *td; Hierarchy *h; } Locator;
static BaseDesc bd_d = { &td_d, 3, 0, -1, 0, 0 }, bd_b1 = { &td_b1, 0, 0, -1, 0, 0 },
    bd_b2 = { &td_b2, 0, 8, -1, 0, 0 }, bd_b3 = { &td_b3, 0, 16, -1, 0, 1 };
static BaseDesc *bases_d[] = { &bd_d, &bd_b1, &bd_b2, &bd_b3 };
static Hierarchy h_d = { 0, 1, 4, bases_d };
static Locator col_d0 = { 0, 0, 0, &td_d, &h_d }, col_d8 = { 0, 8, 0, &td_d, &h_d }, col_d16 = { 0, 16, 0, &td_d, &h_d };
#endif
static void *vt_d0[] = { &col_d0, NULL }, *vt_d8[] = { &col_d8, NULL }, *vt_d16[] = { &col_d16, NULL };
typedef void *(__cdecl *dyncast_t)(void *, LONG, void *, void *, int);
typedef void *(__cdecl *typeid_t)(void *);
static FARPROC ti_name, ti_eq, ti_ne;
#ifdef _WIN64
#define this0(f, obj) (((const char *(*)(void *))(f))(obj))
#define this1(f, obj, arg) (((int (*)(void *, void *))(f))(obj, arg))
#else
/* thiscall: the object in ECX, the rest on the stack, popped by the callee */
static const char *this0(FARPROC f, void *obj);
#pragma aux this0 = "call eax" parm [eax] [ecx] value [eax] modify [eax ecx edx];
static int this1(FARPROC f, void *obj, void *arg);
#pragma aux this1 = "push ebx" "call eax" parm [eax] [ecx] [ebx] value [eax] modify [eax ecx edx];
#endif

static void t_rtti(void)
{
    struct { void **vp1; int a; void **vp2; int b; void **vp3; int c; } d = { &vt_d0[1], 1, &vt_d8[1], 2, &vt_d16[1], 3 };
    HMODULE crt = LoadLibraryA("msvcrt.dll");
    dyncast_t dc = (dyncast_t)GetProcAddress(crt, "__RTDynamicCast");
    typeid_t tid = (typeid_t)GetProcAddress(crt, "__RTtypeid");
    typeid_t tovoid = (typeid_t)GetProcAddress(crt, "__RTCastToVoid");
    rtti_init();
    ti_name = GetProcAddress(crt, TI_NAME);
    ti_eq = GetProcAddress(crt, TI_EQ);
    ti_ne = GetProcAddress(crt, TI_NE);
    check(dc && tid && tovoid && ti_name && ti_eq && ti_ne, "the RTTI functions are exported");
    if (!(dc && tid && tovoid && ti_name && ti_eq && ti_ne))
        return;
    check(dc(&d.vp2, 0, &td_b2, &td_b1, 0) == &d.vp1, "dynamic_cast across: B2 to B1");
    check(dc(&d.vp2, 0, &td_b2, &td_d, 0) == &d, "dynamic_cast down: B2 to D");
    check(dc(&d, 0, &td_b1, &td_b2_other, 0) == &d.vp2, "dynamic_cast to a type by name (another module's descriptor)");
    check(dc(&d, 0, &td_b1, &td_x, 0) == NULL, "dynamic_cast to a type it does not have: NULL");
    check(dc(&d, 0, &td_b1, &td_b3, 0) == NULL, "dynamic_cast to a private base: NULL");
    check(dc(NULL, 0, &td_b1, &td_d, 0) == NULL, "dynamic_cast of NULL");
    check(tid(&d.vp2) == &td_d, "typeid: the complete class's type_info");
    check(tovoid(&d.vp3) == &d, "dynamic_cast<void *>: the complete object");
    check(strcmp(this0(ti_name, &td_d), "class D") == 0 && strcmp(this0(ti_name, &td_x), "class ns::X") == 0, "type_info::name");
    check(this1(ti_eq, &td_b2, &td_b2_other) && this1(ti_ne, &td_b1, &td_b2) && !this1(ti_ne, &td_b2, &td_b2_other), "type_info::operator== and !=");
}


/* Memory without access, and (64-bit) more than 4 GB of it; WaitOnAddress;
   the end of a named pipe. Newer functions by GetProcAddress: Open Watcom's
   import libraries are older. */
static char *volatile fault_page;
static volatile int faults;
static volatile LONG wait_word;
static BOOL (WINAPI *wait_on)(volatile void *, void *, SIZE_T, DWORD);
static void (WINAPI *wake_all)(void *);

static LONG WINAPI on_fault(EXCEPTION_POINTERS *e)
{
    DWORD old = 0;
    if (e->ExceptionRecord->ExceptionCode != EXCEPTION_ACCESS_VIOLATION
        || (char *)e->ExceptionRecord->ExceptionInformation[1] != fault_page + 8)
        return EXCEPTION_CONTINUE_SEARCH;
    faults++;
    VirtualProtect(fault_page, 0x1000, PAGE_READWRITE, &old);
    return old == PAGE_NOACCESS ? EXCEPTION_CONTINUE_EXECUTION : EXCEPTION_CONTINUE_SEARCH;
}

static DWORD WINAPI waiter(LPVOID arg)
{
    LONG seen = 0;
    (void)arg;
    while (wait_word == 0)
        if (!wait_on(&wait_word, &seen, sizeof seen, 10000))
            return 1;
    return 7;
}

static void t_newer(void)
{
    typedef PVOID (WINAPI *ADDVEH)(ULONG, LONG (WINAPI *)(EXCEPTION_POINTERS *));
    HMODULE k = GetModuleHandleA("kernel32.dll");
    ADDVEH veh = (ADDVEH)GetProcAddress(k, "AddVectoredExceptionHandler");
    MEMORY_BASIC_INFORMATION mbi;
    HANDLE t[3], server, client;
    DWORD old, tid, code = 0, i, n;
    LONG zero = 0;
    char buf[8];
    OVERLAPPED ov;
    char *p = VirtualAlloc(NULL, 0x3000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);

    veh(1, on_fault);
    p[0x1008] = 42;
    p[0x2000] = 9;
    fault_page = p + 0x1000;
    check(VirtualProtect(p + 0x1000, 0x1000, PAGE_NOACCESS, &old) && old == PAGE_READWRITE, "VirtualProtect PAGE_NOACCESS");
    check(VirtualQuery(p + 0x1000, &mbi, sizeof mbi) && mbi.Protect == PAGE_NOACCESS && mbi.State == MEM_COMMIT && mbi.RegionSize == 0x1000,
          "VirtualQuery: no access");
    check(((volatile char *)p)[0x1008] == 42 && faults == 1, "reading it faults, and goes on once it has access again");
    check(((volatile char *)p)[0x1008] == 42 && p[0x2000] == 9 && faults == 1, "no more faults, the next page has none");
    VirtualFree(p, 0, MEM_RELEASE);
    p = VirtualAlloc(NULL, 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    fault_page = p;
    check(p && ((volatile char *)p)[8] == 0 && faults == 2, "VirtualAlloc PAGE_NOACCESS");
    VirtualFree(p, 0, MEM_RELEASE);
#ifdef _WIN64
    p = VirtualAlloc(NULL, (SIZE_T)8 << 30, MEM_RESERVE, PAGE_READWRITE);
    check(p != NULL, "8 GB reserved");
    if (p) {
        char *q = p + ((SIZE_T)5 << 30);
        check(VirtualQuery(p, &mbi, sizeof mbi) && mbi.State == MEM_RESERVE && mbi.RegionSize == (SIZE_T)8 << 30, "VirtualQuery: all of the 8 GB");
        check(VirtualAlloc(q, 0x2000, MEM_COMMIT, PAGE_READWRITE) == q, "two pages in the middle committed");
        q[0x1fff] = 5;
        check(VirtualQuery(q, &mbi, sizeof mbi) && mbi.State == MEM_COMMIT && mbi.RegionSize == 0x2000 && mbi.AllocationBase == p, "VirtualQuery: these");
        fault_page = q;
        check(VirtualProtect(q, 0x1000, PAGE_NOACCESS, &old) && ((volatile char *)q)[8] == 0 && faults == 3, "PAGE_NOACCESS above 4 GB");
        check(VirtualFree(q, 0x2000, MEM_DECOMMIT) && VirtualQuery(q, &mbi, sizeof mbi) && mbi.State == MEM_RESERVE, "decommitted");
        check(!VirtualAlloc(q, 0x10000, MEM_RESERVE, PAGE_READWRITE), "no other reservation there");
        check(VirtualFree(p, 0, MEM_RELEASE) && VirtualQuery(q, &mbi, sizeof mbi) && mbi.State == MEM_FREE, "released");
        check(VirtualAlloc(q, 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) == q && (q[0] = 1) == 1, "reserved at an address above 4 GB");
        VirtualFree(q, 0, MEM_RELEASE);
    }
#endif
    server = CreateNamedPipeA("\\\\.\\pipe\\w32test", PIPE_ACCESS_INBOUND, PIPE_TYPE_BYTE, 1, 512, 512, 0, NULL);
    client = CreateFileA("\\\\.\\pipe\\w32test", GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    check(server != INVALID_HANDLE_VALUE && client != INVALID_HANDLE_VALUE, "a named pipe, opened from both ends");
    check(WriteFile(client, "abc", 3, &n, NULL) && CloseHandle(client), "written to and closed");
    check(ReadFile(server, buf, sizeof buf, &n, NULL) && n == 3, "what is left is read");
    check(!ReadFile(server, buf, sizeof buf, &n, NULL) && GetLastError() == ERROR_BROKEN_PIPE, "then ERROR_BROKEN_PIPE");
    CloseHandle(server);
    /* The same with overlapped I/O: a read waits, ends with its event; one
       that fails at once leaves the event reset. */
    memset(&ov, 0, sizeof ov);
    ov.hEvent = CreateEventA(NULL, TRUE, FALSE, NULL);
    server = CreateNamedPipeA("\\\\.\\pipe\\w32test", PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE, 1, 512, 512, 0, NULL);
    client = CreateFileA("\\\\.\\pipe\\w32test", GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    check(!ReadFile(server, buf, sizeof buf, NULL, &ov) && GetLastError() == ERROR_IO_PENDING, "overlapped read: pending");
    check(WriteFile(client, "abc", 3, &n, NULL) && WaitForSingleObject(ov.hEvent, 5000) == WAIT_OBJECT_0
          && GetOverlappedResult(server, &ov, &n, FALSE) && n == 3, "... ends when something is written");
    CloseHandle(client);
    check(!ReadFile(server, buf, sizeof buf, NULL, &ov) && GetLastError() == ERROR_BROKEN_PIPE, "... fails at the end of the pipe");
    check(WaitForSingleObject(ov.hEvent, 0) == WAIT_TIMEOUT, "... with its event not signalled");
    check(!GetOverlappedResult(server, &ov, &n, FALSE) && GetLastError() == ERROR_BROKEN_PIPE, "GetOverlappedResult: ERROR_BROKEN_PIPE");
    CloseHandle(server);
    CloseHandle(ov.hEvent);
    wait_on = (void *)GetProcAddress(k, "WaitOnAddress");
    wake_all = (void *)GetProcAddress(k, "WakeByAddressAll");
    check(wait_on && wake_all, "WaitOnAddress is there");
    if (!wait_on || !wake_all)
        return;
    wait_word = 1;
    check(wait_on(&wait_word, &zero, 4, INFINITE), "WaitOnAddress: another value, at once");
    wait_word = 0;
    check(!wait_on(&wait_word, &zero, 4, 50) && GetLastError() == ERROR_TIMEOUT, "WaitOnAddress: time out");
    for (i = 0; i < 3; i++)
        t[i] = CreateThread(NULL, 0, waiter, NULL, 0, &tid);
    Sleep(100);
    wait_word = 1;
    wake_all((void *)&wait_word);
    check(WaitForMultipleObjects(3, t, TRUE, 5000) == WAIT_OBJECT_0 && GetExitCodeThread(t[2], &code) && code == 7, "WakeByAddressAll wakes three");
}

static struct group groups[] = {
    { "BASIC", t_basic }, { "FILE", t_file }, { "MEM", t_mem }, { "NEWER", t_newer }, { "THREAD", t_thread },
    { "SEH", t_seh }, { "PROC", t_proc }, { "STR", t_str }, { "TIME", t_time },
    { "CON", t_con }, { "DLL", t_dll }, { "RTTI", t_rtti }, { NULL, NULL }
};

int main(int argc, char **argv)
{
    int i, j;
    setvbuf(stdout, NULL, _IONBF, 0);
    /* W32TEST VERSION: the version as an exit code (PROC's layer check):
       major, minor, service pack, 1 for NT 4's build. */
    if (argc == 2 && _stricmp(argv[1], "VERSION") == 0) {
        OSVERSIONINFOEXA x;
        DWORD v = GetVersion();
        memset(&x, 0, sizeof x);
        x.dwOSVersionInfoSize = sizeof x;
        GetVersionExA((OSVERSIONINFOA *)&x);
        return (int)((v & 0xff) * 1000 + ((v >> 8) & 0xff) * 100 + x.wServicePackMajor * 10
            + (x.dwBuildNumber == 1381 && (v >> 16) == 1381 && strcmp(x.szCSDVersion, "Service Pack 5") == 0));
    }
    /* W32TEST RTLVERSION: RtlGetVersion's, major * 10 + minor. */
    if (argc == 2 && _stricmp(argv[1], "RTLVERSION") == 0) {
        typedef LONG(WINAPI * GETVER)(OSVERSIONINFOW *);
        GETVER get = (GETVER)(void *)GetProcAddress(GetModuleHandleA("ntdll"), "RtlGetVersion");
        OSVERSIONINFOW v = {sizeof v};
        return get && get(&v) == 0 ? (int)(v.dwMajorVersion * 10 + v.dwMinorVersion) : 0;
    }
    for (i = 0; groups[i].name; i++) {
        int run = argc < 2;
        for (j = 1; j < argc; j++)
            if (_stricmp(argv[j], groups[i].name) == 0)
                run = 1;
        if (!run)
            continue;
        group = groups[i].name;
        printf("w32test: %s\n", group);
        groups[i].fn();
    }
    printf("w32test done: %d failure(s) in %d checks\n", failures, checks);
    return failures;
}
