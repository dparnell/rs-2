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
    while (GetMessageW(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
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
        && la->wMajorVerNum == 1 && la->wMinorVerNum == 2 && la->syskind == SYS_WIN32);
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
        && (ta->wTypeFlags & TYPEFLAG_FDUAL) && IsEqualGUID(&ta->guid, &IID_ICalc) && ta->cFuncs == 12);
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
        && ta->typekind == TKIND_INTERFACE && ta->cbSizeVft == 76);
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
        && fd->memid == 1 && fd->oVft == 28 && fd->cParams == 3 && fd->elemdescFunc.tdesc.vt == VT_HRESULT
        && fd->lprgelemdescParam[2].tdesc.vt == VT_PTR && fd->lprgelemdescParam[2].tdesc.lptdesc->vt == VT_I4
        && (fd->lprgelemdescParam[2].paramdesc.wParamFlags & PARAMFLAG_FRETVAL));
    ITypeInfo_ReleaseFuncDesc(twin, fd);
    check("the dispatch view's FUNCDESC: [retval] the result", ITypeInfo_GetFuncDesc(ti, 0, &fd) == S_OK
        && fd->funckind == FUNC_DISPATCH && fd->cParams == 2 && fd->elemdescFunc.tdesc.vt == VT_I4);
    ITypeInfo_ReleaseFuncDesc(ti, fd);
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
            found = ITypeInfo_GetFuncDesc(oti, 10, &fd) == S_OK && fd->memid == 11 && fd->oVft == 68 && fd->cParams == 3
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
    check("the last Release", c->lpVtbl->Release(c) == 0);
}

static void com_out_of_process(void)
{
    com_types();
    com_remote();
}
