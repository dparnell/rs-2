/* HLINK.DLL: hyperlink objects and browse contexts, called by number as
   Office calls them (docs/WIN32.md, "Hyperlinks"). */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <ole2.h>
#include <stdio.h>
#include <string.h>

static int fails, checks;

static void check(const char *what, int ok)
{
    char b[200];

    checks++;
    if (!ok)
        fails++;
    sprintf(b, "hlink32 %s: %s\n", ok ? "ok" : "FAILED", what);
    if (!ok)
        OutputDebugStringA(b);
    printf("%s", b);
}

static const GUID iid_link = { 0x79eac9c3, 0xbaf9, 0x11ce, { 0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b } };
static const GUID iid_browse = { 0x79eac9c7, 0xbaf9, 0x11ce, { 0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b } };
static const GUID iid_target = { 0x79eac9c4, 0xbaf9, 0x11ce, { 0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b } };
static const GUID clsid_link = { 0x79eac9d0, 0xbaf9, 0x11ce, { 0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b } };
static const GUID iid_unknown = { 0, 0, 0, { 0xc0, 0, 0, 0, 0, 0, 0, 0x46 } };
static const GUID iid_persiststream = { 0x109, 0, 0, { 0xc0, 0, 0, 0, 0, 0, 0, 0x46 } };

/* Methods by their slot: the OS/2 host's headers have no hlink.h. */
typedef HRESULT (__stdcall *M0)(void *);
typedef HRESULT (__stdcall *M1)(void *, size_t);
typedef HRESULT (__stdcall *M2)(void *, size_t, size_t);
typedef HRESULT (__stdcall *M3)(void *, size_t, size_t, size_t);
typedef HRESULT (__stdcall *M4)(void *, size_t, size_t, size_t, size_t);
typedef HRESULT (__stdcall *M5)(void *, size_t, size_t, size_t, size_t, size_t);
#define SLOT(o, n) ((*(void ***)(o))[n])
#define C0(o, n) ((M0)SLOT(o, n))(o)
#define C1(o, n, a) ((M1)SLOT(o, n))(o, (size_t)(a))
#define C2(o, n, a, b) ((M2)SLOT(o, n))(o, (size_t)(a), (size_t)(b))
#define C3(o, n, a, b, c) ((M3)SLOT(o, n))(o, (size_t)(a), (size_t)(b), (size_t)(c))
#define C4(o, n, a, b, c, d) ((M4)SLOT(o, n))(o, (size_t)(a), (size_t)(b), (size_t)(c), (size_t)(d))
#define C5(o, n, a, b, c, d, e) ((M5)SLOT(o, n))(o, (size_t)(a), (size_t)(b), (size_t)(c), (size_t)(d), (size_t)(e))

static HRESULT (__stdcall *from_moniker)(IMoniker *, LPCWSTR, LPCWSTR, void *, DWORD, void *, const GUID *, void **);
static HRESULT (__stdcall *from_string)(LPCWSTR, LPCWSTR, LPCWSTR, void *, DWORD, void *, const GUID *, void **);
static HRESULT (__stdcall *new_browse)(void *, const GUID *, void **);
static HRESULT (__stdcall *clone)(void *, const GUID *, void *, DWORD, void **);
static HRESULT (__stdcall *on_navigate)(void *, void *, DWORD, IMoniker *, LPCWSTR, LPCWSTR, ULONG *);
static HRESULT (__stdcall *navigate)(void *, void *, DWORD, void *, void *, void *);

/* Whether the link's target and location are these (NULL: none). */
static int refs(void *l, const WCHAR *target, const WCHAR *loc)
{
    LPWSTR t = (LPWSTR)1, p = (LPWSTR)1;
    int ok = C3(l, 8, 0, &t, &p) == S_OK;

    ok = ok && (target ? t && !lstrcmpiW(t, target) : !t) && (loc ? p && !wcscmp(p, loc) : !p);
    CoTaskMemFree(t);
    CoTaskMemFree(p);
    return ok;
}

/* A target in this program (IHlinkTarget), and a site that has it. */
static WCHAR went[100];
static int ready, done;
static HRESULT __stdcall t_qi(void *t, const GUID *g, void **o)
{
    *o = NULL;
    if (memcmp(g, &iid_unknown, 16) && memcmp(g, &iid_target, 16))
        return E_NOINTERFACE;
    *o = t;
    return S_OK;
}
static ULONG __stdcall t_ref(void *t) { t = t; return 1; }
static HRESULT __stdcall t_set(void *t, void *b) { t = t; b = b; return S_OK; }
static HRESULT __stdcall t_navigate(void *t, DWORD f, LPCWSTR loc)
{
    t = t; f = f;
    lstrcpynW(went, loc ? loc : L"(none)", 100);
    return S_OK;
}
static void *t_vtbl[] = { t_qi, t_ref, t_ref, t_set, t_set, t_navigate, NULL, NULL };
static struct { void **v; } target = { t_vtbl };
static HRESULT __stdcall s_service(void *s, DWORD d, const GUID *a, const GUID *b, void **o)
{
    s = s; a = a; b = b;
    *o = d == 77 ? &target : NULL;
    return *o ? S_OK : E_NOINTERFACE;
}
static HRESULT __stdcall s_moniker(void *s, DWORD d, DWORD a, DWORD w, void **o) { s = s; d = d; a = a; w = w; *o = NULL; return E_NOTIMPL; }
static HRESULT __stdcall s_ready(void *s, DWORD d, DWORD r) { s = s; r = r; ready += d == 77; return S_OK; }
static HRESULT __stdcall s_done(void *s, DWORD d, DWORD r, HRESULT hr, LPCWSTR e) { s = s; r = r; e = e; done += d == 77 && hr == S_OK; return S_OK; }
static void *s_vtbl[] = { t_qi, t_ref, t_ref, s_service, s_moniker, s_ready, s_done };
static struct { void **v; } site = { s_vtbl };

int main(void)
{
    HMODULE h;
    void *l = NULL, *k = NULL, *b = NULL, *ps = NULL, *e = NULL;
    IMoniker *mk = NULL;
    IStream *stm = NULL;
    LPWSTR s;
    ULONG id1, id2, id3, id4, n;
    ULARGE_INTEGER size;
    LARGE_INTEGER zero;
    size_t item[2];
    char b2[100];

    memset(&zero, 0, sizeof zero);
    CoInitialize(NULL);
    h = LoadLibraryA("hlink.dll");
    check("LoadLibrary", h != NULL);
    *(FARPROC *)&from_moniker = GetProcAddress(h, (LPCSTR)3);
    *(FARPROC *)&from_string = GetProcAddress(h, (LPCSTR)4);
    *(FARPROC *)&new_browse = GetProcAddress(h, (LPCSTR)6);
    *(FARPROC *)&clone = GetProcAddress(h, "HlinkClone");
    *(FARPROC *)&on_navigate = GetProcAddress(h, (LPCSTR)9);
    *(FARPROC *)&navigate = GetProcAddress(h, (LPCSTR)10);
    check("functions by number and by name", from_moniker && from_string && new_browse && clone && on_navigate && navigate);
    if (fails)
        goto end;

    check("HlinkCreateFromMoniker, within the document", from_moniker(NULL, L"Slide 2", L"Second", NULL, 0, NULL, &iid_link, &l) == S_OK && l && refs(l, NULL, L"Slide 2"));
    s = NULL;
    check("GetFriendlyName", C2(l, 10, 0, &s) == S_OK && s && !wcscmp(s, L"Second"));
    CoTaskMemFree(s);
    check("a link that goes nowhere fails", FAILED(navigate(l, NULL, 0, NULL, NULL, NULL)));
    C2(l, 3, &site, 77);
    check("Navigate within the site", navigate(l, NULL, 0, NULL, NULL, NULL) == S_OK && !wcscmp(went, L"Slide 2"));
    check("...the site is told", ready == 1 && done == 1);
    check("Release", C0(l, 2) == 0);

    check("HlinkCreateFromString, a file", from_string(L"C:\\TMP\\A.DOC", L"Here", NULL, NULL, 0, NULL, &iid_link, &l) == S_OK && refs(l, L"C:\\TMP\\A.DOC", L"Here"));
    check("GetFriendlyName: none", C2(l, 10, 0, &s) == S_OK && !s);
    check("GetMonikerReference", C3(l, 6, 0, &mk, NULL) == S_OK && mk);
    check("SetStringReference, the location", C3(l, 7, 2, NULL, NULL) == S_OK && refs(l, L"C:\\TMP\\A.DOC", NULL));
    check("SetStringReference, a URL", C3(l, 7, 3, L"http://rs2.test/a", L"b") == S_OK && refs(l, L"http://rs2.test/a", L"b"));
    C1(l, 9, L"A page");
    C1(l, 11, L"_top");
    check("HlinkClone", clone(l, &iid_link, NULL, 0, &k) == S_OK && k != l && refs(k, L"http://rs2.test/a", L"b"));
    C0(k, 2);

    check("IPersistStream", C2(l, 0, &iid_persiststream, &ps) == S_OK && ps);
    CreateStreamOnHGlobal(NULL, TRUE, &stm);
    check("GetSizeMax, Save", C1(ps, 7, &size) == S_OK && size.LowPart > 60 && C2(ps, 6, stm, TRUE) == S_OK);
    C0(ps, 2);
    C0(l, 2);
    IStream_Seek(stm, zero, STREAM_SEEK_CUR, &size);
    n = size.LowPart;
    IStream_Seek(stm, zero, STREAM_SEEK_SET, NULL);
    check("CoCreateInstance", CoCreateInstance(&clsid_link, NULL, CLSCTX_INPROC_SERVER, &iid_persiststream, &ps) == S_OK);
    if (ps) {
        check("Load", C1(ps, 5, stm) == S_OK);
        C2(ps, 0, &iid_link, &l);
        check("...is the link that was saved", refs(l, L"http://rs2.test/a", L"b"));
        s = NULL;
        check("...its name", C2(l, 10, 0, &s) == S_OK && s && !wcscmp(s, L"A page"));
        s = NULL;
        check("...its frame", C1(l, 12, &s) == S_OK && s && !wcscmp(s, L"_top"));
        IStream_Seek(stm, zero, STREAM_SEEK_CUR, &size);
        check("...and all of it is read", size.LowPart == n);
        C0(ps, 2);
        C0(l, 2);
    }
    IStream_Release(stm);

    /* The history: 1 2 3, back to 2, on to 4 (3 is forgotten). */
    check("HlinkCreateBrowseContext", new_browse(NULL, &iid_browse, &b) == S_OK && b);
    check("SetInitialHlink", C3(b, 8, mk, L"1", L"One") == S_OK && FAILED(C3(b, 8, mk, L"1", L"One")));
    id2 = id3 = id4 = 0;
    check("HlinkOnNavigate", on_navigate(NULL, b, 0, mk, L"2", L"Two", &id2) == S_OK && on_navigate(NULL, b, 0, mk, L"3", L"Three", &id3) == S_OK && id2 && id3 && id2 != id3);
    check("QueryHlink", C2(b, 12, 2, id3) == S_OK && C2(b, 12, 2, id2) == S_FALSE && C2(b, 12, 1, id2) == S_OK && C2(b, 12, 1, 12345) == S_FALSE);
    check("back", on_navigate(NULL, b, 4, mk, L"2", L"Two", &id1) == S_OK && id1 == id2 && C2(b, 12, 2, id2) == S_OK && C2(b, 12, 1, -2) == S_OK);
    check("onwards elsewhere", on_navigate(NULL, b, 0, mk, L"4", L"Four", &id4) == S_OK && C2(b, 12, 1, id3) == S_FALSE && C2(b, 12, 1, -2) == S_FALSE);
    check("GetHlink, the one before", C2(b, 13, -1, &l) == S_OK && refs(l, L"C:\\TMP\\A.DOC", L"2"));
    C0(l, 2);
    check("EnumNavigationStack", C3(b, 11, 0, 0, &e) == S_OK && e);
    for (n = 0, b2[0] = 0; e && C3(e, 3, 1, item, NULL) == S_OK; n++) {
        sprintf(b2 + strlen(b2), "%ls ", (WCHAR *)item[1]);
        CoTaskMemFree((void *)item[1]);
    }
    check("...One Two Four", n == 3 && !strcmp(b2, "One Two Four "));
    if (e)
        C0(e, 2);
    check("Register, GetObject", C4(b, 3, 0, &target, mk, &n) == S_OK && C3(b, 4, mk, TRUE, &k) == S_OK && k == &target);
    check("Revoke", C1(b, 5, n) == S_OK && FAILED(C3(b, 4, mk, TRUE, &k)));
    C1(b, 16, 0);
    check("Close, Release", C0(b, 2) == 0);
    IMoniker_Release(mk);
end:
    sprintf(b2, "hlink32 done: %d failure(s) in %d checks\n", fails, checks);
    OutputDebugStringA(b2);
    printf("%s", b2);
    return fails;
}
