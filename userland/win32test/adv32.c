/* ADV32: tests of rs2's ADVAPI32 (W32ADV.DLL) and of the polite stubs
 * (W32STUB.DLL) for functions and DLLs rs2 lacks, and of OLE32 and
 * OLEAUT32's basics (W32OLE.DLL), of some of COMCTL32's controls
 * (W32CCTL.DLL), of Winsock (W32SOCK.DLL) and of SHELL32's namespace
 * and calls (W32SHELL.DLL), of KERNEL32's INI files, file mappings
 * and debug API, of MSXML's DOM (W32XML.DLL), and of type libraries and
 * out-of-process COM (com/adv32com.c) (docs/WIN32.md). Each
 * failed check prints a line (also to the debugger output, rs2's kernel
 * log), then "adv32 done: N failure(s) in M checks"; the exit code is N.
 * Built with MinGW-w64 (build.sh).
 */
#define COBJMACROS
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <shlwapi.h>
#include <setupapi.h>
#include <rpc.h>
#include <sddl.h>
#include <commctrl.h>
#include <richedit.h>
#include <ole2.h>
#include <shlobj.h>
#include <shellapi.h>
#include <tlhelp32.h>
#include <oleauto.h>
#include <olectl.h>
#include <urlmon.h>
#include <msxml2.h>
#include <tom.h>
#include <richole.h>
#include <fdi.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN64
#define EIP Rip
#define SELF "ADV64.EXE"
#else
#define EIP Eip
#define SELF "ADV32.EXE"
#endif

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
    {
        /* A token lowered to medium integrity, and a process with it (as
         * JetBrains' jetbrainsd starts itself). */
        static BYTE lb[64];
        TOKEN_MANDATORY_LABEL *l = (TOKEN_MANDATORY_LABEL *)lb;
        SID_IDENTIFIER_AUTHORITY sa = { { 0, 0, 0, 0, 0, 16 } };
        TOKEN_MANDATORY_LABEL m = { { 0, SE_GROUP_INTEGRITY } };
        HANDLE low = 0;
        WCHAR me[MAX_PATH], cmd[MAX_PATH + 20];
        STARTUPINFOW si = { sizeof si };
        PROCESS_INFORMATION pi = { 0 };
        DWORD code = 0;
        check("TokenIntegrityLevel: high", GetTokenInformation(t, TokenIntegrityLevel, lb, sizeof lb, &ret) && *GetSidSubAuthority(l->Label.Sid, 0) == 0x3000);
        AllocateAndInitializeSid(&sa, 1, 0x2000, 0, 0, 0, 0, 0, 0, 0, &m.Label.Sid);
        check("... of a token made medium", DuplicateTokenEx(t, MAXIMUM_ALLOWED, 0, SecurityImpersonation, TokenPrimary, &low)
            && SetTokenInformation(low, TokenIntegrityLevel, &m, sizeof m + GetLengthSid(m.Label.Sid))
            && GetTokenInformation(low, TokenIntegrityLevel, lb, sizeof lb, &ret) && *GetSidSubAuthority(l->Label.Sid, 0) == 0x2000);
        check("... and not the other", GetTokenInformation(t, TokenIntegrityLevel, lb, sizeof lb, &ret) && *GetSidSubAuthority(l->Label.Sid, 0) == 0x3000);
        GetModuleFileNameW(0, me, MAX_PATH);
        wsprintfW(cmd, L"\"%s\" integrity", me);
        if (CreateProcessWithTokenW(low, 0, me, cmd, 0, 0, 0, &si, &pi)) {
            WaitForSingleObject(pi.hProcess, 20000);
            GetExitCodeProcess(pi.hProcess, &code);
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
        check("CreateProcessWithTokenW: the program and what it starts have it", code == 0x22);
        FreeSid(m.Label.Sid);
        CloseHandle(low);
    }
    {
        /* The groups of a user logged on at the screen: MAPI looks for
         * INTERACTIVE, else it takes itself for a service. */
        static BYTE gbuf[512];
        TOKEN_GROUPS *g = (TOKEN_GROUPS *)gbuf;
        SID_IDENTIFIER_AUTHORITY ntauth = {SECURITY_NT_AUTHORITY};
        PSID inter = NULL;
        DWORD k;
        int found = 0;
        AllocateAndInitializeSid(&ntauth, 1, SECURITY_INTERACTIVE_RID, 0, 0, 0, 0, 0, 0, 0, &inter);
        if (GetTokenInformation(t, TokenGroups, gbuf, sizeof gbuf, &ret))
            for (k = 0; k < g->GroupCount; k++)
                found |= IsValidSid(g->Groups[k].Sid) && EqualSid(g->Groups[k].Sid, inter);
        check("TokenGroups has INTERACTIVE (S-1-5-4)", found);
        FreeSid(inter);
    }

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
    check("VariantChangeType BOOL to BSTR", VariantChangeType(&v2, &v, 0, VT_BSTR) == S_OK && !wcscmp(v2.bstrVal, L"-1"));
    check("VariantChangeType BOOL to BSTR, VARIANT_ALPHABOOL", VariantChangeType(&v2, &v, VARIANT_ALPHABOOL, VT_BSTR) == S_OK && !wcscmp(v2.bstrVal, L"True"));
    VariantClear(&v2);
    /* OLEAUT32 2.20's types: VT_I1, VT_UI2, VT_UI4 and VT_DECIMAL. */
    {
        CHAR c = 0;
        USHORT us = 0;
        ULONG ul = 0;
        DECIMAL d;
        double r = 0;
        BSTR b = NULL;
        NUMPARSE np;
        BYTE dig[30];

        check("VarI1FromI4, and its overflow", VarI1FromI4(-100, &c) == S_OK && c == -100
            && VarI1FromI4(200, &c) == DISP_E_OVERFLOW);
        check("VarUI2FromStr, VarUI4FromR8 (half to even)", VarUI2FromStr(L"65535", 0, 0, &us) == S_OK && us == 65535
            && VarUI4FromR8(2.5, &ul) == S_OK && ul == 2);
        check("VarDecFromStr, VarR8FromDec", VarDecFromStr(L"-12.75", 0, 0, &d) == S_OK && d.sign == DECIMAL_NEG
            && d.scale == 2 && d.Lo32 == 1275 && VarR8FromDec(&d, &r) == S_OK && r == -12.75);
        /* Into a variant that is VT_DECIMAL already (as Jet does). */
        {
            VARIANT w;
            V_VT(&w) = VT_DECIMAL;
            check("VarDecFromStr leaves the reserved word", VarDecFromStr(L"1", 0x409, LOCALE_NOUSEROVERRIDE, &V_DECIMAL(&w)) == S_OK
                && V_VT(&w) == VT_DECIMAL && V_DECIMAL(&w).Lo64 == 1);
        }
        check("VarBstrFromDec", VarBstrFromDec(&d, 0, 0, &b) == S_OK && b && !wcscmp(b, L"-12.75"));
        SysFreeString(b);
        v.decVal = d; /* the whole VARIANT: its type goes in after */
        v.vt = VT_DECIMAL;
        check("VariantChangeType DECIMAL to I4 (rounds)", VariantChangeType(&v2, &v, 0, VT_I4) == S_OK && v2.lVal == -13);
        np.cDig = 30;
        np.dwInFlags = NUMPRS_STD;
        check("VarParseNumFromStr", VarParseNumFromStr(L" -1,234.50", 0, 0, &np, dig) == S_OK && np.cDig == 5
            && np.nPwr10 == -1 && (np.dwOutFlags & NUMPRS_NEG) && np.cchUsed == 10);
        check("VarNumFromParseNum: the smallest type allowed", VarNumFromParseNum(&np, dig, VTBIT_I4 | VTBIT_R8, &v2) == S_OK
            && v2.vt == VT_R8 && v2.dblVal == -1234.5);
        np.cDig = 30;
        check("... a whole number as VT_I2", VarParseNumFromStr(L"300", 0, 0, &np, dig) == S_OK
            && VarNumFromParseNum(&np, dig, VTBIT_I1 | VTBIT_I2 | VTBIT_I4, &v2) == S_OK && v2.vt == VT_I2 && v2.iVal == 300);
    }
    {
        /* PROPVARIANTs: task-memory strings, vectors, BLOBs (OLE32). */
        PROPVARIANT a, c;
        static char *strs[2] = { "one", "two" };
        static BYTE blob[3] = { 1, 2, 3 };
        PropVariantInit(&a);
        a.vt = VT_LPWSTR;
        a.pwszVal = CoTaskMemAlloc(8);
        memcpy(a.pwszVal, L"abc", 8);
        check("PropVariantCopy VT_LPWSTR copies the string", PropVariantCopy(&c, &a) == S_OK && c.vt == VT_LPWSTR
            && c.pwszVal != a.pwszVal && !wcscmp(c.pwszVal, L"abc"));
        check("PropVariantClear", PropVariantClear(&a) == S_OK && a.vt == VT_EMPTY && PropVariantClear(&c) == S_OK);
        a.vt = VT_VECTOR | VT_LPSTR;
        a.calpstr.cElems = 2;
        a.calpstr.pElems = strs;
        check("PropVariantCopy VT_VECTOR | VT_LPSTR", PropVariantCopy(&c, &a) == S_OK && c.calpstr.cElems == 2
            && c.calpstr.pElems != strs && c.calpstr.pElems[1] != strs[1] && !strcmp(c.calpstr.pElems[1], "two"));
        PropVariantClear(&c);
        a.vt = VT_BLOB;
        a.blob.cbSize = 3;
        a.blob.pBlobData = blob;
        check("PropVariantCopy VT_BLOB, then FreePropVariantArray", PropVariantCopy(&c, &a) == S_OK
            && c.blob.pBlobData != blob && c.blob.pBlobData[2] == 3 && FreePropVariantArray(1, &c) == S_OK && c.vt == VT_EMPTY);
    }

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
    /* A descriptor and its data made separately (MIDAS.DLL does). */
    sa = NULL;
    check("SafeArrayAllocDescriptor", SafeArrayAllocDescriptor(1, &sa) == S_OK && sa && sa->cDims == 1);
    if (sa) {
        sa->cbElements = 4;
        sa->rgsabound[0].cElements = 8;
        sa->rgsabound[0].lLbound = 0;
        check("SafeArrayAllocData", SafeArrayAllocData(sa) == S_OK && sa->pvData != NULL);
        /* Copied as it is, with no element type (Delphi's VarCopy of a
         * MIDAS data packet, as a dbExpress provider applies updates). */
        {
            SAFEARRAY *c = NULL;
            ((int *)sa->pvData)[7] = 1234;
            check("SafeArrayCopy of a descriptor without an element type", SafeArrayCopy(sa, &c) == S_OK && c
                && c->cbElements == 4 && c->rgsabound[0].cElements == 8 && c->pvData != sa->pvData && ((int *)c->pvData)[7] == 1234);
            if (c)
                SafeArrayDestroy(c);
            check("SafeArrayUnlock of an array not locked: E_UNEXPECTED", SafeArrayUnlock(sa) == E_UNEXPECTED);
        }
        check("SafeArrayDestroyData", SafeArrayDestroyData(sa) == S_OK && sa->pvData == NULL);
        check("SafeArrayDestroyDescriptor", SafeArrayDestroyDescriptor(sa) == S_OK);
    }
    /* OLEAUT32 by ordinal, Windows' numbers (MIDAS.DLL imports so). */
    {
        HMODULE oa = GetModuleHandleA("OLEAUT32.DLL");
        check("OLEAUT32 #2 is SysAllocString, #37 SafeArrayAllocData", oa
            && GetProcAddress(oa, (LPCSTR)2) == GetProcAddress(oa, "SysAllocString")
            && GetProcAddress(oa, (LPCSTR)37) == GetProcAddress(oa, "SafeArrayAllocData"));
    }
    CoUninitialize();
}

/* Functions rs2 lacks: the polite stubs. */
WINBASEAPI BOOL WINAPI GetNumaProximityNode(ULONG, PUCHAR);

static void stubs(void)
{
    GUID g = {0};
    UCHAR node = 7;
    DWORD dummy;
    HMODULE h;
    HRESULT hr;
    int r;

    /* A function W32KERN lacks, with arguments to pop: the stack must
     * come back intact (a wrong pop would lose `node`'s frame). */
    SetLastError(0);
    r = GetNumaProximityNode(1, &node);
    check("a missing KERNEL32 function fails", !r && GetLastError() == ERROR_CALL_NOT_IMPLEMENTED && node == 7);
    SetLastError(0);
    check("ImpersonateLoggedOnUser of no token fails", !ImpersonateLoggedOnUser(NULL) && GetLastError() == ERROR_INVALID_HANDLE);
    /* LogonUser: rs2 has one user (ERROR_LOGON_FAILURE). */
    {
        HANDLE tok = NULL;
        check("LogonUserA fails", !LogonUserA("user", ".", "x", LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, &tok)
            && GetLastError() == ERROR_LOGON_FAILURE && tok == NULL);
    }
    {
        void *obj = NULL;
        hr = BindMoniker(NULL, 0, &IID_IUnknown, &obj);
        checkv("BindMoniker of none: E_INVALIDARG", hr == E_INVALIDARG, hr);
    }
    /* Monikers: a bind context, the running object table, a file moniker
     * that binds to the object registered under its name. */
    {
        IBindCtx *bc = NULL;
        IRunningObjectTable *rot = NULL;
        IMoniker *mk = NULL, *mk2 = NULL;
        IUnknown *got = NULL, *obj = NULL;
        LPOLESTR name = NULL;
        DWORD cookie = 0;

        CreateStreamOnHGlobal(NULL, TRUE, (IStream **)&obj);
        hr = CreateBindCtx(0, &bc);
        checkv("CreateBindCtx", hr == S_OK && bc, hr);
        check("GetRunningObjectTable, CreateFileMoniker", GetRunningObjectTable(0, &rot) == S_OK && rot
            && CreateFileMoniker(L"C:\\ROT\\Book1.xls", &mk) == S_OK && mk);
        if (bc && rot && mk && obj) {
            check("IMoniker::GetDisplayName", IMoniker_GetDisplayName(mk, bc, NULL, &name) == S_OK && name
                && lstrcmpW(name, L"C:\\ROT\\Book1.xls") == 0);
            CoTaskMemFree(name);
            check("IRunningObjectTable::Register, IsRunning (another moniker, case blind)",
                IRunningObjectTable_Register(rot, 0, obj, mk, &cookie) == S_OK && cookie
                && CreateFileMoniker(L"c:\\rot\\BOOK1.XLS", &mk2) == S_OK && IRunningObjectTable_IsRunning(rot, mk2) == S_OK);
            check("IMoniker::BindToObject: the registered object",
                IMoniker_BindToObject(mk2, bc, NULL, &IID_IUnknown, (void **)&got) == S_OK && got == obj);
            if (got)
                IUnknown_Release(got);
            check("IRunningObjectTable::Revoke", IRunningObjectTable_Revoke(rot, cookie) == S_OK
                && IRunningObjectTable_IsRunning(rot, mk2) == S_FALSE);
        }
        if (mk2)
            IMoniker_Release(mk2);
        if (mk)
            IMoniker_Release(mk);
        if (rot)
            IRunningObjectTable_Release(rot);
        if (bc)
            IBindCtx_Release(bc);
        if (obj)
            IUnknown_Release(obj);
    }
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
    /* A system DLL rs2 has only stubs for is loaded as on Windows (VCL's
     * CommCtrl finds COMCTL32 with GetModuleHandle), its functions are
     * the stubs; a DLL nobody has is not; in a DLL rs2 implements, a
     * missing function is NULL (programs probe for optional calls). */
    h = LoadLibraryA("WINMM.DLL");
    check("LoadLibraryA(WINMM)", h != NULL && GetModuleHandleA("winmm.dll") == h);
    check("GetProcAddress of a stub", GetProcAddress(h, "PlaySoundA") != NULL && GetProcAddress(h, "NoSuchFunction") == NULL);
    check("LoadLibraryA(NOSUCH) fails", LoadLibraryA("NOSUCH.DLL") == NULL && GetLastError() == ERROR_MOD_NOT_FOUND);
    check("GetProcAddress of a missing function", GetProcAddress(GetModuleHandleA("KERNEL32"), "GetNumaProximityNode") == NULL && GetLastError() == ERROR_PROC_NOT_FOUND);
    {
        /* GetModuleHandleEx by address: the module whose image holds it,
         * none for memory outside every image. */
        static const char in_image[] = "adv32";
        HMODULE m = NULL, m2 = (HMODULE)1;
        void *heap = VirtualAlloc(NULL, 0x1000, MEM_COMMIT, PAGE_READWRITE);
        BOOL r = GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, in_image, &m);
        check("GetModuleHandleExA of an address in the program's image: the program", r && m == GetModuleHandleA(NULL));
        r = GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, (LPCSTR)heap, &m2);
        checkv("GetModuleHandleExA of memory in no module fails", !r && m2 == NULL, (long)(UINT_PTR)m2);
        VirtualFree(heap, 0, MEM_RELEASE);
    }
    check("LoadLibraryA(ADVAPI32)", LoadLibraryA("ADVAPI32.DLL") != NULL);
    /* COMCTL32 is W32CCTL; what it lacks is the stubs (Delphi's CommCtrl
     * calls FlatSB_* found so without a check). */
    h = LoadLibraryA("COMCTL32.DLL");
    check("LoadLibraryA(COMCTL32)", h != NULL && GetProcAddress(h, "ImageList_Create") != NULL);
    check("GetProcAddress(COMCTL32) of a stub", GetProcAddress(h, "FlatSB_GetScrollPos") != NULL);
    /* ODBC's driver manager (ODBC32.EXE tests it): its handles, not its
     * stubs (the BDE asks for it this way and goes on to call it). */
    h = LoadLibraryA("ODBC32.DLL");
    {
        short (WINAPI *alloc)(void **) = h ? (void *)GetProcAddress(h, "SQLAllocEnv") : NULL;
        short (WINAPI *release)(void *) = h ? (void *)GetProcAddress(h, "SQLFreeEnv") : NULL;
        void *env = NULL;
        check("LoadLibraryA(ODBC32) is the driver manager", alloc && release && alloc(&env) == 0 && env && release(env) == 0);
    }
}

/* Byte-range locks (LockFile, LockFileEx): another handle's lock keeps
 * this one from reading or locking the range. */
static void file_locks(void)
{
    char tmp[MAX_PATH], path[MAX_PATH], b[16] = "0123456789abcdef";
    DWORD n;
    HANDLE a, c;
    OVERLAPPED ov;

    GetTempPathA(sizeof tmp, tmp);
    snprintf(path, sizeof path, "%sADV32LCK.TMP", tmp);
    a = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, CREATE_ALWAYS, 0, NULL);
    c = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL);
    check("file locks: two handles", a != INVALID_HANDLE_VALUE && c != INVALID_HANDLE_VALUE);
    WriteFile(a, b, 16, &n, NULL);
    check("LockFile", LockFile(a, 4, 0, 4, 0));
    SetFilePointer(c, 0, NULL, FILE_BEGIN);
    check("ReadFile across another handle's lock fails", !ReadFile(c, b, 16, &n, NULL) && GetLastError() == ERROR_LOCK_VIOLATION);
    check("LockFile of a locked range fails", !LockFile(c, 6, 0, 1, 0) && GetLastError() == ERROR_LOCK_VIOLATION);
    check("LockFile of another range", LockFile(c, 8, 0, 2, 0) && UnlockFile(c, 8, 0, 2, 0));
    check("UnlockFile", UnlockFile(a, 4, 0, 4, 0));
    SetFilePointer(c, 0, NULL, FILE_BEGIN);
    check("ReadFile after the unlock", ReadFile(c, b, 16, &n, NULL) && n == 16);
    memset(&ov, 0, sizeof ov);
    ov.Offset = 2;
    check("LockFileEx shared", LockFileEx(a, 0, 0, 2, 0, &ov));
    check("LockFileEx shared, a second", LockFileEx(c, LOCKFILE_FAIL_IMMEDIATELY, 0, 2, 0, &ov));
    check("LockFileEx exclusive over shared fails", !LockFileEx(c, LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &ov));
    check("UnlockFileEx", UnlockFileEx(a, 0, 2, 0, &ov) && UnlockFileEx(c, 0, 2, 0, &ov));
    CloseHandle(a);
    CloseHandle(c);
    DeleteFileA(path);
}

/* Visual C++'s __try/__except/__finally (_except_handler3 in MSVCRT): a
 * function laid out as the compiler does it. msvc_seh() faults in a
 * __finally block's __try inside an __except block's __try; the filter
 * takes the access violation, the __finally runs, the __except block
 * returns 1. */
#ifndef _WIN64
void *eh3;
int seh_finally_ran;
int msvc_seh(void);
__asm__(
    ".intel_syntax noprefix\n"
    "_msvc_seh:\n"
    "push ebp\n"
    "mov ebp, esp\n"
    "push -1\n"
    "push offset _seh_scope\n"
    "push dword ptr [_eh3]\n"
    "push dword ptr fs:[0]\n"
    "mov fs:[0], esp\n"
    "sub esp, 8\n"
    "push ebx\n"
    "push esi\n"
    "push edi\n"
    "mov [ebp-0x18], esp\n"
    "mov dword ptr [ebp-4], 0\n"
    "mov dword ptr [ebp-4], 1\n"
    "xor eax, eax\n"
    "mov eax, [eax]\n"
    "mov eax, 2\n"
    "jmp 2f\n"
    "_seh_filter:\n"
    "mov eax, [ebp-0x14]\n"
    "mov eax, [eax]\n"
    "mov eax, [eax]\n"
    "cmp eax, 0xC0000005\n"
    "sete al\n"
    "movzx eax, al\n"
    "ret\n"
    "_seh_finally:\n"
    "inc dword ptr [_seh_finally_ran]\n"
    "ret\n"
    "_seh_except:\n"
    "mov esp, [ebp-0x18]\n"
    "mov dword ptr [ebp-4], -1\n"
    "mov eax, 1\n"
    "2:\n"
    "mov ecx, [ebp-0x10]\n"
    "mov fs:[0], ecx\n"
    "pop edi\n"
    "pop esi\n"
    "pop ebx\n"
    "mov esp, ebp\n"
    "pop ebp\n"
    "ret\n"
    ".section .rdata,\"dr\"\n"
    "_seh_scope:\n"
    ".long -1, _seh_filter, _seh_except\n"
    ".long 0, 0, _seh_finally\n"
    ".text\n"
    ".att_syntax\n");
#endif

/* A thread created suspended runs only when resumed. */
static volatile LONG susp_ran;
static DWORD WINAPI susp_thread(void *p)
{
    (void)p;
    InterlockedIncrement(&susp_ran);
    return 7;
}

static void suspended_thread(void)
{
    DWORD tid, code = 0;
    HANDLE h = CreateThread(NULL, 0, susp_thread, NULL, CREATE_SUSPENDED, &tid);
    check("CreateThread(CREATE_SUSPENDED)", h != NULL);
    Sleep(300);
    check("a suspended thread does not run", susp_ran == 0);
    ResumeThread(h);
    check("it runs when resumed", WaitForSingleObject(h, 5000) == WAIT_OBJECT_0 && susp_ran == 1
        && GetExitCodeThread(h, &code) && code == 7);
    CloseHandle(h);
}

static void msvcrt_more(void)
{
    HMODULE crt = LoadLibraryA("MSVCRT.DLL");
    double (*ftol_in)(void);
    char t[32] = "AB_XXXXXX";
    char *(*mktemp_)(char *);
#ifndef _WIN64
    eh3 = crt ? (void *)GetProcAddress(crt, "_except_handler3") : NULL;
    check("MSVCRT _except_handler3", eh3 != NULL);
    if (eh3) {
        int r = msvc_seh();
        checkv("__except block after an access violation", r == 1, r);
        check("__finally ran on the way", seh_finally_ran == 1);
    }
    check("MSVCRT _ftol, _adjust_fdiv, _sys_errlist", crt && GetProcAddress(crt, "_ftol") && GetProcAddress(crt, "_adjust_fdiv")
        && GetProcAddress(crt, "_sys_errlist") && GetProcAddress(crt, "_sys_nerr"));
#endif
    mktemp_ = crt ? (void *)GetProcAddress(crt, "_mktemp") : NULL;
    check("_mktemp", mktemp_ && mktemp_(t) == t && t[3] == 'a' && strchr(t, 'X') == NULL);
    (void)ftol_in;
}

/* What the controls tell their parent. */
static UINT last_notify, notifies, heights, shows, tips_created;
static int veto;
static WPARAM last_vscroll, last_hscroll;
static UINT hscrolls, commands, asyncs, combo_measures;
static WPARAM async_w;
static LPARAM async_l;
static WPARAM last_command;

static LRESULT CALLBACK parent_proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_NOTIFY) {
        NMHDR *n = (NMHDR *)l;
        last_notify = n->code;
        notifies++;
        if (n->code == RBN_HEIGHTCHANGE)
            heights++;
        if (n->code == NM_TOOLTIPSCREATED)
            tips_created++;
        if (n->code == UDN_DELTAPOS && veto)
            return 1;
        if (n->code == LVN_GETDISPINFOA) {
            NMLVDISPINFOA *d = (NMLVDISPINFOA *)l;
            if (d->item.iSubItem == 1 && (d->item.mask & LVIF_TEXT))
                lstrcpynA(d->item.pszText, "asked", d->item.cchTextMax);
        }
        if (n->code == TTN_GETDISPINFOA) {
            NMTTDISPINFOA *d = (NMTTDISPINFOA *)l;
            snprintf(d->szText, sizeof d->szText, "callback %u", (unsigned)n->idFrom);
        }
        if (n->code == TTN_SHOW)
            shows++;
        return 0;
    }
    if (m == WM_VSCROLL) {
        last_vscroll = w;
        return 0;
    }
    if (m == WM_MEASUREITEM && ((MEASUREITEMSTRUCT *)l)->CtlType == ODT_COMBOBOX) {
        combo_measures++;
        ((MEASUREITEMSTRUCT *)l)->itemHeight = 20;
        return TRUE;
    }
    if (m == WM_USER + 1) {
        async_w = w;
        async_l = l;
        asyncs++;
        return 0;
    }
    if (m == WM_COMMAND) {
        last_command = w;
        commands++;
        return 0;
    }
    if (m == WM_HSCROLL) {
        last_hscroll = w;
        hscrolls++;
        return 0;
    }
    return DefWindowProcA(h, m, w, l);
}

static void text_is(const char *what, HWND h, const char *want)
{
    char b[64];
    GetWindowTextA(h, b, sizeof b);
    check(what, strcmp(b, want) == 0);
    if (strcmp(b, want) != 0) {
        char m[160];
        snprintf(m, sizeof m, "adv32:   (got \"%s\", wanted \"%s\")", b, want);
        say(m);
    }
}

/* Run the message loop until `*n` passes `want` (or two seconds). */
static void pump_until(volatile UINT *n, UINT want)
{
    DWORD t0 = GetTickCount();
    MSG msg;
    while (*n < want && GetTickCount() - t0 < 2000) {
        while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
        Sleep(10);
    }
}

/* A listening socket on 127.0.0.1 (a port of the system's); its port. */
static SOCKET listener(u_short *port)
{
    struct sockaddr_in a;
    int len = sizeof a;
    SOCKET s = socket(AF_INET, SOCK_STREAM, 0);
    memset(&a, 0, sizeof a);
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = inet_addr("127.0.0.1");
    if (s == INVALID_SOCKET || bind(s, (struct sockaddr *)&a, sizeof a) != 0 || listen(s, 5) != 0 || getsockname(s, (struct sockaddr *)&a, &len) != 0)
        return INVALID_SOCKET;
    *port = a.sin_port;
    return s;
}

static SOCKET connect_to(u_short port)
{
    struct sockaddr_in a;
    SOCKET c = socket(AF_INET, SOCK_STREAM, 0);
    memset(&a, 0, sizeof a);
    a.sin_family = AF_INET;
    a.sin_port = port;
    a.sin_addr.s_addr = inet_addr("127.0.0.1");
    if (connect(c, (struct sockaddr *)&a, sizeof a) != 0) {
        closesocket(c);
        return INVALID_SOCKET;
    }
    return c;
}

/* Winsock (W32SOCK.DLL, over rs2's TCP/IP): the database, a TCP
 * connection and UDP over the loopback, select, non-blocking sockets,
 * WSAAsyncSelect and WSAEventSelect. */
static void winsock(HWND wnd)
{
    WSADATA wsa;
    struct hostent *he;
    struct servent *se;
    struct protoent *pe;
    struct addrinfo hints, *ai = NULL;
    struct sockaddr_in a, from;
    char host[128], buf[64];
    SOCKET ls, c, s, u;
    u_short port;
    u_long on = 1;
    fd_set rd;
    struct timeval tv = { 1, 0 };
    int r, len;
    WSAEVENT ev;
    WSANETWORKEVENTS ne;

    {
        /* Indy's WSADATA is a packed 398-byte record: nothing past
           iMaxUdpDg (394 bytes) is written. (x64's has other offsets.) */
        const int end = sizeof(void *) == 8 ? 402 : 394;
        unsigned char raw[408];
        memset(raw, 0xaa, sizeof raw);
        WSAStartup(MAKEWORD(2, 2), (WSADATA *)raw);
        check("WSAStartup writes no more than 394 bytes", raw[end] == 0xaa && raw[end + 3] == 0xaa && raw[end + 5] == 0xaa && raw[0] == 2);
        WSACleanup();
    }
    r = WSAStartup(MAKEWORD(1, 1), &wsa);
    check("WSAStartup(1.1)", r == 0 && wsa.wVersion == MAKEWORD(1, 1) && wsa.wHighVersion == MAKEWORD(2, 2) && wsa.iMaxSockets > 0);
    r = WSAStartup(MAKEWORD(2, 2), &wsa);
    check("WSAStartup(2.2)", r == 0 && wsa.wVersion == MAKEWORD(2, 2) && strstr(wsa.szDescription, "Winsock") != NULL);
    check("WSAStartup(3.0): 2.2", WSAStartup(MAKEWORD(3, 0), &wsa) == 0 && wsa.wVersion == MAKEWORD(2, 2));
    WSACleanup();
    check("WSAStartup(0.9) fails", WSAStartup(MAKEWORD(0, 9), &wsa) == WSAVERNOTSUPPORTED);

    /* The database. */
    check("gethostname", gethostname(host, sizeof host) == 0 && host[0] != 0);
    he = gethostbyname("localhost");
    check("gethostbyname(localhost): 127.0.0.1", he && he->h_addrtype == AF_INET && he->h_length == 4 && he->h_addr_list[0] && ((struct in_addr *)he->h_addr_list[0])->s_addr == inet_addr("127.0.0.1"));
    {
        /* Delphi's Sockets unit passes sizeof(sockaddr) as the length. */
        struct sockaddr_in sa;
        memset(&sa, 0, sizeof sa);
        sa.sin_addr.s_addr = inet_addr("127.0.0.1");
        he = gethostbyaddr((const char *)&sa.sin_addr, sizeof sa, AF_INET);
        check("gethostbyaddr(127.0.0.1, a longer length): localhost", he != NULL && strcmp(he->h_name, "localhost") == 0);
    }
    check("inet_addr", inet_addr("10.1.2.3") == htonl(0x0a010203) && inet_addr("nonsense") == INADDR_NONE);
    a.sin_addr.s_addr = htonl(0xc0a80105);
    check("inet_ntoa", strcmp(inet_ntoa(a.sin_addr), "192.168.1.5") == 0);
    se = getservbyname("ftp", "tcp");
    check("getservbyname(ftp): 21", se && se->s_port == htons(21) && strcmp(se->s_proto, "tcp") == 0);
    se = getservbyport(htons(23), "tcp");
    check("getservbyport(23): telnet", se && strcmp(se->s_name, "telnet") == 0);
    pe = getprotobyname("udp");
    check("getprotobyname(udp): 17", pe && pe->p_proto == 17);
    check("htons/ntohl", htons(0x1234) == 0x3412 && ntohl(0x12345678) == 0x78563412);
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    r = getaddrinfo("127.0.0.1", "80", &hints, &ai);
    check("getaddrinfo", r == 0 && ai && ai->ai_family == AF_INET && ai->ai_socktype == SOCK_STREAM
          && ((struct sockaddr_in *)ai->ai_addr)->sin_port == htons(80) && ai->ai_next == NULL);
    if (ai)
        freeaddrinfo(ai);

    /* TCP over the loopback. */
    ls = listener(&port);
    check("socket, bind, listen, getsockname", ls != INVALID_SOCKET && port != 0);
    c = connect_to(port);
    check("connect", c != INVALID_SOCKET);
    len = sizeof from;
    s = accept(ls, (struct sockaddr *)&from, &len);
    check("accept", s != INVALID_SOCKET && from.sin_family == AF_INET && from.sin_addr.s_addr == inet_addr("127.0.0.1"));
    check("send", send(c, "hello", 5, 0) == 5);
    FD_ZERO(&rd);
    FD_SET(s, &rd);
    FD_SET(ls, &rd);
    r = select(0, &rd, NULL, NULL, &tv);
    check("select: the data's socket", r == 1 && FD_ISSET(s, &rd) && !FD_ISSET(ls, &rd));
    memset(buf, 0, sizeof buf);
    check("recv", recv(s, buf, sizeof buf, 0) == 5 && memcmp(buf, "hello", 5) == 0);
    check("ioctlsocket(FIONBIO)", ioctlsocket(s, FIONBIO, &on) == 0);
    r = recv(s, buf, sizeof buf, 0);
    checkv("non-blocking recv: WSAEWOULDBLOCK", r == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK, WSAGetLastError());
    check("GetLastError is WSAGetLastError", GetLastError() == WSAEWOULDBLOCK);
    send(c, "abc", 3, 0);
    FD_ZERO(&rd);
    FD_SET(s, &rd);
    select(0, &rd, NULL, NULL, &tv);
    on = 0;
    check("ioctlsocket(FIONREAD)", ioctlsocket(s, FIONREAD, &on) == 0 && on == 3);
    recv(s, buf, sizeof buf, 0);
    closesocket(c);
    FD_ZERO(&rd);
    FD_SET(s, &rd);
    check("select: readable when the peer closes", select(0, &rd, NULL, NULL, &tv) == 1);
    r = recv(s, buf, sizeof buf, 0);
    checkv("recv after the peer closed: 0", r == 0, r);
    closesocket(s);

    /* UDP. */
    u = socket(AF_INET, SOCK_DGRAM, 0);
    memset(&a, 0, sizeof a);
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = inet_addr("127.0.0.1");
    len = sizeof a;
    check("UDP bind", u != INVALID_SOCKET && bind(u, (struct sockaddr *)&a, sizeof a) == 0 && getsockname(u, (struct sockaddr *)&a, &len) == 0);
    check("sendto", sendto(u, "dgram", 5, 0, (struct sockaddr *)&a, sizeof a) == 5);
    len = sizeof from;
    memset(buf, 0, sizeof buf);
    check("recvfrom", recvfrom(u, buf, sizeof buf, 0, (struct sockaddr *)&from, &len) == 5 && memcmp(buf, "dgram", 5) == 0 && from.sin_port == a.sin_port);
    closesocket(u);

    /* WSAAsyncSelect: FD_ACCEPT, then FD_READ and FD_CLOSE on the socket
     * accepted (it has the listener's WSAAsyncSelect). */
    asyncs = 0;
    check("WSAAsyncSelect", WSAAsyncSelect(ls, wnd, WM_USER + 1, FD_ACCEPT | FD_READ | FD_CLOSE) == 0);
    c = connect_to(port);
    pump_until(&asyncs, 1);
    check("FD_ACCEPT", asyncs >= 1 && async_w == ls && WSAGETSELECTEVENT(async_l) == FD_ACCEPT && WSAGETSELECTERROR(async_l) == 0);
    s = accept(ls, NULL, NULL);
    asyncs = 0;
    send(c, "x", 1, 0);
    pump_until(&asyncs, 1);
    check("FD_READ", asyncs >= 1 && async_w == s && WSAGETSELECTEVENT(async_l) == FD_READ);
    recv(s, buf, sizeof buf, 0);
    asyncs = 0;
    closesocket(c);
    pump_until(&asyncs, 1);
    check("FD_CLOSE", asyncs >= 1 && async_w == s && WSAGETSELECTEVENT(async_l) == FD_CLOSE);
    closesocket(s);
    closesocket(ls);

    /* WSAEventSelect. */
    ls = listener(&port);
    ev = WSACreateEvent();
    check("WSAEventSelect", ev != WSA_INVALID_EVENT && WSAEventSelect(ls, ev, FD_ACCEPT) == 0);
    c = connect_to(port);
    r = WSAWaitForMultipleEvents(1, &ev, FALSE, 2000, FALSE);
    check("WSAWaitForMultipleEvents", r == WSA_WAIT_EVENT_0);
    memset(&ne, 0, sizeof ne);
    check("WSAEnumNetworkEvents: FD_ACCEPT", WSAEnumNetworkEvents(ls, ev, &ne) == 0 && (ne.lNetworkEvents & FD_ACCEPT) && ne.iErrorCode[FD_ACCEPT_BIT] == 0);
    check("and the event reset", WSAWaitForMultipleEvents(1, &ev, FALSE, 0, FALSE) == WSA_WAIT_TIMEOUT);
    WSACloseEvent(ev);
    closesocket(accept(ls, NULL, NULL));
    closesocket(c);

    /* A non-blocking connect is never done at once, however near the other
     * side is; FD_CONNECT follows. */
    {
        int i, late = 0, told = 0, writable = 0;
        WSAEventSelect(ls, NULL, 0);
        on = 0;
        ioctlsocket(ls, FIONBIO, &on);
        memset(&a, 0, sizeof a);
        a.sin_family = AF_INET;
        a.sin_addr.s_addr = inet_addr("127.0.0.1");
        a.sin_port = port;
        for (i = 0; i < 50; i++) {
            ev = WSACreateEvent();
            c = socket(AF_INET, SOCK_STREAM, 0);
            WSAEventSelect(c, ev, FD_CONNECT);
            r = connect(c, (struct sockaddr *)&a, sizeof a);
            late += r == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK;
            WSAWaitForMultipleEvents(1, &ev, FALSE, 2000, FALSE);
            memset(&ne, 0, sizeof ne);
            told += WSAEnumNetworkEvents(c, ev, &ne) == 0 && (ne.lNetworkEvents & FD_CONNECT) && ne.iErrorCode[FD_CONNECT_BIT] == 0;
            FD_ZERO(&rd);
            FD_SET(c, &rd);
            writable += select(0, NULL, &rd, NULL, &tv) == 1;
            WSACloseEvent(ev);
            s = accept(ls, NULL, NULL);
            closesocket(c);
            closesocket(s);
        }
        checkv("non-blocking connect: WSAEWOULDBLOCK, 50 times", late == 50, late);
        checkv("then FD_CONNECT", told == 50, told);
        checkv("and select says writable", writable == 50, writable);
        u = socket(AF_INET, SOCK_DGRAM, 0);
        on = 1;
        ioctlsocket(u, FIONBIO, &on);
        check("non-blocking UDP connect: at once", connect(u, (struct sockaddr *)&a, sizeof a) == 0);
        closesocket(u);
    }
    closesocket(ls);

    check("WSACleanup", WSACleanup() == 0 && WSACleanup() == 0);
    check("WSACleanup, once too often", WSACleanup() == SOCKET_ERROR && WSAGetLastError() == WSANOTINITIALISED);
}

/* COMCTL32's up-down control, rebar, progress bar, trackbar, tooltips,
 * hot key, month calendar and date/time picker (W32CCTL). */
/* A tiny AVI: 4x2 pels, 8 bits a pel (two colours), two frames. */
static void put32(unsigned char **p, DWORD v) { memcpy(*p, &v, 4); *p += 4; }
static void put4(unsigned char **p, const char *s) { memcpy(*p, s, 4); *p += 4; }
static int write_avi(const char *path)
{
    unsigned char b[512], *p = b, *riff, *hdrl, *strl, *movi;
    DWORD n;
    HANDLE f;
    int i, k;
    put4(&p, "RIFF"); riff = p; put32(&p, 0); put4(&p, "AVI ");
    put4(&p, "LIST"); hdrl = p; put32(&p, 0); put4(&p, "hdrl");
    put4(&p, "avih"); put32(&p, 56);
    put32(&p, 50000); for (i = 0; i < 3; i++) put32(&p, 0); put32(&p, 2); put32(&p, 0); put32(&p, 1); put32(&p, 0);
    put32(&p, 4); put32(&p, 2); for (i = 0; i < 4; i++) put32(&p, 0);
    put4(&p, "LIST"); strl = p; put32(&p, 0); put4(&p, "strl");
    put4(&p, "strf"); put32(&p, 40 + 8);
    put32(&p, 40); put32(&p, 4); put32(&p, 2); put32(&p, 1 | 8 << 16); put32(&p, 0); put32(&p, 8);
    put32(&p, 0); put32(&p, 0); put32(&p, 2); put32(&p, 0);
    put32(&p, 0x000000ff); put32(&p, 0x0000ff00);
    n = (DWORD)(p - strl - 4); memcpy(strl, &n, 4);
    n = (DWORD)(p - hdrl - 4); memcpy(hdrl, &n, 4);
    put4(&p, "LIST"); movi = p; put32(&p, 0); put4(&p, "movi");
    for (k = 0; k < 2; k++) {
        put4(&p, "00db"); put32(&p, 8);
        for (i = 0; i < 8; i++)
            *p++ = (unsigned char)((i + k) & 1);
    }
    n = (DWORD)(p - movi - 4); memcpy(movi, &n, 4);
    n = (DWORD)(p - riff - 4); memcpy(riff, &n, 4);
    f = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    if (f == INVALID_HANDLE_VALUE)
        return 0;
    WriteFile(f, b, (DWORD)(p - b), &n, NULL);
    CloseHandle(f);
    return 1;
}

static void controls(void)
{
    INITCOMMONCONTROLSEX icc = { sizeof icc, ICC_UPDOWN_CLASS | ICC_COOL_CLASSES | ICC_PROGRESS_CLASS | ICC_BAR_CLASSES | ICC_TAB_CLASSES | ICC_HOTKEY_CLASS | ICC_DATE_CLASSES };
    WNDCLASSA wc = { 0 };
    HWND parent, edit, ud, rb, btn, ed2, pb, tb, lb, tt, tbar;
    TOOLINFOA ti;
    HWND hk, mc, dtp, cb, cbx, lbx;
    COMBOBOXEXITEMA cbi;
    HIMAGELIST il;
    WCHAR wb[64];
    char buf[64];
    SYSTEMTIME s1, s2, rng[2];
    MCHITTESTINFO mh;
    TTHITTESTINFOA hti;
    char tbuf[80];
    PBRANGE pr;
    DWORD *pt;
    RECT r, r0, r1;
    BOOL err = TRUE;
    REBARBANDINFOA bi;
    RBHITTESTINFO ht;
    char text[16];
    LRESULT v;

    check("InitCommonControlsEx", InitCommonControlsEx(&icc));
    wc.lpfnWndProc = parent_proc;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "Adv32Parent";
    RegisterClassA(&wc);
    parent = CreateWindowA("Adv32Parent", "adv32", WS_OVERLAPPEDWINDOW, 0, 0, 500, 300, NULL, NULL, wc.hInstance, NULL);
    check("parent window", parent != NULL);

    /* The up-down control: it takes the window before it as its buddy
     * (UDS_AUTOBUDDY) and the right end of it (UDS_ALIGNRIGHT). */
    edit = CreateWindowA("EDIT", "", WS_CHILD | WS_VISIBLE, 10, 10, 80, 20, parent, (HMENU)1, wc.hInstance, NULL);
    ud = CreateWindowExA(0, UPDOWN_CLASSA, "", WS_CHILD | WS_VISIBLE | UDS_SETBUDDYINT | UDS_ALIGNRIGHT | UDS_ARROWKEYS | UDS_AUTOBUDDY,
                         0, 0, 16, 20, parent, (HMENU)2, wc.hInstance, NULL);
    check("up-down created", ud != NULL);
    check("UDS_AUTOBUDDY: the edit", (HWND)SendMessageA(ud, UDM_GETBUDDY, 0, 0) == edit);
    v = SendMessageA(ud, UDM_GETRANGE, 0, 0);
    checkv("UDM_GETRANGE: 100 to 0 at first", v == MAKELONG(0, 100), (long)v);
    GetWindowRect(edit, &r);
    checkv("UDS_ALIGNRIGHT: the buddy gives up the width", r.right - r.left == 64, r.right - r.left);
    GetWindowRect(ud, &r0);
    check("UDS_ALIGNRIGHT: the control at its right", r0.left == r.right && r0.bottom - r0.top == 20);
    SendMessageA(ud, UDM_SETRANGE32, 0, 2000);
    v = SendMessageA(ud, UDM_SETPOS32, 0, 1234);
    checkv("UDM_SETPOS32: the old position", v == 0, (long)v);
    text_is("UDS_SETBUDDYINT: the buddy shows 1,234", edit, "1,234");
    SetWindowTextA(edit, "77");
    v = SendMessageA(ud, UDM_GETPOS32, 0, (LPARAM)&err);
    check("UDM_GETPOS32 reads the buddy", v == 77 && !err);
    SetWindowTextA(edit, "abc");
    v = SendMessageA(ud, UDM_GETPOS, 0, 0);
    check("UDM_GETPOS: not a number", HIWORD(v) != 0 && LOWORD(v) == 77);
    SetWindowTextA(edit, "77");
    notifies = 0;
    SendMessageA(edit, WM_KEYDOWN, VK_UP, 0);
    SendMessageA(edit, WM_KEYUP, VK_UP, 0);
    text_is("UDS_ARROWKEYS: Up in the buddy steps", edit, "78");
    check("UDN_DELTAPOS sent", notifies > 0 && last_notify == UDN_DELTAPOS);
    check("WM_VSCROLL SB_ENDSCROLL after", LOWORD(last_vscroll) == SB_ENDSCROLL && (short)HIWORD(last_vscroll) == 78);
    veto = 1;
    SendMessageA(edit, WM_KEYDOWN, VK_UP, 0);
    veto = 0;
    text_is("UDN_DELTAPOS can refuse", edit, "78");
    v = SendMessageA(ud, UDM_SETBASE, 16, 0);
    checkv("UDM_SETBASE: the old base", v == 10, (long)v);
    text_is("base 16", edit, "0x004E");
    SendMessageA(ud, UDM_SETBASE, 10, 0);
    SendMessageA(ud, UDM_SETPOS32, 0, 2000);
    SendMessageA(edit, WM_KEYDOWN, VK_UP, 0);
    check("no UDS_WRAP: stops at the end", SendMessageA(ud, UDM_GETPOS32, 0, 0) == 2000);
    SendMessageA(ud, UDM_SETPOS32, 0, 5000);
    check("UDM_SETPOS32 clamps", SendMessageA(ud, UDM_GETPOS32, 0, 0) == 2000);
    DestroyWindow(ud);
    SetWindowTextA(edit, "after");
    text_is("the buddy's own procedure back", edit, "after");

    /* The rebar: two bands in a row, then two rows. */
    btn = CreateWindowA("BUTTON", "b", WS_CHILD | WS_VISIBLE, 0, 0, 10, 10, parent, (HMENU)3, wc.hInstance, NULL);
    ed2 = CreateWindowA("EDIT", "", WS_CHILD | WS_VISIBLE, 0, 0, 10, 10, parent, (HMENU)4, wc.hInstance, NULL);
    rb = CreateWindowExA(0, REBARCLASSNAMEA, "", WS_CHILD | WS_VISIBLE | RBS_BANDBORDERS | CCS_NODIVIDER, 0, 0, 300, 0, parent, (HMENU)5, wc.hInstance, NULL);
    check("rebar created", rb != NULL);
    memset(&bi, 0, sizeof bi);
    bi.cbSize = sizeof bi;
    bi.fMask = RBBIM_STYLE | RBBIM_TEXT | RBBIM_CHILD | RBBIM_CHILDSIZE | RBBIM_SIZE | RBBIM_ID;
    bi.fStyle = 0;
    bi.lpText = "One";
    bi.hwndChild = btn;
    bi.cxMinChild = 50;
    bi.cyMinChild = 24;
    bi.cx = 150;
    bi.wID = 6;
    check("RB_INSERTBAND", SendMessageA(rb, RB_INSERTBANDA, (WPARAM)-1, (LPARAM)&bi));
    bi.lpText = "Two";
    bi.hwndChild = ed2;
    bi.cyMinChild = 20;
    bi.cx = 100;
    bi.wID = 7;
    heights = 0;
    SendMessageA(rb, RB_INSERTBANDA, (WPARAM)-1, (LPARAM)&bi);
    check("RB_GETBANDCOUNT", SendMessageA(rb, RB_GETBANDCOUNT, 0, 0) == 2);
    checkv("RB_GETROWCOUNT: one row", SendMessageA(rb, RB_GETROWCOUNT, 0, 0) == 1, (long)SendMessageA(rb, RB_GETROWCOUNT, 0, 0));
    v = SendMessageA(rb, RB_GETBARHEIGHT, 0, 0);
    checkv("RB_GETBARHEIGHT: the tallest child", v == 24, (long)v);
    GetClientRect(rb, &r);
    GetClientRect(parent, &r1);
    check("the rebar spans its parent's top, as tall as its row", r.right == r1.right && r.bottom == 24);
    check("a band's child is the rebar's", GetParent(btn) == rb);
    SendMessageA(rb, RB_GETRECT, 0, (LPARAM)&r0);
    SendMessageA(rb, RB_GETRECT, 1, (LPARAM)&r1);
    check("RB_GETRECT: side by side, the last to the end", r0.left == 0 && r1.left > r0.right && r1.right == r.right);
    GetWindowRect(btn, &r);
    MapWindowPoints(NULL, rb, (POINT *)&r, 2);
    check("the child after the band's header, its height", r.left > r0.left && r.right <= r0.right && r.bottom - r.top == 24);
    memset(&ht, 0, sizeof ht);
    ht.pt.x = r.left + 2;
    ht.pt.y = 5;
    v = SendMessageA(rb, RB_HITTEST, 0, (LPARAM)&ht);
    check("RB_HITTEST: band 0's client", v == 0 && ht.iBand == 0 && ht.flags == RBHT_CLIENT);
    check("RB_IDTOINDEX", SendMessageA(rb, RB_IDTOINDEX, 7, 0) == 1);
    memset(&bi, 0, sizeof bi);
    bi.cbSize = sizeof bi;
    bi.fMask = RBBIM_TEXT | RBBIM_ID;
    bi.lpText = text;
    bi.cch = sizeof text;
    check("RB_GETBANDINFO", SendMessageA(rb, RB_GETBANDINFOA, 0, (LPARAM)&bi) && strcmp(text, "One") == 0 && bi.wID == 6);
    bi.fMask = RBBIM_STYLE;
    bi.fStyle = RBBS_BREAK;
    heights = 0;
    SendMessageA(rb, RB_SETBANDINFOA, 1, (LPARAM)&bi);
    check("RBBS_BREAK: two rows", SendMessageA(rb, RB_GETROWCOUNT, 0, 0) == 2);
    v = SendMessageA(rb, RB_GETBARHEIGHT, 0, 0);
    /* Without RBS_VARHEIGHT every row is as tall as the tallest band. */
    checkv("two rows' height (and a band border)", v == 24 + 2 + 24, (long)v);
    check("RBN_HEIGHTCHANGE", heights == 1);
    SendMessageA(rb, RB_SHOWBAND, 1, FALSE);
    check("RB_SHOWBAND(FALSE): one row again", SendMessageA(rb, RB_GETROWCOUNT, 0, 0) == 1 && !IsWindowVisible(ed2));
    check("RB_DELETEBAND", SendMessageA(rb, RB_DELETEBAND, 0, 0) && SendMessageA(rb, RB_GETBANDCOUNT, 0, 0) == 1);
    check("a deleted band's child goes back to its parent", GetParent(btn) == parent);

    {
        /* An icon view's items placed by LVM_SETITEMPOSITION(32), as the
           Outlook Bar lays out its shortcuts: the point is the icon's top
           left, and other items keep their places. */
        {
            LVCOLUMNA lc = {0};
            LVITEMA li = {0};
            char got[16] = "";
            HWND lr = CreateWindowExA(0, WC_LISTVIEWA, "", WS_CHILD | LVS_REPORT, 10, 100, 100, 100, parent, (HMENU)9, wc.hInstance, NULL);
            lc.mask = LVCF_WIDTH;
            lc.cx = 50;
            SendMessageA(lr, LVM_INSERTCOLUMNA, 0, (LPARAM)&lc);
            SendMessageA(lr, LVM_INSERTCOLUMNA, 1, (LPARAM)&lc);
            li.mask = LVIF_TEXT;
            li.pszText = "item";
            SendMessageA(lr, LVM_INSERTITEMA, 0, (LPARAM)&li);
            li.iSubItem = 1;
            li.pszText = got;
            li.cchTextMax = sizeof got;
            SendMessageA(lr, LVM_GETITEMTEXTA, 0, (LPARAM)&li);
            check("a sub-item never set is asked for", strcmp(got, "asked") == 0);
            DestroyWindow(lr);
        }
        HWND lv = CreateWindowExA(0, WC_LISTVIEWA, "", WS_CHILD | WS_VISIBLE | LVS_ICON | LVS_NOSCROLL, 10, 100, 100, 400, parent, (HMENU)9, wc.hInstance, NULL);
        LVITEMA li;
        POINT p1 = {0, 0}, p2 = {0, 0}, at = {12, 150};
        RECT ri;
        int i;
        memset(&li, 0, sizeof li);
        li.mask = LVIF_TEXT;
        li.pszText = (LPSTR)"Inbox";
        for (i = 0; i < 3; i++) {
            li.iItem = i;
            SendMessageA(lv, LVM_INSERTITEMA, 0, (LPARAM)&li);
        }
        check("LVM_SETITEMPOSITION32", SendMessageA(lv, LVM_SETITEMPOSITION32, 1, (LPARAM)&at) != 0);
        check("LVM_SETITEMPOSITION", SendMessageA(lv, LVM_SETITEMPOSITION, 2, MAKELPARAM(20, 260)) != 0);
        SendMessageA(lv, LVM_GETITEMPOSITION, 1, (LPARAM)&p1);
        SendMessageA(lv, LVM_GETITEMPOSITION, 2, (LPARAM)&p2);
        checkv("LVM_GETITEMPOSITION: where it was put", p1.x == 12 && p1.y == 150 && p2.x == 20 && p2.y == 260, p1.x * 1000 + p1.y);
        ri.left = LVIR_ICON;
        SendMessageA(lv, LVM_GETITEMRECT, 1, (LPARAM)&ri);
        checkv("LVM_GETITEMRECT: the icon at the position", ri.left == 12 && ri.top == 150, ri.left * 1000 + ri.top);
        SendMessageA(lv, LVM_GETITEMPOSITION, 0, (LPARAM)&p1);
        check("an item not placed stays first", p1.y < 150);
        SendMessageA(lv, LVM_SETICONSPACING, 0, MAKELPARAM(85, 0));
        ri.left = LVIR_BOUNDS;
        SendMessageA(lv, LVM_GETITEMRECT, 1, (LPARAM)&ri);
        checkv("LVM_SETICONSPACING(85, 0): items still an icon and a label tall", ri.bottom - ri.top >= 32 + 10 && ri.right - ri.left == 85,
            (ri.right - ri.left) * 1000 + ri.bottom - ri.top);
        check("LVM_GETBKCOLOR: the window colour by default", SendMessageA(lv, LVM_GETBKCOLOR, 0, 0) == (LRESULT)GetSysColor(COLOR_WINDOW));
        SendMessageA(lv, LVM_SETBKCOLOR, 0, CLR_NONE);
        check("LVM_SETBKCOLOR(CLR_NONE): no background (not the default)", SendMessageA(lv, LVM_GETBKCOLOR, 0, 0) == (LRESULT)CLR_NONE);
        DestroyWindow(lv);
    }

    /* The progress bar. */
    pb = CreateWindowExA(0, PROGRESS_CLASSA, "", WS_CHILD | WS_VISIBLE, 10, 100, 200, 16, parent, (HMENU)8, wc.hInstance, NULL);
    check("progress bar created", pb != NULL);
    v = SendMessageA(pb, PBM_SETRANGE32, 10, 60);
    checkv("PBM_SETRANGE32: the old range 0-100", v == MAKELONG(0, 100), (long)v);
    check("PBM_GETRANGE", SendMessageA(pb, PBM_GETRANGE, TRUE, (LPARAM)&pr) == 10 && pr.iLow == 10 && pr.iHigh == 60);
    check("the position kept in the range", SendMessageA(pb, PBM_GETPOS, 0, 0) == 10);
    check("PBM_SETPOS: the old position", SendMessageA(pb, PBM_SETPOS, 30, 0) == 10 && SendMessageA(pb, PBM_GETPOS, 0, 0) == 30);
    check("PBM_DELTAPOS", SendMessageA(pb, PBM_DELTAPOS, 5, 0) == 30 && SendMessageA(pb, PBM_GETPOS, 0, 0) == 35);
    check("PBM_SETSTEP: the old step 10", SendMessageA(pb, PBM_SETSTEP, 20, 0) == 10);
    SendMessageA(pb, PBM_STEPIT, 0, 0);
    check("PBM_STEPIT", SendMessageA(pb, PBM_GETPOS, 0, 0) == 55);
    SendMessageA(pb, PBM_STEPIT, 0, 0);
    v = SendMessageA(pb, PBM_GETPOS, 0, 0);
    checkv("PBM_STEPIT past the end starts again", v == 25, (long)v);
    SendMessageA(pb, PBM_SETPOS, 1000, 0);
    check("PBM_SETPOS clamps", SendMessageA(pb, PBM_GETPOS, 0, 0) == 60);
    check("PBM_SETBARCOLOR: CLR_DEFAULT before", SendMessageA(pb, PBM_SETBARCOLOR, 0, RGB(255, 0, 0)) == CLR_DEFAULT);

    /* The trackbar, with a buddy to its left. */
    tb = CreateWindowExA(0, TRACKBAR_CLASSA, "", WS_CHILD | WS_VISIBLE | TBS_AUTOTICKS, 100, 130, 200, 40, parent, (HMENU)9, wc.hInstance, NULL);
    check("trackbar created", tb != NULL);
    check("trackbar: 0 to 100 at first", SendMessageA(tb, TBM_GETRANGEMIN, 0, 0) == 0 && SendMessageA(tb, TBM_GETRANGEMAX, 0, 0) == 100);
    check("trackbar: line 1, page 20", SendMessageA(tb, TBM_GETLINESIZE, 0, 0) == 1 && SendMessageA(tb, TBM_GETPAGESIZE, 0, 0) == 20);
    SendMessageA(tb, TBM_SETRANGE, TRUE, MAKELONG(0, 10));
    SendMessageA(tb, TBM_SETTICFREQ, 2, 0);
    v = SendMessageA(tb, TBM_GETNUMTICS, 0, 0);
    checkv("TBS_AUTOTICKS: every second, and the ends", v == 6, (long)v);
    pt = (DWORD *)SendMessageA(tb, TBM_GETPTICS, 0, 0);
    check("TBM_GETPTICS", pt && pt[0] == 2 && pt[3] == 8);
    check("TBM_GETTIC", SendMessageA(tb, TBM_GETTIC, 1, 0) == 4);
    SendMessageA(tb, TBM_SETPOS, TRUE, 50);
    check("TBM_SETPOS clamps", SendMessageA(tb, TBM_GETPOS, 0, 0) == 10);
    SendMessageA(tb, TBM_SETPOS, TRUE, 0);
    SendMessageA(tb, TBM_GETTHUMBRECT, 0, (LPARAM)&r0);
    SendMessageA(tb, TBM_SETPOS, TRUE, 10);
    SendMessageA(tb, TBM_GETTHUMBRECT, 0, (LPARAM)&r1);
    GetClientRect(tb, &r);
    check("the thumb at the ends of the channel", r0.left >= 0 && r1.right <= r.right && r1.left > r0.left + 100);
    SendMessageA(tb, TBM_SETPOS, TRUE, 5);
    hscrolls = 0;
    SendMessageA(tb, WM_KEYDOWN, VK_RIGHT, 0);
    check("Right: TB_LINEDOWN", SendMessageA(tb, TBM_GETPOS, 0, 0) == 6 && hscrolls == 1 && LOWORD(last_hscroll) == TB_LINEDOWN);
    SendMessageA(tb, WM_KEYUP, VK_RIGHT, 0);
    check("then TB_ENDTRACK", hscrolls == 2 && LOWORD(last_hscroll) == TB_ENDTRACK);
    SendMessageA(tb, WM_KEYDOWN, VK_HOME, 0);
    check("Home: TB_TOP", SendMessageA(tb, TBM_GETPOS, 0, 0) == 0 && LOWORD(last_hscroll) == TB_TOP);
    lb = CreateWindowA("STATIC", "lo", WS_CHILD | WS_VISIBLE, 0, 0, 30, 16, parent, (HMENU)10, wc.hInstance, NULL);
    check("TBM_SETBUDDY: none before", SendMessageA(tb, TBM_SETBUDDY, TRUE, (LPARAM)lb) == 0);
    GetWindowRect(lb, &r0);
    GetWindowRect(tb, &r1);
    check("TBM_SETBUDDY: placed at its left", r0.right == r1.left && (HWND)SendMessageA(tb, TBM_GETBUDDY, TRUE, 0) == lb);

    /* Tooltips: tools with text and with a callback, a tracking tip. */
    check("DefWindowProc: WM_NOTIFYFORMAT NF_QUERY, NFR_ANSI", DefWindowProcA(parent, WM_NOTIFYFORMAT, (WPARAM)parent, NF_QUERY) == NFR_ANSI);
    tt = CreateWindowExA(0, TOOLTIPS_CLASSA, NULL, WS_POPUP | WS_VISIBLE, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, parent, NULL, wc.hInstance, NULL);
    check("a tooltip is not shown without a tip, WS_VISIBLE or not", tt && !IsWindowVisible(tt));
    DestroyWindow(tt);
    tt = CreateWindowExA(WS_EX_TOPMOST, TOOLTIPS_CLASSA, NULL, WS_POPUP | TTS_ALWAYSTIP, 0, 0, 0, 0, parent, NULL, wc.hInstance, NULL);
    check("tooltip created", tt != NULL);
    memset(&ti, 0, sizeof ti);
    ti.cbSize = sizeof ti;
    ti.uFlags = TTF_IDISHWND;
    ti.hwnd = parent;
    ti.uId = (UINT_PTR)edit;
    ti.lpszText = "edit tip";
    check("TTM_ADDTOOL (text)", SendMessageA(tt, TTM_ADDTOOLA, 0, (LPARAM)&ti));
    ti.uFlags = TTF_TRACK | TTF_ABSOLUTE;
    ti.uId = 42;
    SetRect(&ti.rect, 0, 100, 50, 150);
    ti.lpszText = LPSTR_TEXTCALLBACK;
    check("TTM_ADDTOOL (callback)", SendMessageA(tt, TTM_ADDTOOLA, 0, (LPARAM)&ti));
    check("TTM_GETTOOLCOUNT", SendMessageA(tt, TTM_GETTOOLCOUNT, 0, 0) == 2);
    memset(&ti, 0, sizeof ti);
    ti.cbSize = sizeof ti;
    ti.hwnd = parent;
    ti.uId = (UINT_PTR)edit;
    ti.lpszText = tbuf;
    tbuf[0] = 0;
    check("TTM_GETTOOLINFO copies the text", SendMessageA(tt, TTM_GETTOOLINFOA, 0, (LPARAM)&ti) && strcmp(tbuf, "edit tip") == 0 && (ti.uFlags & TTF_IDISHWND));
    ti.uId = 42;
    ti.lpszText = tbuf;
    SendMessageA(tt, TTM_GETTEXTA, 0, (LPARAM)&ti);
    checkv("TTM_GETTEXT asks the callback", strcmp(tbuf, "callback 42") == 0, (long)tbuf[0]);
    ti.lpszText = "new text";
    ti.uId = (UINT_PTR)edit;
    SendMessageA(tt, TTM_UPDATETIPTEXTA, 0, (LPARAM)&ti);
    ti.lpszText = tbuf;
    SendMessageA(tt, TTM_GETTEXTA, 0, (LPARAM)&ti);
    check("TTM_UPDATETIPTEXT", strcmp(tbuf, "new text") == 0);
    memset(&hti, 0, sizeof hti);
    hti.hwnd = parent;
    hti.pt.x = 10;
    hti.pt.y = 120;
    hti.ti.cbSize = sizeof hti.ti;
    check("TTM_HITTEST", SendMessageA(tt, TTM_HITTESTA, 0, (LPARAM)&hti) && hti.ti.uId == 42);
    hti.hwnd = parent;
    hti.pt.y = 300;
    check("TTM_HITTEST: nothing there", !SendMessageA(tt, TTM_HITTESTA, 0, (LPARAM)&hti));
    hti.hwnd = edit;
    check("TTM_HITTEST: a window that is a tool", SendMessageA(tt, TTM_HITTESTA, 0, (LPARAM)&hti) && hti.ti.uId == (UINT_PTR)edit);
    SendMessageA(tt, TTM_SETDELAYTIME, TTDT_INITIAL, 250);
    check("TTM_SETDELAYTIME/GETDELAYTIME", SendMessageA(tt, TTM_GETDELAYTIME, TTDT_INITIAL, 0) == 250 && SendMessageA(tt, TTM_GETDELAYTIME, TTDT_AUTOPOP, 0) == 5000);
    check("TTM_SETMAXTIPWIDTH: -1 before", SendMessageA(tt, TTM_SETMAXTIPWIDTH, 0, 200) == -1);
    SendMessageA(tt, TTM_SETMAXTIPWIDTH, 0, -1);
    ti.uId = 42;
    v = SendMessageA(tt, TTM_GETBUBBLESIZE, 0, (LPARAM)&ti);
    check("TTM_GETBUBBLESIZE", LOWORD(v) > 30 && HIWORD(v) > 10);
    shows = 0;
    SendMessageA(tt, TTM_TRACKPOSITION, 0, MAKELONG(123, 77));
    SendMessageA(tt, TTM_TRACKACTIVATE, TRUE, (LPARAM)&ti);
    GetWindowRect(tt, &r);
    check("TTM_TRACKACTIVATE shows it there", IsWindowVisible(tt) && r.left == 123 && r.top == 77 && r.right - r.left == LOWORD(v));
    check("TTN_SHOW", shows == 1);
    check("TTM_GETCURRENTTOOL", SendMessageA(tt, TTM_GETCURRENTTOOLA, 0, 0));
    SendMessageA(tt, TTM_TRACKPOSITION, 0, MAKELONG(140, 90));
    GetWindowRect(tt, &r);
    check("TTM_TRACKPOSITION moves it", r.left == 140 && r.top == 90);
    SendMessageA(tt, TTM_TRACKACTIVATE, FALSE, (LPARAM)&ti);
    check("TTM_TRACKACTIVATE(FALSE) hides it", !IsWindowVisible(tt));
    SendMessageA(tt, TTM_DELTOOLA, 0, (LPARAM)&ti);
    check("TTM_DELTOOL", SendMessageA(tt, TTM_GETTOOLCOUNT, 0, 0) == 1);
    /* A toolbar's own tooltips. */
    tips_created = 0;
    tbar = CreateWindowExA(0, TOOLBARCLASSNAMEA, "", WS_CHILD | WS_VISIBLE | TBSTYLE_TOOLTIPS, 0, 0, 0, 0, parent, (HMENU)11, wc.hInstance, NULL);
    {
        TBBUTTON bb[3] = {
            { 0, 201, TBSTATE_ENABLED, BTNS_BUTTON, { 0 }, 0, 0 },
            { 0, 0, 0, BTNS_SEP, { 0 }, 0, 0 },
            { 1, 202, TBSTATE_ENABLED, BTNS_BUTTON, { 0 }, 0, 0 },
        };
        SendMessageA(tbar, TB_BUTTONSTRUCTSIZE, sizeof(TBBUTTON), 0);
        SendMessageA(tbar, TB_ADDBUTTONSA, 3, (LPARAM)bb);
    }
    tt = (HWND)SendMessageA(tbar, TB_GETTOOLTIPS, 0, 0);
    check("TBSTYLE_TOOLTIPS: a tooltip, NM_TOOLTIPSCREATED", tt != NULL && tips_created == 1);
    checkv("a tool for each button", SendMessageA(tt, TTM_GETTOOLCOUNT, 0, 0) == 2, (long)SendMessageA(tt, TTM_GETTOOLCOUNT, 0, 0));
    memset(&ti, 0, sizeof ti);
    ti.cbSize = sizeof ti;
    ti.hwnd = tbar;
    ti.uId = 202;
    ti.lpszText = tbuf;
    SendMessageA(tt, TTM_GETTEXTA, 0, (LPARAM)&ti);
    checkv("a button's tip from the parent", strcmp(tbuf, "callback 202") == 0, (long)tbuf[0]);
    /* COMCTL32's standard images: TB_LOADIMAGES gives the list's count,
     * TB_ADDBITMAP the first one's index; 16 x 16 images make 23 x 22
     * buttons, 24 x 24 ones 31 x 30. */
    v = SendMessageA(tbar, TB_LOADIMAGES, IDB_STD_SMALL_COLOR, (LPARAM)HINST_COMMCTRL);
    checkv("TB_LOADIMAGES(IDB_STD_SMALL_COLOR): 15", v == 15, (long)v);
    {
        TBADDBITMAP ab = { HINST_COMMCTRL, IDB_VIEW_SMALL_COLOR };
        v = SendMessageA(tbar, TB_ADDBITMAP, 0, (LPARAM)&ab);
        checkv("TB_ADDBITMAP(IDB_VIEW_SMALL_COLOR): from 15", v == 15, (long)v);
    }
    v = SendMessageA(tbar, TB_LOADIMAGES, IDB_HIST_SMALL_COLOR, (LPARAM)HINST_COMMCTRL);
    checkv("TB_LOADIMAGES(IDB_HIST_SMALL_COLOR): 33 in all", v == 33, (long)v);
    v = SendMessageA(tbar, TB_GETBUTTONSIZE, 0, 0);
    checkv("16 x 16 images: 23 x 22 buttons", v == MAKELONG(23, 22), (long)v);
    v = SendMessageA(tbar, TB_LOADIMAGES, 99, (LPARAM)HINST_COMMCTRL);
    check("TB_LOADIMAGES: no such set", v == 0);
    DestroyWindow(tbar);
    check("the toolbar's tooltip goes with it", !IsWindow(tt));
    tbar = CreateWindowExA(0, TOOLBARCLASSNAMEA, "", WS_CHILD | WS_VISIBLE, 0, 0, 0, 0, parent, (HMENU)12, wc.hInstance, NULL);
    SendMessageA(tbar, TB_BUTTONSTRUCTSIZE, sizeof(TBBUTTON), 0);
    v = SendMessageA(tbar, TB_LOADIMAGES, IDB_STD_LARGE_COLOR, (LPARAM)HINST_COMMCTRL);
    check("TB_LOADIMAGES(IDB_STD_LARGE_COLOR)", v == 15);
    v = SendMessageA(tbar, TB_GETBUTTONSIZE, 0, 0);
    checkv("24 x 24 images: 31 x 30 buttons", v == MAKELONG(31, 30), (long)v);
    DestroyWindow(tbar);

    /* The hot key control. */
    hk = CreateWindowExA(0, HOTKEY_CLASSA, "", WS_CHILD | WS_VISIBLE, 0, 200, 120, 20, parent, (HMENU)13, wc.hInstance, NULL);
    check("hot key created", hk != NULL);
    SendMessageA(hk, HKM_SETHOTKEY, MAKEWORD('A', HOTKEYF_CONTROL | HOTKEYF_ALT), 0);
    check("HKM_SETHOTKEY/GETHOTKEY", SendMessageA(hk, HKM_GETHOTKEY, 0, 0) == MAKEWORD('A', HOTKEYF_CONTROL | HOTKEYF_ALT));
    /* A key with no modifiers, which the rules forbid: Ctrl instead. */
    SendMessageA(hk, HKM_SETRULES, HKCOMB_NONE, MAKELPARAM(HOTKEYF_CONTROL, 0));
    commands = 0;
    SendMessageA(hk, WM_KEYDOWN, 'B', 0);
    v = SendMessageA(hk, HKM_GETHOTKEY, 0, 0);
    checkv("HKM_SETRULES: Ctrl for no modifiers", v == MAKEWORD('B', HOTKEYF_CONTROL), (long)v);
    check("EN_CHANGE to the parent", commands == 1 && HIWORD(last_command) == EN_CHANGE && LOWORD(last_command) == 13);
    SendMessageA(hk, WM_KEYDOWN, VK_BACK, 0);
    check("Backspace clears it", SendMessageA(hk, HKM_GETHOTKEY, 0, 0) == 0);

    /* The month calendar. */
    mc = CreateWindowExA(0, MONTHCAL_CLASSA, "", WS_CHILD | WS_VISIBLE, 0, 0, 0, 0, parent, (HMENU)14, wc.hInstance, NULL);
    check("month calendar created", mc != NULL);
    SendMessageA(mc, MCM_GETMINREQRECT, 0, (LPARAM)&r);
    check("MCM_GETMINREQRECT", r.right > 100 && r.bottom > 100);
    SetWindowPos(mc, NULL, 0, 0, r.right, r.bottom, SWP_NOMOVE | SWP_NOZORDER);
    memset(&s1, 0, sizeof s1);
    s1.wYear = 2026;
    s1.wMonth = 11;
    s1.wDay = 29;
    check("MCM_SETCURSEL", SendMessageA(mc, MCM_SETCURSEL, 0, (LPARAM)&s1));
    memset(&s2, 0, sizeof s2);
    SendMessageA(mc, MCM_GETCURSEL, 0, (LPARAM)&s2);
    check("MCM_GETCURSEL (and the day of the week)", s2.wYear == 2026 && s2.wMonth == 11 && s2.wDay == 29 && s2.wDayOfWeek == 0);
    v = SendMessageA(mc, MCM_GETMONTHRANGE, GMR_VISIBLE, (LPARAM)rng);
    check("MCM_GETMONTHRANGE: November", v == 1 && rng[0].wMonth == 11 && rng[0].wDay == 1 && rng[1].wDay == 30);
    check("MCM_GETMONTHRANGE(GMR_DAYSTATE): three months", SendMessageA(mc, MCM_GETMONTHRANGE, GMR_DAYSTATE, (LPARAM)rng) == 3);
    notifies = 0;
    SendMessageA(mc, WM_KEYDOWN, VK_RIGHT, 0);
    SendMessageA(mc, MCM_GETCURSEL, 0, (LPARAM)&s2);
    check("Right: the next day, MCN_SELCHANGE", s2.wMonth == 11 && s2.wDay == 30 && notifies == 1 && last_notify == MCN_SELCHANGE);
    SendMessageA(mc, WM_KEYDOWN, VK_RIGHT, 0);
    SendMessageA(mc, MCM_GETCURSEL, 0, (LPARAM)&s2);
    check("into December", s2.wMonth == 12 && s2.wDay == 1);
    memset(&mh, 0, sizeof mh);
    mh.cbSize = sizeof mh;
    mh.pt.x = 6;
    mh.pt.y = 6;
    check("MCM_HITTEST: the arrow before", SendMessageA(mc, MCM_HITTEST, 0, (LPARAM)&mh) == MCHT_TITLEBTNPREV && mh.uHit == MCHT_TITLEBTNPREV);
    v = SendMessageA(mc, MCM_SETFIRSTDAYOFWEEK, 0, 0);
    check("MCM_SETFIRSTDAYOFWEEK: Sunday (6) before", LOWORD(v) == 6);
    check("MCM_GETFIRSTDAYOFWEEK: Monday, set", SendMessageA(mc, MCM_GETFIRSTDAYOFWEEK, 0, 0) == MAKELONG(0, 1));
    rng[0] = s1;
    rng[1] = s1;
    rng[1].wDay = 30;
    SendMessageA(mc, MCM_SETRANGE, GDTR_MIN | GDTR_MAX, (LPARAM)rng);
    s2 = s1;
    s2.wMonth = 12;
    check("MCM_SETCURSEL out of range fails", !SendMessageA(mc, MCM_SETCURSEL, 0, (LPARAM)&s2));
    check("MCM_GETRANGE", SendMessageA(mc, MCM_GETRANGE, 0, (LPARAM)rng) == (GDTR_MIN | GDTR_MAX));

    /* The date/time picker. */
    dtp = CreateWindowExA(0, DATETIMEPICK_CLASSA, "", WS_CHILD | WS_VISIBLE | DTS_SHORTDATEFORMAT | DTS_SHOWNONE, 0, 230, 160, 22, parent, (HMENU)15, wc.hInstance, NULL);
    check("date/time picker created", dtp != NULL);
    check("DTM_SETSYSTEMTIME", SendMessageA(dtp, DTM_SETSYSTEMTIME, GDT_VALID, (LPARAM)&s1));
    memset(&s2, 0, sizeof s2);
    check("DTM_GETSYSTEMTIME", SendMessageA(dtp, DTM_GETSYSTEMTIME, 0, (LPARAM)&s2) == GDT_VALID && s2.wYear == 2026 && s2.wMonth == 11 && s2.wDay == 29);
    text_is("its text: the short date", dtp, "11/29/2026");
    SendMessageA(dtp, DTM_SETFORMATA, 0, (LPARAM)"yyyy'-'MM'-'dd");
    text_is("DTM_SETFORMAT", dtp, "2026-11-29");
    notifies = 0;
    SendMessageA(dtp, WM_KEYDOWN, VK_UP, 0);
    text_is("Up: the year (the first field) on", dtp, "2027-11-29");
    check("DTN_DATETIMECHANGE", notifies == 1 && last_notify == DTN_DATETIMECHANGE);
    SendMessageA(dtp, WM_KEYDOWN, VK_RIGHT, 0);
    SendMessageA(dtp, WM_CHAR, '0', 0);
    SendMessageA(dtp, WM_CHAR, '2', 0);
    text_is("digits typed into the month", dtp, "2027-02-28");
    rng[0] = s1;
    rng[1] = s1;
    rng[1].wYear = 2027;
    rng[1].wMonth = 1;
    rng[1].wDay = 31;
    SendMessageA(dtp, DTM_SETRANGE, GDTR_MIN | GDTR_MAX, (LPARAM)rng);
    text_is("DTM_SETRANGE keeps it in range", dtp, "2027-01-31");
    check("DTM_SETSYSTEMTIME(GDT_NONE)", SendMessageA(dtp, DTM_SETSYSTEMTIME, GDT_NONE, 0) && SendMessageA(dtp, DTM_GETSYSTEMTIME, 0, (LPARAM)&s2) == GDT_NONE);
    check("no month calendar unless dropped down", SendMessageA(dtp, DTM_GETMONTHCAL, 0, 0) == 0);

    /* List and combo boxes take W strings and give A ones (and back). */
    cb = CreateWindowA("COMBOBOX", "", WS_CHILD | WS_VISIBLE | CBS_DROPDOWNLIST, 0, 260, 120, 100, parent, (HMENU)16, wc.hInstance, NULL);
    SendMessageW(cb, CB_ADDSTRING, 0, (LPARAM)L"wide item");
    memset(buf, 0, sizeof buf);
    SendMessageA(cb, CB_GETLBTEXT, 0, (LPARAM)buf);
    check("CB_ADDSTRING W, CB_GETLBTEXT A", strcmp(buf, "wide item") == 0);
    memset(wb, 0, sizeof wb);
    SendMessageW(cb, CB_GETLBTEXT, 0, (LPARAM)wb);
    check("CB_GETLBTEXT W", lstrcmpW(wb, L"wide item") == 0);
    check("CB_FINDSTRINGEXACT W", SendMessageW(cb, CB_FINDSTRINGEXACT, (WPARAM)-1, (LPARAM)L"wide item") == 0);
    lbx = CreateWindowA("LISTBOX", "", WS_CHILD | WS_VISIBLE, 130, 260, 120, 100, parent, (HMENU)17, wc.hInstance, NULL);
    SendMessageW(lbx, LB_ADDSTRING, 0, (LPARAM)L"in a list");
    memset(buf, 0, sizeof buf);
    SendMessageA(lbx, LB_GETTEXT, 0, (LPARAM)buf);
    check("LB_ADDSTRING W, LB_GETTEXT A", strcmp(buf, "in a list") == 0);
    DestroyWindow(cb);
    DestroyWindow(lbx);
    /* An owner-drawn combo box's parent measures its items
     * (ODT_COMBOBOX), and sets the field's height. */
    combo_measures = 0;
    cb = CreateWindowA("COMBOBOX", "", WS_CHILD | WS_VISIBLE | CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED, 0, 260, 120, 100, parent, (HMENU)18, wc.hInstance, NULL);
    check("owner-drawn combo box: WM_MEASUREITEM to its parent", combo_measures > 0 && SendMessageA(cb, CB_GETITEMHEIGHT, 0, 0) == 20);
    SendMessageA(cb, CB_SETITEMHEIGHT, (WPARAM)-1, 24);
    check("CB_SETITEMHEIGHT(-1): the field", SendMessageA(cb, CB_GETITEMHEIGHT, (WPARAM)-1, 0) == 24);
    DestroyWindow(cb);

    /* ComboBoxEx: items with images, indents and lParams. */
    cbx = CreateWindowExA(0, WC_COMBOBOXEXA, "", WS_CHILD | WS_VISIBLE | CBS_DROPDOWNLIST, 0, 260, 200, 150, parent, (HMENU)19, wc.hInstance, NULL);
    check("ComboBoxEx created, its combo box", cbx != NULL && SendMessageA(cbx, CBEM_GETCOMBOCONTROL, 0, 0) != 0);
    il = ImageList_Create(16, 16, ILC_COLOR24 | ILC_MASK, 4, 4);
    SendMessageA(cbx, CBEM_SETIMAGELIST, 0, (LPARAM)il);
    memset(&cbi, 0, sizeof cbi);
    cbi.mask = CBEIF_TEXT | CBEIF_IMAGE | CBEIF_SELECTEDIMAGE | CBEIF_INDENT | CBEIF_LPARAM;
    cbi.iItem = -1;
    cbi.pszText = "First";
    cbi.iImage = 1;
    cbi.iSelectedImage = 2;
    cbi.iIndent = 0;
    cbi.lParam = 111;
    check("CBEM_INSERTITEM", SendMessageA(cbx, CBEM_INSERTITEMA, 0, (LPARAM)&cbi) == 0);
    cbi.pszText = "Second";
    cbi.iIndent = 2;
    cbi.lParam = 222;
    check("CBEM_INSERTITEM at the end", SendMessageA(cbx, CBEM_INSERTITEMA, 0, (LPARAM)&cbi) == 1 && SendMessageA(cbx, CB_GETCOUNT, 0, 0) == 2);
    memset(&cbi, 0, sizeof cbi);
    cbi.mask = CBEIF_TEXT | CBEIF_IMAGE | CBEIF_INDENT | CBEIF_LPARAM;
    cbi.iItem = 1;
    cbi.pszText = buf;
    cbi.cchTextMax = sizeof buf;
    check("CBEM_GETITEM", SendMessageA(cbx, CBEM_GETITEMA, 0, (LPARAM)&cbi) && strcmp(buf, "Second") == 0 && cbi.iImage == 1 && cbi.iIndent == 2 && cbi.lParam == 222);
    SendMessageA(cbx, CB_SETCURSEL, 1, 0);
    check("CB_GETITEMDATA is the lParam", SendMessageA(cbx, CB_GETITEMDATA, 0, 0) == 111 && SendMessageA(cbx, CB_GETITEMDATA, 1, 0) == 222 && SendMessageA(cbx, CB_GETITEMDATA, 2, 0) == CB_ERR);
    SendMessageA(cbx, CB_SETITEMDATA, 0, 333);
    cbi.mask = CBEIF_LPARAM;
    cbi.iItem = 0;
    check("CB_SETITEMDATA sets it", SendMessageA(cbx, CBEM_GETITEMA, 0, (LPARAM)&cbi) && cbi.lParam == 333);
    check("CB_GETCURSEL through", SendMessageA(cbx, CB_GETCURSEL, 0, 0) == 1);
    check("CBEM_DELETEITEM", SendMessageA(cbx, CBEM_DELETEITEM, 0, 0) == 1 && SendMessageA(cbx, CB_GETCOUNT, 0, 0) == 1);
    DestroyWindow(cbx);
    ImageList_Destroy(il);
    /* Tree view: TVM_SETITEM sets TVIS_SELECTED on items besides the
     * caret, as VCL's multi-select tree views (Delphi's Object
     * TreeView) do, and the caret stays put. */
    {
        HWND tv = CreateWindowExA(0, WC_TREEVIEWA, "", WS_CHILD | WS_VISIBLE | TVS_SHOWSELALWAYS, 0, 300, 200, 100, parent, (HMENU)20, wc.hInstance, NULL);
        TVINSERTSTRUCTA tis;
        TVITEMA tvi;
        HTREEITEM a, b;
        memset(&tis, 0, sizeof tis);
        tis.hParent = TVI_ROOT;
        tis.hInsertAfter = TVI_LAST;
        tis.item.mask = TVIF_TEXT;
        tis.item.pszText = "A";
        a = (HTREEITEM)SendMessageA(tv, TVM_INSERTITEMA, 0, (LPARAM)&tis);
        tis.item.pszText = "B";
        b = (HTREEITEM)SendMessageA(tv, TVM_INSERTITEMA, 0, (LPARAM)&tis);
        check("tree view: two items", tv != NULL && a != NULL && b != NULL);
        SendMessageA(tv, TVM_SELECTITEM, TVGN_CARET, (LPARAM)a);
        memset(&tvi, 0, sizeof tvi);
        tvi.mask = TVIF_STATE;
        tvi.hItem = b;
        tvi.state = TVIS_SELECTED;
        tvi.stateMask = TVIS_SELECTED;
        SendMessageA(tv, TVM_SETITEMA, 0, (LPARAM)&tvi);
        check("TVM_SETITEM TVIS_SELECTED: both selected, the caret stays",
              SendMessageA(tv, TVM_GETITEMSTATE, (WPARAM)b, TVIS_SELECTED) == TVIS_SELECTED
                  && SendMessageA(tv, TVM_GETITEMSTATE, (WPARAM)a, TVIS_SELECTED) == TVIS_SELECTED
                  && (HTREEITEM)SendMessageA(tv, TVM_GETNEXTITEM, TVGN_CARET, 0) == a);
        tvi.state = 0;
        SendMessageA(tv, TVM_SETITEMA, 0, (LPARAM)&tvi);
        check("TVM_SETITEM clears TVIS_SELECTED", SendMessageA(tv, TVM_GETITEMSTATE, (WPARAM)b, TVIS_SELECTED) == 0);
        DestroyWindow(tv);
    }
    winsock(parent);
    /* The animation control: a clip from a file, its size, play and stop. */
    {
        HWND an;
        MSG msg;
        DWORD t0;
        check("an AVI file written", write_avi("C:\\ADV32.AVI"));
        an = CreateWindowExA(0, ANIMATE_CLASSA, "", WS_CHILD | WS_VISIBLE, 300, 200, 50, 50, parent, (HMENU)77, wc.hInstance, NULL);
        check("animation control created", an != NULL);
        check("ACM_OPEN of a file", SendMessageA(an, ACM_OPENA, 0, (LPARAM) "C:\\ADV32.AVI"));
        GetClientRect(an, &r);
        checkv("ACM_OPEN: the control takes the frame's size", r.right == 4 && r.bottom == 2, r.right * 100 + r.bottom);
        commands = 0;
        check("ACM_PLAY", SendMessageA(an, ACM_PLAY, (WPARAM)2, MAKELONG(0, 0xffff)) && SendMessageA(an, ACM_ISPLAYING, 0, 0));
        checkv("ACN_START", commands == 1 && last_command == MAKEWPARAM(77, ACN_START), (long)last_command);
        t0 = GetTickCount();
        while (SendMessageA(an, ACM_ISPLAYING, 0, 0) && GetTickCount() - t0 < 3000) {
            if (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE))
                DispatchMessageA(&msg);
            else
                Sleep(10);
        }
        checkv("ACM_PLAY twice round: it stops, ACN_STOP", !SendMessageA(an, ACM_ISPLAYING, 0, 0) && last_command == MAKEWPARAM(77, ACN_STOP), (long)last_command);
        check("ACM_OPEN of nothing there", !SendMessageA(an, ACM_OPENA, 0, (LPARAM) "C:\\NOSUCH.AVI"));
        DestroyWindow(an);
        DeleteFileA("C:\\ADV32.AVI");
    }
    DestroyWindow(parent);
}

/* A STRRET's text (SHLWAPI's StrRetToBuf, which rs2 has only a stub
 * of). */
static HRESULT strret(STRRET *r, LPCITEMIDLIST pidl, char *buf, int n)
{
    switch (r->uType) {
    case STRRET_CSTR:
        lstrcpynA(buf, r->cStr, n);
        return S_OK;
    case STRRET_OFFSET:
        lstrcpynA(buf, (const char *)pidl + r->uOffset, n);
        return S_OK;
    case STRRET_WSTR:
        WideCharToMultiByte(CP_ACP, 0, r->pOleStr, -1, buf, n, NULL, NULL);
        CoTaskMemFree(r->pOleStr);
        return S_OK;
    }
    return E_FAIL;
}

/* SHELL32 (W32SHELL.DLL): special folders, the namespace (IShellFolder,
 * IShellFolder2, IEnumIDList), SHGetFileInfo, SHFileOperation,
 * CommandLineToArgvW. */
static int browse_inits, browse_changes;

static int CALLBACK browse_cb(HWND h, UINT m, LPARAM lp, LPARAM data)
{
    (void)lp;
    if (m == BFFM_INITIALIZED) {
        browse_inits++;
        SendMessageA(h, BFFM_SETSELECTIONA, TRUE, (LPARAM)(const char *)data);
        PostMessageA(h, WM_COMMAND, IDOK, 0);
    } else if (m == BFFM_SELCHANGED) {
        browse_changes++;
    }
    return 0;
}

static void browse(void)
{
    BROWSEINFOA bi;
    char name[MAX_PATH], path[MAX_PATH];
    LPITEMIDLIST p;
    memset(&bi, 0, sizeof bi);
    bi.pszDisplayName = name;
    bi.lpszTitle = "Pick a folder";
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_STATUSTEXT;
    bi.lpfn = browse_cb;
    bi.lParam = (LPARAM) "C:\\RS2";
    p = SHBrowseForFolderA(&bi);
    check("SHBrowseForFolder: BFFM_INITIALIZED, BFFM_SETSELECTION, OK", p != NULL && browse_inits == 1 && browse_changes >= 1);
    check("SHBrowseForFolder: the folder chosen", p && SHGetPathFromIDListA(p, path) && lstrcmpiA(path, "C:\\RS2") == 0 && lstrcmpiA(name, "RS2") == 0);
    if (p)
        CoTaskMemFree(p);
}

static void shell(void)
{
    char path[MAX_PATH], buf[MAX_PATH];
    LPITEMIDLIST pidl = NULL, child = NULL;
    IShellFolder *desk = NULL, *sf = NULL;
    IShellFolder2 *sf2 = NULL;
    IEnumIDList *en = NULL;
    IMalloc *mal = NULL;
    STRRET sr;
    SHELLDETAILS sd;
    SHFILEINFOA fi;
    SHFILEOPSTRUCTA op;
    ULONG got, attrs, eaten;
    WCHAR wpath[MAX_PATH], **argv;
    int argc, found = 0;
    DWORD_PTR r;
    HANDLE f;
    char from[MAX_PATH + 2], to[MAX_PATH + 2];

    check("SHGetMalloc", SHGetMalloc(&mal) == S_OK && mal != NULL);
    GetWindowsDirectoryA(buf, sizeof buf);
    check("SHGetSpecialFolderPath(CSIDL_WINDOWS)", SHGetSpecialFolderPathA(NULL, path, CSIDL_WINDOWS, FALSE) && lstrcmpiA(path, buf) == 0);
    check("SHGetFolderPath(CSIDL_SYSTEM)", SHGetFolderPathA(NULL, CSIDL_SYSTEM, NULL, 0, path) == S_OK && (GetFileAttributesA(path) & FILE_ATTRIBUTE_DIRECTORY));
    {
        /* Vista's: FOLDERID_Windows, FOLDERID_LocalAppDataLow (no CSIDL). */
        static const GUID windows = {0xf38bf404, 0x1d43, 0x42f2, {0x93, 0x05, 0x67, 0xde, 0x0b, 0x28, 0xfc, 0x23}};
        static const GUID low = {0xa520a1a4, 0x1780, 0x4ff6, {0xbd, 0x18, 0x16, 0x73, 0x43, 0xc5, 0xaf, 0x16}};
        typedef HRESULT(WINAPI * KNOWN)(const GUID *, DWORD, HANDLE, WCHAR **);
        KNOWN known = (KNOWN)(void *)GetProcAddress(GetModuleHandleA("shell32"), "SHGetKnownFolderPath");
        WCHAR *w = NULL;
        check("SHGetKnownFolderPath(FOLDERID_Windows)", known && known(&windows, 0, NULL, &w) == S_OK && w && WideCharToMultiByte(CP_ACP, 0, w, -1, path, sizeof path, NULL, NULL) && lstrcmpiA(path, buf) == 0);
        CoTaskMemFree(w);
        w = NULL;
        check("SHGetKnownFolderPath(LocalAppDataLow)", known && known(&low, 0x4000, NULL, &w) == S_OK && w && lstrlenW(w) > 8);
        CoTaskMemFree(w);
        check("SHGetKnownFolderPath: an unknown ID", known && FAILED(known(&GUID_NULL, 0, NULL, &w)) && w == NULL);
    }
    /* The user's folders are under USERPROFILE ("My Documents" needs a
     * file system with long names: not this VM's FAT boot disk). */
    if (SHGetSpecialFolderPathA(NULL, path, CSIDL_PERSONAL, TRUE))
        check("SHGetSpecialFolderPath(CSIDL_PERSONAL)", strstr(path, "My Documents") != NULL && (GetFileAttributesA(path) & FILE_ATTRIBUTE_DIRECTORY));
    check("SHGetSpecialFolderLocation(CSIDL_DESKTOP): the empty list", SHGetSpecialFolderLocation(NULL, CSIDL_DESKTOP, &pidl) == S_OK && pidl && pidl->mkid.cb == 0);
    CoTaskMemFree(pidl);
    check("SHGetSpecialFolderLocation(CSIDL_DRIVES)", SHGetSpecialFolderLocation(NULL, CSIDL_DRIVES, &pidl) == S_OK && pidl && pidl->mkid.cb != 0);
    check("SHGetPathFromIDList(My Computer) fails", !SHGetPathFromIDListA(pidl, buf));
    CoTaskMemFree(pidl);

    check("SHGetDesktopFolder", SHGetDesktopFolder(&desk) == S_OK && desk != NULL);
    MultiByteToWideChar(CP_ACP, 0, "C:\\RS2", -1, wpath, MAX_PATH);
    attrs = SFGAO_FOLDER | SFGAO_FILESYSTEM;
    check("ParseDisplayName(C:\\RS2)", IShellFolder_ParseDisplayName(desk, NULL, NULL, wpath, &eaten, &pidl, &attrs) == S_OK && pidl
          && (attrs & SFGAO_FOLDER) && (attrs & SFGAO_FILESYSTEM));
    check("SHGetPathFromIDList", SHGetPathFromIDListA(pidl, buf) && lstrcmpiA(buf, "C:\\RS2") == 0);
    memset(&sr, 0, sizeof sr);
    check("GetDisplayNameOf(SHGDN_FORPARSING)", IShellFolder_GetDisplayNameOf(desk, pidl, SHGDN_FORPARSING, &sr) == S_OK && strret(&sr, pidl, buf, sizeof buf) == S_OK
          && lstrcmpiA(buf, "C:\\RS2") == 0);
    check("BindToObject(IShellFolder)", IShellFolder_BindToObject(desk, pidl, NULL, &IID_IShellFolder, (void **)&sf) == S_OK && sf != NULL);
    check("EnumObjects", sf && IShellFolder_EnumObjects(sf, NULL, SHCONTF_FOLDERS | SHCONTF_NONFOLDERS, &en) == S_OK && en != NULL);
    while (en && IEnumIDList_Next(en, 1, &child, &got) == S_OK && got == 1) {
        memset(&sr, 0, sizeof sr);
        IShellFolder_GetDisplayNameOf(sf, child, SHGDN_INFOLDER, &sr);
        strret(&sr, child, buf, sizeof buf);
        if (lstrcmpiA(buf, SELF) == 0) {
            attrs = 0xffffffff;
            found = IShellFolder_GetAttributesOf(sf, 1, (LPCITEMIDLIST *)&child, &attrs) == S_OK && !(attrs & SFGAO_FOLDER) && (attrs & SFGAO_FILESYSTEM);
            if (IShellFolder_QueryInterface(sf, &IID_IShellFolder2, (void **)&sf2) == S_OK) {
                memset(&sd, 0, sizeof sd);
                found = found && IShellFolder2_GetDetailsOf(sf2, child, 2, &sd) == S_OK && strret(&sd.str, child, buf, sizeof buf) == S_OK
                        && strcmp(buf, "Application") == 0;
                memset(&sd, 0, sizeof sd);
                found = found && IShellFolder2_GetDetailsOf(sf2, NULL, 1, &sd) == S_OK && strret(&sd.str, NULL, buf, sizeof buf) == S_OK
                        && strcmp(buf, "Size") == 0 && sd.fmt == LVCFMT_RIGHT;
                IShellFolder2_Release(sf2);
            }
        }
        CoTaskMemFree(child);
    }
    check("the folder's items: ADV32.EXE, its attributes and details", found);
    if (en)
        IEnumIDList_Release(en);
    if (sf)
        IShellFolder_Release(sf);

    memset(&fi, 0, sizeof fi);
    r = SHGetFileInfoA((LPCSTR)pidl, 0, &fi, sizeof fi, SHGFI_PIDL | SHGFI_SYSICONINDEX | SHGFI_SMALLICON | SHGFI_DISPLAYNAME | SHGFI_TYPENAME);
    check("SHGetFileInfo(PIDL): the system image list, the name, the type", r != 0 && ImageList_GetImageCount((HIMAGELIST)r) > 5
          && strcmp(fi.szDisplayName, "RS2") == 0 && strcmp(fi.szTypeName, "File Folder") == 0);
    memset(&fi, 0, sizeof fi);
    check("SHGetFileInfo(USEFILEATTRIBUTES)", SHGetFileInfoA("x.txt", FILE_ATTRIBUTE_NORMAL, &fi, sizeof fi, SHGFI_USEFILEATTRIBUTES | SHGFI_TYPENAME) && strcmp(fi.szTypeName, "Text Document") == 0);
    CoTaskMemFree(pidl);
    IShellFolder_Release(desk);

    /* SHFileOperation: copy, then delete. */
    GetTempPathA(sizeof path, path);
    f = CreateFileA("C:\\shtest1.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CloseHandle(f);
    memset(from, 0, sizeof from);
    memset(to, 0, sizeof to);
    strcpy(from, "C:\\shtest1.txt");
    strcpy(to, "C:\\shtest2.txt");
    memset(&op, 0, sizeof op);
    op.wFunc = FO_COPY;
    op.pFrom = from;
    op.pTo = to;
    op.fFlags = FOF_SILENT | FOF_NOCONFIRMATION;
    check("SHFileOperation(FO_COPY)", SHFileOperationA(&op) == 0 && GetFileAttributesA("C:\\shtest2.txt") != INVALID_FILE_ATTRIBUTES);
    strcpy(from, "C:\\shtest?.txt");
    from[strlen(from) + 1] = 0;
    op.wFunc = FO_DELETE;
    op.pTo = NULL;
    check("SHFileOperation(FO_DELETE), a wildcard", SHFileOperationA(&op) == 0 && GetFileAttributesA("C:\\shtest1.txt") == INVALID_FILE_ATTRIBUTES
          && GetFileAttributesA("C:\\shtest2.txt") == INVALID_FILE_ATTRIBUTES);

    argv = CommandLineToArgvW(L"prog.exe one \"two three\" fo\\\"ur", &argc);
    check("CommandLineToArgvW", argv && argc == 4 && lstrcmpW(argv[1], L"one") == 0 && lstrcmpW(argv[2], L"two three") == 0 && lstrcmpW(argv[3], L"fo\"ur") == 0);
    LocalFree(argv);
    browse();
    check("ShellExecute of a document: SE_ERR_NOASSOC", (INT_PTR)ShellExecuteA(NULL, "open", "C:\\CONFIG.SYS", NULL, NULL, SW_SHOW) == SE_ERR_NOASSOC);
    {
        /* A document of a class the registry knows, and a text file. */
        static const char cmd[] = "C:\\OS2\\CMD.EXE /C COPY \"%1\" C:\\SHASSOC.OUT";
        SHELLEXECUTEINFOA se = { sizeof se, SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI };
        char exe[MAX_PATH] = "";
        HANDLE f = CreateFileA("C:\\SHASSOC.ZZ9", GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
        DWORD n;
        WriteFile(f, "assoc", 5, &n, 0);
        CloseHandle(f);
        RegSetValueA(HKEY_CLASSES_ROOT, ".ZZ9", REG_SZ, "rs2test.zz9", 11);
        RegSetValueA(HKEY_CLASSES_ROOT, "rs2test.zz9\\shell\\open\\command", REG_SZ, cmd, sizeof cmd - 1);
        check("FindExecutable: the association's", (INT_PTR)FindExecutableA("C:\\SHASSOC.ZZ9", NULL, exe) > 32 && !lstrcmpiA(exe, "C:\\OS2\\CMD.EXE"));
        se.lpFile = "C:\\SHASSOC.ZZ9";
        se.nShow = SW_SHOW;
        check("ShellExecuteEx of a document runs its program", ShellExecuteExA(&se) && se.hProcess && WaitForSingleObject(se.hProcess, 20000) == WAIT_OBJECT_0);
        check("ShellExecuteEx: with the document", GetFileAttributesA("C:\\SHASSOC.OUT") != INVALID_FILE_ATTRIBUTES);
        CloseHandle(se.hProcess);
        check("ShellExecute: a verb the class lacks", (INT_PTR)ShellExecuteA(NULL, "print", "C:\\SHASSOC.ZZ9", NULL, NULL, SW_SHOW) == SE_ERR_NOASSOC);
        MoveFileA("C:\\SHASSOC.ZZ9", "C:\\SHASSOC.TXT");
        check("FindExecutable: text", (INT_PTR)FindExecutableA("C:\\SHASSOC.TXT", NULL, exe) > 32 && !lstrcmpiA(exe, "E.EXE"));
        DeleteFileA("C:\\SHASSOC.TXT");
        DeleteFileA("C:\\SHASSOC.OUT");
        RegDeleteKeyA(HKEY_CLASSES_ROOT, "rs2test.zz9\\shell\\open\\command");
        RegDeleteKeyA(HKEY_CLASSES_ROOT, "rs2test.zz9\\shell\\open");
        RegDeleteKeyA(HKEY_CLASSES_ROOT, "rs2test.zz9\\shell");
        RegDeleteKeyA(HKEY_CLASSES_ROOT, "rs2test.zz9");
        RegDeleteKeyA(HKEY_CLASSES_ROOT, ".ZZ9");
    }
}

/* KERNEL32: INI files, file mappings, a program loaded as a data file. */
/* GlobalAlloc's moveable blocks: the handle stays when the block moves. */
static void moveable_memory(void)
{
    HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE, 16), h0;
    char *p = GlobalLock(h), *q;
    check("GMEM_MOVEABLE: GlobalLock gives the block, not the handle", h && p && (void *)p != (void *)h && GlobalSize(h) == 16);
    strcpy(p, "moveable");
    SetLastError(5);
    check("GlobalUnlock: FALSE, no error, at a lock count of 0", !GlobalUnlock(h) && GetLastError() == 0);
    check("GlobalReAlloc keeps the handle; the data moves with it", GlobalReAlloc(h, 200000, GMEM_MOVEABLE) == h
        && GlobalSize(h) == 200000 && (q = GlobalLock(h)) && strcmp(q, "moveable") == 0 && GlobalHandle(q) == h
        && (GlobalFlags(h) & 0xff) == 1 && !GlobalUnlock(h));
    check("GlobalFree of a moveable block", GlobalFree(h) == NULL);
    h0 = GlobalAlloc(GMEM_MOVEABLE, 0);
    check("a moveable block of 0 bytes: discarded until reallocated", h0 && GlobalSize(h0) == 0 && GlobalLock(h0) == NULL
        && (GlobalFlags(h0) & GMEM_DISCARDED) && GlobalReAlloc(h0, 8, GMEM_MOVEABLE) == h0 && GlobalSize(h0) == 8
        && GlobalLock(h0) != NULL && !GlobalUnlock(h0) && GlobalFree(h0) == NULL);
    p = GlobalAlloc(GMEM_FIXED, 8);
    check("GMEM_FIXED: the handle is the address", p && GlobalLock(p) == p && GlobalHandle(p) == p && GlobalFree(p) == NULL);
}

static void kernel_more(void)
{
    moveable_memory();
    char b[256];
    DWORD n;
    HANDLE f, m, m2;
    char *v1, *v2;
    HMODULE h;
    const char *ini = "C:\\ADV32.INI";

    {
        WIN32_FIND_DATAA fd;
        SetLastError(0);
        check("FindFirstFileA of a root (\"C:\\\") finds nothing", FindFirstFileA("C:\\", &fd) == INVALID_HANDLE_VALUE
            && GetLastError() == ERROR_FILE_NOT_FOUND);
    }

    DeleteFileA(ini);
    check("WritePrivateProfileString", WritePrivateProfileStringA("Sec", "Key", "Value", ini));
    check("WritePrivateProfileString, another key", WritePrivateProfileStringA("Sec", "Num", "42", ini));
    check("WritePrivateProfileString, another section", WritePrivateProfileStringA("Two", "A", "\"quoted\"", ini));
    n = GetPrivateProfileStringA("sec", "KEY", "x", b, sizeof b, ini);
    checkv("GetPrivateProfileString (no case)", n == 5 && strcmp(b, "Value") == 0, n);
    n = GetPrivateProfileStringA("Sec", "None", "  def  ", b, sizeof b, ini);
    check("GetPrivateProfileString, the default (trimmed)", n == 3 && strcmp(b, "def") == 0);
    n = GetPrivateProfileStringA("Two", "A", "", b, sizeof b, ini);
    check("GetPrivateProfileString, quotes go", strcmp(b, "quoted") == 0);
    n = GetPrivateProfileStringA("Sec", "Key", "", b, 4, ini);
    checkv("GetPrivateProfileString, truncated", n == 3 && strcmp(b, "Val") == 0, n);
    check("GetPrivateProfileInt", GetPrivateProfileIntA("Sec", "Num", 0, ini) == 42 && GetPrivateProfileIntA("Sec", "None", 7, ini) == 7);
    n = GetPrivateProfileStringA("Sec", NULL, "", b, sizeof b, ini);
    check("GetPrivateProfileString, the keys", n == 8 && memcmp(b, "Key\0Num\0", 9) == 0);
    n = GetPrivateProfileSectionNamesA(b, sizeof b, ini);
    check("GetPrivateProfileSectionNames", n == 8 && memcmp(b, "Sec\0Two\0", 9) == 0);
    n = GetPrivateProfileSectionA("Sec", b, sizeof b, ini);
    check("GetPrivateProfileSection", memcmp(b, "Key=Value\0Num=42\0", 18) == 0);
    WritePrivateProfileStringA("Sec", "Key", NULL, ini);
    n = GetPrivateProfileStringA("Sec", "Key", "gone", b, sizeof b, ini);
    check("WritePrivateProfileString, a key deleted", strcmp(b, "gone") == 0 && GetPrivateProfileIntA("Sec", "Num", 0, ini) == 42);
    WritePrivateProfileStringA("Two", NULL, NULL, ini);
    n = GetPrivateProfileSectionNamesA(b, sizeof b, ini);
    check("WritePrivateProfileString, a section deleted", n == 4 && memcmp(b, "Sec\0", 5) == 0);
    DeleteFileA(ini);
    {
        /* A line without "=" is a key without a value (Outlook's
         * outlbar.inf): listed among the keys, the default by name. */
        HANDLE f = CreateFileA(ini, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        static const char text[] = "[Bar]\r\n; a comment\r\nToday\r\nInbox=1,0\r\n\r\n[Other]\r\nX=1\r\n";
        DWORD w;
        WriteFile(f, text, sizeof text - 1, &w, NULL);
        CloseHandle(f);
        n = GetPrivateProfileStringA("Bar", NULL, "", b, sizeof b, ini);
        checkv("GetPrivateProfileString, the keys: a line without \"=\" is one", n == 12 && memcmp(b, "Today\0Inbox\0", 13) == 0, n);
        n = GetPrivateProfileStringA("Bar", "Today", "dflt", b, sizeof b, ini);
        check("GetPrivateProfileString of a key without a value: the default", strcmp(b, "dflt") == 0);
        n = GetPrivateProfileSectionA("Bar", b, sizeof b, ini);
        check("GetPrivateProfileSection: the line as it is", memcmp(b, "Today\0Inbox=1,0\0", 18) == 0);
        DeleteFileA(ini);
    }

    m = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 0x20000, "ADV32MAP");
    check("CreateFileMapping of the paging file", m != NULL && GetLastError() == 0);
    v1 = m ? MapViewOfFile(m, FILE_MAP_ALL_ACCESS, 0, 0, 0) : NULL;
    v2 = m ? MapViewOfFile(m, FILE_MAP_ALL_ACCESS, 0, 0x10000, 0) : NULL; /* (a multiple of 64 KB) */
    if (v1 && v2) {
        strcpy(v1 + 0x10000, "shared");
        check("MapViewOfFile: two views, the same memory", strcmp(v2, "shared") == 0);
    } else {
        check("MapViewOfFile", 0);
    }
    m2 = OpenFileMappingA(FILE_MAP_READ, FALSE, "ADV32MAP");
    v2 = m2 ? MapViewOfFile(m2, FILE_MAP_READ, 0, 0, 0) : NULL;
    check("OpenFileMapping by name", v2 && strcmp(v2 + 0x10000, "shared") == 0);
    m2 = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 0x20000, "ADV32MAP");
    check("CreateFileMapping of one there: ERROR_ALREADY_EXISTS", m2 != NULL && GetLastError() == ERROR_ALREADY_EXISTS);
    v2 = m2 ? MapViewOfFile(m2, FILE_MAP_READ, 0, 0, 0) : NULL;
    if (v2)
        UnmapViewOfFile(v2);
    CloseHandle(m2);
    check("the first mapping's view stays when a second one is closed", v1 && !IsBadReadPtr(v1 + 0x10000, 7) && strcmp(v1 + 0x10000, "shared") == 0);
    if (v1)
        check("UnmapViewOfFile", UnmapViewOfFile(v1));
    CloseHandle(m);
    {
        /* SEC_RESERVE, as MAPI's shared heap: reserved until committed. */
        MEMORY_BASIC_INFORMATION mbi;
        HANDLE r1 = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE | SEC_RESERVE, 0, 0x40000, "ADV32RES"), r2;
        char *a = r1 ? MapViewOfFile(r1, FILE_MAP_WRITE, 0, 0, 0) : NULL, *b2;
        check("SEC_RESERVE: the view is reserved", a && VirtualQuery(a, &mbi, sizeof mbi) && mbi.State == MEM_RESERVE);
        check("SEC_RESERVE: VirtualAlloc commits a part", a && VirtualAlloc(a, 0x10000, MEM_COMMIT, PAGE_READWRITE) == a
            && VirtualQuery(a, &mbi, sizeof mbi) && mbi.State == MEM_COMMIT && VirtualQuery(a + 0x10000, &mbi, sizeof mbi) && mbi.State == MEM_RESERVE);
        if (a)
            strcpy(a + 100, "heap");
        r2 = OpenFileMappingA(FILE_MAP_WRITE, FALSE, "ADV32RES");
        b2 = r2 ? MapViewOfFile(r2, FILE_MAP_WRITE, 0, 0, 0) : NULL;
        check("SEC_RESERVE: another view sees it committed", b2 && VirtualQuery(b2, &mbi, sizeof mbi) && mbi.State == MEM_COMMIT && !strcmp(b2 + 100, "heap"));
        CloseHandle(r2);
        CloseHandle(r1);
    }

    f = CreateFileA("C:\\ADV32MAP.TXT", GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    WriteFile(f, "hello, mapping", 14, &n, NULL);
    m = CreateFileMappingA(f, NULL, PAGE_READWRITE, 0, 0, NULL);
    v1 = m ? MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0) : NULL;
    check("MapViewOfFile of a file", v1 && memcmp(v1, "hello, mapping", 14) == 0);
    if (v1) {
        v1[0] = 'H';
        UnmapViewOfFile(v1);
    }
    CloseHandle(m);
    SetFilePointer(f, 0, NULL, FILE_BEGIN);
    memset(b, 0, sizeof b);
    ReadFile(f, b, 14, &n, NULL);
    check("UnmapViewOfFile writes a view back", memcmp(b, "Hello, mapping", 14) == 0);
    CloseHandle(f);
    DeleteFileA("C:\\ADV32MAP.TXT");

    SetLastError(0);
    check("GetFullPathName of an empty name: ERROR_INVALID_NAME", GetFullPathNameA("", sizeof b, b, NULL) == 0 && GetLastError() == ERROR_INVALID_NAME);
    h = LoadLibraryExA("C:\\RS2\\GUI32.EXE", NULL, LOAD_LIBRARY_AS_DATAFILE);
    check("LoadLibraryEx of a program as a data file", h != NULL);
    if (h) {
        check("FindResource in a data file", FindResourceA(h, MAKEINTRESOURCEA(1), (LPCSTR)RT_MENU) != NULL);
        n = LoadStringA(h, 200, b, sizeof b);
        check("LoadString from a data file", n == 16 && strcmp(b, "Hello, resources") == 0);
        check("FreeLibrary of a data file", FreeLibrary(h));
    }
}

/* KERNEL32's image in a debuggee, as a debugger reads it: the address
 * of an export found through its export table. */

static UINT_PTR remote_export(HANDLE process, UINT_PTR base, const char *want)
{
    IMAGE_DOS_HEADER dos;
    IMAGE_NT_HEADERS nt;
    IMAGE_EXPORT_DIRECTORY dir;
    SIZE_T got;
    DWORD i, rva, fn;
    WORD ord;
    char name[64];
    if (!ReadProcessMemory(process, (LPCVOID)(UINT_PTR)base, &dos, sizeof dos, &got) || dos.e_magic != IMAGE_DOS_SIGNATURE
        || !ReadProcessMemory(process, (LPCVOID)(UINT_PTR)(base + dos.e_lfanew), &nt, sizeof nt, &got) || nt.Signature != IMAGE_NT_SIGNATURE)
        return 0;
    rva = nt.OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT].VirtualAddress;
    if (!rva || !ReadProcessMemory(process, (LPCVOID)(UINT_PTR)(base + rva), &dir, sizeof dir, &got))
        return 0;
    for (i = 0; i < dir.NumberOfNames; i++) {
        memset(name, 0, sizeof name);
        if (!ReadProcessMemory(process, (LPCVOID)(UINT_PTR)(base + dir.AddressOfNames + 4 * i), &rva, 4, &got)
            || !ReadProcessMemory(process, (LPCVOID)(UINT_PTR)(base + rva), name, sizeof name - 1, &got))
            return 0;
        if (strcmp(name, want) == 0) {
            ReadProcessMemory(process, (LPCVOID)(UINT_PTR)(base + dir.AddressOfNameOrdinals + 2 * i), &ord, 2, &got);
            ReadProcessMemory(process, (LPCVOID)(UINT_PTR)(base + dir.AddressOfFunctions + 4 * ord), &fn, 4, &got);
            return base + fn;
        }
    }
    return 0;
}

/* The debug API: ADV32 debugs a copy of itself ("ADV32 child"), which
 * says something with OutputDebugString, breaks with DebugBreak and ends
 * with code 7. */
static int child(void)
{
    OutputDebugStringA("child here");
    DebugBreak();
    return 7;
}

/* "ADV32 odschild": two threads say 300 things each with
 * OutputDebugString at the same time (Delphi's IDE hung on that). */
static DWORD WINAPI ods_thread(LPVOID arg)
{
    char b[40];
    int i;
    for (i = 1; i <= 300; i++) {
        snprintf(b, sizeof b, "ods %s %d", (const char *)arg, i);
        OutputDebugStringA(b);
    }
    return 0;
}

static int ods_child(void)
{
    HANDLE t = CreateThread(NULL, 0, ods_thread, "two", 0, NULL);
    ods_thread("one");
    WaitForSingleObject(t, INFINITE);
    return 9;
}

/* A debugger of that, as Delphi's: each string read from the process,
 * the thread's registers asked for. */
static void debugging_threads(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 16], text[40];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DEBUG_EVENT ev;
    HANDLE process = NULL, threads[8][2];
    int nthreads = 0, said = 0, read_ok = 0, ctx_ok = 0, code = -1, n = 0, i;
    SIZE_T got;

    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(cmd, sizeof cmd, "\"%s\" odschild", self);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, DEBUG_ONLY_THIS_PROCESS, NULL, NULL, &si, &pi)) {
        check("CreateProcess(DEBUG_ONLY_THIS_PROCESS), two threads", 0);
        return;
    }
    while (n++ < 2000 && WaitForDebugEvent(&ev, 20000)) {
        DWORD status = DBG_CONTINUE;
        if (ev.dwDebugEventCode == CREATE_PROCESS_DEBUG_EVENT) {
            process = ev.u.CreateProcessInfo.hProcess;
            threads[nthreads][0] = (HANDLE)(UINT_PTR)ev.dwThreadId;
            threads[nthreads++][1] = ev.u.CreateProcessInfo.hThread;
            if (ev.u.CreateProcessInfo.hFile)
                CloseHandle(ev.u.CreateProcessInfo.hFile);
        } else if (ev.dwDebugEventCode == CREATE_THREAD_DEBUG_EVENT && nthreads < 8) {
            threads[nthreads][0] = (HANDLE)(UINT_PTR)ev.dwThreadId;
            threads[nthreads++][1] = ev.u.CreateThread.hThread;
        } else if (ev.dwDebugEventCode == LOAD_DLL_DEBUG_EVENT) {
            if (ev.u.LoadDll.hFile)
                CloseHandle(ev.u.LoadDll.hFile);
        } else if (ev.dwDebugEventCode == EXCEPTION_DEBUG_EVENT) {
            if (ev.u.Exception.ExceptionRecord.ExceptionCode != EXCEPTION_BREAKPOINT)
                status = DBG_EXCEPTION_NOT_HANDLED;
        } else if (ev.dwDebugEventCode == OUTPUT_DEBUG_STRING_EVENT) {
            said++;
            memset(text, 0, sizeof text);
            if (ReadProcessMemory(process, ev.u.DebugString.lpDebugStringData, text, 39, &got) && strncmp(text, "ods ", 4) == 0)
                read_ok++;
            for (i = 0; i < nthreads; i++) {
                CONTEXT ctx;
                ctx.ContextFlags = CONTEXT_FULL;
                if ((DWORD)(UINT_PTR)threads[i][0] == ev.dwThreadId && GetThreadContext(threads[i][1], &ctx) && ctx.EIP)
                    ctx_ok++;
            }
        } else if (ev.dwDebugEventCode == EXIT_PROCESS_DEBUG_EVENT) {
            code = ev.u.ExitProcess.dwExitCode;
            ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, status);
            break;
        }
        ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, status);
    }
    checkv("two threads' OutputDebugString under a debugger: 600 events", said == 600, said);
    checkv("each string read, each thread's registers", read_ok == 600 && ctx_ok == 600, read_ok * 1000 + ctx_ok);
    checkv("then EXIT_PROCESS_DEBUG_EVENT", code == 9, code);
    if (code != 9)
        TerminateProcess(pi.hProcess, 1);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
}

static void debugging(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 16], text[32];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DEBUG_EVENT ev;
    CONTEXT ctx;
    HANDLE thread = NULL, process = NULL;
    int created = 0, breaks = 0, said = 0, exited = 0, code = -1, eip_ok = 0, mem_ok = 0, n = 0, exit_ctx = 0, k32 = 0;
    SIZE_T got;
    char mz[2];

    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(cmd, sizeof cmd, "\"%s\" child", self);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, DEBUG_ONLY_THIS_PROCESS, NULL, NULL, &si, &pi)) {
        check("CreateProcess(DEBUG_ONLY_THIS_PROCESS)", 0);
        return;
    }
    while (n++ < 200 && WaitForDebugEvent(&ev, 20000)) {
        DWORD status = DBG_CONTINUE;
        switch (ev.dwDebugEventCode) {
        case CREATE_PROCESS_DEBUG_EVENT:
            created++;
            process = ev.u.CreateProcessInfo.hProcess;
            thread = ev.u.CreateProcessInfo.hThread;
            mem_ok = ReadProcessMemory(process, ev.u.CreateProcessInfo.lpBaseOfImage, mz, 2, &got) && got == 2 && mz[0] == 'M' && mz[1] == 'Z';
            if (ev.u.CreateProcessInfo.hFile)
                CloseHandle(ev.u.CreateProcessInfo.hFile);
            break;
        case LOAD_DLL_DEBUG_EVENT:
            if (ev.u.LoadDll.hFile)
                CloseHandle(ev.u.LoadDll.hFile);
            {
                /* KERNEL32, with its exports where ours are. */
                UINT_PTR at = 0;
                char path[MAX_PATH] = "";
                SIZE_T got;
                if (ev.u.LoadDll.lpImageName && ReadProcessMemory(process, ev.u.LoadDll.lpImageName, &at, sizeof at, &got) && at)
                    ReadProcessMemory(process, (LPCVOID)(UINT_PTR)at, path, sizeof path - 1, &got);
                if (strstr(path, "KERNEL32.DLL") && !breaks)
                    k32 = remote_export(process, (UINT_PTR)ev.u.LoadDll.lpBaseOfDll, "VirtualAlloc")
                          == (UINT_PTR)GetProcAddress(GetModuleHandleA("kernel32"), "VirtualAlloc");
            }
            break;
        case EXCEPTION_DEBUG_EVENT:
            if (ev.u.Exception.ExceptionRecord.ExceptionCode == EXCEPTION_BREAKPOINT) {
                breaks++;
                if (breaks == 2) {
                    ctx.ContextFlags = CONTEXT_CONTROL;
                    eip_ok = GetThreadContext(thread, &ctx)
                             && ctx.EIP == (UINT_PTR)ev.u.Exception.ExceptionRecord.ExceptionAddress + 1;
                }
            } else {
                status = DBG_EXCEPTION_NOT_HANDLED;
            }
            break;
        case OUTPUT_DEBUG_STRING_EVENT:
            memset(text, 0, sizeof text);
            if (ReadProcessMemory(process, ev.u.DebugString.lpDebugStringData, text, ev.u.DebugString.nDebugStringLength < 31 ? ev.u.DebugString.nDebugStringLength : 31, &got)
                && strcmp(text, "child here") == 0)
                said++;
            break;
        case EXIT_PROCESS_DEBUG_EVENT:
            exited++;
            code = ev.u.ExitProcess.dwExitCode;
            /* Its thread is there for the debugger still (Delphi clears
             * its data breakpoints so). */
            ctx.ContextFlags = CONTEXT_FULL | CONTEXT_DEBUG_REGISTERS;
            exit_ctx = GetThreadContext(thread, &ctx) && ctx.EIP != 0;
            ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS;
            ctx.Dr7 = 0;
            exit_ctx = exit_ctx && SetThreadContext(thread, &ctx);
            break;
        }
        ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, status);
        if (exited)
            break;
    }
    check("at EXIT_PROCESS_DEBUG_EVENT: Get/SetThreadContext of its thread", exit_ctx);
    check("LOAD_DLL_DEBUG_EVENT for KERNEL32 before the loader breakpoint, its exports readable", k32);
    check("CREATE_PROCESS_DEBUG_EVENT, once", created == 1);
    check("ReadProcessMemory: the program's MZ", mem_ok);
    checkv("EXCEPTION_BREAKPOINT: the loader's, then DebugBreak's", breaks == 2, breaks);
    check("GetThreadContext at a breakpoint: EIP after the INT 3", eip_ok);
    check("OUTPUT_DEBUG_STRING_EVENT", said == 1);
    checkv("EXIT_PROCESS_DEBUG_EVENT with the code", exited == 1 && code == 7, code);
    checkv("WaitForSingleObject on the process after it", WaitForSingleObject(pi.hProcess, 5000) == WAIT_OBJECT_0, 0);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
}

/* Hardware breakpoints and DebugBreakProcess: "ADV32 hwchild" writes
 * `watched` three times and calls hw_target twice (a data and an
 * instruction breakpoint, set at the loader breakpoint), then sleeps
 * until the debugger breaks in and ends it. */
static volatile LONG watched;
static volatile LONG hw_calls;

__attribute__((noinline)) static void hw_target(void)
{
    hw_calls++;
}

static int hwchild(void)
{
    int i;
    for (i = 0; i < 3; i++)
        watched = i + 1;
    hw_target();
    hw_target();
    for (;;)
        Sleep(20);
}

static void hw_breakpoints(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 16];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DEBUG_EVENT ev;
    CONTEXT ctx;
    HANDLE thread = NULL, process = NULL;
    int breaks = 0, writes = 0, execs = 0, set_ok = 0, eip_ok = 1, broke = 0, exited = 0, code = -1, n = 0, asked = 0;
    int stage = 0, av = 0, prot_ok = 0;
    DWORD old = 0;
    UINT_PTR page = (UINT_PTR)&hwchild & ~(UINT_PTR)0xfff;

    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(cmd, sizeof cmd, "\"%s\" hwchild", self);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, DEBUG_ONLY_THIS_PROCESS, NULL, NULL, &si, &pi)) {
        check("CreateProcess(hwchild)", 0);
        return;
    }
    while (n++ < 300) {
        DWORD status = DBG_CONTINUE;
        if (!WaitForDebugEvent(&ev, broke ? 10000 : 1000)) {
            /* Sleeping after its hits: take its code's access away
             * (Delphi's Pause), then break in. */
            if (writes != 3 || execs != 2 || stage > 1)
                break;
            if (stage == 0) {
                stage = 1;
                prot_ok = VirtualProtectEx(process, (LPVOID)(UINT_PTR)page, 0x1000, PAGE_NOACCESS, &old) && old != PAGE_NOACCESS;
                continue;
            }
            stage = 2;
            asked = 1;
            check("DebugBreakProcess", DebugBreakProcess(process));
            continue;
        }
        switch (ev.dwDebugEventCode) {
        case CREATE_PROCESS_DEBUG_EVENT:
            process = ev.u.CreateProcessInfo.hProcess;
            thread = ev.u.CreateProcessInfo.hThread;
            if (ev.u.CreateProcessInfo.hFile)
                CloseHandle(ev.u.CreateProcessInfo.hFile);
            break;
        case LOAD_DLL_DEBUG_EVENT:
            if (ev.u.LoadDll.hFile)
                CloseHandle(ev.u.LoadDll.hFile);
            break;
        case EXCEPTION_DEBUG_EVENT:
            switch (ev.u.Exception.ExceptionRecord.ExceptionCode) {
            case EXCEPTION_BREAKPOINT:
                if (++breaks == 1) {
                    /* The loader's: DR0 a 4-byte write watch on
                     * `watched` (the same address in the child), DR1 an
                     * instruction breakpoint on hw_target. */
                    memset(&ctx, 0, sizeof ctx);
                    ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS;
                    ctx.Dr0 = (UINT_PTR)&watched;
                    ctx.Dr1 = (UINT_PTR)&hw_target;
                    ctx.Dr7 = 0x1 | 0x4 | (0x1 << 16) | (0x3 << 18);
                    set_ok = SetThreadContext(thread, &ctx);
                    memset(&ctx, 0, sizeof ctx);
                    ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS;
                    set_ok = set_ok && GetThreadContext(thread, &ctx) && ctx.Dr0 == (UINT_PTR)&watched && (ctx.Dr7 & 0xf) == 5;
                } else if (asked) {
                    broke++;
                    TerminateProcess(process, 9);
                }
                break;
            case EXCEPTION_SINGLE_STEP:
                memset(&ctx, 0, sizeof ctx);
                ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS | CONTEXT_CONTROL;
                if (GetThreadContext(thread, &ctx)) {
                    if (ctx.Dr6 & 1)
                        writes++;
                    if (ctx.Dr6 & 2) {
                        execs++;
                        eip_ok = eip_ok && ctx.EIP == (UINT_PTR)&hw_target;
                    }
                    /* The debugger clears DR6, as on Windows. */
                    ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS;
                    ctx.Dr6 = 0;
                    SetThreadContext(thread, &ctx);
                }
                break;
            case EXCEPTION_ACCESS_VIOLATION:
                if (stage == 1 && !av && ((UINT_PTR)ev.u.Exception.ExceptionRecord.ExceptionAddress & ~(UINT_PTR)0xfff) == page) {
                    /* Its access back: it goes on at the instruction. */
                    DWORD was;
                    av = VirtualProtectEx(process, (LPVOID)(UINT_PTR)page, 0x1000, old, &was) && was == PAGE_NOACCESS;
                    break;
                }
                status = DBG_EXCEPTION_NOT_HANDLED;
                break;
            default:
                status = DBG_EXCEPTION_NOT_HANDLED;
            }
            break;
        case EXIT_PROCESS_DEBUG_EVENT:
            exited++;
            code = ev.u.ExitProcess.dwExitCode;
            break;
        }
        ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, status);
        if (exited)
            break;
    }
    check("SetThreadContext(CONTEXT_DEBUG_REGISTERS), read back", set_ok);
    checkv("a data breakpoint: each write (DR6 B0)", writes == 3, writes);
    checkv("an instruction breakpoint: each call (DR6 B1)", execs == 2, execs);
    check("an instruction breakpoint stops before it (EIP)", eip_ok);
    check("VirtualProtectEx(PAGE_NOACCESS) on a debuggee's code", prot_ok);
    check("its next instruction there: an access violation, then back", av);
    checkv("DebugBreakProcess: EXCEPTION_BREAKPOINT", broke == 1, broke);
    checkv("then TerminateProcess ends it", exited == 1 && code == 9, code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
}

/* DebugActiveProcess: "ADV32 attachchild" counts in a loop, with a
 * second thread asleep, until it is ended. */
static volatile LONG counter;

static DWORD WINAPI sleeper(LPVOID p)
{
    (void)p;
    for (;;)
        Sleep(1000);
}

static int attachchild(void)
{
    /* Ends when the debugger's file is there (named events are not
     * shared between processes here). */
    CreateThread(NULL, 0, sleeper, NULL, 0, NULL);
    for (;;) {
        counter++;
        if (GetFileAttributesA("ADV32GO.TMP") != INVALID_FILE_ATTRIBUTES)
            return 5;
        Sleep(5);
    }
}

static LONG child_counter(HANDLE process)
{
    LONG v = -1;
    SIZE_T got;
    ReadProcessMemory(process, (LPCVOID)&counter, &v, sizeof v, &got);
    return v;
}

/* Toolhelp32: the processes (the child with its two threads), its
 * threads, and our own modules (the program first). */
static void toolhelp(DWORD child)
{
    HANDLE s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS | TH32CS_SNAPTHREAD, 0);
    PROCESSENTRY32 pe;
    THREADENTRY32 te;
    MODULEENTRY32 me;
    int found = 0, me_found = 0, threads = 0, mods = 0, first_ok = 0;
    DWORD self = GetCurrentProcessId();

    check("CreateToolhelp32Snapshot", s != INVALID_HANDLE_VALUE);
    pe.dwSize = sizeof pe;
    for (BOOL ok = Process32First(s, &pe); ok; ok = Process32Next(s, &pe)) {
        if (pe.th32ProcessID == child)
            found = pe.cntThreads == 2 && pe.th32ParentProcessID == self && lstrcmpiA(pe.szExeFile, SELF) == 0;
        if (pe.th32ProcessID == self)
            me_found = 1;
    }
    check("Process32First/Next: the child, its threads, parent and name", found);
    check("Process32First/Next: ourselves", me_found);
    checkv("Process32Next at the end: ERROR_NO_MORE_FILES", GetLastError() == ERROR_NO_MORE_FILES, (long)GetLastError());
    te.dwSize = sizeof te;
    for (BOOL ok = Thread32First(s, &te); ok; ok = Thread32Next(s, &te))
        threads += te.th32OwnerProcessID == child;
    checkv("Thread32First/Next: the child's two", threads == 2, threads);
    CloseHandle(s);
    s = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, 0);
    me.dwSize = sizeof me;
    for (BOOL ok = Module32First(s, &me); ok; ok = Module32Next(s, &me)) {
        if (mods++ == 0)
            first_ok = lstrcmpiA(me.szModule, SELF) == 0 && me.hModule == GetModuleHandleA(NULL) && me.modBaseSize > 0;
    }
    check("Module32First: the program, its base and size", first_ok);
    checkv("Module32Next: the DLLs it uses", mods > 3, mods);
    CloseHandle(s);
    {
        /* PSAPI, loaded as Delphi does. */
        typedef BOOL(WINAPI * EP)(DWORD *, DWORD, DWORD *);
        typedef DWORD(WINAPI * BN)(HANDLE, HMODULE, LPSTR, DWORD);
        HMODULE ps = LoadLibraryA("psapi.dll");
        EP enum_processes = ps ? (EP)(void *)GetProcAddress(ps, "EnumProcesses") : NULL;
        BN base_name = ps ? (BN)(void *)GetProcAddress(ps, "GetModuleBaseNameA") : NULL;
        DWORD pids[256], got = 0, i;
        int seen = 0;
        char name[64] = "";
        HANDLE h;
        check("PSAPI: LoadLibrary, EnumProcesses, GetModuleBaseNameA", enum_processes && base_name);
        if (enum_processes && enum_processes(pids, sizeof pids, &got))
            for (i = 0; i < got / 4; i++)
                seen += pids[i] == child || pids[i] == self;
        checkv("EnumProcesses: ourselves and the child", seen == 2, seen);
        h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, FALSE, child);
        if (base_name)
            base_name(h, NULL, name, sizeof name);
        check("GetModuleBaseNameA of the child's program", lstrcmpiA(name, SELF) == 0);
        CloseHandle(h);
    }
}

static void attaching(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 16];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DEBUG_EVENT ev;
    int created = 0, threads = 0, broke = 0, n = 0, stopped = 0;
    HANDLE process = NULL;
    LONG a, b;
    DWORD code = 0;
    BOOL r;
    HANDLE go;

    GetModuleFileNameA(NULL, self, sizeof self);
    DeleteFileA("ADV32GO.TMP");
    snprintf(cmd, sizeof cmd, "\"%s\" attachchild", self);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        check("CreateProcess(attachchild)", 0);
        return;
    }
    Sleep(500);
    {
        /* Another process's memory, not debugged. */
        LONG v = 1000000, c1, c2;
        SIZE_T got = 1;
        MEMORY_BASIC_INFORMATION mb;
        char z[4];
        c1 = child_counter(pi.hProcess);
        Sleep(200);
        c2 = child_counter(pi.hProcess);
        checkv("ReadProcessMemory of a process that runs", c1 > 0 && c2 > c1, c2 - c1);
        check("WriteProcessMemory to it", WriteProcessMemory(pi.hProcess, (LPVOID)&counter, &v, sizeof v, &got) && got == sizeof v);
        c1 = child_counter(pi.hProcess);
        checkv("and it counts on from there", c1 >= 1000000, c1);
        got = 1;
        r = ReadProcessMemory(pi.hProcess, NULL, z, sizeof z, &got);
        checkv("ReadProcessMemory where nothing is: fails, nothing read", !r && got == 0 && GetLastError() == ERROR_PARTIAL_COPY, (long)GetLastError());
        r = VirtualQueryEx(pi.hProcess, (LPCVOID)&counter, &mb, sizeof mb) == sizeof mb;
        check("VirtualQueryEx: its data, committed, writable, in its image", r && mb.State == MEM_COMMIT
              && ((mb.Protect & 0xff) == PAGE_READWRITE || (mb.Protect & 0xff) == PAGE_EXECUTE_READWRITE)
              && mb.Type == MEM_IMAGE && mb.AllocationBase == (PVOID)GetModuleHandleA(NULL));
    }
    toolhelp(pi.dwProcessId);
    check("DebugActiveProcess of a running program", DebugActiveProcess(pi.dwProcessId));
    check("DebugActiveProcess of it again fails", !DebugActiveProcess(pi.dwProcessId));
    while (!broke && n++ < 50 && WaitForDebugEvent(&ev, 5000)) {
        switch (ev.dwDebugEventCode) {
        case CREATE_PROCESS_DEBUG_EVENT:
            created++;
            process = ev.u.CreateProcessInfo.hProcess;
            if (ev.u.CreateProcessInfo.hFile)
                CloseHandle(ev.u.CreateProcessInfo.hFile);
            break;
        case CREATE_THREAD_DEBUG_EVENT:
            threads++;
            break;
        case LOAD_DLL_DEBUG_EVENT:
            if (ev.u.LoadDll.hFile)
                CloseHandle(ev.u.LoadDll.hFile);
            break;
        case EXCEPTION_DEBUG_EVENT:
            if (ev.u.Exception.ExceptionRecord.ExceptionCode == EXCEPTION_BREAKPOINT && created) {
                broke++;
                /* Stopped: the counter stands still. */
                a = child_counter(process);
                Sleep(200);
                b = child_counter(process);
                stopped = a > 0 && a == b;
            }
            break;
        }
        if (!broke)
            ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE);
    }
    check("attach: CREATE_PROCESS_DEBUG_EVENT first", created == 1);
    checkv("attach: CREATE_THREAD_DEBUG_EVENT for its other thread", threads == 1, threads);
    check("attach: then EXCEPTION_BREAKPOINT", broke == 1);
    check("attach: it is stopped meanwhile", stopped);
    check("DebugActiveProcessStop with the event pending", DebugActiveProcessStop(pi.dwProcessId));
    check("WaitForDebugEvent: nothing more", !WaitForDebugEvent(&ev, 300));
    a = child_counter(pi.hProcess);
    Sleep(300);
    b = child_counter(pi.hProcess);
    checkv("after it, it runs on", b > a, b - a);
    go = CreateFileA("ADV32GO.TMP", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CloseHandle(go);
    checkv("after it, it runs on (and ends when told)", WaitForSingleObject(pi.hProcess, 5000) == WAIT_OBJECT_0
           && GetExitCodeProcess(pi.hProcess, &code) && code == 5, (long)code);
    DeleteFileA("ADV32GO.TMP");
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
}

/* Named objects between processes: "ADV32 synchild" opens the
 * parent's event, mutex and semaphore, waits for the event, takes the
 * mutex once the parent releases it, posts the semaphore twice and "done",
 * and ends holding the mutex (abandoned). */
static int synchild(void)
{
    HANDLE go = CreateEventA(NULL, FALSE, FALSE, "ADV32 GO");
    HANDLE mtx, sem, done;
    if (GetLastError() != ERROR_ALREADY_EXISTS)
        return 10;
    mtx = OpenMutexA(SYNCHRONIZE, FALSE, "ADV32 MTX");
    sem = OpenSemaphoreA(SEMAPHORE_MODIFY_STATE, FALSE, "Global\\ADV32 SEM");
    done = OpenEventA(EVENT_MODIFY_STATE, FALSE, "ADV32 DONE");
    if (!mtx || !sem || !done)
        return 11;
    if (WaitForSingleObject(go, 10000) != WAIT_OBJECT_0)
        return 12;
    if (WaitForSingleObject(mtx, 10000) != WAIT_OBJECT_0)
        return 13;
    ReleaseSemaphore(sem, 2, NULL);
    SetEvent(done);
    return 7;
}

static void named_objects(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 16];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    HANDLE mtx, go, sem, done, h;
    DWORD code = 0, r;

    mtx = CreateMutexA(NULL, TRUE, "ADV32 MTX");
    go = CreateEventA(NULL, FALSE, FALSE, "ADV32 GO");
    sem = CreateSemaphoreA(NULL, 0, 10, "ADV32 SEM");
    done = CreateEventA(NULL, TRUE, FALSE, "ADV32 DONE");
    check("named: created (not there before)", mtx && go && sem && done && GetLastError() == 0);
    h = CreateMutexA(NULL, FALSE, "ADV32 GO");
    checkv("named: a mutex with an event's name: ERROR_INVALID_HANDLE", !h && GetLastError() == ERROR_INVALID_HANDLE, (long)GetLastError());
    h = OpenEventA(EVENT_ALL_ACCESS, FALSE, "ADV32 NOBODY");
    checkv("named: OpenEvent of a name nobody has: ERROR_FILE_NOT_FOUND", !h && GetLastError() == ERROR_FILE_NOT_FOUND, (long)GetLastError());
    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(cmd, sizeof cmd, "\"%s\" synchild", self);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        check("CreateProcess(synchild)", 0);
        return;
    }
    checkv("named: the child waits for the event", WaitForSingleObject(pi.hProcess, 500) == WAIT_TIMEOUT, 0);
    SetEvent(go);
    checkv("named: then for the mutex we own", WaitForSingleObject(done, 500) == WAIT_TIMEOUT, 0);
    ReleaseMutex(mtx);
    r = WaitForSingleObject(done, 10000);
    checkv("named: it got the mutex, set our \"done\" event", r == WAIT_OBJECT_0, (long)r);
    r = WaitForMultipleObjects(1, &sem, FALSE, 2000);
    checkv("named: its ReleaseSemaphore(2): one", r == WAIT_OBJECT_0, (long)r);
    checkv("named: two", WaitForSingleObject(sem, 2000) == WAIT_OBJECT_0, 0);
    checkv("named: no third", WaitForSingleObject(sem, 100) == WAIT_TIMEOUT, 0);
    WaitForSingleObject(pi.hProcess, 10000);
    GetExitCodeProcess(pi.hProcess, &code);
    checkv("named: the child's checks", code == 7, (long)code);
    r = WaitForSingleObject(mtx, 5000);
    checkv("named: the mutex it ended with: WAIT_ABANDONED", r == WAIT_ABANDONED, (long)r);
    check("named: then ours to release", ReleaseMutex(mtx));
    CloseHandle(mtx);
    CloseHandle(go);
    CloseHandle(sem);
    CloseHandle(done);
    h = OpenEventA(EVENT_ALL_ACCESS, FALSE, "ADV32 DONE");
    checkv("named: gone with its last handle", !h && GetLastError() == ERROR_FILE_NOT_FOUND, (long)GetLastError());
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
}

/* The rich edit control (W32RICH.DLL as RICHED32 and RICHED20). */
static int re_changes, re_selchanges;
static SELCHANGE re_sel;
static MSGFILTER re_msg;
static LRESULT CALLBACK re_parent_proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_COMMAND && HIWORD(w) == EN_CHANGE)
        re_changes++;
    if (m == WM_NOTIFY && ((NMHDR *)l)->code == EN_SELCHANGE) {
        re_selchanges++;
        re_sel = *(SELCHANGE *)l;
    }
    if (m == WM_NOTIFY && ((NMHDR *)l)->code == EN_MSGFILTER)
        re_msg = *(MSGFILTER *)l;
    return DefWindowProcA(h, m, w, l);
}

struct re_buf {
    char *p;
    LONG n, max, pos;
};

static DWORD CALLBACK re_in(DWORD_PTR cookie, LPBYTE b, LONG cb, LONG *pcb)
{
    struct re_buf *r = (struct re_buf *)cookie;
    LONG k = r->n - r->pos;
    if (k > cb)
        k = cb;
    if (k > 7)
        k = 7; /* small reads, as a stream may give */
    memcpy(b, r->p + r->pos, k);
    r->pos += k;
    *pcb = k;
    return 0;
}

static DWORD CALLBACK re_out(DWORD_PTR cookie, LPBYTE b, LONG cb, LONG *pcb)
{
    struct re_buf *r = (struct re_buf *)cookie;
    LONG k = cb;
    if (r->n + k > r->max - 1)
        k = r->max - 1 - r->n;
    memcpy(r->p + r->n, b, k);
    r->n += k;
    r->p[r->n] = 0;
    *pcb = k;
    return 0;
}

static LONG re_stream_in(HWND re, const char *s, WPARAM how)
{
    struct re_buf r = { (char *)s, (LONG)strlen(s), 0, 0 };
    EDITSTREAM es = { (DWORD_PTR)&r, 0, re_in };
    LONG n = (LONG)SendMessageA(re, EM_STREAMIN, how, (LPARAM)&es);
    return es.dwError ? -1 : n;
}

static char re_rtf[8192];
static LONG re_stream_out(HWND re, WPARAM how)
{
    struct re_buf r = { re_rtf, 0, sizeof re_rtf, 0 };
    EDITSTREAM es = { (DWORD_PTR)&r, 0, re_out };
    re_rtf[0] = 0;
    SendMessageA(re, EM_STREAMOUT, how, (LPARAM)&es);
    return es.dwError ? -1 : r.n;
}

/* The Text Object Model of a RichEdit20W. */
static int range_is(ITextRange *r, const WCHAR *want, long a, long b)
{
    BSTR t = 0;
    long x = -1, y = -1;
    int ok;
    ITextRange_GetText(r, &t);
    ITextRange_GetStart(r, &x);
    ITextRange_GetEnd(r, &y);
    ok = !wcscmp(t ? t : L"", want) && x == a && y == b;
    if (!ok) {
        char m[200];
        snprintf(m, sizeof m, "  \"%ls\" %ld-%ld", t ? t : L"", x, y);
        say(m);
    }
    SysFreeString(t);
    return ok;
}

static void text_objects(HWND h)
{
    static const IID docid = { 0x8cc497c0, 0xa1df, 0x11ce, { 0x80, 0x98, 0, 0xaa, 0, 0x47, 0xbe, 0x5d } };
    IRichEditOle *ole = 0;
    ITextDocument *d = 0;
    ITextRange *r = 0, *q = 0;
    ITextSelection *sel = 0;
    ITextFont *f = 0, *g = 0;
    ITextPara *p = 0;
    IUnknown *u = 0, *v = 0;
    BSTR b;
    WCHAR w[128];
    VARIANT var;
    CHARRANGE cr;
    CHARFORMAT2W cf;
    float fl = 0;
    long n = 0, lead = 0;
    int k;

    SetWindowTextW(h, L"One two. Three\rfour five\rsix");
    check("EM_GETOLEINTERFACE", SendMessageW(h, EM_GETOLEINTERFACE, 0, (LPARAM)&ole) && ole);
    if (!ole)
        return;
    check("IRichEditOle: no objects", ole->lpVtbl->GetObjectCount(ole) == 0);
    check("ITextDocument", ole->lpVtbl->QueryInterface(ole, &docid, (void **)&d) == S_OK && d);
    if (!d)
        return;
    ITextDocument_QueryInterface(d, &IID_IUnknown, (void **)&u);
    ole->lpVtbl->QueryInterface(ole, &IID_IUnknown, (void **)&v);
    check("one object", u && u == v);
    IUnknown_Release(u);
    IUnknown_Release(v);
    ole->lpVtbl->Release(ole);

    check("Range of it all, the last mark too", ITextDocument_Range(d, 0, tomForward, &r) == S_OK && range_is(r, L"One two. Three\rfour five\rsix\r", 0, 29));
    ITextRange_GetStoryLength(r, &n);
    check("GetStoryLength", n == 29);
    ITextRange_SetRange(r, 4, 7);
    check("SetRange", range_is(r, L"two", 4, 7));
    ITextDocument_Range(d, 9, 14, &q);
    b = SysAllocString(L"2 and 3");
    check("SetText", ITextRange_SetText(r, b) == S_OK && range_is(r, L"2 and 3", 4, 11));
    SysFreeString(b);
    check("a range after it follows", range_is(q, L"Three", 13, 18));
    ITextDocument_Undo(d, 1, &n);
    check("Undo", n == 1 && range_is(q, L"Three", 9, 14));

    /* Units. */
    ITextRange_SetRange(r, 5, 5);
    check("Expand(tomWord)", ITextRange_Expand(r, tomWord, &n) == S_OK && n == 3 && range_is(r, L"two", 4, 7));
    ITextRange_SetRange(r, 17, 17);
    check("Expand(tomParagraph)", ITextRange_Expand(r, tomParagraph, &n) == S_OK && range_is(r, L"four five\r", 15, 25));
    check("GetIndex(tomParagraph)", ITextRange_GetIndex(r, tomParagraph, &n) == S_OK && n == 2);
    check("SetIndex(tomParagraph)", ITextRange_SetIndex(r, tomParagraph, 3, 1) == S_OK && range_is(r, L"six\r", 25, 29));
    ITextRange_SetRange(r, 0, 0);
    check("Move(tomWord)", ITextRange_Move(r, tomWord, 1, &n) == S_OK && n == 1 && range_is(r, L"", 4, 4));
    check("MoveEnd(tomCharacter)", ITextRange_MoveEnd(r, tomCharacter, 3, &n) == S_OK && n == 3 && range_is(r, L"two", 4, 7));
    check("EndOf(tomStory)", ITextRange_EndOf(r, tomStory, tomExtend, &n) == S_OK && n == 22 && range_is(r, L"two. Three\rfour five\rsix\r", 4, 29));
    ITextRange_SetRange(r, 0, 0);
    VariantInit(&var);
    V_VT(&var) = VT_BSTR;
    V_BSTR(&var) = SysAllocString(L".!");
    check("MoveEndUntil", ITextRange_MoveEndUntil(r, &var, tomForward, &n) == S_OK && range_is(r, L"One two.", 0, n) && n == 8);
    VariantClear(&var);
    b = SysAllocString(L"FIVE");
    ITextRange_SetRange(r, 0, 0);
    check("FindText with the case", ITextRange_FindText(r, b, tomForward, tomMatchCase, &n) == S_FALSE && n == 0);
    check("FindText", ITextRange_FindText(r, b, tomForward, 0, &n) == S_OK && n == 4 && range_is(r, L"five", 20, 24));
    check("FindText finds no other", ITextRange_FindText(r, b, tomForward, 0, &n) == S_FALSE);
    SysFreeString(b);
    check("ChangeCase", ITextRange_ChangeCase(r, tomUpperCase) == S_OK && range_is(r, L"FIVE", 20, 24));
    check("InRange", ITextRange_InRange(q, r, &n) == S_FALSE && ITextRange_InRange(q, q, &n) == S_OK && n == tomTrue);

    /* Formats: without moving the selection. */
    cr.cpMin = 1;
    cr.cpMax = 2;
    SendMessageW(h, EM_EXSETSEL, 0, (LPARAM)&cr);
    check("GetFont", ITextRange_GetFont(r, &f) == S_OK && f);
    ITextFont_SetBold(f, tomTrue);
    ITextFont_SetForeColor(f, RGB(255, 0, 0));
    ITextFont_SetSize(f, 20);
    check("SetBold, SetForeColor, SetSize", ITextFont_GetBold(f, &n) == S_OK && n == tomTrue && ITextFont_GetForeColor(f, &n) == S_OK && n == 255
        && ITextFont_GetSize(f, &fl) == S_OK && fl == 20);
    ITextRange_SetRange(r, 0, 3);
    check("a font follows its range", ITextFont_GetBold(f, &n) == S_OK && n == tomFalse);
    ITextRange_SetRange(r, 20, 24);
    check("and back", ITextFont_GetBold(f, &n) == S_OK && n == tomTrue);
    check("GetDuplicate (a font)", ITextFont_GetDuplicate(f, &g) == S_OK && ITextFont_IsEqual(f, g, &n) == S_OK);
    ITextFont_SetItalic(g, tomTrue);
    check("a copy changes no text", ITextFont_GetItalic(f, &n) == S_OK && n == tomFalse);
    check("SetFont", ITextRange_SetFont(q, g) == S_OK);
    ITextFont_Release(g);
    ITextFont_Release(f);
    SendMessageW(h, EM_EXGETSEL, 0, (LPARAM)&cr);
    check("the selection stays", cr.cpMin == 1 && cr.cpMax == 2);
    cr.cpMin = 9;
    cr.cpMax = 14;
    SendMessageW(h, EM_EXSETSEL, 0, (LPARAM)&cr);
    memset(&cf, 0, sizeof cf);
    cf.cbSize = sizeof cf;
    SendMessageW(h, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    check("EM_GETCHARFORMAT agrees", (cf.dwEffects & (CFE_BOLD | CFE_ITALIC)) == (CFE_BOLD | CFE_ITALIC) && cf.yHeight == 400 && cf.crTextColor == 255);
    ITextRange_SetRange(r, 0, 20);
    ITextRange_GetFont(r, &f);
    check("mixed: tomUndefined", ITextFont_GetBold(f, &n) == S_OK && n == tomUndefined);
    ITextFont_Release(f);
    ITextRange_SetRange(r, 16, 16);
    check("GetPara", ITextRange_GetPara(r, &p) == S_OK && ITextPara_SetAlignment(p, tomAlignCenter) == S_OK && ITextPara_GetAlignment(p, &n) == S_OK && n == tomAlignCenter);
    ITextPara_SetIndents(p, 5, 10, 20);
    check("SetIndents", ITextPara_GetFirstLineIndent(p, &fl) == S_OK && fl == 5 && ITextPara_GetLeftIndent(p, &fl) == S_OK && fl == 10
        && ITextPara_GetRightIndent(p, &fl) == S_OK && fl == 20);
    ITextPara_AddTab(p, 72, tomAlignRight, tomDots);
    fl = 0;
    check("AddTab, GetTab", ITextPara_GetTab(p, 0, &fl, &n, &lead) == S_OK && fl == 72 && n == tomAlignRight && lead == tomDots);
    ITextPara_Release(p);

    /* The selection, and many edits undone as one. */
    check("GetSelection", ITextDocument_GetSelection(d, &sel) == S_OK && range_is((ITextRange *)sel, L"Three", 9, 14));
    b = SysAllocString(L"3");
    ITextDocument_BeginEditCollection(d);
    ITextSelection_TypeText(sel, b);
    ITextSelection_TypeText(sel, b);
    ITextDocument_EndEditCollection(d);
    SysFreeString(b);
    GetWindowTextW(h, w, 128);
    check("TypeText", !wcsncmp(w, L"One two. 33\r\nfour FIVE", 22));
    ITextDocument_Undo(d, 1, NULL);
    GetWindowTextW(h, w, 128);
    check("BeginEditCollection: one Undo", !wcsncmp(w, L"One two. Three\r\nfour", 20));
    check("EndKey", ITextSelection_HomeKey(sel, tomStory, 0, &n) == S_OK && ITextSelection_EndKey(sel, tomLine, 0, &n) == S_OK && n == 14);
    check("MoveDown", ITextSelection_MoveDown(sel, tomLine, 1, tomExtend, &n) == S_OK && n == 1);
    k = ITextDocument_Freeze(d, &n) == S_OK && n == 1;
    check("Freeze, Unfreeze", k && ITextDocument_Unfreeze(d, &n) == S_OK && n == 0);

    /* Objects outlive the window. */
    DestroyWindow(h);
    check("a range whose control is gone", ITextRange_GetStart(r, &n) == CO_E_RELEASED);
    ITextSelection_Release(sel);
    ITextRange_Release(q);
    ITextRange_Release(r);
    check("the last reference", ITextDocument_Release(d) == 0);
}

static void richedit(void)
{
    WNDCLASSA wc = { 0 };
    HWND parent, re, re2;
    HMODULE m32, m20;
    CHARFORMATA cf;
    CHARFORMAT2A cf2;
    PARAFORMAT pf;
    CHARRANGE cr;
    FINDTEXTA ft;
    FINDTEXTEXA fx;
    TEXTRANGEA tr;
    FORMATRANGE fr;
    char buf[256];
    WCHAR wbuf[64];
    LONG n, last;
    HDC dc;
    static const char *doc = "{\\rtf1\\ansi{\\fonttbl{\\f0 Arial;}{\\f1\\froman Times New Roman;}}{\\colortbl;\\red200\\green0\\blue0;}"
                             "\\f0\\fs24 Plain, \\b bold\\b0 , \\i italic\\i0 , \\cf1 red\\cf0 .\\par\\qc\\f1\\fs32 Second paragraph.\\par}";

    m32 = LoadLibraryA("RICHED32.DLL");
    check("LoadLibrary RICHED32.DLL", m32 != NULL);
    m20 = LoadLibraryA("RICHED20.DLL");
    check("LoadLibrary RICHED20.DLL", m20 != NULL);
    wc.lpfnWndProc = re_parent_proc;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "Adv32ReParent";
    RegisterClassA(&wc);
    parent = CreateWindowA("Adv32ReParent", "adv32 rich edit", WS_OVERLAPPEDWINDOW, 0, 0, 500, 300, NULL, NULL, wc.hInstance, NULL);
    {
        /* PowerPoint's dialogs: the lists that REExtendedRegisterClass adds. */
        BOOL (WINAPI *ext)(void) = (BOOL (WINAPI *)(void))GetProcAddress(m20, "REExtendedRegisterClass");
        static const WCHAR *const names[] = { L"REListBox20W", L"REComboBox20W" };
        static const UINT msgs[][2] = { { LB_ADDSTRING, LB_GETTEXT }, { CB_ADDSTRING, CB_GETLBTEXT } };
        int k;
        check("REExtendedRegisterClass", ext && ext() && ext());
        for (k = 0; k < 2; k++) {
            WCHAR got[8] = { 0 };
            HWND l = CreateWindowExW(0, names[k], L"", WS_CHILD | (k ? CBS_DROPDOWNLIST : 0), 0, 0, 80, 80, parent, (HMENU)9, wc.hInstance, NULL);
            check("rich edit's list", l && SendMessageW(l, msgs[k][0], 0, (LPARAM)L"a\u00e9") == 0
                  && SendMessageW(l, msgs[k][1], 0, (LPARAM)got) == 2 && got[0] == 'a' && got[1] == 0xe9);
            if (!k) {
                PARAFORMAT pf = { sizeof pf };
                pf.dwMask = PFM_TABSTOPS;
                pf.cTabCount = 1;
                pf.rgxTabs[0] = 1440;
                check("its tab stops", SendMessageW(l, EM_SETPARAFORMAT, 4, (LPARAM)&pf) == 1);
            }
            DestroyWindow(l);
        }
    }
    re = CreateWindowExA(WS_EX_CLIENTEDGE, "RICHEDIT", "", WS_CHILD | WS_VISIBLE | ES_MULTILINE | WS_VSCROLL, 5, 5, 400, 200, parent, (HMENU)7, wc.hInstance, NULL);
    check("RICHEDIT created", re != NULL);
    if (!re)
        return;
    SendMessageA(re, EM_SETEVENTMASK, 0, ENM_CHANGE | ENM_SELCHANGE);

    /* Plain text: RichEdit 1.0 counts a paragraph break as CR LF. */
    SetWindowTextA(re, "one\r\ntwo\r\nthree");
    checkv("WM_GETTEXTLENGTH counts CR LF", GetWindowTextLengthA(re) == 15, GetWindowTextLengthA(re));
    checkv("EM_GETLINECOUNT", SendMessageA(re, EM_GETLINECOUNT, 0, 0) == 3, (long)SendMessageA(re, EM_GETLINECOUNT, 0, 0));
    checkv("EM_LINEINDEX 2", SendMessageA(re, EM_LINEINDEX, 2, 0) == 10, (long)SendMessageA(re, EM_LINEINDEX, 2, 0));
    checkv("EM_LINELENGTH", SendMessageA(re, EM_LINELENGTH, 5, 0) == 3, (long)SendMessageA(re, EM_LINELENGTH, 5, 0));
    *(WORD *)buf = sizeof buf;
    n = (LONG)SendMessageA(re, EM_GETLINE, 1, (LPARAM)buf);
    check("EM_GETLINE gives the line and its CR LF", n == 5 && !memcmp(buf, "two\r\n", 5));
    checkv("EM_EXLINEFROMCHAR", SendMessageA(re, EM_EXLINEFROMCHAR, 0, 11) == 2, (long)SendMessageA(re, EM_EXLINEFROMCHAR, 0, 11));
    cr.cpMin = 5;
    cr.cpMax = 8;
    re_selchanges = 0;
    SendMessageA(re, EM_EXSETSEL, 0, (LPARAM)&cr);
    check("EN_SELCHANGE", re_selchanges > 0);
    check("its SELCHANGE", re_sel.nmhdr.hwndFrom == re && re_sel.nmhdr.idFrom == 7 && re_sel.chrg.cpMin == 5 && re_sel.chrg.cpMax == 8 && re_sel.seltyp == (SEL_TEXT | SEL_MULTICHAR));
    SendMessageA(re, EM_SETEVENTMASK, 0, ENM_CHANGE | ENM_SELCHANGE | ENM_KEYEVENTS);
    SendMessageA(re, WM_KEYUP, VK_SHIFT, 0x12345);
    check("EN_MSGFILTER", re_msg.nmhdr.hwndFrom == re && re_msg.msg == WM_KEYUP && re_msg.wParam == VK_SHIFT && re_msg.lParam == 0x12345);
    SendMessageA(re, EM_SETEVENTMASK, 0, ENM_CHANGE | ENM_SELCHANGE);
    n = (LONG)SendMessageA(re, EM_GETSELTEXT, 0, (LPARAM)buf);
    check("EM_GETSELTEXT", n == 3 && !strcmp(buf, "two"));
    re_changes = 0;
    SendMessageA(re, EM_REPLACESEL, TRUE, (LPARAM)"2\r\nand a half");
    check("EN_CHANGE", re_changes > 0);
    GetWindowTextA(re, buf, sizeof buf);
    check("EM_REPLACESEL", !strcmp(buf, "one\r\n2\r\nand a half\r\nthree"));
    SendMessageA(re, EM_EXGETSEL, 0, (LPARAM)&cr);
    checkv("the caret after the text put in", cr.cpMin == 18 && cr.cpMax == 18, cr.cpMin);
    check("EM_CANUNDO", SendMessageA(re, EM_CANUNDO, 0, 0));
    SendMessageA(re, EM_UNDO, 0, 0);
    GetWindowTextA(re, buf, sizeof buf);
    check("EM_UNDO", !strcmp(buf, "one\r\ntwo\r\nthree"));
    tr.chrg.cpMin = 3;
    tr.chrg.cpMax = 10;
    tr.lpstrText = buf;
    n = (LONG)SendMessageA(re, EM_GETTEXTRANGE, 0, (LPARAM)&tr);
    check("EM_GETTEXTRANGE", n == 7 && !strcmp(buf, "\r\ntwo\r\n"));

    /* EM_FINDTEXT: RichEdit 1.0 searches forward whatever FR_DOWN says. */
    SetWindowTextA(re, "The cat sat on the mat.\r\nA category of cats.");
    ft.chrg.cpMin = 0;
    ft.chrg.cpMax = -1;
    ft.lpstrText = "cat";
    checkv("EM_FINDTEXT", SendMessageA(re, EM_FINDTEXT, 0, (LPARAM)&ft) == 4, (long)SendMessageA(re, EM_FINDTEXT, 0, (LPARAM)&ft));
    ft.chrg.cpMin = 5;
    n = (LONG)SendMessageA(re, EM_FINDTEXT, 0, (LPARAM)&ft);
    checkv("EM_FINDTEXT from 5 (past CR LF)", n == 27, n);
    ft.lpstrText = "CATS";
    n = (LONG)SendMessageA(re, EM_FINDTEXT, FR_MATCHCASE, (LPARAM)&ft);
    checkv("EM_FINDTEXT FR_MATCHCASE", n == -1, n);
    check("its result is -1 as an LRESULT", SendMessageA(re, EM_FINDTEXT, FR_MATCHCASE, (LPARAM)&ft) == -1);
    n = (LONG)SendMessageA(re, EM_FINDTEXT, 0, (LPARAM)&ft);
    checkv("EM_FINDTEXT without case", n == 39, n);
    fx.chrg.cpMin = 0;
    fx.chrg.cpMax = -1;
    fx.lpstrText = "cat";
    n = (LONG)SendMessageA(re, EM_FINDTEXTEX, FR_WHOLEWORD, (LPARAM)&fx);
    check("EM_FINDTEXTEX FR_WHOLEWORD", n == 4 && fx.chrgText.cpMin == 4 && fx.chrgText.cpMax == 7);
    fx.chrg.cpMin = 5;
    n = (LONG)SendMessageA(re, EM_FINDTEXTEX, FR_WHOLEWORD, (LPARAM)&fx);
    checkv("EM_FINDTEXTEX FR_WHOLEWORD: no 'category'", n == -1, n);

    /* RTF in: text and formats. */
    re_changes = 0;
    n = re_stream_in(re, doc, SF_RTF);
    checkv("EM_STREAMIN SF_RTF", n > 0, n);
    GetWindowTextA(re, buf, sizeof buf);
    check("the RTF's text", !strcmp(buf, "Plain, bold, italic, red.\r\nSecond paragraph."));
    checkv("2 lines", SendMessageA(re, EM_GETLINECOUNT, 0, 0) == 2, (long)SendMessageA(re, EM_GETLINECOUNT, 0, 0));
    cr.cpMin = 7;
    cr.cpMax = 11;
    SendMessageA(re, EM_EXSETSEL, 0, (LPARAM)&cr);
    memset(&cf, 0, sizeof cf);
    cf.cbSize = sizeof cf;
    SendMessageA(re, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    check("'bold' is bold, Arial, 12 points", (cf.dwMask & CFM_BOLD) && (cf.dwEffects & CFE_BOLD) && !(cf.dwEffects & CFE_ITALIC) && cf.yHeight == 240 && !strcmp(cf.szFaceName, "Arial"));
    cr.cpMin = 21;
    cr.cpMax = 24;
    SendMessageA(re, EM_EXSETSEL, 0, (LPARAM)&cr);
    memset(&cf, 0, sizeof cf);
    cf.cbSize = sizeof cf;
    SendMessageA(re, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    check("'red' is red", (cf.dwMask & CFM_COLOR) && !(cf.dwEffects & CFE_AUTOCOLOR) && cf.crTextColor == RGB(200, 0, 0));
    cr.cpMin = 0;
    cr.cpMax = 11;
    SendMessageA(re, EM_EXSETSEL, 0, (LPARAM)&cr);
    memset(&cf, 0, sizeof cf);
    cf.cbSize = sizeof cf;
    SendMessageA(re, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    check("a mixed selection: CFM_BOLD clear, CFM_FACE set", !(cf.dwMask & CFM_BOLD) && (cf.dwMask & CFM_FACE) && (cf.dwMask & CFM_SIZE));
    cr.cpMin = 30;
    cr.cpMax = 30;
    SendMessageA(re, EM_EXSETSEL, 0, (LPARAM)&cr);
    memset(&pf, 0, sizeof pf);
    pf.cbSize = sizeof pf;
    SendMessageA(re, EM_GETPARAFORMAT, 0, (LPARAM)&pf);
    check("the second paragraph is centred", (pf.dwMask & PFM_ALIGNMENT) && pf.wAlignment == PFA_CENTER);
    memset(&cf2, 0, sizeof cf2);
    cf2.cbSize = sizeof cf2;
    SendMessageA(re, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf2);
    check("CHARFORMAT2: Times New Roman, 16 points", cf2.yHeight == 320 && !strcmp(cf2.szFaceName, "Times New Roman"));

    /* Formats set: the selection, then the paragraph. */
    cr.cpMin = 0;
    cr.cpMax = 5;
    SendMessageA(re, EM_EXSETSEL, 0, (LPARAM)&cr);
    memset(&cf, 0, sizeof cf);
    cf.cbSize = sizeof cf;
    cf.dwMask = CFM_ITALIC | CFM_UNDERLINE | CFM_COLOR;
    cf.dwEffects = CFE_ITALIC | CFE_UNDERLINE;
    cf.crTextColor = RGB(0, 0, 255);
    check("EM_SETCHARFORMAT SCF_SELECTION", SendMessageA(re, EM_SETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf));
    memset(&cf, 0, sizeof cf);
    cf.cbSize = sizeof cf;
    SendMessageA(re, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    check("its format read back", (cf.dwEffects & (CFE_ITALIC | CFE_UNDERLINE)) == (CFE_ITALIC | CFE_UNDERLINE) && cf.crTextColor == RGB(0, 0, 255));
    memset(&pf, 0, sizeof pf);
    pf.cbSize = sizeof pf;
    pf.dwMask = PFM_ALIGNMENT | PFM_NUMBERING | PFM_STARTINDENT | PFM_OFFSET;
    pf.wAlignment = PFA_RIGHT;
    pf.wNumbering = PFN_BULLET;
    pf.dxStartIndent = 360;
    pf.dxOffset = 360;
    check("EM_SETPARAFORMAT", SendMessageA(re, EM_SETPARAFORMAT, 0, (LPARAM)&pf));

    /* RTF out, and in again: the same text and formats. */
    n = re_stream_out(re, SF_RTF);
    check("EM_STREAMOUT SF_RTF", n > 0 && !strncmp(re_rtf, "{\\rtf1", 6));
    check("the RTF has the formats", strstr(re_rtf, "\\b ") && strstr(re_rtf, "\\i ") && strstr(re_rtf, "\\red200\\green0\\blue0") && strstr(re_rtf, "\\qc") && strstr(re_rtf, "\\qr")
                                     && strstr(re_rtf, "\\pnlvlblt") && strstr(re_rtf, "Times New Roman"));
    re2 = CreateWindowExA(0, "RichEdit20A", "", WS_CHILD | WS_VISIBLE | ES_MULTILINE, 5, 210, 400, 60, parent, (HMENU)8, wc.hInstance, NULL);
    check("RichEdit20A created", re2 != NULL);
    n = re_stream_in(re2, re_rtf, SF_RTF);
    checkv("the RTF read back", n > 0, n);
    GetWindowTextA(re2, buf, sizeof buf);
    check("its text, CR LF from WM_GETTEXT", !strcmp(buf, "Plain, bold, italic, red.\r\nSecond paragraph."));
    checkv("RichEdit 2.0 counts a paragraph break as CR", SendMessageA(re2, EM_LINEINDEX, 1, 0) == 26, (long)SendMessageA(re2, EM_LINEINDEX, 1, 0));
    cr.cpMin = 0;
    cr.cpMax = 3;
    SendMessageA(re2, EM_EXSETSEL, 0, (LPARAM)&cr);
    memset(&cf, 0, sizeof cf);
    cf.cbSize = sizeof cf;
    SendMessageA(re2, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    check("round trip: italic, underlined, blue", (cf.dwEffects & (CFE_ITALIC | CFE_UNDERLINE)) == (CFE_ITALIC | CFE_UNDERLINE) && cf.crTextColor == RGB(0, 0, 255));
    memset(&pf, 0, sizeof pf);
    pf.cbSize = sizeof pf;
    SendMessageA(re2, EM_GETPARAFORMAT, 0, (LPARAM)&pf);
    check("round trip: right-aligned bullet", pf.wAlignment == PFA_RIGHT && pf.wNumbering == PFN_BULLET && pf.dxStartIndent == 360 && pf.dxOffset == 360);
    cr.cpMin = 7;
    cr.cpMax = 9;
    SendMessageA(re2, EM_EXSETSEL, 0, (LPARAM)&cr);
    memset(&cf, 0, sizeof cf);
    cf.cbSize = sizeof cf;
    SendMessageA(re2, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    check("round trip: bold", (cf.dwEffects & CFE_BOLD) && cf.yHeight == 240);
    re_stream_out(re2, SF_RTF);
    {
        static char first[8192];
        strcpy(first, re_rtf);
        re_stream_in(re2, first, SF_RTF);
        re_stream_out(re2, SF_RTF);
        check("RTF out, in and out again: the same", !strcmp(first, re_rtf));
    }

    /* SF_TEXT out, and in at the selection. */
    n = re_stream_out(re, SF_TEXT);
    check("EM_STREAMOUT SF_TEXT", n == 44 && !strcmp(re_rtf, "Plain, bold, italic, red.\r\nSecond paragraph."));
    cr.cpMin = 0;
    cr.cpMax = 0;
    SendMessageA(re, EM_EXSETSEL, 0, (LPARAM)&cr);
    re_stream_in(re, "Hello ", SF_TEXT | SFF_SELECTION);
    GetWindowTextA(re, buf, sizeof buf);
    check("EM_STREAMIN SF_TEXT | SFF_SELECTION", !strncmp(buf, "Hello Plain", 11));
    n = re_stream_in(re, "not RTF at all", SF_RTF);
    GetWindowTextA(re, buf, sizeof buf);
    check("SF_RTF of plain text", !strcmp(buf, "not RTF at all"));

    /* Unicode through a RichEdit20W, and EM_GETTEXTEX. */
    DestroyWindow(re2);
    re2 = CreateWindowExW(0, L"RichEdit20W", L"", WS_CHILD | WS_VISIBLE | ES_MULTILINE, 5, 210, 400, 60, parent, (HMENU)8, wc.hInstance, NULL);
    check("RichEdit20W created", re2 != NULL);
    SetWindowTextW(re2, L"\x3b1\x3b2\x3b3 = abc");
    GetWindowTextW(re2, wbuf, 64);
    check("RichEdit20W keeps Unicode", !wcscmp(wbuf, L"\x3b1\x3b2\x3b3 = abc"));
    n = re_stream_out(re2, SF_RTF);
    check("RTF out: \\u for Greek", strstr(re_rtf, "\\u945?") != NULL);

    text_objects(re2);

    /* EM_FORMATRANGE on a memory DC: measures, then draws, page by page. */
    SetWindowTextA(re, "Page one text that goes on for a while.\r\nAnd a second paragraph.");
    dc = GetDC(NULL);
    memset(&fr, 0, sizeof fr);
    fr.hdc = fr.hdcTarget = CreateCompatibleDC(dc);
    SelectObject(fr.hdc, CreateCompatibleBitmap(dc, 800, 800));
    fr.rc.right = fr.rcPage.right = 1440 * 4;
    fr.rc.bottom = fr.rcPage.bottom = 1440 * 4;
    fr.chrg.cpMin = 0;
    fr.chrg.cpMax = -1;
    last = (LONG)SendMessageA(re, EM_FORMATRANGE, FALSE, (LPARAM)&fr);
    checkv("EM_FORMATRANGE measures it all", last == GetWindowTextLengthA(re), last);
    last = (LONG)SendMessageA(re, EM_FORMATRANGE, TRUE, (LPARAM)&fr);
    checkv("EM_FORMATRANGE draws it", last == GetWindowTextLengthA(re), last);
    fr.rc.bottom = 300; /* one line a page */
    fr.chrg.cpMin = 0;
    last = (LONG)SendMessageA(re, EM_FORMATRANGE, TRUE, (LPARAM)&fr);
    checkv("EM_FORMATRANGE: a short page ends early", last > 0 && last < GetWindowTextLengthA(re), last);
    SendMessageA(re, EM_FORMATRANGE, FALSE, 0);
    DeleteDC(fr.hdc);
    ReleaseDC(NULL, dc);

    /* Keys: typing, Backspace, Ctrl+A, the clipboard. */
    SetFocus(re);
    SetWindowTextA(re, "");
    SendMessageA(re, WM_CHAR, 'H', 0);
    SendMessageA(re, WM_CHAR, 'i', 0);
    SendMessageA(re, WM_CHAR, 'x', 0);
    SendMessageA(re, WM_CHAR, VK_BACK, 0);
    SendMessageA(re, WM_CHAR, VK_RETURN, 0);
    SendMessageA(re, WM_CHAR, '!', 0);
    GetWindowTextA(re, buf, sizeof buf);
    check("typing", !strcmp(buf, "Hi\r\n!"));
    SendMessageA(re, EM_SETSEL, 0, -1);
    SendMessageA(re, WM_COPY, 0, 0);
    SendMessageA(re, EM_SETSEL, -1, 0);
    SendMessageA(re, WM_PASTE, 0, 0);
    GetWindowTextA(re, buf, sizeof buf);
    check("copy and paste", !strcmp(buf, "Hi\r\n!Hi\r\n!"));
    SendMessageA(re, EM_SETREADONLY, TRUE, 0);
    SendMessageA(re, WM_CHAR, 'z', 0);
    GetWindowTextA(re, buf, sizeof buf);
    check("EM_SETREADONLY: no typing", !strcmp(buf, "Hi\r\n!Hi\r\n!"));
    DestroyWindow(parent);
}

/* SetKeyboardState is what GetKeyState reads (Delphi's TMaskEdit sends
   itself VK_LEFT with Shift set down so to select one character), and
   COMCTL32's flat scroll bars are the window's own (VCL's forms use
   them). */
static void key_state_flatsb(void)
{
    BYTE saved[256], keys[256];
    HWND parent, ed;
    DWORD a = 0, b = 0;
    int lo = -1, hi = -1;
    WNDCLASSA wc = { 0 };
    say("keyboard state and flat scroll bars");
    check("GetKeyboardState", GetKeyboardState(saved));
    memset(keys, 0, sizeof keys);
    keys[VK_SHIFT] = 0x80;
    check("SetKeyboardState", SetKeyboardState(keys));
    check("GetKeyState(VK_SHIFT) down after SetKeyboardState", GetKeyState(VK_SHIFT) < 0);
    check("GetKeyState(VK_CONTROL) up", GetKeyState(VK_CONTROL) >= 0);
    wc.lpfnWndProc = DefWindowProcA;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "KeyStateParent";
    RegisterClassA(&wc);
    parent = CreateWindowA("KeyStateParent", "keys", WS_OVERLAPPEDWINDOW | WS_VSCROLL, 0, 0, 300, 200, NULL, NULL, wc.hInstance, NULL);
    ed = CreateWindowA("EDIT", "abcd", WS_CHILD | WS_VISIBLE, 0, 0, 200, 24, parent, NULL, wc.hInstance, NULL);
    SendMessageA(ed, EM_SETSEL, 2, 2);
    SendMessageA(ed, WM_KEYDOWN, VK_LEFT, 1);
    SendMessageA(ed, WM_KEYUP, VK_LEFT, 1);
    SendMessageA(ed, EM_GETSEL, (WPARAM)&a, (LPARAM)&b);
    checkv("Shift+Left by SetKeyboardState selects 1..2", a == 1 && b == 2, a * 100 + b);
    SetKeyboardState(saved);
    check("GetKeyState(VK_SHIFT) up again", GetKeyState(VK_SHIFT) >= 0);
    check("InitializeFlatSB", InitializeFlatSB(parent));
    FlatSB_SetScrollRange(parent, SB_VERT, 0, 100, TRUE);
    FlatSB_SetScrollPos(parent, SB_VERT, 40, TRUE);
    check("FlatSB_GetScrollPos", FlatSB_GetScrollPos(parent, SB_VERT) == 40);
    check("FlatSB_ is the window's scroll bar", GetScrollPos(parent, SB_VERT) == 40);
    FlatSB_GetScrollRange(parent, SB_VERT, &lo, &hi);
    check("FlatSB_GetScrollRange", lo == 0 && hi == 100);
    check("FlatSB_SetScrollProp", FlatSB_SetScrollProp(parent, WSB_PROP_VSTYLE, FSB_REGULAR_MODE, TRUE));
    DestroyWindow(parent);
}

/* Stack overflow: "ADV32 overchild" recurses until its stack is gone; its
   unhandled exception filter must see STACK_OVERFLOW (with stack left to
   run on) and ends the process with a code saying so. "ADV32 overchild2"
   has no filter: it must end, not hang. */
static volatile int depth_sink;

static int recurse(int n)
{
    volatile char buf[512];
    buf[0] = (char)n;
    depth_sink = n;
    return recurse(n + 1) + buf[0];
}

static LONG WINAPI over_filter(EXCEPTION_POINTERS *ep)
{
    char b[64];
    DWORD c = ep->ExceptionRecord->ExceptionCode;
    snprintf(b, sizeof b, "overchild: %08lx after %d calls", (unsigned long)c, depth_sink);
    OutputDebugStringA(b);
    ExitProcess(c == EXCEPTION_STACK_OVERFLOW ? 0x5a : 0x5b);
    return EXCEPTION_EXECUTE_HANDLER;
}

static int overchild(int filter)
{
    if (filter)
        SetUnhandledExceptionFilter(over_filter);
    return recurse(0);
}

static void stack_overflow(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 20];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DWORD code = 0, r;
    int i;
    GetModuleFileNameA(NULL, self, sizeof self);
    for (i = 0; i < 2; i++) {
        snprintf(cmd, sizeof cmd, "\"%s\" %s", self, i ? "overchild2" : "overchild");
        memset(&si, 0, sizeof si);
        si.cb = sizeof si;
        if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
            check("CreateProcess(overchild)", 0);
            return;
        }
        r = WaitForSingleObject(pi.hProcess, 20000);
        GetExitCodeProcess(pi.hProcess, &code);
        if (i == 0)
            checkv("stack overflow: the filter sees STACK_OVERFLOW", r == WAIT_OBJECT_0 && code == 0x5a, (long)code);
        else
            checkv("stack overflow without a handler: the process ends", r == WAIT_OBJECT_0 && code != 0, (long)code);
        if (r != WAIT_OBJECT_0)
            TerminateProcess(pi.hProcess, 1);
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
    }
}

/* GetModuleHandle is per process: with W32DLL loaded here, "ADV32
   modchild" must not find it (OS/2's DosQueryModuleHandle finds a module
   any process loaded; the BDE's IDAPI32 then used IDSQL32 uninitialised). */
#ifdef _WIN64
#define SCOPE_DLL "W32DLL64.DLL"
#else
#define SCOPE_DLL "W32DLL.DLL"
#endif

static int modchild(void)
{
    HMODULE a = GetModuleHandleA(SCOPE_DLL), b = GetModuleHandleA("W32DLL");
    char m[80];
    snprintf(m, sizeof m, "modchild: %p %p", (void *)a, (void *)b);
    OutputDebugStringA(m);
    return a == NULL && b == NULL ? 0x33 : 0x34;
}

static void module_scope(void)
{
    char self[MAX_PATH], dll[MAX_PATH], cmd[MAX_PATH + 20], *slash;
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DWORD code = 0, r;
    HMODULE h;
    GetModuleFileNameA(NULL, self, sizeof self);
    lstrcpyA(dll, self);
    slash = strrchr(dll, '\\');
#ifdef _WIN64
    lstrcpyA(slash ? slash + 1 : dll, "W32DLL.DLL");
    check("LoadLibrary of a 32-bit DLL: ERROR_BAD_EXE_FORMAT", LoadLibraryA(dll) == NULL && GetLastError() == ERROR_BAD_EXE_FORMAT);
#endif
    lstrcpyA(slash ? slash + 1 : dll, SCOPE_DLL);
    h = LoadLibraryA(dll);
    check("LoadLibrary(W32DLL)", h != NULL && GetModuleHandleA(SCOPE_DLL) == h);
    snprintf(cmd, sizeof cmd, "\"%s\" modchild", self);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        check("CreateProcess(modchild)", 0);
        return;
    }
    r = WaitForSingleObject(pi.hProcess, 20000);
    GetExitCodeProcess(pi.hProcess, &code);
    checkv("GetModuleHandle: another process's DLL is not loaded here", r == WAIT_OBJECT_0 && code == 0x33, (long)code);
    if (r != WAIT_OBJECT_0)
        TerminateProcess(pi.hProcess, 1);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    FreeLibrary(h);
}

/* Another process's window: "ADV32 xwndchild PID" finds this process's
   hidden window by its class and title, sends it a message and gets the
   procedure's result, posts one, and names its process (Firebird's local
   protocol finds its server's window so; rs2's HWNDs were per process).
   Its exit code has a bit per step. */
static int xwnd_posted;
static HANDLE xwnd_child;
static int xwnd_child_running;
static int xwnd_copied;

static LRESULT CALLBACK xwnd_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_USER + 1)
        return (LRESULT)(wp + lp);
    if (m == WM_USER + 2) {
        xwnd_posted = (int)wp;
        return 0;
    }
    if (m == WM_COPYDATA) {
        /* Another process's data, here. */
        COPYDATASTRUCT *cd = (COPYDATASTRUCT *)lp;
        xwnd_copied = cd->dwData == 0x1234 && cd->cbData == 6 && memcmp(cd->lpData, "hello", 6) == 0;
        return 77;
    }
    if (m == WM_USER + 3) {
        /* The child's handle to itself, made for this process: the child
           waits in SendMessage, so it runs. */
        xwnd_child = (HANDLE)wp;
        xwnd_child_running = WaitForSingleObject(xwnd_child, 0) == WAIT_TIMEOUT;
        return 1;
    }
    return DefWindowProcA(h, m, wp, lp);
}

/* WM_ACTIVATEAPP: to every top-level window of the thread when its first
   window becomes active, and when another process's does (Excel edits
   cells only in between). "ADV32 actchild" shows a window for a while. */
static int act_on, act_off, act_hidden_on, act_child;

static LRESULT CALLBACK act_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_ACTIVATEAPP) {
        if (GetWindowLongA(h, GWL_STYLE) & WS_VISIBLE)
            wp ? act_on++ : act_off++;
        else if (wp)
            act_hidden_on++;
    }
    if (m == WM_CHILDACTIVATE)
        act_child++;
    return DefWindowProcA(h, m, wp, lp);
}

static void act_pump(HANDLE until, int ms)
{
    MSG msg;
    int i;
    for (i = 0; i < ms / 10; i++) {
        while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE))
            DispatchMessageA(&msg);
        if (until != NULL ? WaitForSingleObject(until, 10) != WAIT_TIMEOUT : (Sleep(10), 0))
            break;
    }
}

static HWND act_window(const char *title, int show)
{
    WNDCLASSA wc;
    HWND h;
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = act_proc;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "ADV32ACT";
    RegisterClassA(&wc);
    h = CreateWindowA("ADV32ACT", title, WS_OVERLAPPEDWINDOW, 0, 0, 200, 100, NULL, NULL, wc.hInstance, NULL);
    if (show) {
        ShowWindow(h, SW_SHOW);
        SetForegroundWindow(h);
    }
    return h;
}

static int actchild(void)
{
    act_window("ADV32 actchild", 1);
    act_pump(NULL, 1000);
    return act_on;
}

/* ExtSelectClipRgn takes regions in device units, whatever the origin,
   and not just their bounds; ExtTextOut's ETO_CLIPPED keeps the DC's
   clip region. */
/* GetQueueStatus and MsgWaitForMultipleObjects: only the kinds of
   messages asked for (Word peeks only while no sent message waits). */
static DWORD WINAPI qs_sender(LPVOID h)
{
    return (DWORD)SendMessageA((HWND)h, WM_USER + 1, 0, 0);
}

static void queue_status(void)
{
    HWND h = CreateWindowExA(0, "STATIC", "", WS_POPUP, 0, 0, 10, 10, NULL, NULL, NULL, NULL);
    HANDLE ev = CreateEventA(NULL, TRUE, FALSE, NULL), t;
    DWORD s = 0, id, t0;
    MSG m;

    while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE))
        DispatchMessageA(&m);
    check("GetQueueStatus, an empty queue", HIWORD(GetQueueStatus(QS_ALLINPUT)) == 0);
    PostMessageA(h, WM_USER, 0, 0);
    check("GetQueueStatus, a posted message", HIWORD(GetQueueStatus(QS_ALLINPUT)) == QS_POSTMESSAGE);
    check("...not a sent one, nor a key", GetQueueStatus(QS_SENDMESSAGE | QS_KEY) == 0 && !GetInputState());
    check("MsgWaitForMultipleObjects, its kind", MsgWaitForMultipleObjects(1, &ev, FALSE, 50, QS_POSTMESSAGE) == WAIT_OBJECT_0 + 1);
    check("...another kind: times out", MsgWaitForMultipleObjects(1, &ev, FALSE, 50, QS_KEY | QS_SENDMESSAGE) == WAIT_TIMEOUT);
    PeekMessageA(&m, h, WM_USER, WM_USER, PM_REMOVE);
    SetTimer(h, 1, 20, NULL);
    check("...a timer", MsgWaitForMultipleObjects(1, &ev, FALSE, 2000, QS_TIMER) == WAIT_OBJECT_0 + 1 && HIWORD(GetQueueStatus(QS_ALLINPUT)) == QS_TIMER);
    KillTimer(h, 1);
    while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE))
        ;
    t = CreateThread(NULL, 0, qs_sender, h, 0, &id);
    for (t0 = GetTickCount(); !s && GetTickCount() - t0 < 3000; Sleep(10))
        s = HIWORD(GetQueueStatus(QS_SENDMESSAGE));
    check("GetQueueStatus, a message sent by a thread", s == QS_SENDMESSAGE);
    PeekMessageA(&m, NULL, 0, 0, PM_NOREMOVE);
    check("...answered by PeekMessage", GetQueueStatus(QS_SENDMESSAGE) == 0 && WaitForSingleObject(t, 3000) == WAIT_OBJECT_0);
    CloseHandle(t);
    CloseHandle(ev);
    DestroyWindow(h);
}

static void ext_clip(void)
{
    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bm = CreateBitmap(100, 100, 1, 1, NULL);
    HRGN l = CreateRectRgn(20, 20, 60, 60), hole = CreateRectRgn(30, 30, 60, 60), got = CreateRectRgn(0, 0, 0, 0);
    RECT all = { 0, 0, 100, 100 }, tr = { 0, 0, 5, 5 };

    SelectObject(dc, bm);
    FillRect(dc, &all, GetStockObject(WHITE_BRUSH));
    SetViewportOrgEx(dc, 10, 10, NULL);
    ExtSelectClipRgn(dc, l, RGN_COPY);
    ExtSelectClipRgn(dc, hole, RGN_DIFF);
    FillRect(dc, &all, GetStockObject(BLACK_BRUSH));
    /* (logical: 10 less than the region's) */
    check("ExtSelectClipRgn RGN_DIFF: an L is left", GetPixel(dc, 15, 15) == 0 && GetPixel(dc, 45, 15) == 0);
    ExtTextOutA(dc, 0, 0, ETO_CLIPPED, &tr, "x", 1, NULL);
    check("ExtTextOut ETO_CLIPPED keeps the clip region", GetClipRgn(dc, got) == 1);
    CombineRgn(l, l, hole, RGN_DIFF);
    check("...as it was", EqualRgn(got, l));
    ExtSelectClipRgn(dc, NULL, RGN_COPY);
    check("ExtSelectClipRgn RGN_DIFF: the hole", GetPixel(dc, 25, 25) == 0xffffff && GetPixel(dc, 45, 45) == 0xffffff);
    ExtSelectClipRgn(dc, l, RGN_AND);
    check("ExtSelectClipRgn RGN_AND without a clip: the region", GetClipRgn(dc, got) == 1 && EqualRgn(got, l));
    DeleteDC(dc);
    DeleteObject(bm);
    DeleteObject(l);
    DeleteObject(hole);
    DeleteObject(got);
}

/* Icons are drawn at the size asked for, and come in other sizes. */
static void icon_sizes(void)
{
    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bm = CreateBitmap(64, 64, 1, 1, NULL), old;
    RECT all = { 0, 0, 64, 64 };
    BYTE and[128], xor[128];
    HICON i, c;
    ICONINFO ii;
    BITMAP b;

    memset(and, 0, sizeof and);
    memset(xor, 0, sizeof xor);
    i = CreateIcon(NULL, 32, 32, 1, 1, and, xor); /* all black */
    old = SelectObject(dc, bm);
    FillRect(dc, &all, GetStockObject(WHITE_BRUSH));
    DrawIconEx(dc, 4, 4, i, 16, 16, 0, NULL, DI_NORMAL);
    check("DrawIconEx 16 x 16: inside", GetPixel(dc, 4, 4) == 0 && GetPixel(dc, 19, 19) == 0);
    check("...and no more", GetPixel(dc, 20, 10) == 0xffffff && GetPixel(dc, 10, 20) == 0xffffff);
    FillRect(dc, &all, GetStockObject(WHITE_BRUSH));
    DrawIconEx(dc, 4, 4, i, 0, 0, 0, NULL, DI_NORMAL);
    check("DrawIconEx of no size: the icon's", GetPixel(dc, 35, 35) == 0 && GetPixel(dc, 36, 10) == 0xffffff);
    c = CopyImage(i, IMAGE_ICON, 16, 16, 0);
    memset(&ii, 0, sizeof ii);
    check("CopyImage of an icon at 16 x 16", c && c != i && GetIconInfo(c, &ii));
    check("...is that big", GetObjectA(ii.hbmMask, sizeof b, &b) && b.bmWidth == 16);
    DeleteObject(ii.hbmMask);
    if (ii.hbmColor)
        DeleteObject(ii.hbmColor);
    DestroyIcon(c);
    DestroyIcon(i);
    SelectObject(dc, old);
    DeleteDC(dc);
    DeleteObject(bm);
}

/* A polygon's fill has no right and bottom edge (the pen draws those). */
static void polygon_fill(void)
{
    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bm = CreateBitmap(64, 64, 1, 1, NULL);
    RECT all = { 0, 0, 64, 64 };
    POINT box[4] = { { 10, 10 }, { 20, 10 }, { 20, 20 }, { 10, 20 } };
    POINT ring[8] = { { 10, 10 }, { 20, 10 }, { 20, 20 }, { 10, 20 }, { 11, 11 }, { 19, 11 }, { 19, 19 }, { 11, 19 } };
    POINT tri[3] = { { 30, 30 }, { 36, 30 }, { 33, 33 } };
    INT n[2] = { 4, 4 };

    SelectObject(dc, bm);
    FillRect(dc, &all, GetStockObject(WHITE_BRUSH));
    SelectObject(dc, GetStockObject(BLACK_BRUSH));
    SelectObject(dc, GetStockObject(NULL_PEN));
    Polygon(dc, box, 4);
    check("Polygon, no pen: left and top, not right and bottom", GetPixel(dc, 10, 10) == 0 && GetPixel(dc, 19, 19) == 0 && GetPixel(dc, 20, 15) == 0xffffff && GetPixel(dc, 15, 20) == 0xffffff);
    Polygon(dc, tri, 3);
    check("...a triangle", GetPixel(dc, 30, 30) == 0 && GetPixel(dc, 35, 30) == 0 && GetPixel(dc, 36, 30) == 0xffffff && GetPixel(dc, 32, 32) == 0 && GetPixel(dc, 33, 33) == 0xffffff);
    FillRect(dc, &all, GetStockObject(WHITE_BRUSH));
    PolyPolygon(dc, ring, n, 2);
    check("PolyPolygon: a ring one pel wide", GetPixel(dc, 10, 15) == 0 && GetPixel(dc, 11, 15) == 0xffffff && GetPixel(dc, 18, 15) == 0xffffff && GetPixel(dc, 19, 15) == 0 && GetPixel(dc, 20, 15) == 0xffffff);
    SelectObject(dc, GetStockObject(BLACK_PEN));
    Polygon(dc, box, 4);
    check("Polygon with a pen: all edges", GetPixel(dc, 20, 20) == 0 && GetPixel(dc, 20, 15) == 0 && GetPixel(dc, 21, 15) == 0xffffff);
    DeleteDC(dc);
    DeleteObject(bm);
}

/* The black pels of a text drawn with TextOutW on white. */
static int beyond_ink(HDC dc, DWORD *bits, const WCHAR *t, int n, unsigned *hash)
{
    RECT r = { 0, 0, 200, 60 };
    int i, ink = 0;
    unsigned h = 0;
    FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
    TextOutW(dc, 4, 4, t, n);
    GdiFlush();
    for (i = 0; i < 200 * 60; i++)
        if ((bits[i] & 0xffffff) != 0xffffff) {
            ink++;
            h = h * 31 + i + (bits[i] & 0xff);
        }
    *hash = h;
    return ink;
}

/* Characters the process's code page (850) lacks: W text draws them from
   the outline fonts, conversions take the nearest. */
static void beyond_code_page(void)
{
    static const WCHAR ch[] = { 0x2022, 0x201c, 0x2014, 0x20ac, 0x0416, 0x03a9 };
    BITMAPINFO bi = { { sizeof(BITMAPINFOHEADER), 200, -60, 1, 32 } };
    DWORD *bits;
    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bm = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, (void **)&bits, NULL, 0);
    HFONT f = CreateFontA(-32, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, "Times New Roman");
    unsigned q, h, seen[6];
    int i, j, w, bad = 0, same = 0;
    SIZE a, b, c;
    WCHAR t[3];
    char z[8];
    BOOL used;

    SelectObject(dc, bm);
    SelectObject(dc, f);
    SetTextColor(dc, 0);
    SetBkMode(dc, TRANSPARENT);
    beyond_ink(dc, bits, L"?", 1, &q);
    for (i = 0; i < 6; i++) {
        if (beyond_ink(dc, bits, ch + i, 1, &h) < 10 || h == q)
            bad++;
        seen[i] = h;
        for (j = 0; j < i; j++)
            same += seen[j] == h;
    }
    checkv("TextOutW beyond the code page: not '?'", bad == 0, bad);
    checkv("TextOutW beyond the code page: each its own glyph", same == 0, same);
    /* In the middle of a string: the widths add up. */
    t[0] = 'a', t[1] = 0x2014, t[2] = 'b';
    GetTextExtentPoint32W(dc, t, 3, &a);
    GetTextExtentPoint32W(dc, t + 1, 1, &b);
    GetTextExtentPoint32W(dc, L"ab", 2, &c);
    checkv("GetTextExtentPoint32W: an em dash adds its width", a.cx == b.cx + c.cx, a.cx);
    checkv("An em dash is an em wide", b.cx >= 30 && b.cx <= 34, b.cx);
    GetCharWidth32W(dc, 0x2014, 0x2014, &w);
    checkv("GetCharWidth32W agrees", w == b.cx, w);
    used = TRUE;
    i = WideCharToMultiByte(CP_ACP, 0, L"\x201c" L"a\x2014" L"b\x201d", 5, z, sizeof z, NULL, &used);
    check("WideCharToMultiByte: best fit", i == 5 && !memcmp(z, "\"a-b\"", 5) && !used);
    i = WideCharToMultiByte(CP_ACP, 0x400, L"\x201c", 1, z, sizeof z, NULL, &used);
    check("WideCharToMultiByte: WC_NO_BEST_FIT_CHARS", i == 1 && z[0] == '?' && used);
    DeleteDC(dc);
    DeleteObject(bm);
    DeleteObject(f);
}

static void activate_app(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 20];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DWORD code = 0;
    HWND hidden = act_window("ADV32 hidden", 0), h = act_window("ADV32 act", 1), h2;
    act_pump(NULL, 300);
    checkv("WM_ACTIVATEAPP(TRUE) when the window becomes active", act_on == 1 && act_off == 0, act_on * 100 + act_off);
    checkv("WM_ACTIVATEAPP goes to a hidden top-level window too", act_hidden_on == 1, act_hidden_on);
    h2 = act_window("ADV32 act 2", 1);
    act_pump(NULL, 300);
    checkv("WM_ACTIVATEAPP: not between two windows of one thread", act_on == 1 && act_off == 0, act_on * 100 + act_off);
    DestroyWindow(h2);
    SetForegroundWindow(h);
    act_pump(NULL, 300);
    act_on = act_off = 0;
    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(cmd, sizeof cmd, "\"%s\" actchild", self);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    if (CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        act_pump(pi.hProcess, 20000);
        GetExitCodeProcess(pi.hProcess, &code);
        checkv("WM_ACTIVATEAPP(TRUE) in the other process", code == 1, (long)code);
        checkv("WM_ACTIVATEAPP(FALSE) when another process's window becomes active", act_off == 1, act_on * 100 + act_off);
        SetForegroundWindow(h);
        act_pump(NULL, 300);
        checkv("WM_ACTIVATEAPP(TRUE) when the window is active again", act_on == 1 && act_off == 1, act_on * 100 + act_off);
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
    } else {
        check("CreateProcess(actchild)", 0);
    }
    /* A child window brought to the top is told so, unless
       SWP_NOACTIVATE. */
    h2 = CreateWindowA("ADV32ACT", "child", WS_CHILD | WS_VISIBLE, 0, 0, 20, 20, h, NULL, GetModuleHandleA(NULL), NULL);
    act_child = 0;
    SetWindowPos(h2, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    MoveWindow(h2, 1, 1, 20, 20, FALSE);
    checkv("WM_CHILDACTIVATE: not with SWP_NOACTIVATE", act_child == 0, act_child);
    SetWindowPos(h2, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    checkv("SetWindowPos of a child window: WM_CHILDACTIVATE", act_child == 1, act_child);
    BringWindowToTop(h2);
    checkv("BringWindowToTop of a child window: WM_CHILDACTIVATE", act_child == 2, act_child);
    DestroyWindow(h);
    DestroyWindow(hidden);
}

static int xwndchild(const char *ppid, const char *phwnd)
{
    HWND h = FindWindowA("ADV32XWND", "ADV32 cross-process");
    DWORD pid = 0;
    int bits = 0;
    char m[100];
    if (h != NULL && IsWindow(h))
        bits |= 1;
    if (h != NULL && SendMessageA(h, WM_USER + 1, 5, 7) == 12)
        bits |= 2;
    if (h != NULL && PostMessageA(h, WM_USER + 2, 9, 0))
        bits |= 4;
    if (h != NULL)
        GetWindowThreadProcessId(h, &pid);
    if (pid == (DWORD)strtoul(ppid, NULL, 10))
        bits |= 8;
    if (FindWindowA("ADV32XWND", "no such title") == NULL && FindWindowA("ADV32NOCLASS", NULL) == NULL)
        bits |= 16;
    {
        /* The parent, not this process's child, runs: its handle is not
           signalled (Firebird's client watches its server so). */
        HANDLE p = OpenProcess(SYNCHRONIZE, FALSE, strtoul(ppid, NULL, 10));
        HANDLE d = NULL;
        if (p != NULL && WaitForSingleObject(p, 100) == WAIT_TIMEOUT)
            bits |= 32;
        /* This process's handle for the parent, which waits on it. */
        if (p != NULL && h != NULL && DuplicateHandle(GetCurrentProcess(), GetCurrentProcess(), p, &d, SYNCHRONIZE, FALSE, 0)
            && SendMessageA(h, WM_USER + 3, (WPARAM)d, 0) == 1)
            bits |= 64;
        if (p != NULL)
            CloseHandle(p);
    }
    {
        COPYDATASTRUCT cd;
        HWND raw = (HWND)(UINT_PTR)strtoul(phwnd, NULL, 16);
        cd.dwData = 0x1234;
        cd.cbData = 6;
        cd.lpData = "hello";
        if (h != NULL && SendMessageA(h, WM_COPYDATA, 0, (LPARAM)&cd) == 77)
            bits |= 128;
        /* The parent's HWND, a number passed on the command line, is its
           window here too (Firebird's client gives its server its own). */
        if (raw == h && IsWindow(raw) && SendMessageA(raw, WM_USER + 1, 1, 2) == 3)
            bits |= 256;
    }
    snprintf(m, sizeof m, "xwndchild: hwnd %p pid %lu bits %x", (void *)h, (unsigned long)pid, bits);
    OutputDebugStringA(m);
    return 0x1000 | bits;
}

/* The service control manager: there, with no services (IntraWeb's
   stand-alone servers ask it at their start). */
/* MSXML (W32XML.DLL as msxml3.dll): the DOM through COM, as Delphi's
 * msxmldom uses it: create, load (text, a file, a stream), navigate,
 * edit, select, save. */

/* A memory IStream (as Delphi's TStreamAdapter is one). */
typedef struct {
    IStream s;
    LONG refs;
    char *buf;
    ULONG len, cap, pos;
} MemStream;

static HRESULT STDMETHODCALLTYPE ms_qi(IStream *t, REFIID iid, void **out)
{
    if (IsEqualIID(iid, &IID_IUnknown) || IsEqualIID(iid, &IID_IStream) || IsEqualIID(iid, &IID_ISequentialStream)) {
        *out = t;
        ((MemStream *)t)->refs++;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE ms_addref(IStream *t) { return ++((MemStream *)t)->refs; }
static ULONG STDMETHODCALLTYPE ms_release(IStream *t) { return --((MemStream *)t)->refs; }
static HRESULT STDMETHODCALLTYPE ms_read(IStream *t, void *pv, ULONG cb, ULONG *got)
{
    MemStream *m = (MemStream *)t;
    ULONG n = m->len - m->pos < cb ? m->len - m->pos : cb;
    memcpy(pv, m->buf + m->pos, n);
    m->pos += n;
    if (got)
        *got = n;
    return n < cb ? S_FALSE : S_OK;
}
static HRESULT STDMETHODCALLTYPE ms_write(IStream *t, const void *pv, ULONG cb, ULONG *put)
{
    MemStream *m = (MemStream *)t;
    if (m->pos + cb > m->cap) {
        m->cap = (m->pos + cb) * 2;
        m->buf = realloc(m->buf, m->cap);
    }
    memcpy(m->buf + m->pos, pv, cb);
    m->pos += cb;
    if (m->pos > m->len)
        m->len = m->pos;
    if (put)
        *put = cb;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE ms_ni(IStream *t) { (void)t; return E_NOTIMPL; }
static IStreamVtbl ms_vtbl = {
    ms_qi, ms_addref, ms_release, ms_read, ms_write,
    (void *)ms_ni, (void *)ms_ni, (void *)ms_ni, (void *)ms_ni, (void *)ms_ni,
    (void *)ms_ni, (void *)ms_ni, (void *)ms_ni, (void *)ms_ni,
};

/* A BSTR equal to an ASCII (or Latin-1) string? */
static int bs_eq(BSTR b, const char *s)
{
    UINT i, n = b ? SysStringLen(b) : 0;
    if (n != strlen(s))
        return 0;
    for (i = 0; i < n; i++)
        if (b[i] != (WCHAR)(unsigned char)s[i])
            return 0;
    return 1;
}

static void bs_say(const char *what, BSTR b)
{
    char t[600];
    int n = snprintf(t, sizeof t, "adv32:   %s = \"", what);
    UINT i, len = b ? SysStringLen(b) : 0;
    for (i = 0; i < len && n < (int)sizeof t - 8; i++)
        t[n++] = b[i] == '\r' ? '|' : b[i] == '\n' ? '/' : b[i] < 128 ? (char)b[i] : '?';
    t[n++] = '"';
    t[n] = 0;
    say(t);
}

static BSTR bs(const char *s)
{
    WCHAR w[2048];
    int n = MultiByteToWideChar(CP_ACP, 0, s, -1, w, 2048);
    return SysAllocStringLen(w, n - 1);
}

/* The node's xml, checked against an expected string. */
static void check_xml(const char *what, IXMLDOMNode *n, const char *want)
{
    BSTR x = NULL;
    HRESULT h = n ? IXMLDOMNode_get_xml(n, &x) : E_POINTER;
    int ok = SUCCEEDED(h) && bs_eq(x, want);
    checkv(what, ok, h);
    if (!ok) {
        bs_say("got", x);
        bs_say("want", bs(want));
    }
    SysFreeString(x);
}

static void check_str(const char *what, HRESULT h, BSTR got, const char *want)
{
    int ok = SUCCEEDED(h) && bs_eq(got, want);
    checkv(what, ok, h);
    if (!ok)
        bs_say("got", got);
    SysFreeString(got);
}

static IUnknown *ident(void *p)
{
    IUnknown *u = NULL;
    if (p) {
        IUnknown_QueryInterface((IUnknown *)p, &IID_IUnknown, (void **)&u);
        IUnknown_Release(u);
    }
    return u;
}

static const CLSID clsid_doc = {0x2933bf90, 0x7b36, 0x11d2, {0xb2, 0x0e, 0x00, 0xc0, 0x4f, 0x98, 0x3e, 0x60}};
static const CLSID clsid_doc30 = {0xf5078f32, 0xc551, 0x11d3, {0x89, 0xb9, 0x00, 0x00, 0xf8, 0x1f, 0xe2, 0x21}};
static const CLSID clsid_ftdoc = {0x2933bf91, 0x7b36, 0x11d2, {0xb2, 0x0e, 0x00, 0xc0, 0x4f, 0x98, 0x3e, 0x60}};
static const IID iid_doc2 = {0x2933bf95, 0x7b36, 0x11d2, {0xb2, 0x0e, 0x00, 0xc0, 0x4f, 0x98, 0x3e, 0x60}};

static void msxml(void)
{
    CLSID c;
    IXMLDOMDocument *doc = NULL, *doc2 = NULL;
    IXMLDOMDocument2 *d2 = NULL;
    IXMLDOMElement *root = NULL, *e = NULL;
    IXMLDOMNode *n = NULL, *n2 = NULL, *n3 = NULL;
    IXMLDOMNodeList *list = NULL;
    IXMLDOMNamedNodeMap *map = NULL;
    IXMLDOMParseError *err = NULL;
    IXMLDOMText *text = NULL;
    IXMLDOMAttribute *attr = NULL;
    IDispatch *disp = NULL;
    VARIANT v, v2;
    VARIANT_BOOL ok = 0;
    BSTR b = NULL;
    LONG len = 0, code = 0, line = 0;
    DOMNodeType ty = 0;
    HRESULT h;
    MemStream ms;
    static const char *src =
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n"
        "<!-- people -->\n"
        "<people count=\"2\">\n"
        "  <person id=\"1\"><name>Ann</name><age>31</age></person>\n"
        "  <person id=\"2\"><name>Bob &amp; Co</name><age>45</age></person>\n"
        "</people>\n";

    /* The classes are registered: by ProgID and CLSID. */
    h = CLSIDFromProgID(L"Msxml2.DOMDocument.3.0", &c);
    check("CLSIDFromProgID Msxml2.DOMDocument.3.0", h == S_OK && IsEqualCLSID(&c, &clsid_doc30));
    h = CLSIDFromProgID(L"Microsoft.XMLDOM", &c);
    check("CLSIDFromProgID Microsoft.XMLDOM", h == S_OK && IsEqualCLSID(&c, &clsid_doc));
    h = CLSIDFromProgID(L"Msxml2.XMLHTTP", &c);
    check("CLSIDFromProgID Msxml2.XMLHTTP", h == S_OK);
    /* What msxmldom does: IDispatch first, then IXMLDOMDocument. */
    h = CoCreateInstance(&clsid_doc30, NULL, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER, &IID_IDispatch, (void **)&disp);
    checkv("CoCreateInstance DOMDocument30", h == S_OK && disp, h);
    if (!disp)
        return;
    h = IDispatch_QueryInterface(disp, &IID_IXMLDOMDocument, (void **)&doc);
    check("DOMDocument has IXMLDOMDocument", h == S_OK && doc);
    IDispatch_Release(disp);
    h = CoCreateInstance(&clsid_ftdoc, NULL, CLSCTX_INPROC_SERVER, &IID_IXMLDOMDocument, (void **)&doc2);
    check("CoCreateInstance FreeThreadedDOMDocument", h == S_OK && doc2);
    if (!doc || !doc2)
        return;

    /* loadXML and the xml property (the declaration loses its encoding,
     * whitespace-only text goes, a CR LF after each top-level node). */
    b = bs(src);
    h = IXMLDOMDocument_loadXML(doc, b, &ok);
    SysFreeString(b);
    check("loadXML", h == S_OK && ok == VARIANT_TRUE);
    check_xml("document xml", (IXMLDOMNode *)doc,
        "<?xml version=\"1.0\"?>\r\n<!-- people -->\r\n<people count=\"2\"><person id=\"1\"><name>Ann</name><age>31</age></person>"
        "<person id=\"2\"><name>Bob &amp; Co</name><age>45</age></person></people>\r\n");
    h = IXMLDOMDocument_get_documentElement(doc, &root);
    check("documentElement", h == S_OK && root);
    if (!root)
        return;
    IXMLDOMElement_get_tagName(root, &b);
    check_str("tagName", S_OK, b, "people");
    IXMLDOMElement_get_nodeType(root, &ty);
    check("nodeType element", ty == NODE_ELEMENT);
    VariantInit(&v);
    h = IXMLDOMElement_getAttribute(root, L"count", &v);
    check("getAttribute", h == S_OK && V_VT(&v) == VT_BSTR && bs_eq(V_BSTR(&v), "2"));
    VariantClear(&v);
    h = IXMLDOMElement_getAttribute(root, L"none", &v);
    check("getAttribute (none): VT_NULL", h == S_FALSE && V_VT(&v) == VT_NULL);
    h = IXMLDOMElement_get_nodeValue(root, &v);
    check("element nodeValue is null", V_VT(&v) == VT_NULL);

    /* Navigating. */
    h = IXMLDOMElement_get_childNodes(root, &list);
    check("childNodes", h == S_OK && list);
    IXMLDOMNodeList_get_length(list, &len);
    checkv("childNodes length 2", len == 2, len);
    h = IXMLDOMNodeList_get_item(list, 1, &n);
    check("item(1)", h == S_OK && n);
    h = IXMLDOMElement_get_lastChild(root, &n2);
    check("lastChild is item(1)", h == S_OK && ident(n2) == ident(n));
    IXMLDOMNode_Release(n2);
    h = IXMLDOMNode_get_previousSibling(n, &n2);
    check("previousSibling", h == S_OK && n2);
    h = IXMLDOMNode_get_previousSibling(n2, &n3);
    check("no previousSibling", h == S_FALSE && !n3);
    IXMLDOMNode_get_text(n2, &b);
    check_str("person 1 text", S_OK, b, "Ann31");
    IXMLDOMNode_get_text(n, &b);
    check_str("person 2 text (entity)", S_OK, b, "Bob & Co45");
    h = IXMLDOMNode_get_parentNode(n, &n3);
    check("parentNode", h == S_OK && ident(n3) == ident(root));
    IXMLDOMNode_Release(n3);
    h = IXMLDOMNode_get_ownerDocument(n, (IXMLDOMDocument **)&n3);
    check("ownerDocument", h == S_OK && ident(n3) == ident(doc));
    IXMLDOMNode_Release(n3);
    h = IXMLDOMNode_get_attributes(n, &map);
    check("attributes", h == S_OK && map);
    IXMLDOMNamedNodeMap_get_length(map, &len);
    check("attributes length", len == 1);
    h = IXMLDOMNamedNodeMap_getNamedItem(map, L"id", &n3);
    check("getNamedItem", h == S_OK && n3);
    if (n3) {
        IXMLDOMNode_get_nodeValue(n3, &v);
        check("attribute nodeValue", V_VT(&v) == VT_BSTR && bs_eq(V_BSTR(&v), "2"));
        VariantClear(&v);
        IXMLDOMNode_get_nodeName(n3, &b);
        check_str("attribute nodeName", S_OK, b, "id");
        IXMLDOMNode_get_xml(n3, &b);
        check_str("attribute xml", S_OK, b, "id=\"2\"");
        IXMLDOMNode_Release(n3);
    }
    IXMLDOMNamedNodeMap_Release(map);
    IXMLDOMNode_Release(n2);
    IXMLDOMNode_Release(n);
    n = n2 = n3 = NULL;

    /* Editing: a new element with an attribute and text, appended
     * (the same interface pointer comes back), inserted before, removed;
     * the child list is live. */
    h = IXMLDOMDocument_createElement(doc, L"person", &e);
    check("createElement", h == S_OK && e);
    V_VT(&v) = VT_BSTR;
    V_BSTR(&v) = bs("3 <&>");
    h = IXMLDOMElement_setAttribute(e, L"id", v);
    check("setAttribute", h == S_OK);
    VariantClear(&v);
    h = IXMLDOMElement_put_text(e, L"Cy");
    check("put_text", h == S_OK);
    h = IXMLDOMElement_appendChild(root, (IXMLDOMNode *)e, &n);
    check("appendChild returns its argument", h == S_OK && ident(n) == ident(e));
    IXMLDOMNode_Release(n);
    IXMLDOMNodeList_get_length(list, &len);
    checkv("childNodes is live", len == 3, len);
    check_xml("appended", (IXMLDOMNode *)e, "<person id=\"3 &lt;&amp;>\">Cy</person>");
    h = IXMLDOMDocument_createComment(doc, L"first", (IXMLDOMComment **)&n2);
    check("createComment", h == S_OK);
    h = IXMLDOMNodeList_get_item(list, 0, &n3);
    V_VT(&v) = VT_DISPATCH;
    V_DISPATCH(&v) = (IDispatch *)n3;
    h = IXMLDOMElement_insertBefore(root, n2, v, &n);
    check("insertBefore", h == S_OK && ident(n) == ident(n2));
    IXMLDOMNode_Release(n);
    IXMLDOMNodeList_get_length(list, &len);
    check("insertBefore: 4 children", len == 4);
    h = IXMLDOMElement_removeChild(root, n3, &n);
    check("removeChild", h == S_OK && ident(n) == ident(n3));
    IXMLDOMNode_Release(n);
    h = IXMLDOMElement_removeChild(root, n3, &n);
    check("removeChild of a non-child fails", FAILED(h));
    IXMLDOMNode_Release(n3);
    h = IXMLDOMNodeList_get_item(list, 0, &n);
    IXMLDOMNode_get_nodeType(n, &ty);
    check("the comment is first", ty == NODE_COMMENT);
    IXMLDOMNode_Release(n);
    IXMLDOMNode_Release(n2);
    check_xml("edited", (IXMLDOMNode *)root,
        "<people count=\"2\"><!--first--><person id=\"2\"><name>Bob &amp; Co</name><age>45</age></person><person id=\"3 &lt;&amp;>\">Cy</person></people>");
    IXMLDOMElement_removeAttribute(root, L"count");
    h = IXMLDOMElement_getAttributeNode(root, L"count", &attr);
    check("removeAttribute", h == S_FALSE && !attr);
    h = IXMLDOMDocument_createAttribute(doc, L"total", &attr);
    check("createAttribute", h == S_OK && attr);
    V_VT(&v) = VT_I4;
    V_I4(&v) = 42;
    IXMLDOMAttribute_put_value(attr, v);
    h = IXMLDOMElement_setAttributeNode(root, attr, &attr);
    check("setAttributeNode", h == S_FALSE && !attr);
    IXMLDOMElement_getAttribute(root, L"total", &v);
    check("number attribute is text", V_VT(&v) == VT_BSTR && bs_eq(V_BSTR(&v), "42"));
    VariantClear(&v);

    /* Text: character data calls, splitText. */
    h = IXMLDOMDocument_createTextNode(doc, L"Hello world", &text);
    check("createTextNode", h == S_OK);
    IXMLDOMElement_appendChild(e, (IXMLDOMNode *)text, NULL);
    IXMLDOMText_get_length(text, &len);
    check("text length", len == 11);
    IXMLDOMText_substringData(text, 6, 5, &b);
    check_str("substringData", S_OK, b, "world");
    IXMLDOMText_insertData(text, 5, L",");
    IXMLDOMText_replaceData(text, 7, 5, L"there");
    IXMLDOMText_appendData(text, L"!");
    IXMLDOMText_get_data(text, &b);
    check_str("insert/replace/appendData", S_OK, b, "Hello, there!");
    h = IXMLDOMText_splitText(text, 6, (IXMLDOMText **)&n);
    check("splitText", h == S_OK && n);
    IXMLDOMNode_Release(n);
    check_xml("after splitText", (IXMLDOMNode *)e, "<person id=\"3 &lt;&amp;>\">CyHello, there!</person>");
    h = IXMLDOMElement_get_childNodes(e, (IXMLDOMNodeList **)&n2);
    IXMLDOMNodeList_get_length((IXMLDOMNodeList *)n2, &len);
    check("splitText made a node", len == 3);
    IXMLDOMNodeList_Release((IXMLDOMNodeList *)n2);
    IXMLDOMElement_normalize(e);
    IXMLDOMElement_get_childNodes(e, (IXMLDOMNodeList **)&n2);
    IXMLDOMNodeList_get_length((IXMLDOMNodeList *)n2, &len);
    check("normalize joins them", len == 1);
    IXMLDOMNodeList_Release((IXMLDOMNodeList *)n2);
    IXMLDOMText_Release(text);
    n2 = NULL;

    /* Selecting (XPath). */
    h = IXMLDOMDocument_selectSingleNode(doc, L"/people/person[@id='2']/name", &n);
    check("selectSingleNode", h == S_OK && n);
    if (n) {
        IXMLDOMNode_get_text(n, &b);
        check_str("selected text", S_OK, b, "Bob & Co");
        IXMLDOMNode_Release(n);
    }
    h = IXMLDOMDocument_selectNodes(doc, L"//person", (IXMLDOMNodeList **)&n2);
    IXMLDOMNodeList_get_length((IXMLDOMNodeList *)n2, &len);
    check("selectNodes //person", h == S_OK && len == 2);
    IXMLDOMNodeList_Release((IXMLDOMNodeList *)n2);
    h = IXMLDOMElement_selectNodes(root, L"person[age > 40]/name | person[last()]/@id", (IXMLDOMNodeList **)&n2);
    IXMLDOMNodeList_get_length((IXMLDOMNodeList *)n2, &len);
    checkv("selectNodes with predicates and a union", h == S_OK && len == 2, len);
    IXMLDOMNodeList_Release((IXMLDOMNodeList *)n2);
    h = IXMLDOMDocument_selectSingleNode(doc, L"/nothing", &n);
    check("selectSingleNode (none)", h == S_FALSE && !n);
    h = IXMLDOMDocument_getElementsByTagName(doc, L"name", (IXMLDOMNodeList **)&n2);
    IXMLDOMNodeList_get_length((IXMLDOMNodeList *)n2, &len);
    check("getElementsByTagName", h == S_OK && len == 1);
    IXMLDOMNodeList_Release((IXMLDOMNodeList *)n2);

    /* Namespaces: createNode, the declarations written, SelectionNamespaces. */
    V_VT(&v) = VT_I4;
    V_I4(&v) = NODE_ELEMENT;
    h = IXMLDOMDocument_createNode(doc, v, L"s:Envelope", L"urn:soap", &n);
    check("createNode with a namespace", h == S_OK && n);
    check_xml("namespace declared", n, "<s:Envelope xmlns:s=\"urn:soap\"/>");
    IXMLDOMNode_get_baseName(n, &b);
    check_str("baseName", S_OK, b, "Envelope");
    IXMLDOMNode_get_prefix(n, &b);
    check_str("prefix", S_OK, b, "s");
    IXMLDOMNode_get_namespaceURI(n, &b);
    check_str("namespaceURI", S_OK, b, "urn:soap");
    IXMLDOMNode_Release(n);
    h = IXMLDOMDocument_QueryInterface(doc2, &iid_doc2, (void **)&d2);
    check("IXMLDOMDocument2", h == S_OK && d2);
    b = bs("<a:x xmlns:a=\"urn:a\"><a:y>1</a:y><y>2</y></a:x>");
    IXMLDOMDocument2_loadXML(d2, b, &ok);
    SysFreeString(b);
    V_VT(&v) = VT_BSTR;
    V_BSTR(&v) = bs("xmlns:q='urn:a'");
    h = IXMLDOMDocument2_setProperty(d2, L"SelectionNamespaces", v);
    VariantClear(&v);
    check("setProperty SelectionNamespaces", h == S_OK);
    h = IXMLDOMDocument2_selectSingleNode(d2, L"/q:x/q:y", &n);
    if (n) {
        IXMLDOMNode_get_text(n, &b);
        check_str("prefixed select", h, b, "1");
        IXMLDOMNode_get_namespaceURI(n, &b);
        check_str("parsed namespaceURI", S_OK, b, "urn:a");
        IXMLDOMNode_Release(n);
    } else
        check("prefixed select", 0);

    /* Between documents: a node moved into another is copied. */
    h = IXMLDOMDocument2_get_documentElement(d2, (IXMLDOMElement **)&n2);
    h = IXMLDOMElement_appendChild(root, n2, &n);
    check("appendChild from another document", h == S_OK && n);
    if (n) {
        IXMLDOMNode_get_ownerDocument(n, (IXMLDOMDocument **)&n3);
        check("its owner is the new document", ident(n3) == ident(doc));
        IXMLDOMNode_Release(n3);
        check_xml("moved", n, "<a:x xmlns:a=\"urn:a\"><a:y>1</a:y><y>2</y></a:x>");
        IXMLDOMNode_Release(n);
    }
    IXMLDOMNode_Release(n2);
    IXMLDOMElement_get_lastChild(root, &n);
    IXMLDOMElement_removeChild(root, n, NULL);
    IXMLDOMNode_Release(n);

    /* cloneNode, deep and not. */
    h = IXMLDOMElement_cloneNode(root, VARIANT_TRUE, &n);
    check("cloneNode deep", h == S_OK && n);
    {
        BSTR x1 = NULL, x2 = NULL;
        IXMLDOMElement_get_xml(root, &x1);
        IXMLDOMNode_get_xml(n, &x2);
        check("deep clone's xml", x1 && x2 && wcscmp(x1, x2) == 0);
        SysFreeString(x1);
        SysFreeString(x2);
    }
    IXMLDOMNode_get_parentNode(n, &n2);
    check("a clone has no parent", n2 == NULL);
    IXMLDOMNode_Release(n);
    IXMLDOMElement_cloneNode(root, VARIANT_FALSE, &n);
    check_xml("shallow clone", n, "<people total=\"42\"/>");
    IXMLDOMNode_Release(n);

    /* Errors: a document that is not well-formed. */
    b = bs("<a>\n  <b></c>\n</a>");
    h = IXMLDOMDocument_loadXML(doc2, b, &ok);
    SysFreeString(b);
    check("loadXML of bad XML fails", ok == VARIANT_FALSE && h == S_FALSE);
    h = IXMLDOMDocument_get_parseError(doc2, &err);
    check("parseError", h == S_OK && err);
    if (err) {
        IXMLDOMParseError_get_errorCode(err, &code);
        IXMLDOMParseError_get_line(err, &line);
        IXMLDOMParseError_get_reason(err, &b);
        checkv("parseError code", code == (LONG)0xC00CE56D, code);
        checkv("parseError line", line == 2, line);
        check("parseError reason", b && SysStringLen(b) > 10);
        SysFreeString(b);
        IXMLDOMParseError_Release(err);
    }
    h = IXMLDOMDocument_get_documentElement(doc2, (IXMLDOMElement **)&n);
    check("a failed load leaves the document empty", h == S_FALSE && !n);

    /* Saving to a file and loading it back; to and from a stream. */
    DeleteFileA("ADV32XML.XML");
    V_VT(&v) = VT_BSTR;
    V_BSTR(&v) = bs("ADV32XML.XML");
    h = IXMLDOMDocument_save(doc, v);
    checkv("save to a file", h == S_OK, h);
    h = IXMLDOMDocument_load(doc2, v, &ok);
    check("load from a file", h == S_OK && ok == VARIANT_TRUE);
    VariantClear(&v);
    {
        BSTR x1 = NULL, x2 = NULL;
        IXMLDOMDocument_get_xml(doc, &x1);
        IXMLDOMDocument_get_xml(doc2, &x2);
        check("the file loads as it was", x1 && x2 && wcscmp(x1, x2) == 0);
        if (!(x1 && x2 && wcscmp(x1, x2) == 0)) {
            bs_say("saved", x1);
            bs_say("loaded", x2);
        }
        SysFreeString(x1);
        SysFreeString(x2);
    }
    {
        HANDLE f = CreateFileA("ADV32XML.XML", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
        char head[40] = {0};
        DWORD got = 0;
        ReadFile(f, head, 39, &got, NULL);
        CloseHandle(f);
        check("the file has its encoding", strncmp(head, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>", 38) == 0);
    }
    DeleteFileA("ADV32XML.XML");
    memset(&ms, 0, sizeof ms);
    ms.s.lpVtbl = &ms_vtbl;
    ms.refs = 1;
    V_VT(&v) = VT_UNKNOWN;
    V_UNKNOWN(&v) = (IUnknown *)&ms.s;
    h = IXMLDOMDocument_save(doc, v);
    check("save to an IStream", h == S_OK && ms.len > 100);
    ms.pos = 0;
    h = IXMLDOMDocument_load(doc2, v, &ok);
    check("load from an IStream", h == S_OK && ok == VARIANT_TRUE);
    check("the stream is released", ms.refs == 1);
    free(ms.buf);
    IXMLDOMDocument_get_documentElement(doc2, (IXMLDOMElement **)&n);
    IXMLDOMNode_get_nodeName(n, &b);
    check_str("stream's document element", S_OK, b, "people");
    IXMLDOMNode_Release(n);

    /* Whitespace kept when asked. */
    IXMLDOMDocument_put_preserveWhiteSpace(doc2, VARIANT_TRUE);
    b = bs("<a>\n <b/> </a>");
    IXMLDOMDocument_loadXML(doc2, b, &ok);
    SysFreeString(b);
    check_xml("preserveWhiteSpace", (IXMLDOMNode *)doc2, "<a>\n <b/> </a>\r\n");
    VariantInit(&v2);
    (void)v2;

    IXMLDOMDocument2_Release(d2);
    if (attr)
        IXMLDOMAttribute_Release(attr);
    IXMLDOMElement_Release(e);
    IXMLDOMNodeList_Release(list);
    IXMLDOMElement_Release(root);
    IXMLDOMDocument_Release(doc2);
    IXMLDOMDocument_Release(doc);
}

/* Late binding (IDispatch) of MSXML's objects, as an OleVariant does. */
static HRESULT disp_call(IDispatch *d, const char *name, WORD flags, VARIANT *args, int nargs, VARIANT *res)
{
    WCHAR w[64];
    LPOLESTR names[1] = {w};
    DISPID id, put = DISPID_PROPERTYPUT;
    DISPPARAMS dp = {args, NULL, (UINT)nargs, 0};
    HRESULT h;
    MultiByteToWideChar(CP_ACP, 0, name, -1, w, 64);
    h = IDispatch_GetIDsOfNames(d, &IID_NULL, names, 1, 0, &id);
    if (FAILED(h))
        return h;
    if (flags & DISPATCH_PROPERTYPUT) {
        dp.rgdispidNamedArgs = &put;
        dp.cNamedArgs = 1;
    }
    if (res)
        VariantInit(res);
    return IDispatch_Invoke(d, id, &IID_NULL, 0, flags, &dp, res, NULL, NULL);
}

static DWORD WINAPI http_server(LPVOID p)
{
    SOCKET l = (SOCKET)(UINT_PTR)p, c;
    int k;
    for (k = 0; k < 2; k++) {
        char req[2048];
        int n = 0, r;
        const char *body = k == 0 ? "<r><v>42</v></r>" : "<?xml version=\"1.0\"?><loaded via=\"http\"/>";
        char resp[512];
        c = accept(l, NULL, NULL);
        if (c == INVALID_SOCKET)
            break;
        while (n < (int)sizeof req - 1 && (r = recv(c, req + n, sizeof req - 1 - n, 0)) > 0) {
            n += r;
            req[n] = 0;
            if (strstr(req, "\r\n\r\n") && (!strstr(req, "Content-Length: ") || strstr(req, "</p>")))
                break;
        }
        snprintf(resp, sizeof resp, "HTTP/1.0 200 OK\r\nContent-Type: text/xml\r\nX-Test: %s\r\n\r\n%s",
            strncmp(req, "POST /post HTTP/1.0", 19) == 0 && strstr(req, "<p>hi</p>") ? "posted" : "yes", body);
        send(c, resp, strlen(resp), 0);
        closesocket(c);
    }
    closesocket(l);
    return 0;
}

static void msxml_late(void)
{
    CLSID c;
    IDispatch *d = NULL, *e = NULL, *http = NULL;
    VARIANT a[2], r;
    HRESULT h;
    u_short port;
    SOCKET l;
    WSADATA wsa;
    HANDLE t;
    char url[64];

    CLSIDFromProgID(L"Msxml2.DOMDocument", &c);
    h = CoCreateInstance(&c, NULL, CLSCTX_INPROC_SERVER, &IID_IDispatch, (void **)&d);
    check("late: CoCreateInstance Msxml2.DOMDocument", h == S_OK && d);
    if (!d)
        return;
    V_VT(&a[0]) = VT_BOOL;
    V_BOOL(&a[0]) = VARIANT_FALSE;
    h = disp_call(d, "async", DISPATCH_PROPERTYPUT, a, 1, NULL);
    check("late: put async", h == S_OK);
    h = disp_call(d, "async", DISPATCH_PROPERTYGET, NULL, 0, &r);
    check("late: get async", h == S_OK && V_VT(&r) == VT_BOOL && V_BOOL(&r) == VARIANT_FALSE);
    V_VT(&a[0]) = VT_BSTR;
    V_BSTR(&a[0]) = bs("<a><b n='1'>x</b><b n='2'>y</b></a>");
    h = disp_call(d, "loadXML", DISPATCH_METHOD, a, 1, &r);
    VariantClear(&a[0]);
    check("late: loadXML", h == S_OK && V_VT(&r) == VT_BOOL && V_BOOL(&r) == VARIANT_TRUE);
    h = disp_call(d, "documentElement", DISPATCH_PROPERTYGET, NULL, 0, &r);
    check("late: documentElement", h == S_OK && V_VT(&r) == VT_DISPATCH && V_DISPATCH(&r));
    e = V_DISPATCH(&r);
    if (e) {
        h = disp_call(e, "nodeName", DISPATCH_PROPERTYGET, NULL, 0, &r);
        check("late: nodeName", h == S_OK && V_VT(&r) == VT_BSTR && bs_eq(V_BSTR(&r), "a"));
        VariantClear(&r);
        V_VT(&a[0]) = VT_BSTR;
        V_BSTR(&a[0]) = bs("b[@n=2]");
        h = disp_call(e, "selectSingleNode", DISPATCH_METHOD, a, 1, &r);
        VariantClear(&a[0]);
        check("late: selectSingleNode", h == S_OK && V_VT(&r) == VT_DISPATCH);
        if (V_VT(&r) == VT_DISPATCH) {
            IDispatch *b = V_DISPATCH(&r);
            h = disp_call(b, "text", DISPATCH_PROPERTYGET, NULL, 0, &r);
            check("late: text", h == S_OK && V_VT(&r) == VT_BSTR && bs_eq(V_BSTR(&r), "y"));
            VariantClear(&r);
            /* setAttribute(name, value): arguments last first. */
            V_VT(&a[1]) = VT_BSTR;
            V_BSTR(&a[1]) = bs("k");
            V_VT(&a[0]) = VT_I4;
            V_I4(&a[0]) = 7;
            h = disp_call(b, "setAttribute", DISPATCH_METHOD, a, 2, NULL);
            VariantClear(&a[1]);
            check("late: setAttribute", h == S_OK);
            IDispatch_Release(b);
        }
        h = disp_call(e, "childNodes", DISPATCH_PROPERTYGET, NULL, 0, &r);
        if (V_VT(&r) == VT_DISPATCH) {
            IDispatch *list = V_DISPATCH(&r);
            h = disp_call(list, "length", DISPATCH_PROPERTYGET, NULL, 0, &r);
            check("late: childNodes.length", h == S_OK && V_VT(&r) == VT_I4 && V_I4(&r) == 2);
            IDispatch_Release(list);
        } else
            check("late: childNodes", 0);
        h = disp_call(e, "xml", DISPATCH_PROPERTYGET, NULL, 0, &r);
        check("late: xml", h == S_OK && V_VT(&r) == VT_BSTR && bs_eq(V_BSTR(&r), "<a><b n=\"1\">x</b><b n=\"2\" k=\"7\">y</b></a>"));
        VariantClear(&r);
        h = disp_call(e, "noSuchThing", DISPATCH_METHOD, NULL, 0, &r);
        check("late: unknown name", h == DISP_E_UNKNOWNNAME);
        IDispatch_Release(e);
    }

    /* XMLHTTP against a server of our own on the loopback; load() of an
     * http URL. */
    WSAStartup(MAKEWORD(2, 2), &wsa);
    l = listener(&port);
    check("http: listener", l != INVALID_SOCKET);
    t = CreateThread(NULL, 0, http_server, (LPVOID)(UINT_PTR)l, 0, NULL);
    CLSIDFromProgID(L"Msxml2.XMLHTTP.3.0", &c);
    h = CoCreateInstance(&c, NULL, CLSCTX_INPROC_SERVER, &IID_IDispatch, (void **)&http);
    check("http: CoCreateInstance Msxml2.XMLHTTP.3.0", h == S_OK && http);
    if (http) {
        IXMLHttpRequest *x = NULL;
        BSTR b = NULL;
        LONG st = 0;
        IDispatch *rx = NULL;
        VARIANT vf, ve;
        h = IDispatch_QueryInterface(http, &IID_IXMLHttpRequest, (void **)&x);
        check("http: IXMLHttpRequest", h == S_OK && x);
        snprintf(url, sizeof url, "http://127.0.0.1:%u/post", ntohs(port));
        V_VT(&vf) = VT_BOOL;
        V_BOOL(&vf) = VARIANT_FALSE;
        VariantInit(&ve);
        b = bs(url);
        h = IXMLHttpRequest_open(x, L"POST", b, vf, ve, ve);
        SysFreeString(b);
        check("http: open", h == S_OK);
        IXMLHttpRequest_setRequestHeader(x, L"Content-Type", L"text/xml");
        V_VT(&ve) = VT_BSTR;
        V_BSTR(&ve) = bs("<p>hi</p>");
        h = IXMLHttpRequest_send(x, ve);
        VariantClear(&ve);
        checkv("http: send", h == S_OK, h);
        IXMLHttpRequest_get_status(x, &st);
        checkv("http: status 200", st == 200, st);
        IXMLHttpRequest_get_readyState(x, &st);
        check("http: readyState 4", st == 4);
        b = NULL;
        IXMLHttpRequest_getResponseHeader(x, L"X-Test", &b);
        check_str("http: the server saw the POST", S_OK, b, "posted");
        IXMLHttpRequest_get_responseText(x, &b);
        check_str("http: responseText", S_OK, b, "<r><v>42</v></r>");
        h = IXMLHttpRequest_get_responseXML(x, &rx);
        check("http: responseXML", h == S_OK && rx);
        if (rx) {
            h = disp_call(rx, "selectSingleNode", DISPATCH_METHOD, (V_VT(&ve) = VT_BSTR, V_BSTR(&ve) = bs("/r/v"), &ve), 1, &r);
            VariantClear(&ve);
            if (V_VT(&r) == VT_DISPATCH) {
                IDispatch *v = V_DISPATCH(&r);
                disp_call(v, "text", DISPATCH_PROPERTYGET, NULL, 0, &r);
                check("http: responseXML's value", V_VT(&r) == VT_BSTR && bs_eq(V_BSTR(&r), "42"));
                VariantClear(&r);
                IDispatch_Release(v);
            } else
                check("http: responseXML's value", 0);
            IDispatch_Release(rx);
        }
        IXMLHttpRequest_Release(x);
        IDispatch_Release(http);
    }
    snprintf(url, sizeof url, "http://127.0.0.1:%u/doc.xml", ntohs(port));
    V_VT(&a[0]) = VT_BSTR;
    V_BSTR(&a[0]) = bs(url);
    h = disp_call(d, "load", DISPATCH_METHOD, a, 1, &r);
    VariantClear(&a[0]);
    check("http: load from a URL", h == S_OK && V_VT(&r) == VT_BOOL && V_BOOL(&r) == VARIANT_TRUE);
    h = disp_call(d, "xml", DISPATCH_PROPERTYGET, NULL, 0, &r);
    check("http: the loaded document", h == S_OK && V_VT(&r) == VT_BSTR && bs_eq(V_BSTR(&r), "<?xml version=\"1.0\"?>\r\n<loaded via=\"http\"/>\r\n"));
    if (!(V_VT(&r) == VT_BSTR && bs_eq(V_BSTR(&r), "<?xml version=\"1.0\"?>\r\n<loaded via=\"http\"/>\r\n")))
        bs_say("got", V_BSTR(&r));
    VariantClear(&r);
    WaitForSingleObject(t, 5000);
    CloseHandle(t);
    IDispatch_Release(d);
}

/* XSLT: transformNode and transformNodeToObject, XSLT 1.0 and IE 5's
 * WD-xsl. */
static IXMLDOMDocument *xml_doc(const char *text)
{
    IXMLDOMDocument *d = NULL;
    VARIANT_BOOL ok = 0;
    BSTR b;
    if (CoCreateInstance(&clsid_doc30, NULL, CLSCTX_INPROC_SERVER, &IID_IXMLDOMDocument, (void **)&d) != S_OK)
        return NULL;
    b = bs(text);
    IXMLDOMDocument_loadXML(d, b, &ok);
    SysFreeString(b);
    if (!ok) {
        IXMLDOMDocument_Release(d);
        return NULL;
    }
    return d;
}

/* The thread's error info after a failed call: its description (and
 * that the source is msxml3.dll). */
static void check_err(const char *what, HRESULT h, const char *want)
{
    IErrorInfo *ei = NULL;
    BSTR src = NULL, desc = NULL;
    int ok;
    if (SUCCEEDED(h) || GetErrorInfo(0, &ei) != S_OK || !ei) {
        checkv(what, 0, h);
        return;
    }
    IErrorInfo_GetSource(ei, &src);
    IErrorInfo_GetDescription(ei, &desc);
    IErrorInfo_Release(ei);
    ok = bs_eq(src, "msxml3.dll") && bs_eq(desc, want);
    checkv(what, ok, h);
    if (!ok) {
        bs_say("source", src);
        bs_say("description", desc);
    }
    SysFreeString(src);
    SysFreeString(desc);
}

static void msxml_errors(void)
{
    IXMLDOMDocument *d = xml_doc("<r><a/></r>");
    IXMLDOMElement *e = NULL;
    IXMLDOMNodeList *l = NULL;
    IXMLDOMNode *got = NULL, *a = NULL;
    ISupportErrorInfo *sei = NULL;
    IUnknown *u1 = NULL, *u2 = NULL;
    BSTR b = NULL;
    HRESULT h;
    check("errinfo: document", d != NULL);
    if (!d)
        return;
    /* ISupportErrorInfo: a tear-off with the object's identity. */
    h = IXMLDOMDocument_QueryInterface(d, &IID_ISupportErrorInfo, (void **)&sei);
    check("errinfo: QueryInterface(ISupportErrorInfo)", h == S_OK && sei);
    if (sei) {
        check("errinfo: InterfaceSupportsErrorInfo", ISupportErrorInfo_InterfaceSupportsErrorInfo(sei, &IID_IXMLDOMDocument) == S_OK);
        ISupportErrorInfo_QueryInterface(sei, &IID_IUnknown, (void **)&u1);
        IXMLDOMDocument_QueryInterface(d, &IID_IUnknown, (void **)&u2);
        check("errinfo: the tear-off's identity", u1 && u1 == u2);
        if (u1)
            IUnknown_Release(u1);
        if (u2)
            IUnknown_Release(u2);
        ISupportErrorInfo_Release(sei);
    }
    /* A second document element. */
    IXMLDOMDocument_createElement(d, L"b", &e);
    h = e ? IXMLDOMDocument_appendChild(d, (IXMLDOMNode *)e, &got) : E_FAIL;
    check_err("errinfo: a second document element", h, "Only one top level element is allowed in an XML document.\r\n");
    if (got)
        IXMLDOMNode_Release(got);
    /* An element under itself. */
    IXMLDOMDocument_selectSingleNode(d, L"/r", &a);
    got = NULL;
    h = a ? IXMLDOMNode_appendChild(a, a, &got) : E_FAIL;
    check_err("errinfo: a node under itself", h, "Inserting a Node or its ancestor under itself is not allowed.\r\n");
    if (got)
        IXMLDOMNode_Release(got);
    /* Removing what is not a child. */
    got = NULL;
    h = a && e ? IXMLDOMNode_removeChild(a, (IXMLDOMNode *)e, &got) : E_FAIL;
    check_err("errinfo: removeChild of a non-child", h, "The parameter Node is not a child of this Node.\r\n");
    if (a)
        IXMLDOMNode_Release(a);
    if (e)
        IXMLDOMElement_Release(e);
    /* Names. */
    e = NULL;
    h = IXMLDOMDocument_createElement(d, L"1abc", &e);
    check_err("errinfo: a name's first character", h, "This name may not begin with the '1' character:\r\n\r\n-->1abc<--\r\n");
    h = IXMLDOMDocument_createElement(d, L"p:9x", &e);
    check_err("errinfo: a local name's first character", h, "This name may not begin with the '9' character:\r\n\r\np:-->9x<--\r\n");
    h = IXMLDOMDocument_createElement(d, L"a b", &e);
    check_err("errinfo: a character in a name", h, "This name may not contain the ' ' character:\r\n\r\na--> <--b\r\n");
    /* A query that is not one. */
    h = IXMLDOMDocument_selectNodes(d, L"//[", &l);
    check_err("errinfo: selectNodes", h, "Invalid query or unknown method.\r\n-->//[<--\r\n");
    /* The XSLT processor's complaint. */
    {
        IXMLDOMDocument *bad = xml_doc("<notxsl/>");
        h = bad ? IXMLDOMDocument_transformNode(d, (IXMLDOMNode *)bad, &b) : S_OK;
        check_err("errinfo: transformNode", h, "Not a stylesheet\r\n");
        if (bad)
            IXMLDOMDocument_Release(bad);
    }
    /* Late bound: the description in the EXCEPINFO. */
    {
        IDispatch *disp = NULL;
        WCHAR w[] = L"createElement";
        LPOLESTR names[1] = {w};
        DISPID id = 0;
        VARIANT arg, res;
        DISPPARAMS dp = {&arg, NULL, 1, 0};
        EXCEPINFO ex;
        IXMLDOMDocument_QueryInterface(d, &IID_IDispatch, (void **)&disp);
        if (disp)
            IDispatch_GetIDsOfNames(disp, &IID_NULL, names, 1, 0, &id);
        V_VT(&arg) = VT_BSTR;
        V_BSTR(&arg) = SysAllocString(L"<x>");
        VariantInit(&res);
        memset(&ex, 0, sizeof ex);
        h = disp ? IDispatch_Invoke(disp, id, &IID_NULL, 0, DISPATCH_METHOD, &dp, &res, &ex, NULL) : E_FAIL;
        check("errinfo: Invoke fails with DISP_E_EXCEPTION", h == DISP_E_EXCEPTION && ex.scode == E_FAIL);
        check("errinfo: EXCEPINFO's source and description",
              bs_eq(ex.bstrSource, "msxml3.dll") && bs_eq(ex.bstrDescription, "This name may not begin with the '<' character:\r\n\r\n--><x><--\r\n"));
        SysFreeString(ex.bstrSource);
        SysFreeString(ex.bstrDescription);
        SysFreeString(ex.bstrHelpFile);
        VariantClear(&arg);
        VariantClear(&res);
        if (disp)
            IDispatch_Release(disp);
    }
    IXMLDOMDocument_Release(d);
}

/* Validation: DTDs (validateOnParse, defaults, IDs, an external DTD with
 * parameter entities), XDR schemas (x-schema:, inline, XMLSchemaCache),
 * validate and the XDR datatypes. */
static const CLSID clsid_cache30 = {0xf5078f34, 0xc551, 0x11d3, {0x89, 0xb9, 0x00, 0x00, 0xf8, 0x1f, 0xe2, 0x21}};
static const IID iid_scoll = {0x373984c8, 0xb845, 0x449b, {0x91, 0xe7, 0x45, 0xac, 0x83, 0x03, 0x6a, 0xde}};

static void put_text_file(const char *path, const char *text)
{
    DWORD n = 0;
    HANDLE f = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    if (f != INVALID_HANDLE_VALUE) {
        WriteFile(f, text, (DWORD)strlen(text), &n, NULL);
        CloseHandle(f);
    }
}

static IXMLDOMDocument2 *new_doc2(void)
{
    IXMLDOMDocument2 *d = NULL;
    CoCreateInstance(&clsid_doc30, NULL, CLSCTX_INPROC_SERVER, &iid_doc2, (void **)&d);
    return d;
}

/* loadXML into `d`: its parseError's code and reason checked (code 0:
 * it loads). */
static void check_load(const char *what, IXMLDOMDocument2 *d, const char *text, LONG code, const char *reason)
{
    VARIANT_BOOL ok = 0;
    IXMLDOMParseError *pe = NULL;
    LONG got = -1;
    BSTR r = NULL, b = bs(text);
    IXMLDOMDocument2_loadXML(d, b, &ok);
    SysFreeString(b);
    IXMLDOMDocument2_get_parseError(d, &pe);
    if (pe) {
        IXMLDOMParseError_get_errorCode(pe, &got);
        IXMLDOMParseError_get_reason(pe, &r);
        IXMLDOMParseError_Release(pe);
    }
    if (code == 0) {
        checkv(what, ok == VARIANT_TRUE && got == 0, got);
        if (got)
            bs_say("reason", r);
        SysFreeString(r);
    } else {
        int good = ok == VARIANT_FALSE && got == code;
        checkv(what, good, got);
        if (!good)
            bs_say("reason", r);
        if (reason)
            check_str(what, S_OK, r, reason);
        else
            SysFreeString(r);
    }
}

/* validate: the error's code and reason. */
static void check_validate(const char *what, IXMLDOMDocument2 *d, LONG code, const char *reason)
{
    IXMLDOMParseError *pe = NULL;
    LONG got = -1;
    BSTR r = NULL;
    HRESULT h = IXMLDOMDocument2_validate(d, &pe);
    if (pe) {
        IXMLDOMParseError_get_errorCode(pe, &got);
        IXMLDOMParseError_get_reason(pe, &r);
        IXMLDOMParseError_Release(pe);
    }
    checkv(what, got == code && h == (code ? S_FALSE : S_OK), got);
    if (got != code)
        bs_say("reason", r);
    if (reason)
        check_str(what, S_OK, r, reason);
    else
        SysFreeString(r);
}

static IXMLDOMNode *sel(IXMLDOMDocument2 *d, const char *q)
{
    IXMLDOMNode *n = NULL;
    BSTR b = bs(q);
    IXMLDOMDocument2_selectSingleNode(d, b, &n);
    SysFreeString(b);
    return n;
}

static void check_typed(const char *what, IXMLDOMDocument2 *d, const char *q, VARTYPE vt, LONGLONG want)
{
    IXMLDOMNode *n = sel(d, q);
    VARIANT v;
    int ok;
    VariantInit(&v);
    if (n) {
        IXMLDOMNode_get_nodeTypedValue(n, &v);
        IXMLDOMNode_Release(n);
    }
    ok = V_VT(&v) == vt;
    if (ok && vt == VT_I4)
        ok = V_I4(&v) == want;
    if (ok && vt == VT_CY)
        ok = V_CY(&v).int64 == want;
    if (ok && vt == VT_BOOL)
        ok = V_BOOL(&v) == (VARIANT_BOOL)want;
    if (ok && vt == VT_DATE)
        ok = (LONGLONG)V_DATE(&v) == want;
    checkv(what, ok, V_VT(&v));
    VariantClear(&v);
}

static void msxml_valid(void)
{
    IXMLDOMDocument2 *d = new_doc2();
    IXMLDOMSchemaCollection *sc = NULL;
    IXMLDOMNode *n = NULL, *n2 = NULL;
    IXMLDOMNamedNodeMap *map = NULL;
    VARIANT v;
    VARIANT_BOOL ok = 0;
    BSTR b = NULL;
    LONG len = 0;
    HRESULT h;
    CLSID c;
    static const char *dtd =
        "<!DOCTYPE lib [\n"
        "<!ELEMENT lib (book+)>\n"
        "<!ATTLIST lib ref IDREF #IMPLIED>\n"
        "<!ELEMENT book (title, author*, note?)>\n"
        "<!ATTLIST book id ID #REQUIRED lang (en|fr) \"en\" kind CDATA #FIXED \"paper\">\n"
        "<!ELEMENT title (#PCDATA)>\n"
        "<!ELEMENT author (#PCDATA)>\n"
        "<!ELEMENT note (#PCDATA|b)*>\n"
        "<!ELEMENT b (#PCDATA)>\n"
        "]>\n";
    char t[2048];
    check("valid: a document", d != NULL);
    if (!d)
        return;
    snprintf(t, sizeof t, "%s<lib ref=\"b2\"><book id=\"b1\"><title>A</title></book>"
             "<book id=\"b2\" lang=\"fr\"><title>B</title><author>X</author><note>n <b>bold</b></note></book></lib>", dtd);
    check_load("valid: a valid document loads", d, t, 0, NULL);
    /* The DTD's defaults are there, not specified. */
    n = sel(d, "//book[@id='b1']/@lang");
    if (n) {
        IXMLDOMNode_get_text(n, &b);
        check_str("valid: a default attribute", S_OK, b, "en");
        ok = VARIANT_TRUE;
        IXMLDOMAttribute_get_specified((IXMLDOMAttribute *)n, &ok);
        check("valid: a default attribute is not specified", ok == VARIANT_FALSE);
        IXMLDOMNode_Release(n);
    } else
        check("valid: a default attribute", 0);
    n = sel(d, "//book[@id='b2']/@kind");
    check("valid: a #FIXED default", n != NULL);
    if (n)
        IXMLDOMNode_Release(n);
    n = sel(d, "//book[@id='b2']/@lang");
    ok = VARIANT_FALSE;
    if (n) {
        IXMLDOMAttribute_get_specified((IXMLDOMAttribute *)n, &ok);
        IXMLDOMNode_Release(n);
    }
    check("valid: a given attribute is specified", ok == VARIANT_TRUE);
    /* nodeFromID and an ID's dataType. */
    n = NULL;
    IXMLDOMDocument2_nodeFromID(d, L"b2", &n);
    check("valid: nodeFromID", n != NULL);
    if (n) {
        IXMLDOMNode_selectSingleNode(n, L"@id", &n2);
        VariantInit(&v);
        if (n2) {
            IXMLDOMNode_get_dataType(n2, &v);
            IXMLDOMNode_Release(n2);
        }
        check("valid: an ID attribute's dataType", V_VT(&v) == VT_BSTR && bs_eq(V_BSTR(&v), "id"));
        VariantClear(&v);
        IXMLDOMNode_Release(n);
    }
    check_validate("valid: validate of a valid document", d, 0, NULL);

    /* What it refuses. */
    snprintf(t, sizeof t, "%s<lib>\n<book id=\"b1\">\n<author>X</author></book></lib>", dtd);
    check_load("valid: content out of order", d, t, 0xC00CE014, "Element content is invalid according to the DTD/Schema.\r\nExpecting: title.\r\n");
    {
        IXMLDOMParseError *pe = NULL;
        LONG line = 0;
        IXMLDOMDocument2_get_parseError(d, &pe);
        if (pe) {
            IXMLDOMParseError_get_line(pe, &line);
            IXMLDOMParseError_Release(pe);
        }
        check("valid: the error's line", line == 13);
    }
    snprintf(t, sizeof t, "%s<lib><book id=\"b1\"></book></lib>", dtd);
    check_load("valid: content incomplete", d, t, 0xC00CE012, "Element content is incomplete according to the DTD/Schema.\r\nExpecting: title.\r\n");
    snprintf(t, sizeof t, "%s<lib><book><title>A</title></book></lib>", dtd);
    check_load("valid: a required attribute", d, t, 0xC00CE020, "Required attribute 'id' is missing.\r\n");
    snprintf(t, sizeof t, "%s<lib><book id=\"b1\" lang=\"de\"><title>A</title></book></lib>", dtd);
    check_load("valid: an enumerated value", d, t, 0xC00CE017, NULL);
    snprintf(t, sizeof t, "%s<lib><book id=\"b1\" kind=\"cd\"><title>A</title></book></lib>", dtd);
    check_load("valid: a #FIXED value", d, t, 0xC00CE016, NULL);
    snprintf(t, sizeof t, "%s<lib><book id=\"b1\" x=\"1\"><title>A</title></book></lib>", dtd);
    check_load("valid: an undeclared attribute", d, t, 0xC00CE015, "The attribute 'x' on this element is not defined in the DTD/Schema.\r\n");
    snprintf(t, sizeof t, "%s<lib><book id=\"b1\"><title>A</title></book><book id=\"b1\"><title>B</title></book></lib>", dtd);
    check_load("valid: a duplicate ID", d, t, 0xC00CE017, "The ID 'b1' is duplicated.\r\n");
    snprintf(t, sizeof t, "%s<lib ref=\"zz\"><book id=\"b1\"><title>A</title></book></lib>", dtd);
    check_load("valid: an IDREF to nothing", d, t, 0xC00CE00E, NULL);
    snprintf(t, sizeof t, "%s<lib>text<book id=\"b1\"><title>A</title></book></lib>", dtd);
    check_load("valid: text in element content", d, t, 0xC00CE018, NULL);
    snprintf(t, sizeof t, "%s<book id=\"b1\"><title>A</title></book>", dtd);
    check_load("valid: the root's name", d, t, 0xC00CE013, NULL);
    check_load("valid: an undeclared element", d, "<!DOCTYPE r [<!ENTITY e \"v\">]><r>&e;</r>", 0xC00CE00D,
               "The element 'r' is used but not declared in the DTD/Schema.\r\n");
    /* validateOnParse off: it loads; validate finds it. */
    IXMLDOMDocument2_put_validateOnParse(d, VARIANT_FALSE);
    snprintf(t, sizeof t, "%s<lib><book id=\"b1\"><author>X</author></book></lib>", dtd);
    check_load("valid: validateOnParse off", d, t, 0, NULL);
    check_validate("valid: validate finds it", d, 0xC00CE014, "Element content is invalid according to the DTD/Schema.\r\nExpecting: title.\r\n");
    check_load("valid: no DTD", d, "<a/>", 0, NULL);
    check_validate("valid: validate without a DTD", d, 0xC00CE224, NULL);
    IXMLDOMDocument2_put_validateOnParse(d, VARIANT_TRUE);

    /* An external DTD with parameter entities and a general entity. */
    put_text_file("C:\\ADV32.DTD", "<?xml version=\"1.0\"?>\n<!ENTITY % inline \"b|i\">\n<!ELEMENT p (#PCDATA|%inline;)*>\n"
                                   "<!ELEMENT b (#PCDATA)><!ELEMENT i (#PCDATA)>\n<!ENTITY co \"Company\">\n"
                                   "<![IGNORE[<!ELEMENT p EMPTY>]]>\n<![INCLUDE[<!ATTLIST p n NMTOKEN '7'>]]>\n");
    put_text_file("C:\\ADV32P.XML", "<!DOCTYPE p SYSTEM \"ADV32.DTD\"><p>&co; <b>x</b></p>");
    put_text_file("C:\\ADV32Q.XML", "<!DOCTYPE p SYSTEM \"ADV32.DTD\"><p><u/></p>");
    put_text_file("C:\\ADV32R.XML", "<!DOCTYPE p SYSTEM \"NOSUCH.DTD\"><p/>");
    VariantInit(&v);
    V_VT(&v) = VT_BSTR;
    V_BSTR(&v) = SysAllocString(L"C:\\ADV32P.XML");
    h = IXMLDOMDocument2_load(d, v, &ok);
    VariantClear(&v);
    check("valid: an external DTD", h == S_OK && ok == VARIANT_TRUE);
    b = NULL;
    IXMLDOMDocument2_get_text(d, &b);
    check_str("valid: its entity", S_OK, b, "Company x");
    n = sel(d, "/p/@n");
    check("valid: its INCLUDE section's default", n != NULL);
    if (n)
        IXMLDOMNode_Release(n);
    V_VT(&v) = VT_BSTR;
    V_BSTR(&v) = SysAllocString(L"C:\\ADV32Q.XML");
    IXMLDOMDocument2_load(d, v, &ok);
    check("valid: an external DTD refuses", ok == VARIANT_FALSE);
    IXMLDOMDocument2_put_resolveExternals(d, VARIANT_FALSE);
    IXMLDOMDocument2_load(d, v, &ok);
    check("valid: resolveExternals off: not checked", ok == VARIANT_TRUE);
    IXMLDOMDocument2_put_resolveExternals(d, VARIANT_TRUE);
    VariantClear(&v);
    V_VT(&v) = VT_BSTR;
    V_BSTR(&v) = SysAllocString(L"C:\\ADV32R.XML");
    IXMLDOMDocument2_load(d, v, &ok);
    VariantClear(&v);
    {
        IXMLDOMParseError *pe = NULL;
        LONG code = 0;
        IXMLDOMDocument2_get_parseError(d, &pe);
        if (pe) {
            IXMLDOMParseError_get_errorCode(pe, &code);
            IXMLDOMParseError_Release(pe);
        }
        checkv("valid: a DTD that is not there", ok == VARIANT_FALSE && code == (LONG)0x800C0006, code);
    }

    /* XDR: a schema named by an x-schema: namespace. */
    put_text_file("C:\\ADV32S.XML",
                  "<Schema xmlns=\"urn:schemas-microsoft-com:xml-data\" xmlns:dt=\"urn:schemas-microsoft-com:datatypes\">\n"
                  " <AttributeType name=\"sku\" dt:type=\"id\" required=\"yes\"/>\n"
                  " <ElementType name=\"price\" dt:type=\"fixed.14.4\"/>\n"
                  " <ElementType name=\"qty\" dt:type=\"int\"/>\n"
                  " <ElementType name=\"when\" dt:type=\"date\"/>\n"
                  " <ElementType name=\"gift\" dt:type=\"boolean\"/>\n"
                  " <ElementType name=\"item\" content=\"eltOnly\" model=\"closed\">\n"
                  "  <attribute type=\"sku\"/>\n"
                  "  <AttributeType name=\"color\" dt:type=\"enumeration\" dt:values=\"red green\" default=\"red\"/>\n"
                  "  <attribute type=\"color\"/>\n"
                  "  <element type=\"price\"/><element type=\"qty\" minOccurs=\"0\"/>\n"
                  "  <group order=\"one\" minOccurs=\"0\"><element type=\"gift\"/></group>\n"
                  " </ElementType>\n"
                  " <ElementType name=\"order\" content=\"eltOnly\" model=\"closed\">\n"
                  "  <element type=\"when\"/><element type=\"item\" maxOccurs=\"*\"/>\n"
                  " </ElementType>\n"
                  "</Schema>\n");
    put_text_file("C:\\ADV32O.XML", "<order xmlns=\"x-schema:ADV32S.XML\"><when>2024-02-29</when>"
                                    "<item sku=\"a1\"><price>12.50</price><qty>3</qty><gift>1</gift></item><item sku=\"a2\" color=\"green\"><price>1</price></item></order>");
    V_VT(&v) = VT_BSTR;
    V_BSTR(&v) = SysAllocString(L"C:\\ADV32O.XML");
    h = IXMLDOMDocument2_load(d, v, &ok);
    VariantClear(&v);
    check("xdr: x-schema: loads", h == S_OK && ok == VARIANT_TRUE);
    check_typed("xdr: an int", d, "//*[local-name()='qty']", VT_I4, 3);
    check_typed("xdr: a fixed.14.4", d, "//*[local-name()='price']", VT_CY, 125000);
    check_typed("xdr: a boolean", d, "//*[local-name()='gift']", VT_BOOL, VARIANT_TRUE);
    check_typed("xdr: a date", d, "//*[local-name()='when']", VT_DATE, 45351);
    n = sel(d, "//*[local-name()='item']/@color");
    if (n) {
        IXMLDOMNode_get_text(n, &b);
        check_str("xdr: a default attribute", S_OK, b, "red");
        IXMLDOMNode_Release(n);
    } else
        check("xdr: a default attribute", 0);
    n = sel(d, "//*[local-name()='item']");
    n2 = NULL;
    if (n)
        IXMLDOMNode_get_definition(n, &n2);
    check("xdr: definition", n2 != NULL);
    if (n2) {
        IXMLDOMNode_get_attributes(n2, &map);
        b = NULL;
        if (map) {
            IXMLDOMNode *a = NULL;
            IXMLDOMNamedNodeMap_getNamedItem(map, L"name", &a);
            if (a) {
                IXMLDOMNode_get_text(a, &b);
                IXMLDOMNode_Release(a);
            }
            IXMLDOMNamedNodeMap_Release(map);
        }
        check_str("xdr: definition is its ElementType", S_OK, b, "item");
        IXMLDOMNode_Release(n2);
    }
    if (n)
        IXMLDOMNode_Release(n);
    check_validate("xdr: validate", d, 0, NULL);
    /* What the schema refuses (the base URL: C:\\). */
    {
        static const char *bad[][3] = {
            {"xdr: a datatype", "<order xmlns=\"x-schema:C:\\ADV32S.XML\"><when>2024-02-30</when></order>", "C00CE017"},
            {"xdr: content", "<order xmlns=\"x-schema:C:\\ADV32S.XML\"><when>2024-01-01</when><item sku=\"a\"><qty>1</qty></item></order>", "C00CE014"},
            {"xdr: incomplete", "<order xmlns=\"x-schema:C:\\ADV32S.XML\"></order>", "C00CE012"},
            {"xdr: an enumeration", "<order xmlns=\"x-schema:C:\\ADV32S.XML\"><when>2024-01-01</when><item sku=\"a\" color=\"blue\"><price>1</price></item></order>", "C00CE017"},
            {"xdr: closed model", "<order xmlns=\"x-schema:C:\\ADV32S.XML\"><when>2024-01-01</when><item sku=\"a\" x=\"1\"><price>1</price></item></order>", "C00CE015"},
            {"xdr: required", "<order xmlns=\"x-schema:C:\\ADV32S.XML\"><when>2024-01-01</when><item><price>1</price></item></order>", "C00CE020"},
            {"xdr: undeclared", "<order xmlns=\"x-schema:C:\\ADV32S.XML\"><nope/></order>", "C00CE014"},
            {"xdr: no schema file", "<a xmlns=\"x-schema:C:\\NOSUCH.XML\"/>", "800C0006"},
        };
        int i;
        for (i = 0; i < (int)(sizeof bad / sizeof bad[0]); i++)
            check_load(bad[i][0], d, bad[i][1], (LONG)strtoul(bad[i][2], NULL, 16), NULL);
    }
    /* A schema in the document. */
    check_load("xdr: an inline schema", d,
               "<root><Schema id=\"s1\" xmlns=\"urn:schemas-microsoft-com:xml-data\"><ElementType name=\"v\" content=\"textOnly\"/></Schema>"
               "<v xmlns=\"x-schema:#s1\">t</v></root>", 0, NULL);
    check_load("xdr: an inline schema refuses", d,
               "<root><Schema id=\"s1\" xmlns=\"urn:schemas-microsoft-com:xml-data\"><ElementType name=\"v\" content=\"textOnly\"/></Schema>"
               "<v xmlns=\"x-schema:#s1\"><w/></v></root>", 0xC00CE014, NULL);

    /* XMLSchemaCache: a namespace's schema, for `schemas`. */
    h = CLSIDFromProgID(L"Msxml2.XMLSchemaCache.3.0", &c);
    check("cache: CLSIDFromProgID", h == S_OK && IsEqualCLSID(&c, &clsid_cache30));
    h = CoCreateInstance(&clsid_cache30, NULL, CLSCTX_INPROC_SERVER, &iid_scoll, (void **)&sc);
    checkv("cache: CoCreateInstance", h == S_OK && sc, h);
    if (sc) {
        V_VT(&v) = VT_BSTR;
        V_BSTR(&v) = SysAllocString(L"C:\\ADV32S.XML");
        h = IXMLDOMSchemaCollection_add(sc, L"urn:shop", v);
        VariantClear(&v);
        checkv("cache: add", h == S_OK, h);
        IXMLDOMSchemaCollection_get_length(sc, &len);
        check("cache: length", len == 1);
        b = NULL;
        h = IXMLDOMSchemaCollection_get_namespaceURI(sc, 0, &b);
        check_str("cache: namespaceURI", h, b, "urn:shop");
        n = NULL;
        IXMLDOMSchemaCollection_get(sc, L"urn:shop", &n);
        check("cache: get", n != NULL);
        if (n)
            IXMLDOMNode_Release(n);
        {
            IXMLDOMDocument *notxdr = xml_doc("<x/>");
            V_VT(&v) = VT_DISPATCH;
            V_DISPATCH(&v) = (IDispatch *)notxdr;
            h = notxdr ? IXMLDOMSchemaCollection_add(sc, L"urn:bad", v) : S_OK;
            check_err("cache: add of a non-schema", h, "Incorrect definition for the root element in schema.\r\n");
            if (notxdr)
                IXMLDOMDocument_Release(notxdr);
        }
        V_VT(&v) = VT_DISPATCH;
        V_DISPATCH(&v) = (IDispatch *)sc;
        h = IXMLDOMDocument2_putref_schemas(d, v);
        checkv("cache: putref_schemas", h == S_OK, h);
        VariantInit(&v);
        IXMLDOMDocument2_get_schemas(d, &v);
        check("cache: get_schemas", V_VT(&v) == VT_DISPATCH && ident(V_DISPATCH(&v)) == ident(sc));
        VariantClear(&v);
        check_load("cache: a valid document", d,
                   "<order xmlns=\"urn:shop\"><when>2024-01-01</when><item sku=\"a1\"><price>2</price></item></order>", 0, NULL);
        /* Changed to be invalid: validate says so. */
        n = sel(d, "//*[local-name()='price']");
        if (n) {
            IXMLDOMNode *p = NULL, *gone = NULL;
            IXMLDOMNode_get_parentNode(n, &p);
            if (p) {
                IXMLDOMNode_removeChild(p, n, &gone);
                if (gone)
                    IXMLDOMNode_Release(gone);
                IXMLDOMNode_Release(p);
            }
            IXMLDOMNode_Release(n);
        }
        check_validate("cache: validate after a change", d, 0xC00CE012, "Element content is incomplete according to the DTD/Schema.\r\nExpecting: price.\r\n");
        check_load("cache: an invalid document", d,
                   "<order xmlns=\"urn:shop\"><when>2024-01-01</when><item sku=\"a1\"><qty>2</qty></item></order>", 0xC00CE014,
                   "Element content is invalid according to the DTD/Schema.\r\nExpecting: price.\r\n");
        IXMLDOMSchemaCollection_remove(sc, L"urn:shop");
        IXMLDOMSchemaCollection_get_length(sc, &len);
        check("cache: remove", len == 0);
        VariantInit(&v);
        IXMLDOMDocument2_putref_schemas(d, v);
        IXMLDOMSchemaCollection_Release(sc);
    }

    /* dataType on a plain element: dt:dt. */
    check_load("dt: a document", d, "<n>5</n>", 0, NULL);
    n = sel(d, "/n");
    if (n) {
        h = IXMLDOMNode_put_dataType(n, L"int");
        checkv("dt: put_dataType", h == S_OK, h);
        IXMLDOMNode_Release(n);
    }
    check_typed("dt: nodeTypedValue after put_dataType", d, "/n", VT_I4, 5);
    n = sel(d, "/n");
    check_xml("dt: dt:dt", n, "<n xmlns:dt=\"urn:schemas-microsoft-com:datatypes\" dt:dt=\"int\">5</n>");
    if (n) {
        V_VT(&v) = VT_I4;
        V_I4(&v) = 42;
        h = IXMLDOMNode_put_nodeTypedValue(n, v);
        b = NULL;
        IXMLDOMNode_get_text(n, &b);
        check_str("dt: put_nodeTypedValue", h, b, "42");
        IXMLDOMNode_Release(n);
    }
    check_load("dt: a text", d, "<n>abc</n>", 0, NULL);
    n = sel(d, "/n");
    h = n ? IXMLDOMNode_put_dataType(n, L"int") : S_OK;
    check_err("dt: put_dataType of a bad value", h, "Error parsing 'abc' as int datatype.\r\n");
    if (n)
        IXMLDOMNode_Release(n);
    IXMLDOMDocument2_Release(d);
    DeleteFileA("C:\\ADV32.DTD");
    DeleteFileA("C:\\ADV32P.XML");
    DeleteFileA("C:\\ADV32Q.XML");
    DeleteFileA("C:\\ADV32R.XML");
    DeleteFileA("C:\\ADV32S.XML");
    DeleteFileA("C:\\ADV32O.XML");
}

static void msxml_xslt(void)
{
    IXMLDOMDocument *src, *xsl, *wd, *res = NULL, *bad;
    IXMLDOMNode *n = NULL;
    BSTR b = NULL;
    HRESULT h;
    VARIANT v;
    MemStream ms;

    src = xml_doc("<books><book id='2'><t>B</t><p>20</p></book><book id='1'><t>A &amp; Co</t><p>5</p></book></books>");
    xsl = xml_doc("<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>"
                  "<xsl:output omit-xml-declaration='yes'/>"
                  "<xsl:param name='sep' select='\";\"'/>"
                  "<xsl:template match='/books'><list n='{count(book)}'>"
                  "<xsl:apply-templates select='book'><xsl:sort select='@id' data-type='number'/></xsl:apply-templates>"
                  "</list></xsl:template>"
                  "<xsl:template match='book'><item total='{p * 2}'><xsl:value-of select='t'/></item></xsl:template>"
                  "</xsl:stylesheet>");
    wd = xml_doc("<xsl:stylesheet xmlns:xsl='http://www.w3.org/TR/WD-xsl'>"
                 "<xsl:template match='/'><xsl:apply-templates/></xsl:template>"
                 "<xsl:template match='books'><table><xsl:apply-templates select='book'/></table></xsl:template>"
                 "<xsl:template match='book'><tr><xsl:for-each select='@*'><td><xsl:value-of/></td></xsl:for-each></tr></xsl:template>"
                 "</xsl:stylesheet>");
    check("xslt: documents", src && xsl && wd);
    if (!src || !xsl || !wd)
        return;
    h = IXMLDOMDocument_transformNode(src, (IXMLDOMNode *)xsl, &b);
    check_str("xslt: transformNode", h, b,
        "<list n=\"2\"><item total=\"10\">A &amp; Co</item><item total=\"40\">B</item></list>");
    h = IXMLDOMDocument_transformNode(src, (IXMLDOMNode *)wd, &b);
    check_str("xslt: WD-xsl transformNode", h, b, "<table><tr><td>2</td></tr><tr><td>1</td></tr></table>");
    /* From a node: the node is where it starts. */
    IXMLDOMDocument_selectSingleNode(src, L"/books/book[2]", &n);
    {
        IXMLDOMDocument *x2 = xml_doc("<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>"
                                      "<xsl:output method='text'/><xsl:template match='book'>[<xsl:value-of select='@id'/>]</xsl:template></xsl:stylesheet>");
        h = n && x2 ? IXMLDOMNode_transformNode(n, (IXMLDOMNode *)x2, &b) : E_FAIL;
        check_str("xslt: transformNode of a node", h, b, "[1]");
        if (x2)
            IXMLDOMDocument_Release(x2);
    }
    if (n)
        IXMLDOMNode_Release(n);
    /* Into a document, and into a stream. */
    CoCreateInstance(&clsid_doc30, NULL, CLSCTX_INPROC_SERVER, &IID_IXMLDOMDocument, (void **)&res);
    V_VT(&v) = VT_DISPATCH;
    V_DISPATCH(&v) = (IDispatch *)res;
    h = IXMLDOMDocument_transformNodeToObject(src, (IXMLDOMNode *)xsl, v);
    check("xslt: transformNodeToObject (a document)", h == S_OK);
    check_xml("xslt: the result document", (IXMLDOMNode *)res, "<list n=\"2\"><item total=\"10\">A &amp; Co</item><item total=\"40\">B</item></list>\r\n");
    memset(&ms, 0, sizeof ms);
    ms.s.lpVtbl = &ms_vtbl;
    ms.refs = 1;
    V_VT(&v) = VT_UNKNOWN;
    V_UNKNOWN(&v) = (IUnknown *)&ms.s;
    h = IXMLDOMDocument_transformNodeToObject(src, (IXMLDOMNode *)wd, v);
    check("xslt: transformNodeToObject (a stream)", h == S_OK && ms.len == strlen("<table><tr><td>2</td></tr><tr><td>1</td></tr></table>") && memcmp(ms.buf, "<table><tr><td>2</td></tr><tr><td>1</td></tr></table>", ms.len) == 0);
    free(ms.buf);
    /* Modules: a stylesheet loaded from a file imports and includes
     * others beside it (a directory of its own); apply-imports. */
    {
        static const char *files[][2] = {
            {"ADV32X\\BASE.XSL", "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>"
                                 "<xsl:template match='book'>(<xsl:value-of select='t'/>)</xsl:template></xsl:stylesheet>"},
            {"ADV32X\\INC.XSL", "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>"
                                "<xsl:template name='tail'>.</xsl:template></xsl:stylesheet>"},
            {"ADV32X\\MAIN.XSL", "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>"
                                 "<xsl:import href='BASE.XSL'/><xsl:include href='INC.XSL'/><xsl:output method='text'/>"
                                 "<xsl:template match='/'><xsl:apply-templates select='//book'/><xsl:call-template name='tail'/></xsl:template>"
                                 "<xsl:template match='book'>[<xsl:apply-imports/>]</xsl:template></xsl:stylesheet>"},
            {"ADV32X\\PRICES.XML", "<prices><price id='1'>5</price><price id='2'>7</price></prices>"},
            /* document(): a file beside the stylesheet (a key in it), and
             * the stylesheet itself. */
            {"ADV32X\\DOC.XSL", "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:my='urn:my'>"
                                "<xsl:output method='text'/><my:rate cur='EUR'>2</my:rate>"
                                "<xsl:key name='p' match='price' use='@id'/>"
                                "<xsl:variable name='prices' select=\"document('PRICES.XML')\"/>"
                                "<xsl:template match='/'><xsl:apply-templates select='//book'/><xsl:value-of select=\"document('')/*/my:rate/@cur\"/></xsl:template>"
                                "<xsl:template match='book'><xsl:variable name='id' select='@id'/><xsl:value-of select='t'/>="
                                "<xsl:for-each select='$prices'><xsl:value-of select=\"key('p', $id) * document('')/*/my:rate\"/></xsl:for-each>;</xsl:template>"
                                "</xsl:stylesheet>"},
        };
        static const char *const sheets[] = {"ADV32X\\MAIN.XSL", "ADV32X\\DOC.XSL"};
        static const char *const names[] = {"xslt: xsl:import, xsl:include, apply-imports", "xslt: document()"};
        static const char *const want[] = {"[(B)][(A & Co)].", "B=14;A & Co=10;EUR"};
        IXMLDOMDocument *m = NULL;
        VARIANT_BOOL ok2 = 0;
        int i;
        CreateDirectoryA("ADV32X", NULL);
        for (i = 0; i < 5; i++) {
            HANDLE f = CreateFileA(files[i][0], GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
            DWORD put = 0;
            WriteFile(f, files[i][1], strlen(files[i][1]), &put, NULL);
            CloseHandle(f);
        }
        for (i = 0; i < 2; i++) {
            CoCreateInstance(&clsid_doc30, NULL, CLSCTX_INPROC_SERVER, &IID_IXMLDOMDocument, (void **)&m);
            V_VT(&v) = VT_BSTR;
            V_BSTR(&v) = bs(sheets[i]);
            IXMLDOMDocument_put_async(m, VARIANT_FALSE);
            h = IXMLDOMDocument_load(m, v, &ok2);
            VariantClear(&v);
            check("xslt: load a stylesheet file", h == S_OK && ok2);
            h = IXMLDOMDocument_transformNode(src, (IXMLDOMNode *)m, &b);
            check_str(names[i], h, b, want[i]);
            IXMLDOMDocument_Release(m);
        }
        for (i = 0; i < 5; i++)
            DeleteFileA(files[i][0]);
        RemoveDirectoryA("ADV32X");
    }
    /* msxsl:node-set: a result tree fragment as nodes (a root of its own). */
    {
        IXMLDOMDocument *ns = xml_doc("<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:msxsl='urn:schemas-microsoft-com:xslt'>"
                                      "<xsl:output method='text'/><xsl:variable name='v'><a>1</a><a>2</a><b>x</b></xsl:variable>"
                                      "<xsl:template match='/'><xsl:value-of select='count(msxsl:node-set($v)/a)'/>,<xsl:value-of select='msxsl:node-set($v)/b'/>,"
                                      "<xsl:for-each select='msxsl:node-set($v)/a'><xsl:value-of select='. * 10'/>;</xsl:for-each>"
                                      "<xsl:apply-templates select='msxsl:node-set($v)/b'/>|<xsl:value-of select='count(msxsl:node-set(//book))'/>"
                                      "|<xsl:value-of select=\"function-available('msxsl:node-set')\"/></xsl:template>"
                                      "<xsl:template match='b'>B<xsl:value-of select='name(/*)'/></xsl:template></xsl:stylesheet>");
        h = ns ? IXMLDOMDocument_transformNode(src, (IXMLDOMNode *)ns, &b) : E_FAIL;
        check_str("xslt: msxsl:node-set", h, b, "2,x,10;20;Ba|2|true");
        if (ns)
            IXMLDOMDocument_Release(ns);
    }
    /* A stylesheet that is not one. */
    bad = xml_doc("<notxsl/>");
    h = IXMLDOMDocument_transformNode(src, (IXMLDOMNode *)bad, &b);
    check("xslt: not a stylesheet fails", FAILED(h));
    IXMLDOMDocument_Release(bad);
    IXMLDOMDocument_Release(res);
    IXMLDOMDocument_Release(wd);
    IXMLDOMDocument_Release(xsl);
    IXMLDOMDocument_Release(src);
}

/* "adv32 logon NAME": run by a logon's RunOnce or Active Setup step;
   counts itself in HKCU\Software\Rs2Adv32Logon\NAME. */
static int logon_child(const char *name)
{
    HKEY k;
    DWORD n = 0, sz = sizeof n;
    if (RegCreateKeyExA(HKEY_CURRENT_USER, "Software\\Rs2Adv32Logon", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &k, NULL))
        return 1;
    RegQueryValueExA(k, name, NULL, NULL, (BYTE *)&n, &sz);
    n++;
    RegSetValueExA(k, name, 0, REG_DWORD, (BYTE *)&n, sizeof n);
    RegCloseKey(k);
    return 0;
}

static DWORD logon_count(const char *name)
{
    HKEY k;
    DWORD n = 0, sz = sizeof n;
    if (RegOpenKeyExA(HKEY_CURRENT_USER, "Software\\Rs2Adv32Logon", 0, KEY_READ, &k))
        return 0;
    RegQueryValueExA(k, name, NULL, NULL, (BYTE *)&n, &sz);
    RegCloseKey(k);
    return n;
}

/* A restart or log off does what the next logon would: RunOnce, then
   Active Setup's per-user steps (IE 5's setup registers its DLLs so). */
static int CALLBACK adv32_dpa_cmp(void *a, void *b, LPARAM lp)
{
    (void)lp;
    return (int)(INT_PTR)a - (int)(INT_PTR)b;
}

static void logon(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 32];
    HKEY k;
    DWORD sz;
    char ver[32];
    GetModuleFileNameA(NULL, self, sizeof self);
    if (RegCreateKeyExA(HKEY_LOCAL_MACHINE, "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &k, NULL) == 0) {
        sprintf(cmd, "\"%s\" logon once", self);
        RegSetValueExA(k, "Adv32Once", 0, REG_SZ, (BYTE *)cmd, strlen(cmd) + 1);
        RegCloseKey(k);
    }
    if (RegCreateKeyExA(HKEY_LOCAL_MACHINE, "Software\\Microsoft\\Active Setup\\Installed Components\\{0D2E1A90-0000-4E6F-8A11-ADF32AD32A00}", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &k, NULL) == 0) {
        DWORD one = 1;
        sprintf(cmd, "\"%s\" logon stub", self);
        RegSetValueExA(k, "StubPath", 0, REG_SZ, (BYTE *)cmd, strlen(cmd) + 1);
        RegSetValueExA(k, "Version", 0, REG_SZ, (BYTE *)"1,0,0,0", 8);
        RegSetValueExA(k, "IsInstalled", 0, REG_DWORD, (BYTE *)&one, sizeof one);
        RegCloseKey(k);
    }
    check("ExitWindowsEx(EWX_LOGOFF): the next logon's steps", ExitWindowsEx(EWX_LOGOFF, 0));
    check("logon: the RunOnce command ran once", logon_count("once") == 1);
    check("logon: the Active Setup step ran", logon_count("stub") == 1);
    sz = sizeof ver;
    check("logon: RunOnce's value is gone", RegGetValueA(HKEY_LOCAL_MACHINE, "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce", "Adv32Once", RRF_RT_ANY, NULL, NULL, NULL) != ERROR_SUCCESS);
    check("logon: this user's version of the step", RegGetValueA(HKEY_CURRENT_USER, "Software\\Microsoft\\Active Setup\\Installed Components\\{0D2E1A90-0000-4E6F-8A11-ADF32AD32A00}", "Version", RRF_RT_REG_SZ, NULL, ver, &sz) == ERROR_SUCCESS && strcmp(ver, "1,0,0,0") == 0);
    ExitWindowsEx(EWX_REBOOT, 0);
    check("logon again: neither runs twice", logon_count("once") == 1 && logon_count("stub") == 1);
    check("ExitWindowsEx(EWX_SHUTDOWN): not for a Windows program", !ExitWindowsEx(EWX_SHUTDOWN, 0));
    RegDeleteKeyA(HKEY_LOCAL_MACHINE, "Software\\Microsoft\\Active Setup\\Installed Components\\{0D2E1A90-0000-4E6F-8A11-ADF32AD32A00}");
    RegDeleteKeyA(HKEY_CURRENT_USER, "Software\\Microsoft\\Active Setup\\Installed Components\\{0D2E1A90-0000-4E6F-8A11-ADF32AD32A00}");
}

static void services(void)
{
    SC_HANDLE m = OpenSCManagerA(NULL, NULL, SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
    DWORD needed = 1, count = 1, resume = 1;
    SERVICE_TABLE_ENTRYA table[1] = { { NULL, NULL } };
    check("OpenSCManagerA", m != NULL);
    SetLastError(0);
    checkv("OpenServiceA: ERROR_SERVICE_DOES_NOT_EXIST", OpenServiceA(m, "NoSuchService", SERVICE_QUERY_STATUS) == NULL && GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST, (long)GetLastError());
    check("EnumServicesStatusA: no services", EnumServicesStatusA(m, SERVICE_WIN32, SERVICE_STATE_ALL, NULL, 0, &needed, &count, &resume) && count == 0);
    checkv("StartServiceCtrlDispatcherA outside a service", !StartServiceCtrlDispatcherA(table) && GetLastError() == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, (long)GetLastError());
    check("CloseServiceHandle", CloseServiceHandle(m));
    {
        /* A service of our own: ADV32 itself, run as "adv32 service". */
        char path[MAX_PATH + 16], b[256];
        SC_HANDLE s, m2 = OpenSCManagerA(NULL, NULL, SC_MANAGER_ALL_ACCESS);
        SERVICE_STATUS st;
        QUERY_SERVICE_CONFIGA *qc = (QUERY_SERVICE_CONFIGA *)b;
        ENUM_SERVICE_STATUSA es[8];
        DWORD n, i, found = 0;
        int k;
        GetModuleFileNameA(NULL, path, MAX_PATH);
        strcat(path, " service");
        s = CreateServiceA(m2, "Rs2Adv32", "ADV32's service", SERVICE_ALL_ACCESS, SERVICE_WIN32_OWN_PROCESS, SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL, path, NULL, NULL, NULL, NULL, NULL);
        check("CreateServiceA", s != NULL);
        checkv("CreateServiceA again: ERROR_SERVICE_EXISTS", !CreateServiceA(m2, "Rs2Adv32", NULL, SERVICE_ALL_ACCESS, SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL, path, NULL, NULL, NULL, NULL, NULL) && GetLastError() == ERROR_SERVICE_EXISTS, (long)GetLastError());
        CloseServiceHandle(s);
        s = OpenServiceA(m2, "Rs2Adv32", SERVICE_ALL_ACCESS);
        check("OpenServiceA finds it", s != NULL);
        check("QueryServiceConfigA", QueryServiceConfigA(s, qc, sizeof b, &n) && qc->dwServiceType == SERVICE_WIN32_OWN_PROCESS
            && qc->dwStartType == SERVICE_DEMAND_START && !strcmp(qc->lpBinaryPathName, path) && !strcmp(qc->lpDisplayName, "ADV32's service"));
        check("ChangeServiceConfigA", ChangeServiceConfigA(s, SERVICE_NO_CHANGE, SERVICE_AUTO_START, SERVICE_NO_CHANGE, NULL, NULL, NULL, NULL, NULL, NULL, NULL)
            && QueryServiceConfigA(s, qc, sizeof b, &n) && qc->dwStartType == SERVICE_AUTO_START);
        n = sizeof b;
        check("GetServiceDisplayNameA", GetServiceDisplayNameA(m2, "Rs2Adv32", b, &n) && !strcmp(b, "ADV32's service"));
        n = sizeof b;
        check("GetServiceKeyNameA", GetServiceKeyNameA(m2, "ADV32's service", b, &n) && !strcmp(b, "Rs2Adv32"));
        resume = 0;
        if (EnumServicesStatusA(m2, SERVICE_WIN32, SERVICE_STATE_ALL, es, sizeof es, &needed, &count, &resume))
            for (i = 0; i < count; i++)
                found |= !strcmp(es[i].lpServiceName, "Rs2Adv32") && es[i].ServiceStatus.dwCurrentState == SERVICE_STOPPED;
        check("EnumServicesStatusA lists it, stopped", found);
        check("QueryServiceStatus: stopped", QueryServiceStatus(s, &st) && st.dwCurrentState == SERVICE_STOPPED);
        checkv("ControlService of a stopped service: ERROR_SERVICE_NOT_ACTIVE", !ControlService(s, SERVICE_CONTROL_STOP, &st) && GetLastError() == ERROR_SERVICE_NOT_ACTIVE, (long)GetLastError());
        check("StartServiceA", StartServiceA(s, 0, NULL));
        for (k = 0; k < 100 && QueryServiceStatus(s, &st) && st.dwCurrentState != SERVICE_RUNNING; k++)
            Sleep(100);
        checkv("the service runs (its ServiceMain said so)", st.dwCurrentState == SERVICE_RUNNING && (st.dwControlsAccepted & SERVICE_ACCEPT_STOP), (long)st.dwCurrentState);
        checkv("StartServiceA again: ERROR_SERVICE_ALREADY_RUNNING", !StartServiceA(s, 0, NULL) && GetLastError() == ERROR_SERVICE_ALREADY_RUNNING, (long)GetLastError());
        check("ControlService STOP", ControlService(s, SERVICE_CONTROL_STOP, &st));
        for (k = 0; k < 100 && QueryServiceStatus(s, &st) && st.dwCurrentState != SERVICE_STOPPED; k++)
            Sleep(100);
        checkv("the service stops (its handler got the control)", st.dwCurrentState == SERVICE_STOPPED && st.dwWin32ExitCode == 0, (long)st.dwCurrentState);
        check("DeleteService", DeleteService(s));
        CloseServiceHandle(s);
        check("OpenServiceA after DeleteService fails", OpenServiceA(m2, "Rs2Adv32", SERVICE_QUERY_STATUS) == NULL && GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST);
        CloseServiceHandle(m2);
    }
}

/* "adv32 service": ADV32 as a service, until it is told to stop. */
static SERVICE_STATUS_HANDLE svc_h;
static SERVICE_STATUS svc_st;
static HANDLE svc_stop;

static void WINAPI svc_handler(DWORD c)
{
    if (c == SERVICE_CONTROL_STOP) {
        svc_st.dwCurrentState = SERVICE_STOP_PENDING;
        SetServiceStatus(svc_h, &svc_st);
        SetEvent(svc_stop);
    }
}

static void WINAPI svc_main(DWORD argc, LPSTR *argv)
{
    (void)argc;
    (void)argv;
    svc_stop = CreateEventA(NULL, TRUE, FALSE, NULL);
    svc_h = RegisterServiceCtrlHandlerA("Rs2Adv32", svc_handler);
    svc_st.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    svc_st.dwCurrentState = SERVICE_RUNNING;
    svc_st.dwControlsAccepted = SERVICE_ACCEPT_STOP;
    SetServiceStatus(svc_h, &svc_st);
    WaitForSingleObject(svc_stop, 30000);
    svc_st.dwCurrentState = SERVICE_STOPPED;
    svc_st.dwControlsAccepted = 0;
    SetServiceStatus(svc_h, &svc_st);
}

static int service_child(void)
{
    SERVICE_TABLE_ENTRYA t[2] = { { "Rs2Adv32", svc_main }, { NULL, NULL } };
    return StartServiceCtrlDispatcherA(t) ? 0 : 1;
}

static void cross_process_windows(void)
{
    char self[MAX_PATH], cmd[MAX_PATH + 40];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    WNDCLASSA wc;
    DWORD code = 0;
    HWND h;
    MSG msg;
    int i;
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = xwnd_proc;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "ADV32XWND";
    RegisterClassA(&wc);
    h = CreateWindowA("ADV32XWND", "ADV32 cross-process", WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, NULL, NULL, wc.hInstance, NULL);
    check("CreateWindow(ADV32XWND)", h != NULL);
    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(cmd, sizeof cmd, "\"%s\" xwndchild %lu %lx", self, (unsigned long)GetCurrentProcessId(), (unsigned long)(ULONG_PTR)h);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        check("CreateProcess(xwndchild)", 0);
        DestroyWindow(h);
        return;
    }
    /* The child's SendMessage needs this thread to take it. */
    for (i = 0; i < 2000 && WaitForSingleObject(pi.hProcess, 10) == WAIT_TIMEOUT; i++)
        while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE))
            DispatchMessageA(&msg);
    while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE))
        DispatchMessageA(&msg);
    GetExitCodeProcess(pi.hProcess, &code);
    checkv("FindWindow: another process's window", (code & 0x1001) == 0x1001, (long)code);
    checkv("SendMessage to another process's window: its result", (code & 0x1002) == 0x1002, (long)code);
    checkv("PostMessage to another process's window", (code & 0x1004) == 0x1004 && xwnd_posted == 9, (long)code);
    checkv("GetWindowThreadProcessId: the other process", (code & 0x1008) == 0x1008, (long)code);
    checkv("FindWindow: no window of another title or class", (code & 0x1010) == 0x1010, (long)code);
    checkv("OpenProcess: a running process that is not our child is not signalled", (code & 0x1020) == 0x1020, (long)code);
    checkv("DuplicateHandle into another process: its handle to itself", (code & 0x1040) == 0x1040 && xwnd_child_running, (long)xwnd_child_running);
    checkv("WM_COPYDATA from another process: its data, its result back", (code & 0x1080) == 0x1080 && xwnd_copied, (long)code);
    checkv("An HWND passed to another process as a number", (code & 0x1100) == 0x1100, (long)code);
    check("DuplicateHandle into another process: signalled when it ended", xwnd_child != NULL && WaitForSingleObject(xwnd_child, 5000) == WAIT_OBJECT_0);
    if (xwnd_child != NULL)
        CloseHandle(xwnd_child);
    if (i >= 2000)
        TerminateProcess(pi.hProcess, 1);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    DestroyWindow(h);
}

#include "com/adv32com.c"

/* CABINET's FDI (W32CAB): a stored cabinet of one file, "a.txt", in
   two blocks ("hello " and "world"), taken apart with FDICopy. */
static const unsigned char cab_bytes[] = {
    0x4d, 0x53, 0x43, 0x46, 0x00, 0x00, 0x00, 0x00, 0x5d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x42, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x61, 0x2e, 0x74, 0x78, 0x74, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x06, 0x00, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x20, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x05, 0x00, 0x77, 0x6f, 0x72, 0x6c, 0x64
};
static FNALLOC(cab_alloc) { return HeapAlloc(GetProcessHeap(), 0, cb); }
static FNFREE(cab_free) { HeapFree(GetProcessHeap(), 0, pv); }
static FNOPEN(cab_open)
{
    HANDLE h = CreateFileA(pszFile, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    (void)oflag, (void)pmode;
    return h == INVALID_HANDLE_VALUE ? -1 : (INT_PTR)h;
}
static FNREAD(cab_read) { DWORD n; return ReadFile((HANDLE)hf, pv, cb, &n, NULL) ? n : (UINT)-1; }
static FNWRITE(cab_write) { DWORD n; return WriteFile((HANDLE)hf, pv, cb, &n, NULL) ? n : (UINT)-1; }
static FNCLOSE(cab_close) { return CloseHandle((HANDLE)hf) ? 0 : -1; }
static FNSEEK(cab_seek) { return SetFilePointer((HANDLE)hf, dist, NULL, seektype); }
static int cab_notes[4];
static FNFDINOTIFY(cab_notify)
{
    if (fdint < 4)
        cab_notes[fdint]++;
    if (fdint == fdintCOPY_FILE) {
        HANDLE h;
        if (strcmp(pfdin->psz1, "a.txt") || pfdin->cb != 11)
            return -1;
        h = CreateFileA("C:\\ADV32CAB.TXT", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        return h == INVALID_HANDLE_VALUE ? -1 : (INT_PTR)h;
    }
    if (fdint == fdintCLOSE_FILE_INFO)
        return CloseHandle((HANDLE)pfdin->hf);
    return 0;
}

static void cabinets(void)
{
    typedef HFDI (__cdecl *create_t)(PFNALLOC, PFNFREE, PFNOPEN, PFNREAD, PFNWRITE, PFNCLOSE, PFNSEEK, int, PERF);
    typedef BOOL (__cdecl *is_t)(HFDI, INT_PTR, PFDICABINETINFO);
    typedef BOOL (__cdecl *copy_t)(HFDI, char *, char *, int, PFNFDINOTIFY, PFNFDIDECRYPT, void *);
    typedef BOOL (__cdecl *destroy_t)(HFDI);
    HMODULE m = LoadLibraryA("CABINET.DLL");
    create_t create = m ? (create_t)GetProcAddress(m, "FDICreate") : NULL;
    is_t is = m ? (is_t)GetProcAddress(m, "FDIIsCabinet") : NULL;
    copy_t copy = m ? (copy_t)GetProcAddress(m, "FDICopy") : NULL;
    destroy_t destroy = m ? (destroy_t)GetProcAddress(m, "FDIDestroy") : NULL;
    ERF erf;
    FDICABINETINFO info;
    HFDI fdi;
    HANDLE f;
    DWORD n;
    INT_PTR hf;
    char b[32];
    check("LoadLibrary CABINET.DLL and its FDI calls", create && is && copy && destroy);
    if (!create || !is || !copy || !destroy)
        return;
    f = CreateFileA("C:\\ADV32.CAB", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    WriteFile(f, cab_bytes, sizeof cab_bytes, &n, NULL);
    CloseHandle(f);
    fdi = create(cab_alloc, cab_free, cab_open, cab_read, cab_write, cab_close, cab_seek, cpuUNKNOWN, &erf);
    check("FDICreate", fdi != NULL);
    hf = cab_open("C:\\ADV32.CAB", 0, 0);
    check("FDIIsCabinet", hf != -1 && is(fdi, hf, &info) && info.cFolders == 1 && info.cFiles == 1 && info.cbCabinet == sizeof cab_bytes);
    cab_close(hf);
    hf = cab_open("C:\\ADV32.EXE", 0, 0);
    if (hf == -1)
        hf = cab_open("C:\\RS2\\ADV32.EXE", 0, 0);
    check("FDIIsCabinet of a program is false", hf != -1 && !is(fdi, hf, &info));
    cab_close(hf);
    check("FDICopy", copy(fdi, "ADV32.CAB", "C:\\", 0, cab_notify, NULL, NULL));
    check("FDICopy's notifications", cab_notes[fdintCABINET_INFO] == 1 && cab_notes[fdintCOPY_FILE] == 1 && cab_notes[fdintCLOSE_FILE_INFO] == 1);
    memset(b, 0, sizeof b);
    f = CreateFileA("C:\\ADV32CAB.TXT", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    check("FDICopy wrote the file", ReadFile(f, b, sizeof b, &n, NULL) && n == 11 && !strcmp(b, "hello world"));
    CloseHandle(f);
    check("FDICopy of a missing cabinet fails", !copy(fdi, "NONE.CAB", "C:\\", 0, cab_notify, NULL, NULL) && erf.erfOper == FDIERROR_CABINET_NOT_FOUND);
    check("FDIDestroy", destroy(fdi));
    {
        /* Extract: the SESSION interface ADVPACK's ExtractFiles uses. */
        struct filelist { char *name; struct filelist *next; BOOL extract; };
        struct { INT size; ERF err; struct filelist *list; INT count; INT op; CHAR dest[MAX_PATH]; CHAR cur[MAX_PATH]; CHAR res[MAX_PATH]; struct filelist *filter; } ses;
        typedef HRESULT (WINAPI *extract_t)(void *, LPCSTR);
        extract_t ex = (extract_t)GetProcAddress(m, "Extract");
        check("CABINET's Extract", ex != NULL);
        {
            typedef HRESULT (WINAPI *ver_t)(DLLVERSIONINFO *);
            ver_t ver = (ver_t)GetProcAddress(m, "DllGetVersion");
            DLLVERSIONINFO vi = { sizeof vi };
            check("CABINET's DllGetVersion (ADVPACK needs a build)", ver && ver(&vi) == S_OK && vi.dwMajorVersion >= 5 && vi.dwBuildNumber > 0);
        }
        if (ex) {
            memset(&ses, 0, sizeof ses);
            ses.op = 1; /* EXTRACT_FILLFILELIST */
            check("Extract lists the files", ex(&ses, "C:\\ADV32.CAB") == S_OK && ses.count == 1 && ses.list
                && !strcmp(ses.list->name, "a.txt") && ses.size == 11);
            ses.op = 2; /* EXTRACT_EXTRACTFILES */
            strcpy(ses.dest, "C:\\CABOUT\\SUB");
            memset(b, 0, sizeof b);
            check("Extract writes them under Destination", ex(&ses, "C:\\ADV32.CAB") == S_OK);
            f = CreateFileA("C:\\CABOUT\\SUB\\a.txt", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
            check("... the file's data", ReadFile(f, b, sizeof b, &n, NULL) && n == 11 && !strcmp(b, "hello world"));
            CloseHandle(f);
            DeleteFileA("C:\\CABOUT\\SUB\\a.txt");
            RemoveDirectoryA("C:\\CABOUT\\SUB");
            RemoveDirectoryA("C:\\CABOUT");
            check("Extract of a missing cabinet fails", ex(&ses, "C:\\NONE.CAB") != S_OK);
        }
    }
    DeleteFileA("C:\\ADV32.CAB");
    DeleteFileA("C:\\ADV32CAB.TXT");
}

/* The registry as 64- and 32-bit programs see it (REGISTRY's view.rs). */
#define VIEW_KEY "SOFTWARE\\rs2views"
#define VIEW_CLASS "CLSID\\{5D0B8A11-1C6E-4B0C-9E7A-7A2B6C1D9E01}"

static LONG view_put(HKEY root, const char *key, REGSAM sam, const char *text)
{
    HKEY k;
    LONG e = RegCreateKeyExA(root, key, 0, NULL, 0, KEY_ALL_ACCESS | sam, NULL, &k, NULL);
    if (e == ERROR_SUCCESS) {
        e = RegSetValueExA(k, NULL, 0, REG_SZ, (const BYTE *)text, (DWORD)strlen(text) + 1);
        RegCloseKey(k);
    }
    return e;
}

/* The key's text; "-" if there is no such key. */
static const char *view_get(HKEY root, const char *key, REGSAM sam)
{
    static char b[4][260];
    static int at;
    char *r = b[at++ & 3];
    DWORD n = 260;
    HKEY k;
    strcpy(r, "-");
    if (RegOpenKeyExA(root, key, 0, KEY_READ | sam, &k) == ERROR_SUCCESS) {
        *r = 0;
        if (RegQueryValueExA(k, NULL, NULL, NULL, (BYTE *)r, &n) != ERROR_SUCCESS)
            strcpy(r, "?");
        RegCloseKey(k);
    }
    return r;
}

static void view_is(const char *what, const char *want, const char *got)
{
    char m[400];
    snprintf(m, sizeof m, "%s: %s, not %s", what, got, want);
    check(m, strcmp(want, got) == 0);
}

/* The other width's program, asked by registry_views: a bit for each key
 * that is not as it must be. */
static int view_child(void)
{
    const char *mine = sizeof(void *) == 8 ? "wide" : "narrow";
    int bad = 0;
    if (strcmp(view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, 0), mine)) bad |= 1;
    if (strcmp(view_get(HKEY_CLASSES_ROOT, VIEW_CLASS, 0), mine)) bad |= 2;
    if (strcmp(view_get(HKEY_CLASSES_ROOT, "rs2views.Test", 0), "both")) bad |= 4;
    return bad;
}

static void registry_views(void)
{
    char dir[MAX_PATH] = "";
    UINT n;
#ifdef _WIN64
    HKEY k, k2;
    char name[260];
    DWORD i, size, code = 99;
    int classes = 0, own = 0, other = 0;
    STARTUPINFOA si = {sizeof si};
    PROCESS_INFORMATION pi;
    char line[] = "ADV32.EXE viewchild";
    LONG e;

    checkv("a key of 64-bit programs", view_put(HKEY_LOCAL_MACHINE, VIEW_KEY, 0, "wide") == 0, GetLastError());
    view_is("which 32-bit ones have not", "-", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_32KEY));
    checkv("one of 32-bit programs", view_put(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_32KEY, "narrow") == 0, GetLastError());
    view_is("no flag", "wide", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, 0));
    view_is("KEY_WOW64_64KEY", "wide", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_64KEY));
    view_is("KEY_WOW64_32KEY", "narrow", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_32KEY));
    view_is("Wow6432Node", "narrow", view_get(HKEY_LOCAL_MACHINE, "Software\\Wow6432Node\\RS2VIEWS", 0));
    view_put(HKEY_LOCAL_MACHINE, "SOFTWARE\\rs2narrow", KEY_WOW64_32KEY, "narrow");

    /* From an open key. */
    e = RegOpenKeyExA(HKEY_LOCAL_MACHINE, "SOFTWARE", 0, KEY_READ, &k);
    checkv("HKLM\\SOFTWARE", e == 0, e);
    view_is("below HKLM\\SOFTWARE", "wide", view_get(k, "rs2views", 0));
    view_is("below HKLM\\SOFTWARE, Wow6432Node", "narrow", view_get(k, "Wow6432Node\\rs2views", 0));
    for (i = 0; size = sizeof name, RegEnumKeyExA(k, i, name, &size, NULL, NULL, NULL, NULL) == 0; i++) {
        classes |= !_stricmp(name, "Classes");
        own |= !_stricmp(name, "rs2views");
        other |= !_stricmp(name, "rs2narrow");
    }
    check("HKLM\\SOFTWARE lists its own keys and the shared ones", classes && own && !other);
    RegCloseKey(k);
    e = RegOpenKeyExA(HKEY_LOCAL_MACHINE, "SOFTWARE", 0, KEY_READ | KEY_WOW64_32KEY, &k);
    checkv("HKLM\\SOFTWARE of 32-bit programs", e == 0, e);
    view_is("below it", "narrow", view_get(k, "rs2views", 0));
    RegCloseKey(k);

    /* Classes: CLSID and Interface for each, the others for all. */
    view_put(HKEY_CLASSES_ROOT, VIEW_CLASS, 0, "wide");
    view_put(HKEY_CLASSES_ROOT, VIEW_CLASS, KEY_WOW64_32KEY, "narrow");
    view_put(HKEY_CLASSES_ROOT, "rs2views.Test", 0, "both");
    view_is("a class", "wide", view_get(HKEY_CLASSES_ROOT, VIEW_CLASS, 0));
    view_is("the class by HKLM", "wide", view_get(HKEY_LOCAL_MACHINE, "SOFTWARE\\Classes\\" VIEW_CLASS, 0));
    view_is("the class of 32-bit programs", "narrow", view_get(HKEY_CLASSES_ROOT, "Wow6432Node\\" VIEW_CLASS, 0));
    view_is("a program's name", "both", view_get(HKEY_CLASSES_ROOT, "rs2views.Test", KEY_WOW64_32KEY));
    e = RegOpenKeyExA(HKEY_CLASSES_ROOT, "CLSID", 0, KEY_ALL_ACCESS, &k);
    e = e ? e : RegOpenKeyExA(k, strchr(VIEW_CLASS, '{'), 0, KEY_READ, &k2);
    checkv("a class below CLSID", e == 0, e);
    RegCloseKey(k2);
    RegCloseKey(k);
    view_is("MSXML's class", "msxml3.dll", view_get(HKEY_CLASSES_ROOT, "CLSID\\{2933BF90-7B36-11D2-B20E-00C04F983E60}\\InprocServer32", 0));

    /* Windows' own settings. */
    size = sizeof name;
    e = RegGetValueA(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion", "ProgramFilesDir", RRF_RT_REG_SZ, NULL, name, &size);
    checkv("ProgramFilesDir", e == 0, e);
    size = sizeof name;
    e = RegGetValueA(HKEY_LOCAL_MACHINE, VIEW_KEY, NULL, RRF_RT_REG_SZ | 0x20000, NULL, name, &size);
    view_is("RegGetValue with RRF_SUBKEY_WOW6432KEY", "narrow", e == 0 ? name : "-");

    /* What a 32-bit program finds. */
    if (CreateProcessA(NULL, line, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        WaitForSingleObject(pi.hProcess, 30000);
        GetExitCodeProcess(pi.hProcess, &code);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
    checkv("the 32-bit program finds its own keys", code == 0, code);

    /* Deleting. */
    e = RegDeleteKeyExA(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_32KEY, 0);
    checkv("RegDeleteKeyExA with KEY_WOW64_32KEY", e == 0, e);
    view_is("the 32-bit programs' is gone", "-", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_32KEY));
    view_is("the 64-bit programs' is there", "wide", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, 0));
    e = RegDeleteKeyA(HKEY_LOCAL_MACHINE, VIEW_KEY);
    checkv("RegDeleteKeyA", e == 0, e);
    e = RegDeleteKeyExW(HKEY_LOCAL_MACHINE, L"SOFTWARE\\rs2narrow", KEY_WOW64_32KEY, 0);
    checkv("RegDeleteKeyExW with KEY_WOW64_32KEY", e == 0, e);
    RegDeleteKeyA(HKEY_CLASSES_ROOT, VIEW_CLASS);
    RegDeleteKeyExA(HKEY_CLASSES_ROOT, VIEW_CLASS, KEY_WOW64_32KEY, 0);
    view_is("the class is gone", "-", view_get(HKEY_CLASSES_ROOT, "Wow6432Node\\" VIEW_CLASS, 0));
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "rs2views.Test");

    n = GetSystemDirectoryA(dir, sizeof dir);
    check("GetSystemDirectory", n > 9 && !_stricmp(dir + n - 9, "\\SYSTEM64"));
    n = GetSystemWow64DirectoryA(dir, sizeof dir);
    check("GetSystemWow64Directory", n > 9 && !_stricmp(dir + n - 9, "\\SYSTEM32"));
#else
    /* A 32-bit Windows, for 32-bit programs: the flags say nothing. */
    checkv("KEY_WOW64_64KEY", view_put(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_64KEY, "x") == 0, GetLastError());
    view_is("no flag", "x", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, 0));
    view_is("KEY_WOW64_32KEY", "x", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_32KEY));
    checkv("RegDeleteKeyExA", RegDeleteKeyExA(HKEY_LOCAL_MACHINE, VIEW_KEY, KEY_WOW64_64KEY, 0) == 0, GetLastError());
    view_is("deleted", "-", view_get(HKEY_LOCAL_MACHINE, VIEW_KEY, 0));
    n = GetSystemDirectoryA(dir, sizeof dir);
    check("GetSystemDirectory", n > 9 && !_stricmp(dir + n - 9, "\\SYSTEM32"));
    check("no GetSystemWow64Directory", GetSystemWow64DirectoryA(dir, sizeof dir) == 0);
#endif
}

/* The 16-bit file calls (OpenFile, _lopen...) and wsprintf's %#x, as
   InstallShield's setup.exe uses them (Delphi 7's CD). */
static void old_files(void)
{
    char b[32];
    OFSTRUCT of;
    HFILE f;
    LONG n;
    wsprintfA(b, "%#04x", 0x409);
    check("wsprintfA %#04x", !strcmp(b, "0x0409"));
    wsprintfA(b, "%#x|%#X|%5x", 0x1f, 0x1f, 0x1f);
    check("wsprintfA %#x %#X %5x", !strcmp(b, "0x1f|0X1F|   1f"));
    f = OpenFile("C:\\ADV32OF.TMP", &of, OF_CREATE | OF_WRITE);
    check("OpenFile OF_CREATE", f != HFILE_ERROR && of.nErrCode == 0 && !lstrcmpiA(of.szPathName, "C:\\ADV32OF.TMP"));
    check("_lwrite", _lwrite(f, "hello rs2", 9) == 9);
    check("_lclose", _lclose(f) == 0);
    check("OpenFile OF_EXIST", OpenFile("C:\\ADV32OF.TMP", &of, OF_EXIST) != HFILE_ERROR);
    f = _lopen("C:\\ADV32OF.TMP", OF_READ);
    n = f == HFILE_ERROR ? -1 : _llseek(f, 6, 0);
    check("_lopen, _llseek", n == 6);
    memset(b, 0, sizeof b);
    check("_lread", _lread(f, b, sizeof b) == 3 && !strcmp(b, "rs2"));
    _lclose(f);
    check("OpenFile OF_DELETE", OpenFile("C:\\ADV32OF.TMP", &of, OF_DELETE) != HFILE_ERROR);
    check("OpenFile of a missing file fails", OpenFile("C:\\ADV32OF.TMP", &of, OF_READ) == HFILE_ERROR && of.nErrCode == ERROR_FILE_NOT_FOUND);
}

/* What installers use: SHELL32's ShellLink class (a .lnk written and
   read back) and SETUPAPI's file queues (InterBase's setup on Delphi 7's
   CD). */
static UINT setup_notes[8];
static UINT CALLBACK setup_cb(PVOID ctx, UINT note, UINT_PTR p1, UINT_PTR p2)
{
    (void)ctx; (void)p1; (void)p2;
    if (note == 0x1) setup_notes[0]++;      /* SPFILENOTIFY_STARTQUEUE */
    if (note == 0x3) setup_notes[1]++;      /* SPFILENOTIFY_STARTSUBQUEUE */
    if (note == 0xb) setup_notes[2]++;      /* SPFILENOTIFY_STARTCOPY */
    if (note == 0xc) setup_notes[3]++;      /* SPFILENOTIFY_ENDCOPY */
    return note == 0xc ? 0 : 1;             /* NO_ERROR; else go on, FILEOP_DOIT */
}

static void installers(void)
{
    typedef HANDLE (WINAPI *open_t)(void);
    typedef BOOL (WINAPI *queue_t)(HANDLE, PCSTR, PCSTR, PCSTR, PCSTR, PCSTR, PCSTR, PCSTR, DWORD);
    typedef BOOL (WINAPI *commit_t)(HWND, HANDLE, PVOID, PVOID);
    typedef BOOL (WINAPI *close_t)(HANDLE);
    IShellLinkA *sl = NULL;
    IPersistFile *pf = NULL;
    char b[MAX_PATH];
    HANDLE f, q;
    DWORD n;
    HMODULE m;
    CoInitialize(NULL);
    check("CoCreateInstance CLSID_ShellLink", SUCCEEDED(CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkA, (void **)&sl)) && sl);
    if (sl) {
        IShellLinkA_SetPath(sl, "C:\\RS2\\ADV32.EXE");
        IShellLinkA_SetArguments(sl, "child 1");
        IShellLinkA_SetDescription(sl, "ADV32's link");
        IShellLinkA_SetWorkingDirectory(sl, "C:\\");
        check("IShellLinkA to IPersistFile", SUCCEEDED(IShellLinkA_QueryInterface(sl, &IID_IPersistFile, (void **)&pf)) && pf);
        check("IPersistFile::Save", pf && SUCCEEDED(IPersistFile_Save(pf, L"C:\\ADV32.LNK", TRUE)));
        if (pf) IPersistFile_Release(pf);
        IShellLinkA_Release(sl);
        sl = NULL;
        pf = NULL;
    }
    f = CreateFileA("C:\\ADV32.LNK", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    check("the .lnk starts with its header", f != INVALID_HANDLE_VALUE && ReadFile(f, b, 20, &n, NULL) && n == 20 && b[0] == 0x4c && b[4] == 0x01 && b[5] == 0x14);
    CloseHandle(f);
    if (SUCCEEDED(CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IPersistFile, (void **)&pf)) && pf) {
        check("IPersistFile::Load", SUCCEEDED(IPersistFile_Load(pf, L"C:\\ADV32.LNK", 0)));
        if (SUCCEEDED(IPersistFile_QueryInterface(pf, &IID_IShellLinkA, (void **)&sl)) && sl) {
            b[0] = 0;
            check("IShellLinkA::GetPath after Load", SUCCEEDED(IShellLinkA_GetPath(sl, b, sizeof b, NULL, 0)) && !lstrcmpiA(b, "C:\\RS2\\ADV32.EXE"));
            b[0] = 0;
            check("IShellLinkA::GetArguments after Load", SUCCEEDED(IShellLinkA_GetArguments(sl, b, sizeof b)) && !strcmp(b, "child 1"));
            b[0] = 0;
            check("IShellLinkA::GetDescription after Load", SUCCEEDED(IShellLinkA_GetDescription(sl, b, sizeof b)) && !strcmp(b, "ADV32's link"));
            IShellLinkA_Release(sl);
        }
        IPersistFile_Release(pf);
    }
    DeleteFileA("C:\\ADV32.LNK");

    m = LoadLibraryA("SETUPAPI.DLL");
    {
        open_t open = m ? (open_t)GetProcAddress(m, "SetupOpenFileQueue") : NULL;
        queue_t queue = m ? (queue_t)GetProcAddress(m, "SetupQueueCopyA") : NULL;
        commit_t commit = m ? (commit_t)GetProcAddress(m, "SetupCommitFileQueueA") : NULL;
        close_t close = m ? (close_t)GetProcAddress(m, "SetupCloseFileQueue") : NULL;
        check("LoadLibrary SETUPAPI.DLL and its queue calls", open && queue && commit && close);
        if (!open || !queue || !commit || !close)
            return;
        f = CreateFileA("C:\\ADV32SQ.TMP", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        WriteFile(f, "queued", 6, &n, NULL);
        CloseHandle(f);
        q = open();
        check("SetupOpenFileQueue", q != INVALID_HANDLE_VALUE && q != NULL);
        check("SetupQueueCopyA", queue(q, "C:\\", NULL, "ADV32SQ.TMP", NULL, NULL, "C:\\ADV32SQ", "ADV32SQ.OUT", 0));
        check("SetupCommitFileQueueA", commit(NULL, q, (PVOID)setup_cb, NULL));
        check("SetupCommitFileQueueA's notifications", setup_notes[0] == 1 && setup_notes[1] >= 1 && setup_notes[2] == 1 && setup_notes[3] == 1);
        memset(b, 0, sizeof b);
        f = CreateFileA("C:\\ADV32SQ\\ADV32SQ.OUT", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
        check("the queued copy made its folder and file", ReadFile(f, b, sizeof b, &n, NULL) && n == 6 && !strcmp(b, "queued"));
        CloseHandle(f);
        check("SetupCloseFileQueue", close(q));
        DeleteFileA("C:\\ADV32SQ\\ADV32SQ.OUT");
        RemoveDirectoryA("C:\\ADV32SQ");
        DeleteFileA("C:\\ADV32SQ.TMP");
    }
    {
        /* SetupInstallFromInfSection's files and INI files, as ADVPACK
           runs IE 5's component INFs: CopyFiles from the INF's own
           folder (a disk path and a subfolder), DelFiles, UpdateInis. */
        typedef HINF (WINAPI *openinf_t)(PCSTR, PCSTR, DWORD, PUINT);
        typedef BOOL (WINAPI *inst_t)(HWND, HINF, PCSTR, UINT, HKEY, PCSTR, UINT, PVOID, PVOID, PVOID, PVOID);
        typedef void (WINAPI *closeinf_t)(HINF);
        openinf_t openinf = (openinf_t)GetProcAddress(m, "SetupOpenInfFileA");
        inst_t inst = (inst_t)GetProcAddress(m, "SetupInstallFromInfSectionA");
        closeinf_t closeinf = (closeinf_t)GetProcAddress(m, "SetupCloseInfFile");
        static const char inf[] =
            "[Version]\r\nSignature=\"$CHICAGO$\"\r\n"
            "[Go]\r\nCopyFiles=Two.Files\r\nDelFiles=Gone.Files\r\nUpdateInis=Ini.Up\r\n"
            "[DestinationDirs]\r\nTwo.Files=24,ADV32INF\\OUT\r\nGone.Files=24,ADV32INF\\OUT\r\n"
            "[SourceDisksNames]\r\n1=\"disk\",,0,DISK\r\n"
            "[SourceDisksFiles]\r\nONE.TXT=1\r\nTWO.TXT=1,SUB\r\n"
            "[Two.Files]\r\nONE.TXT\r\nRENAMED.TXT,TWO.TXT,,32\r\n"
            "[Gone.Files]\r\nOLD.TXT\r\n"
            "[Ini.Up]\r\nC:\\ADV32INF\\T.INI,Sec,,\"Key=Value\"\r\n";
        HINF hi;
        char w[16];
        CreateDirectoryA("C:\\ADV32INF", NULL);
        CreateDirectoryA("C:\\ADV32INF\\DISK", NULL);
        CreateDirectoryA("C:\\ADV32INF\\DISK\\SUB", NULL);
        CreateDirectoryA("C:\\ADV32INF\\OUT", NULL);
        f = CreateFileA("C:\\ADV32INF\\T.INF", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        WriteFile(f, inf, sizeof inf - 1, &n, NULL);
        CloseHandle(f);
        f = CreateFileA("C:\\ADV32INF\\DISK\\ONE.TXT", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        WriteFile(f, "one", 3, &n, NULL);
        CloseHandle(f);
        f = CreateFileA("C:\\ADV32INF\\DISK\\SUB\\TWO.TXT", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        WriteFile(f, "two", 3, &n, NULL);
        CloseHandle(f);
        f = CreateFileA("C:\\ADV32INF\\OUT\\OLD.TXT", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        CloseHandle(f);
        hi = openinf ? openinf("C:\\ADV32INF\\T.INF", NULL, INF_STYLE_WIN4, NULL) : INVALID_HANDLE_VALUE;
        check("SetupOpenInfFileA", hi != INVALID_HANDLE_VALUE);
        check("SetupInstallFromInfSection: files and INI files", inst && inst(NULL, hi, "Go", SPINST_FILES | SPINST_INIFILES, NULL, NULL, SP_COPY_NEWER, NULL, NULL, NULL, NULL));
        memset(b, 0, sizeof b);
        f = CreateFileA("C:\\ADV32INF\\OUT\\ONE.TXT", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
        check("... CopyFiles from the disk's path", ReadFile(f, b, sizeof b, &n, NULL) && n == 3 && !strcmp(b, "one"));
        CloseHandle(f);
        memset(b, 0, sizeof b);
        f = CreateFileA("C:\\ADV32INF\\OUT\\RENAMED.TXT", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
        check("... from its subfolder, under another name", ReadFile(f, b, sizeof b, &n, NULL) && n == 3 && !strcmp(b, "two"));
        CloseHandle(f);
        check("... DelFiles", GetFileAttributesA("C:\\ADV32INF\\OUT\\OLD.TXT") == INVALID_FILE_ATTRIBUTES);
        w[0] = 0;
        GetPrivateProfileStringA("Sec", "Key", "", w, sizeof w, "C:\\ADV32INF\\T.INI");
        check("... UpdateInis", !strcmp(w, "Value"));
        if (closeinf && hi != INVALID_HANDLE_VALUE)
            closeinf(hi);
        {
            /* Outlook's outlbar.inf: a shortcut line without "=" is its
               own key, field 0 as well as 1. */
            typedef BOOL (WINAPI *first_t)(HINF, PCSTR, PCSTR, INFCONTEXT *);
            typedef BOOL (WINAPI *next_t)(INFCONTEXT *, INFCONTEXT *);
            typedef BOOL (WINAPI *field_t)(INFCONTEXT *, DWORD, PSTR, DWORD, PDWORD);
            typedef BOOL (WINAPI *int_t)(INFCONTEXT *, DWORD, INT *);
            first_t first = (first_t)GetProcAddress(m, "SetupFindFirstLineA");
            next_t next = (next_t)GetProcAddress(m, "SetupFindNextLine");
            field_t field = (field_t)GetProcAddress(m, "SetupGetStringFieldA");
            int_t intf = (int_t)GetProcAddress(m, "SetupGetIntField");
            static const char bar[] =
                "[Version]\r\nSignature=\"$CHICAGO$\"\r\n"
                "[Group]\r\nName=%GRP%\r\nShortcuts=Group.Shortcuts\r\n"
                "[Group.Shortcuts]\r\nTodaysOutlook\r\nInbox=1,0\r\n"
                "[Strings]\r\nGRP=\"Outlook Shortcuts\"\r\n";
            INFCONTEXT c;
            char k[32], v[32];
            int i1 = -1, i2 = -1;
            f = CreateFileA("C:\\ADV32INF\\BAR.INF", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
            WriteFile(f, bar, sizeof bar - 1, &n, NULL);
            CloseHandle(f);
            hi = openinf ? openinf("C:\\ADV32INF\\BAR.INF", NULL, INF_STYLE_WIN4, NULL) : INVALID_HANDLE_VALUE;
            k[0] = v[0] = 0;
            check("SetupGetStringField: a [Strings] name", first && field && first(hi, "Group", "Name", &c)
                && field(&c, 1, v, sizeof v, NULL) && !strcmp(v, "Outlook Shortcuts"));
            k[0] = v[0] = 0;
            check("SetupGetStringField 0 of a line without \"=\": its field", first && field && first(hi, "Group.Shortcuts", NULL, &c)
                && field(&c, 0, k, sizeof k, NULL) && !strcmp(k, "TodaysOutlook") && field(&c, 1, v, sizeof v, NULL) && !strcmp(v, "TodaysOutlook"));
            k[0] = 0;
            check("... and the next line's key and int fields", next && intf && next(&c, &c) && field(&c, 0, k, sizeof k, NULL)
                && !strcmp(k, "Inbox") && intf(&c, 1, &i1) && intf(&c, 2, &i2) && i1 == 1 && i2 == 0);
            if (closeinf && hi != INVALID_HANDLE_VALUE)
                closeinf(hi);
            DeleteFileA("C:\\ADV32INF\\BAR.INF");
        }
        DeleteFileA("C:\\ADV32INF\\OUT\\ONE.TXT");
        DeleteFileA("C:\\ADV32INF\\OUT\\RENAMED.TXT");
        DeleteFileA("C:\\ADV32INF\\DISK\\SUB\\TWO.TXT");
        DeleteFileA("C:\\ADV32INF\\DISK\\ONE.TXT");
        DeleteFileA("C:\\ADV32INF\\T.INF");
        DeleteFileA("C:\\ADV32INF\\T.INI");
        RemoveDirectoryA("C:\\ADV32INF\\OUT");
        RemoveDirectoryA("C:\\ADV32INF\\DISK\\SUB");
        RemoveDirectoryA("C:\\ADV32INF\\DISK");
        RemoveDirectoryA("C:\\ADV32INF");
    }
}

/* ---- URLMON: URL monikers and downloads of local files ---- */

static int bsc_start, bsc_data, bsc_stop, bsc_cachefile;
static DWORD bsc_size;
static HRESULT bsc_result = 1;

static HRESULT STDMETHODCALLTYPE bsc_qi(IBindStatusCallback *t, REFIID iid, void **o)
{
    if (IsEqualIID(iid, &IID_IUnknown) || IsEqualIID(iid, &IID_IBindStatusCallback)) {
        *o = t;
        return S_OK;
    }
    *o = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE bsc_ref(IBindStatusCallback *t) { (void)t; return 2; }
static HRESULT STDMETHODCALLTYPE bsc_start_(IBindStatusCallback *t, DWORD r, IBinding *b) { (void)t; (void)r; bsc_start += b != NULL; return S_OK; }
static HRESULT STDMETHODCALLTYPE bsc_prio(IBindStatusCallback *t, LONG *p) { (void)t; *p = 0; return S_OK; }
static HRESULT STDMETHODCALLTYPE bsc_low(IBindStatusCallback *t, DWORD r) { (void)t; (void)r; return S_OK; }
static HRESULT STDMETHODCALLTYPE bsc_progress(IBindStatusCallback *t, ULONG p, ULONG m, ULONG code, LPCWSTR text)
{
    (void)t; (void)p; (void)m;
    if (code == BINDSTATUS_CACHEFILENAMEAVAILABLE && text && wcsstr(text, L"URLTEST.TXT"))
        bsc_cachefile++;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE bsc_stop_(IBindStatusCallback *t, HRESULT hr, LPCWSTR e) { (void)t; (void)e; bsc_stop++; bsc_result = hr; return S_OK; }
static HRESULT STDMETHODCALLTYPE bsc_info(IBindStatusCallback *t, DWORD *f, BINDINFO *bi) { (void)t; (void)bi; *f = BINDF_ASYNCHRONOUS; return S_OK; }
static HRESULT STDMETHODCALLTYPE bsc_data_(IBindStatusCallback *t, DWORD f, DWORD n, FORMATETC *fmt, STGMEDIUM *m)
{
    (void)t; (void)fmt;
    if ((f & BSCF_LASTDATANOTIFICATION) && m && m->tymed == TYMED_ISTREAM && m->pstm) {
        bsc_data++;
        bsc_size = n;
    }
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE bsc_obj(IBindStatusCallback *t, REFIID i, IUnknown *u) { (void)t; (void)i; (void)u; return S_OK; }
static IBindStatusCallbackVtbl bsc_vtbl = { bsc_qi, bsc_ref, bsc_ref, bsc_start_, bsc_prio, bsc_low, bsc_progress, bsc_stop_, bsc_info, bsc_data_, bsc_obj };
static IBindStatusCallback bsc = { &bsc_vtbl };

static void urlmon(void)
{
    char path[MAX_PATH], url[MAX_PATH + 16], got[MAX_PATH];
    WCHAR wurl[MAX_PATH + 16];
    IStream *st = NULL;
    IMoniker *mk = NULL;
    IBindCtx *bc = NULL;
    DWORD n = 0;
    char buf[16];
    HANDLE f;
    GetTempPathA(sizeof path, path);
    strcat(path, "URLTEST.TXT");
    f = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    WriteFile(f, "hello, url", 10, &n, NULL);
    CloseHandle(f);
    snprintf(url, sizeof url, "file://%s", path);
    MultiByteToWideChar(CP_ACP, 0, url, -1, wurl, MAX_PATH + 16);
    check("URLDownloadToCacheFileA: a file is its own cache file", URLDownloadToCacheFileA(NULL, url, got, sizeof got, 0, NULL) == S_OK
        && _stricmp(got, path) == 0);
    check("URLOpenBlockingStreamA reads the file", URLOpenBlockingStreamA(NULL, url, &st, 0, NULL) == S_OK && st
        && st->lpVtbl->Read(st, buf, sizeof buf, &n) == S_OK && n == 10 && memcmp(buf, "hello, url", 10) == 0);
    if (st)
        st->lpVtbl->Release(st);
    st = NULL;
    check("CreateURLMoniker", CreateURLMoniker(NULL, wurl, &mk) == S_OK && mk);
    check("CreateAsyncBindCtx", CreateAsyncBindCtx(0, &bsc, NULL, &bc) == S_OK && bc);
    if (mk && bc) {
        HRESULT hr = mk->lpVtbl->BindToStorage(mk, bc, NULL, &IID_IStream, (void **)&st);
        checkv("BindToStorage (asynchronous): MK_S_ASYNCHRONOUS", hr == MK_S_ASYNCHRONOUS, hr);
        check("... OnStartBinding, OnDataAvailable, OnStopBinding(S_OK)", bsc_start == 1 && bsc_data == 1 && bsc_size == 10
            && bsc_stop == 1 && bsc_result == S_OK);
        check("... BINDSTATUS_CACHEFILENAMEAVAILABLE names the file", bsc_cachefile == 1);
        check("RevokeBindStatusCallback", RevokeBindStatusCallback(bc, &bsc) == S_OK);
        if (st)
            st->lpVtbl->Release(st);
        st = NULL;
        hr = mk->lpVtbl->BindToStorage(mk, bc, NULL, &IID_IStream, (void **)&st);
        check("BindToStorage with no callback: the stream", hr == S_OK && st && st->lpVtbl->Read(st, buf, 5, &n) == S_OK && n == 5);
        if (st)
            st->lpVtbl->Release(st);
    }
    if (bc)
        bc->lpVtbl->Release(bc);
    if (mk)
        mk->lpVtbl->Release(mk);
    {
        IMoniker *rel = NULL;
        LPOLESTR name = NULL;
        check("CreateURLMoniker relative to another", mk && CreateURLMoniker(NULL, L"file://C:/A/B/one.cab", &mk) == S_OK
            && CreateURLMoniker(mk, L"two.cab", &rel) == S_OK && rel->lpVtbl->GetDisplayName(rel, NULL, NULL, &name) == S_OK
            && wcscmp(name, L"file://C:/A/B/two.cab") == 0);
        if (name)
            CoTaskMemFree(name);
        if (rel)
            rel->lpVtbl->Release(rel);
        if (mk)
            mk->lpVtbl->Release(mk);
    }
    DeleteFileA(path);
}

/* ---- The W functions Office 2000's SQLSTR.DLL looks up (it stops
   without one), and what was added for them ---- */

static const struct { const char *dll, *name; } sqlstr_w[] = {
    { "advapi32.dll", "AbortSystemShutdownW" },
    { "advapi32.dll", "AccessCheckAndAuditAlarmW" },
    { "advapi32.dll", "BackupEventLogW" },
    { "advapi32.dll", "ChangeServiceConfigW" },
    { "advapi32.dll", "ClearEventLogW" },
    { "advapi32.dll", "CreateProcessAsUserW" },
    { "advapi32.dll", "CreateServiceW" },
    { "advapi32.dll", "EnumDependentServicesW" },
    { "advapi32.dll", "EnumServicesStatusW" },
    { "advapi32.dll", "GetFileSecurityW" },
    { "advapi32.dll", "GetServiceDisplayNameW" },
    { "advapi32.dll", "GetServiceKeyNameW" },
    { "advapi32.dll", "InitiateSystemShutdownW" },
    { "advapi32.dll", "LogonUserW" },
    { "advapi32.dll", "LookupAccountNameW" },
    { "advapi32.dll", "LookupAccountSidW" },
    { "advapi32.dll", "LookupPrivilegeDisplayNameW" },
    { "advapi32.dll", "LookupPrivilegeNameW" },
    { "advapi32.dll", "LookupPrivilegeValueW" },
    { "advapi32.dll", "ObjectCloseAuditAlarmW" },
    { "advapi32.dll", "ObjectDeleteAuditAlarmW" },
    { "advapi32.dll", "ObjectOpenAuditAlarmW" },
    { "advapi32.dll", "ObjectPrivilegeAuditAlarmW" },
    { "advapi32.dll", "OpenBackupEventLogW" },
    { "advapi32.dll", "OpenEventLogW" },
    { "advapi32.dll", "OpenSCManagerW" },
    { "advapi32.dll", "OpenServiceW" },
    { "advapi32.dll", "PrivilegedServiceAuditAlarmW" },
    { "advapi32.dll", "QueryServiceConfigW" },
    { "advapi32.dll", "QueryServiceLockStatusW" },
    { "advapi32.dll", "ReadEventLogW" },
    { "advapi32.dll", "RegConnectRegistryW" },
    { "advapi32.dll", "RegCreateKeyExW" },
    { "advapi32.dll", "RegCreateKeyW" },
    { "advapi32.dll", "RegDeleteKeyW" },
    { "advapi32.dll", "RegDeleteValueW" },
    { "advapi32.dll", "RegEnumKeyExW" },
    { "advapi32.dll", "RegEnumKeyW" },
    { "advapi32.dll", "RegEnumValueW" },
    { "advapi32.dll", "RegLoadKeyW" },
    { "advapi32.dll", "RegOpenKeyExW" },
    { "advapi32.dll", "RegOpenKeyW" },
    { "advapi32.dll", "RegQueryInfoKeyW" },
    { "advapi32.dll", "RegQueryValueExW" },
    { "advapi32.dll", "RegQueryValueW" },
    { "advapi32.dll", "RegReplaceKeyW" },
    { "advapi32.dll", "RegRestoreKeyW" },
    { "advapi32.dll", "RegSaveKeyW" },
    { "advapi32.dll", "RegSetValueExW" },
    { "advapi32.dll", "RegSetValueW" },
    { "advapi32.dll", "RegUnLoadKeyW" },
    { "advapi32.dll", "RegisterEventSourceW" },
    { "advapi32.dll", "RegisterServiceCtrlHandlerW" },
    { "advapi32.dll", "ReportEventW" },
    { "advapi32.dll", "SetFileSecurityW" },
    { "advapi32.dll", "StartServiceCtrlDispatcherW" },
    { "advapi32.dll", "StartServiceW" },
    { "comctl32.dll", "CreatePropertySheetPageW" },
    { "comctl32.dll", "PropertySheetW" },
    { "comdlg32.dll", "ChooseColorW" },
    { "comdlg32.dll", "ChooseFontW" },
    { "comdlg32.dll", "PageSetupDlgW" },
    { "comdlg32.dll", "PrintDlgW" },
    { "gdi32.dll", "AddFontResourceW" },
    { "gdi32.dll", "CopyEnhMetaFileW" },
    { "gdi32.dll", "CopyMetaFileW" },
    { "gdi32.dll", "CreateColorSpaceW" },
    { "gdi32.dll", "CreateDCW" },
    { "gdi32.dll", "CreateEnhMetaFileW" },
    { "gdi32.dll", "CreateICW" },
    { "gdi32.dll", "CreateMetaFileW" },
    { "gdi32.dll", "CreateScalableFontResourceW" },
    { "gdi32.dll", "EnumFontFamiliesExW" },
    { "gdi32.dll", "EnumFontFamiliesW" },
    { "gdi32.dll", "EnumFontsW" },
    { "gdi32.dll", "EnumICMProfilesW" },
    { "gdi32.dll", "GetCharABCWidthsFloatW" },
    { "gdi32.dll", "GetCharABCWidthsW" },
    { "gdi32.dll", "GetCharWidth32W" },
    { "gdi32.dll", "GetCharWidthFloatW" },
    { "gdi32.dll", "GetCharWidthW" },
    { "gdi32.dll", "GetCharacterPlacementW" },
    { "gdi32.dll", "GetEnhMetaFileDescriptionW" },
    { "gdi32.dll", "GetEnhMetaFileW" },
    { "gdi32.dll", "GetGlyphOutlineW" },
    { "gdi32.dll", "GetICMProfileW" },
    { "gdi32.dll", "GetKerningPairsW" },
    { "gdi32.dll", "GetLogColorSpaceW" },
    { "gdi32.dll", "GetMetaFileW" },
    { "gdi32.dll", "GetOutlineTextMetricsW" },
    { "gdi32.dll", "GetTextExtentExPointW" },
    { "gdi32.dll", "GetTextFaceW" },
    { "gdi32.dll", "PolyTextOutW" },
    { "gdi32.dll", "RemoveFontResourceW" },
    { "gdi32.dll", "ResetDCW" },
    { "gdi32.dll", "SetICMProfileW" },
    { "kernel32.dll", "AddAtomW" },
    { "kernel32.dll", "BeginUpdateResourceW" },
    { "kernel32.dll", "BuildCommDCBAndTimeoutsW" },
    { "kernel32.dll", "BuildCommDCBW" },
    { "kernel32.dll", "CallNamedPipeW" },
    { "kernel32.dll", "CommConfigDialogW" },
    { "kernel32.dll", "CompareStringW" },
    { "kernel32.dll", "CopyFileExW" },
    { "kernel32.dll", "CopyFileW" },
    { "kernel32.dll", "CreateDirectoryExW" },
    { "kernel32.dll", "CreateDirectoryW" },
    { "kernel32.dll", "CreateEventW" },
    { "kernel32.dll", "CreateFileMappingW" },
    { "kernel32.dll", "CreateMailslotW" },
    { "kernel32.dll", "CreateMutexW" },
    { "kernel32.dll", "CreateNamedPipeW" },
    { "kernel32.dll", "CreateProcessW" },
    { "kernel32.dll", "CreateSemaphoreW" },
    { "kernel32.dll", "CreateWaitableTimerW" },
    { "kernel32.dll", "DefineDosDeviceW" },
    { "kernel32.dll", "EndUpdateResourceW" },
    { "kernel32.dll", "EnumResourceLanguagesW" },
    { "kernel32.dll", "EnumResourceNamesW" },
    { "kernel32.dll", "EnumResourceTypesW" },
    { "kernel32.dll", "ExpandEnvironmentStringsW" },
    { "kernel32.dll", "FatalAppExitW" },
    { "kernel32.dll", "FindAtomW" },
    { "kernel32.dll", "FindFirstChangeNotificationW" },
    { "kernel32.dll", "FindFirstFileW" },
    { "kernel32.dll", "FindNextFileW" },
    { "kernel32.dll", "FindResourceExW" },
    { "kernel32.dll", "GetAtomNameW" },
    { "kernel32.dll", "GetBinaryTypeW" },
    { "kernel32.dll", "GetCommandLineW" },
    { "kernel32.dll", "GetCompressedFileSizeW" },
    { "kernel32.dll", "GetCurrentDirectoryW" },
    { "kernel32.dll", "GetDateFormatW" },
    { "kernel32.dll", "GetDefaultCommConfigW" },
    { "kernel32.dll", "GetDiskFreeSpaceExW" },
    { "kernel32.dll", "GetDiskFreeSpaceW" },
    { "kernel32.dll", "GetDriveTypeW" },
    { "kernel32.dll", "GetEnvironmentVariableW" },
    { "kernel32.dll", "GetFileAttributesExW" },
    { "kernel32.dll", "GetFileAttributesW" },
    { "kernel32.dll", "GetFullPathNameW" },
    { "kernel32.dll", "GetLocaleInfoW" },
    { "kernel32.dll", "GetLogicalDriveStringsW" },
    { "kernel32.dll", "GetModuleHandleW" },
    { "kernel32.dll", "GetNamedPipeHandleStateW" },
    { "kernel32.dll", "GetPrivateProfileIntW" },
    { "kernel32.dll", "GetPrivateProfileSectionNamesW" },
    { "kernel32.dll", "GetPrivateProfileSectionW" },
    { "kernel32.dll", "GetPrivateProfileStringW" },
    { "kernel32.dll", "GetPrivateProfileStructW" },
    { "kernel32.dll", "GetProfileIntW" },
    { "kernel32.dll", "GetProfileSectionW" },
    { "kernel32.dll", "GetProfileStringW" },
    { "kernel32.dll", "GetShortPathNameW" },
    { "kernel32.dll", "GetSystemDirectoryW" },
    { "kernel32.dll", "GetTempFileNameW" },
    { "kernel32.dll", "GetTempPathW" },
    { "kernel32.dll", "GetTimeFormatW" },
    { "kernel32.dll", "GetVersionExW" },
    { "kernel32.dll", "GetVolumeInformationW" },
    { "kernel32.dll", "GetWindowsDirectoryW" },
    { "kernel32.dll", "GlobalAddAtomW" },
    { "kernel32.dll", "GlobalFindAtomW" },
    { "kernel32.dll", "GlobalGetAtomNameW" },
    { "kernel32.dll", "IsBadStringPtrW" },
    { "kernel32.dll", "LoadLibraryExW" },
    { "kernel32.dll", "LoadLibraryW" },
    { "kernel32.dll", "MoveFileExW" },
    { "kernel32.dll", "OpenEventW" },
    { "kernel32.dll", "OpenFileMappingW" },
    { "kernel32.dll", "OpenMutexW" },
    { "kernel32.dll", "OpenSemaphoreW" },
    { "kernel32.dll", "OpenWaitableTimerW" },
    { "kernel32.dll", "OutputDebugStringW" },
    { "kernel32.dll", "QueryDosDeviceW" },
    { "kernel32.dll", "ReadConsoleInputW" },
    { "kernel32.dll", "RemoveDirectoryW" },
    { "kernel32.dll", "SearchPathW" },
    { "kernel32.dll", "SetComputerNameW" },
    { "kernel32.dll", "SetCurrentDirectoryW" },
    { "kernel32.dll", "SetDefaultCommConfigW" },
    { "kernel32.dll", "SetEnvironmentVariableW" },
    { "kernel32.dll", "SetFileAttributesW" },
    { "kernel32.dll", "SetVolumeLabelW" },
    { "kernel32.dll", "UpdateResourceW" },
    { "kernel32.dll", "WaitNamedPipeW" },
    { "kernel32.dll", "WriteConsoleInputW" },
    { "kernel32.dll", "WritePrivateProfileSectionW" },
    { "kernel32.dll", "WritePrivateProfileStringW" },
    { "kernel32.dll", "WritePrivateProfileStructW" },
    { "kernel32.dll", "WriteProfileSectionW" },
    { "kernel32.dll", "WriteProfileStringW" },
    { "shell32.dll", "DragQueryFileW" },
    { "shell32.dll", "ExtractAssociatedIconW" },
    { "shell32.dll", "ExtractIconExW" },
    { "shell32.dll", "ExtractIconW" },
    { "shell32.dll", "FindExecutableW" },
    { "shell32.dll", "SHBrowseForFolderW" },
    { "shell32.dll", "SHFileOperationW" },
    { "shell32.dll", "SHGetFileInfoW" },
    { "shell32.dll", "SHGetPathFromIDListW" },
    { "shell32.dll", "ShellAboutW" },
    { "shell32.dll", "ShellExecuteExW" },
    { "shell32.dll", "ShellExecuteW" },
    { "user32.dll", "AppendMenuW" },
    { "user32.dll", "BroadcastSystemMessageW" },
    { "user32.dll", "CallMsgFilterW" },
    { "user32.dll", "ChangeDisplaySettingsW" },
    { "user32.dll", "ChangeMenuW" },
    { "user32.dll", "CharLowerBuffW" },
    { "user32.dll", "CharToOemBuffW" },
    { "user32.dll", "CharToOemW" },
    { "user32.dll", "CharUpperBuffW" },
    { "user32.dll", "CopyAcceleratorTableW" },
    { "user32.dll", "CreateAcceleratorTableW" },
    { "user32.dll", "CreateDesktopW" },
    { "user32.dll", "CreateDialogParamW" },
    { "user32.dll", "CreateMDIWindowW" },
    { "user32.dll", "CreateWindowStationW" },
    { "user32.dll", "DefDlgProcW" },
    { "user32.dll", "DefFrameProcW" },
    { "user32.dll", "DefMDIChildProcW" },
    { "user32.dll", "DialogBoxIndirectParamW" },
    { "user32.dll", "DialogBoxParamW" },
    { "user32.dll", "DispatchMessageW" },
    { "user32.dll", "DlgDirListComboBoxW" },
    { "user32.dll", "DlgDirListW" },
    { "user32.dll", "DlgDirSelectComboBoxExW" },
    { "user32.dll", "DlgDirSelectExW" },
    { "user32.dll", "DrawStateW" },
    { "user32.dll", "DrawTextExW" },
    { "user32.dll", "EnumDesktopsW" },
    { "user32.dll", "EnumDisplaySettingsW" },
    { "user32.dll", "EnumPropsExW" },
    { "user32.dll", "EnumPropsW" },
    { "user32.dll", "EnumWindowStationsW" },
    { "user32.dll", "FindWindowExW" },
    { "user32.dll", "FindWindowW" },
    { "user32.dll", "GetClassInfoExW" },
    { "user32.dll", "GetClassLongW" },
    { "user32.dll", "GetClassNameW" },
    { "user32.dll", "GetClipboardFormatNameW" },
    { "user32.dll", "GetKeyNameTextW" },
    { "user32.dll", "GetKeyboardLayoutNameW" },
    { "user32.dll", "GetMenuItemInfoW" },
    { "user32.dll", "GetMenuStringW" },
    { "user32.dll", "GetMessageW" },
    { "user32.dll", "GetTabbedTextExtentW" },
    { "user32.dll", "GetUserObjectInformationW" },
    { "user32.dll", "GrayStringW" },
    { "user32.dll", "InsertMenuItemW" },
    { "user32.dll", "InsertMenuW" },
    { "user32.dll", "IsCharAlphaNumericW" },
    { "user32.dll", "IsCharAlphaW" },
    { "user32.dll", "IsCharLowerW" },
    { "user32.dll", "IsCharUpperW" },
    { "user32.dll", "LoadAcceleratorsW" },
    { "user32.dll", "LoadCursorFromFileW" },
    { "user32.dll", "LoadImageW" },
    { "user32.dll", "LoadKeyboardLayoutW" },
    { "user32.dll", "LoadMenuIndirectW" },
    { "user32.dll", "MapVirtualKeyExW" },
    { "user32.dll", "MapVirtualKeyW" },
    { "user32.dll", "MessageBoxExW" },
    { "user32.dll", "MessageBoxIndirectW" },
    { "user32.dll", "MessageBoxW" },
    { "user32.dll", "ModifyMenuW" },
    { "user32.dll", "OemToCharBuffW" },
    { "user32.dll", "OemToCharW" },
    { "user32.dll", "OpenDesktopW" },
    { "user32.dll", "OpenWindowStationW" },
    { "user32.dll", "PostThreadMessageW" },
    { "user32.dll", "RegisterClassExW" },
    { "user32.dll", "RegisterClassW" },
    { "user32.dll", "RegisterClipboardFormatW" },
    { "user32.dll", "RegisterWindowMessageW" },
    { "user32.dll", "SendMessageCallbackW" },
    { "user32.dll", "SendMessageTimeoutW" },
    { "user32.dll", "SendNotifyMessageW" },
    { "user32.dll", "SetClassLongW" },
    { "user32.dll", "SetMenuItemInfoW" },
    { "user32.dll", "SetUserObjectInformationW" },
    { "user32.dll", "SetWindowsHookExW" },
    { "user32.dll", "SetWindowsHookW" },
    { "user32.dll", "SystemParametersInfoW" },
    { "user32.dll", "TabbedTextOutW" },
    { "user32.dll", "UnregisterClassW" },
    { "user32.dll", "VkKeyScanExW" },
    { "user32.dll", "VkKeyScanW" },
    { "version.dll", "GetFileVersionInfoSizeW" }
};

static DWORD WINAPI pipe_server(LPVOID p)
{
    HANDLE h = (HANDLE)p;
    char buf[16];
    DWORD n = 0;
    if (ConnectNamedPipe(h, NULL) || GetLastError() == ERROR_PIPE_CONNECTED) {
        if (ReadFile(h, buf, sizeof buf, &n, NULL) && n == 4 && memcmp(buf, "ping", 4) == 0)
            WriteFile(h, "pong!", 5, &n, NULL);
        FlushFileBuffers(h);
        DisconnectNamedPipe(h);
    }
    return 0;
}

/* NTDLL's security calls and SHELL32's ordinals, as IE 5's Task
   Scheduler (MSTask.dll) imports them. */
static void mstask_imports(void)
{
    {
        /* RPCRT4's UUIDs (MAPI names a profile with UuidCreate). */
        UUID u1, u2, nil;
        RPC_CSTR t = NULL;
        RPC_STATUS st = 1;
        check("UuidCreate", UuidCreate(&u1) == RPC_S_OK && UuidCreate(&u2) == RPC_S_OK && memcmp(&u1, &u2, sizeof u1) != 0 && (u1.Data3 >> 12) == 4);
        check("UuidToStringA: lower case, no braces", UuidToStringA(&u1, &t) == RPC_S_OK && t && strlen((char *)t) == 36 && t[8] == '-' && !strpbrk((char *)t, "ABCDEF{"));
        check("UuidFromStringA round trip", t && UuidFromStringA(t, &u2) == RPC_S_OK && UuidEqual(&u1, &u2, &st) && st == RPC_S_OK);
        check("RpcStringFreeA", RpcStringFreeA(&t) == RPC_S_OK && t == NULL);
        check("UuidFromStringA: a bad one", UuidFromStringA((RPC_CSTR)"not-a-uuid", &u2) == RPC_S_INVALID_STRING_UUID);
        check("UuidCreateNil and UuidIsNil", UuidCreateNil(&nil) == RPC_S_OK && UuidIsNil(&nil, &st) && !UuidIsNil(&u1, &st));
        check("UuidCompare", UuidCompare(&u1, &u1, &st) == 0 && UuidCompare(&nil, &u1, &st) == -1 && UuidCompare(&u1, NULL, &st) == 1);
    }
    {
        /* MAPI32 without a mail client: W32STUB's, whose numbers are not MAPI's. */
        HMODULE mapi = LoadLibraryA("MAPI32.DLL");
        check("LoadLibrary MAPI32 without one installed: the stubs", mapi != NULL);
        check("GetProcAddress MAPI32 by name: a stub", mapi && GetProcAddress(mapi, "MAPILogon") != NULL);
        check("GetProcAddress MAPI32 by number: none", mapi && GetProcAddress(mapi, MAKEINTRESOURCEA(11)) == NULL);
    }
    {
        /* SHLWAPI's unnamed exports, by number (Outlook Express's INETCOMM). */
        typedef LANGID (WINAPI *uilang_t)(void);
        typedef BOOL (WINAPI *stex_t)(LCID, DWORD, LPCWSTR, int, LPWORD);
        HMODULE shl = LoadLibraryA("SHLWAPI.DLL");
        uilang_t uilang = shl ? (uilang_t)GetProcAddress(shl, MAKEINTRESOURCEA(376)) : NULL;
        stex_t stex = shl ? (stex_t)GetProcAddress(shl, MAKEINTRESOURCEA(88)) : NULL;
        WORD ct[2] = {0, 0};
        check("SHLWAPI #376 MLGetUILanguage", uilang && uilang() == GetUserDefaultUILanguage());
        check("SHLWAPI #88 GetStringTypeExWrapW", stex && stex(LOCALE_USER_DEFAULT, CT_CTYPE1, L"a1", 2, ct) && (ct[0] & C1_LOWER) && (ct[1] & C1_DIGIT));
    }
    {
        /* COMCTL32's flat helpers by number (Outlook Express's MSOE). */
        typedef void (WINAPI *gecr_t)(HWND, RECT *, const INT *);
        HMODULE cc = LoadLibraryA("COMCTL32.DLL");
        gecr_t gecr = cc ? (gecr_t)GetProcAddress(cc, MAKEINTRESOURCEA(4)) : NULL;
        check("COMCTL32 #13 #14 #15 MakeDragList, LBItemFromPt, DrawInsert",
              cc && GetProcAddress(cc, MAKEINTRESOURCEA(13)) && GetProcAddress(cc, MAKEINTRESOURCEA(14)) && GetProcAddress(cc, MAKEINTRESOURCEA(15)));
        WNDCLASSA gc = {0};
        gc.lpfnWndProc = DefWindowProcA;
        gc.hInstance = GetModuleHandleA(NULL);
        gc.lpszClassName = "Adv32Gecr";
        RegisterClassA(&gc);
        HWND top = CreateWindowExA(0, "Adv32Gecr", "", WS_POPUP | WS_VISIBLE, 0, 0, 200, 100, NULL, NULL, GetModuleHandleA(NULL), NULL);
        HWND bar = CreateWindowExA(0, "STATIC", "", WS_CHILD | WS_VISIBLE, 0, 0, 200, 20, top, (HMENU)77, GetModuleHandleA(NULL), NULL);
        INT info[] = {1, 0, 1, 77, 0, 0};
        RECT r = {0};
        if (gecr)
            gecr(top, &r, info);
        check("COMCTL32 #4 GetEffectiveClientRect less a visible bar", gecr && bar && r.top == 20 && r.bottom == 100 && r.left == 0 && r.right == 200);
        DestroyWindow(top);
    }
    {
        /* COMCTL32's dynamic arrays by number (IE 5's IERNONCE, GRPCONV). */
        typedef void *(WINAPI *dpac_t)(int);
        typedef int (WINAPI *dpai_t)(void *, int, void *);
        typedef void *(WINAPI *dpag_t)(void *, int);
        typedef BOOL (WINAPI *dpas_t)(void *, int (CALLBACK *)(void *, void *, LPARAM), LPARAM);
        typedef int (WINAPI *dpaf_t)(void *, void *, int, int (CALLBACK *)(void *, void *, LPARAM), LPARAM, UINT);
        typedef void *(WINAPI *dpad_t)(void *, int);
        typedef BOOL (WINAPI *dpax_t)(void *);
        typedef void *(WINAPI *dsac_t)(int, int);
        typedef int (WINAPI *dsai_t)(void *, int, void *);
        typedef void *(WINAPI *dsag_t)(void *, int);
        typedef BOOL (WINAPI *strset_t)(LPSTR *, LPCSTR);
        HMODULE cc = LoadLibraryA("COMCTL32.DLL");
        dpac_t create = (dpac_t)GetProcAddress(cc, MAKEINTRESOURCEA(328));
        dpai_t insert = (dpai_t)GetProcAddress(cc, MAKEINTRESOURCEA(334));
        dpag_t get = (dpag_t)GetProcAddress(cc, MAKEINTRESOURCEA(332));
        dpas_t sort = (dpas_t)GetProcAddress(cc, MAKEINTRESOURCEA(338));
        dpaf_t search = (dpaf_t)GetProcAddress(cc, MAKEINTRESOURCEA(339));
        dpad_t del = (dpad_t)GetProcAddress(cc, MAKEINTRESOURCEA(336));
        dpax_t destroy = (dpax_t)GetProcAddress(cc, MAKEINTRESOURCEA(329));
        dsac_t dsa_create = (dsac_t)GetProcAddress(cc, MAKEINTRESOURCEA(320));
        dsai_t dsa_insert = (dsai_t)GetProcAddress(cc, MAKEINTRESOURCEA(324));
        dsag_t dsa_ptr = (dsag_t)GetProcAddress(cc, MAKEINTRESOURCEA(323));
        strset_t strset = (strset_t)GetProcAddress(cc, MAKEINTRESOURCEA(234));
        typedef HRESULT (WINAPI *dllinst_t)(BOOL, LPCWSTR);
        typedef HRESULT (WINAPI *dllreg_t)(void);
        dllinst_t dllinst = (dllinst_t)GetProcAddress(cc, "DllInstall");
        HMODULE sh = LoadLibraryA("SHELL32.DLL");
        dllreg_t shreg = sh ? (dllreg_t)GetProcAddress(sh, "DllRegisterServer") : NULL;
        check("COMCTL32 DllInstall and SHELL32 DllRegisterServer: done (IE 5's IERNONCE)", dllinst && dllinst(TRUE, L"i") == S_OK && shreg && shreg() == S_OK);
        check("COMCTL32 DPA and DSA by number", create && insert && get && sort && search && del && destroy && dsa_create && dsa_insert && dsa_ptr && strset);
        if (create && insert && get && sort && search && del && destroy) {
            void *d = create(4);
            int k;
            for (k = 0; k < 20; k++)
                insert(d, 1000, (void *)(INT_PTR)((k * 7) % 20));
            check("DPA_InsertPtr past the end appends; the count is the header's first field", *(int *)d == 20 && get(d, 1) == (void *)7);
            sort(d, adv32_dpa_cmp, 0);
            check("DPA_Sort", get(d, 0) == (void *)0 && get(d, 19) == (void *)19 && get(d, 20) == NULL);
            check("DPA_Search sorted, and where an absent one would go", search(d, (void *)13, 0, adv32_dpa_cmp, 0, 1) == 13 && search(d, (void *)50, 0, adv32_dpa_cmp, 0, 1 | 2) == 20);
            check("DPA_DeletePtr", del(d, 0) == (void *)0 && *(int *)d == 19 && get(d, 0) == (void *)1);
            check("DPA_Destroy", destroy(d));
        }
        if (dsa_create && dsa_insert && dsa_ptr && strset) {
            void *a = dsa_create(sizeof(POINT), 2);
            POINT p1 = {1, 2}, p2 = {3, 4};
            LPSTR str = NULL;
            dsa_insert(a, 0, &p1);
            dsa_insert(a, 0, &p2);
            check("DSA_InsertItem copies items", *(int *)a == 2 && ((POINT *)dsa_ptr(a, 0))->x == 3 && ((POINT *)dsa_ptr(a, 1))->y == 2);
            check("Str_SetPtrA", strset(&str, "abc") && str && strcmp(str, "abc") == 0 && strset(&str, NULL) && str == NULL);
        }
    }
    typedef LONG (WINAPI *sd_t)(PSECURITY_DESCRIPTOR, ULONG);
    typedef LONG (WINAPI *acl_t)(PACL, ULONG, ULONG);
    typedef LONG (WINAPI *ace_t)(PACL, ULONG, ULONG, PSID);
    typedef LONG (WINAPI *dacl_t)(PSECURITY_DESCRIPTOR, BOOLEAN, PACL, BOOLEAN);
    typedef ULONG (WINAPI *len_t)(PSID);
    typedef LONG (WINAPI *tok_t)(HANDLE, ACCESS_MASK, PHANDLE);
    typedef LONG (WINAPI *thtok_t)(HANDLE, ACCESS_MASK, BOOLEAN, PHANDLE);
    typedef LONG (WINAPI *close_t)(HANDLE);
    typedef ULONG (WINAPI *st_t)(LONG);
    typedef LONG (WINAPI *ac_t)(PSECURITY_DESCRIPTOR, HANDLE, ACCESS_MASK, PGENERIC_MAPPING, PPRIVILEGE_SET, PULONG, PACCESS_MASK, PLONG);
    typedef ULONG (WINAPI *reg_t)(HWND, int, LONG, UINT, int, void *);
    typedef BOOL (WINAPI *dereg_t)(ULONG);
    typedef void *(WINAPI *alloc_t)(SIZE_T);
    typedef void (WINAPI *free_t)(void *);
    typedef UINT (WINAPI *merge_t)(HMENU, HMENU, UINT, UINT, UINT, ULONG);
    HMODULE nt = GetModuleHandleA("ntdll.dll"), sh = LoadLibraryA("SHELL32.DLL");
    sd_t csd = (sd_t)GetProcAddress(nt, "RtlCreateSecurityDescriptor");
    acl_t cacl = (acl_t)GetProcAddress(nt, "RtlCreateAcl");
    ace_t ace = (ace_t)GetProcAddress(nt, "RtlAddAccessAllowedAce");
    dacl_t dacl = (dacl_t)GetProcAddress(nt, "RtlSetDaclSecurityDescriptor");
    len_t len = (len_t)GetProcAddress(nt, "RtlLengthSid");
    tok_t ptok = (tok_t)GetProcAddress(nt, "NtOpenProcessToken");
    thtok_t ttok = (thtok_t)GetProcAddress(nt, "NtOpenThreadToken");
    close_t ntclose = (close_t)GetProcAddress(nt, "NtClose");
    st_t st = (st_t)GetProcAddress(nt, "RtlNtStatusToDosError");
    ac_t ac = (ac_t)GetProcAddress(nt, "NtAccessCheck");
    SECURITY_DESCRIPTOR sd;
    BYTE aclbuf[128];
    SID_IDENTIFIER_AUTHORITY world = { SECURITY_WORLD_SID_AUTHORITY };
    PSID everyone = NULL;
    HANDLE t = NULL;
    GENERIC_MAPPING map = { 1, 2, 4, 7 };
    ACCESS_MASK granted = 0;
    LONG status = -1;
    check("NTDLL's security calls", csd && cacl && ace && dacl && len && ptok && ttok && ntclose && st && ac
        && GetProcAddress(nt, "RtlSetOwnerSecurityDescriptor") && GetProcAddress(nt, "RtlSetGroupSecurityDescriptor"));
    if (!csd || !cacl || !ace || !dacl || !len || !ptok || !ttok || !ntclose || !st || !ac)
        return;
    AllocateAndInitializeSid(&world, 1, SECURITY_WORLD_RID, 0, 0, 0, 0, 0, 0, 0, &everyone);
    check("RtlCreateSecurityDescriptor, RtlCreateAcl, RtlAddAccessAllowedAce, RtlSetDacl...",
        csd(&sd, SECURITY_DESCRIPTOR_REVISION) == 0 && cacl((PACL)aclbuf, sizeof aclbuf, ACL_REVISION) == 0
        && ace((PACL)aclbuf, ACL_REVISION, GENERIC_ALL, everyone) == 0 && dacl(&sd, TRUE, (PACL)aclbuf, FALSE) == 0);
    check("RtlLengthSid", len(everyone) == 12);
    check("NtOpenProcessToken, NtClose", ptok(GetCurrentProcess(), TOKEN_QUERY, &t) == 0 && t && ntclose(t) == 0);
    check("NtOpenThreadToken: STATUS_NO_TOKEN", ttok(GetCurrentThread(), TOKEN_QUERY, TRUE, &t) == (LONG)0xC000007C);
    check("NtAccessCheck grants, generic rights mapped", ac(&sd, t, GENERIC_READ | GENERIC_WRITE, &map, NULL, NULL, &granted, &status) == 0 && status == 0 && granted == 3);
    check("RtlNtStatusToDosError", st(0) == 0 && st((LONG)0xC0000022) == ERROR_ACCESS_DENIED && st((LONG)0xC0000034) == ERROR_FILE_NOT_FOUND && st((LONG)0xC000007C) == ERROR_NO_TOKEN);
    FreeSid(everyone);
    {
        /* What MAPI (Outlook 2000's omint.dll) asks before it starts. */
        IStream *stm = NULL;
        HRESULT got = 0;
        LARGE_INTEGER zero = {{0, 0}};
        check("CoBuildVersion: 23.700", CoBuildVersion() == ((23 << 16) | 700));
        check("AreFileApisANSI", AreFileApisANSI());
        check("IsBadHugeReadPtr", !IsBadHugeReadPtr(&got, sizeof got) && IsBadHugeReadPtr(NULL, 4));
        if (SUCCEEDED(CreateStreamOnHGlobal(NULL, TRUE, &stm))) {
            check("CoMarshalHresult, CoUnmarshalHresult", CoMarshalHresult(stm, E_ACCESSDENIED) == S_OK
                && SUCCEEDED(IStream_Seek(stm, zero, STREAM_SEEK_SET, NULL)) && CoUnmarshalHresult(stm, &got) == S_OK && got == E_ACCESSDENIED);
            IStream_Release(stm);
        }
    }
    {
        reg_t reg = (reg_t)GetProcAddress(sh, MAKEINTRESOURCEA(2));
        dereg_t dereg = (dereg_t)GetProcAddress(sh, MAKEINTRESOURCEA(4));
        alloc_t sha = (alloc_t)GetProcAddress(sh, MAKEINTRESOURCEA(196));
        free_t shf = (free_t)GetProcAddress(sh, MAKEINTRESOURCEA(195));
        merge_t merge = (merge_t)GetProcAddress(sh, MAKEINTRESOURCEA(67));
        ULONG id;
        void *p;
        HMENU a = CreatePopupMenu(), b = CreatePopupMenu();
        check("SHELL32 ordinals 2, 4, 15, 28, 67, 73, 174, 195, 196", reg && dereg && sha && shf && merge && GetProcAddress(sh, MAKEINTRESOURCEA(15))
            && GetProcAddress(sh, MAKEINTRESOURCEA(28)) && GetProcAddress(sh, MAKEINTRESOURCEA(73)) && GetProcAddress(sh, MAKEINTRESOURCEA(174)));
        if (reg && dereg && sha && shf && merge) {
            id = reg(NULL, 1, -1, WM_USER, 0, NULL);
            check("SHChangeNotifyRegister and Deregister", id != 0 && dereg(id));
            p = sha(16);
            check("SHAlloc", p != NULL);
            shf(p);
            AppendMenuA(a, MF_STRING, 1, "One");
            AppendMenuA(b, MF_STRING, 5, "Five");
            AppendMenuA(b, MF_STRING, 6, "Six");
            check("Shell_MergeMenus moves the ids up", merge(a, b, (UINT)-1, 100, 200, 0) == 107 && GetMenuItemCount(a) == 3 && GetMenuItemID(a, 2) == 106);
        }
        DestroyMenu(a);
        DestroyMenu(b);
    }
}

static void sqlstr_functions(void)
{
    int i, missing = 0;
    char b[200];
    for (i = 0; i < (int)(sizeof sqlstr_w / sizeof sqlstr_w[0]); i++) {
        HMODULE m = LoadLibraryA(sqlstr_w[i].dll);
        if (!m || !GetProcAddress(m, sqlstr_w[i].name)) {
            if (missing++ < 5) {
                snprintf(b, sizeof b, "  missing: %s.%s", sqlstr_w[i].dll, sqlstr_w[i].name);
                say(b);
            }
        }
    }
    snprintf(b, sizeof b, "GetProcAddress finds SQLSTR's %d W functions", (int)(sizeof sqlstr_w / sizeof sqlstr_w[0]));
    check(b, missing == 0);

    {
        HANDLE h = CreateNamedPipeA("\\\\.\\pipe\\rs2test", PIPE_ACCESS_DUPLEX, PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
            1, 512, 512, 0, NULL);
        char out[16] = "";
        DWORD n = 0, state = 0, cur = 0;
        HANDLE t;
        check("CreateNamedPipe", h != INVALID_HANDLE_VALUE);
        check("GetNamedPipeHandleState: message read mode", GetNamedPipeHandleStateA(h, &state, &cur, NULL, NULL, NULL, 0)
            && (state & PIPE_READMODE_MESSAGE) && !(state & PIPE_NOWAIT));
        t = CreateThread(NULL, 0, pipe_server, h, 0, NULL);
        check("CallNamedPipe: a client's question and the server's answer",
            CallNamedPipeA("\\\\.\\pipe\\rs2test", "ping", 4, out, sizeof out, &n, 5000) && n == 5 && memcmp(out, "pong!", 5) == 0);
        WaitForSingleObject(t, 5000);
        CloseHandle(t);
        CloseHandle(h);
        check("WaitNamedPipe: no such pipe", !WaitNamedPipeA("\\\\.\\pipe\\rs2nothere", 10));
    }
    {
        HANDLE t = CreateWaitableTimerA(NULL, TRUE, "rs2timer"), t2;
        LARGE_INTEGER due;
        DWORD start;
        check("CreateWaitableTimer: not signalled", t && WaitForSingleObject(t, 0) == WAIT_TIMEOUT);
        t2 = OpenWaitableTimerA(TIMER_ALL_ACCESS, FALSE, "rs2timer");
        check("OpenWaitableTimer by name", t2 != NULL);
        due.QuadPart = -500000; /* 50 ms */
        start = GetTickCount();
        check("SetWaitableTimer; signalled when due", SetWaitableTimer(t, &due, 0, NULL, NULL, FALSE)
            && WaitForSingleObject(t2, 3000) == WAIT_OBJECT_0 && GetTickCount() - start >= 40);
        due.QuadPart = -3000000; /* 300 ms */
        check("CancelWaitableTimer: never signalled", SetWaitableTimer(t, &due, 0, NULL, NULL, FALSE) && CancelWaitableTimer(t)
            && WaitForSingleObject(t, 600) == WAIT_TIMEOUT);
        CloseHandle(t2);
        CloseHandle(t);
    }
    {
        DCB d;
        COMMTIMEOUTS to;
        COMMCONFIG cc;
        DWORD size = sizeof cc;
        memset(&d, 0, sizeof d);
        d.DCBlength = sizeof d;
        check("BuildCommDCB, MODE's notation", BuildCommDCBA("COM1: baud=19200 parity=E data=7 stop=2 xon=on", &d)
            && d.BaudRate == 19200 && d.Parity == EVENPARITY && d.ByteSize == 7 && d.StopBits == TWOSTOPBITS && d.fOutX && d.fInX);
        check("BuildCommDCB, the old notation", BuildCommDCBA("COM2:96,n,8,1,p", &d) && d.BaudRate == 9600 && d.Parity == NOPARITY
            && d.ByteSize == 8 && d.StopBits == ONESTOPBIT && !d.fOutX && d.fOutxCtsFlow && d.fRtsControl == RTS_CONTROL_HANDSHAKE);
        check("BuildCommDCB refuses nonsense", !BuildCommDCBA("baud=fast", &d));
        check("BuildCommDCBAndTimeouts: to=on", BuildCommDCBAndTimeoutsA("baud=1200 to=on", &d, &to) && to.WriteTotalTimeoutConstant == 60000);
        check("GetDefaultCommConfig COM1", GetDefaultCommConfigA("COM1", &cc, &size) && cc.dcb.BaudRate == 9600 && cc.dwProviderSubType == PST_RS232);
    }
    {
        char ini[MAX_PATH];
        struct { int a; short b; char c; } in = { 0x12345678, -2, 'x' }, out;
        GetTempPathA(sizeof ini, ini);
        strcat(ini, "STRUCT.INI");
        DeleteFileA(ini);
        memset(&out, 0, sizeof out);
        check("Write/GetPrivateProfileStruct round trip", WritePrivateProfileStructA("s", "k", &in, sizeof in, ini)
            && GetPrivateProfileStructA("s", "k", &out, sizeof out, ini) && memcmp(&in, &out, sizeof in) == 0);
        check("GetPrivateProfileStruct: the wrong size fails", !GetPrivateProfileStructA("s", "k", &out, sizeof out - 1, ini));
        DeleteFileA(ini);
    }
    {
        char dev[200], path[MAX_PATH];
        DWORD ty = 99;
        WCHAR w[MAX_PATH];
        check("QueryDosDevice C:", QueryDosDeviceA("C:", dev, sizeof dev) && strncmp(dev, "\\Device\\", 8) == 0);
        check("QueryDosDevice: the list has C:", QueryDosDeviceA(NULL, dev, sizeof dev) > 0);
        GetModuleFileNameA(NULL, path, sizeof path);
        check("GetBinaryType: this program", GetBinaryTypeA(path, &ty) && ty == (sizeof(void *) == 8 ? SCS_64BIT_BINARY : SCS_32BIT_BINARY));
        MultiByteToWideChar(CP_ACP, 0, path, -1, w, MAX_PATH);
        check("GetCompressedFileSizeW: the size", GetCompressedFileSizeW(w, NULL) > 1000);
        check("IsBadStringPtrW", !IsBadStringPtrW(L"abc", 10) && IsBadStringPtrW((LPCWSTR)8, 10));
        check("SearchPathW finds this program", SearchPathW(NULL, L"ADV32.EXE", NULL, MAX_PATH, w, NULL) > 0);
    }
    {
        BYTE sid[64], every[64];
        DWORD cb = sizeof sid, cbe = sizeof every, cchd = 32, cch = 64;
        char dom[32], name[64], disp[64];
        SID_NAME_USE use;
        LUID luid, back;
        DWORD lang;
        CreateWellKnownSid(WinWorldSid, NULL, every, &cbe);
        check("LookupAccountName Everyone", LookupAccountNameA(NULL, "Everyone", sid, &cb, dom, &cchd, &use)
            && use == SidTypeWellKnownGroup && EqualSid(sid, every));
        check("LookupPrivilegeName: SeShutdownPrivilege's LUID", LookupPrivilegeValueA(NULL, "SeShutdownPrivilege", &luid)
            && LookupPrivilegeNameA(NULL, &luid, name, &cch) && strcmp(name, "SeShutdownPrivilege") == 0 && cch == 19);
        cch = sizeof disp;
        check("LookupPrivilegeDisplayName", LookupPrivilegeDisplayNameA(NULL, "SeShutdownPrivilege", disp, &cch, &lang) && cch > 0);
        (void)back;
    }
    {
        char path[MAX_PATH];
        DWORD need = 0;
        BYTE sd[256];
        GetModuleFileNameA(NULL, path, sizeof path);
        check("GetFileSecurity: the size, then the descriptor", !GetFileSecurityA(path, OWNER_SECURITY_INFORMATION, NULL, 0, &need)
            && need > 0 && GetFileSecurityA(path, OWNER_SECURITY_INFORMATION, sd, sizeof sd, &need) && IsValidSecurityDescriptor(sd));
    }
    {
        HANDLE l = OpenEventLogA(NULL, "Application");
        DWORD n = 1;
        check("OpenEventLog; an empty log", l && GetNumberOfEventLogRecords(l, &n) && n == 0);
        CloseEventLog(l);
        {
            HW_PROFILE_INFOW hw;
            check("GetCurrentHwProfileW: a GUID", GetCurrentHwProfileW(&hw) && hw.szHwProfileGuid[0] == L'{' && lstrlenW(hw.szHwProfileGuid) == 38);
        }
        {
            HKEY k;
            VALENTA v[2];
            char buf[64];
            DWORD total = 4;
            RegCreateKeyExA(HKEY_CURRENT_USER, "Software\\rs2multi", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &k, NULL);
            RegSetValueExA(k, "one", 0, REG_SZ, (const BYTE *)"first", 6);
            RegSetValueExA(k, "two", 0, REG_DWORD, (const BYTE *)&total, 4);
            v[0].ve_valuename = "one";
            v[1].ve_valuename = "two";
            check("RegQueryMultipleValues: the size first", RegQueryMultipleValuesA(k, v, 2, NULL, &total) == ERROR_MORE_DATA && total == 10);
            total = sizeof buf;
            check("RegQueryMultipleValues: both values", RegQueryMultipleValuesA(k, v, 2, buf, &total) == 0 && total == 10
                && v[0].ve_type == REG_SZ && strcmp((char *)v[0].ve_valueptr, "first") == 0
                && v[1].ve_type == REG_DWORD && v[1].ve_valuelen == 4 && *(DWORD *)v[1].ve_valueptr == 4);
            RegCloseKey(k);
            RegDeleteKeyA(HKEY_CURRENT_USER, "Software\\rs2multi");
        }
        check("AbortSystemShutdown: none in progress", !AbortSystemShutdownA(NULL) && GetLastError() == ERROR_NO_SHUTDOWN_IN_PROGRESS);
    }
}

static VOID CALLBACK apc(ULONG_PTR p) { *(int *)p += 1; }
static void CALLBACK tick(UINT id, UINT m, DWORD_PTR user, DWORD_PTR a, DWORD_PTR c) { InterlockedIncrement((LONG *)user); }

/* What Oracle 11.2's installer and client use. */
static void *volatile churned;
static volatile LONG churn_stop;

static DWORD WINAPI alloc_free(void *unused)
{
    (void)unused;
    while (!churn_stop) {
        void *p = VirtualAlloc(NULL, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        churned = p;
        VirtualFree(p, 0, MEM_RELEASE);
    }
    return 0;
}

static void oracle_needs(void)
{
    HANDLE r, w, f;
    DWORD n = 0, avail = 99;
    char buf[300], vol[64];
    int hits = 0, gone;
    static volatile LONG ticks;
    UINT t;
    UINT (WINAPI *set)(UINT, UINT, LPTIMECALLBACK, DWORD_PTR, UINT);
    UINT (WINAPI *kill)(UINT);
    HMODULE mm;
    HKEY k;

    /* VirtualQuery while another thread frees what it looks at. */
    {
        HANDLE th = CreateThread(NULL, 0, alloc_free, NULL, 0, NULL);
        MEMORY_BASIC_INFORMATION mi;
        DWORD end = GetTickCount() + 1500;
        int image;
        while (GetTickCount() < end)
            VirtualQuery(churned, &mi, sizeof mi);
        churn_stop = 1;
        WaitForSingleObject(th, 5000);
        CloseHandle(th);
        check("VirtualQuery of memory being freed", 1);
        image = VirtualQuery(GetModuleHandleA(NULL), &mi, sizeof mi) && mi.Type == MEM_IMAGE;
        check("VirtualQuery: the program is an image", image);
    }
    /* RemoveDirectory's errors: Oracle empties a directory on 145. */
    CreateDirectoryA("ADV32RD", NULL);
    CloseHandle(CreateFileA("ADV32RD\\F", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL));
    checkv("RemoveDirectory: files in it", !RemoveDirectoryA("ADV32RD") && GetLastError() == ERROR_DIR_NOT_EMPTY, GetLastError());
    checkv("RemoveDirectory: a file", !RemoveDirectoryA("ADV32RD\\F") && GetLastError() == ERROR_DIRECTORY, GetLastError());
    DeleteFileA("ADV32RD\\F");
    check("RemoveDirectory: emptied", RemoveDirectoryA("ADV32RD"));

    CreatePipe(&r, &w, NULL, 0);
    check("PeekNamedPipe of an empty anonymous pipe", PeekNamedPipe(r, NULL, 0, NULL, &avail, NULL) && avail == 0);
    WriteFile(w, "hello", 5, &n, NULL);
    check("PeekNamedPipe says what it holds", PeekNamedPipe(r, buf, 2, &n, &avail, NULL) && n == 2 && avail == 5 && !memcmp(buf, "he", 2));
    CloseHandle(w);
    check("ReadFile after the peek", ReadFile(r, buf, 100, &n, NULL) && n == 5);
    gone = !PeekNamedPipe(r, NULL, 0, NULL, &avail, NULL);
    check("PeekNamedPipe of a closed pipe", gone && GetLastError() == ERROR_BROKEN_PIPE);
    CloseHandle(r);

    QueueUserAPC(apc, GetCurrentThread(), (ULONG_PTR)&hits);
    check("SleepEx runs an APC", SleepEx(2000, TRUE) == WAIT_IO_COMPLETION && hits == 1);

    check("GetVolumeNameForVolumeMountPointA", GetVolumeNameForVolumeMountPointA("C:\\", vol, sizeof vol) && !strncmp(vol, "\\\\?\\Volume{", 11));
    check("a volume's name as a root", GetDiskFreeSpaceExA(vol, NULL, NULL, NULL));
    f = FindFirstVolumeA(buf, sizeof buf);
    check("FindFirstVolumeA", f != INVALID_HANDLE_VALUE && !strcmp(buf, vol));
    FindVolumeClose(f);

    mm = LoadLibraryA("winmm.dll");
    set = (void *)GetProcAddress(mm, "timeSetEvent");
    kill = (void *)GetProcAddress(mm, "timeKillEvent");
    t = set ? set(20, 0, tick, (DWORD_PTR)&ticks, TIME_PERIODIC) : 0;
    Sleep(400);
    check("timeSetEvent ticks", t && ticks >= 3);
    check("timeKillEvent", t && kill(t) == 0);

    strcpy(buf, "\\\\");
    n = 200;
    GetComputerNameA(buf + 2, &n);
    check("RegConnectRegistryA by this computer's name", RegConnectRegistryA(buf, HKEY_LOCAL_MACHINE, &k) == 0);
    check("RegConnectRegistryA of another fails", RegConnectRegistryA("\\\\NOSUCHPC", HKEY_LOCAL_MACHINE, &k) != 0);
    n = 0;
    check("the system's environment key", RegOpenKeyExA(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment", 0, KEY_READ, &k) == 0
        && RegQueryValueExA(k, "Path", NULL, NULL, NULL, &n) == 0 && n > 1);
    RegCloseKey(k);
}

/* Run a set of checks; the stack must come back as it was (a function
 * that pops too few or too many arguments moves it). */
static __attribute__((noinline)) void run(void (*f)(void), const char *name)
{
#ifndef _WIN64
    static char *before, *after;

    __asm__ volatile("movl %%esp, %0" : "=m"(before));
    f();
    __asm__ volatile("movl %%esp, %0" : "=m"(after));
    if (before != after) {
        printf("%s\n", name);
        OutputDebugStringA(name);
        checkv("the stack after these checks", 0, after - before);
        __asm__ volatile("movl %0, %%esp" : : "m"(before));
    }
#else
    (void)name;
    f();
#endif
}
#define RUN(f) run(f, #f)

/* The tests; `ADV32 only NAME...` runs some of them. */
#define TESTS(X) \
    X(registry); X(registry_views); X(old_files); X(cabinets); X(installers); X(security); X(crypto); X(ole); \
    X(urlmon); X(sqlstr_functions); X(mstask_imports); X(com_out_of_process); X(com_other_width); X(stubs); \
    X(controls); X(richedit); X(key_state_flatsb); X(shell); X(kernel_more); \
    X(debugging); X(debugging_threads); X(hw_breakpoints); X(attaching); \
    X(named_objects); X(file_locks); X(msvcrt_more); X(suspended_thread); X(stack_overflow); \
    X(module_scope); X(cross_process_windows); X(activate_app); X(beyond_code_page); \
    X(ext_clip); X(queue_status); X(polygon_fill); X(icon_sizes); X(services); X(logon); \
    X(msxml); X(msxml_late); X(msxml_xslt); X(msxml_errors); X(msxml_valid); X(oracle_needs);

/* Its integrity level >> 12, and in the upper digit its child's. */
static int integrity_child(int more)
{
    BYTE lb[64];
    char me[MAX_PATH], cmd[MAX_PATH + 20];
    STARTUPINFOA si = { sizeof si };
    PROCESS_INFORMATION pi;
    HANDLE t;
    DWORD ret, r, c = 0;
    OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &t);
    if (!GetTokenInformation(t, TokenIntegrityLevel, lb, sizeof lb, &ret))
        return 0;
    r = *GetSidSubAuthority(((TOKEN_MANDATORY_LABEL *)lb)->Label.Sid, 0) >> 12;
    if (!more || GetEnvironmentVariableA("RS2_INTEGRITY", cmd, 20))
        return r;
    GetModuleFileNameA(0, me, MAX_PATH);
    wsprintfA(cmd, "\"%s\" integrity2", me);
    if (CreateProcessA(me, cmd, 0, 0, FALSE, 0, 0, 0, &si, &pi)) {
        WaitForSingleObject(pi.hProcess, 20000);
        GetExitCodeProcess(pi.hProcess, &c);
    }
    return r | c << 4;
}

int main(int argc, char **argv)
{
    if (argc > 1 && !strncmp(argv[1], "integrity", 9))
        return integrity_child(!argv[1][9]);
    char b[80];
    if (argc > 1 && strcmp(argv[1], "comserver") == 0)
        return comserver();
    if (argc > 1 && strcmp(argv[1], "viewchild") == 0)
        return view_child();
    if (argc > 1 && strcmp(argv[1], "service") == 0)
        return service_child();
    if (argc > 2 && strcmp(argv[1], "logon") == 0)
        return logon_child(argv[2]);
    if (argc > 1 && strcmp(argv[1], "child") == 0)
        return child();
    if (argc > 1 && strcmp(argv[1], "odschild") == 0)
        return ods_child();
    if (argc > 2 && strcmp(argv[1], "only") == 0) {
        int i;
#define ONLY(f) if (strcmp(argv[i], #f) == 0) RUN(f)
        for (i = 2; i < argc; i++) {
            TESTS(ONLY)
        }
        snprintf(b, sizeof b, "adv32 done: %d failure(s) in %d checks", failures, checks);
        say(b);
        return failures;
    }
    if (argc > 1 && strcmp(argv[1], "hwchild") == 0)
        return hwchild();
    if (argc > 1 && strcmp(argv[1], "attachchild") == 0)
        return attachchild();
    if (argc > 1 && strcmp(argv[1], "synchild") == 0)
        return synchild();
    if (argc > 1 && strcmp(argv[1], "overchild") == 0)
        return overchild(1);
    if (argc > 1 && strcmp(argv[1], "overchild2") == 0)
        return overchild(0);
    if (argc > 1 && strcmp(argv[1], "actchild") == 0)
        return actchild();
    if (argc > 1 && strcmp(argv[1], "modchild") == 0)
        return modchild();
    if (argc > 3 && strcmp(argv[1], "xwndchild") == 0)
        return xwndchild(argv[2], argv[3]);
    if (argc > 1 && strcmp(argv[1], "oracle") == 0) {
        oracle_needs();
        return failures;
    }
    TESTS(RUN)
    snprintf(b, sizeof b, "adv32 done: %d failure(s) in %d checks", failures, checks);
    say(b);
    return failures;
}
