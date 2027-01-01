/* KERN32.EXE and KERN64.EXE: the Vista and later KERNEL32 calls, overlapped
 * named pipes, inherited handles, a heap under load, and the newer calls of
 * NTDLL, CRYPT32, ADVAPI32, WS2_32 and COMCTL32 (what Sublime Text and its
 * Python use, docs/WIN64.md). One line per test; the exit code is 1 when
 * any failed. Started again with "child ..." for the inheritance tests. */
#define _WIN32_WINNT 0x0602
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <commctrl.h>
#include <sddl.h>
#include <wincrypt.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

static int checks, failures;
static void check(int ok, const char *what)
{
    DWORD e = GetLastError();
    checks++;
    failures += !ok;
    if (ok)
        printf("kern32 ok: %s\n", what);
    else
        printf("kern32 FAILED: %s (error %lu)\n", what, e);
    fflush(stdout);
}

/* ---- Condition variables, one-time initialization ---- */

static CONDITION_VARIABLE cv, cv2;
static CRITICAL_SECTION cs;
static SRWLOCK srw = SRWLOCK_INIT;
static int ready, woken;
static DWORD WINAPI sleeper(void *p)
{
    EnterCriticalSection(&cs);
    while (!ready)
        if (!SleepConditionVariableCS(&cv, &cs, 5000))
            break;
    woken += ready;
    LeaveCriticalSection(&cs);
    return 0;
}

static int inits;
static BOOL CALLBACK init_once(PINIT_ONCE o, void *p, void **ctx)
{
    InterlockedIncrement((LONG *)&inits);
    Sleep(20);
    *ctx = (void *)0x1230;
    return TRUE;
}
static INIT_ONCE once = INIT_ONCE_STATIC_INIT;
static DWORD WINAPI initer(void *p)
{
    void *c = 0;
    return InitOnceExecuteOnce(&once, init_once, 0, &c) && c == (void *)0x1230;
}

static void condition(void)
{
    HANDLE t[4];
    DWORD c, all = 1;
    int i;
    InitializeCriticalSection(&cs);
    InitializeConditionVariable(&cv);
    InitializeConditionVariable(&cv2);
    for (i = 0; i < 4; i++)
        t[i] = CreateThread(0, 0, sleeper, 0, 0, 0);
    Sleep(50);
    EnterCriticalSection(&cs);
    ready = 1;
    LeaveCriticalSection(&cs);
    WakeAllConditionVariable(&cv);
    check(WaitForMultipleObjects(4, t, TRUE, 5000) == WAIT_OBJECT_0 && woken == 4, "WakeAllConditionVariable wakes four threads");
    AcquireSRWLockExclusive(&srw);
    SetLastError(0);
    check(!SleepConditionVariableSRW(&cv2, &srw, 20, 0) && GetLastError() == ERROR_TIMEOUT, "SleepConditionVariableSRW times out");
    ReleaseSRWLockExclusive(&srw);
    for (i = 0; i < 4; i++)
        t[i] = CreateThread(0, 0, initer, 0, 0, 0);
    WaitForMultipleObjects(4, t, TRUE, 5000);
    for (i = 0; i < 4; i++) {
        GetExitCodeThread(t[i], &c);
        all &= c;
    }
    check(all && inits == 1, "InitOnceExecuteOnce runs once for four threads");
}

/* ---- Files ---- */

static char dir[MAX_PATH], file[MAX_PATH];

static void files(void)
{
    HANDLE h, d, m;
    DWORD n;
    char a[600], b[600];
    WCHAR w[300];
    FILE_STANDARD_INFO st;
    FILE_DISPOSITION_INFO del = { TRUE };
    GetTempPathA(sizeof dir, dir);
    sprintf(file, "%sKERN%d.TMP", dir, (int)sizeof(void *) * 8);
    h = CreateFileA(file, GENERIC_READ | GENERIC_WRITE | DELETE, 0, 0, CREATE_ALWAYS, 0, 0);
    check(h != INVALID_HANDLE_VALUE && WriteFile(h, "hello", 5, &n, 0), "a file nobody else may open");
    memset(&st, 0xff, sizeof st);
    check(GetFileInformationByHandleEx(h, FileStandardInfo, &st, sizeof st) && st.EndOfFile.QuadPart == 5 && !st.Directory, "GetFileInformationByHandleEx: FileStandardInfo");
    m = CreateFileA(file, FILE_READ_ATTRIBUTES, 0, 0, OPEN_EXISTING, 0, 0);
    check(m != INVALID_HANDLE_VALUE, "... still opens for its attributes");
    CloseHandle(m);
    m = CreateFileA(file, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, 0, OPEN_EXISTING, 0, 0);
    check(m == INVALID_HANDLE_VALUE && GetLastError() == ERROR_SHARING_VIOLATION, "... but not for reading");
    n = GetFinalPathNameByHandleA(h, a, sizeof a, 0);
    sprintf(b, "\\\\?\\%s", file);
    check(n == strlen(b) && !lstrcmpiA(a, b), "GetFinalPathNameByHandleA");
    check(GetFinalPathNameByHandleW(h, w, 3, 0) == strlen(b) + 1, "GetFinalPathNameByHandleW: the room it needs");
    check(GetFileType(h) == FILE_TYPE_DISK, "GetFileType of a file");

    strcpy(a, dir);
    if (strlen(a) > 3)
        a[strlen(a) - 1] = 0;
    d = CreateFileA(a, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, 0, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, 0);
    check(d != INVALID_HANDLE_VALUE && GetFileType(d) == FILE_TYPE_DISK, "GetFileType of a directory");
    memset(&st, 0, sizeof st);
    check(GetFileInformationByHandleEx(d, FileStandardInfo, &st, sizeof st) && st.Directory, "... FileStandardInfo knows it is one");
    {
        static char buf[4096] __attribute__((aligned(8)));
        typedef LONG (NTAPI *query)(HANDLE, HANDLE, void *, void *, void *, void *, ULONG, ULONG, BOOLEAN, void *, BOOLEAN);
        query q = (query)(void *)GetProcAddress(GetModuleHandleA("NTDLL"), "NtQueryDirectoryFile");
        ULONG_PTR io[2];
        WCHAR want[40];
        int found = 0, first = 1;
        MultiByteToWideChar(CP_ACP, 0, strrchr(file, '\\') + 1, -1, want, 40);
        /* FileNamesInformation: next, index, length, name */
        while (q && !found && q(d, 0, 0, 0, io, buf, sizeof buf, 12, FALSE, 0, first) == 0) {
            char *p = buf;
            first = 0;
            for (;;) {
                DWORD len = *(DWORD *)(p + 8);
                found |= len == 2 * lstrlenW(want) && CompareStringOrdinal((WCHAR *)(p + 12), len / 2, want, -1, TRUE) == CSTR_EQUAL;
                if (!*(DWORD *)p)
                    break;
                p += *(DWORD *)p;
            }
        }
        check(found, "NtQueryDirectoryFile lists the file");
    }
    {
        typedef LONG (NTAPI *qproc)(HANDLE, ULONG, void *, ULONG, ULONG *);
        typedef LONG (NTAPI *qsys)(ULONG, void *, ULONG, ULONG *);
        HMODULE nt = GetModuleHandleA("NTDLL");
        qproc qp = (qproc)(void *)GetProcAddress(nt, "ZwQueryInformationProcess");
        qsys qs = (qsys)(void *)GetProcAddress(nt, "ZwQuerySystemInformation");
        ULONG_PTR b[6] = {0};
        ULONG got = 0;
        int self = 0, names = 0;
        char *list;
        check(qp && qp(GetCurrentProcess(), 0, b, sizeof b, &got) == 0 && got == sizeof b && b[1] && b[4] == GetCurrentProcessId() && b[5], "ZwQueryInformationProcess: the PEB, the process's and its parent's id");
        check(qs && qs(5, 0, 0, &got) == (LONG)0xC0000004 && got > 0, "ZwQuerySystemInformation says how much room the processes take");
        list = malloc(got + 65536);
        if (qs && qs(5, list, got + 65536, &got) == 0) {
            char *p = list;
            for (;;) {
                /* ImageName at 56, then the priority and the two ids */
                USHORT len = *(USHORT *)(p + 56);
                WCHAR *name = *(WCHAR **)(p + 56 + sizeof(void *));
                ULONG_PTR *id = (ULONG_PTR *)(p + (sizeof(void *) == 8 ? 80 : 68));
                if (id[0] == GetCurrentProcessId())
                    self = id[1] == b[5] && *(ULONG *)(p + 4) >= 1 && len >= 10 && !wcsnicmp(name, L"KERN", 4);
                names += len != 0;
                if (!*(ULONG *)p)
                    break;
                p += *(ULONG *)p;
            }
        }
        check(self && names > 1, "... and lists them with their names and parents");
        free(list);
    }
    CloseHandle(d);
    check(SetFileInformationByHandle(h, FileDispositionInfo, &del, sizeof del), "SetFileInformationByHandle: delete at close");
    CloseHandle(h);
    check(GetFileAttributesA(file) == INVALID_FILE_ATTRIBUTES, "... the file is gone");
    h = CreateFileA(file, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0, CREATE_ALWAYS, FILE_FLAG_DELETE_ON_CLOSE, 0);
    DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &m, 0, FALSE, DUPLICATE_SAME_ACCESS);
    CloseHandle(h);
    check(GetFileAttributesA(file) != INVALID_FILE_ATTRIBUTES, "FILE_FLAG_DELETE_ON_CLOSE: there while a duplicate is open");
    CloseHandle(m);
    check(GetFileAttributesA(file) == INVALID_FILE_ATTRIBUTES, "... then gone");
}

/* ---- Overlapped named pipes ---- */

static void pipes(void)
{
    HANDLE s, c, port;
    OVERLAPPED o, r, *po;
    DWORD n;
    ULONG_PTR key;
    ULONG pid = 0;
    char name[64], buf[64];
    sprintf(name, "\\\\.\\pipe\\kern32.%lu", GetCurrentProcessId());
    s = CreateNamedPipeA(name, PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE | PIPE_WAIT, 1, 4096, 4096, 0, 0);
    check(s != INVALID_HANDLE_VALUE, "an overlapped named pipe");
    memset(&o, 0, sizeof o);
    memset(&r, 0, sizeof r);
    o.hEvent = CreateEventA(0, TRUE, FALSE, 0);
    r.hEvent = CreateEventA(0, TRUE, FALSE, 0);
    check(!ConnectNamedPipe(s, &o) && GetLastError() == ERROR_IO_PENDING, "ConnectNamedPipe is pending");
    check(WaitForSingleObject(o.hEvent, 50) == WAIT_TIMEOUT, "... until somebody opens it");
    check(!GetOverlappedResult(s, &o, &n, FALSE) && GetLastError() == ERROR_IO_INCOMPLETE, "... GetOverlappedResult: incomplete");
    c = CreateFileA(name, GENERIC_READ | GENERIC_WRITE, 0, 0, OPEN_EXISTING, 0, 0);
    check(c != INVALID_HANDLE_VALUE && WaitForSingleObject(o.hEvent, 5000) == WAIT_OBJECT_0 && GetOverlappedResult(s, &o, &n, FALSE), "... then done");
    check(GetNamedPipeClientProcessId(s, &pid) && pid == GetCurrentProcessId(), "GetNamedPipeClientProcessId");
    pid = 0;
    check(GetNamedPipeServerProcessId(c, &pid) && pid == GetCurrentProcessId(), "GetNamedPipeServerProcessId");

    check(!ReadFile(s, buf, sizeof buf, 0, &r) && GetLastError() == ERROR_IO_PENDING, "a read is pending");
    WriteFile(c, "hello", 5, &n, 0);
    check(GetOverlappedResult(s, &r, &n, TRUE) && n == 5 && !memcmp(buf, "hello", 5), "... and gets what is written");
    ResetEvent(o.hEvent);
    n = 0;
    check((WriteFile(s, "answer", 6, 0, &o) || GetLastError() == ERROR_IO_PENDING) && GetOverlappedResult(s, &o, &n, TRUE) && n == 6, "an overlapped write");
    check(ReadFile(c, buf, sizeof buf, &n, 0) && n == 6 && !memcmp(buf, "answer", 6), "... arrives");

    {
        /* A child that has the same end (Cygwin's fork) must not take the
           news of what comes away from this process. */
        STARTUPINFOA si = { sizeof si };
        PROCESS_INFORMATION pi;
        char me[MAX_PATH], cmd[2 * MAX_PATH];
        GetModuleFileNameA(0, me, sizeof me);
        sprintf(cmd, "\"%s\" child hold", me);
        SetHandleInformation(s, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
        ResetEvent(r.hEvent);
        ReadFile(s, buf, sizeof buf, 0, &r);
        check(CreateProcessA(me, cmd, 0, 0, TRUE, 0, 0, 0, &si, &pi), "a child with the overlapped pipe");
        Sleep(1000);
        WriteFile(c, "both", 4, &n, 0);
        check(WaitForSingleObject(r.hEvent, 1000) == WAIT_OBJECT_0 && GetOverlappedResult(s, &r, &n, FALSE) && n == 4, "... the read pending here ends");
        SetHandleInformation(s, HANDLE_FLAG_INHERIT, 0);
        WaitForSingleObject(pi.hProcess, 10000);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }

    ResetEvent(r.hEvent);
    check(!ReadFile(s, buf, sizeof buf, 0, &r) && GetLastError() == ERROR_IO_PENDING, "another read is pending");
    check(CancelIoEx(s, &r), "CancelIoEx");
    check(!GetOverlappedResult(s, &r, &n, TRUE) && GetLastError() == ERROR_OPERATION_ABORTED, "... the read is aborted");
    check(!CancelIoEx(s, &r) && GetLastError() == ERROR_NOT_FOUND, "... and there is nothing more to cancel");

    port = CreateIoCompletionPort(s, 0, 77, 0);
    r.hEvent = 0;
    ReadFile(s, buf, sizeof buf, 0, &r);
    WriteFile(c, "port", 4, &n, 0);
    n = 0;
    check(GetQueuedCompletionStatus(port, &n, &key, &po, 5000) && n == 4 && key == 77 && po == &r, "a read ends at a completion port");
    ReadFile(s, buf, sizeof buf, 0, &r);
    CloseHandle(c);
    check(!GetQueuedCompletionStatus(port, &n, &key, &po, 5000) && po == &r && GetLastError() == ERROR_BROKEN_PIPE, "the other end closed: ERROR_BROKEN_PIPE");
    CloseHandle(s);
    CloseHandle(port);
}

/* ---- Handles a child process inherits ---- */

static DWORD run(const char *args, BOOL inherit)
{
    STARTUPINFOA si = { sizeof si };
    PROCESS_INFORMATION pi;
    char me[MAX_PATH], cmd[2 * MAX_PATH];
    DWORD code = 999;
    GetModuleFileNameA(0, me, sizeof me);
    sprintf(cmd, "\"%s\" child %s", me, args);
    if (!CreateProcessA(me, cmd, 0, 0, inherit, 0, 0, 0, &si, &pi))
        return 998;
    WaitForSingleObject(pi.hProcess, 15000);
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return code;
}

static void inherit(void)
{
    SECURITY_ATTRIBUTES sa = { sizeof sa, 0, TRUE };
    HANDLE e = CreateEventA(&sa, TRUE, FALSE, 0), no = CreateEventA(0, TRUE, FALSE, 0);
    HANDLE m = CreateFileMappingA(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, 4096, 0);
    char *p = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0), args[80];
    DWORD f = 0, r;
    strcpy(p, "from the parent");
    sprintf(args, "%lu %lu %lu", (DWORD)(ULONG_PTR)e, (DWORD)(ULONG_PTR)m, (DWORD)(ULONG_PTR)no);
    r = run(args, TRUE);
    check(r == 7, "a child gets the event and the mapping, not the other event");
    if (r != 7)
        printf("kern32 (the child's code: %lu)\n", r);
    check(WaitForSingleObject(e, 0) == WAIT_OBJECT_0, "... the child set the event");
    check(!strcmp(p, "from the child"), "... and wrote to the memory");
    check(GetHandleInformation(e, &f) && f & HANDLE_FLAG_INHERIT, "GetHandleInformation: inherited");
    ResetEvent(e);
    check(SetHandleInformation(e, HANDLE_FLAG_INHERIT, 0) && GetHandleInformation(e, &f) && !(f & HANDLE_FLAG_INHERIT), "SetHandleInformation takes it back");
}

static int child(char **v)
{
    HANDLE e = (HANDLE)(ULONG_PTR)strtoul(v[0], 0, 10), m = (HANDLE)(ULONG_PTR)strtoul(v[1], 0, 10), no = (HANDLE)(ULONG_PTR)strtoul(v[2], 0, 10);
    char *p = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
    int r = SetEvent(e) ? 1 : 0;
    if (p && !strcmp(p, "from the parent")) {
        strcpy(p, "from the child");
        r |= 2;
    }
    if (!SetEvent(no))
        r |= 4;
    return r;
}

/* ---- Memory that processes share, what VirtualQuery tells of a program
 * (what Chromium's processes need, docs/WIN64.md) ---- */

typedef LONG (WINAPI *NTQO)(HANDLE, int, void *, ULONG, ULONG *);
typedef LONG (WINAPI *NTQS)(HANDLE, int, void *, ULONG, ULONG *);

static DWORD granted(HANDLE h)
{
    DWORD v[14] = { 0 };
    NTQO q = (NTQO)(void *)GetProcAddress(GetModuleHandleA("NTDLL"), "NtQueryObject");
    return q && q(h, 0, v, sizeof v, 0) == 0 ? v[1] : 0;
}

/* The child: maps the parent's file by its name. */
static int other_view(void)
{
    char name[MAX_PATH] = "";
    HANDLE f, m;
    volatile LONG *p;
    int r = 0, i;
    GetEnvironmentVariableA("KSFILE", name, sizeof name);
    f = CreateFileA(name, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0, OPEN_EXISTING, 0, 0);
    m = CreateFileMappingA(f, 0, PAGE_READWRITE, 0, 0, 0);
    p = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
    if (!p)
        return 100;
    if (p[0] == 0x1234)
        r |= 1;
    p[1] = 0x5678;
    InterlockedIncrement((LONG *)&p[2]);
    /* The parent answers in the memory alone. */
    for (i = 0; i < 1000 && p[3] != 77; i++)
        Sleep(10);
    if (p[3] == 77)
        r |= 2;
    return r;
}

static DWORD WINAPI answer(void *arg)
{
    volatile LONG *p = arg;
    int i;
    for (i = 0; i < 1500 && p[2] != 1; i++)
        Sleep(10);
    p[3] = 77;
    return p[2] == 1;
}

static const int constant[2048] = { 1 };
static int variable[2048] = { 1 };

static void shared(void)
{
    char dir[MAX_PATH], name[MAX_PATH];
    HANDLE f, g, m, t, s;
    volatile LONG *p, *q;
    LONG v[1024];
    DWORD n, r, code = 0;
    MEMORY_BASIC_INFORMATION b;
    char *me = (char *)GetModuleHandleA(0);
    struct { LONG now, max; } sem = { 0 };
    NTQS qs = (NTQS)(void *)GetProcAddress(GetModuleHandleA("NTDLL"), "NtQuerySemaphore");

    GetTempPathA(sizeof dir, dir);
    GetTempFileNameA(dir, "ksh", 0, name);
    f = CreateFileA(name, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0, CREATE_ALWAYS, 0, 0);
    g = CreateFileA(name, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0, OPEN_EXISTING, 0, 0);
    check((granted(f) & 0x120116) == 0x120116 && granted(g) == 0x120089, "NtQueryObject: the access of files to write and to read");
    m = CreateFileMappingA(f, 0, PAGE_READWRITE, 0, 65536, 0);
    p = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
    p[0] = 0x1234;
    /* (32-bit programs' views of a file are copies: mapping.rs.) */
    if (sizeof(void *) == 4)
        goto copies;
    SetEnvironmentVariableA("KSFILE", name);
    t = CreateThread(0, 0, answer, (void *)p, 0, 0);
    r = run("view", FALSE);
    WaitForSingleObject(t, 20000);
    GetExitCodeThread(t, &code);
    CloseHandle(t);
    check(r == 3, "another process's view of a file has what this one wrote, and what it writes later");
    if (r != 3)
        printf("kern32 (the child's code: %lu)\n", r);
    check(code == 1 && p[1] == 0x5678, "... and this one has what that wrote");
    n = 0;
    check(ReadFile(g, v, sizeof v, &n, 0) && n == sizeof v && v[0] == 0x1234 && v[1] == 0x5678 && v[3] == 77, "... and so does ReadFile");
    v[0] = 99;
    SetFilePointer(f, 8192, 0, FILE_BEGIN);
    check(WriteFile(f, v, 4, &n, 0) && p[2048] == 99, "... and WriteFile writes to the view");
copies:
    UnmapViewOfFile((void *)p);
    CloseHandle(m);
    CloseHandle(g);
    CloseHandle(f);
    DeleteFileA(name);

    m = CreateFileMappingA(INVALID_HANDLE_VALUE, 0, PAGE_READWRITE, 0, 65536, 0);
    p = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
    q = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
    p[5] = 41;
    check(q && q[5] == 41, "two views of the same memory");
    if (sizeof(void *) == 8)
        check(p != q, "... have addresses of their own");
    UnmapViewOfFile((void *)p);
    check(q[5] == 41, "... and one stays when the other goes");
    {
        BITMAPINFO bi = { { sizeof(BITMAPINFOHEADER), 16, -16, 1, 32, BI_RGB } };
        DWORD *bits = 0;
        HBITMAP h = CreateDIBSection(0, &bi, DIB_RGB_COLORS, (void **)&bits, m, 4096);
        HDC dc = CreateCompatibleDC(0);
        if (h && bits)
            bits[17] = 0x00336699;
        check(h && q[1024 + 17] == 0x00336699, "CreateDIBSection: a bitmap's bits in shared memory");
        SelectObject(dc, h);
        check(GetPixel(dc, 1, 1) == RGB(0x33, 0x66, 0x99), "... are the bitmap's");
        DeleteDC(dc);
        DeleteObject(h);
        check(q[1024 + 17] == 0x00336699, "... and stay when it goes");
    }
    UnmapViewOfFile((void *)q);
    CloseHandle(m);

    memset(&b, 0, sizeof b);
    VirtualQuery(&constant[1024], &b, sizeof b);
    check(b.AllocationBase == me && b.Type == MEM_IMAGE && b.Protect == PAGE_READONLY, "VirtualQuery: a program's constants");
    VirtualQuery(&variable[1024], &b, sizeof b);
    check(b.AllocationBase == me && (b.Protect == PAGE_READWRITE || b.Protect == PAGE_WRITECOPY), "... its variables");
    VirtualQuery((void *)(ULONG_PTR)shared, &b, sizeof b);
    check(b.AllocationBase == me && b.Protect == PAGE_EXECUTE_READ, "... its code");

    s = CreateSemaphoreA(0, 3, 9, 0);
    check(qs && qs(s, 0, &sem, sizeof sem, 0) == 0 && sem.now == 3 && sem.max == 9, "NtQuerySemaphore");
    CloseHandle(s);
    SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS);
    r = run("break", FALSE);
    /* (Windows: 0x80000003; here every such end is an access violation's.) */
    check(r >= 0x80000000, "a breakpoint nobody handles ends the program");
}

/* ---- The heap ---- */

static volatile LONG spoiled;
static DWORD WINAPI churn(void *arg)
{
    enum { N = 3000 };
    static unsigned char *all[4][N];
    unsigned char **b = all[(int)(ULONG_PTR)arg];
    static unsigned sizes[4][N];
    unsigned *len = sizes[(int)(ULONG_PTR)arg], x = 12345 + (unsigned)(ULONG_PTR)arg, i, k;
    HANDLE h = GetProcessHeap();
    for (k = 0; k < 60000; k++) {
        x = x * 1103515245 + 12345;
        i = (x >> 8) % N;
        if (b[i]) {
            if (b[i][0] != (unsigned char)i || b[i][len[i] - 1] != (unsigned char)i || HeapSize(h, 0, b[i]) != len[i])
                InterlockedIncrement(&spoiled);
            if (x & 0x40000000) {
                unsigned n = 1 + (x >> 4) % 900;
                unsigned char *q = HeapReAlloc(h, 0, b[i], n);
                if (!q || q[0] != (unsigned char)i)
                    InterlockedIncrement(&spoiled);
                b[i] = q;
                len[i] = n;
                q[n - 1] = q[0] = (unsigned char)i;
                continue;
            }
            HeapFree(h, 0, b[i]);
            b[i] = 0;
        } else {
            len[i] = k % 50 ? 1 + (x >> 4) % 700 : 1 + (x >> 4) % 70000;
            b[i] = HeapAlloc(h, 0, len[i]);
            if (!b[i]) {
                InterlockedIncrement(&spoiled);
                continue;
            }
            b[i][0] = b[i][len[i] - 1] = (unsigned char)i;
        }
    }
    for (i = 0; i < N; i++)
        if (b[i])
            HeapFree(h, 0, b[i]);
    return 0;
}

static void heap(void)
{
    HANDLE t[4];
    DWORD start = GetTickCount();
    ULONG_PTR i;
    for (i = 0; i < 4; i++)
        t[i] = CreateThread(0, 0, churn, (void *)i, 0, 0);
    check(WaitForMultipleObjects(4, t, TRUE, 600000) == WAIT_OBJECT_0 && !spoiled, "the heap: four threads, 240000 calls");
    printf("kern32 (%lu ms)\n", GetTickCount() - start);
}

/* ---- Sockets, certificates, security, the C runtime ---- */

static void others(void)
{
    WSADATA wd;
    SOCKET s;
    struct in6_addr a6;
    struct in_addr a4;
    char t[80];
    DWORD n = 0;
    WSAStartup(0x202, &wd);
    s = socket(AF_INET, SOCK_STREAM, 0);
    check(SetHandleInformation((HANDLE)s, HANDLE_FLAG_INHERIT, 0), "SetHandleInformation takes a socket");
    closesocket(s);
    check(!SetHandleInformation((HANDLE)(ULONG_PTR)0x7ffe1234, HANDLE_FLAG_INHERIT, 0) && GetLastError() == ERROR_INVALID_HANDLE, "... but not just any number");
    check(inet_pton(AF_INET, "10.1.2.3", &a4) == 1 && a4.s_addr == 0x0302010a, "inet_pton");
    check(inet_pton(AF_INET, "10.1.2", &a4) == 0, "... refuses three parts");
    check(inet_pton(AF_INET6, "fe80::1:2", &a6) == 1 && inet_ntop(AF_INET6, &a6, t, sizeof t) && !strcmp(t, "fe80::1:2"), "inet_ntop");

    PSECURITY_DESCRIPTOR sd = 0;
    check(ConvertStringSecurityDescriptorToSecurityDescriptorA("D:P(A;OICI;FA;;;OW)", SDDL_REVISION_1, &sd, 0), "SDDL: the owner's rights (OW)");
    LocalFree(sd);

    {
        HCERTSTORE all = CertOpenStore(CERT_STORE_PROV_COLLECTION, 0, 0, 0, 0);
        HCERTSTORE u = CertOpenStore(CERT_STORE_PROV_SYSTEM_A, 0, 0, CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_READONLY_FLAG, "ROOT");
        HCERTSTORE l = CertOpenStore(CERT_STORE_PROV_SYSTEM_A, 0, 0, CERT_SYSTEM_STORE_LOCAL_MACHINE | CERT_STORE_READONLY_FLAG, "ROOT");
        PCCERT_CONTEXT c = 0;
        int count = 0, usage = 1;
        CertAddStoreToCollection(all, u, 0, 0);
        CertAddStoreToCollection(all, l, 0, 0);
        while (count < 5000 && (c = CertEnumCertificatesInStore(all, c)) != 0) {
            char b[2000];
            DWORD cb = sizeof b;
            count++;
            if (!CertGetEnhancedKeyUsage(c, 0, (CERT_ENHKEY_USAGE *)b, &cb) && GetLastError() != (DWORD)CRYPT_E_NOT_FOUND)
                usage = 0;
        }
        check(count > 0 && count < 5000, "a collection of two stores comes to an end");
        check(usage, "CertGetEnhancedKeyUsage");
    }

    {
        typedef HRESULT (WINAPI *combine)(WCHAR *, size_t, const WCHAR *, const WCHAR *, ULONG);
        HMODULE m = LoadLibraryA("api-ms-win-core-path-l1-1-0.dll");
        combine f = (combine)(void *)GetProcAddress(m, "PathCchCombineEx");
        WCHAR w[MAX_PATH];
        check(f && f(w, MAX_PATH, L"C:\\ONE\\TWO", L"..\\THREE", 0) == S_OK && !lstrcmpW(w, L"C:\\ONE\\THREE"), "PathCchCombineEx");
    }
    {
        /* (The DLL's, not the compiler's own.) */
        HMODULE m = LoadLibraryA("ucrtbase.dll");
        double (*f)(double) = (double (*)(double))(void *)GetProcAddress(m, "erf");
        double (*g)(double, double, double) = (double (*)(double, double, double))(void *)GetProcAddress(m, "fma");
        double (*h)(double, double) = (double (*)(double, double))(void *)GetProcAddress(m, "nextafter");
        check(f && fabs(f(0.5) - 0.5204998778130465) < 1e-14 && f(-7) == -1, "erf");
        check(g && g(1 + ldexp(1, -30), 1 - ldexp(1, -30), -1) == -ldexp(1, -60), "fma rounds once");
        check(h && h(1, 2) == 1 + ldexp(1, -52) && h(1, 0) == 1 - ldexp(1, -53), "nextafter");
    }
    (void)n;
}

/* ---- A task dialog ---- */

static int created;
static HRESULT CALLBACK task(HWND h, UINT m, WPARAM w, LPARAM l, LONG_PTR data)
{
    if (m == TDN_CREATED) {
        created = data == 0x1234 && IsWindow(h);
        PostMessageW(h, TDM_CLICK_BUTTON, 101, 0);
    }
    return S_OK;
}

static void dialog(void)
{
    typedef HRESULT (WINAPI *indirect)(const TASKDIALOGCONFIG *, int *, int *, BOOL *);
    TASKDIALOG_BUTTON b[] = { { 100, L"&First" }, { 101, L"&Second" } };
    TASKDIALOGCONFIG c = { sizeof c };
    int id = 0;
    BOOL v = TRUE;
    indirect f = (indirect)(void *)GetProcAddress(LoadLibraryA("COMCTL32"), "TaskDialogIndirect");
    c.pszWindowTitle = L"KERN32";
    c.pszMainInstruction = L"Which one?";
    c.pszContent = L"The test answers by itself.";
    c.pszVerificationText = L"Not again";
    c.cButtons = 2;
    c.pButtons = b;
    c.dwCommonButtons = TDCBF_CANCEL_BUTTON;
    c.pfCallback = task;
    c.lpCallbackData = 0x1234;
    HRESULT r = f ? f(&c, &id, 0, &v) : E_NOTIMPL;
    check(r == S_OK && created && id == 101 && !v, "TaskDialogIndirect");
    if (id != 101)
        printf("kern32 (%lx, created %d, button %d, verification %d)\n", r, created, id, v);
}

/* ---- What changes in a directory ---- */

/* The changes in a buffer as "+name -name *name <name >name ", in capitals. */
static const char *changes(const void *p, DWORD n)
{
    static char s[2000];
    static const char sign[] = "?+-*<>";
    s[0] = 0;
    for (const char *b = p; n; ) {
        const FILE_NOTIFY_INFORMATION *i = (const void *)b;
        char name[200];
        int l = WideCharToMultiByte(CP_ACP, 0, i->FileName, i->FileNameLength / 2, name, sizeof name - 1, 0, 0);
        name[l] = 0;
        if (strlen(s) + l + 3 < sizeof s)
            sprintf(s + strlen(s), "%c%s ", sign[i->Action > 5 ? 0 : i->Action], CharUpperA(name));
        if (!i->NextEntryOffset)
            break;
        b += i->NextEntryOffset;
    }
    return s;
}

static void put(const char *name, const char *text)
{
    DWORD n;
    HANDLE h = CreateFileA(name, GENERIC_WRITE, 0, 0, OPEN_ALWAYS, 0, 0);
    SetFilePointer(h, 0, 0, FILE_END);
    WriteFile(h, text, strlen(text), &n, 0);
    CloseHandle(h);
}

static DWORD routine_error = 99, routine_bytes;
static OVERLAPPED *routine_ov;
static void CALLBACK routine(DWORD e, DWORD n, OVERLAPPED *o)
{
    routine_error = e;
    routine_bytes = n;
    routine_ov = o;
}

static DWORD WINAPI later(void *p)
{
    Sleep(300);
    put(p, "later");
    return 0;
}

#define WATCH (FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE)

/* Collect the changes until `want` is among them or nothing comes for 3 s. */
static int collect(HANDLE d, OVERLAPPED *o, BOOL sub, const char *want)
{
    static DWORD buf[1024];
    static char all[4000];
    all[0] = 0;
    for (;;) {
        DWORD n = 0;
        if (!ReadDirectoryChangesW(d, buf, sizeof buf, sub, WATCH, 0, o, 0))
            break;
        if (WaitForSingleObject(o->hEvent, 3000)) {
            CancelIo(d);
            GetOverlappedResult(d, o, &n, TRUE);
            break;
        }
        if (!GetOverlappedResult(d, o, &n, FALSE))
            break;
        if (strlen(all) + 2000 < sizeof all)
            strcat(all, changes(buf, n));
        if (strstr(all, want))
            return 1;
    }
    printf("kern32 (wanted \"%s\", got \"%s\")\n", want, all);
    return 0;
}

static HANDLE opendir(const char *p)
{
    return CreateFileA(p, FILE_LIST_DIRECTORY, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0, OPEN_EXISTING,
                       FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED, 0);
}

static void watch(void)
{
    static DWORD buf[1024];
    char base[300], in[300], a[340], b[340], c[340];
    OVERLAPPED o = { 0 }, *po;
    DWORD n;
    ULONG_PTR key;
    HANDLE d, port, t;
    sprintf(base, "%sKW%d", dir, (int)sizeof(void *) * 8);
    sprintf(in, "%s\\IN", base);
    sprintf(a, "%s\\A.TXT", base);
    sprintf(b, "%s\\B.TXT", base);
    sprintf(c, "%s\\C.TXT", in);
    DeleteFileA(a), DeleteFileA(b), DeleteFileA(c), RemoveDirectoryA(in), RemoveDirectoryA(base);
    CreateDirectoryA(base, 0);
    o.hEvent = CreateEventA(0, TRUE, FALSE, 0);
    d = opendir(base);
    check(ReadDirectoryChangesW(d, buf, sizeof buf, TRUE, WATCH, 0, &o, 0), "ReadDirectoryChangesW waits for changes");
    check(!GetOverlappedResult(d, &o, &n, FALSE) && GetLastError() == ERROR_IO_INCOMPLETE, "... and none came yet");
    CancelIo(d);
    check(!GetOverlappedResult(d, &o, &n, TRUE) && GetLastError() == ERROR_OPERATION_ABORTED, "... until CancelIo");
    put(a, "one");
    check(collect(d, &o, TRUE, "+A.TXT *A.TXT "), "... a new file, written");
    put(a, "two");
    check(collect(d, &o, TRUE, "*A.TXT "), "... a file written again");
    MoveFileA(a, b);
    check(collect(d, &o, TRUE, "<A.TXT >B.TXT "), "... another name");
    CreateDirectoryA(in, 0);
    check(collect(d, &o, TRUE, "+IN "), "... a new directory");
    MoveFileA(b, c);
    check(collect(d, &o, TRUE, "-B.TXT +IN\\C.TXT "), "... a move to another directory");
    SetEnvironmentVariableA("KWFILE", c);
    check(run("write", FALSE) == 7 && collect(d, &o, TRUE, "*IN\\C.TXT "), "... what another program writes");
    DeleteFileA(c);
    check(collect(d, &o, TRUE, "-IN\\C.TXT "), "... a file deleted");
    CloseHandle(d);

    d = opendir(base);
    ReadDirectoryChangesW(d, buf, sizeof buf, FALSE, WATCH, 0, &o, 0);
    put(c, "below");
    put(b, "here");
    n = 0;
    WaitForSingleObject(o.hEvent, 3000);
    GetOverlappedResult(d, &o, &n, FALSE);
    check(!strncmp(changes(buf, n), "+B.TXT ", 7), "... without the directories below");
    CloseHandle(d);

    d = opendir(base);
    ReadDirectoryChangesW(d, buf, 16, TRUE, WATCH, 0, &o, 0);
    put(b, "more");
    n = 99;
    check(!WaitForSingleObject(o.hEvent, 3000) && GetOverlappedResult(d, &o, &n, FALSE) && n == 0, "... no room: 0 bytes");
    CloseHandle(d);

    d = opendir(base);
    o.hEvent = (HANDLE)0x5678;
    ReadDirectoryChangesW(d, buf, sizeof buf, TRUE, WATCH, 0, &o, routine);
    put(b, "more");
    SleepEx(3000, TRUE);
    check(!routine_error && routine_ov == &o && o.hEvent == (HANDLE)0x5678 && !strcmp(changes(buf, routine_bytes), "*B.TXT "), "... with a completion routine");
    ReadDirectoryChangesW(d, buf, sizeof buf, TRUE, WATCH, 0, &o, routine);
    CloseHandle(d);
    SleepEx(3000, TRUE);
    check(routine_error == ERROR_OPERATION_ABORTED, "... ended by CloseHandle");

    d = opendir(base);
    o.hEvent = 0;
    port = CreateIoCompletionPort(d, 0, 0x77, 0);
    ReadDirectoryChangesW(d, buf, sizeof buf, TRUE, WATCH, 0, &o, 0);
    DeleteFileA(b);
    n = key = 0, po = 0;
    check(GetQueuedCompletionStatus(port, &n, &key, &po, 3000) && key == 0x77 && po == &o && !strcmp(changes(buf, n), "-B.TXT "), "... to a completion port");
    CloseHandle(d);
    CloseHandle(port);

    d = CreateFileA(base, FILE_LIST_DIRECTORY, FILE_SHARE_READ | FILE_SHARE_WRITE, 0, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, 0);
    t = CreateThread(0, 0, later, a, 0, &n);
    n = 0;
    check(ReadDirectoryChangesW(d, buf, sizeof buf, TRUE, WATCH, &n, 0, 0) && !strncmp(changes(buf, n), "+A.TXT ", 7), "... without an OVERLAPPED");
    WaitForSingleObject(t, 5000);
    CloseHandle(t);
    CloseHandle(d);
    d = CreateFileA(a, GENERIC_READ, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0);
    check(!ReadDirectoryChangesW(d, buf, sizeof buf, TRUE, WATCH, &n, 0, 0), "... of a file: refused");
    CloseHandle(d);
    DeleteFileA(a), DeleteFileA(c), RemoveDirectoryA(in);
    check(RemoveDirectoryA(base), "... and the directory goes");
}

/* Writing at the end: FILE_APPEND_DATA alone, and the offset of all ones. */
static void append(void)
{
    char p[MAX_PATH], b[32] = "";
    DWORD n = 0;
    GetTempPathA(sizeof p - 16, p);
    lstrcatA(p, "append.tmp");
    put(p, "one ");
    HANDLE h = CreateFileA(p, FILE_APPEND_DATA | SYNCHRONIZE, FILE_SHARE_READ, 0, OPEN_ALWAYS, 0, 0);
    check(h != INVALID_HANDLE_VALUE, "a file open for appending only");
    check(WriteFile(h, "two ", 4, &n, 0) && n == 4, "... written");
    SetFilePointer(h, 0, 0, FILE_BEGIN);
    WriteFile(h, "three ", 6, &n, 0);
    CloseHandle(h);
    h = CreateFileA(p, GENERIC_WRITE | GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0);
    OVERLAPPED o = { 0 };
    o.Offset = o.OffsetHigh = 0xffffffff;
    WriteFile(h, "four", 4, &n, &o);
    SetFilePointer(h, 0, 0, FILE_BEGIN);
    ReadFile(h, b, sizeof b - 1, &n, 0);
    CloseHandle(h);
    check(!strcmp(b, "one two three four"), "... each at the end, as with the offset -1");
    DeleteFileA(p);
}

/* Structures and data that a program has high up (above 4 GB in a 64-bit
 * program, whose large blocks are there). */
static void high(void)
{
    char p[MAX_PATH], me[MAX_PATH];
    char *mem = VirtualAlloc(0, 64 << 20, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    OVERLAPPED *o = (OVERLAPPED *)(mem + (32 << 20));
    char *b = mem + (33 << 20);
    DWORD n = 0;
#ifdef _WIN64
    check((ULONG_PTR)o >> 32, "a large block is above 4 GB");
#endif
    GetTempPathA(sizeof p - 16, p);
    lstrcatA(p, "high.tmp");
    HANDLE h = CreateFileA(p, GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    WriteFile(h, "0123456789", 10, &n, 0);
    o->Offset = 4;
    memcpy(b, "abc", 3);
    check(WriteFile(h, b, 3, &n, o) && n == 3, "WriteFile with an OVERLAPPED there, of an ordinary file");
    o->Offset = 2;
    check(ReadFile(h, b + 100, 6, &n, o) && n == 6 && !memcmp(b + 100, "23abc7", 6), "... and ReadFile");
    CloseHandle(h);

    BITMAPINFO *bi = (BITMAPINFO *)(mem + (34 << 20));
    bi->bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bi->bmiHeader.biWidth = bi->bmiHeader.biHeight = 8;
    bi->bmiHeader.biPlanes = 1;
    bi->bmiHeader.biBitCount = 32;
    DWORD *px = (DWORD *)((char *)bi + sizeof(BITMAPINFOHEADER));
    for (int i = 0; i < 64; i++)
        px[i] = 0x00336699;
    LOGBRUSH lb = { BS_DIBPATTERNPT, DIB_RGB_COLORS, (ULONG_PTR)bi };
    HBRUSH br = CreateBrushIndirect(&lb);
    HDC screen = GetDC(0), dc = CreateCompatibleDC(screen);
    HBITMAP bm = CreateCompatibleBitmap(screen, 16, 16);
    RECT r = { 0, 0, 16, 16 };
    SelectObject(dc, bm);
    FillRect(dc, &r, br);
    check(br && GetPixel(dc, 9, 9) == RGB(0x33, 0x66, 0x99), "CreateBrushIndirect of a bitmap there");
    DeleteDC(dc), DeleteObject(bm), DeleteObject(br), ReleaseDC(0, screen);

    GetModuleFileNameA(0, me, sizeof me);
    CopyFileA(me, p, FALSE);
    h = BeginUpdateResourceA(p, FALSE);
    strcpy(b, "high data");
    check(h && UpdateResourceA(h, (char *)RT_RCDATA, (char *)77, 0, b, 10) && EndUpdateResourceA(h, FALSE), "UpdateResource of data there");
    HMODULE m = LoadLibraryExA(p, 0, LOAD_LIBRARY_AS_DATAFILE);
    HRSRC rs = FindResourceA(m, (char *)77, (char *)RT_RCDATA);
    char *got = rs ? LockResource(LoadResource(m, rs)) : 0;
    check(got && !strcmp(got, "high data"), "... is in the file");
    FreeLibrary(m);
    DeleteFileA(p);
    VirtualFree(mem, 0, MEM_RELEASE);
}

/* Threads that open shared memory by its name while others let it go. */
static DWORD WINAPI comes_and_goes(void *bad)
{
    for (int i = 0; i < 3000; i++) {
        HANDLE m = CreateFileMappingA(INVALID_HANDLE_VALUE, 0, PAGE_READWRITE, 0, 8192, "kern32 comes and goes");
        volatile LONG *p = m ? MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0) : 0;
        if (!p) {
            InterlockedIncrement((LONG *)bad);
        } else {
            InterlockedIncrement(&p[1030]);
            UnmapViewOfFile((void *)p);
        }
        CloseHandle(m);
    }
    return 0;
}

/* The program ends while a thread uses shared memory: it may to the end. */
static DWORD WINAPI goes_on(void *p)
{
    for (;;)
        for (int i = 0; i < 16384; i += 512)
            InterlockedIncrement((LONG *)p + i);
}

static int ends_at_work(void)
{
    HANDLE m = CreateFileMappingA(INVALID_HANDLE_VALUE, 0, PAGE_READWRITE, 0, 65536, 0);
    void *p = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
    SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS);
    for (int i = 0; i < 3; i++)
        CloseHandle(CreateThread(0, 0, goes_on, p, 0, 0));
    CloseHandle(m);
    for (int i = 0; i < 300; i++) {
        m = CreateFileMappingA(INVALID_HANDLE_VALUE, 0, PAGE_READWRITE, 0, 65536, 0);
        MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
        CloseHandle(m);
    }
    Sleep(30);
    TerminateProcess(GetCurrentProcess(), 9);
    return 0;
}

static void comings(void)
{
    int ok = 0;
    for (int i = 0; i < 12; i++)
        ok += run("atwork", FALSE) == 9;
    check(ok == 12, "a program ends with threads at work in shared memory");

    HANDLE t[4];
    static LONG bad;
    for (int i = 0; i < 4; i++)
        t[i] = CreateThread(0, 0, comes_and_goes, &bad, 0, 0);
    check(WaitForMultipleObjects(4, t, TRUE, 60000) == WAIT_OBJECT_0 && !bad, "4 threads that open and close the same shared memory");
    if (bad)
        printf("kern32: %ld times without the memory\n", bad);
}

/* Memory in many pieces, then DLLs: none is put where the program has
 * memory of its own. */
static DWORD WINAPI one_more(void *p)
{
    return InterlockedIncrement((LONG *)p) != 0;
}

static void crowded(void)
{
    enum { N = 6000 };
    static DWORD *m[N];
    static const char *dll[] = { "WINMM", "ODBC32", "MSXML3", "GDIPLUS", "DBGHELP", "WININET", "RICHED20", "MSI", "WINDOWSCODECS" };
    int n = 0, bad = 0, got = 0;
    for (; n < N && (m[n] = VirtualAlloc(0, 0x11000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)); n++)
        m[n][0] = m[n][0x4000] = n;
    for (int i = 0; i < (int)(sizeof dll / sizeof *dll); i++)
        got += LoadLibraryA(dll[i]) != 0;
#ifdef _WIN64
    static HANDLE t[60];
    LONG ran = 0;
    int threads = 0;
    for (int i = 0; i < 60; i++)
        threads += (t[i] = CreateThread(0, 0, one_more, &ran, CREATE_SUSPENDED, 0)) != 0;
    for (int i = 0; i < 60; i++)
        if (t[i]) {
            ResumeThread(t[i]);
            WaitForSingleObject(t[i], INFINITE);
            CloseHandle(t[i]);
        }
    check(threads == 60 && ran == 60, "60 threads more, with the memory below 1 GB full");
#endif
    for (int i = 0; i < n; i++) {
        bad += m[i][0] != (DWORD)i || m[i][0x4000] != (DWORD)i;
        VirtualFree(m[i], 0, MEM_RELEASE);
    }
    printf("kern32: %d pieces of memory, %d DLLs loaded\n", n, got);
    check(!bad, "the DLLs left the program's memory alone");
#ifdef _WIN64
    check(got >= 6, "... and were loaded all the same");
#endif
}

/* A DLL with thread-local data, loaded when another thread is there: that
 * one has a block of its own too. */
static HANDLE tls_go;
static int *(*tls_value)(void);
static DWORD WINAPI tls_thread(void *p)
{
    WaitForSingleObject(tls_go, INFINITE);
    int *v = tls_value();
    if (v) {
        *(int *)p = *v;
        *v = 1;
    }
    return 0;
}
/* SEM_FAILCRITICALERRORS: an empty CD drive gives an error, no pop-up (which
   would wait for a key). */
static void error_mode(void)
{
    char d[] = "A:\\";
    UINT was = SetErrorMode(SEM_FAILCRITICALERRORS);
    int n = 0, asked = 0;
    check(GetErrorMode() == SEM_FAILCRITICALERRORS, "SetErrorMode");
    for (n = 0; n < 26; n++) {
        d[0] = 'A' + n;
        if (GetDriveTypeA(d) == DRIVE_CDROM) {
            GetFileAttributesA(d);
            asked++;
        }
    }
    printf("error_mode: %d CD drives asked\n", asked);
    check(SetErrorMode(was) == SEM_FAILCRITICALERRORS, "... and back");
}

static void late_tls(void)
{
    int seen = 0;
    tls_go = CreateEventA(0, TRUE, FALSE, 0);
    HANDLE t = CreateThread(0, 0, tls_thread, &seen, 0, 0);
    Sleep(50);
    HMODULE m = LoadLibraryA(sizeof(void *) == 8 ? "TLS64.DLL" : "TLS32.DLL");
    tls_value = (int *(*)(void))(void *)GetProcAddress(m, "TlsValue");
    check(m && tls_value, "a DLL with thread-local data");
    if (!tls_value)
        return;
    int *v = tls_value();
    check(v && *v == 1234, "... the loading thread's");
    SetEvent(tls_go);
    WaitForSingleObject(t, INFINITE);
    CloseHandle(t);
    check(seen == 1234, "... and that of a thread that was there before");
    check(v && *v == 1234, "... each its own");
}

static LONG early;
static VOID CALLBACK early_apc(ULONG_PTR p) { early = (LONG)p; }
static DWORD WINAPI early_thread(void *p) { (void)p; return early; }

/* What the MSYS2 runtime and Git for Windows need. */
static void msys(void)
{
    HANDLE h, e, d;
    DWORD n, fl = 0;
    char path[MAX_PATH];
    void *p, *q;
    FILETIME ft;
    HMODULE crt = LoadLibraryA("msvcrt.dll");
    h = CreateFileA("CONOUT$", GENERIC_READ | GENERIC_WRITE, 3, NULL, OPEN_EXISTING, 0, NULL);
    check(h != INVALID_HANDLE_VALUE && h != GetStdHandle(STD_OUTPUT_HANDLE) && GetFileType(h) == FILE_TYPE_CHAR && WriteFile(h, "(CONOUT$)\n", 10, &n, NULL) && n == 10, "CONOUT$: a handle of its own");
    CloseHandle(h);
    h = CreateFileA("CONIN$", GENERIC_READ | GENERIC_WRITE, 3, NULL, OPEN_EXISTING, 0, NULL);
    check(h != INVALID_HANDLE_VALUE && GetFileType(h) == FILE_TYPE_CHAR, "CONIN$");
    CloseHandle(h);
    e = CreateEventA(NULL, TRUE, FALSE, "kern32-open");
    h = OpenEventA(SYNCHRONIZE, TRUE, "kern32-open");
    d = OpenEventA(SYNCHRONIZE, FALSE, "kern32-open");
    check(GetHandleInformation(h, &fl) && fl == HANDLE_FLAG_INHERIT, "OpenEvent: a handle children get");
    check(GetHandleInformation(d, &fl) && fl == 0, "and one they do not get");
    CloseHandle(h); CloseHandle(d); CloseHandle(e);
    h = CreateThread(NULL, 0, early_thread, NULL, CREATE_SUSPENDED, NULL);
    QueueUserAPC(early_apc, h, 77);
    ResumeThread(h);
    WaitForSingleObject(h, 5000);
    check(GetExitCodeThread(h, &n) && n == 77, "a call queued before a thread starts runs first");
    CloseHandle(h);
    GetTempPathA(sizeof path, path);
    strcat(path, "kern32.tim");
    h = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    WriteFile(h, "x", 1, &n, NULL);
    check(WaitForSingleObject(h, 1000) == WAIT_OBJECT_0, "a file can be waited for");
    CloseHandle(h);
    {
        struct { __int64 a, m; } t = { 1000000000, 1000000000 };
        int (__cdecl *ut)(const char *, void *) = (void *)GetProcAddress(crt, "_utime64");
        check(ut && ut(path, &t) == 0, "_utime64");
        h = CreateFileA(path, GENERIC_READ, 3, NULL, OPEN_EXISTING, 0, NULL);
        GetFileTime(h, NULL, NULL, &ft);
        CloseHandle(h);
        check((((ULONGLONG)ft.dwHighDateTime << 32 | ft.dwLowDateTime) / 10000000 - 11644473600ull) == 1000000000, "and the time it set");
        DeleteFileA(path);
    }
    h = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 0x10000, NULL);
    p = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    *(int *)p = 99;
    UnmapViewOfFile(p);
    q = MapViewOfFileEx(h, FILE_MAP_ALL_ACCESS, 0, 0, 0, p);
    check(q == p && *(int *)q == 99, "MapViewOfFileEx at an address");
    UnmapViewOfFile(q);
    CloseHandle(h);
    /* Windows 10's, whatever GetVersion tells a program for compatibility. */
    check(*(volatile DWORD *)0x7ffe026c == 10 && *(volatile DWORD *)0x7ffe0270 == 0, "Windows' version in KUSER_SHARED_DATA");
}

int main(int argc, char **argv)
{
    if (argc == 5 && !strcmp(argv[1], "child"))
        return child(argv + 2);
    if (argc == 3 && !strcmp(argv[2], "class")) {
        WNDCLASSA wc;
        return GetClassInfoA(0, "BUTTON", &wc) ? 5 : 6;
    }
    if (argc == 3 && !strcmp(argv[2], "hold")) {
        Sleep(3000);
        return 0;
    }
    if (argc == 3 && !strcmp(argv[2], "atwork"))
        return ends_at_work();
    if (argc == 3 && !strcmp(argv[2], "view"))
        return other_view();
    if (argc == 3 && !strcmp(argv[2], "break")) {
        SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS);
        __asm__ volatile("int3; ud2");
        return 5;
    }
    if (argc == 3 && !strcmp(argv[2], "write")) {
        char p[300] = "";
        GetEnvironmentVariableA("KWFILE", p, sizeof p);
        put(p, "child");
        return 7;
    }
    condition();
    files();
    watch();
    pipes();
    inherit();
    shared();
    heap();
    others();
    check(run("class", FALSE) == 5, "GetClassInfo of a built-in class as the first USER32 call");
    dialog();
    late_tls();
    error_mode();
    append();
    high();
    comings();
    crowded();
    msys();
    printf("kern32 done: %d failure(s) in %d checks\n", failures, checks);
    return failures != 0;
}
