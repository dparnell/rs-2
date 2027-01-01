/* NTF32/NTF64: the NTDLL calls Zig's library makes itself, and C99's
 * single precision (and other) functions of the UCRT. */
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <math.h>

typedef struct { USHORT len, max; WCHAR *s; } US;
typedef struct { ULONG len; HANDLE root; US *name; ULONG attr; void *sd, *q; } OA;
typedef struct { union { LONG status; void *p; } u; ULONG_PTR info; } IOSB;
static HMODULE nt, crt;
static int checks, fails;

static void check(int ok, const char *what)
{
    checks++;
    if (!ok) fails++;
    printf("%s %s\n", ok ? "PASS" : "FAIL", what);
}

#define NT(ret, name, args) ret (WINAPI *p##name) args = (void *)GetProcAddress(nt, #name)


static LONG word;
static DWORD WINAPI waker(void *p)
{
    NT(void, RtlWakeAddressSingle, (void *));
    Sleep(200);
    word = 1;
    pRtlWakeAddressSingle(&word);
    return 0;
}

static void f1(const char *name, float x, double want)
{
    float (__cdecl *f)(float) = (void *)GetProcAddress(crt, name);
    char s[80];
    double got = f ? f(x) : -12345;
    sprintf(s, "%s(%g) = %g", name, x, got);
    check(f && fabs(got - want) <= fabs(want) * 1e-6 + 1e-9, s);
}

static void d1(const char *name, double x, double want)
{
    double (__cdecl *f)(double) = (void *)GetProcAddress(crt, name);
    char s[80];
    double got = f ? f(x) : -12345;
    sprintf(s, "%s(%g) = %.12g", name, x, got);
    check(f && fabs(got - want) <= fabs(want) * 1e-13 + 1e-14, s);
}

int main(void)
{
    char path[MAX_PATH], buf[600];
    WCHAR w[MAX_PATH + 8], full[MAX_PATH], *part;
    HANDLE h = NULL;
    US n, m;
    OA oa = { sizeof oa, 0, &n, 0x40, 0, 0 };
    IOSB io;
    void *p = NULL;
    SIZE_T size = 5000;
    LONGLONG t;
    LONG zero = 0;
    DWORD got, t0;
    HANDLE th;
    LONG r;
    int e;
    nt = GetModuleHandleA("ntdll");
    crt = LoadLibraryA("ucrtbase.dll");
    NT(LONG, NtAllocateVirtualMemory, (HANDLE, void **, ULONG_PTR, SIZE_T *, ULONG, ULONG));
    NT(LONG, NtFreeVirtualMemory, (HANDLE, void **, SIZE_T *, ULONG));
    NT(LONG, NtOpenFile, (HANDLE *, ULONG, OA *, IOSB *, ULONG, ULONG));
    NT(LONG, NtQueryInformationFile, (HANDLE, IOSB *, void *, ULONG, ULONG));
    NT(LONG, NtSetInformationFile, (HANDLE, IOSB *, void *, ULONG, ULONG));
    NT(BOOLEAN, RtlEqualUnicodeString, (US *, US *, BOOLEAN));
    NT(ULONG, RtlGetFullPathName_U, (WCHAR *, ULONG, WCHAR *, WCHAR **));
    NT(LONG, RtlWaitOnAddress, (void *, void *, SIZE_T, LONGLONG *));

    r = pNtAllocateVirtualMemory((HANDLE)-1, &p, 0, &size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    check(r == 0 && p && size == 8192, "NtAllocateVirtualMemory: whole pages");
    if (p) memset(p, 1, size);
    size = 0;
    check(pNtFreeVirtualMemory((HANDLE)-1, &p, &size, MEM_RELEASE) == 0 && IsBadReadPtr(p, 1), "NtFreeVirtualMemory");

    GetTempPathA(sizeof path, path);
    strcat(path, "ntf32.tmp");
    h = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    WriteFile(h, "0123456789", 10, &got, NULL);
    CloseHandle(h);
    wcscpy(w, L"\\??\\");
    MultiByteToWideChar(CP_ACP, 0, path, -1, w + 4, MAX_PATH);
    n.s = w; n.len = wcslen(w) * 2; n.max = n.len + 2;
    r = pNtOpenFile(&h, GENERIC_READ | GENERIC_WRITE | DELETE | SYNCHRONIZE, &oa, &io, 7, 0x60);
    check(r == 0, "NtOpenFile");
    r = pNtQueryInformationFile(h, &io, buf, 24, 5);
    check(r == 0 && *(LONGLONG *)(buf + 8) == 10 && io.info == 24, "its standard information: 10 bytes");
    t = 4;
    pNtSetInformationFile(h, &io, &t, 8, 14);
    r = pNtQueryInformationFile(h, &io, buf, 8, 14);
    check(r == 0 && *(LONGLONG *)buf == 4, "its position, set and asked for");
    r = pNtQueryInformationFile(h, &io, buf, sizeof buf, 9);
    check(r == 0 && *(DWORD *)buf == (wcslen(w) - 6) * 2, "its name");
    r = pNtQueryInformationFile(h, &io, buf, sizeof buf, 18);
    check(r == 0 && *(LONGLONG *)(buf + 48) == 10 && *(LONGLONG *)(buf + 80) == 4, "everything at once");
    r = pNtQueryInformationFile(h, &io, buf, 56, 34);
    check(r == 0 && *(LONGLONG *)(buf + 40) == 10, "network open information");
    check(pNtQueryInformationFile(h, &io, buf, 4, 5) == (LONG)0xc0000004, "a buffer too small");
    t = 6;
    check(pNtSetInformationFile(h, &io, &t, 8, 20) == 0 && GetFileSize(h, NULL) == 6, "its end, set");
    e = 1;
    check(pNtSetInformationFile(h, &io, &e, 1, 13) == 0, "to be deleted");
    CloseHandle(h);
    check(GetFileAttributesA(path) == INVALID_FILE_ATTRIBUTES, "and gone at its close");
    n.s = L"Abc"; n.len = 6; m.s = L"aBC"; m.len = 6;
    check(!pRtlEqualUnicodeString(&n, &m, 0) && pRtlEqualUnicodeString(&n, &m, 1), "RtlEqualUnicodeString");
    got = pRtlGetFullPathName_U(L"C:\\a\\..\\b.txt", sizeof full, full, &part);
    check(got == 16 && !wcscmp(full, L"C:\\b.txt") && !wcscmp(part, L"b.txt"), "RtlGetFullPathName_U");
    t = -1000000;
    t0 = GetTickCount();
    r = pRtlWaitOnAddress(&word, &zero, 4, &t);
    t0 = GetTickCount() - t0;
    check(r == 0x102 && t0 >= 80 && t0 < 1000, "RtlWaitOnAddress: a time limit");
    th = CreateThread(NULL, 0, waker, NULL, 0, NULL);
    while (word == zero) if (pRtlWaitOnAddress(&word, &zero, 4, NULL)) break;
    check(word == 1, "and woken");
    WaitForSingleObject(th, 1000);

    f1("truncf", -2.75f, -2); f1("rintf", 2.5f, 2); f1("fabsf", -3, 3); f1("acosf", 0.5f, 1.0471975512);
    f1("asinf", 0.5f, 0.5235987756); f1("atanf", 1, 0.7853981634); f1("cbrtf", 27, 3); f1("exp2f", 5, 32);
    f1("log10f", 1000, 3); f1("log1pf", 1, 0.6931471806); f1("sinhf", 1, 1.1752011936); f1("tanhf", 1, 0.761594156);
    f1("erff", 1, 0.8427007929); f1("logbf", 10, 3); f1("tgammaf", 5, 24); f1("lgammaf", 10, 12.8018274801);
    d1("tgamma", 0.5, 1.7724538509055161); d1("tgamma", 171, 7.257415615307994e306); d1("tgamma", -1.5, 2.3632718012073548);
    d1("lgamma", 100, 359.1342053695754); d1("lgamma", 0.25, 1.2880225246980774); d1("logb", 5e-324, -1074);
    {
        float (__cdecl *na)(float, float) = (void *)GetProcAddress(crt, "nextafterf");
        float (__cdecl *mo)(float, float *) = (void *)GetProcAddress(crt, "modff");
        float (__cdecl *fr)(float, int *) = (void *)GetProcAddress(crt, "frexpf");
        double (__cdecl *rq)(double, double, int *) = (void *)GetProcAddress(crt, "remquo");
        float whole, x;
        check(na(1, 2) == 1.00000011920929f && na(0, -1) < 0, "nextafterf");
        x = mo(-3.25f, &whole);
        check(x == -0.25f && whole == -3, "modff");
        x = fr(-12, &e);
        check(x == -0.75f && e == 4, "frexpf");
        check(rq(17, 5, &e) == 2 && (e & 7) == 3, "remquo");
        check(rq(-18, 5, &e) == 2 && e < 0 && (-e & 7) == 4, "remquo of a negative number");
    }
    /* What Cygwin and MSYS2 find each other by: a directory of objects with
     * symbolic links in it. */
    {
        NT(LONG, NtCreateDirectoryObject, (HANDLE *, ULONG, OA *));
        NT(LONG, NtQueryDirectoryObject, (HANDLE, void *, ULONG, BOOLEAN, BOOLEAN, ULONG *, ULONG *));
        NT(LONG, NtCreateSymbolicLinkObject, (HANDLE *, ULONG, OA *, US *));
        NT(LONG, NtOpenSymbolicLinkObject, (HANDLE *, ULONG, OA *));
        NT(LONG, NtQuerySymbolicLinkObject, (HANDLE, US *, ULONG *));
        NT(ULONG, RtlNtStatusToDosError, (LONG));
        US dn = { 0 }, ln = { 0 }, to = { 0 };
        OA doa = { sizeof doa, 0, &dn, 0x40, 0, 0 }, loa = { sizeof loa, 0, &ln, 0x40, 0, 0 };
        HANDLE dir = NULL, link = NULL, again = NULL;
        ULONG cx = 0, need = 0;
        US *q = (US *)buf;
        dn.s = L"\\BaseNamedObjects\\ntf32-test"; dn.len = wcslen(dn.s) * 2; dn.max = dn.len;
        check(pNtCreateDirectoryObject(&dir, 0xf000f, &doa) == 0, "NtCreateDirectoryObject");
        loa.root = dir;
        ln.s = L"winpid.1234"; ln.len = 22; ln.max = 22;
        to.s = L"567"; to.len = 6; to.max = 6;
        check(pNtOpenSymbolicLinkObject(&again, 1, &loa) == (LONG)0xc0000034, "a symbolic link that is not there");
        check(pNtCreateSymbolicLinkObject(&link, 0xf0001, &loa, &to) == 0, "NtCreateSymbolicLinkObject");
        check(pNtOpenSymbolicLinkObject(&again, 1, &loa) == 0, "and opened");
        memset(w, 0, sizeof w);
        to.s = w; to.len = 0; to.max = sizeof w;
        check(pNtQuerySymbolicLinkObject(again, &to, &need) == 0 && to.len == 6 && !wcsncmp(w, L"567", 3), "its target");
        memset(buf, 0, sizeof buf);
        r = pNtQueryDirectoryObject(dir, buf, sizeof buf, 1, 1, &cx, &need);
        check((r == 0 || r == 0x105) && q[0].len == 22 && !_wcsnicmp(q[0].s, L"winpid.1234", 11) && q[1].len == 24 && !wcsncmp(q[1].s, L"SymbolicLink", 12), "NtQueryDirectoryObject: the link");
        r = pNtQueryDirectoryObject(dir, buf, sizeof buf, 1, 0, &cx, &need);
        check(r == (LONG)0x8000001a, "and nothing more");
        CloseHandle(again);
        CloseHandle(link);
        check(pNtOpenSymbolicLinkObject(&again, 1, &loa) == (LONG)0xc0000034, "a closed link is gone");
        CloseHandle(dir);
#ifdef _WIN64
        check(((HANDLE *)__readgsqword(0x60))[6] == GetProcessHeap(), "the PEB has the process heap");
#else
        check(((HANDLE *)__readfsdword(0x30))[6] == GetProcessHeap(), "the PEB has the process heap");
#endif
        check(pRtlNtStatusToDosError((LONG)0x80000006) == ERROR_NO_MORE_FILES && pRtlNtStatusToDosError((LONG)0xc0000034) == ERROR_FILE_NOT_FOUND, "RtlNtStatusToDosError");
    }
    printf("ntf32 done: %d failure(s) in %d checks\n", fails, checks);
    return fails != 0;
}
