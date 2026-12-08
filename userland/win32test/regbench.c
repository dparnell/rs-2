/* REGBENCH: the registry (REGISTRY.DLL's SQLite store, through W32ADV)
 * under load, as an installer uses it.
 *
 *     REGBENCH        1400 keys 10 levels deep with 2 values each (as
 *                     Windows Installer's ProcessComponents writes them),
 *                     read back, enumerated and deleted; times in ms
 *     REGBENCH N      the same with N keys
 *     REGBENCH multi  3 processes writing 300 keys each at once, then
 *                     every key and value checked
 *
 * Each failed check prints a line; the last line is "regbench done: N
 * failure(s) in M checks" and the exit code is N.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>

static int failures, checks;

static void check(const char *what, int ok)
{
    checks++;
    if (!ok) {
        failures++;
        printf("FAIL: %s\n", what);
    }
}

#define BASE "Software\\RegBench"

static void path(char *out, const char *top, int i)
{
    sprintf(out, BASE "\\%s\\Installer\\UserData\\S-1-5-18\\Components\\%08X%08X\\Sub\\Leaf", top, i * 2654435761u, i);
}

/* Make key i of `top` with its two values. */
static int make(const char *top, int i)
{
    char p[300], v[64];
    HKEY k;
    DWORD disp;
    path(p, top, i);
    if (RegCreateKeyExA(HKEY_LOCAL_MACHINE, p, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &k, &disp) != ERROR_SUCCESS)
        return 0;
    sprintf(v, "C:\\Program Files\\RegBench\\file%d.dll", i);
    int ok = RegSetValueExA(k, "Path", 0, REG_SZ, (BYTE *)v, (DWORD)strlen(v) + 1) == ERROR_SUCCESS;
    DWORD n = (DWORD)i;
    ok = ok && RegSetValueExA(k, "Count", 0, REG_DWORD, (BYTE *)&n, 4) == ERROR_SUCCESS;
    RegCloseKey(k);
    return ok;
}

/* Key i of `top` and its values are there. */
static int verify(const char *top, int i)
{
    char p[300], v[64], want[64];
    HKEY k;
    DWORD ty, n = sizeof v, d = 0, dn = 4;
    path(p, top, i);
    if (RegOpenKeyExA(HKEY_LOCAL_MACHINE, p, 0, KEY_READ, &k) != ERROR_SUCCESS)
        return 0;
    sprintf(want, "C:\\Program Files\\RegBench\\file%d.dll", i);
    int ok = RegQueryValueExA(k, "Path", NULL, &ty, (BYTE *)v, &n) == ERROR_SUCCESS && ty == REG_SZ && strcmp(v, want) == 0;
    ok = ok && RegQueryValueExA(k, "Count", NULL, &ty, (BYTE *)&d, &dn) == ERROR_SUCCESS && ty == REG_DWORD && d == (DWORD)i;
    RegCloseKey(k);
    return ok;
}

/* The number of subkeys of BASE\top\...\Components. */
static DWORD components(const char *top)
{
    char p[300];
    HKEY k;
    DWORD n = 0;
    sprintf(p, BASE "\\%s\\Installer\\UserData\\S-1-5-18\\Components", top);
    if (RegOpenKeyExA(HKEY_LOCAL_MACHINE, p, 0, KEY_READ, &k) != ERROR_SUCCESS)
        return 0;
    RegQueryInfoKeyA(k, NULL, NULL, NULL, &n, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
    RegCloseKey(k);
    return n;
}

static int bench(int N)
{
    int bad = 0;
    DWORD t0 = GetTickCount();
    for (int i = 0; i < N; i++)
        bad += !make("bench", i);
    DWORD t1 = GetTickCount();
    check("bench: make", bad == 0);
    bad = 0;
    for (int i = 0; i < N; i++)
        bad += !verify("bench", i);
    DWORD t2 = GetTickCount();
    check("bench: read back", bad == 0);
    check("bench: RegQueryInfoKey counts the keys", components("bench") == (DWORD)N);
    /* Enumerate them all. */
    HKEY k;
    char p[300], name[256];
    int seen = 0;
    sprintf(p, BASE "\\bench\\Installer\\UserData\\S-1-5-18\\Components");
    if (RegOpenKeyExA(HKEY_LOCAL_MACHINE, p, 0, KEY_READ, &k) == ERROR_SUCCESS) {
        for (DWORD i = 0;; i++) {
            DWORD n = sizeof name;
            if (RegEnumKeyExA(k, i, name, &n, NULL, NULL, NULL, NULL) != ERROR_SUCCESS)
                break;
            seen++;
        }
        RegCloseKey(k);
    }
    DWORD t3 = GetTickCount();
    check("bench: RegEnumKeyEx lists them", seen == N);
    /* rs2 deletes a key with its subkeys (as Windows 95). */
    check("bench: delete", RegDeleteKeyA(HKEY_LOCAL_MACHINE, BASE "\\bench") == ERROR_SUCCESS);
    DWORD t4 = GetTickCount();
    check("bench: deleted", !verify("bench", 0) && components("bench") == 0);
    printf("regbench: %d keys: make %lu ms, read %lu ms, enumerate %lu ms, delete %lu ms\n", N, t1 - t0, t2 - t1, t3 - t2, t4 - t3);
    return 0;
}

static int child(const char *top)
{
    for (int i = 0; i < 300; i++)
        if (!make(top, i)) {
            printf("regbench child %s: key %d failed\n", top, i);
            return 1;
        }
    return 0;
}

static void multi(const char *self)
{
    PROCESS_INFORMATION pi[3];
    static const char *tops[3] = { "p1", "p2", "p3" };
    DWORD t0 = GetTickCount();
    for (int c = 0; c < 3; c++) {
        char cmd[400];
        STARTUPINFOA si;
        memset(&si, 0, sizeof si);
        si.cb = sizeof si;
        sprintf(cmd, "\"%s\" child %s", self, tops[c]);
        check("multi: CreateProcess", CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi[c]));
    }
    for (int c = 0; c < 3; c++) {
        DWORD code = 99;
        WaitForSingleObject(pi[c].hProcess, INFINITE);
        GetExitCodeProcess(pi[c].hProcess, &code);
        check("multi: child succeeded", code == 0);
        CloseHandle(pi[c].hProcess);
        CloseHandle(pi[c].hThread);
    }
    DWORD t1 = GetTickCount();
    for (int c = 0; c < 3; c++) {
        int bad = 0;
        for (int i = 0; i < 300; i++)
            bad += !verify(tops[c], i);
        check("multi: every key and value there", bad == 0 && components(tops[c]) == 300);
    }
    check("multi: delete", RegDeleteKeyA(HKEY_LOCAL_MACHINE, BASE) == ERROR_SUCCESS);
    printf("regbench multi: 3 x 300 keys in %lu ms\n", t1 - t0);
}

int main(int argc, char **argv)
{
    if (argc > 2 && strcmp(argv[1], "child") == 0)
        return child(argv[2]);
    if (argc > 1 && strcmp(argv[1], "multi") == 0)
        multi(argv[0]);
    else
        bench(argc > 1 ? atoi(argv[1]) : 1400);
    printf("regbench done: %d failure(s) in %d checks\n", failures, checks);
    return failures;
}
