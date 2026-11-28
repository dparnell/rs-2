/* ADV32: tests of rs2's ADVAPI32 (W32ADV.DLL) and of the polite stubs
 * (W32STUB.DLL) for functions and DLLs rs2 lacks (docs/WIN32.md). Each
 * failed check prints a line (also to the debugger output, rs2's kernel
 * log), then "adv32 done: N failure(s) in M checks"; the exit code is N.
 * Built with MinGW-w64 (build.sh).
 */
#include <winsock2.h>
#include <windows.h>
#include <sddl.h>
#include <stdio.h>
#include <string.h>

static int failures, checks;

static void say(const char *s)
{
    printf("%s\n", s);
    OutputDebugStringA(s);
}

static void checkv(const char *what, int ok, long v)
{
    char b[256];
    checks++;
    if (!ok) {
        failures++;
        snprintf(b, sizeof b, "adv32: FAILED %s (%ld, error %lu)", what, v, GetLastError());
        say(b);
    }
}

#define check(what, ok) checkv(what, ok, 0)

static void registry(void)
{
    HKEY k, k2, r;
    DWORD disp, ty, n, v = 0x12345678, subkeys, values;
    char buf[64];
    WCHAR wbuf[64];
    LONG e;

    RegDeleteKeyA(HKEY_CURRENT_USER, "Software\\rs2test\\adv32\\sub");
    RegDeleteKeyA(HKEY_CURRENT_USER, "Software\\rs2test\\adv32");
    e = RegCreateKeyExA(HKEY_CURRENT_USER, "Software\\rs2test\\adv32", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &k, &disp);
    checkv("RegCreateKeyExA", e == ERROR_SUCCESS, e);
    check("RegCreateKeyExA created it", disp == REG_CREATED_NEW_KEY);
    e = RegSetValueExA(k, "Name", 0, REG_SZ, (const BYTE *)"rs2", 4);
    checkv("RegSetValueExA REG_SZ", e == ERROR_SUCCESS, e);
    e = RegSetValueExA(k, "Count", 0, REG_DWORD, (const BYTE *)&v, 4);
    checkv("RegSetValueExA REG_DWORD", e == ERROR_SUCCESS, e);
    e = RegCreateKeyExA(k, "sub", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &k2, &disp);
    checkv("RegCreateKeyExA of a subkey", e == ERROR_SUCCESS, e);
    RegCloseKey(k2);

    n = sizeof buf;
    e = RegQueryValueExA(k, "Name", NULL, &ty, (BYTE *)buf, &n);
    check("RegQueryValueExA REG_SZ", e == ERROR_SUCCESS && ty == REG_SZ && n == 4 && !strcmp(buf, "rs2"));
    n = 2;
    e = RegQueryValueExA(k, "Name", NULL, &ty, (BYTE *)buf, &n);
    checkv("RegQueryValueExA too small: ERROR_MORE_DATA", e == ERROR_MORE_DATA && n == 4, e);
    e = RegQueryInfoKeyA(k, NULL, NULL, NULL, &subkeys, NULL, NULL, &values, NULL, NULL, NULL, NULL);
    check("RegQueryInfoKeyA counts", e == ERROR_SUCCESS && subkeys == 1 && values == 2);

    /* RegGetValue (W32ADV's own): type checks and a subkey path. */
    v = 0;
    n = sizeof v;
    e = RegGetValueA(HKEY_CURRENT_USER, "Software\\rs2test\\adv32", "Count", RRF_RT_REG_DWORD, &ty, &v, &n);
    check("RegGetValueA REG_DWORD", e == ERROR_SUCCESS && v == 0x12345678 && ty == REG_DWORD);
    n = sizeof buf;
    e = RegGetValueA(k, NULL, "Name", RRF_RT_REG_DWORD, NULL, buf, &n);
    checkv("RegGetValueA of the wrong type", e == ERROR_UNSUPPORTED_TYPE, e);
    n = sizeof wbuf;
    e = RegGetValueW(HKEY_CURRENT_USER, L"Software\\rs2test\\adv32", L"Name", RRF_RT_REG_SZ, NULL, wbuf, &n);
    check("RegGetValueW REG_SZ", e == ERROR_SUCCESS && !wcscmp(wbuf, L"rs2"));

    e = RegConnectRegistryA(NULL, HKEY_LOCAL_MACHINE, &r);
    check("RegConnectRegistryA local", e == ERROR_SUCCESS && r == HKEY_LOCAL_MACHINE);
    e = RegConnectRegistryA("\\\\elsewhere", HKEY_LOCAL_MACHINE, &r);
    checkv("RegConnectRegistryA remote fails", e == ERROR_BAD_NETPATH, e);
    e = RegOpenCurrentUser(KEY_READ, &r);
    check("RegOpenCurrentUser", e == ERROR_SUCCESS && r == HKEY_CURRENT_USER);

    e = RegDeleteValueA(k, "Name");
    checkv("RegDeleteValueA", e == ERROR_SUCCESS, e);
    n = sizeof buf;
    e = RegQueryValueExA(k, "Name", NULL, NULL, (BYTE *)buf, &n);
    checkv("a deleted value is gone", e == ERROR_FILE_NOT_FOUND, e);
    RegCloseKey(k);
    e = RegDeleteKeyA(HKEY_CURRENT_USER, "Software\\rs2test\\adv32");
    checkv("RegDeleteKeyA", e == ERROR_SUCCESS, e);
    e = RegOpenKeyExA(HKEY_CURRENT_USER, "Software\\rs2test\\adv32", 0, KEY_READ, &k);
    checkv("a deleted key is gone", e == ERROR_FILE_NOT_FOUND, e);
}

static void security(void)
{
    char name[64], dom[64], *s;
    DWORD n, nd, ret;
    HANDLE t;
    BYTE info[256];
    SID_IDENTIFIER_AUTHORITY nt = SECURITY_NT_AUTHORITY;
    PSID admins;
    BOOL is;
    LUID luid;
    TOKEN_PRIVILEGES tp;
    SECURITY_DESCRIPTOR sd;
    SID_NAME_USE use;
    TOKEN_ELEVATION el;

    n = 1;
    SetLastError(0);
    check("GetUserNameA too small fails", !GetUserNameA(name, &n) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && n > 1);
    n = sizeof name;
    check("GetUserNameA", GetUserNameA(name, &n) && n == strlen(name) + 1);

    check("OpenProcessToken", OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES, &t));
    check("GetTokenInformation size", !GetTokenInformation(t, TokenUser, NULL, 0, &ret)
        && GetLastError() == ERROR_INSUFFICIENT_BUFFER && ret > sizeof(TOKEN_USER));
    check("GetTokenInformation TokenUser", GetTokenInformation(t, TokenUser, info, sizeof info, &ret));
    check("the user's SID is valid", IsValidSid(((TOKEN_USER *)info)->User.Sid));
    s = NULL;
    check("ConvertSidToStringSidA", ConvertSidToStringSidA(((TOKEN_USER *)info)->User.Sid, &s)
        && s && !strcmp(s, "S-1-5-21-1-1-1-1000"));
    LocalFree(s);
    n = sizeof name;
    nd = sizeof dom;
    check("LookupAccountSidA", LookupAccountSidA(NULL, ((TOKEN_USER *)info)->User.Sid, name, &n, dom, &nd, &use)
        && use == SidTypeUser && n == strlen(name));
    check("TokenElevation", GetTokenInformation(t, TokenElevation, &el, sizeof el, &ret) && el.TokenIsElevated);

    check("AllocateAndInitializeSid", AllocateAndInitializeSid(&nt, 2, SECURITY_BUILTIN_DOMAIN_RID,
        DOMAIN_ALIAS_RID_ADMINS, 0, 0, 0, 0, 0, 0, &admins));
    check("GetLengthSid", GetLengthSid(admins) == 16);
    check("CheckTokenMembership: an administrator", CheckTokenMembership(NULL, admins, &is) && is);
    check("EqualSid", EqualSid(admins, admins) && !EqualSid(admins, ((TOKEN_USER *)info)->User.Sid));
    FreeSid(admins);

    check("LookupPrivilegeValueA", LookupPrivilegeValueA(NULL, SE_DEBUG_NAME, &luid));
    check("LookupPrivilegeValueA of no privilege fails", !LookupPrivilegeValueA(NULL, "SeNoSuchPrivilege", &luid));
    tp.PrivilegeCount = 1;
    tp.Privileges[0].Luid = luid;
    tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
    check("AdjustTokenPrivileges", AdjustTokenPrivileges(t, FALSE, &tp, 0, NULL, NULL) && GetLastError() == ERROR_SUCCESS);
    check("OpenThreadToken: no token", !OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &t)
        && GetLastError() == ERROR_NO_TOKEN);

    check("InitializeSecurityDescriptor", InitializeSecurityDescriptor(&sd, SECURITY_DESCRIPTOR_REVISION));
    check("SetSecurityDescriptorDacl", SetSecurityDescriptorDacl(&sd, TRUE, NULL, FALSE));
}

static void hash(ALG_ID alg, const char *data, const BYTE *want, DWORD size, const char *what)
{
    HCRYPTPROV p;
    HCRYPTHASH h;
    BYTE out[20];
    DWORD n = sizeof out;
    int ok = CryptAcquireContextA(&p, NULL, NULL, PROV_RSA_FULL, CRYPT_VERIFYCONTEXT)
        && CryptCreateHash(p, alg, 0, 0, &h)
        && CryptHashData(h, (const BYTE *)data, strlen(data), 0)
        && CryptGetHashParam(h, HP_HASHVAL, out, &n, 0)
        && n == size && !memcmp(out, want, size);
    check(what, ok);
    CryptDestroyHash(h);
    CryptReleaseContext(p, 0);
}

static void crypto(void)
{
    static const BYTE md5[16] = {0x90, 0x01, 0x50, 0x98, 0x3c, 0xd2, 0x4f, 0xb0, 0xd6, 0x96, 0x3f, 0x7d, 0x28, 0xe1, 0x7f, 0x72};
    static const BYTE sha1[20] = {0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e,
        0x25, 0x71, 0x78, 0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d};
    HCRYPTPROV p;
    HCRYPTHASH h;
    BYTE a[32], b[32];
    HANDLE ev;
    const char *strs[1] = {"adv32 test event"};

    check("CryptAcquireContextA", CryptAcquireContextA(&p, NULL, NULL, PROV_RSA_FULL, CRYPT_VERIFYCONTEXT));
    memset(a, 0, sizeof a);
    memset(b, 0, sizeof b);
    check("CryptGenRandom", CryptGenRandom(p, sizeof a, a) && CryptGenRandom(p, sizeof b, b) && memcmp(a, b, sizeof a));
    check("CryptCreateHash of an unknown algorithm fails", !CryptCreateHash(p, CALG_RC4, 0, 0, &h));
    CryptReleaseContext(p, 0);
    hash(CALG_MD5, "abc", md5, 16, "MD5 of abc");
    hash(CALG_SHA1, "abc", sha1, 20, "SHA-1 of abc");

    ev = RegisterEventSourceA(NULL, "adv32");
    check("RegisterEventSourceA", ev != NULL);
    check("ReportEventA", ReportEventA(ev, EVENTLOG_INFORMATION_TYPE, 0, 1000, NULL, 1, 0, strs, NULL));
    check("DeregisterEventSource", DeregisterEventSource(ev));
}

/* Functions rs2 lacks: the polite stubs. */
WINBASEAPI BOOL WINAPI GetNumaHighestNodeNumber(PULONG);

static void stubs(void)
{
    GUID g = {0};
    WCHAR w[64];
    WSADATA wsa;
    ULONG node = 7;
    DWORD dummy;
    HRESULT hr;
    int r;

    /* A function W32KERN lacks, with arguments to pop: the stack must
     * come back intact (a wrong pop would lose `node`'s frame). */
    SetLastError(0);
    r = GetNumaHighestNodeNumber(&node);
    check("a missing KERNEL32 function fails", !r && GetLastError() == ERROR_CALL_NOT_IMPLEMENTED && node == 7);
    /* A missing ADVAPI32 function: the service manager. */
    check("OpenSCManagerA fails", OpenSCManagerA(NULL, NULL, SC_MANAGER_CONNECT) == NULL
        && GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    /* DLLs rs2 has none of: OLE32's HRESULTs are E_NOTIMPL. */
    hr = CoInitialize(NULL);
    checkv("CoInitialize: E_NOTIMPL", hr == E_NOTIMPL, hr);
    check("StringFromGUID2: 0", StringFromGUID2(&g, w, 64) == 0);
    check("GetFileVersionInfoSizeA: 0", GetFileVersionInfoSizeA("C:\\OS2\\DLL\\W32KERN.DLL", &dummy) == 0);
    r = WSAStartup(MAKEWORD(2, 2), &wsa);
    checkv("WSAStartup: WSASYSNOTREADY", r == WSASYSNOTREADY, r);
    /* LoadLibrary of a DLL rs2 lacks fails; GetProcAddress of a missing
     * function is NULL (programs that look for them see they are not
     * there). */
    check("LoadLibraryA(OLE32) fails", LoadLibraryA("OLE32.DLL") == NULL && GetLastError() == ERROR_MOD_NOT_FOUND);
    check("GetProcAddress of a missing function", GetProcAddress(GetModuleHandleA("KERNEL32"), "GetNumaHighestNodeNumber") == NULL);
    check("LoadLibraryA(ADVAPI32)", LoadLibraryA("ADVAPI32.DLL") != NULL);
}

int main(void)
{
    char b[80];
    registry();
    security();
    crypto();
    stubs();
    snprintf(b, sizeof b, "adv32 done: %d failure(s) in %d checks", failures, checks);
    say(b);
    return failures;
}
