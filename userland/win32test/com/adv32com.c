/* ADV32's checks of type libraries and out-of-process COM (W32OLE:
 * typelib.rs, typeinfo.rs, invoke.rs, rpc.rs, proxy.rs, stub.rs).
 * Included by adv32.c (its check() and say()).
 *
 * ADV32 carries two type libraries made by widl from adv32com.idl: an
 * MSFT one (TYPELIB resource 1) and an SLTG one (2). "ADV32 comserver"
 * is a local server of the Calc class (registered as LocalServer32 by
 * the checks); its ICalc is a dual interface the type library marshaler
 * serves, its IDispatch DispInvoke over the type info.
 */

/* A vtable's size or a method's offset, in slots. */
#define VT(n) ((n) * (int)sizeof(void *))

static const GUID LIBID_Adv32Com = {0x6b1f4d10, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};
static const GUID IID_ICalc = {0x6b1f4d11, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};
static const GUID CLSID_Calc = {0x6b1f4d12, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};
/* A class registered only in-process. */
static const GUID CLSID_Inproc = {0x6b1f4d13, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};

#define CALC_E_FAIL ((HRESULT)0x80040201)

typedef struct ICalc ICalc;
typedef struct ICalcVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(ICalc *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(ICalc *);
    ULONG (STDMETHODCALLTYPE *Release)(ICalc *);
    HRESULT (STDMETHODCALLTYPE *GetTypeInfoCount)(ICalc *, UINT *);
    HRESULT (STDMETHODCALLTYPE *GetTypeInfo)(ICalc *, UINT, LCID, ITypeInfo **);
    HRESULT (STDMETHODCALLTYPE *GetIDsOfNames)(ICalc *, REFIID, LPOLESTR *, UINT, LCID, DISPID *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(ICalc *, DISPID, REFIID, LCID, WORD, DISPPARAMS *, VARIANT *, EXCEPINFO *, UINT *);
    HRESULT (STDMETHODCALLTYPE *Add)(ICalc *, LONG, LONG, LONG *);
    HRESULT (STDMETHODCALLTYPE *Concat)(ICalc *, BSTR, BSTR, BSTR *);
    HRESULT (STDMETHODCALLTYPE *Echo)(ICalc *, VARIANT, VARIANT *);
    HRESULT (STDMETHODCALLTYPE *NewChild)(ICalc *, BSTR, ICalc **);
    HRESULT (STDMETHODCALLTYPE *get_Name)(ICalc *, BSTR *);
    HRESULT (STDMETHODCALLTYPE *put_Name)(ICalc *, BSTR);
    HRESULT (STDMETHODCALLTYPE *Fail)(ICalc *, BSTR);
    HRESULT (STDMETHODCALLTYPE *Sum)(ICalc *, SAFEARRAY *, LONG *);
    HRESULT (STDMETHODCALLTYPE *Swap)(ICalc *, LONG *, BSTR *);
    HRESULT (STDMETHODCALLTYPE *Pid)(ICalc *, LONG *);
    HRESULT (STDMETHODCALLTYPE *Call)(ICalc *, IDispatch *, LONG, VARIANT *);
    HRESULT (STDMETHODCALLTYPE *Scale)(ICalc *, double, LONG, double *);
} ICalcVtbl;
struct ICalc {
    const ICalcVtbl *lpVtbl;
};

typedef struct {
    ICalc iface;
    LONG refs;
    BSTR name;
} Calc;

/* ICalc's type info (its TKIND_DISPATCH view), for IDispatch. */
static ITypeInfo *calc_ti;
static int com_server_mode;
static LONG calc_objects;

static ICalc *calc_new(const WCHAR *name);

static HRESULT STDMETHODCALLTYPE calc_query(ICalc *t, REFIID iid, void **out)
{
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_IDispatch) || IsEqualGUID(iid, &IID_ICalc)) {
        *out = t;
        t->lpVtbl->AddRef(t);
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE calc_add_ref(ICalc *t)
{
    return InterlockedIncrement(&((Calc *)t)->refs);
}

static ULONG STDMETHODCALLTYPE calc_release(ICalc *t)
{
    Calc *c = (Calc *)t;
    LONG n = InterlockedDecrement(&c->refs);
    if (n == 0) {
        SysFreeString(c->name);
        free(c);
        /* A server ends with its last object. */
        if (InterlockedDecrement(&calc_objects) == 0 && com_server_mode)
            PostQuitMessage(0);
    }
    return n;
}

static HRESULT STDMETHODCALLTYPE calc_ti_count(ICalc *t, UINT *n)
{
    (void)t;
    *n = 1;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE calc_get_ti(ICalc *t, UINT i, LCID lcid, ITypeInfo **out)
{
    (void)t, (void)lcid;
    if (i != 0)
        return DISP_E_BADINDEX;
    ITypeInfo_AddRef(calc_ti);
    *out = calc_ti;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE calc_ids(ICalc *t, REFIID iid, LPOLESTR *names, UINT n, LCID lcid, DISPID *ids)
{
    (void)t, (void)iid, (void)lcid;
    return DispGetIDsOfNames(calc_ti, names, n, ids);
}

static HRESULT STDMETHODCALLTYPE calc_invoke(ICalc *t, DISPID id, REFIID iid, LCID lcid, WORD flags, DISPPARAMS *dp, VARIANT *res, EXCEPINFO *ei, UINT *argerr)
{
    (void)iid, (void)lcid;
    return DispInvoke(t, calc_ti, id, flags, dp, res, ei, argerr);
}

static HRESULT STDMETHODCALLTYPE calc_add(ICalc *t, LONG a, LONG b, LONG *r)
{
    (void)t;
    *r = a + b;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE calc_concat(ICalc *t, BSTR a, BSTR b, BSTR *r)
{
    UINT na = SysStringLen(a), nb = SysStringLen(b);
    (void)t;
    *r = SysAllocStringLen(NULL, na + nb);
    memcpy(*r, a, na * 2);
    memcpy(*r + na, b, nb * 2);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE calc_echo(ICalc *t, VARIANT v, VARIANT *r)
{
    (void)t;
    VariantInit(r);
    return VariantCopy(r, &v);
}

static HRESULT STDMETHODCALLTYPE calc_new_child(ICalc *t, BSTR name, ICalc **r)
{
    (void)t;
    *r = calc_new(name);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE calc_get_name(ICalc *t, BSTR *r)
{
    *r = SysAllocString(((Calc *)t)->name);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE calc_put_name(ICalc *t, BSTR v)
{
    SysFreeString(((Calc *)t)->name);
    ((Calc *)t)->name = SysAllocString(v);
    return S_OK;
}

/* Fails, with error info (as a safecall method raising an exception). */
static HRESULT STDMETHODCALLTYPE calc_fail(ICalc *t, BSTR msg)
{
    ICreateErrorInfo *cei;
    IErrorInfo *ei;
    (void)t;
    if (CreateErrorInfo(&cei) == S_OK) {
        ICreateErrorInfo_SetDescription(cei, msg);
        ICreateErrorInfo_SetSource(cei, L"Calc");
        ICreateErrorInfo_SetGUID(cei, &IID_ICalc);
        if (ICreateErrorInfo_QueryInterface(cei, &IID_IErrorInfo, (void **)&ei) == S_OK) {
            SetErrorInfo(0, ei);
            IErrorInfo_Release(ei);
        }
        ICreateErrorInfo_Release(cei);
    }
    return CALC_E_FAIL;
}

static HRESULT STDMETHODCALLTYPE calc_sum(ICalc *t, SAFEARRAY *a, LONG *r)
{
    LONG lo, hi, i, *d;
    (void)t;
    *r = 0;
    if (!a || SafeArrayGetLBound(a, 1, &lo) != S_OK || SafeArrayGetUBound(a, 1, &hi) != S_OK)
        return E_INVALIDARG;
    SafeArrayAccessData(a, (void **)&d);
    for (i = 0; i <= hi - lo; i++)
        *r += d[i];
    SafeArrayUnaccessData(a);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE calc_swap(ICalc *t, LONG *a, BSTR *b)
{
    (void)t;
    *a = *a * 10 + (LONG)SysStringLen(*b);
    SysFreeString(*b);
    *b = SysAllocString(L"swapped");
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE calc_pid(ICalc *t, LONG *r)
{
    (void)t;
    *r = (LONG)GetCurrentProcessId();
    return S_OK;
}

/* Calls back: the "Add" of the IDispatch given, with (a, a). */
static HRESULT STDMETHODCALLTYPE calc_call(ICalc *t, IDispatch *cb, LONG a, VARIANT *r)
{
    LPOLESTR name = L"Add";
    DISPID id;
    VARIANT args[2];
    DISPPARAMS dp = {args, NULL, 2, 0};
    HRESULT hr;
    (void)t;
    VariantInit(r);
    if (!cb)
        return E_POINTER;
    hr = IDispatch_GetIDsOfNames(cb, &IID_NULL, &name, 1, 0, &id);
    if (hr != S_OK)
        return hr;
    args[0].vt = args[1].vt = VT_I4;
    args[0].lVal = args[1].lVal = a;
    return IDispatch_Invoke(cb, id, &IID_NULL, 0, DISPATCH_METHOD, &dp, r, NULL, NULL);
}

static HRESULT STDMETHODCALLTYPE calc_scale(ICalc *t, double x, LONG by, double *r)
{
    (void)t;
    *r = x * by;
    return S_OK;
}

static const ICalcVtbl calc_vtbl = {
    calc_query, calc_add_ref, calc_release, calc_ti_count, calc_get_ti, calc_ids, calc_invoke,
    calc_add, calc_concat, calc_echo, calc_new_child, calc_get_name, calc_put_name, calc_fail,
    calc_sum, calc_swap, calc_pid, calc_call, calc_scale,
};

static ICalc *calc_new(const WCHAR *name)
{
    Calc *c = calloc(1, sizeof *c);
    c->iface.lpVtbl = &calc_vtbl;
    c->refs = 1;
    c->name = SysAllocString(name);
    InterlockedIncrement(&calc_objects);
    return &c->iface;
}

/* The class factory (static). */
static HRESULT STDMETHODCALLTYPE cf_query(IClassFactory *t, REFIID iid, void **out)
{
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_IClassFactory)) {
        *out = t;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE cf_add_ref(IClassFactory *t)
{
    (void)t;
    return 2;
}

static ULONG STDMETHODCALLTYPE cf_release(IClassFactory *t)
{
    (void)t;
    return 1;
}

static HRESULT STDMETHODCALLTYPE cf_create(IClassFactory *t, IUnknown *outer, REFIID iid, void **out)
{
    ICalc *c;
    HRESULT hr;
    (void)t;
    *out = NULL;
    if (outer)
        return CLASS_E_NOAGGREGATION;
    c = calc_new(L"first");
    hr = c->lpVtbl->QueryInterface(c, iid, out);
    c->lpVtbl->Release(c);
    return hr;
}

static HRESULT STDMETHODCALLTYPE cf_lock(IClassFactory *t, BOOL lock)
{
    (void)t, (void)lock;
    return S_OK;
}

static const IClassFactoryVtbl cf_vtbl = {cf_query, cf_add_ref, cf_release, cf_create, cf_lock};
static IClassFactory calc_factory = {(IClassFactoryVtbl *)&cf_vtbl};

static HRESULT load_own_typelib(const WCHAR *suffix, ITypeLib **tl)
{
    WCHAR path[MAX_PATH + 4];
    GetModuleFileNameW(NULL, path, MAX_PATH);
    lstrcatW(path, suffix);
    return LoadTypeLib(path, tl);
}

static int wstr_is(BSTR b, const WCHAR *s);

/* Objects whose interfaces OLE32's own proxies serve, for com_own_proxies:
   a stream, a storage and a data object (the data cache). */
static const GUID CLSID_Own[3] = {
    {0x6b1f4d31, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}},
    {0x6b1f4d32, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}},
    {0x6b1f4d33, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}},
};
static IUnknown *own_obj[3];
static DWORD own_rot[3];

static void own_register(void)
{
    static const WCHAR *names[] = {L"First", L"The second stream"};
    ILockBytes *lb = NULL;
    IStream *s;
    IDataObject *d = NULL;
    FORMATETC f = {CF_TEXT, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    int i;

    CreateStreamOnHGlobal(NULL, TRUE, (IStream **)&own_obj[0]);
    CreateILockBytesOnHGlobal(NULL, TRUE, &lb);
    StgCreateDocfileOnILockBytes(lb, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, (IStorage **)&own_obj[1]);
    for (i = 0; own_obj[1] && i < 2; i++) {
        if (IStorage_CreateStream((IStorage *)own_obj[1], names[i], STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &s) == S_OK) {
            IStream_Write(s, "0123456789", 5 + 5 * i, NULL);
            IStream_Release(s);
        }
    }
    if (CreateDataCache(NULL, &CLSID_NULL, &IID_IDataObject, (void **)&d) == S_OK) {
        IOleCache *c;
        STGMEDIUM m = {TYMED_HGLOBAL};
        if (IDataObject_QueryInterface(d, &IID_IOleCache, (void **)&c) == S_OK) {
            DWORD conn;
            BITMAPINFOHEADER *h;
            m.hGlobal = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, sizeof *h + 4);
            h = GlobalLock(m.hGlobal);
            h->biSize = sizeof *h;
            h->biWidth = h->biHeight = h->biPlanes = 1;
            h->biBitCount = 24;
            strcpy((char *)(h + 1), "rgb");
            GlobalUnlock(m.hGlobal);
            f.cfFormat = CF_DIB;
            IOleCache_Cache(c, &f, ADVF_PRIMEFIRST, &conn);
            IOleCache_SetData(c, &f, &m, TRUE);
            IOleCache_Release(c);
        }
        own_obj[2] = (IUnknown *)d;
    }
    for (i = 0; i < 3; i++)
        if (own_obj[i])
            RegisterActiveObject(own_obj[i], &CLSID_Own[i], ACTIVEOBJECT_STRONG, &own_rot[i]);
}

static void own_revoke(void)
{
    int i;
    for (i = 0; i < 3; i++)
        if (own_obj[i]) {
            RevokeActiveObject(own_rot[i], NULL);
            IUnknown_Release(own_obj[i]);
        }
}

/* The other side, while the server runs. */
static void com_own_proxies(void)
{
    IUnknown *u = NULL;
    IStream *s = NULL;
    IStorage *g = NULL;
    IDataObject *d = NULL;
    STATSTG st, two[4];
    ULARGE_INTEGER at, size;
    LARGE_INTEGER to;
    char b[32] = {0};
    ULONG n = 0;
    HRESULT hr;

    check("a stream of the server's", GetActiveObject(&CLSID_Own[0], NULL, &u) == S_OK && u
        && IUnknown_QueryInterface(u, &IID_IStream, (void **)&s) == S_OK && s);
    if (s) {
        check("IStream::Write", IStream_Write(s, "between the two", 15, &n) == S_OK && n == 15);
        to.QuadPart = -7;
        check("IStream::Seek from the end", IStream_Seek(s, to, STREAM_SEEK_CUR, &at) == S_OK && at.QuadPart == 8);
        check("IStream::Read", IStream_Read(s, b, 20, &n) >= S_OK && n == 7 && !strcmp(b, "the two"));
        size.QuadPart = 4;
        memset(&st, 0xcc, sizeof st);
        check("IStream::SetSize, Stat", IStream_SetSize(s, size) == S_OK && IStream_Stat(s, &st, STATFLAG_NONAME) == S_OK
            && st.type == STGTY_STREAM && st.cbSize.QuadPart == 4 && st.pwcsName == NULL);
        IStream_Release(s);
    }
    if (u)
        IUnknown_Release(u);
    u = NULL;
    check("a storage of the server's", GetActiveObject(&CLSID_Own[1], NULL, &u) == S_OK && u
        && IUnknown_QueryInterface(u, &IID_IStorage, (void **)&g) == S_OK && g);
    if (g) {
        IEnumSTATSTG *e = NULL;
        check("IStorage::EnumElements, Next(4)", IStorage_EnumElements(g, 0, NULL, 0, &e) == S_OK && e
            && IEnumSTATSTG_Next(e, 4, two, &n) == S_FALSE && n == 2);
        if (n == 2) {
            int k = two[0].cbSize.QuadPart == 5 ? 0 : 1;
            check("...its two streams", wstr_is(two[k].pwcsName, L"First") && two[k].type == STGTY_STREAM && two[k].cbSize.QuadPart == 5
                && wstr_is(two[1 - k].pwcsName, L"The second stream") && two[1 - k].cbSize.QuadPart == 10);
            CoTaskMemFree(two[0].pwcsName);
            CoTaskMemFree(two[1].pwcsName);
        }
        if (e)
            IEnumSTATSTG_Release(e);
        s = NULL;
        memset(b, 0, sizeof b);
        check("IStorage::OpenStream", IStorage_OpenStream(g, L"First", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == S_OK && s
            && IStream_Read(s, b, 9, &n) >= S_OK && n == 5 && !strcmp(b, "01234"));
        if (s)
            IStream_Release(s);
        check("IStorage::Stat", IStorage_SetClass(g, &CLSID_Own[1]) == S_OK && IStorage_Stat(g, &st, STATFLAG_NONAME) == S_OK
            && st.type == STGTY_STORAGE && IsEqualGUID(&st.clsid, &CLSID_Own[1]));
        IStorage_Release(g);
    }
    if (u)
        IUnknown_Release(u);
    u = NULL;
    check("a data object of the server's", GetActiveObject(&CLSID_Own[2], NULL, &u) == S_OK && u
        && IUnknown_QueryInterface(u, &IID_IDataObject, (void **)&d) == S_OK && d);
    if (d) {
        FORMATETC f = {0, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL}, got[3];
        STGMEDIUM m;
        IEnumFORMATETC *e = NULL;
        f.cfFormat = CF_DIB;
        memset(&m, 0xcc, sizeof m);
        hr = IDataObject_GetData(d, &f, &m);
        checkv("IDataObject::GetData", hr == S_OK && m.tymed == TYMED_HGLOBAL && m.pUnkForRelease == NULL && !strcmp((char *)GlobalLock(m.hGlobal) + sizeof(BITMAPINFOHEADER), "rgb"), hr);
        if (hr == S_OK) {
            GlobalUnlock(m.hGlobal);
            ReleaseStgMedium(&m);
        }
        f.cfFormat = CF_TEXT;
        check("IDataObject::QueryGetData: another format", IDataObject_QueryGetData(d, &f) != S_OK);
        if (IDataObject_EnumFormatEtc(d, DATADIR_GET, &e) == S_OK && e) {
            check("IEnumFORMATETC::Next(3)", IEnumFORMATETC_Next(e, 3, got, &n) == S_FALSE && n == 1 && got[0].ptd == NULL
                && got[0].cfFormat == CF_DIB && got[0].lindex == -1 && got[0].tymed == TYMED_HGLOBAL);
            IEnumFORMATETC_Release(e);
        }
        IDataObject_Release(d);
    }
    if (u)
        IUnknown_Release(u);
}

/* "ADV32 comserver" (started by COM with -Embedding after it). */
static int comserver(void)
{
    ITypeLib *tl;
    DWORD cookie = 0, rot = 0;
    MSG msg;
    WCHAR self[MAX_PATH];
    char b[96];

    CoInitialize(NULL);
    if (load_own_typelib(L"", &tl) != S_OK || ITypeLib_GetTypeInfoOfGuid(tl, &IID_ICalc, &calc_ti) != S_OK) {
        say("comserver: no type library");
        return 1;
    }
    GetModuleFileNameW(NULL, self, MAX_PATH);
    RegisterTypeLib(tl, self, NULL);
    com_server_mode = 1;
    if (CoRegisterClassObject(&CLSID_Calc, (IUnknown *)&calc_factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE, &cookie) != S_OK) {
        say("comserver: CoRegisterClassObject failed");
        return 1;
    }
    /* The class object is the running object of the class too. */
    RegisterActiveObject((IUnknown *)&calc_factory, &CLSID_Calc, ACTIVEOBJECT_WEAK, &rot);
    own_register();
    while (GetMessageW(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    own_revoke();
    RevokeActiveObject(rot, NULL);
    CoRevokeClassObject(cookie);
    snprintf(b, sizeof b, "comserver %lu: done", (unsigned long)GetCurrentProcessId());
    say(b);
    CoUninitialize();
    return 0;
}

static int wstr_is(BSTR b, const WCHAR *s)
{
    return b && !wcscmp(b, s);
}

/* Type libraries and ITypeInfo::Invoke in this process. */
static void com_types(void)
{
    ITypeLib *tl = NULL, *tl2 = NULL, *old = NULL;
    ITypeInfo *ti = NULL, *twin = NULL, *base = NULL, *oti = NULL;
    TYPEATTR *ta;
    TLIBATTR *la;
    FUNCDESC *fd;
    HREFTYPE h;
    BSTR name = NULL, doc = NULL, names[4];
    UINT got = 0, i;
    DISPID ids[2];
    LPOLESTR want[2] = {L"concat", L"B"};
    VARIANT args[2], res;
    DISPPARAMS dp = {args, NULL, 2, 0};
    DISPID put = DISPID_PROPERTYPUT;
    EXCEPINFO ei;
    ICalc *c;
    IUnknown *u = NULL;
    IDispatch *d = NULL;
    HRESULT hr;
    WCHAR self[MAX_PATH];
    DWORD cookie;
    int found;

    hr = load_own_typelib(L"", &tl);
    checkv("LoadTypeLib of an EXE (TYPELIB 1, MSFT)", hr == S_OK && tl, hr);
    if (hr != S_OK)
        return;
    check("ITypeLib::GetLibAttr", ITypeLib_GetLibAttr(tl, &la) == S_OK && IsEqualGUID(&la->guid, &LIBID_Adv32Com)
        && la->wMajorVerNum == 1 && la->wMinorVerNum == 2 && la->syskind == (sizeof(void *) == 8 ? SYS_WIN64 : SYS_WIN32));
    ITypeLib_ReleaseTLibAttr(tl, la);
    check("ITypeLib::GetTypeInfoCount", ITypeLib_GetTypeInfoCount(tl) == 2);
    check("ITypeLib::GetDocumentation(-1)", ITypeLib_GetDocumentation(tl, -1, &name, &doc, NULL, NULL) == S_OK
        && wstr_is(name, L"Adv32Com") && wstr_is(doc, L"ADV32 test server"));
    SysFreeString(name);
    SysFreeString(doc);
    hr = ITypeLib_GetTypeInfoOfGuid(tl, &IID_ICalc, &ti);
    checkv("GetTypeInfoOfGuid(ICalc)", hr == S_OK && ti, hr);
    if (hr != S_OK)
        return;
    check("a dual interface: its TKIND_DISPATCH view", ITypeInfo_GetTypeAttr(ti, &ta) == S_OK && ta->typekind == TKIND_DISPATCH
        && (ta->wTypeFlags & TYPEFLAG_FDUAL) && IsEqualGUID(&ta->guid, &IID_ICalc) && ta->cFuncs == 19); /* (all the vtable's) */
    ITypeInfo_ReleaseTypeAttr(ti, ta);
    check("its base is IDispatch (stdole2's, built in)", ITypeInfo_GetRefTypeOfImplType(ti, 0, &h) == S_OK
        && ITypeInfo_GetRefTypeInfo(ti, h, &base) == S_OK && ITypeInfo_GetTypeAttr(base, &ta) == S_OK
        && IsEqualGUID(&ta->guid, &IID_IDispatch) && ta->cFuncs == 4);
    if (base) {
        ITypeInfo_ReleaseTypeAttr(base, ta);
        ITypeInfo_Release(base);
    }
    check("GetRefTypeOfImplType(-1): its TKIND_INTERFACE view", ITypeInfo_GetRefTypeOfImplType(ti, -1, &h) == S_OK
        && ITypeInfo_GetRefTypeInfo(ti, h, &twin) == S_OK && ITypeInfo_GetTypeAttr(twin, &ta) == S_OK
        && ta->typekind == TKIND_INTERFACE && ta->cbSizeVft == VT(19));
    if (!twin)
        return;
    ITypeInfo_ReleaseTypeAttr(twin, ta);
    base = NULL;
    check("the interface view's base: IDispatch's interface", ITypeInfo_GetRefTypeOfImplType(twin, 0, &h) == S_OK
        && ITypeInfo_GetRefTypeInfo(twin, h, &base) == S_OK && ITypeInfo_GetTypeAttr(base, &ta) == S_OK
        && IsEqualGUID(&ta->guid, &IID_IDispatch) && ta->typekind == TKIND_INTERFACE);
    if (base) {
        ITypeInfo_ReleaseTypeAttr(base, ta);
        ITypeInfo_Release(base);
    }
    check("the interface view's FUNCDESC: [retval] a parameter", ITypeInfo_GetFuncDesc(twin, 0, &fd) == S_OK
        && fd->memid == 1 && fd->oVft == VT(7) && fd->cParams == 3 && fd->elemdescFunc.tdesc.vt == VT_HRESULT
        && fd->lprgelemdescParam[2].tdesc.vt == VT_PTR && fd->lprgelemdescParam[2].tdesc.lptdesc->vt == VT_I4
        && (fd->lprgelemdescParam[2].paramdesc.wParamFlags & PARAMFLAG_FRETVAL));
    ITypeInfo_ReleaseFuncDesc(twin, fd);
    check("the dispatch view's FUNCDESC: [retval] the result", ITypeInfo_GetFuncDesc(ti, 7, &fd) == S_OK
        && fd->funckind == FUNC_DISPATCH && fd->cParams == 2 && fd->elemdescFunc.tdesc.vt == VT_I4);
    ITypeInfo_ReleaseFuncDesc(ti, fd);
    check("the dispatch view: IDispatch's functions first", ITypeInfo_GetFuncDesc(ti, 0, &fd) == S_OK
        && ITypeInfo_GetNames(ti, fd->memid, names, 1, &got) == S_OK && wstr_is(names[0], L"QueryInterface"));
    SysFreeString(names[0]);
    /* (Its first parameter, a GUID: the base's reference.) */
    base = NULL;
    check("an inherited function's reference", fd->cParams > 0 && fd->lprgelemdescParam[0].tdesc.vt == VT_PTR
        && fd->lprgelemdescParam[0].tdesc.lptdesc->vt == VT_USERDEFINED
        && ITypeInfo_GetRefTypeInfo(ti, fd->lprgelemdescParam[0].tdesc.lptdesc->hreftype, &base) == S_OK
        && ITypeInfo_GetDocumentation(base, MEMBERID_NIL, &name, NULL, NULL, NULL) == S_OK && wstr_is(name, L"GUID"));
    if (base) {
        SysFreeString(name);
        ITypeInfo_Release(base);
    }
    ITypeInfo_ReleaseFuncDesc(ti, fd);
    check("the interface view's GetRefTypeOfImplType(-1): the dispatch view", ITypeInfo_GetRefTypeOfImplType(twin, -1, &h) == S_OK
        && ITypeInfo_GetRefTypeInfo(twin, h, &base) == S_OK && base == ti);
    if (base)
        ITypeInfo_Release(base);
    found = ITypeInfo_GetFuncDesc(twin, 11, &fd) == S_OK && fd->cParams == 3
        && (fd->lprgelemdescParam[1].paramdesc.wParamFlags & (PARAMFLAG_FOPT | PARAMFLAG_FHASDEFAULT)) == (PARAMFLAG_FOPT | PARAMFLAG_FHASDEFAULT)
        && fd->lprgelemdescParam[1].paramdesc.pparamdescex
        && fd->lprgelemdescParam[1].paramdesc.pparamdescex->varDefaultValue.lVal == 2
        && fd->lprgelemdescParam[0].tdesc.vt == VT_R8;
    check("a default value (Scale's by = 2)", found);
    ITypeInfo_ReleaseFuncDesc(twin, fd);
    check("GetNames: the dispatch view hides [retval]", ITypeInfo_GetNames(ti, 1, names, 4, &got) == S_OK && got == 3
        && wstr_is(names[0], L"Add") && wstr_is(names[2], L"b"));
    for (i = 0; i < got; i++)
        SysFreeString(names[i]);
    hr = ITypeInfo_GetIDsOfNames(ti, want, 2, ids);
    check("GetIDsOfNames: a member and its parameter, any case", hr == S_OK && ids[0] == 2 && ids[1] == 1);
    check("ITypeInfo::GetDocumentation(MEMBERID_NIL)", ITypeInfo_GetDocumentation(ti, MEMBERID_NIL, &name, &doc, NULL, NULL) == S_OK
        && wstr_is(name, L"ICalc") && wstr_is(doc, L"A calculator"));
    SysFreeString(name);
    SysFreeString(doc);

    /* ITypeInfo::Invoke on an object (arguments converted). */
    calc_ti = ti;
    c = calc_new(L"local");
    VariantInit(&res);
    args[1].vt = VT_I4;
    args[1].lVal = 3;
    args[0].vt = VT_BSTR;
    args[0].bstrVal = SysAllocString(L"4");
    hr = ITypeInfo_Invoke(ti, c, 1, DISPATCH_METHOD, &dp, &res, NULL, NULL);
    check("ITypeInfo::Invoke: Add(3, \"4\") converts", hr == S_OK && res.vt == VT_I4 && res.lVal == 7);
    VariantClear(&args[0]);
    args[0].vt = VT_BSTR;
    args[0].bstrVal = SysAllocString(L"renamed");
    dp.cArgs = 1;
    dp.cNamedArgs = 1;
    dp.rgdispidNamedArgs = &put;
    hr = DispInvoke(c, ti, 5, DISPATCH_PROPERTYPUT, &dp, NULL, NULL, NULL);
    VariantClear(&args[0]);
    dp.cArgs = 0;
    dp.cNamedArgs = 0;
    hr = DispInvoke(c, ti, 5, DISPATCH_PROPERTYGET, &dp, &res, NULL, NULL);
    check("DispInvoke: a property put, then get", hr == S_OK && res.vt == VT_BSTR && wstr_is(res.bstrVal, L"renamed"));
    VariantClear(&res);
    args[0].vt = VT_R8;
    args[0].dblVal = 1.5;
    dp.cArgs = 1;
    hr = DispInvoke(c, ti, 11, DISPATCH_METHOD, &dp, &res, NULL, NULL);
    check("DispInvoke: an optional argument's default", hr == S_OK && res.vt == VT_R8 && res.dblVal == 3.0);
    args[0].vt = VT_BSTR;
    args[0].bstrVal = SysAllocString(L"boom");
    memset(&ei, 0, sizeof ei);
    hr = DispInvoke(c, ti, 6, DISPATCH_METHOD, &dp, &res, &ei, NULL);
    check("DispInvoke: a failure is DISP_E_EXCEPTION with its error info", hr == DISP_E_EXCEPTION && ei.scode == CALC_E_FAIL
        && wstr_is(ei.bstrDescription, L"boom") && wstr_is(ei.bstrSource, L"Calc"));
    SysFreeString(ei.bstrDescription);
    SysFreeString(ei.bstrSource);
    SysFreeString(ei.bstrHelpFile);
    VariantClear(&args[0]);
    dp.cArgs = 0;
    hr = DispInvoke(c, ti, 1, DISPATCH_METHOD, &dp, &res, NULL, NULL);
    check("DispInvoke: too few arguments", hr == DISP_E_PARAMNOTOPTIONAL || hr == DISP_E_BADPARAMCOUNT);
    hr = CreateStdDispatch(NULL, c, ti, &u);
    check("CreateStdDispatch", hr == S_OK && u && IUnknown_QueryInterface(u, &IID_IDispatch, (void **)&d) == S_OK);
    if (d) {
        LPOLESTR add = L"ADD";
        DISPID id = 0;
        args[1].vt = args[0].vt = VT_I4;
        args[1].lVal = 4;
        args[0].lVal = 5;
        dp.cArgs = 2;
        check("its GetIDsOfNames and Invoke", IDispatch_GetIDsOfNames(d, &IID_NULL, &add, 1, 0, &id) == S_OK && id == 1
            && IDispatch_Invoke(d, id, &IID_NULL, 0, DISPATCH_METHOD, &dp, &res, NULL, NULL) == S_OK && res.lVal == 9);
        IDispatch_Release(d);
    }
    if (u)
        IUnknown_Release(u);

    /* The running object table and classes in this process. */
    check("RegisterActiveObject", RegisterActiveObject((IUnknown *)c, &CLSID_Inproc, ACTIVEOBJECT_STRONG, &cookie) == S_OK);
    u = NULL;
    check("GetActiveObject in the same process: the object", GetActiveObject(&CLSID_Inproc, NULL, &u) == S_OK && u == (IUnknown *)c);
    if (u)
        IUnknown_Release(u);
    check("RevokeActiveObject", RevokeActiveObject(cookie, NULL) == S_OK && GetActiveObject(&CLSID_Inproc, NULL, &u) == MK_E_UNAVAILABLE);
    check("CoRegisterClassObject (in-process)", CoRegisterClassObject(&CLSID_Inproc, (IUnknown *)&calc_factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE, &cookie) == S_OK);
    u = NULL;
    hr = CoCreateInstance(&CLSID_Inproc, NULL, CLSCTX_INPROC_SERVER, &IID_ICalc, (void **)&u);
    check("CoCreateInstance of it", hr == S_OK && u);
    if (u)
        IUnknown_Release(u);
    check("CoRevokeClassObject", CoRevokeClassObject(cookie) == S_OK
        && CoCreateInstance(&CLSID_Inproc, NULL, CLSCTX_INPROC_SERVER, &IID_ICalc, (void **)&u) == REGDB_E_CLASSNOTREG);
    c->lpVtbl->Release(c);

    /* Registration. */
    GetModuleFileNameW(NULL, self, MAX_PATH);
    check("RegisterTypeLib", RegisterTypeLib(tl, self, NULL) == S_OK);
    name = NULL;
    check("QueryPathOfRegTypeLib", QueryPathOfRegTypeLib(&LIBID_Adv32Com, 1, 0, 0, &name) == S_OK && name && !lstrcmpiW(name, self));
    SysFreeString(name);
    name = NULL;
    check("QueryPathOfRegTypeLib(stdole 2.0): STDOLE2.TLB, which loads", QueryPathOfRegTypeLib(&IID_StdOle, 2, 0, 0, &name) == S_OK
        && name && wcsstr(name, L"STDOLE2.TLB") && LoadTypeLib(name, &tl2) == S_OK && ITypeLib_GetTypeInfoCount(tl2) >= 5);
    SysFreeString(name);
    if (tl2)
        ITypeLib_Release(tl2);
    tl2 = NULL;
    check("LoadRegTypeLib: the same library", LoadRegTypeLib(&LIBID_Adv32Com, 1, 2, 0, &tl2) == S_OK && tl2 == tl);
    if (tl2)
        ITypeLib_Release(tl2);
    {
        HKEY k;
        WCHAR v[64];
        LONG n = sizeof v;
        check("RegisterTypeLib: HKCR\\Interface\\{ICalc}\\ProxyStubClsid32 the marshaler",
            RegOpenKeyW(HKEY_CLASSES_ROOT, L"Interface\\{6B1F4D11-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\ProxyStubClsid32", &k) == ERROR_SUCCESS
            && RegQueryValueW(k, NULL, v, &n) == ERROR_SUCCESS && !lstrcmpiW(v, L"{00020424-0000-0000-C000-000000000046}"));
        RegCloseKey(k);
    }

    /* The SLTG library (TYPELIB 2). */
    hr = load_own_typelib(L"\\2", &old);
    checkv("LoadTypeLib of FILE\\2 (SLTG)", hr == S_OK && old, hr);
    if (old) {
        check("SLTG: its types", ITypeLib_GetTypeInfoCount(old) == 4 && ITypeLib_GetTypeInfoOfGuid(old, &IID_ICalc, &oti) == S_OK);
        if (oti) {
            check("SLTG: the interface", ITypeInfo_GetTypeAttr(oti, &ta) == S_OK && ta->typekind == TKIND_INTERFACE && ta->cFuncs == 11);
            ITypeInfo_ReleaseTypeAttr(oti, ta);
            found = ITypeInfo_GetFuncDesc(oti, 10, &fd) == S_OK && fd->memid == 11 && fd->oVft == VT(17) && fd->cParams == 3
                && fd->lprgelemdescParam[0].tdesc.vt == VT_R8 && fd->lprgelemdescParam[2].tdesc.vt == VT_PTR
                && (fd->lprgelemdescParam[2].paramdesc.wParamFlags & (PARAMFLAG_FOUT | PARAMFLAG_FRETVAL)) == (PARAMFLAG_FOUT | PARAMFLAG_FRETVAL)
                && fd->cParamsOpt == 1;
            check("SLTG: a function's parameters", found);
            ITypeInfo_ReleaseFuncDesc(oti, fd);
            check("SLTG: names", ITypeInfo_GetNames(oti, 8, names, 4, &got) == S_OK && got == 3
                && wstr_is(names[0], L"Swap") && wstr_is(names[2], L"b"));
            for (i = 0; i < got; i++)
                SysFreeString(names[i]);
            check("SLTG: its base, in the library", ITypeInfo_GetRefTypeOfImplType(oti, 0, &h) == S_OK
                && ITypeInfo_GetRefTypeInfo(oti, h, &base) == S_OK && ITypeInfo_GetTypeAttr(base, &ta) == S_OK
                && IsEqualGUID(&ta->guid, &IID_IDispatch) && ta->cFuncs == 4);
            if (base) {
                ITypeInfo_ReleaseTypeAttr(base, ta);
                ITypeInfo_Release(base);
            }
            ITypeInfo_Release(oti);
        }
        ITypeLib_Release(old);
    }
    ITypeInfo_Release(twin);
    ITypeLib_Release(tl);
}

/* The program com_remote's server is, if not this one. */
static WCHAR com_server[MAX_PATH];

/* A Calc in another process (ADV32 comserver). */
static void com_remote(void)
{
    ICalc *c = NULL, *kid = NULL, *c3 = NULL, *cb;
    IDispatch *d = NULL;
    IUnknown *u = NULL;
    IClassFactory *cf = NULL;
    ITypeInfo *ti = NULL;
    TYPEATTR *ta;
    IErrorInfo *err = NULL;
    BSTR a, b, r = NULL;
    LONG n = 0, pid = 0, x;
    double dd = 0;
    VARIANT v, res, args[2];
    DISPPARAMS dp = {args, NULL, 0, 0};
    EXCEPINFO ei;
    SAFEARRAY *sa;
    LPOLESTR add = L"Add";
    DISPID id = 0;
    HRESULT hr;
    HKEY k;
    WCHAR self[MAX_PATH], cmd[MAX_PATH + 16];
    static const GUID nobody = {0x6b1f4d1f, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};

    GetModuleFileNameW(NULL, self, MAX_PATH);
    if (com_server[0])
        lstrcpyW(self, com_server);
    wsprintfW(cmd, L"\"%s\" comserver", self);
    RegCreateKeyW(HKEY_CLASSES_ROOT, L"CLSID\\{6B1F4D12-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\LocalServer32", &k);
    RegSetValueExW(k, NULL, 0, REG_SZ, (const BYTE *)cmd, (lstrlenW(cmd) + 1) * 2);
    RegCloseKey(k);

    hr = CoCreateInstance(&nobody, NULL, CLSCTX_LOCAL_SERVER, &IID_IUnknown, (void **)&u);
    checkv("CoCreateInstance(CLSCTX_LOCAL_SERVER): not registered", hr == REGDB_E_CLASSNOTREG, hr);
    hr = CoCreateInstance(&CLSID_Calc, NULL, CLSCTX_LOCAL_SERVER, &IID_ICalc, (void **)&c);
    checkv("CoCreateInstance(CLSCTX_LOCAL_SERVER) starts the server", hr == S_OK && c, hr);
    if (!c)
        return;
    check("the object is in another process", c->lpVtbl->Pid(c, &pid) == S_OK && pid != 0 && pid != (LONG)GetCurrentProcessId());
    check("ICalc::Add", c->lpVtbl->Add(c, 2, 3, &n) == S_OK && n == 5);
    a = SysAllocString(L"ab");
    b = SysAllocString(L"cd");
    check("ICalc::Concat: BSTRs", c->lpVtbl->Concat(c, a, b, &r) == S_OK && wstr_is(r, L"abcd"));
    SysFreeString(r);
    check("ICalc::Scale: a double", c->lpVtbl->Scale(c, 1.5, 4, &dd) == S_OK && dd == 6.0);
    v.vt = VT_BSTR;
    v.bstrVal = a;
    VariantInit(&res);
    check("ICalc::Echo: a VARIANT", c->lpVtbl->Echo(c, v, &res) == S_OK && res.vt == VT_BSTR && wstr_is(res.bstrVal, L"ab"));
    VariantClear(&res);
    sa = SafeArrayCreateVector(VT_I4, 0, 4);
    for (x = 0; x < 4; x++)
        SafeArrayPutElement(sa, &x, &x);
    check("ICalc::Sum: a SAFEARRAY", c->lpVtbl->Sum(c, sa, &n) == S_OK && n == 6);
    v.vt = VT_ARRAY | VT_I4;
    v.parray = sa;
    check("ICalc::Echo: an array in a VARIANT", c->lpVtbl->Echo(c, v, &res) == S_OK && res.vt == (VT_ARRAY | VT_I4)
        && SafeArrayGetElement(res.parray, &(LONG){3}, &x) == S_OK && x == 3);
    VariantClear(&res);
    SafeArrayDestroy(sa);
    check("ICalc::put_Name, get_Name", c->lpVtbl->put_Name(c, b) == S_OK && c->lpVtbl->get_Name(c, &r) == S_OK && wstr_is(r, L"cd"));
    SysFreeString(r);
    n = 4;
    r = SysAllocString(L"xyz");
    check("ICalc::Swap: [in, out] values", c->lpVtbl->Swap(c, &n, &r) == S_OK && n == 43 && wstr_is(r, L"swapped"));
    SysFreeString(r);
    check("ICalc::NewChild: an object returned is a proxy", c->lpVtbl->NewChild(c, a, &kid) == S_OK && kid && kid != c
        && kid->lpVtbl->get_Name(kid, &r) == S_OK && wstr_is(r, L"ab") && kid->lpVtbl->Pid(kid, &n) == S_OK && n == pid);
    SysFreeString(r);
    if (kid)
        kid->lpVtbl->Release(kid);
    r = SysAllocString(L"boom");
    SetErrorInfo(0, NULL);
    hr = c->lpVtbl->Fail(c, r);
    check("ICalc::Fail: its HRESULT and error info", hr == CALC_E_FAIL && GetErrorInfo(0, &err) == S_OK && err);
    if (err) {
        BSTR desc = NULL;
        check("the error info's description", IErrorInfo_GetDescription(err, &desc) == S_OK && wstr_is(desc, L"boom"));
        SysFreeString(desc);
        IErrorInfo_Release(err);
    }
    check("a proxy's identity: QueryInterface(IUnknown) twice, the same", c->lpVtbl->QueryInterface(c, &IID_IUnknown, (void **)&u) == S_OK
        && IUnknown_QueryInterface(u, &IID_ICalc, (void **)&c3) == S_OK && c3 == c);
    if (c3)
        c3->lpVtbl->Release(c3);
    if (u)
        IUnknown_Release(u);

    /* Late binding through the IDispatch proxy. */
    hr = c->lpVtbl->QueryInterface(c, &IID_IDispatch, (void **)&d);
    check("QueryInterface(IDispatch)", hr == S_OK && d);
    if (d) {
        check("IDispatch::GetIDsOfNames", IDispatch_GetIDsOfNames(d, &IID_NULL, &add, 1, 0, &id) == S_OK && id == 1);
        args[1].vt = VT_I4;
        args[1].lVal = 20;
        args[0].vt = VT_I2;
        args[0].iVal = 22;
        dp.cArgs = 2;
        check("IDispatch::Invoke: Add", IDispatch_Invoke(d, id, &IID_NULL, 0, DISPATCH_METHOD, &dp, &res, NULL, NULL) == S_OK
            && res.vt == VT_I4 && res.lVal == 42);
        n = 5;
        a = SysAllocString(L"q");
        args[1].vt = VT_BYREF | VT_I4;
        args[1].plVal = &n;
        args[0].vt = VT_BYREF | VT_BSTR;
        args[0].pbstrVal = &a;
        check("IDispatch::Invoke: by-reference arguments come back", IDispatch_Invoke(d, 8, &IID_NULL, 0, DISPATCH_METHOD, &dp, NULL, NULL, NULL) == S_OK
            && n == 51 && wstr_is(a, L"swapped"));
        SysFreeString(a);
        args[0].vt = VT_BSTR;
        args[0].bstrVal = SysAllocString(L"boom");
        dp.cArgs = 1;
        memset(&ei, 0, sizeof ei);
        hr = IDispatch_Invoke(d, 6, &IID_NULL, 0, DISPATCH_METHOD, &dp, &res, &ei, NULL);
        check("IDispatch::Invoke: an exception's EXCEPINFO", hr == DISP_E_EXCEPTION && ei.scode == CALC_E_FAIL && wstr_is(ei.bstrDescription, L"boom"));
        SysFreeString(ei.bstrDescription);
        SysFreeString(ei.bstrSource);
        SysFreeString(ei.bstrHelpFile);
        VariantClear(&args[0]);
        dp.cArgs = 0;
        check("IDispatch::Invoke: a property", IDispatch_Invoke(d, 5, &IID_NULL, 0, DISPATCH_PROPERTYGET, &dp, &res, NULL, NULL) == S_OK
            && res.vt == VT_BSTR && wstr_is(res.bstrVal, L"cd"));
        VariantClear(&res);
        check("IDispatch::GetTypeInfo: the library here", IDispatch_GetTypeInfo(d, 0, 0, &ti) == S_OK && ti
            && ITypeInfo_GetTypeAttr(ti, &ta) == S_OK && IsEqualGUID(&ta->guid, &IID_ICalc));
        if (ti) {
            ITypeInfo_ReleaseTypeAttr(ti, ta);
            ITypeInfo_Release(ti);
        }
        IDispatch_Release(d);
    }

    /* A call back into this process while the server's call runs. */
    cb = calc_new(L"callback");
    check("ICalc::Call: the server calls this process back", c->lpVtbl->Call(c, (IDispatch *)cb, 21, &res) == S_OK
        && res.vt == VT_I4 && res.lVal == 42);
    VariantClear(&res);
    cb->lpVtbl->Release(cb);

    /* The server's running object (its class object), and its class object. */
    u = NULL;
    hr = GetActiveObject(&CLSID_Calc, NULL, &u);
    check("GetActiveObject: another process's object", hr == S_OK && u && IUnknown_QueryInterface(u, &IID_IClassFactory, (void **)&cf) == S_OK);
    if (cf) {
        check("its IClassFactory::CreateInstance", IClassFactory_CreateInstance(cf, NULL, &IID_ICalc, (void **)&c3) == S_OK && c3
            && c3->lpVtbl->Pid(c3, &n) == S_OK && n == pid);
        if (c3)
            c3->lpVtbl->Release(c3);
        IClassFactory_Release(cf);
        cf = NULL;
    }
    if (u)
        IUnknown_Release(u);
    hr = CoGetClassObject(&CLSID_Calc, CLSCTX_LOCAL_SERVER, NULL, &IID_IClassFactory, (void **)&cf);
    check("CoGetClassObject(CLSCTX_LOCAL_SERVER), LockServer", hr == S_OK && cf && IClassFactory_LockServer(cf, TRUE) == S_OK
        && IClassFactory_LockServer(cf, FALSE) == S_OK);
    if (cf)
        IClassFactory_Release(cf);
    SysFreeString(b);
    com_own_proxies();
    check("the last Release", c->lpVtbl->Release(c) == 0);
}

/* The same with ADV32's server for ADV64 and the other way round. */
static void com_other_width(void)
{
    ITypeLib *tl;
    WCHAR self[MAX_PATH], *slash;
    DWORD type = 0;

    GetModuleFileNameW(NULL, com_server, MAX_PATH);
    slash = wcsrchr(com_server, L'\\');
    lstrcpyW(slash ? slash + 1 : com_server, sizeof(void *) == 8 ? L"ADV32.EXE" : L"ADV64.EXE");
    if (!GetBinaryTypeW(com_server, &type)) {
        say("com_other_width: the other ADV is not there");
        com_server[0] = 0;
        return;
    }
    check("the other program has the other width", type == (sizeof(void *) == 8 ? SCS_32BIT_BINARY : SCS_64BIT_BINARY));
    CoInitialize(NULL);
    GetModuleFileNameW(NULL, self, MAX_PATH);
    if (load_own_typelib(L"", &tl) == S_OK) {
        RegisterTypeLib(tl, self, NULL);
        if (!calc_ti)
            ITypeLib_GetTypeInfoOfGuid(tl, &IID_ICalc, &calc_ti);
    }
    com_remote();
    com_server[0] = 0;
    CoUninitialize();
}

/* ICreateTypeLib2: a library made the way Delphi's IDE makes its
 * projects' (a dual interface, a dispinterface, a coclass, an enum, a
 * structure, an alias), saved, loaded again, and its interface called. */
static const GUID LIBID_Made = {0x6b1f4d20, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};
static const GUID IID_IThing = {0x6b1f4d21, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};
static const GUID DIID_IThingEvents = {0x6b1f4d22, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};
static const GUID CLSID_Thing = {0x6b1f4d23, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};

static HRESULT add_func(ICreateTypeInfo *ci, UINT index, FUNCKIND fk, INVOKEKIND inv, ELEMDESC *params, SHORT n, SHORT nopt,
    LPOLESTR *names, UINT nnames)
{
    FUNCDESC fd;
    HRESULT hr;

    memset(&fd, 0, sizeof fd);
    fd.memid = MEMBERID_NIL;
    fd.funckind = fk;
    fd.invkind = inv;
    fd.callconv = CC_STDCALL;
    fd.cParams = n;
    fd.cParamsOpt = nopt;
    fd.lprgelemdescParam = params;
    fd.elemdescFunc.tdesc.vt = fk == FUNC_DISPATCH ? VT_VOID : VT_HRESULT;
    hr = ICreateTypeInfo_AddFuncDesc(ci, index, &fd);
    if (hr == S_OK)
        hr = ICreateTypeInfo_SetFuncAndParamNames(ci, index, names, nnames);
    return hr;
}

static void com_create(void)
{
    static const WCHAR path[] = L"C:\\ADV32NEW.TLB";
    ICreateTypeLib2 *cl = NULL, *cl2 = NULL;
    ICreateTypeInfo *iface = NULL, *disp = NULL, *co = NULL, *en = NULL, *rec = NULL, *al = NULL, *dup = NULL;
    ITypeLib *std = NULL, *tl = NULL, *view = NULL;
    ITypeInfo *idispatch = NULL, *iface_ti = NULL, *disp_ti = NULL, *ti = NULL, *twin = NULL, *t = NULL;
    TYPEDESC long_t = {{0}, VT_I4}, bstr_t = {{0}, VT_BSTR}, dbl_t = {{0}, VT_R8};
    TYPEDESC plong = {{0}, VT_PTR}, pbstr = {{0}, VT_PTR}, pdbl = {{0}, VT_PTR};
    ELEMDESC add_p[3], concat_p[3], scale_p[3], count_p[1], ev_p[1];
    PARAMDESCEX two;
    VARDESC vd;
    VARIANT v;
    TLIBATTR *la;
    TYPEATTR *ta;
    FUNCDESC *fd;
    VARDESC *vdp;
    HREFTYPE h_disp, h_iface, h_events;
    HRESULT hr;
    BSTR names[4], name;
    UINT got, k;
    INT flags;
    DISPID id;
    LPOLESTR add_n[] = {L"Add", L"a", L"b", L"r"}, concat_n[] = {L"Concat", L"a", L"b", L"r"};
    LPOLESTR scale_n[] = {L"Scale", L"x", L"by", L"r"}, count_n[] = {L"Count", L"r"}, ev_n[] = {L"Changed", L"what"};
    LPOLESTR find = L"concat";
    static const WCHAR *enum_names[] = {L"Red", L"Huge", L"Minus"};
    static const LONG enum_vals[] = {0, 100000000, -1};
    VARIANT args[2], res;
    DISPPARAMS dp = {args, NULL, 2, 0};
    EXCEPINFO ei;
    ICalc *c;

    plong.lptdesc = &long_t;
    pbstr.lptdesc = &bstr_t;
    pdbl.lptdesc = &dbl_t;
    memset(add_p, 0, sizeof add_p);
    add_p[0].tdesc = long_t;
    add_p[1].tdesc = long_t;
    add_p[2].tdesc = plong;
    add_p[0].paramdesc.wParamFlags = add_p[1].paramdesc.wParamFlags = PARAMFLAG_FIN;
    add_p[2].paramdesc.wParamFlags = PARAMFLAG_FOUT | PARAMFLAG_FRETVAL;
    memcpy(concat_p, add_p, sizeof add_p);
    concat_p[0].tdesc = concat_p[1].tdesc = bstr_t;
    concat_p[2].tdesc = pbstr;
    memcpy(scale_p, add_p, sizeof add_p);
    scale_p[0].tdesc = dbl_t;
    scale_p[2].tdesc = pdbl;
    memset(&two, 0, sizeof two);
    two.cBytes = sizeof two;
    V_VT(&two.varDefaultValue) = VT_I4;
    V_I4(&two.varDefaultValue) = 2;
    scale_p[1].paramdesc.pparamdescex = &two;
    scale_p[1].paramdesc.wParamFlags = PARAMFLAG_FIN | PARAMFLAG_FOPT | PARAMFLAG_FHASDEFAULT;
    memset(count_p, 0, sizeof count_p);
    count_p[0].tdesc = plong;
    count_p[0].paramdesc.wParamFlags = PARAMFLAG_FOUT | PARAMFLAG_FRETVAL;
    memset(ev_p, 0, sizeof ev_p);
    ev_p[0].tdesc = bstr_t;
    ev_p[0].paramdesc.wParamFlags = PARAMFLAG_FIN;

    DeleteFileW(path);
    hr = CreateTypeLib2(SYS_WIN32, path, &cl);
    checkv("CreateTypeLib2", hr == S_OK && cl, hr);
    if (hr != S_OK)
        return;
    ICreateTypeLib2_SetName(cl, L"Made");
    ICreateTypeLib2_SetGuid(cl, &LIBID_Made);
    ICreateTypeLib2_SetVersion(cl, 1, 3);
    ICreateTypeLib2_SetDocString(cl, L"A library made by ADV32");
    ICreateTypeLib2_SetLcid(cl, 0);
    hr = LoadTypeLib(L"stdole2.tlb", &std);
    if (hr == S_OK)
        hr = ITypeLib_GetTypeInfoOfGuid(std, &IID_IDispatch, &idispatch);
    check("stdole2's IDispatch to refer to", hr == S_OK && idispatch);

    /* A dual interface: Add and Concat in ICalc's slots, a property, an
     * optional argument's default. */
    hr = ICreateTypeLib2_CreateTypeInfo(cl, L"IThing", TKIND_INTERFACE, &iface);
    check("CreateTypeInfo(TKIND_INTERFACE)", hr == S_OK && iface);
    hr = ICreateTypeLib2_CreateTypeInfo(cl, L"ithing", TKIND_RECORD, &dup);
    checkv("CreateTypeInfo: a name taken", hr == TYPE_E_NAMECONFLICT, hr);
    ICreateTypeInfo_SetGuid(iface, &IID_IThing);
    check("SetTypeFlags(TYPEFLAG_FDUAL)", ICreateTypeInfo_SetTypeFlags(iface, TYPEFLAG_FDUAL | TYPEFLAG_FOLEAUTOMATION) == S_OK);
    hr = ICreateTypeInfo_AddRefTypeInfo(iface, idispatch, &h_disp);
    check("AddRefTypeInfo of another library's type", hr == S_OK);
    check("AddImplType: its base", ICreateTypeInfo_AddImplType(iface, 0, h_disp) == S_OK);
    hr = add_func(iface, 0, FUNC_PUREVIRTUAL, INVOKE_FUNC, add_p, 3, 0, add_n, 4);
    if (hr == S_OK)
        hr = add_func(iface, 1, FUNC_PUREVIRTUAL, INVOKE_FUNC, concat_p, 3, 0, concat_n, 4);
    if (hr == S_OK)
        hr = add_func(iface, 2, FUNC_PUREVIRTUAL, INVOKE_PROPERTYGET, count_p, 1, 0, count_n, 2);
    if (hr == S_OK)
        hr = add_func(iface, 3, FUNC_PUREVIRTUAL, INVOKE_FUNC, scale_p, 3, 1, scale_n, 4);
    checkv("AddFuncDesc, SetFuncAndParamNames", hr == S_OK, hr);
    ICreateTypeInfo_SetFuncDocString(iface, 0, L"Adds two numbers");
    check("LayOut", ICreateTypeInfo_LayOut(iface) == S_OK);
    hr = ICreateTypeInfo_QueryInterface(iface, &IID_ITypeInfo, (void **)&iface_ti);
    check("ICreateTypeInfo is an ITypeInfo (a dual's interface view)", hr == S_OK && iface_ti
        && ITypeInfo_GetTypeAttr(iface_ti, &ta) == S_OK && ta->typekind == TKIND_INTERFACE && ta->cFuncs == 4
        && ta->cbSizeVft == VT(11) && (ITypeInfo_ReleaseTypeAttr(iface_ti, ta), 1));

    /* A dispinterface, a coclass, an enum, a structure, an alias. */
    hr = ICreateTypeLib2_CreateTypeInfo(cl, L"IThingEvents", TKIND_DISPATCH, &disp);
    if (hr == S_OK) {
        ICreateTypeInfo_SetGuid(disp, &DIID_IThingEvents);
        ICreateTypeInfo_AddImplType(disp, 0, h_disp);
        hr = add_func(disp, 0, FUNC_DISPATCH, INVOKE_FUNC, ev_p, 1, 0, ev_n, 2);
    }
    checkv("a dispinterface", hr == S_OK, hr);
    hr = ICreateTypeLib2_CreateTypeInfo(cl, L"Thing", TKIND_COCLASS, &co);
    if (hr == S_OK) {
        ICreateTypeInfo_SetGuid(co, &CLSID_Thing);
        ICreateTypeInfo_QueryInterface(disp, &IID_ITypeInfo, (void **)&disp_ti);
        hr = ICreateTypeInfo_AddRefTypeInfo(co, iface_ti, &h_iface);
        if (hr == S_OK)
            hr = ICreateTypeInfo_AddRefTypeInfo(co, disp_ti, &h_events);
        if (hr == S_OK)
            hr = ICreateTypeInfo_AddImplType(co, 0, h_iface);
        if (hr == S_OK)
            hr = ICreateTypeInfo_AddImplType(co, 1, h_events);
        if (hr == S_OK)
            hr = ICreateTypeInfo_SetImplTypeFlags(co, 0, IMPLTYPEFLAG_FDEFAULT);
        if (hr == S_OK)
            hr = ICreateTypeInfo_SetImplTypeFlags(co, 1, IMPLTYPEFLAG_FDEFAULT | IMPLTYPEFLAG_FSOURCE);
    }
    checkv("a coclass: AddRefTypeInfo of the library's own types", hr == S_OK, hr);
    hr = ICreateTypeLib2_CreateTypeInfo(cl, L"Colours", TKIND_ENUM, &en);
    for (k = 0; hr == S_OK && k < 3; k++) {
        memset(&vd, 0, sizeof vd);
        vd.memid = MEMBERID_NIL;
        vd.varkind = VAR_CONST;
        vd.elemdescVar.tdesc.vt = VT_I4;
        V_VT(&v) = VT_I4;
        V_I4(&v) = enum_vals[k];
        vd.lpvarValue = &v;
        hr = ICreateTypeInfo_AddVarDesc(en, k, &vd);
        if (hr == S_OK)
            hr = ICreateTypeInfo_SetVarName(en, k, (LPOLESTR)enum_names[k]);
    }
    checkv("an enum", hr == S_OK, hr);
    hr = ICreateTypeLib2_CreateTypeInfo(cl, L"Pt", TKIND_RECORD, &rec);
    for (k = 0; hr == S_OK && k < 2; k++) {
        memset(&vd, 0, sizeof vd);
        vd.memid = MEMBERID_NIL;
        vd.varkind = VAR_PERINSTANCE;
        vd.elemdescVar.tdesc.vt = k ? VT_R8 : VT_I2;
        hr = ICreateTypeInfo_AddVarDesc(rec, k, &vd);
        if (hr == S_OK)
            hr = ICreateTypeInfo_SetVarName(rec, k, k ? L"y" : L"x");
    }
    if (hr == S_OK)
        hr = ICreateTypeInfo_SetAlignment(rec, 8);
    checkv("a structure", hr == S_OK, hr);
    hr = ICreateTypeLib2_CreateTypeInfo(cl, L"Handle", TKIND_ALIAS, &al);
    if (hr == S_OK)
        hr = ICreateTypeInfo_SetTypeDescAlias(al, &long_t);
    checkv("an alias", hr == S_OK, hr);

    hr = ICreateTypeLib2_QueryInterface(cl, &IID_ITypeLib, (void **)&view);
    check("ICreateTypeLib2 is an ITypeLib, before it is saved", hr == S_OK && view && ITypeLib_GetTypeInfoCount(view) == 6);
    hr = ICreateTypeLib2_SaveAllChanges(cl);
    checkv("SaveAllChanges", hr == S_OK, hr);

    /* Loaded again. */
    hr = LoadTypeLib(path, &tl);
    checkv("LoadTypeLib of the file written", hr == S_OK && tl, hr);
    if (hr != S_OK)
        return;
    check("its attributes", ITypeLib_GetLibAttr(tl, &la) == S_OK && IsEqualGUID(&la->guid, &LIBID_Made)
        && la->wMajorVerNum == 1 && la->wMinorVerNum == 3 && (ITypeLib_ReleaseTLibAttr(tl, la), 1));
    check("its name and doc string", ITypeLib_GetDocumentation(tl, -1, &names[0], &names[1], NULL, NULL) == S_OK
        && wstr_is(names[0], L"Made") && wstr_is(names[1], L"A library made by ADV32"));
    check("its six types", ITypeLib_GetTypeInfoCount(tl) == 6);
    hr = ITypeLib_GetTypeInfoOfGuid(tl, &IID_IThing, &ti);
    check("the dual interface: TKIND_DISPATCH, TYPEFLAG_FDUAL", hr == S_OK && ITypeInfo_GetTypeAttr(ti, &ta) == S_OK
        && ta->typekind == TKIND_DISPATCH && (ta->wTypeFlags & TYPEFLAG_FDUAL) && (ITypeInfo_ReleaseTypeAttr(ti, ta), 1));
    hr = ti ? ITypeInfo_GetRefTypeOfImplType(ti, -1, &h_iface) : E_FAIL;
    if (hr == S_OK)
        hr = ITypeInfo_GetRefTypeInfo(ti, h_iface, &twin);
    check("its interface view: four methods after IDispatch's", hr == S_OK && ITypeInfo_GetTypeAttr(twin, &ta) == S_OK
        && ta->typekind == TKIND_INTERFACE && ta->cFuncs == 4 && ta->cbSizeVft == VT(11) && (ITypeInfo_ReleaseTypeAttr(twin, ta), 1));
    check("vtable offsets", twin && ITypeInfo_GetFuncDesc(twin, 1, &fd) == S_OK && fd->oVft == VT(8) && fd->cParams == 3
        && (ITypeInfo_ReleaseFuncDesc(twin, fd), 1));
    check("the base: IDispatch", twin && ITypeInfo_GetRefTypeOfImplType(twin, 0, &h_disp) == S_OK
        && ITypeInfo_GetRefTypeInfo(twin, h_disp, &t) == S_OK && ITypeInfo_GetDocumentation(t, MEMBERID_NIL, &name, NULL, NULL, NULL) == S_OK
        && wstr_is(name, L"IDispatch"));
    check("a default value written", twin && ITypeInfo_GetFuncDesc(twin, 3, &fd) == S_OK && fd->cParamsOpt == 1
        && (fd->lprgelemdescParam[1].paramdesc.wParamFlags & PARAMFLAG_FHASDEFAULT)
        && V_VT(&fd->lprgelemdescParam[1].paramdesc.pparamdescex->varDefaultValue) == VT_I4
        && V_I4(&fd->lprgelemdescParam[1].paramdesc.pparamdescex->varDefaultValue) == 2 && (ITypeInfo_ReleaseFuncDesc(twin, fd), 1));
    check("names and a doc string", ti && ITypeInfo_GetNames(ti, 0x60020000, names, 4, &got) == S_OK && got == 3
        && wstr_is(names[0], L"Add") && wstr_is(names[2], L"b")
        && ITypeInfo_GetDocumentation(ti, 0x60020000, NULL, &name, NULL, NULL) == S_OK && wstr_is(name, L"Adds two numbers"));
    check("GetIDsOfNames", ti && ITypeInfo_GetIDsOfNames(ti, &find, 1, &id) == S_OK && id == 0x60020001);

    /* Called through the type library written: ICalc's Add and Concat
     * are in the same slots. */
    c = calc_new(L"made");
    V_VT(&args[1]) = VT_I4;
    V_I4(&args[1]) = 40;
    V_VT(&args[0]) = VT_I4;
    V_I4(&args[0]) = 2;
    VariantInit(&res);
    hr = ti ? ITypeInfo_Invoke(ti, c, 0x60020000, DISPATCH_METHOD, &dp, &res, &ei, &got) : E_FAIL;
    check("ITypeInfo::Invoke through it", hr == S_OK && V_VT(&res) == VT_I4 && V_I4(&res) == 42);
    V_VT(&args[1]) = VT_BSTR;
    V_BSTR(&args[1]) = SysAllocString(L"ab");
    V_VT(&args[0]) = VT_BSTR;
    V_BSTR(&args[0]) = SysAllocString(L"cd");
    VariantInit(&res);
    hr = ti ? ITypeInfo_Invoke(ti, c, 0x60020001, DISPATCH_METHOD, &dp, &res, &ei, &got) : E_FAIL;
    check("... and a second method", hr == S_OK && V_VT(&res) == VT_BSTR && wstr_is(V_BSTR(&res), L"abcd"));
    VariantClear(&args[0]);
    VariantClear(&args[1]);
    VariantClear(&res);
    c->lpVtbl->Release(c);

    hr = ITypeLib_GetTypeInfoOfGuid(tl, &DIID_IThingEvents, &t);
    check("the dispinterface", hr == S_OK && ITypeInfo_GetTypeAttr(t, &ta) == S_OK && ta->typekind == TKIND_DISPATCH
        && ta->cFuncs == 1 && !(ta->wTypeFlags & TYPEFLAG_FDUAL) && (ta->wTypeFlags & TYPEFLAG_FDISPATCHABLE)
        && (ITypeInfo_ReleaseTypeAttr(t, ta), 1)
        && ITypeInfo_GetFuncDesc(t, 0, &fd) == S_OK && fd->funckind == FUNC_DISPATCH && (ITypeInfo_ReleaseFuncDesc(t, fd), 1));
    hr = ITypeLib_GetTypeInfoOfGuid(tl, &CLSID_Thing, &t);
    check("the coclass: its interfaces and their flags", hr == S_OK && ITypeInfo_GetTypeAttr(t, &ta) == S_OK
        && ta->typekind == TKIND_COCLASS && ta->cImplTypes == 2 && (ITypeInfo_ReleaseTypeAttr(t, ta), 1)
        && ITypeInfo_GetImplTypeFlags(t, 1, &flags) == S_OK && flags == (IMPLTYPEFLAG_FDEFAULT | IMPLTYPEFLAG_FSOURCE)
        && ITypeInfo_GetRefTypeOfImplType(t, 0, &h_iface) == S_OK && ITypeInfo_GetRefTypeInfo(t, h_iface, &twin) == S_OK
        && ITypeInfo_GetDocumentation(twin, MEMBERID_NIL, &name, NULL, NULL, NULL) == S_OK && wstr_is(name, L"IThing"));
    hr = ITypeLib_GetTypeInfo(tl, 3, &t);
    got = 0;
    for (k = 0; hr == S_OK && k < 3; k++)
        if (ITypeInfo_GetVarDesc(t, k, &vdp) == S_OK) {
            got += V_VT(vdp->lpvarValue) == VT_I4 && V_I4(vdp->lpvarValue) == enum_vals[k];
            ITypeInfo_ReleaseVarDesc(t, vdp);
        }
    check("the enum's values (in the record, outside it, negative)", got == 3);
    hr = ITypeLib_GetTypeInfo(tl, 4, &t);
    check("the structure's layout", hr == S_OK && ITypeInfo_GetTypeAttr(t, &ta) == S_OK && ta->cbSizeInstance == 16
        && (ITypeInfo_ReleaseTypeAttr(t, ta), 1) && ITypeInfo_GetVarDesc(t, 1, &vdp) == S_OK && vdp->oInst == 8
        && (ITypeInfo_ReleaseVarDesc(t, vdp), 1));
    hr = ITypeLib_GetTypeInfo(tl, 5, &t);
    check("the alias", hr == S_OK && ITypeInfo_GetTypeAttr(t, &ta) == S_OK && ta->typekind == TKIND_ALIAS
        && ta->tdescAlias.vt == VT_I4 && (ITypeInfo_ReleaseTypeAttr(t, ta), 1));

    /* Written again: LoadTypeLib reads the new file. */
    hr = CreateTypeLib2(SYS_WIN32, path, &cl2);
    if (hr == S_OK) {
        ICreateTypeLib2_SetName(cl2, L"Made");
        ICreateTypeLib2_SetGuid(cl2, &LIBID_Made);
        ICreateTypeLib2_SetVersion(cl2, 2, 0);
        hr = ICreateTypeLib2_SaveAllChanges(cl2);
    }
    check("a library written again is read again", hr == S_OK && LoadTypeLib(path, &tl) == S_OK
        && ITypeLib_GetLibAttr(tl, &la) == S_OK && la->wMajorVerNum == 2 && ITypeLib_GetTypeInfoCount(tl) == 0);
    DeleteFileW(path);
}

/* OLE 2's helpers for ActiveX controls and their containers (AxCtrls,
 * OleCtrls): HGLOBAL streams and lock bytes, advise holders, a class's
 * verbs and user type, IsAccelerator, interfaces through a stream. */
typedef struct {
    IAdviseSinkVtbl *lpVtbl;
    LONG refs;
    int changes, saves, closes;
    LONG last;
} Sink;

static HRESULT STDMETHODCALLTYPE sk_query(IAdviseSink *t, REFIID iid, void **o)
{
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_IAdviseSink)) {
        *o = t;
        t->lpVtbl->AddRef(t);
        return S_OK;
    }
    *o = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE sk_add_ref(IAdviseSink *t) { return ++((Sink *)t)->refs; }
static ULONG STDMETHODCALLTYPE sk_release(IAdviseSink *t) { return --((Sink *)t)->refs; }
static void STDMETHODCALLTYPE sk_data(IAdviseSink *t, FORMATETC *f, STGMEDIUM *m)
{
    Sink *k = (Sink *)t;
    k->changes++;
    if (m->tymed == TYMED_HGLOBAL && m->hGlobal) {
        LONG *p = GlobalLock(m->hGlobal);
        k->last = *p;
        GlobalUnlock(m->hGlobal);
    }
}
static void STDMETHODCALLTYPE sk_view(IAdviseSink *t, DWORD a, LONG i) {}
static void STDMETHODCALLTYPE sk_rename(IAdviseSink *t, IMoniker *m) {}
static void STDMETHODCALLTYPE sk_save(IAdviseSink *t) { ((Sink *)t)->saves++; }
static void STDMETHODCALLTYPE sk_close(IAdviseSink *t) { ((Sink *)t)->closes++; }
static IAdviseSinkVtbl sink_vtbl = {sk_query, sk_add_ref, sk_release, sk_data, sk_view, sk_rename, sk_save, sk_close};

/* A data object whose data is an HGLOBAL with a LONG that counts up. */
static LONG data_value;
static HRESULT STDMETHODCALLTYPE do_query(IDataObject *t, REFIID iid, void **o)
{
    *o = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE do_ref(IDataObject *t) { return 1; }
static HRESULT STDMETHODCALLTYPE do_get(IDataObject *t, FORMATETC *f, STGMEDIUM *m)
{
    HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE, 4);
    LONG *p = GlobalLock(h);
    *p = ++data_value;
    GlobalUnlock(h);
    m->tymed = TYMED_HGLOBAL;
    m->hGlobal = h;
    m->pUnkForRelease = NULL;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE do_notimpl(void) { return E_NOTIMPL; }
static IDataObjectVtbl data_vtbl = {do_query, do_ref, do_ref, do_get, (void *)do_notimpl, (void *)do_notimpl, (void *)do_notimpl,
    (void *)do_notimpl, (void *)do_notimpl, (void *)do_notimpl, (void *)do_notimpl, (void *)do_notimpl};

static const GUID CLSID_Verbs = {0x6b1f4d30, 0x2c1e, 0x4c4a, {0x9d, 0x5e, 0x3a, 0x0b, 0x7c, 0x2e, 0x8a, 0x01}};

static void com_ole2(void)
{
    IStream *s = NULL, *c = NULL;
    ILockBytes *lb = NULL;
    IOleAdviseHolder *oah = NULL;
    IDataAdviseHolder *dah = NULL;
    IEnumOLEVERB *ev = NULL;
    Sink sink = {&sink_vtbl, 1};
    IDataObject data = {&data_vtbl};
    FORMATETC fmt = {CF_TEXT, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    STGMEDIUM med;
    LARGE_INTEGER zero = {{0}};
    ULARGE_INTEGER pos, size;
    STATSTG st;
    OLEVERB verbs[3];
    HGLOBAL h = 0;
    HKEY k;
    char buf[32];
    ULONG got = 0;
    DWORD conn = 0, conn2 = 0, status = 99;
    LPOLESTR type = NULL;
    ACCEL acc[2] = {{FVIRTKEY | FCONTROL, 'Q', 7}, {0, 'x', 8}};
    HACCEL ha;
    MSG msg = {0};
    WORD cmd = 0;

    check("CreateStreamOnHGlobal", CreateStreamOnHGlobal(NULL, TRUE, &s) == S_OK && s);
    if (!s)
        return;
    check("IStream::Write, Seek, Read", IStream_Write(s, "hello world", 11, &got) == S_OK && got == 11
        && IStream_Seek(s, zero, STREAM_SEEK_SET, &pos) == S_OK && pos.QuadPart == 0
        && IStream_Read(s, buf, 32, &got) == S_OK && got == 11 && memcmp(buf, "hello world", 11) == 0);
    check("IStream::Stat: its size", IStream_Stat(s, &st, STATFLAG_NONAME) == S_OK && st.type == STGTY_STREAM
        && st.cbSize.QuadPart == 11);
    size.QuadPart = 5;
    check("IStream::SetSize, Clone (its own position)", IStream_SetSize(s, size) == S_OK && IStream_Clone(s, &c) == S_OK
        && IStream_Seek(c, zero, STREAM_SEEK_SET, NULL) == S_OK && IStream_Read(c, buf, 32, &got) == S_OK && got == 5
        && memcmp(buf, "hello", 5) == 0);
    {
        HRESULT hr = GetHGlobalFromStream(s, &h);
        char *p = h ? GlobalLock(h) : NULL;
        checkv("GetHGlobalFromStream", hr == S_OK && h, hr);
        checkv("... its memory", p && GlobalSize(h) >= 5 && memcmp(p, "hello", 5) == 0, (long)GlobalSize(h));
        if (p)
            GlobalUnlock(h);
    }
    if (c)
        IStream_Release(c);
    IStream_Release(s);

    {
        /* Delphi's way: its own moveable HGLOBAL, read after the stream grew it. */
        HGLOBAL mine = GlobalAlloc(GMEM_MOVEABLE, 0);
        IStream *ms = NULL;
        char *mp;
        check("a stream on the caller's HGLOBAL grows it in place of the handle",
            CreateStreamOnHGlobal(mine, FALSE, &ms) == S_OK && IStream_Write(ms, "0123456789", 10, &got) == S_OK
            && GlobalSize(mine) >= 10 && (mp = GlobalLock(mine)) && memcmp(mp, "0123456789", 10) == 0);
        GlobalUnlock(mine);
        if (ms)
            IStream_Release(ms);
        GlobalFree(mine);
    }
    check("CreateILockBytesOnHGlobal, WriteAt, ReadAt", CreateILockBytesOnHGlobal(NULL, TRUE, &lb) == S_OK && lb
        && (pos.QuadPart = 4, ILockBytes_WriteAt(lb, pos, "abc", 3, &got) == S_OK) && got == 3
        && (pos.QuadPart = 0, ILockBytes_ReadAt(lb, pos, buf, 32, &got) == S_OK) && got == 7 && memcmp(buf + 4, "abc", 3) == 0
        && GetHGlobalFromILockBytes(lb, &h) == S_OK && h);
    if (lb)
        ILockBytes_Release(lb);

    /* Advise holders. */
    check("CreateOleAdviseHolder: Advise, SendOnSave, SendOnClose, Unadvise",
        CreateOleAdviseHolder(&oah) == S_OK && oah && IOleAdviseHolder_Advise(oah, (IAdviseSink *)&sink, &conn) == S_OK && conn
        && sink.refs == 2 && IOleAdviseHolder_SendOnSave(oah) == S_OK && IOleAdviseHolder_SendOnClose(oah) == S_OK
        && sink.saves == 1 && sink.closes == 1 && IOleAdviseHolder_Unadvise(oah, conn) == S_OK && sink.refs == 1
        && IOleAdviseHolder_Unadvise(oah, conn) == OLE_E_NOCONNECTION);
    if (oah)
        IOleAdviseHolder_Release(oah);
    {
        HRESULT hr = CreateDataAdviseHolder(&dah);
        checkv("CreateDataAdviseHolder", hr == S_OK && dah, hr);
        hr = dah ? IDataAdviseHolder_Advise(dah, &data, &fmt, ADVF_PRIMEFIRST, (IAdviseSink *)&sink, &conn) : E_FAIL;
        checkv("IDataAdviseHolder::Advise", hr == S_OK, hr);
        checkv("ADVF_PRIMEFIRST sends the data at once", sink.changes == 1 && sink.last == 1, sink.changes * 100 + sink.last);
        hr = dah ? IDataAdviseHolder_Advise(dah, &data, &fmt, ADVF_NODATA, (IAdviseSink *)&sink, &conn2) : E_FAIL;
        if (hr == S_OK)
            hr = IDataAdviseHolder_SendOnDataChange(dah, &data, 0, 0);
        checkv("SendOnDataChange: the data object's data to each sink", hr == S_OK && sink.changes == 3 && sink.last == 2,
            sink.changes * 100 + sink.last);
    }
    if (dah) {
        IDataAdviseHolder_Unadvise(dah, conn);
        IDataAdviseHolder_Unadvise(dah, conn2);
        IDataAdviseHolder_Release(dah);
    }
    check("the sinks are released", sink.refs == 1);
    med.tymed = TYMED_HGLOBAL;
    med.hGlobal = GlobalAlloc(GMEM_MOVEABLE, 16);
    med.pUnkForRelease = NULL;
    ReleaseStgMedium(&med);
    check("ReleaseStgMedium", med.tymed == TYMED_NULL && med.hGlobal == NULL);

    /* A class's verbs, user type and misc status. */
    RegCreateKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}", &k);
    RegSetValueA(k, NULL, REG_SZ, "Verb Thing", 10);
    RegSetValueA(k, "Verb\\0", REG_SZ, "&Edit,0,2", 9);
    RegSetValueA(k, "Verb\\-1", REG_SZ, "Show,0,0", 8);
    RegSetValueA(k, "Verb\\1", REG_SZ, "&Properties...,0,2", 18);
    RegSetValueA(k, "AuxUserType\\2", REG_SZ, "Thing", 5);
    RegSetValueA(k, "MiscStatus", REG_SZ, "131473", 6);
    RegCloseKey(k);
    check("OleRegEnumVerbs: by number", OleRegEnumVerbs(&CLSID_Verbs, &ev) == S_OK && ev
        && IEnumOLEVERB_Next(ev, 3, verbs, &got) == S_OK && got == 3 && verbs[0].lVerb == -1 && verbs[1].lVerb == 0
        && verbs[2].lVerb == 1 && wstr_is(verbs[2].lpszVerbName, L"&Properties...") && verbs[2].grfAttribs == 2
        && IEnumOLEVERB_Next(ev, 1, verbs, &got) == S_FALSE && got == 0);
    if (ev)
        IEnumOLEVERB_Release(ev);
    check("OleRegGetUserType: AuxUserType, else the class's name",
        OleRegGetUserType(&CLSID_Verbs, USERCLASSTYPE_SHORT, &type) == S_OK && wstr_is(type, L"Thing")
        && (CoTaskMemFree(type), OleRegGetUserType(&CLSID_Verbs, USERCLASSTYPE_FULL, &type) == S_OK) && wstr_is(type, L"Verb Thing"));
    CoTaskMemFree(type);
    check("OleRegGetMiscStatus", OleRegGetMiscStatus(&CLSID_Verbs, DVASPECT_CONTENT, &status) == S_OK && status == 131473);
    check("OleRegEnumVerbs of a class not registered", OleRegEnumVerbs(&IID_IThing, &ev) == REGDB_E_CLASSNOTREG);
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\Verb\\0");
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\Verb\\-1");
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\Verb\\1");
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\Verb");
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\AuxUserType\\2");
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\AuxUserType");
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}\\MiscStatus");
    RegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{6B1F4D30-2C1E-4C4A-9D5E-3A0B7C2E8A01}");

    /* IsAccelerator */
    ha = CreateAcceleratorTableA(acc, 2);
    msg.message = WM_CHAR;
    msg.wParam = 'x';
    check("IsAccelerator: a character", IsAccelerator(ha, 2, &msg, &cmd) && cmd == 8);
    msg.message = WM_KEYDOWN;
    msg.wParam = 'Q';
    check("IsAccelerator: a key without its modifier", !IsAccelerator(ha, 2, &msg, &cmd));
    DestroyAcceleratorTable(ha);

    /* An interface through a stream. */
    s = NULL;
    c = NULL;
    check("CoMarshalInterThreadInterfaceInStream, CoGetInterfaceAndReleaseStream",
        CreateStreamOnHGlobal(NULL, TRUE, &c) == S_OK
        && CoMarshalInterThreadInterfaceInStream(&IID_IStream, (IUnknown *)c, &s) == S_OK && s
        && CoGetInterfaceAndReleaseStream(s, &IID_IStream, (void **)&s) == S_OK && s == c && IStream_Release(s) == 1);
    if (c)
        IStream_Release(c);
}

/* Structured storage: compound files on disk and on ILockBytes. */
static const GUID CLSID_StgTest = {0x2f0c9a51, 0x5d3e, 0x4b7a, {0x8c, 0x11, 0x6e, 0x22, 0x90, 0x3d, 0x4a, 0x77}};

static void com_storage(void)
{
    static const WCHAR file[] = L"C:\\ADV32STG.TMP";
    IStorage *stg = NULL, *sub = NULL, *back = NULL, *sub2 = NULL, *copy = NULL;
    IStream *s = NULL;
    IEnumSTATSTG *en = NULL;
    ILockBytes *lb = NULL;
    IRootStorage *root = NULL;
    STATSTG st;
    CLSID cls;
    char big[5000], buf[5000];
    ULONG got = 0, n = 0;
    int i, names = 0;
    HRESULT hr;
    CLIPFORMAT cf = 0;
    LPOLESTR user = NULL;

    for (i = 0; i < (int)sizeof big; i++)
        big[i] = (char)(i * 7);
    DeleteFileW(file);
    hr = StgCreateDocfile(file, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, &stg);
    checkv("StgCreateDocfile", hr == S_OK && stg, hr);
    if (!stg)
        return;
    check("IStorage::CreateStream, Write (a small and a large stream)",
        IStorage_CreateStream(stg, L"Small", STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &s) == S_OK
        && IStream_Write(s, "tiny", 4, &got) == S_OK && got == 4 && IStream_Release(s) == 0
        && IStorage_CreateStream(stg, L"Large", STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &s) == S_OK
        && IStream_Write(s, big, sizeof big, &got) == S_OK && got == sizeof big && IStream_Release(s) == 0);
    check("IStorage::CreateStream: an existing name without STGM_CREATE fails",
        IStorage_CreateStream(stg, L"small", STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &s) == STG_E_FILEALREADYEXISTS);
    check("IStorage::CreateStorage, a stream in it, SetClass",
        IStorage_CreateStorage(stg, L"Sub", STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &sub) == S_OK
        && IStorage_CreateStream(sub, L"Inner", STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &s) == S_OK
        && IStream_Write(s, "deep", 4, &got) == S_OK && IStream_Release(s) == 0
        && WriteClassStg(stg, &CLSID_StgTest) == S_OK && IStorage_Release(sub) == 0);
    check("WriteFmtUserTypeStg", WriteFmtUserTypeStg(stg, CF_TEXT, L"Test Document") == S_OK);
    check("IStorage::Commit", IStorage_Commit(stg, STGC_DEFAULT) == S_OK);
    check("IStorage::Release (the last reference)", IStorage_Release(stg) == 0);
    stg = NULL;

    check("StgIsStorageFile", StgIsStorageFile(file) == S_OK);
    hr = StgOpenStorage(file, NULL, STGM_READ | STGM_SHARE_DENY_WRITE, NULL, 0, &back);
    checkv("StgOpenStorage", hr == S_OK && back, hr);
    if (!back)
        return;
    check("ReadClassStg", ReadClassStg(back, &cls) == S_OK && IsEqualGUID(&cls, &CLSID_StgTest));
    check("ReadFmtUserTypeStg", ReadFmtUserTypeStg(back, &cf, &user) == S_OK && cf == CF_TEXT && user
        && lstrcmpW(user, L"Test Document") == 0);
    if (user)
        CoTaskMemFree(user);
    check("IStorage::OpenStream (case blind), Read: the large stream",
        IStorage_OpenStream(back, L"LARGE", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == S_OK
        && IStream_Read(s, buf, sizeof buf, &got) == S_OK && got == sizeof big && memcmp(buf, big, sizeof big) == 0
        && IStream_Stat(s, &st, STATFLAG_NONAME) == S_OK && st.cbSize.QuadPart == sizeof big && IStream_Release(s) == 0);
    check("... the small one", IStorage_OpenStream(back, L"Small", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == S_OK
        && IStream_Read(s, buf, sizeof buf, &got) == S_OK && got == 4 && memcmp(buf, "tiny", 4) == 0 && IStream_Release(s) == 0);
    check("IStorage::OpenStorage, the stream in it",
        IStorage_OpenStorage(back, L"Sub", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, NULL, 0, &sub) == S_OK
        && IStorage_OpenStream(sub, L"Inner", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == S_OK
        && IStream_Read(s, buf, 10, &got) == S_OK && got == 4 && memcmp(buf, "deep", 4) == 0 && IStream_Release(s) == 0
        && IStorage_Release(sub) == 0);
    check("a missing element: STG_E_FILENOTFOUND",
        IStorage_OpenStream(back, L"Nope", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == STG_E_FILENOTFOUND);
    check("a read-only storage refuses CreateStream",
        IStorage_CreateStream(back, L"X", STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &s) == STG_E_ACCESSDENIED);
    if (IStorage_EnumElements(back, 0, NULL, 0, &en) == S_OK) {
        while (IEnumSTATSTG_Next(en, 1, &st, &n) == S_OK && n == 1) {
            if (st.pwcsName && (lstrcmpW(st.pwcsName, L"Small") == 0 || lstrcmpW(st.pwcsName, L"Large") == 0
                    || (lstrcmpW(st.pwcsName, L"Sub") == 0 && st.type == STGTY_STORAGE)))
                names++;
            CoTaskMemFree(st.pwcsName);
        }
        IEnumSTATSTG_Release(en);
    }
    checkv("IStorage::EnumElements", names == 3, names);
    check("IStorage::Stat: the file's name and class", IStorage_Stat(back, &st, STATFLAG_DEFAULT) == S_OK
        && st.type == STGTY_STORAGE && IsEqualGUID(&st.clsid, &CLSID_StgTest) && st.pwcsName
        && lstrcmpiW(st.pwcsName, file) == 0);
    CoTaskMemFree(st.pwcsName);

    /* CopyTo a storage on ILockBytes, then read it back from there. */
    check("CreateILockBytesOnHGlobal, StgCreateDocfileOnILockBytes, IStorage::CopyTo",
        CreateILockBytesOnHGlobal(NULL, TRUE, &lb) == S_OK
        && StgCreateDocfileOnILockBytes(lb, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, &copy) == S_OK
        && IStorage_CopyTo(back, 0, NULL, NULL, copy) == S_OK && IStorage_Commit(copy, STGC_DEFAULT) == S_OK
        && IStorage_Release(copy) == 0);
    IStorage_Release(back);
    copy = NULL;
    check("StgIsStorageILockBytes", lb && StgIsStorageILockBytes(lb) == S_OK);
    hr = lb ? StgOpenStorageOnILockBytes(lb, NULL, STGM_READWRITE | STGM_SHARE_EXCLUSIVE, NULL, 0, &copy) : E_FAIL;
    checkv("StgOpenStorageOnILockBytes", hr == S_OK && copy, hr);
    if (copy) {
        check("... the copy has the class and the substorage's stream",
            ReadClassStg(copy, &cls) == S_OK && IsEqualGUID(&cls, &CLSID_StgTest)
            && IStorage_OpenStorage(copy, L"Sub", NULL, STGM_READWRITE | STGM_SHARE_EXCLUSIVE, NULL, 0, &sub2) == S_OK
            && IStorage_OpenStream(sub2, L"Inner", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == S_OK
            && IStream_Read(s, buf, 10, &got) == S_OK && got == 4 && IStream_Release(s) == 0 && IStorage_Release(sub2) == 0);
        check("IStorage::RenameElement, DestroyElement",
            IStorage_RenameElement(copy, L"Small", L"Renamed") == S_OK
            && IStorage_OpenStream(copy, L"Renamed", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == S_OK
            && IStream_Release(s) == 0 && IStorage_DestroyElement(copy, L"Large") == S_OK
            && IStorage_OpenStream(copy, L"Large", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == STG_E_FILENOTFOUND);
        check("IRootStorage::SwitchToFile", IStorage_QueryInterface(copy, &IID_IRootStorage, (void **)&root) == S_OK
            && IRootStorage_SwitchToFile(root, (LPOLESTR)L"C:\\ADV32ST2.TMP") == S_OK && IRootStorage_Release(root) == 1);
        IStorage_Release(copy);
        check("... the new file holds the renamed stream",
            StgOpenStorage(L"C:\\ADV32ST2.TMP", NULL, STGM_READ | STGM_SHARE_DENY_WRITE, NULL, 0, &copy) == S_OK
            && IStorage_OpenStream(copy, L"Renamed", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == S_OK
            && IStream_Read(s, buf, 10, &got) == S_OK && got == 4 && memcmp(buf, "tiny", 4) == 0 && IStream_Release(s) == 0
            && IStorage_Release(copy) == 0);
    }
    if (lb)
        ILockBytes_Release(lb);

    /* A transacted storage: Revert drops what was not committed. */
    stg = NULL;
    hr = StgOpenStorage(file, NULL, STGM_TRANSACTED | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, NULL, 0, &stg);
    checkv("StgOpenStorage (transacted)", hr == S_OK && stg, hr);
    if (stg) {
        check("IStorage::Revert", IStorage_DestroyElement(stg, L"Small") == S_OK && IStorage_Revert(stg) == S_OK
            && IStorage_OpenStream(stg, L"Small", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) == S_OK
            && IStream_Release(s) == 0);
        IStorage_Release(stg);
    }
    stg = NULL;
    check("a temporary docfile (NULL name)", StgCreateDocfile(NULL, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE
        | STGM_DELETEONRELEASE, 0, &stg) == S_OK && stg && IStorage_Release(stg) == 0);
    check("StgIsStorageFile: a file that is not one", StgIsStorageFile(L"C:\\CONFIG.SYS") == S_FALSE);
    DeleteFileW(file);
    DeleteFileW(L"C:\\ADV32ST2.TMP");
}

/* OleCreateFontIndirect: the standard font object. */
typedef struct {
    IPropertyNotifySinkVtbl *lpVtbl;
    int changed;
    DISPID last;
} NotifySink;
static HRESULT STDMETHODCALLTYPE ns_query(IPropertyNotifySink *t, REFIID iid, void **o)
{
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_IPropertyNotifySink)) {
        *o = t;
        return S_OK;
    }
    *o = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE ns_ref(IPropertyNotifySink *t) { return 1; }
static HRESULT STDMETHODCALLTYPE ns_changed(IPropertyNotifySink *t, DISPID id)
{
    ((NotifySink *)t)->changed++;
    ((NotifySink *)t)->last = id;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE ns_request(IPropertyNotifySink *t, DISPID id) { return S_OK; }
static IPropertyNotifySinkVtbl notify_vtbl = {ns_query, ns_ref, ns_ref, ns_changed, ns_request};

static void com_font(void)
{
    FONTDESC fd = {sizeof fd, L"Arial", {{0}}, FW_BOLD, ANSI_CHARSET, TRUE, FALSE, FALSE};
    IFont *f = NULL, *c = NULL;
    IFontDisp *d = NULL;
    IConnectionPointContainer *cpc = NULL;
    IConnectionPoint *cp = NULL;
    NotifySink sink = {&notify_vtbl};
    BSTR name = NULL;
    CY cy;
    BOOL b = 0;
    SHORT w = 0;
    HFONT hf = 0;
    DWORD cookie = 0;
    DISPID id = 0;
    LPOLESTR nm = L"size";
    VARIANT v;
    DISPPARAMS none = {NULL, NULL, 0, 0};
    HRESULT hr;

    fd.cySize.int64 = 120000;
    hr = OleCreateFontIndirect(&fd, &IID_IFont, (void **)&f);
    checkv("OleCreateFontIndirect", hr == S_OK && f, hr);
    if (!f)
        return;
    check("IFont: its name, size, weight, italic", IFont_get_Name(f, &name) == S_OK && wstr_is(name, L"Arial")
        && IFont_get_Size(f, &cy) == S_OK && cy.int64 == 120000 && IFont_get_Bold(f, &b) == S_OK && b
        && IFont_get_Weight(f, &w) == S_OK && w == FW_BOLD && IFont_get_Italic(f, &b) == S_OK && b);
    SysFreeString(name);
    check("IFont::get_hFont", IFont_get_hFont(f, &hf) == S_OK && hf);
    check("a property change reaches IPropertyNotifySink",
        IFont_QueryInterface(f, &IID_IConnectionPointContainer, (void **)&cpc) == S_OK
        && IConnectionPointContainer_FindConnectionPoint(cpc, &IID_IPropertyNotifySink, &cp) == S_OK
        && IConnectionPoint_Advise(cp, (IUnknown *)&sink, &cookie) == S_OK
        && IFont_put_Italic(f, FALSE) == S_OK && sink.changed == 1 && sink.last == DISPID_FONT_ITALIC
        && IConnectionPoint_Unadvise(cp, cookie) == S_OK && IFont_put_Italic(f, TRUE) == S_OK && sink.changed == 1);
    if (cp)
        IConnectionPoint_Release(cp);
    if (cpc)
        IConnectionPointContainer_Release(cpc);
    VariantInit(&v);
    check("IFontDisp: a property by name", IFont_QueryInterface(f, &IID_IFontDisp, (void **)&d) == S_OK
        && IFontDisp_GetIDsOfNames(d, &IID_NULL, &nm, 1, 0, &id) == S_OK && id == DISPID_FONT_SIZE
        && IFontDisp_Invoke(d, id, &IID_NULL, 0, DISPATCH_PROPERTYGET, &none, &v, NULL, NULL) == S_OK && V_VT(&v) == VT_CY
        && V_CY(&v).int64 == 120000);
    if (d)
        IFontDisp_Release(d);
    check("IFont::Clone, IsEqual", IFont_Clone(f, &c) == S_OK && c && IFont_IsEqual(f, c) == S_OK
        && IFont_put_Bold(c, FALSE) == S_OK && IFont_IsEqual(f, c) == S_FALSE);
    if (c)
        IFont_Release(c);
    check("the last Release", IFont_Release(f) == 0);
    {
        /* Delphi finds it with LoadLibrary and GetProcAddress. */
        typedef HRESULT(WINAPI * CreateFont_t)(FONTDESC *, REFIID, void **);
        HMODULE h = LoadLibraryA("olepro32.dll");
        CreateFont_t cf = h ? (CreateFont_t)GetProcAddress(h, "OleCreateFontIndirect") : NULL;
        f = NULL;
        check("OLEPRO32.OleCreateFontIndirect by GetProcAddress", cf && cf(&fd, &IID_IFont, (void **)&f) == S_OK && f
            && IFont_Release(f) == 0);
    }
}

static void com_out_of_process(void)
{
    com_types();
    com_create();
    com_ole2();
    com_storage();
    com_font();
    com_remote();
}
