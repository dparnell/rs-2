/* PTY32/PTY64: pseudo consoles (CreatePseudoConsole), as terminal programs
 * use them: a program's output as VT text, every line of a long one, keys
 * typed into it, its size, colours, the end code, closing with a program
 * running. PTY32 -child X is a program run in one. */
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <stdio.h>
#include <string.h>

typedef HRESULT (WINAPI *Create)(COORD, HANDLE, HANDLE, DWORD, void **);
typedef HRESULT (WINAPI *Resize)(void *, COORD);
typedef void (WINAPI *Close)(void *);
static Create create;
static Resize resize;
static Close closep;
static int checks, fails;

static void check(int ok, const char *what)
{
    checks++;
    if (!ok) fails++;
    printf("%s %s\n", ok ? "PASS" : "FAIL", what);
    fflush(stdout);
}

struct con {
    void *pc;
    HANDLE in, out, reader;
    CRITICAL_SECTION cs;
    char *text;
    int n, eof;
    PROCESS_INFORMATION pi;
};

static DWORD WINAPI reader(void *p)
{
    struct con *c = p;
    char buf[4096];
    DWORD n;
    while (ReadFile(c->out, buf, sizeof buf, &n, NULL) && n) {
        EnterCriticalSection(&c->cs);
        c->text = realloc(c->text, c->n + n + 1);
        memcpy(c->text + c->n, buf, n);
        c->n += n;
        c->text[c->n] = 0;
        LeaveCriticalSection(&c->cs);
    }
    c->eof = 1;
    return 0;
}

static int has(struct con *c, const char *s)
{
    int r;
    EnterCriticalSection(&c->cs);
    r = c->text && strstr(c->text, s) != NULL;
    LeaveCriticalSection(&c->cs);
    return r;
}

static int wait_for(struct con *c, const char *s)
{
    int i;
    for (i = 0; i < 200; i++) {
        if (has(c, s)) return 1;
        Sleep(50);
    }
    printf("  not seen: %s; the output: ", s);
    for (i = c->n > 600 ? c->n - 600 : 0; i < c->n; i++)
        printf(c->text[i] < 32 ? "<%02x>" : "%c", (unsigned char)c->text[i]);
    printf("\n");
    return 0;
}

static void forget(struct con *c)
{
    EnterCriticalSection(&c->cs);
    c->n = 0;
    if (c->text) c->text[0] = 0;
    LeaveCriticalSection(&c->cs);
}

static int open_con(struct con *c, int cols, int rows)
{
    HANDLE r, w;
    COORD size = { cols, rows };
    HRESULT hr;
    memset(c, 0, sizeof *c);
    InitializeCriticalSection(&c->cs);
    CreatePipe(&r, &c->in, NULL, 0);
    CreatePipe(&c->out, &w, NULL, 0);
    hr = create(size, r, w, 0, &c->pc);
    CloseHandle(r);
    CloseHandle(w);
    if (hr != S_OK) { printf("  CreatePseudoConsole %08lx\n", (long)hr); return 0; }
    c->reader = CreateThread(NULL, 0, reader, c, 0, NULL);
    return 1;
}

static int run(struct con *c, const char *cmd, DWORD flags)
{
    STARTUPINFOEXA si;
    SIZE_T n = 0;
    char line[300];
    int ok;
    memset(&si, 0, sizeof si);
    si.StartupInfo.cb = sizeof si;
    InitializeProcThreadAttributeList(NULL, 1, 0, &n);
    si.lpAttributeList = calloc(1, n);
    ok = InitializeProcThreadAttributeList(si.lpAttributeList, 1, 0, &n)
        && UpdateProcThreadAttribute(si.lpAttributeList, 0, 0x20016, c->pc, sizeof c->pc, NULL, NULL);
    strcpy(line, cmd);
    ok = ok && CreateProcessA(NULL, line, NULL, NULL, FALSE, EXTENDED_STARTUPINFO_PRESENT | flags, NULL, NULL, &si.StartupInfo, &c->pi);
    if (!ok) printf("  %s: error %lu\n", cmd, GetLastError());
    DeleteProcThreadAttributeList(si.lpAttributeList);
    free(si.lpAttributeList);
    return ok;
}

static void type(struct con *c, const char *s)
{
    DWORD n;
    WriteFile(c->in, s, strlen(s), &n, NULL);
}

static DWORD code(struct con *c)
{
    DWORD x = 0xdead;
    if (WaitForSingleObject(c->pi.hProcess, 15000) != WAIT_OBJECT_0) return 0xbad;
    GetExitCodeProcess(c->pi.hProcess, &x);
    return x;
}

static int child(const char *what)
{
    HANDLE o = GetStdHandle(STD_OUTPUT_HANDLE), in = GetStdHandle(STD_INPUT_HANDLE);
    CONSOLE_SCREEN_BUFFER_INFO i;
    char buf[200];
    DWORD n, m;
    int k;
    if (!strcmp(what, "lines")) {
        for (k = 0; k < 300; k++) printf("row %d.\n", k);
        fflush(stdout);
        return 7;
    }
    if (!strcmp(what, "size")) {
        GetConsoleScreenBufferInfo(o, &i);
        printf("size %d %d console %d\n", i.dwSize.X, i.dwSize.Y, GetConsoleMode(in, &m) && GetConsoleMode(o, &m));
        SetConsoleTextAttribute(o, FOREGROUND_RED | FOREGROUND_INTENSITY);
        WriteConsoleA(o, "red", 3, &n, NULL);
        SetConsoleTextAttribute(o, 7);
        printf("\nready\n");
        fflush(stdout);
        fgets(buf, sizeof buf, stdin);
        GetConsoleScreenBufferInfo(o, &i);
        printf("now %d %d got %s", i.dwSize.X, i.dwSize.Y, buf);
        return 3;
    }
    if (!strcmp(what, "keys")) {
        INPUT_RECORD r;
        printf("press\n");
        fflush(stdout);
        for (k = 0; k < 3;) {
            if (!ReadConsoleInputA(in, &r, 1, &n)) return 1;
            if (r.EventType != KEY_EVENT || !r.Event.KeyEvent.bKeyDown) continue;
            printf("key %02x;", r.Event.KeyEvent.wVirtualKeyCode);
            fflush(stdout);
            k++;
        }
        printf("done\n");
        return 0;
    }
    printf("waiting\n");
    fflush(stdout);
    Sleep(60000);
    return 0;
}

int main(int argc, char **argv)
{
    HMODULE k = GetModuleHandleA("kernel32");
    struct con c;
    char me[MAX_PATH], cmd[MAX_PATH + 40], s[40];
    COORD size = { 100, 40 };
    int i, missing;
    DWORD t, n, pids[16];
    if (argc > 2) return child(argv[2]);
    create = (Create)GetProcAddress(k, "CreatePseudoConsole");
    resize = (Resize)GetProcAddress(k, "ResizePseudoConsole");
    closep = (Close)GetProcAddress(k, "ClosePseudoConsole");
    check(create && resize && closep, "the functions");
    GetModuleFileNameA(NULL, me, sizeof me);

    /* 300 lines on a screen of 25; the last output of a program at its end */
    check(open_con(&c, 80, 25), "CreatePseudoConsole");
    sprintf(cmd, "\"%s\" -child lines", me);
    check(run(&c, cmd, 0), "a program in it");
    check(code(&c) == 7, "its exit code");
    check(wait_for(&c, "row 299."), "its last line");
    for (i = missing = 0; i < 300; i++) {
        sprintf(s, "row %d.", i);
        if (!has(&c, s)) { if (!missing) printf("  first missing: %d\n", i); missing++; }
    }
    printf("  %d of 300 lines missing, %d bytes\n", missing, c.n);
    check(!missing, "every line of a long output");
    closep(c.pc);
    check(WaitForSingleObject(c.reader, 5000) == WAIT_OBJECT_0 && c.eof, "the output ends when it is closed");

    /* suspended, as pty4j starts them; size, colour, a line typed, resize */
    check(open_con(&c, 90, 12), "another, 90 x 12");
    sprintf(cmd, "\"%s\" -child size", me);
    check(run(&c, cmd, CREATE_SUSPENDED), "a suspended program");
    check(ResumeThread(c.pi.hThread) != (DWORD)-1, "ResumeThread");
    check(wait_for(&c, "size 90 12 console 1"), "its console's size");
    check(wait_for(&c, "\x1b[0;91mred"), "a colour");
    check(wait_for(&c, "ready"), "it waits");
    check(resize(c.pc, size) == S_OK, "ResizePseudoConsole");
    type(&c, "hello there\r");
    check(wait_for(&c, "now 100 40 got hello there"), "the new size and the line typed");
    check(code(&c) == 3, "the exit code");
    closep(c.pc);

    /* keys */
    check(open_con(&c, 80, 25), "a third");
    sprintf(cmd, "\"%s\" -child keys", me);
    check(run(&c, cmd, 0) && wait_for(&c, "press"), "a program that reads keys");
    type(&c, "a\x1b[A\x1b[15~");
    check(wait_for(&c, "key 41;key 26;key 74;"), "a, Up and F5");
    check(code(&c) == 0, "the exit code");
    closep(c.pc);

    /* the command processor, where Windows has it */
    i = GetWindowsDirectoryA(cmd, MAX_PATH);
    strcpy(cmd + i, "\\System32\\cmd.exe");
    check(!(GetFileAttributesA(cmd) & FILE_ATTRIBUTE_DIRECTORY), "System32\\cmd.exe is a file");
    SetEnvironmentVariableA("PROMPT", "$i<$p>");
    check(open_con(&c, 80, 25), "a fourth");
    check(run(&c, cmd, 0), "cmd.exe");
    check(wait_for(&c, "<") && wait_for(&c, ":\\") && wait_for(&c, ">"), "its prompt");
    check(!has(&c, "OS/2 "), "without OS/2's line of help");
    forget(&c);
    type(&c, "echo one^&two\r");
    check(wait_for(&c, "one&two"), "echo");
    /* what a terminal asks when it is closed: does the shell run something? */
    check(!AttachConsole(c.pi.dwProcessId) && GetLastError() == ERROR_ACCESS_DENIED, "no second console");
    check(GetConsoleProcessList(pids, 16) >= 1 && pids[0] == GetCurrentProcessId(), "the own console's processes");
    FreeConsole();
    check(GetConsoleProcessList(pids, 16) == 0, "none without a console");
    check(!AttachConsole(0x7ffffff0) && GetLastError() == ERROR_INVALID_PARAMETER, "a process that is not there");
    check(AttachConsole(c.pi.dwProcessId), "AttachConsole to the shell's");
    n = GetConsoleProcessList(pids, 16);
    for (i = 0; i < (int)n && i < 16 && pids[i] != c.pi.dwProcessId; i++) ;
    check(n == 2 && i < 2, "the shell and this program");
    sprintf(cmd, "\"%s\" -child wait\r", me);
    type(&c, cmd);
    check(wait_for(&c, "waiting") && GetConsoleProcessList(pids, 16) == 3, "and what the shell runs");
    check(GetConsoleProcessList(pids, 1) == 3, "a list too short");
    FreeConsole();
    AllocConsole();
    closep(c.pc);
    check(open_con(&c, 80, 25) && (GetWindowsDirectoryA(cmd, MAX_PATH), strcat(cmd, "\\System32\\cmd.exe"), run(&c, cmd, 0)) && wait_for(&c, ">"), "another cmd.exe");
    type(&c, "exit 5\r");
    /* (IBM's CMD ends with 255 whatever is given) */
    t = code(&c);
    check(t == 5 || t == 255, "exit 5");
    closep(c.pc);

    /* closed under a running program */
    check(open_con(&c, 80, 25), "a fifth");
    sprintf(cmd, "\"%s\" -child wait", me);
    check(run(&c, cmd, 0) && wait_for(&c, "waiting"), "a program that waits");
    t = GetTickCount();
    closep(c.pc);
    check(WaitForSingleObject(c.pi.hProcess, 5000) == WAIT_OBJECT_0, "ends with its console");
    check(WaitForSingleObject(c.reader, 5000) == WAIT_OBJECT_0, "and so does the output");
    printf("  %lu ms\n", GetTickCount() - t);
    check(resize(c.pc, size) != S_OK, "a closed one has no size");
    printf("pty32 done: %d failure(s) in %d checks\n", fails, checks);
    return fails != 0;
}
