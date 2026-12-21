/* IE32: an ActiveX container for the WebBrowser control (W32IE.DLL as
 * SHDOCVW, docs/WIN32.md "The WebBrowser control"), as programs host it:
 * CoCreateInstance(CLSID_WebBrowser), SetClientSite, InitNew, DoVerb
 * (in-place), DWebBrowserEvents2 through a connection point, Navigate.
 *
 *   IE32 [URL]     shows URL (default: a page of its own) in a window
 *   IE32 -test     a scripted run, the result last: "IE32: PASS" or
 *                  "IE32: FAIL ..." (also in IE32.LOG)
 *
 * The test writes pages to the current directory: A (a link to B), B, a
 * page the BeforeNavigate2 handler cancels, D (its script goes on to E)
 * and E. It checks LocationURL, LocationName, ReadyState and Busy through
 * the vtable and IDispatch, GoBack, CommandStateChange, cancelling, and a
 * script's navigation, which WebRS2 asks the control about. Then stage 2:
 * res://IE32.EXE/RES.HTM (ie32.rc: a page, a script and a picture), whose
 * script calls window.external (IDocHostUIHandler::GetExternal), confirm
 * and alert (IDocHostShowUI::ShowMessage) and prompt (the control's
 * dialog, which a timer answers); HTML given through the Document's
 * IHTMLDocument2::write and IPersistStreamInit::Load (no navigation
 * events), and an about: address with HTML after it. Those pages report
 * back through window.external.Report.
 */
#define COBJMACROS
#include <windows.h>
#include <ole2.h>
#include <olectl.h>
#include <exdisp.h>
#include <exdispid.h>
#include <mshtml.h>
#include <mshtmhst.h>

/* Not in MinGW's libuuid. */
static const IID IID_IDocHostShowUI_ = { 0xc4d244b0, 0xd43e, 0x11cf, { 0x89, 0x3b, 0x00, 0xaa, 0x00, 0xbd, 0xce, 0x1a } };
#define IID_IDocHostShowUI IID_IDocHostShowUI_
#include <stddef.h>
#include <stdio.h>
#include <string.h>

static HWND main_wnd;
static IOleObject *ole;
static IWebBrowser2 *web;
static int testing;
static int step;
static int failures;
static int completes;
static int cancels;
static int asked_e;
static int back_enabled = -1, forward_enabled = -1;
static int alerts, confirms, hello_ok, version_put, reports, completes_before;
static char alert_text[256], report[600];
static char dir[MAX_PATH];
static FILE *logf;

static void say(const char *fmt, ...)
{
    char buf[1024];
    va_list ap;
    va_start(ap, fmt);
    vsprintf(buf, fmt, ap);
    va_end(ap);
    printf("%s\n", buf);
    fflush(stdout);
    if (logf) {
        fprintf(logf, "%s\n", buf);
        fflush(logf);
    }
}

static void check(int ok, const char *what)
{
    say("  %s: %s", ok ? "ok" : "FAILED", what);
    if (!ok)
        failures++;
}

/* ---- The site: IOleClientSite, IOleInPlaceSite, IOleInPlaceFrame and
 * the events' IDispatch, one object. ---- */

typedef struct {
    IOleClientSite client;
    IOleInPlaceSite inplace;
    IOleInPlaceFrame frame;
    IDispatch events;
    IDocHostUIHandler ui;
    IDocHostShowUI showui;
    IDispatch external;
} Site;

static Site site;

#define SITE_OF(p, field) ((Site *)((char *)(p) - offsetof(Site, field)))

static HRESULT site_qi(Site *s, REFIID iid, void **out)
{
    if (IsEqualIID(iid, &IID_IUnknown) || IsEqualIID(iid, &IID_IOleClientSite))
        *out = &s->client;
    else if (IsEqualIID(iid, &IID_IOleInPlaceSite) || IsEqualIID(iid, &IID_IOleWindow))
        *out = &s->inplace;
    else if (IsEqualIID(iid, &IID_IOleInPlaceFrame) || IsEqualIID(iid, &IID_IOleInPlaceUIWindow))
        *out = &s->frame;
    else if (IsEqualIID(iid, &IID_IDispatch) || IsEqualIID(iid, &DIID_DWebBrowserEvents2))
        *out = &s->events;
    else if (IsEqualIID(iid, &IID_IDocHostUIHandler))
        *out = &s->ui;
    else if (IsEqualIID(iid, &IID_IDocHostShowUI))
        *out = &s->showui;
    else {
        *out = NULL;
        return E_NOINTERFACE;
    }
    return S_OK;
}

static ULONG STDMETHODCALLTYPE one(void *p) { return 1; }

/* IOleClientSite */
static HRESULT STDMETHODCALLTYPE cs_qi(IOleClientSite *p, REFIID iid, void **out) { return site_qi(SITE_OF(p, client), iid, out); }
static HRESULT STDMETHODCALLTYPE cs_save(IOleClientSite *p) { return S_OK; }
static HRESULT STDMETHODCALLTYPE cs_moniker(IOleClientSite *p, DWORD a, DWORD w, IMoniker **m) { *m = NULL; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE cs_container(IOleClientSite *p, IOleContainer **c) { *c = NULL; return E_NOINTERFACE; }
static HRESULT STDMETHODCALLTYPE cs_show(IOleClientSite *p) { return S_OK; }
static HRESULT STDMETHODCALLTYPE cs_onshow(IOleClientSite *p, BOOL f) { return S_OK; }
static HRESULT STDMETHODCALLTYPE cs_layout(IOleClientSite *p) { return E_NOTIMPL; }

static IOleClientSiteVtbl cs_vtbl = {
    cs_qi, (void *)one, (void *)one, cs_save, cs_moniker, cs_container, cs_show, cs_onshow, cs_layout
};

/* IOleInPlaceSite */
static HRESULT STDMETHODCALLTYPE ip_qi(IOleInPlaceSite *p, REFIID iid, void **out) { return site_qi(SITE_OF(p, inplace), iid, out); }
static HRESULT STDMETHODCALLTYPE ip_window(IOleInPlaceSite *p, HWND *h) { *h = main_wnd; return S_OK; }
static HRESULT STDMETHODCALLTYPE ip_help(IOleInPlaceSite *p, BOOL f) { return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE ip_can(IOleInPlaceSite *p) { return S_OK; }
static HRESULT STDMETHODCALLTYPE ip_on(IOleInPlaceSite *p) { say("site: OnInPlaceActivate"); return S_OK; }
static HRESULT STDMETHODCALLTYPE ip_onui(IOleInPlaceSite *p) { say("site: OnUIActivate"); return S_OK; }
static HRESULT STDMETHODCALLTYPE ip_context(IOleInPlaceSite *p, IOleInPlaceFrame **f, IOleInPlaceUIWindow **d, LPRECT pos, LPRECT clip, LPOLEINPLACEFRAMEINFO fi)
{
    RECT r;
    GetClientRect(main_wnd, &r);
    *f = &site.frame;
    *d = NULL;
    *pos = r;
    *clip = r;
    fi->fMDIApp = FALSE;
    fi->hwndFrame = main_wnd;
    fi->haccel = NULL;
    fi->cAccelEntries = 0;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE ip_scroll(IOleInPlaceSite *p, SIZE s) { return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE ip_offui(IOleInPlaceSite *p, BOOL f) { return S_OK; }
static HRESULT STDMETHODCALLTYPE ip_off(IOleInPlaceSite *p) { say("site: OnInPlaceDeactivate"); return S_OK; }
static HRESULT STDMETHODCALLTYPE ip_discard(IOleInPlaceSite *p) { return S_OK; }
static HRESULT STDMETHODCALLTYPE ip_undo(IOleInPlaceSite *p) { return S_OK; }
static HRESULT STDMETHODCALLTYPE ip_posrect(IOleInPlaceSite *p, LPCRECT r) { return S_OK; }

static IOleInPlaceSiteVtbl ip_vtbl = {
    ip_qi, (void *)one, (void *)one, ip_window, ip_help, ip_can, ip_on, ip_onui, ip_context,
    ip_scroll, ip_offui, ip_off, ip_discard, ip_undo, ip_posrect
};

/* IOleInPlaceFrame */
static HRESULT STDMETHODCALLTYPE fr_qi(IOleInPlaceFrame *p, REFIID iid, void **out) { return site_qi(SITE_OF(p, frame), iid, out); }
static HRESULT STDMETHODCALLTYPE fr_window(IOleInPlaceFrame *p, HWND *h) { *h = main_wnd; return S_OK; }
static HRESULT STDMETHODCALLTYPE fr_help(IOleInPlaceFrame *p, BOOL f) { return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE fr_border(IOleInPlaceFrame *p, LPRECT r) { return INPLACE_E_NOTOOLSPACE; }
static HRESULT STDMETHODCALLTYPE fr_reqborder(IOleInPlaceFrame *p, LPCBORDERWIDTHS b) { return INPLACE_E_NOTOOLSPACE; }
static HRESULT STDMETHODCALLTYPE fr_setborder(IOleInPlaceFrame *p, LPCBORDERWIDTHS b) { return S_OK; }
static HRESULT STDMETHODCALLTYPE fr_active(IOleInPlaceFrame *p, IOleInPlaceActiveObject *o, LPCOLESTR n) { say("frame: SetActiveObject %s", o ? "set" : "cleared"); return S_OK; }
static HRESULT STDMETHODCALLTYPE fr_insmenus(IOleInPlaceFrame *p, HMENU m, LPOLEMENUGROUPWIDTHS w) { return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE fr_setmenu(IOleInPlaceFrame *p, HMENU m, HOLEMENU h, HWND w) { return S_OK; }
static HRESULT STDMETHODCALLTYPE fr_rmmenus(IOleInPlaceFrame *p, HMENU m) { return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE fr_status(IOleInPlaceFrame *p, LPCOLESTR t) { return S_OK; }
static HRESULT STDMETHODCALLTYPE fr_modeless(IOleInPlaceFrame *p, BOOL f) { return S_OK; }
static HRESULT STDMETHODCALLTYPE fr_accel(IOleInPlaceFrame *p, LPMSG m, WORD id) { return S_FALSE; }

static IOleInPlaceFrameVtbl fr_vtbl = {
    fr_qi, (void *)one, (void *)one, fr_window, fr_help, fr_border, fr_reqborder, fr_setborder,
    fr_active, fr_insmenus, fr_setmenu, fr_rmmenus, fr_status, fr_modeless, fr_accel
};

/* ---- The events ---- */

static void text_of(VARIANT *v, char *out, int n)
{
    VARIANT *x = v;
    out[0] = 0;
    if (V_VT(x) == (VT_BYREF | VT_VARIANT))
        x = V_VARIANTREF(x);
    if (V_VT(x) == VT_BSTR && V_BSTR(x))
        WideCharToMultiByte(CP_ACP, 0, V_BSTR(x), -1, out, n, NULL, NULL);
}

static void next_step(void);

static HRESULT STDMETHODCALLTYPE ev_qi(IDispatch *p, REFIID iid, void **out) { return site_qi(SITE_OF(p, events), iid, out); }
static HRESULT STDMETHODCALLTYPE ev_count(IDispatch *p, UINT *n) { *n = 0; return S_OK; }
static HRESULT STDMETHODCALLTYPE ev_info(IDispatch *p, UINT i, LCID l, ITypeInfo **t) { *t = NULL; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE ev_ids(IDispatch *p, REFIID iid, LPOLESTR *names, UINT n, LCID l, DISPID *ids) { return E_NOTIMPL; }

static HRESULT STDMETHODCALLTYPE ev_invoke(IDispatch *p, DISPID id, REFIID iid, LCID l, WORD flags, DISPPARAMS *dp, VARIANT *res, EXCEPINFO *ex, UINT *err)
{
    char url[600];
    switch (id) {
    case DISPID_BEFORENAVIGATE2:
        text_of(&dp->rgvarg[5], url, sizeof url);
        if (strstr(url, "IE32E.HTM"))
            asked_e++;
        if (strstr(url, "CANCEL")) {
            *V_BOOLREF(&dp->rgvarg[0]) = VARIANT_TRUE;
            cancels++;
            say("event: BeforeNavigate2 %s (cancelled)", url);
        } else
            say("event: BeforeNavigate2 %s", url);
        break;
    case DISPID_NAVIGATECOMPLETE2:
        text_of(&dp->rgvarg[0], url, sizeof url);
        say("event: NavigateComplete2 %s", url);
        break;
    case DISPID_DOCUMENTCOMPLETE:
        text_of(&dp->rgvarg[0], url, sizeof url);
        say("event: DocumentComplete %s", url);
        completes++;
        if (testing)
            PostMessage(main_wnd, WM_APP, 0, 0);
        break;
    case DISPID_TITLECHANGE:
        text_of(&dp->rgvarg[0], url, sizeof url);
        say("event: TitleChange %s", url);
        break;
    case DISPID_COMMANDSTATECHANGE:
        if (V_I4(&dp->rgvarg[1]) == CSC_NAVIGATEBACK)
            back_enabled = V_BOOL(&dp->rgvarg[0]) != 0;
        else if (V_I4(&dp->rgvarg[1]) == CSC_NAVIGATEFORWARD)
            forward_enabled = V_BOOL(&dp->rgvarg[0]) != 0;
        break;
    case DISPID_DOWNLOADBEGIN:
        say("event: DownloadBegin");
        break;
    case DISPID_DOWNLOADCOMPLETE:
        say("event: DownloadComplete");
        break;
    case DISPID_STATUSTEXTCHANGE:
        break;
    default:
        say("event: %ld", id);
    }
    return S_OK;
}

static IDispatchVtbl ev_vtbl = { ev_qi, (void *)one, (void *)one, ev_count, ev_info, ev_ids, ev_invoke };

/* ---- IDocHostUIHandler: window.external is the site's "external" ---- */

static HRESULT STDMETHODCALLTYPE ui_qi(IDocHostUIHandler *p, REFIID iid, void **out) { return site_qi(SITE_OF(p, ui), iid, out); }
static HRESULT STDMETHODCALLTYPE ui_menu(IDocHostUIHandler *p, DWORD id, POINT *pt, IUnknown *c, IDispatch *r) { return S_FALSE; }
static HRESULT STDMETHODCALLTYPE ui_info(IDocHostUIHandler *p, DOCHOSTUIINFO *i) { i->dwFlags = 0; i->dwDoubleClick = 0; return S_OK; }
static HRESULT STDMETHODCALLTYPE ui_show(IDocHostUIHandler *p, DWORD id, IOleInPlaceActiveObject *a, IOleCommandTarget *c, IOleInPlaceFrame *f, IOleInPlaceUIWindow *d) { return S_FALSE; }
static HRESULT STDMETHODCALLTYPE ui_none(IDocHostUIHandler *p) { return S_OK; }
static HRESULT STDMETHODCALLTYPE ui_bool(IDocHostUIHandler *p, BOOL f) { return S_OK; }
static HRESULT STDMETHODCALLTYPE ui_border(IDocHostUIHandler *p, LPCRECT r, IOleInPlaceUIWindow *w, BOOL f) { return S_OK; }
static HRESULT STDMETHODCALLTYPE ui_accel(IDocHostUIHandler *p, LPMSG m, const GUID *g, DWORD id) { return S_FALSE; }
static HRESULT STDMETHODCALLTYPE ui_key(IDocHostUIHandler *p, LPOLESTR *k, DWORD r) { *k = NULL; return S_FALSE; }
static HRESULT STDMETHODCALLTYPE ui_drop(IDocHostUIHandler *p, IDropTarget *d, IDropTarget **o) { *o = NULL; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE ui_external(IDocHostUIHandler *p, IDispatch **d) { *d = &site.external; return S_OK; }
static HRESULT STDMETHODCALLTYPE ui_url(IDocHostUIHandler *p, DWORD t, LPWSTR in, LPWSTR *out) { *out = NULL; return S_FALSE; }
static HRESULT STDMETHODCALLTYPE ui_data(IDocHostUIHandler *p, IDataObject *in, IDataObject **out) { *out = NULL; return S_FALSE; }

static IDocHostUIHandlerVtbl ui_vtbl = {
    ui_qi, (void *)one, (void *)one, ui_menu, ui_info, ui_show, ui_none, ui_none, ui_bool, ui_bool, ui_bool,
    ui_border, ui_accel, ui_key, ui_drop, ui_external, ui_url, ui_data
};

/* IDocHostShowUI: confirm() is answered OK here; alert() is counted. */
static HRESULT STDMETHODCALLTYPE su_qi(IDocHostShowUI *p, REFIID iid, void **out) { return site_qi(SITE_OF(p, showui), iid, out); }
static HRESULT STDMETHODCALLTYPE su_message(IDocHostShowUI *p, HWND h, LPOLESTR text, LPOLESTR caption, DWORD type, LPOLESTR help, DWORD ctx, LRESULT *result)
{
    char t[256];
    WideCharToMultiByte(CP_ACP, 0, text, -1, t, sizeof t, NULL, NULL);
    say("ShowMessage %s (type %lx)", t, type);
    if ((type & 0xF) == MB_OKCANCEL)
        confirms++;
    else {
        alerts++;
        strcpy(alert_text, t);
    }
    *result = IDOK;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE su_help(IDocHostShowUI *p, HWND h, LPOLESTR f, UINT c, DWORD d, POINT pt, IDispatch *x) { return E_NOTIMPL; }
static IDocHostShowUIVtbl su_vtbl = { su_qi, (void *)one, (void *)one, su_message, su_help };

/* The external object: Hello(s, n, b), Version (5, then what is put),
 * Report(text). */
static HRESULT STDMETHODCALLTYPE ex_qi(IDispatch *p, REFIID iid, void **out)
{
    if (IsEqualIID(iid, &IID_IUnknown) || IsEqualIID(iid, &IID_IDispatch)) {
        *out = p;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}
static HRESULT STDMETHODCALLTYPE ex_ids(IDispatch *p, REFIID iid, LPOLESTR *names, UINT n, LCID l, DISPID *ids)
{
    if (wcscmp(names[0], L"Hello") == 0)
        ids[0] = 1;
    else if (wcscmp(names[0], L"Version") == 0)
        ids[0] = 2;
    else if (wcscmp(names[0], L"Report") == 0)
        ids[0] = 3;
    else {
        ids[0] = DISPID_UNKNOWN;
        return DISP_E_UNKNOWNNAME;
    }
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE ex_invoke(IDispatch *p, DISPID id, REFIID iid, LCID l, WORD flags, DISPPARAMS *dp, VARIANT *res, EXCEPINFO *ex, UINT *err)
{
    say("external: %ld flags %d, %u argument(s)", id, flags, dp->cArgs);
    switch (id) {
    case 1:
        /* Arguments come last first. */
        hello_ok = dp->cArgs == 3 && V_VT(&dp->rgvarg[2]) == VT_BSTR && wcscmp(V_BSTR(&dp->rgvarg[2]), L"text") == 0
                   && V_VT(&dp->rgvarg[1]) == VT_I4 && V_I4(&dp->rgvarg[1]) == 2 && V_VT(&dp->rgvarg[0]) == VT_BOOL && V_BOOL(&dp->rgvarg[0]);
        if (res) {
            V_VT(res) = VT_BSTR;
            V_BSTR(res) = SysAllocString(L"hello-ok");
        }
        return S_OK;
    case 2:
        if (flags & DISPATCH_PROPERTYPUT) {
            if (dp->cArgs == 1 && V_VT(&dp->rgvarg[0]) == VT_I4)
                version_put = V_I4(&dp->rgvarg[0]);
            return S_OK;
        }
        if (res) {
            V_VT(res) = VT_I4;
            V_I4(res) = 5;
        }
        return S_OK;
    case 3:
        report[0] = 0;
        if (dp->cArgs == 1 && V_VT(&dp->rgvarg[0]) == VT_BSTR)
            WideCharToMultiByte(CP_ACP, 0, V_BSTR(&dp->rgvarg[0]), -1, report, sizeof report, NULL, NULL);
        say("Report: %s", report);
        reports++;
        if (testing)
            PostMessage(main_wnd, WM_APP + 1, 0, 0);
        return S_OK;
    }
    return DISP_E_MEMBERNOTFOUND;
}
static IDispatchVtbl ex_vtbl = { ex_qi, (void *)one, (void *)one, ev_count, ev_info, ex_ids, ex_invoke };

/* ---- The test ---- */

static void page(const char *name, const char *body)
{
    char path[MAX_PATH];
    FILE *f;
    sprintf(path, "%s\\%s", dir, name);
    f = fopen(path, "w");
    if (f) {
        fputs(body, f);
        fclose(f);
    }
}

static void url_of(const char *name, WCHAR *out)
{
    char u[MAX_PATH + 16];
    char *c;
    sprintf(u, "file:///%s/%s", dir, name);
    for (c = u; *c; c++)
        if (*c == '\\')
            *c = '/';
    MultiByteToWideChar(CP_ACP, 0, u, -1, out, MAX_PATH + 16);
}

static void go(const char *name)
{
    WCHAR u[MAX_PATH + 16];
    BSTR b;
    VARIANT e;
    HRESULT r;
    url_of(name, u);
    b = SysAllocString(u);
    VariantInit(&e);
    r = IWebBrowser2_Navigate(web, b, &e, &e, &e, &e);
    SysFreeString(b);
    say("Navigate %s: %08lx", name, r);
}

static void location(char *url, char *title)
{
    BSTR b = NULL;
    url[0] = title[0] = 0;
    if (SUCCEEDED(IWebBrowser2_get_LocationURL(web, &b)) && b) {
        WideCharToMultiByte(CP_ACP, 0, b, -1, url, 600, NULL, NULL);
        SysFreeString(b);
    }
    b = NULL;
    if (SUCCEEDED(IWebBrowser2_get_LocationName(web, &b)) && b) {
        WideCharToMultiByte(CP_ACP, 0, b, -1, title, 200, NULL, NULL);
        SysFreeString(b);
    }
}

/* LocationURL by late binding. */
static void url_by_dispatch(char *out)
{
    OLECHAR *name = L"LocationURL";
    DISPID id;
    DISPPARAMS none = { NULL, NULL, 0, 0 };
    VARIANT v;
    out[0] = 0;
    if (FAILED(IWebBrowser2_GetIDsOfNames(web, &IID_NULL, &name, 1, 0, &id)))
        return;
    VariantInit(&v);
    if (SUCCEEDED(IWebBrowser2_Invoke(web, id, &IID_NULL, 0, DISPATCH_PROPERTYGET, &none, &v, NULL, NULL)))
        text_of(&v, out, 600);
    VariantClear(&v);
}

static void go_url(const WCHAR *u)
{
    BSTR b = SysAllocString(u);
    VARIANT e;
    VariantInit(&e);
    say("Navigate %ls: %08lx", u, IWebBrowser2_Navigate(web, b, &e, &e, &e, &e));
    SysFreeString(b);
}

static IHTMLDocument2 *document(void)
{
    IDispatch *d = NULL;
    IHTMLDocument2 *doc = NULL;
    HRESULT r = IWebBrowser2_get_Document(web, &d);
    say("  Document: %08lx %p", r, d);
    if (d) {
        IDispatch_QueryInterface(d, &IID_IHTMLDocument2, (void **)&doc);
        IDispatch_Release(d);
    }
    return doc;
}

static void finish(void)
{
    if (failures)
        say("IE32: FAIL (%d)", failures);
    else
        say("IE32: PASS");
    PostMessage(main_wnd, WM_CLOSE, 0, 0);
}

/* After each DocumentComplete (and the timer after the cancelled one). */
static void next_step(void)
{
    char url[600], title[200], durl[600];
    READYSTATE rs;
    VARIANT_BOOL busy;
    step++;
    say("step %d", step);
    switch (step) {
    case 1:
        location(url, title);
        url_by_dispatch(durl);
        IWebBrowser2_get_ReadyState(web, &rs);
        IWebBrowser2_get_Busy(web, &busy);
        say("  LocationURL %s, LocationName %s, ReadyState %d, Busy %d", url, title, rs, busy);
        check(strstr(url, "IE32A.HTM") != NULL, "LocationURL is page A");
        check(strcmp(title, "Page A") == 0, "LocationName is its title");
        check(strcmp(url, durl) == 0, "LocationURL through IDispatch");
        check(rs == READYSTATE_COMPLETE && !busy, "ReadyState complete, not busy");
        check(back_enabled == 0, "Back disabled");
        go("IE32B.HTM");
        break;
    case 2:
        location(url, title);
        check(strstr(url, "IE32B.HTM") != NULL, "on page B");
        check(back_enabled == 1, "Back enabled");
        say("GoBack: %08lx", IWebBrowser2_GoBack(web));
        break;
    case 3:
        location(url, title);
        check(strstr(url, "IE32A.HTM") != NULL, "back on page A");
        check(forward_enabled == 1, "Forward enabled");
        go("IE32CANCEL.HTM");
        SetTimer(main_wnd, 1, 3000, NULL);
        break;
    case 4:
        location(url, title);
        check(cancels == 1, "BeforeNavigate2 cancelled the page");
        check(strstr(url, "IE32A.HTM") != NULL, "still on page A");
        go("IE32D.HTM");
        break;
    case 5:
        location(url, title);
        check(strstr(url, "IE32D.HTM") != NULL, "on page D, whose script goes on");
        break;
    case 6:
        location(url, title);
        check(asked_e == 1, "BeforeNavigate2 for the script's navigation");
        check(strstr(url, "IE32E.HTM") != NULL && strcmp(title, "Page E") == 0, "on page E");
        SetTimer(main_wnd, 3, 500, NULL);
        go_url(L"res://IE32.EXE/RES.HTM");
        break;
    case 7: {
        /* The resource page has reported. */
        location(url, title);
        say("  %s, %s", url, title);
        check(strcmp(report, "hello-ok|v5|def|js") == 0, "res: page, its script from a resource, window.external, prompt's answer");
        check(hello_ok, "window.external.Hello's arguments");
        check(version_put == 7, "window.external.Version = 7");
        check(confirms == 1 && alerts == 1 && strcmp(alert_text, "yes js") == 0, "confirm and alert through IDocHostShowUI");
        check(strncmp(url, "res://", 6) == 0 && strcmp(title, "Res page") == 0, "LocationURL and LocationName of the res: page");
        KillTimer(main_wnd, 3);
        go_url(L"about:blank");
        break;
    }
    case 8: {
        IHTMLDocument2 *doc = document();
        SAFEARRAY *sa;
        VARIANT *v;
        check(doc != NULL, "Document gives IHTMLDocument2");
        if (!doc) {
            finish();
            break;
        }
        completes_before = completes;
        sa = SafeArrayCreateVector(VT_VARIANT, 0, 1);
        SafeArrayAccessData(sa, (void **)&v);
        V_VT(v) = VT_BSTR;
        V_BSTR(v) = SysAllocString(L"<html><head><title>Written</title></head><body><h1>Written</h1>"
                                   L"<script>window.external.Report('written:' + document.title)</script></body></html>");
        SafeArrayUnaccessData(sa);
        say("  write: %08lx", IHTMLDocument2_write(doc, sa));
        say("  close: %08lx", IHTMLDocument2_close(doc));
        SafeArrayDestroy(sa);
        IHTMLDocument2_Release(doc);
        break;
    }
    case 9: {
        IHTMLDocument2 *doc;
        IPersistStreamInit *psi = NULL;
        IStream *st = NULL;
        HGLOBAL g;
        static const char html[] = "<html><head><title>Loaded</title></head><body><h1>Loaded</h1>"
                                   "<script>window.external.Report('loaded:' + document.title)</script></body></html>";
        location(url, title);
        check(strcmp(report, "written:Written") == 0, "IHTMLDocument2::write shows the HTML");
        check(completes == completes_before, "no DocumentComplete for written HTML");
        check(strcmp(title, "Written") == 0, "LocationName of the written page");
        doc = document();
        if (doc) {
            IHTMLDocument2_QueryInterface(doc, &IID_IPersistStreamInit, (void **)&psi);
            IHTMLDocument2_Release(doc);
        }
        check(psi != NULL, "the Document's IPersistStreamInit");
        if (!psi) {
            finish();
            break;
        }
        g = GlobalAlloc(GMEM_MOVEABLE, sizeof html - 1);
        memcpy(GlobalLock(g), html, sizeof html - 1);
        GlobalUnlock(g);
        CreateStreamOnHGlobal(g, TRUE, &st);
        say("  Load: %08lx", IPersistStreamInit_Load(psi, st));
        IStream_Release(st);
        IPersistStreamInit_Release(psi);
        break;
    }
    case 10:
        location(url, title);
        check(strcmp(report, "loaded:Loaded") == 0, "IPersistStreamInit::Load shows the HTML");
        check(strcmp(title, "Loaded") == 0, "LocationName of the loaded page");
        go_url(L"about:<title>About</title><script>window.external.Report('about:'+document.title)</script>");
        break;
    case 11:
        check(strcmp(report, "about:About") == 0, "about: with HTML");
        finish();
        break;
    }
}

/* ---- The window ---- */

static void place(void)
{
    IOleInPlaceObject *ipo;
    RECT r;
    if (!ole || FAILED(IOleObject_QueryInterface(ole, &IID_IOleInPlaceObject, (void **)&ipo)))
        return;
    GetClientRect(main_wnd, &r);
    IOleInPlaceObject_SetObjectRects(ipo, &r, &r);
    IOleInPlaceObject_Release(ipo);
}

static LRESULT CALLBACK wnd_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    switch (m) {
    case WM_SIZE:
        place();
        return 0;
    case WM_APP:
        /* DocumentComplete: the steps that wait for it. */
        if ((step <= 5 && step != 3) || step == 7)
            next_step();
        return 0;
    case WM_APP + 1:
        /* A page reported: a moment later, so that its "done" has come. */
        SetTimer(h, 4, 1000, NULL);
        return 0;
    case WM_TIMER:
        if (wp == 3) {
            /* Answer prompt()'s dialog with what it offers. */
            HWND d = FindWindow(NULL, "Explorer User Prompt");
            if (d) {
                say("prompt dialog: OK");
                PostMessage(d, WM_COMMAND, IDOK, 0);
            }
            return 0;
        }
        KillTimer(h, wp);
        if (wp == 1 && step == 3)
            next_step();
        else if (wp == 4)
            next_step();
        else if (wp == 2) {
            say("IE32: FAIL (timed out at step %d)", step);
            PostMessage(h, WM_CLOSE, 0, 0);
        }
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProc(h, m, wp, lp);
}

int main(int argc, char **argv)
{
    WNDCLASS wc;
    MSG msg;
    HRESULT r;
    IPersistStreamInit *psi;
    IConnectionPointContainer *cpc;
    IConnectionPoint *cp;
    DWORD cookie = 0;
    RECT rc;
    const char *start = NULL;
    int i;

    for (i = 1; i < argc; i++) {
        if (stricmp(argv[i], "-test") == 0)
            testing = 1;
        else
            start = argv[i];
    }
    GetCurrentDirectory(sizeof dir, dir);
    logf = fopen("IE32.LOG", "w");
    if (testing) {
        page("IE32A.HTM", "<html><head><title>Page A</title></head><body><h1>Page A</h1><p><a href=\"IE32B.HTM\">To page B</a></p></body></html>");
        page("IE32B.HTM", "<html><head><title>Page B</title></head><body><h1>Page B</h1><p>The second page.</p></body></html>");
        page("IE32D.HTM", "<html><head><title>Page D</title></head><body><h1>Page D</h1><script>setTimeout(function(){location.href='IE32E.HTM';},300);</script></body></html>");
        page("IE32E.HTM", "<html><head><title>Page E</title></head><body><h1>Page E</h1><p>A script brought you here.</p></body></html>");
    }
    OleInitialize(NULL);
    site.client.lpVtbl = &cs_vtbl;
    site.inplace.lpVtbl = &ip_vtbl;
    site.frame.lpVtbl = &fr_vtbl;
    site.events.lpVtbl = &ev_vtbl;
    site.ui.lpVtbl = &ui_vtbl;
    site.showui.lpVtbl = &su_vtbl;
    site.external.lpVtbl = &ex_vtbl;

    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = wnd_proc;
    wc.hInstance = GetModuleHandle(NULL);
    wc.hCursor = LoadCursor(NULL, IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = "IE32";
    RegisterClass(&wc);
    main_wnd = CreateWindow("IE32", "IE32: the WebBrowser control", WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, 40, 40, 760, 540, NULL, NULL, wc.hInstance, NULL);

    r = CoCreateInstance(&CLSID_WebBrowser, NULL, CLSCTX_INPROC_SERVER, &IID_IOleObject, (void **)&ole);
    say("CoCreateInstance(CLSID_WebBrowser): %08lx", r);
    if (FAILED(r)) {
        say("IE32: FAIL (no WebBrowser control)");
        return 1;
    }
    r = IOleObject_SetClientSite(ole, &site.client);
    say("SetClientSite: %08lx", r);
    if (SUCCEEDED(IOleObject_QueryInterface(ole, &IID_IPersistStreamInit, (void **)&psi))) {
        say("InitNew: %08lx", IPersistStreamInit_InitNew(psi));
        IPersistStreamInit_Release(psi);
    }
    r = IOleObject_QueryInterface(ole, &IID_IWebBrowser2, (void **)&web);
    say("IWebBrowser2: %08lx", r);
    if (FAILED(r)) {
        say("IE32: FAIL (no IWebBrowser2)");
        return 1;
    }
    if (SUCCEEDED(IOleObject_QueryInterface(ole, &IID_IConnectionPointContainer, (void **)&cpc))) {
        if (SUCCEEDED(IConnectionPointContainer_FindConnectionPoint(cpc, &DIID_DWebBrowserEvents2, &cp))) {
            r = IConnectionPoint_Advise(cp, (IUnknown *)&site.events, &cookie);
            say("Advise: %08lx (cookie %lu)", r, cookie);
            IConnectionPoint_Release(cp);
        }
        IConnectionPointContainer_Release(cpc);
    }
    ShowWindow(main_wnd, SW_SHOW);
    GetClientRect(main_wnd, &rc);
    r = IOleObject_DoVerb(ole, OLEIVERB_INPLACEACTIVATE, NULL, &site.client, 0, main_wnd, &rc);
    say("DoVerb(OLEIVERB_INPLACEACTIVATE): %08lx", r);
    if (testing) {
        SetTimer(main_wnd, 2, 120000, NULL);
        go("IE32A.HTM");
    } else {
        WCHAR u[600];
        BSTR b;
        VARIANT e;
        MultiByteToWideChar(CP_ACP, 0, start ? start : "about:home", -1, u, 600);
        b = SysAllocString(u);
        VariantInit(&e);
        say("Navigate: %08lx", IWebBrowser2_Navigate(web, b, &e, &e, &e, &e));
        SysFreeString(b);
    }
    while (GetMessage(&msg, NULL, 0, 0)) {
        TranslateMessage(&msg);
        DispatchMessage(&msg);
    }
    IOleObject_Close(ole, OLECLOSE_NOSAVE);
    IOleObject_SetClientSite(ole, NULL);
    IWebBrowser2_Release(web);
    IOleObject_Release(ole);
    OleUninitialize();
    if (logf)
        fclose(logf);
    return failures ? 1 : 0;
}
