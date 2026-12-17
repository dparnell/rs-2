/* CLIP32: tests of rs2's Win32 clipboard (W32USER's clip.rs), OLE's on it
 * (W32OLE's dataobj.rs), item and composite monikers and display names,
 * and the locale's number formats (docs/WIN32.md). It starts itself as
 * "clip32 child" to read the clipboard from another process. Each failed
 * check prints a line, then "clip32 done: N failure(s) in M checks".
 * Built with MinGW-w64 (build.sh).
 */
#define COBJMACROS
#include <windows.h>
#include <ole2.h>
#include <shlwapi.h>
#include <shlobj.h>
#include <stdio.h>
#include <string.h>

static int failures, checks;
static UINT cf_own, cf_embed;
static HWND wnd;
static int rendered, destroyed, all;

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
        snprintf(b, sizeof b, "clip32: FAILED %s (%ld, error %lu)", what, v, GetLastError());
        say(b);
    }
}
#define check(what, ok) checkv(what, ok, 0)

static HGLOBAL block(const void *p, size_t n)
{
    HGLOBAL g = GlobalAlloc(GMEM_MOVEABLE | GMEM_DDESHARE, n);
    memcpy(GlobalLock(g), p, n);
    GlobalUnlock(g);
    return g;
}

static int holds(HGLOBAL g, const void *p, size_t n)
{
    int r;
    if (!g || GlobalSize(g) < n)
        return 0;
    r = memcmp(GlobalLock(g), p, n) == 0;
    GlobalUnlock(g);
    return r;
}

static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    switch (m) {
    case WM_RENDERFORMAT:
        rendered++;
        if (w == cf_own)
            SetClipboardData(cf_own, block("late", 5));
        if (w == CF_UNICODETEXT)
            SetClipboardData(CF_UNICODETEXT, block(L"wide\x263a", 12));
        return 0;
    case WM_RENDERALLFORMATS:
        all++;
        if (OpenClipboard(h)) {
            SetClipboardData(cf_own, block("last", 5));
            CloseClipboard();
        }
        return 0;
    case WM_DESTROYCLIPBOARD:
        destroyed++;
        return 0;
    }
    return DefWindowProcA(h, m, w, l);
}

/* Run "clip32 child WHAT", answering messages until it ends: its code. */
static DWORD child(const char *what)
{
    char cmd[300];
    STARTUPINFOA si = { sizeof si };
    PROCESS_INFORMATION pi;
    DWORD code = 99;
    MSG m;
    GetModuleFileNameA(0, cmd, 250);
    strcat(cmd, " child ");
    strcat(cmd, what);
    if (!CreateProcessA(0, cmd, 0, 0, FALSE, 0, 0, 0, &si, &pi))
        return 98;
    while (MsgWaitForMultipleObjects(1, &pi.hProcess, FALSE, 30000, QS_ALLINPUT) == WAIT_OBJECT_0 + 1)
        while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE))
            DispatchMessageA(&m);
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    return code;
}

/* ---- A data object: text, an own format, and a storage ---- */

static long refs = 1;

static HRESULT STDMETHODCALLTYPE d_qi(IDataObject *t, REFIID iid, void **o)
{
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_IDataObject)) {
        refs++;
        *o = t;
        return S_OK;
    }
    *o = 0;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE d_add(IDataObject *t) { return ++refs; }
static ULONG STDMETHODCALLTYPE d_rel(IDataObject *t) { return --refs; }
static HRESULT STDMETHODCALLTYPE d_get(IDataObject *t, FORMATETC *f, STGMEDIUM *m)
{
    memset(m, 0, sizeof *m);
    if (f->cfFormat == CF_TEXT && f->tymed & TYMED_HGLOBAL) {
        m->tymed = TYMED_HGLOBAL;
        m->hGlobal = block("object", 7);
        return S_OK;
    }
    if (f->cfFormat == cf_own && f->tymed & TYMED_ISTREAM) {
        m->tymed = TYMED_ISTREAM;
        CreateStreamOnHGlobal(0, TRUE, &m->pstm);
        IStream_Write(m->pstm, "stream", 6, 0);
        return S_OK;
    }
    return DV_E_FORMATETC;
}
static HRESULT STDMETHODCALLTYPE d_here(IDataObject *t, FORMATETC *f, STGMEDIUM *m)
{
    IStream *s;
    if (f->cfFormat != cf_embed || m->tymed != TYMED_ISTORAGE)
        return DV_E_FORMATETC;
    if (IStorage_CreateStream(m->pstg, L"Contents", STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &s) != S_OK)
        return E_FAIL;
    IStream_Write(s, "embedded", 8, 0);
    IStream_Release(s);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE d_query(IDataObject *t, FORMATETC *f)
{
    return f->cfFormat == CF_TEXT || f->cfFormat == cf_own || f->cfFormat == cf_embed ? S_OK : DV_E_FORMATETC;
}
static HRESULT STDMETHODCALLTYPE d_canon(IDataObject *t, FORMATETC *f, FORMATETC *o) { return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE d_set(IDataObject *t, FORMATETC *f, STGMEDIUM *m, BOOL r) { return E_NOTIMPL; }

static int at;
static HRESULT STDMETHODCALLTYPE e_qi(IEnumFORMATETC *t, REFIID iid, void **o) { *o = t; return S_OK; }
static ULONG STDMETHODCALLTYPE e_ref(IEnumFORMATETC *t) { return 1; }
static HRESULT STDMETHODCALLTYPE e_next(IEnumFORMATETC *t, ULONG n, FORMATETC *f, ULONG *got)
{
    static const DWORD ty[3] = { TYMED_ISTORAGE, TYMED_ISTREAM, TYMED_HGLOBAL };
    if (got)
        *got = 0;
    if (at >= 3)
        return S_FALSE;
    f->cfFormat = at == 0 ? cf_embed : at == 1 ? cf_own : CF_TEXT;
    f->ptd = 0;
    f->dwAspect = DVASPECT_CONTENT;
    f->lindex = -1;
    f->tymed = ty[at++];
    if (got)
        *got = 1;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE e_skip(IEnumFORMATETC *t, ULONG n) { at += n; return S_OK; }
static HRESULT STDMETHODCALLTYPE e_reset(IEnumFORMATETC *t) { at = 0; return S_OK; }
static HRESULT STDMETHODCALLTYPE e_clone(IEnumFORMATETC *t, IEnumFORMATETC **o) { return E_NOTIMPL; }
static IEnumFORMATETCVtbl evt = { e_qi, e_ref, e_ref, e_next, e_skip, e_reset, e_clone };
static IEnumFORMATETC en = { &evt };
static HRESULT STDMETHODCALLTYPE d_enum(IDataObject *t, DWORD dir, IEnumFORMATETC **o)
{
    at = 0;
    *o = &en;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE d_adv(IDataObject *t, FORMATETC *f, DWORD a, IAdviseSink *s, DWORD *c) { return OLE_E_ADVISENOTSUPPORTED; }
static HRESULT STDMETHODCALLTYPE d_unadv(IDataObject *t, DWORD c) { return OLE_E_ADVISENOTSUPPORTED; }
static HRESULT STDMETHODCALLTYPE d_enadv(IDataObject *t, IEnumSTATDATA **o) { return OLE_E_ADVISENOTSUPPORTED; }
static IDataObjectVtbl dvt = { d_qi, d_add, d_rel, d_get, d_here, d_query, d_canon, d_set, d_enum, d_adv, d_unadv, d_enadv };
static IDataObject obj = { &dvt };

static int storage_has(IStorage *stg)
{
    IStream *s;
    char b[16] = { 0 };
    ULONG n = 0;
    if (IStorage_OpenStream(stg, L"Contents", 0, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) != S_OK)
        return 0;
    IStream_Read(s, b, 15, &n);
    IStream_Release(s);
    return n == 8 && !strcmp(b, "embedded");
}

/* OleGetClipboard's object gives what the test's data object had. */
static int read_ole(void)
{
    IDataObject *d;
    IEnumFORMATETC *e;
    FORMATETC f = { CF_TEXT, 0, DVASPECT_CONTENT, -1, TYMED_HGLOBAL };
    STGMEDIUM m;
    int bad = 0, n = 0;
    if (OleGetClipboard(&d) != S_OK)
        return 100;
    if (IDataObject_GetData(d, &f, &m) != S_OK || !holds(m.hGlobal, "object", 7))
        bad |= 1;
    else
        ReleaseStgMedium(&m);
    f.cfFormat = cf_own;
    f.tymed = TYMED_ISTREAM;
    if (IDataObject_GetData(d, &f, &m) != S_OK || m.tymed != TYMED_ISTREAM)
        bad |= 2;
    else
        ReleaseStgMedium(&m);
    f.cfFormat = cf_embed;
    f.tymed = TYMED_ISTORAGE;
    if (IDataObject_QueryGetData(d, &f) != S_OK)
        bad |= 4;
    memset(&m, 0, sizeof m);
    m.tymed = TYMED_ISTORAGE;
    StgCreateDocfile(0, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_DELETEONRELEASE, 0, &m.pstg);
    if (IDataObject_GetDataHere(d, &f, &m) != S_OK || !storage_has(m.pstg))
        bad |= 8;
    IStorage_Release(m.pstg);
    f.cfFormat = CF_DIB;
    f.tymed = TYMED_HGLOBAL;
    if (IDataObject_GetData(d, &f, &m) == S_OK)
        bad |= 16;
    if (IDataObject_EnumFormatEtc(d, DATADIR_GET, &e) == S_OK) {
        while (IEnumFORMATETC_Next(e, 1, &f, 0) == S_OK)
            n++;
        IEnumFORMATETC_Release(e);
    }
    if (n < 3)
        bad |= 32;
    if (OleQueryCreateFromData(d) != S_OK)
        bad |= 64;
    IDataObject_Release(d);
    return bad;
}

static int paste_link(void);

static int in_child(const char *what)
{
    int r = 0;
    if (!strcmp(what, "ole")) {
        OleInitialize(0);
        return read_ole();
    }
    if (!strcmp(what, "link")) {
        OleInitialize(0);
        return paste_link();
    }
    if (!OpenClipboard(0))
        return 50;
    if (!strcmp(what, "late")) {
        if (!holds(GetClipboardData(cf_own), "late", 5))
            r |= 1;
        if (!holds(GetClipboardData(CF_TEXT), "wide?", 6))
            r |= 2;
        if (!holds(GetClipboardData(CF_UNICODETEXT), L"wide\x263a", 12))
            r |= 4;
        if (!GetClipboardOwner())
            r |= 8;
    } else if (!strcmp(what, "last")) {
        if (!holds(GetClipboardData(cf_own), "last", 5))
            r |= 1;
    } else if (!strcmp(what, "pictures")) {
        HBITMAP b = GetClipboardData(CF_BITMAP);
        HENHMETAFILE e = GetClipboardData(CF_ENHMETAFILE);
        BITMAP bm;
        HDC dc = CreateCompatibleDC(0);
        if (!b || !GetObject(b, sizeof bm, &bm) || bm.bmWidth != 5 || bm.bmHeight != 3)
            r |= 1;
        SelectObject(dc, b);
        if (GetPixel(dc, 1, 0) != RGB(255, 0, 0) || GetPixel(dc, 1, 2) != RGB(0, 0, 255))
            r |= 2;
        DeleteDC(dc);
        if (!e || !GetEnhMetaFileHeader(e, 0, 0))
            r |= 4;
        if (!IsClipboardFormatAvailable(CF_METAFILEPICT) || !GetClipboardData(CF_METAFILEPICT))
            r |= 8;
        if (!GetClipboardData(CF_DIB))
            r |= 16;
    }
    CloseClipboard();
    return r;
}

static void clipboard(void)
{
    char b[64];
    HGLOBAL g;
    UINT f, n, first;
    UINT pri[2];
    WCHAR w[8];
    DWORD seq;

    check("SetClipboardData needs it open", !SetClipboardData(CF_TEXT, block("x", 2)));
    check("OpenClipboard", OpenClipboard(wnd));
    check("open again, another window", !OpenClipboard(GetDesktopWindow()));
    check("EmptyClipboard", EmptyClipboard());
    check("empty: no formats", CountClipboardFormats() == 0);
    check("owner", GetClipboardOwner() == wnd);
    g = block("one\0two", 8);
    check("own format", SetClipboardData(cf_own, g) == g);
    check("text", SetClipboardData(CF_TEXT, block("caf\xe9", 5)) != 0);
    check("same handle back", GetClipboardData(cf_own) == g);
    MultiByteToWideChar(CP_ACP, 0, "caf\xe9", 5, w, 5);
    check("CF_UNICODETEXT of text", holds(GetClipboardData(CF_UNICODETEXT), w, 10));
    check("CF_OEMTEXT of text", GetClipboardData(CF_OEMTEXT) != 0);
    first = EnumClipboardFormats(0);
    check("the first format set is the first", first == cf_own);
    for (f = 0, n = 0; (f = EnumClipboardFormats(f)) != 0;)
        n++;
    checkv("formats: own and three texts", n == 4 && CountClipboardFormats() == 4, n);
    CloseClipboard();
    check("GetClipboardData needs it open", !GetClipboardData(CF_TEXT));
    OpenClipboard(0);
    g = GetClipboardData(cf_own);
    check("own format's size and bytes", holds(g, "one\0two", 8) && GlobalSize(g) == 8);
    check("text back", holds(GetClipboardData(CF_TEXT), "caf\xe9", 5));
    CloseClipboard();
    check("format name", GetClipboardFormatNameA(cf_own, b, sizeof b) == 10 && !strcmp(b, "CLIP32 own"));
    check("no name for CF_TEXT", !GetClipboardFormatNameA(CF_TEXT, b, sizeof b));
    pri[0] = CF_DIB;
    pri[1] = CF_TEXT;
    check("priority", GetPriorityClipboardFormat(pri, 2) == CF_TEXT);
    check("priority: none", GetPriorityClipboardFormat(pri, 1) == -1);

    /* Delayed rendering, in this process and for another one. */
    seq = GetClipboardSequenceNumber();
    destroyed = rendered = 0;
    OpenClipboard(wnd);
    EmptyClipboard();
    check("WM_DESTROYCLIPBOARD", destroyed == 1);
    SetClipboardData(cf_own, 0);
    SetClipboardData(CF_UNICODETEXT, 0);
    CloseClipboard();
    check("sequence number", GetClipboardSequenceNumber() != seq);
    check("offered formats are there", IsClipboardFormatAvailable(cf_own) && IsClipboardFormatAvailable(CF_TEXT) && rendered == 0);
    checkv("another process reads them", (n = child("late")) == 0, n);
    checkv("rendered once each", rendered == 2, rendered);

    /* A window that goes renders what it still owes. */
    OpenClipboard(wnd);
    EmptyClipboard();
    SetClipboardData(cf_own, 0);
    CloseClipboard();
    DestroyWindow(wnd);
    check("WM_RENDERALLFORMATS", all == 1);
    checkv("the data outlives its window", (n = child("last")) == 0, n);
    wnd = CreateWindowA("Clip32", "", WS_OVERLAPPEDWINDOW, 0, 0, 10, 10, 0, 0, 0, 0);
}

static void pictures(void)
{
    HDC s = GetDC(0), dc = CreateCompatibleDC(s), m;
    HBITMAP b = CreateCompatibleBitmap(s, 5, 3);
    HGDIOBJ old = SelectObject(dc, b);
    RECT r = { 0, 0, 5, 1 }, blue = { 0, 1, 5, 3 }, fr = { 0, 0, 1000, 1000 };
    HBRUSH br = CreateSolidBrush(RGB(255, 0, 0)), bb = CreateSolidBrush(RGB(0, 0, 255));
    DWORD n;
    FillRect(dc, &r, br);
    FillRect(dc, &blue, bb);
    SelectObject(dc, old);
    m = CreateEnhMetaFileA(0, 0, &fr, 0);
    Rectangle(m, 0, 0, 20, 20);
    OpenClipboard(wnd);
    EmptyClipboard();
    check("CF_BITMAP", SetClipboardData(CF_BITMAP, b) != 0);
    check("CF_ENHMETAFILE", SetClipboardData(CF_ENHMETAFILE, CloseEnhMetaFile(m)) != 0);
    CloseClipboard();
    checkv("another process reads the pictures", (n = child("pictures")) == 0, n);
    DeleteDC(dc);
    ReleaseDC(0, s);
    DeleteObject(br);
    DeleteObject(bb);
}

static void ole(void)
{
    DWORD n;
    MSG m;
    checkv("OleSetClipboard", (n = OleSetClipboard(&obj)) == S_OK, n);
    check("it keeps the object", refs == 2);
    check("OleIsCurrentClipboard", OleIsCurrentClipboard(&obj) == S_OK);
    checkv("OleGetClipboard here", (n = read_ole()) == 0, n);
    checkv("OleGetClipboard in another process", (n = child("ole")) == 0, n);
    checkv("OleFlushClipboard", (n = OleFlushClipboard()) == S_OK, n);
    checkv("the object is let go", refs == 1, refs);
    check("not current any more", OleIsCurrentClipboard(&obj) == S_FALSE);
    checkv("the flushed data here", (n = read_ole()) == 0, n);
    checkv("the flushed data in another process", (n = child("ole")) == 0, n);
    OleSetClipboard(&obj);
    OpenClipboard(wnd);
    EmptyClipboard();
    CloseClipboard();
    while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE))
        DispatchMessageA(&m);
    checkv("emptied by a program: the object is let go", refs == 1, refs);
    OleSetClipboard(0);
    check("OleSetClipboard(NULL) empties it", CountClipboardFormats() == 0);
}

static int name_is(IMoniker *m, const WCHAR *w)
{
    IBindCtx *bc;
    LPOLESTR s = 0;
    int r;
    CreateBindCtx(0, &bc);
    IMoniker_GetDisplayName(m, bc, 0, &s);
    IBindCtx_Release(bc);
    r = s && !wcsicmp(s, w);
    CoTaskMemFree(s);
    return r;
}

static void monikers(void)
{
    IMoniker *f, *i, *c = 0, *p = 0;
    IBindCtx *bc;
    ULONG eaten = 0;
    DWORD sys = 0;
    HRESULT r;
    HANDLE h;
    CLSID id;
    check("CreateItemMoniker", CreateItemMoniker(L"!", L"part", &i) == S_OK && name_is(i, L"!part"));
    check("it is an item moniker", IMoniker_IsSystemMoniker(i, &sys) == S_OK && sys == MKSYS_ITEMMONIKER);
    CreateFileMoniker(L"C:\\no.doc", &f);
    check("CreateGenericComposite", CreateGenericComposite(f, i, &c) == S_OK && name_is(c, L"C:\\no.doc!part"));
    check("a composite's class", IMoniker_GetClassID(c, &id) == S_OK && id.Data1 == 0x309);
    {
        IEnumMoniker *e = 0;
        IMoniker *one = 0;
        r = IMoniker_Enum(c, TRUE, &e);
        check("a composite's parts", r == S_OK && e && IEnumMoniker_Next(e, 1, &one, 0) == S_OK && name_is(one, L"C:\\no.doc"));
        if (one)
            IMoniker_Release(one);
        one = 0;
        check("then its item", e && IEnumMoniker_Next(e, 1, &one, 0) == S_OK && name_is(one, L"!part"));
        if (one)
            IMoniker_Release(one);
        check("and no more", e && IEnumMoniker_Next(e, 1, &one, 0) == S_FALSE);
        if (e)
            IEnumMoniker_Release(e);
        check("a file moniker has none", IMoniker_Enum(f, TRUE, &e) == S_OK && !e);
    }
    IMoniker_Release(c);
    check("ComposeWith", IMoniker_ComposeWith(f, i, FALSE, &c) == S_OK && name_is(c, L"C:\\no.doc!part"));
    IMoniker_Release(c);
    IMoniker_Release(i);
    IMoniker_Release(f);
    h = CreateFileA("C:\\CLIP32.TMP", GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    CloseHandle(h);
    CreateBindCtx(0, &bc);
    r = MkParseDisplayName(bc, L"C:\\CLIP32.TMP", &eaten, &p);
    checkv("MkParseDisplayName", r == S_OK && eaten == 13 && name_is(p, L"C:\\CLIP32.TMP"), r);
    if (p)
        IMoniker_Release(p);
    /* (The file's object parses items; this one has no program.) */
    r = MkParseDisplayName(bc, L"C:\\CLIP32.TMP!a!b", &eaten, &p);
    checkv("MkParseDisplayName: an item nobody can parse", r != S_OK && eaten == 13 && !p, r);
    if (p)
        IMoniker_Release(p);
    r = MkParseDisplayName(bc, L"C:\\nothing.here", &eaten, &p);
    checkv("MkParseDisplayName: no such file", r != S_OK && !p, r);
    IBindCtx_Release(bc);
    DeleteFileA("C:\\CLIP32.TMP");
}

static void number(const char *v, const NUMBERFMTA *f, const char *want)
{
    char b[80] = "";
    GetNumberFormatA(LOCALE_USER_DEFAULT, 0, v, f, b, sizeof b);
    if (strcmp(b, want)) {
        strcat(b, " for ");
        strcat(b, want);
    }
    check(b, !strcmp(b, want));
}

static void money(const char *v, const CURRENCYFMTA *f, const char *want)
{
    char b[80] = "";
    GetCurrencyFormatA(LOCALE_USER_DEFAULT, 0, v, f, b, sizeof b);
    if (strcmp(b, want)) {
        strcat(b, " for ");
        strcat(b, want);
    }
    check(b, !strcmp(b, want));
}

static int pics;
static BOOL CALLBACK pic(LPSTR s) { pics++; return TRUE; }

static void numbers(void)
{
    NUMBERFMTA f = { 3, 0, 32, ".", ",", 0 }, g = { 0, 1, 30, ".", "'", 3 };
    CURRENCYFMTA c = { 2, 1, 3, ",", ".", 8, 3, "kr" };
    WCHAR w[40] = { 0 };
    char b[MAX_PATH];
    number("1234567.891", 0, "1,234,567.89");
    number("-1234.5", 0, "-1,234.50");
    number("999.995", 0, "1,000.00");
    number("0.004", 0, "0.00");
    number("-0.001", 0, "0.00");
    number("-12345678.5", &f, "(1,23,45,678.500)");
    number("0.5", &f, ".500");
    number("-1234567", &g, "1234'567-");
    money("1234.5", 0, "$1,234.50");
    money("-1234.5", 0, "($1,234.50)");
    money("1234.5", &c, "1.234,50 kr");
    money("-1234.5", &c, "-1.234,50 kr");
    check("a bad number", !GetNumberFormatA(LOCALE_USER_DEFAULT, 0, "12a", 0, b, sizeof b) && GetLastError() == ERROR_INVALID_PARAMETER);
    check("size asked", GetNumberFormatA(LOCALE_USER_DEFAULT, 0, "1", 0, 0, 0) == 5);
    check("GetNumberFormatW", GetNumberFormatW(LOCALE_USER_DEFAULT, 0, L"1234", 0, w, 40) == 9 && !wcscmp(w, L"1,234.00"));
    check("EnumTimeFormatsA", EnumTimeFormatsA(pic, LOCALE_USER_DEFAULT, 0) && pics >= 2);
    pics = 0;
    check("EnumDateFormatsA", EnumDateFormatsA(pic, LOCALE_USER_DEFAULT, DATE_LONGDATE) && pics >= 2);
    check("ConvertDefaultLocale", ConvertDefaultLocale(LOCALE_USER_DEFAULT) == 0x409);
    check("PathRelativePathToA", PathRelativePathToA(b, "C:\\a\\b\\c", FILE_ATTRIBUTE_DIRECTORY, "C:\\a\\x\\f.txt", 0) && !strcmp(b, "..\\..\\x\\f.txt"));
    check("PathRelativePathToA: below", PathRelativePathToA(b, "C:\\a\\me.mdb", 0, "c:\\A\\p\\f.gif", 0) && !strcmp(b, ".\\p\\f.gif"));
    check("PathRelativePathToA: another drive", !PathRelativePathToA(b, "C:\\a", FILE_ATTRIBUTE_DIRECTORY, "D:\\a", 0));
}

/* An OLE 1 object stream in memory (an OLESTREAM: its table's Get and
 * Put). */
typedef struct { LPOLESTREAMVTBL tbl; BYTE b[8000]; DWORD len, at; } Ole1;

static DWORD CALLBACK o1_get(LPOLESTREAM p, void *d, DWORD n)
{
    Ole1 *s = (Ole1 *)p;
    if (n > s->len - s->at)
        n = s->len - s->at;
    memcpy(d, s->b + s->at, n);
    s->at += n;
    return n;
}

static DWORD CALLBACK o1_put(LPOLESTREAM p, const void *d, DWORD n)
{
    Ole1 *s = (Ole1 *)p;
    if (n > sizeof s->b - s->len)
        return 0;
    memcpy(s->b + s->len, d, n);
    s->len += n;
    return n;
}

static IStorage *new_storage(void)
{
    ILockBytes *lb = 0;
    IStorage *stg = 0;
    CreateILockBytesOnHGlobal(0, TRUE, &lb);
    StgCreateDocfileOnILockBytes(lb, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, &stg);
    ILockBytes_Release(lb);
    return stg;
}

static void add(Ole1 *s, const void *p, DWORD n) { o1_put((LPOLESTREAM)s, p, n); }
static void addu(Ole1 *s, DWORD v) { add(s, &v, 4); }
static void adds(Ole1 *s, const char *z) { addu(s, strlen(z) + 1); add(s, z, strlen(z) + 1); }

/* The object on `stg` drawn by the default handler: its colour. */
static COLORREF drawn(IStorage *stg, SIZEL *size)
{
    IOleObject *o = 0;
    COLORREF c = CLR_INVALID;
    RECTL r = { 2, 2, 18, 18 };
    if (OleLoad(stg, &IID_IOleObject, 0, (void **)&o) == S_OK) {
        IViewObject2 *v = 0;
        HDC screen = GetDC(0), dc = CreateCompatibleDC(screen);
        HBITMAP bm = CreateCompatibleBitmap(screen, 20, 20), old = SelectObject(dc, bm);
        PatBlt(dc, 0, 0, 20, 20, WHITENESS);
        IOleObject_GetExtent(o, DVASPECT_CONTENT, size);
        if (IOleObject_QueryInterface(o, &IID_IViewObject2, (void **)&v) == S_OK) {
            if (IViewObject2_Draw(v, DVASPECT_CONTENT, -1, 0, 0, 0, dc, &r, 0, 0, 0) == S_OK && GetPixel(dc, 1, 1) == RGB(255, 255, 255))
                c = GetPixel(dc, 10, 10);
            IViewObject2_Release(v);
        }
        IOleObject_Release(o);
        SelectObject(dc, old);
        DeleteObject(bm);
        DeleteDC(dc);
        ReleaseDC(0, screen);
    }
    return c;
}

/* A moniker to a stream and back. */
static void stored(const char *what, IMoniker *mk, const WCHAR *want)
{
    IStream *st = 0;
    IMoniker *p = 0;
    LARGE_INTEGER z = { 0 };
    HRESULT r;
    CreateStreamOnHGlobal(0, TRUE, &st);
    r = OleSaveToStream((IPersistStream *)mk, st);
    if (r == S_OK) {
        IStream_Seek(st, z, STREAM_SEEK_SET, 0);
        r = OleLoadFromStream(st, &IID_IMoniker, (void **)&p);
    }
    checkv(what, r == S_OK && p && name_is(p, want) && IMoniker_IsEqual(p, mk) == S_OK, r);
    if (p)
        IMoniker_Release(p);
    IStream_Release(st);
}

/* Links: OLE's link object, without running the source. */
static void links(void)
{
    static const WCHAR path[] = L"C:\\CLIPLNK.ZZ2";
    IMoniker *mk = 0, *item = 0, *both = 0, *got;
    IStorage *stg = new_storage(), *copy = new_storage();
    IOleLink *l = 0;
    IOleObject *o;
    IPersistStorage *ps;
    IStream *s1 = 0;
    LPOLESTR name = 0;
    CLSID id;
    DWORD v = 0, n = 0, head[4] = { 0 };
    FILETIME ft = { 0 };
    HANDLE f;
    HRESULT r;

    f = CreateFileW(path, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    CloseHandle(f);
    CreateFileMoniker(path, &mk);
    CreateItemMoniker(L"!", L"R1C1", &item);
    CreateGenericComposite(mk, item, &both);
    stored("a file moniker stored", mk, path);
    stored("an item moniker stored", item, L"!R1C1");
    stored("a composite moniker stored", both, L"C:\\CLIPLNK.ZZ2!R1C1");
    {
        IBindCtx *bc;
        CreateBindCtx(0, &bc);
        r = IMoniker_GetTimeOfLastChange(mk, bc, 0, &ft);
        checkv("a file moniker's time of last change", r == S_OK && ft.dwHighDateTime, r);
        IBindCtx_Release(bc);
    }

    r = OleCreateLink(mk, &IID_IOleLink, OLERENDER_NONE, 0, 0, stg, (void **)&l);
    checkv("OleCreateLink", r == S_OK && l, r);
    if (!l)
        return;
    check("link: the storage's class", ReadClassStg(stg, &id) == S_OK && id.Data1 == 0x300);
    if (IStorage_OpenStream(stg, L"\1Ole", 0, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s1) == S_OK) {
        IStream_Read(s1, head, sizeof head, &n);
        IStream_Release(s1);
    }
    check("link: its stream", n == 16 && head[0] == 0x02000001 && (head[1] & 1) && head[2] == OLEUPDATE_ALWAYS);
    r = IOleLink_GetSourceDisplayName(l, &name);
    checkv("link: the source's name", r == S_OK && name && !lstrcmpiW(name, path), r);
    CoTaskMemFree(name);
    check("link: the source's moniker", IOleLink_GetSourceMoniker(l, &got) == S_OK && IMoniker_IsEqual(got, mk) == S_OK);
    IMoniker_Release(got);
    r = IOleLink_BindIfRunning(l);
    checkv("link: not running", FAILED(r), r);
    r = IOleLink_BindToSource(l, 0, 0);
    checkv("link: a source without a server", FAILED(r), r);
    check("link: for updates on call", IOleLink_SetUpdateOptions(l, OLEUPDATE_ONCALL) == S_OK && IOleLink_GetUpdateOptions(l, &v) == S_OK && v == OLEUPDATE_ONCALL);
    check("link: another source", IOleLink_SetSourceMoniker(l, both, 0) == S_OK);
    IOleLink_QueryInterface(l, &IID_IOleObject, (void **)&o);
    v = 0;
    IOleObject_GetMiscStatus(o, DVASPECT_CONTENT, &v);
    checkv("link: OLEMISC_ISLINKOBJECT", v & OLEMISC_ISLINKOBJECT, v);
    r = IOleObject_IsUpToDate(o);
    checkv("link: not up to date", r == S_FALSE, r);
    IOleObject_QueryInterface(o, &IID_IPersistStorage, (void **)&ps);
    r = OleSave(ps, copy, FALSE);
    checkv("link: OleSave", r == S_OK, r);
    IPersistStorage_SaveCompleted(ps, 0);
    IPersistStorage_Release(ps);
    IOleObject_Release(o);
    check("link: the last reference", IOleLink_Release(l) == 0);

    l = 0;
    r = OleLoad(copy, &IID_IOleLink, 0, (void **)&l);
    checkv("link: OleLoad", r == S_OK && l, r);
    if (l) {
        name = 0;
        IOleLink_GetSourceDisplayName(l, &name);
        check("link: loaded, the source", name && !lstrcmpiW(name, L"C:\\CLIPLNK.ZZ2!R1C1"));
        CoTaskMemFree(name);
        check("link: loaded, the options", IOleLink_GetUpdateOptions(l, &v) == S_OK && v == OLEUPDATE_ONCALL);
        IOleLink_Release(l);
    }
    IStorage_Release(copy);
    IStorage_Release(stg);
    IMoniker_Release(both);
    IMoniker_Release(item);
    IMoniker_Release(mk);
    DeleteFileW(path);
}

/* ---- Paste Link: a document registered as running, its item copied ---- */

#define SM STDMETHODCALLTYPE
static const WCHAR doc[] = L"C:\\CLIPROT.DOC";
static UINT cf_link;
static long src_refs = 1, conns, conns_max, advised, watched;
static const CLSID src_class = { 0x4c495053, 1, 2, { 3, 4, 5, 6, 7, 8, 9, 10 } };
static IOleObject so;
static IDataObject sd;
static IOleItemContainer sc;
static IExternalConnection sx;

static HRESULT src_qi(REFIID iid, void **o)
{
    *o = IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_IOleObject) ? (void *)&so
       : IsEqualGUID(iid, &IID_IDataObject) ? (void *)&sd
       : IsEqualGUID(iid, &IID_IOleItemContainer) || IsEqualGUID(iid, &IID_IParseDisplayName) ? (void *)&sc
       : IsEqualGUID(iid, &IID_IExternalConnection) ? (void *)&sx : 0;
    if (*o)
        src_refs++;
    return *o ? S_OK : E_NOINTERFACE;
}
#define UNK(p, T) \
    static HRESULT SM p##_qi(T *t, REFIID i, void **o) { return src_qi(i, o); } \
    static ULONG SM p##_add(T *t) { return ++src_refs; } \
    static ULONG SM p##_rel(T *t) { return --src_refs; }
UNK(so, IOleObject)
UNK(sd, IDataObject)
UNK(sc, IOleItemContainer)
UNK(sx, IExternalConnection)

static DWORD SM sx_on(IExternalConnection *t, DWORD k, DWORD r) { if (++conns > conns_max) conns_max = conns; return conns; }
static DWORD SM sx_off(IExternalConnection *t, DWORD k, DWORD r, BOOL last) { return --conns; }
static IExternalConnectionVtbl sxv = { sx_qi, sx_add, sx_rel, sx_on, sx_off };

static HRESULT SM so_site(IOleObject *t, IOleClientSite *s) { return S_OK; }
static HRESULT SM so_getsite(IOleObject *t, IOleClientSite **s) { *s = 0; return S_OK; }
static HRESULT SM so_names(IOleObject *t, LPCOLESTR a, LPCOLESTR b) { return S_OK; }
static HRESULT SM so_close(IOleObject *t, DWORD s) { return S_OK; }
static HRESULT SM so_setmk(IOleObject *t, DWORD w, IMoniker *m) { return S_OK; }
static HRESULT SM so_getmk(IOleObject *t, DWORD a, DWORD w, IMoniker **m) { return CreateFileMoniker(doc, m); }
static HRESULT SM so_init(IOleObject *t, IDataObject *d, BOOL c, DWORD r) { return E_NOTIMPL; }
static HRESULT SM so_clip(IOleObject *t, DWORD r, IDataObject **d) { return E_NOTIMPL; }
static HRESULT SM so_verb(IOleObject *t, LONG v, LPMSG m, IOleClientSite *s, LONG l, HWND h, LPCRECT r) { return S_OK; }
static HRESULT SM so_verbs(IOleObject *t, IEnumOLEVERB **e) { return OLE_E_NOCONNECTION; }
static HRESULT SM so_ok(IOleObject *t) { return S_OK; }
static HRESULT SM so_class(IOleObject *t, CLSID *c) { *c = src_class; return S_OK; }
static HRESULT SM so_type(IOleObject *t, DWORD f, LPOLESTR *s) { return E_NOTIMPL; }
static HRESULT SM so_setext(IOleObject *t, DWORD a, SIZEL *s) { return S_OK; }
static HRESULT SM so_ext(IOleObject *t, DWORD a, SIZEL *s) { s->cx = 1000; s->cy = 500; return S_OK; }
static HRESULT SM so_adv(IOleObject *t, IAdviseSink *s, DWORD *c) { *c = 7; advised++; return S_OK; }
static HRESULT SM so_unadv(IOleObject *t, DWORD c) { advised--; return S_OK; }
static HRESULT SM so_enadv(IOleObject *t, IEnumSTATDATA **e) { return E_NOTIMPL; }
static HRESULT SM so_misc(IOleObject *t, DWORD a, DWORD *m) { *m = 0; return S_OK; }
static HRESULT SM so_pal(IOleObject *t, LOGPALETTE *p) { return E_NOTIMPL; }
static IOleObjectVtbl sov = { so_qi, so_add, so_rel, so_site, so_getsite, so_names, so_close, so_setmk, so_getmk, so_init, so_clip, so_verb, so_verbs,
    so_ok, so_ok, so_class, so_type, so_setext, so_ext, so_adv, so_unadv, so_enadv, so_misc, so_pal };

/* A blue picture; and, only into the caller's stream, where it is. */
static HRESULT SM sd_get(IDataObject *t, FORMATETC *f, STGMEDIUM *m)
{
    METAFILEPICT *p;
    HDC dc;
    HBRUSH b;
    RECT r = { 0, 0, 100, 50 };
    memset(m, 0, sizeof *m);
    if (f->cfFormat != CF_METAFILEPICT || !(f->tymed & TYMED_MFPICT))
        return DV_E_FORMATETC;
    dc = CreateMetaFileA(0);
    SetMapMode(dc, MM_ANISOTROPIC);
    SetWindowExtEx(dc, 100, 50, 0);
    b = CreateSolidBrush(RGB(0, 0, 255));
    FillRect(dc, &r, b);
    m->tymed = TYMED_MFPICT;
    m->hGlobal = GlobalAlloc(GMEM_MOVEABLE, sizeof *p);
    p = GlobalLock(m->hGlobal);
    p->mm = MM_ANISOTROPIC;
    p->xExt = 1000;
    p->yExt = 500;
    p->hMF = CloseMetaFile(dc);
    GlobalUnlock(m->hGlobal);
    DeleteObject(b);
    return S_OK;
}
static HRESULT SM sd_here(IDataObject *t, FORMATETC *f, STGMEDIUM *m)
{
    IMoniker *d = 0, *i = 0, *c = 0;
    HRESULT r;
    if (f->cfFormat != cf_link || m->tymed != TYMED_ISTREAM)
        return DV_E_FORMATETC;
    CreateFileMoniker(doc, &d);
    CreateItemMoniker(L"!", L"part", &i);
    CreateGenericComposite(d, i, &c);
    r = OleSaveToStream((IPersistStream *)c, m->pstm);
    if (r == S_OK)
        r = WriteClassStm(m->pstm, &src_class);
    IMoniker_Release(c);
    IMoniker_Release(i);
    IMoniker_Release(d);
    return r;
}
static HRESULT SM sd_query(IDataObject *t, FORMATETC *f)
{
    return (f->cfFormat == CF_METAFILEPICT && f->tymed & TYMED_MFPICT) || (f->cfFormat == cf_link && f->tymed & TYMED_ISTREAM) ? S_OK : DV_E_FORMATETC;
}
static HRESULT SM sd_canon(IDataObject *t, FORMATETC *f, FORMATETC *o) { return E_NOTIMPL; }
static HRESULT SM sd_set(IDataObject *t, FORMATETC *f, STGMEDIUM *m, BOOL r) { return E_NOTIMPL; }
static HRESULT SM sd_enum(IDataObject *t, DWORD d, IEnumFORMATETC **e)
{
    FORMATETC f[2] = { { cf_link, 0, DVASPECT_CONTENT, -1, TYMED_ISTREAM }, { CF_METAFILEPICT, 0, DVASPECT_CONTENT, -1, TYMED_MFPICT } };
    return SHCreateStdEnumFmtEtc(2, f, e);
}
static HRESULT SM sd_adv(IDataObject *t, FORMATETC *f, DWORD a, IAdviseSink *s, DWORD *c)
{
    STGMEDIUM m;
    if (a & ADVF_PRIMEFIRST && sd_get(t, f, &m) == S_OK) {
        IAdviseSink_OnDataChange(s, f, &m);
        ReleaseStgMedium(&m);
    }
    *c = 9;
    watched++;
    return S_OK;
}
static HRESULT SM sd_unadv(IDataObject *t, DWORD c) { watched--; return S_OK; }
static HRESULT SM sd_enadv(IDataObject *t, IEnumSTATDATA **e) { return E_NOTIMPL; }
static IDataObjectVtbl sdv = { sd_qi, sd_add, sd_rel, sd_get, sd_here, sd_query, sd_canon, sd_set, sd_enum, sd_adv, sd_unadv, sd_enadv };

static HRESULT SM sc_parse(IOleItemContainer *t, IBindCtx *b, LPOLESTR n, ULONG *e, IMoniker **m)
{
    /* All of "!part" is one item, as Excel's "!Sheet!R1C1" is. */
    *m = 0;
    *e = 0;
    if (lstrcmpW(n, L"!part"))
        return MK_E_SYNTAX;
    *e = 5;
    return CreateItemMoniker(L"!", L"part", m);
}
static HRESULT SM sc_enum(IOleItemContainer *t, DWORD f, IEnumUnknown **e) { return E_NOTIMPL; }
static HRESULT SM sc_lock(IOleItemContainer *t, BOOL l) { return S_OK; }
static HRESULT SM sc_get(IOleItemContainer *t, LPOLESTR n, DWORD speed, IBindCtx *bc, REFIID iid, void **o)
{
    *o = 0;
    return lstrcmpW(n, L"part") ? MK_E_NOOBJECT : !bc ? E_INVALIDARG : src_qi(iid, o);
}
static HRESULT SM sc_stg(IOleItemContainer *t, LPOLESTR n, IBindCtx *bc, REFIID iid, void **o) { return MK_E_NOSTORAGE; }
static HRESULT SM sc_running(IOleItemContainer *t, LPOLESTR n) { return lstrcmpW(n, L"part") ? MK_E_NOOBJECT : S_OK; }
static IOleItemContainerVtbl scv = { sc_qi, sc_add, sc_rel, sc_parse, sc_enum, sc_lock, sc_get, sc_stg, sc_running };

static IOleObject so = { &sov };
static IDataObject sd = { &sdv };
static IOleItemContainer sc = { &scv };
static IExternalConnection sx = { &sxv };

/* Paste Link what is on the clipboard: what went wrong. */
static int paste_link(void)
{
    IDataObject *d = 0;
    IOleLink *l = 0;
    IOleObject *o;
    IMoniker *mk = 0, *f, *i;
    IPersistStorage *ps;
    IRunningObjectTable *rot = 0;
    IUnknown *u = 0;
    IStorage *stg = new_storage();
    LPOLESTR n = 0;
    CLSID id = { 0 };
    FILETIME t = { 0 };
    SIZEL z = { 0 };
    int bad = 0;
    cf_link = RegisterClipboardFormatA("Link Source");
    OleGetClipboard(&d);
    if (OleQueryLinkFromData(d) != S_OK)
        bad |= 1;
    if (OleCreateLinkFromData(d, &IID_IOleLink, OLERENDER_DRAW, 0, 0, stg, (void **)&l) != S_OK || !l)
        return bad | 2;
    IDataObject_Release(d);
    if (IOleLink_GetSourceDisplayName(l, &n) != S_OK || lstrcmpiW(n, L"C:\\CLIPROT.DOC!part"))
        bad |= 4;
    CoTaskMemFree(n);
    if (IOleLink_GetBoundSource(l, &u) != S_OK)
        bad |= 8;
    else
        IUnknown_Release(u);
    IOleLink_QueryInterface(l, &IID_IOleObject, (void **)&o);
    if (IOleObject_GetUserClassID(o, &id) != S_OK || !IsEqualGUID(&id, &src_class))
        bad |= 16;
    IOleObject_QueryInterface(o, &IID_IPersistStorage, (void **)&ps);
    if (OleSave(ps, stg, TRUE) != S_OK)
        bad |= 32;
    IPersistStorage_SaveCompleted(ps, 0);
    IPersistStorage_Release(ps);
    IOleLink_UnbindSource(l);
    if (IOleLink_BindIfRunning(l) != S_OK)
        bad |= 64;
    /* Windows binds to a running source when the source is set. */
    IOleLink_UnbindSource(l);
    IOleLink_GetSourceMoniker(l, &mk);
    IOleLink_SetSourceMoniker(l, mk, &src_class);
    IMoniker_Release(mk);
    mk = 0;
    if (IOleLink_GetBoundSource(l, &u) != S_OK)
        bad |= 4096;
    else
        IUnknown_Release(u);
    /* By its name (Word's Change Source): the source parses the item. */
    {
        LPOLESTR name = 0;
        IOleLink_UnbindSource(l);
        if (IOleLink_GetSourceDisplayName(l, &name) != S_OK || IOleLink_SetSourceDisplayName(l, name) != S_OK
            || IOleLink_GetBoundSource(l, &u) != S_OK)
            bad |= 8192;
        else
            IUnknown_Release(u);
        CoTaskMemFree(name);
    }
    /* A manual link doesn't watch its source's data (seen from the source's process). */
    if (watched) {
        if (IOleLink_SetUpdateOptions(l, OLEUPDATE_ONCALL) != S_OK || watched)
            bad |= 16384;
        if (IOleLink_SetUpdateOptions(l, OLEUPDATE_ALWAYS) != S_OK || watched != 1)
            bad |= 32768;
    }
    IOleObject_Release(o);
    IOleLink_Release(l);
    if (drawn(stg, &z) != RGB(0, 0, 255) || z.cx != 1000)
        bad |= 128;
    IStorage_Release(stg);
    /* The table itself. */
    GetRunningObjectTable(0, &rot);
    CreateFileMoniker(doc, &mk);
    if (IRunningObjectTable_IsRunning(rot, mk) != S_OK)
        bad |= 256;
    if (IRunningObjectTable_GetTimeOfLastChange(rot, mk, &t) != S_OK || t.dwHighDateTime != 0x1234567 || t.dwLowDateTime != 89)
        bad |= 512;
    if (IRunningObjectTable_GetObject(rot, mk, &u) != S_OK)
        bad |= 1024;
    else
        IUnknown_Release(u);
    CreateFileMoniker(L"C:\\CLIPROT.DOX", &f);
    CreateItemMoniker(L"!", L"part", &i);
    if (IRunningObjectTable_IsRunning(rot, f) == S_OK || IRunningObjectTable_GetObject(rot, f, &u) == S_OK)
        bad |= 2048;
    IMoniker_Release(f);
    IMoniker_Release(i);
    IMoniker_Release(mk);
    return bad;
}

static void pasted(void)
{
    IRunningObjectTable *rot = 0;
    IMoniker *mk = 0;
    FILETIME t = { 89, 0x1234567 };
    DWORD c = 0, n;
    MSG m;
    HRESULT r;
    cf_link = RegisterClipboardFormatA("Link Source");
    GetRunningObjectTable(0, &rot);
    CreateFileMoniker(doc, &mk);
    r = IRunningObjectTable_Register(rot, 0, (IUnknown *)&so, mk, &c);
    checkv("ROT: Register", r == S_OK, r);
    checkv("ROT: being registered is no connection", conns == 0, conns);
    check("ROT: NoteChangeTime", IRunningObjectTable_NoteChangeTime(rot, c, &t) == S_OK);
    check("ROT: nothing under another name", OleSetClipboard(&obj) == S_OK && OleQueryLinkFromData(&obj) == S_FALSE);
    checkv("OleSetClipboard with a link source", (r = OleSetClipboard(&sd)) == S_OK, r);
    n = paste_link();
    checkv("Paste Link here", n == 0, n);
    checkv("no connection from outside for that", conns_max == 0, conns_max);
    checkv("the link's data sinks are gone", watched == 0, watched);
    n = child("link");
    checkv("Paste Link in another process", n == 0, n);
    while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE))
        DispatchMessageA(&m);
    checkv("that was a connection", conns_max == 1, conns_max);
    checkv("and it is gone", conns == 0, conns);
    checkv("the links' sinks are gone", advised == 0, advised);
    check("OleFlushClipboard with a link source", OleFlushClipboard() == S_OK);
    n = child("link");
    checkv("Paste Link of what was flushed", n == 0, n);
    while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE))
        DispatchMessageA(&m);
    check("ROT: Revoke", IRunningObjectTable_Revoke(rot, c) == S_OK);
    checkv("ROT: nothing kept", src_refs == 1, src_refs);
    check("ROT: not running now", IRunningObjectTable_IsRunning(rot, mk) == S_FALSE);
    IMoniker_Release(mk);
    OleSetClipboard(0);
}

/* OLE 1 objects to storages and back, shown by the default handler. */
static void ole1(void)
{
    static OLESTREAMVTBL tbl;
    static Ole1 a, b;
    struct { BITMAPFILEHEADER f; BITMAPINFOHEADER h; DWORD px[4]; } __attribute__((packed)) bmp = { { 0x4d42, sizeof bmp, 0, 0, 54 }, { 40, 2, 2, 1, 32 }, { 0xff0000, 0xff0000, 0xff0000, 0xff0000 } };
    HMETAFILE mf;
    HDC m;
    HBRUSH br;
    BYTE bits[1000];
    WORD mp16[4] = { 8, 1000, 2000, 0 };
    UINT n;
    SIZEL sz = { 0, 0 };
    IStorage *stg, *two;
    CLSID id;
    COLORREF c;
    tbl.Get = o1_get;
    tbl.Put = (void *)o1_put;
    a.tbl = b.tbl = &tbl;

    /* Paintbrush's, without a picture: its .BMP is one. */
    addu(&a, 0x501); addu(&a, 2); adds(&a, "PBrush"); addu(&a, 0); addu(&a, 0);
    addu(&a, sizeof bmp); add(&a, &bmp, sizeof bmp);
    addu(&a, 0x501); addu(&a, 0);
    stg = new_storage();
    check("OleConvertOLESTREAMToIStorage", OleConvertOLESTREAMToIStorage((LPOLESTREAM)&a, stg, 0) == S_OK);
    check("OLE 1: the class", ReadClassStg(stg, &id) == S_OK && id.Data1 != 0);
    c = drawn(stg, &sz);
    checkv("OLE 1: a bitmap is drawn", c == RGB(255, 0, 0), c);
    checkv("OLE 1: its size", sz.cx == 2 * 2540 / 96 && sz.cy == sz.cx, sz.cx);
    {
        /* A file without a server becomes a package. */
        static const WCHAR name[] = L"CLIPPKG.ZZ1";
        HANDLE f = CreateFileW(name, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
        DWORD got = 0;
        IStorage *st = new_storage();
        IStream *s1 = 0;
        IDataObject *d = 0;
        char b[200] = "";
        FORMATETC fe = { CF_METAFILEPICT, 0, DVASPECT_CONTENT, -1, TYMED_MFPICT };
        STGMEDIUM m = { 0 };
        HRESULT r;
        HGLOBAL h;
        WriteFile(f, "packed text", 11, &got, 0);
        CloseHandle(f);
        r = OleCreateFromFile(&CLSID_NULL, name, &IID_IDataObject, OLERENDER_NONE, 0, 0, st, (void **)&d);
        checkv("OleCreateFromFile: a package", r == S_OK && d, r);
        check("package: the class", ReadClassStg(st, &id) == S_OK && id.Data1 == 0x3000c);
        if (d) {
            r = IDataObject_GetData(d, &fe, &m);
            checkv("package: its picture", r == S_OK && m.hMetaFilePict, r);
            if (r == S_OK)
                ReleaseStgMedium(&m);
            IDataObject_Release(d);
        }
        r = IStorage_OpenStream(st, L"\1Ole10Native", 0, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s1);
        got = 0;
        if (r == S_OK) {
            IStream_Read(s1, b, sizeof b, &got);
            IStream_Release(s1);
        }
        check("package: the file's name and contents", got > 30 && !strcmp(b + 6, "CLIPPKG.ZZ1") && !memcmp(b + got - 11, "packed text", 11));
        IStorage_Release(st);
        DeleteFileW(name);
        st = new_storage();
        r = OleCreateFromFile(&CLSID_NULL, name, &IID_IDataObject, OLERENDER_NONE, 0, 0, st, (void **)&d);
        checkv("OleCreateFromFile: no file", r == MK_E_CANTOPENFILE && !d, r);
        IStorage_Release(st);
        /* Linked: the package has only the path. */
        f = CreateFileW(name, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
        WriteFile(f, "packed text", 11, &got, 0);
        CloseHandle(f);
        st = new_storage();
        d = 0;
        r = OleCreateLinkToFile(name, &IID_IDataObject, OLERENDER_NONE, 0, 0, st, (void **)&d);
        checkv("OleCreateLinkToFile: a package", r == S_OK && d, r);
        if (d)
            IDataObject_Release(d);
        s1 = 0;
        got = 0;
        memset(b, 0, sizeof b);
        if (IStorage_OpenStream(st, L"\1Ole10Native", 0, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s1) == S_OK) {
            IStream_Read(s1, b, sizeof b, &got);
            IStream_Release(s1);
        }
        check("linked package: the path, not the contents", got > 30 && !strcmp(b + 6, "CLIPPKG.ZZ1") && memcmp(b + got - 11, "packed text", 11));
        IStorage_Release(st);
        DeleteFileW(name);
        h = OleMetafilePictFromIconAndLabel(LoadIcon(0, IDI_APPLICATION), (LPOLESTR)L"Label", (LPOLESTR)L"", 0);
        check("OleMetafilePictFromIconAndLabel", h != 0);
    }
    {
        /* OleSave to another storage: the class and the object's data. */
        IPersistStorage *ps = 0;
        HRESULT r = OleLoad(stg, &IID_IPersistStorage, 0, (void **)&ps);
        IStorage *copy = new_storage();
        if (r == S_OK) {
            r = OleSave(ps, copy, FALSE);
            IPersistStorage_SaveCompleted(ps, 0);
            IPersistStorage_Release(ps);
        }
        checkv("OleSave", r == S_OK, r);
        check("OleSave: the class", ReadClassStg(copy, &id) == S_OK && id.Data1 != 0);
        c = drawn(copy, &sz);
        checkv("OleSave: the copy is drawn", c == RGB(255, 0, 0), c);
        IStorage_Release(copy);
    }

    /* Back, and again a storage. */
    check("OleConvertIStorageToOLESTREAM", OleConvertIStorageToOLESTREAM(stg, (LPOLESTREAM)&b) == S_OK);
    check("OLE 1: the stream's object", b.len > a.len - 4 && !memcmp(b.b, a.b, a.len - 4));
    IStorage_Release(stg);
    two = new_storage();
    check("OLE 1: and to a storage again", OleConvertOLESTREAMToIStorage((LPOLESTREAM)&b, two, 0) == S_OK && b.at == b.len);
    c = drawn(two, &sz);
    checkv("OLE 1: drawn again", c == RGB(255, 0, 0), c);
    IStorage_Release(two);

    /* A static metafile. */
    m = CreateMetaFileA(0);
    SetWindowExtEx(m, 100, 100, 0);
    br = SelectObject(m, CreateSolidBrush(RGB(0, 0, 255)));
    PatBlt(m, 0, 0, 100, 100, PATCOPY);
    DeleteObject(SelectObject(m, br));
    mf = CloseMetaFile(m);
    n = GetMetaFileBitsEx(mf, sizeof bits, bits);
    DeleteMetaFile(mf);
    a.len = a.at = 0;
    addu(&a, 0x501); addu(&a, 3); adds(&a, "METAFILEPICT"); addu(&a, 1000); addu(&a, -2000);
    addu(&a, n + 8); add(&a, mp16, 8); add(&a, bits, n);
    stg = new_storage();
    check("OLE 1: a static metafile", OleConvertOLESTREAMToIStorage((LPOLESTREAM)&a, stg, 0) == S_OK);
    c = drawn(stg, &sz);
    checkv("OLE 1: the metafile is drawn", c == RGB(0, 0, 255), c);
    checkv("OLE 1: the metafile's size", sz.cx == 1000 && sz.cy == 2000, sz.cy);
    IStorage_Release(stg);

    a.len = a.at = 0;
    addu(&a, 0x501); addu(&a, 2); addu(&a, 300);
    stg = new_storage();
    check("OLE 1: a stream cut short", OleConvertOLESTREAMToIStorage((LPOLESTREAM)&a, stg, 0) == CONVERT10_E_OLESTREAM_GET);
    IStorage_Release(stg);
}

int main(int argc, char **argv)
{
    char b[80];
    WNDCLASSA wc = { 0 };
    cf_own = RegisterClipboardFormatA("CLIP32 own");
    cf_embed = RegisterClipboardFormatA("Embed Source");
    if (argc > 2 && !strcmp(argv[1], "child"))
        return in_child(argv[2]);
    OleInitialize(0);
    wc.lpfnWndProc = proc;
    wc.lpszClassName = "Clip32";
    RegisterClassA(&wc);
    wnd = CreateWindowA("Clip32", "", WS_OVERLAPPEDWINDOW, 0, 0, 10, 10, 0, 0, 0, 0);
    clipboard();
    pictures();
    ole();
    ole1();
    monikers();
    links();
    pasted();
    numbers();
    OleUninitialize();
    snprintf(b, sizeof b, "clip32 done: %d failure(s) in %d checks", failures, checks);
    say(b);
    return failures;
}
