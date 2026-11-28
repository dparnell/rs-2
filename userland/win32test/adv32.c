/* ADV32: tests of rs2's ADVAPI32 (W32ADV.DLL) and of the polite stubs
 * (W32STUB.DLL) for functions and DLLs rs2 lacks, and of OLE32 and
 * OLEAUT32's basics (W32OLE.DLL) (docs/WIN32.md). Each
 * failed check prints a line (also to the debugger output, rs2's kernel
 * log), then "adv32 done: N failure(s) in M checks"; the exit code is N.
 * Built with MinGW-w64 (build.sh).
 */
#include <winsock2.h>
#include <windows.h>
#include <sddl.h>
#include <ole2.h>
#include <oleauto.h>
#include <stdio.h>
#include <stdlib.h>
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

/* OLE32 and OLEAUT32 (W32OLE). */
static void ole(void)
{
    static const GUID want = {0x12345678, 0x9abc, 0xdef0, {0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef}};
    GUID g, g2;
    WCHAR w[64];
    BSTR b, b2;
    VARIANT v, v2;
    SAFEARRAY *sa;
    SAFEARRAYBOUND bd[2];
    LONG idx[2], lo, hi, x;
    IMalloc *m;
    void *p;
    IUnknown *u;
    HRESULT hr;

    check("CoInitialize", SUCCEEDED(CoInitialize(NULL)));
    hr = CoCreateInstance(&want, NULL, CLSCTX_INPROC_SERVER, &IID_IUnknown, (void **)&u);
    checkv("CoCreateInstance: class not registered", hr == REGDB_E_CLASSNOTREG && u == NULL, hr);
    check("StringFromGUID2", StringFromGUID2(&want, w, 64) == 39
        && !wcscmp(w, L"{12345678-9ABC-DEF0-0123-456789ABCDEF}"));
    check("CLSIDFromString", CLSIDFromString(w, &g) == S_OK && IsEqualGUID(&g, &want));
    check("CLSIDFromString of junk", CLSIDFromString(L"{nonsense}", &g) == CO_E_CLASSSTRING);
    check("CoCreateGuid", CoCreateGuid(&g) == S_OK && CoCreateGuid(&g2) == S_OK && !IsEqualGUID(&g, &g2)
        && (g.Data3 >> 12) == 4);
    p = CoTaskMemAlloc(100);
    p = CoTaskMemRealloc(p, 1000);
    check("CoTaskMemAlloc/Realloc", p != NULL);
    CoTaskMemFree(p);
    check("CoGetMalloc", CoGetMalloc(1, &m) == S_OK && m);
    p = m->lpVtbl->Alloc(m, 64);
    check("IMalloc::Alloc and GetSize", p && m->lpVtbl->GetSize(m, p) >= 64);
    m->lpVtbl->Free(m, p);

    b = SysAllocString(L"hello");
    check("SysAllocString", b && SysStringLen(b) == 5 && SysStringByteLen(b) == 10 && !wcscmp(b, L"hello"));
    check("SysReAllocStringLen from itself", SysReAllocStringLen(&b, b + 1, 3) && SysStringLen(b) == 3 && !wcscmp(b, L"ell"));
    b2 = SysAllocStringLen(NULL, 4);
    check("SysAllocStringLen(NULL, 4)", b2 && SysStringLen(b2) == 4 && b2[4] == 0);
    SysFreeString(b2);
    SysFreeString(NULL);

    VariantInit(&v);
    VariantInit(&v2);
    v.vt = VT_BSTR;
    v.bstrVal = b;
    check("VariantCopy of a BSTR copies it", VariantCopy(&v2, &v) == S_OK && v2.vt == VT_BSTR
        && v2.bstrVal != b && !wcscmp(v2.bstrVal, L"ell"));
    VariantClear(&v2);
    v.bstrVal = SysAllocString(L" 42 ");
    SysFreeString(b);
    check("VariantChangeType BSTR to I4", VariantChangeType(&v2, &v, 0, VT_I4) == S_OK && v2.vt == VT_I4 && v2.lVal == 42);
    VariantClear(&v);
    v.vt = VT_R8;
    v.dblVal = 2.5;
    check("VariantChangeType R8 2.5 to I4 rounds to even", VariantChangeType(&v2, &v, 0, VT_I4) == S_OK && v2.lVal == 2);
    check("VariantChangeType R8 to BSTR", VariantChangeType(&v2, &v, 0, VT_BSTR) == S_OK && v2.vt == VT_BSTR
        && !wcscmp(v2.bstrVal, L"2.5"));
    check("VariantChangeType BSTR to R8 in place", VariantChangeType(&v2, &v2, 0, VT_R8) == S_OK && v2.dblVal == 2.5);
    v.vt = VT_I4;
    v.lVal = 100000;
    hr = VariantChangeType(&v2, &v, 0, VT_I2);
    checkv("VariantChangeType overflow", hr == DISP_E_OVERFLOW, hr);
    v.vt = VT_BOOL;
    v.boolVal = VARIANT_TRUE;
    check("VariantChangeType BOOL to BSTR", VariantChangeType(&v2, &v, 0, VT_BSTR) == S_OK && !wcscmp(v2.bstrVal, L"True"));
    VariantClear(&v2);

    bd[0].cElements = 3;
    bd[0].lLbound = 1;
    bd[1].cElements = 4;
    bd[1].lLbound = 0;
    sa = SafeArrayCreate(VT_I4, 2, bd);
    check("SafeArrayCreate", sa && SafeArrayGetDim(sa) == 2 && SafeArrayGetElemsize(sa) == 4);
    check("SafeArrayGetLBound/UBound", SafeArrayGetLBound(sa, 1, &lo) == S_OK && lo == 1
        && SafeArrayGetUBound(sa, 2, &hi) == S_OK && hi == 3);
    idx[0] = 2;
    idx[1] = 3;
    x = 77;
    check("SafeArrayPutElement", SafeArrayPutElement(sa, idx, &x) == S_OK);
    x = 0;
    check("SafeArrayGetElement", SafeArrayGetElement(sa, idx, &x) == S_OK && x == 77);
    check("the first index varies fastest", ((LONG *)sa->pvData)[1 + 3 * 3] == 77);
    idx[0] = 4;
    check("an index out of range", SafeArrayGetElement(sa, idx, &x) == DISP_E_BADINDEX);
    check("SafeArrayDestroy", SafeArrayDestroy(sa) == S_OK);
    sa = SafeArrayCreateVector(VT_BSTR, 0, 2);
    idx[0] = 1;
    b = SysAllocString(L"kept");
    check("SafeArrayPutElement of a BSTR copies it", SafeArrayPutElement(sa, idx, b) == S_OK
        && ((BSTR *)sa->pvData)[1] != b);
    SysFreeString(b);
    bd[0].cElements = 5;
    bd[0].lLbound = 0;
    check("SafeArrayRedim", SafeArrayRedim(sa, bd) == S_OK && SafeArrayGetUBound(sa, 1, &hi) == S_OK && hi == 4
        && !wcscmp(((BSTR *)sa->pvData)[1], L"kept") && ((BSTR *)sa->pvData)[4] == NULL);
    check("SafeArrayDestroy of BSTRs", SafeArrayDestroy(sa) == S_OK);
    CoUninitialize();
}

/* Functions rs2 lacks: the polite stubs. */
WINBASEAPI BOOL WINAPI GetNumaHighestNodeNumber(PULONG);

static void stubs(void)
{
    GUID g = {0};
    WSADATA wsa;
    ULONG node = 7;
    DWORD dummy;
    HMODULE h;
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
    /* An OLE32 function W32OLE lacks: E_NOTIMPL. */
    hr = CoRegisterClassObject(&g, NULL, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE, &dummy);
    checkv("CoRegisterClassObject: E_NOTIMPL", hr == E_NOTIMPL, hr);
    /* VERSION: no version for a file that is not a PE file; COMCTL32
     * (W32CCTL) says 5.81, as programs that check for 4.71 want. */
    check("GetFileVersionInfoSizeA of an OS/2 DLL: 0", GetFileVersionInfoSizeA("C:\\OS2\\DLL\\W32KERN.DLL", &dummy) == 0);
    {
        DWORD n = GetFileVersionInfoSizeA("comctl32.dll", &dummy);
        char *vb = n ? malloc(n) : NULL;
        VS_FIXEDFILEINFO *fi = NULL;
        char *s = NULL;
        UINT len = 0;
        check("GetFileVersionInfoSizeA(comctl32)", n > 0);
        check("GetFileVersionInfoA(comctl32)", vb && GetFileVersionInfoA("comctl32.dll", 0, n, vb));
        check("VerQueryValueA(\\): COMCTL32 5.81", vb && VerQueryValueA(vb, "\\", (void **)&fi, &len) && len == sizeof *fi
            && fi->dwSignature == 0xfeef04bd && fi->dwFileVersionMS == MAKELONG(81, 5));
        check("VerQueryValueA(FileVersion)", vb && VerQueryValueA(vb, "\\StringFileInfo\\040904B0\\FileVersion", (void **)&s, &len)
            && strcmp(s, "5.81.4704.1100") == 0);
        free(vb);
    }
    /* A DLL rs2 has none of: WS2_32. */
    r = WSAStartup(MAKEWORD(2, 2), &wsa);
    checkv("WSAStartup: WSASYSNOTREADY", r == WSASYSNOTREADY, r);
    /* A system DLL rs2 has only stubs for is loaded as on Windows (VCL's
     * CommCtrl finds COMCTL32 with GetModuleHandle), its functions are
     * the stubs; a DLL nobody has is not; in a DLL rs2 implements, a
     * missing function is NULL (programs probe for optional calls). */
    h = LoadLibraryA("WS2_32.DLL");
    check("LoadLibraryA(WS2_32)", h != NULL && GetModuleHandleA("ws2_32.dll") == h);
    check("GetProcAddress of a stub", GetProcAddress(h, "WSAStartup") != NULL && GetProcAddress(h, "NoSuchFunction") == NULL);
    check("LoadLibraryA(NOSUCH) fails", LoadLibraryA("NOSUCH.DLL") == NULL && GetLastError() == ERROR_MOD_NOT_FOUND);
    check("GetProcAddress of a missing function", GetProcAddress(GetModuleHandleA("KERNEL32"), "GetNumaHighestNodeNumber") == NULL);
    check("LoadLibraryA(ADVAPI32)", LoadLibraryA("ADVAPI32.DLL") != NULL);
    /* COMCTL32 is W32CCTL; what it lacks is the stubs (Delphi's CommCtrl
     * calls FlatSB_* found so without a check). */
    h = LoadLibraryA("COMCTL32.DLL");
    check("LoadLibraryA(COMCTL32)", h != NULL && GetProcAddress(h, "ImageList_Create") != NULL);
    check("GetProcAddress(COMCTL32) of a stub", GetProcAddress(h, "FlatSB_GetScrollPos") != NULL);
}

int main(void)
{
    char b[80];
    registry();
    security();
    crypto();
    ole();
    stubs();
    snprintf(b, sizeof b, "adv32 done: %d failure(s) in %d checks", failures, checks);
    say(b);
    return failures;
}
