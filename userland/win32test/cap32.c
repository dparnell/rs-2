/* CAP32: webcams for Windows programs (W32CAP.DLL, docs/WIN32.md
 * "Webcams"): AVICAP32's capture window, and DirectShow's capture graph.
 *
 *   CAP32            a window with the camera in it twice: on the left
 *                    AVICAP32's preview, on the right DirectShow's
 *                    (the Camera menu: AVICAP32's dialogs, copy, save)
 *   CAP32 -test [S]  the tests, the result last: "CAP32: PASS" or
 *                    "CAP32: FAIL ..." (also in CAP32.LOG), then the
 *                    window for S seconds
 *   CAP32 -menu N    the window, and its menu's item N after 2 seconds
 *
 * The pictures are checked against the webcam of tools/fakecam (cargo
 * xtask run --usb-camera): eight colour bars, and in the lowest eighth the
 * picture's number. With another camera only the sizes are.
 * (CAP64: the same for x64, its log CAP64.LOG.)
 */
#define COBJMACROS
#include <windows.h>
#include <vfw.h>
#include <dshow.h>
#include <ks.h>
#include <ksmedia.h>
#include <qedit.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#ifdef _WIN64
#define ME "CAP64"
#else
#define ME "CAP32"
#endif

/* (Not in every MinGW's libraries.) */
static const GUID clsid_grabber = { 0xC1F400A0, 0x3F08, 0x11d3, { 0x9F, 0x0B, 0x00, 0x60, 0x08, 0x03, 0x9E, 0x37 } };
static const GUID clsid_null = { 0xC1F400A4, 0x3F08, 0x11d3, { 0x9F, 0x0B, 0x00, 0x60, 0x08, 0x03, 0x9E, 0x37 } };
static const GUID iid_grabber = { 0x6B652FFF, 0x11FE, 0x4fce, { 0x92, 0xAD, 0x02, 0x66, 0xB5, 0xD7, 0xC7, 0x8F } };
static const GUID iid_grabber_cb = { 0x0579154A, 0x2B53, 0x4994, { 0xB0, 0xD0, 0xE7, 0x73, 0x14, 0x8E, 0xFF, 0x85 } };

static FILE *log_;
static int checks, failures, fake;
static HWND main_wnd, cap;

static void say(const char *f, ...)
{
    char b[600];
    va_list a;
    va_start(a, f);
    vsnprintf(b, sizeof b, f, a);
    va_end(a);
    puts(b);
    fflush(stdout);
    OutputDebugStringA(b);
    if (log_) {
        fprintf(log_, "%s\n", b);
        fflush(log_);
    }
}

static int check(int ok, const char *f, ...)
{
    char b[400];
    va_list a;
    va_start(a, f);
    vsnprintf(b, sizeof b, f, a);
    va_end(a);
    checks++;
    if (!ok)
        failures++;
    say(ME ": %s: %s", ok ? "ok" : "FAILED", b);
    return ok;
}

static void pump(DWORD ms)
{
    DWORD from = GetTickCount();
    MSG m;
    do {
        while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE)) {
            TranslateMessage(&m);
            DispatchMessageA(&m);
        }
        Sleep(5);
    } while (GetTickCount() - from < ms);
}

/* ---- What a picture shows ---- */

static const BYTE bars[8][3] = { { 235, 235, 235 }, { 220, 220, 20 }, { 20, 220, 220 }, { 20, 220, 20 }, { 220, 20, 220 }, { 220, 20, 20 }, { 20, 20, 220 }, { 20, 20, 20 } };

static int near_(int a, int b) { return a - b < 45 && b - a < 45; }

/* The pixel (x, y) of a DIB with its bottom row first. */
static COLORREF pel(const BYTE *bits, int bpp, int w, int h, int x, int y)
{
    const BYTE *p = bits + (h - 1 - y) * ((w * bpp / 8 + 3) & ~3) + x * (bpp / 8);
    if (bpp == 16) {
        int v = p[0] | p[1] << 8;
        return RGB((v >> 10 & 31) * 255 / 31, (v >> 5 & 31) * 255 / 31, (v & 31) * 255 / 31);
    }
    return RGB(p[2], p[1], p[0]);
}

static int is_bar(COLORREF c, int i)
{
    return near_(GetRValue(c), bars[i][0]) && near_(GetGValue(c), bars[i][1]) && near_(GetBValue(c), bars[i][2]);
}

/* How many of the eight bars are where they should be; without the fake
 * camera: all. */
static int bars_in(const BYTE *bits, int bpp, int w, int h)
{
    int i, n = 0;
    for (i = 0; i < 8; i++)
        n += is_bar(pel(bits, bpp, w, h, w * (2 * i + 1) / 16, h * 78 / 100), i);
    return fake ? n : 8;
}

static int number_in(const BYTE *bits, int bpp, int w, int h)
{
    int i, n = 0;
    for (i = 0; i < 4; i++)
        n = n * 2 + (GetGValue(pel(bits, bpp, w, h, w * (2 * i + 1) / 8, h * 15 / 16)) > 128);
    return n;
}

/* The bars on a window. */
static int bars_on(HWND h)
{
    RECT r;
    HDC dc = GetDC(h);
    int i, n = 0;
    GetClientRect(h, &r);
    for (i = 0; i < 8; i++)
        n += is_bar(GetPixel(dc, r.right * (2 * i + 1) / 16, r.bottom * 78 / 100), i);
    ReleaseDC(h, dc);
    return fake ? n : 8;
}

/* ---- AVICAP32 ---- */

static int frames, frame_bars, frame_size, numbers, mark, errors, last_error, statuses[1000];
static int streamed, stream_bars, yields;
static BITMAPINFOHEADER now;

static LRESULT CALLBACK on_frame(HWND h, LPVIDEOHDR v)
{
    frames++;
    frame_size = v->dwBytesUsed;
    if (now.biCompression == BI_RGB) {
        frame_bars = bars_in(v->lpData, now.biBitCount, now.biWidth, now.biHeight);
        numbers |= 1 << number_in(v->lpData, now.biBitCount, now.biWidth, now.biHeight);
    }
    /* A mark in the lower left corner, to be seen on the window. */
    if (mark)
        memset(v->lpData, 0x80, ((now.biWidth * 3 + 3) & ~3) * (now.biHeight / 16));
    return 0;
}

static LRESULT CALLBACK on_error(HWND h, int id, LPCSTR s)
{
    if (id) {
        errors++;
        last_error = id;
        say(ME ":   error callback: %d \"%s\"", id, s);
    }
    return 0;
}

static LRESULT CALLBACK on_status(HWND h, int id, LPCSTR s)
{
    if (id >= 0 && id < 1000)
        statuses[id]++;
    return 0;
}

static LRESULT CALLBACK on_stream(HWND h, LPVIDEOHDR v)
{
    streamed++;
    stream_bars = bars_in(v->lpData, now.biBitCount, now.biWidth, now.biHeight);
    return 0;
}

static LRESULT CALLBACK on_yield(HWND h)
{
    yields++;
    return 1;
}

static int set_format(int w, int h, int bpp, DWORD four)
{
    BITMAPINFOHEADER b;
    memset(&b, 0, sizeof b);
    b.biSize = sizeof b;
    b.biWidth = w;
    b.biHeight = h;
    b.biPlanes = 1;
    b.biBitCount = bpp;
    b.biCompression = four;
    b.biSizeImage = ((w * bpp / 8 + 3) & ~3) * h;
    if (!capSetVideoFormat(cap, &b, sizeof b))
        return 0;
    memset(&now, 0, sizeof now);
    capGetVideoFormat(cap, &now, sizeof now);
    return now.biWidth == w && now.biHeight == h && now.biBitCount == bpp && now.biCompression == four;
}

static void test_avicap(void)
{
    char name[100], version[100], name2[100];
    WCHAR wide[100];
    CAPDRIVERCAPS dc;
    CAPSTATUS st;
    CAPTUREPARMS cp;
    DWORD t;
    int i;

    if (!check(capGetDriverDescriptionA(0, name, sizeof name, version, sizeof version), "capGetDriverDescriptionA"))
        return;
    say(ME ":   \"%s\", \"%s\"", name, version);
    fake = strstr(name, "rs2") || strstr(name, "ake") || strstr(name, "est");
    capGetDriverDescriptionW(0, wide, 100, NULL, 0);
    WideCharToMultiByte(CP_ACP, 0, wide, -1, name2, 100, 0, 0);
    check(!strcmp(name, name2), "capGetDriverDescriptionW says the same");
    check(!capGetDriverDescriptionA(9, name2, 100, version, 100), "there is no camera 9");

    cap = capCreateCaptureWindowA("capture", WS_CHILD | WS_VISIBLE, 0, 0, 320, 240, main_wnd, 7);
    if (!check(cap != 0 && GetParent(cap) == main_wnd && GetDlgCtrlID(cap) == 7, "capCreateCaptureWindow"))
        return;
    capSetCallbackOnError(cap, on_error);
    capSetCallbackOnStatus(cap, on_status);
    capSetUserData(cap, 1234);
    check(capGetUserData(cap) == 1234, "user data");
    check(!capGrabFrame(cap) && errors == 1, "no picture before a camera is connected");
    check(!capDriverConnect(cap, 9) && errors == 2, "camera 9 is not connected");
    if (!check(capDriverConnect(cap, 0), "WM_CAP_DRIVER_CONNECT"))
        return;
    check(capDriverGetName(cap, name2, 100) && !strcmp(name, name2), "the driver's name");
    memset(&dc, 0x55, sizeof dc);
    check(capDriverGetCaps(cap, &dc, sizeof dc) && dc.fCaptureInitialized == 1 && dc.fHasDlgVideoFormat == 1 && !dc.fHasOverlay && !dc.hVideoExtOut, "CAPDRIVERCAPS");
    memset(&st, 0x55, sizeof st);
    capGetVideoFormat(cap, &now, sizeof now);
    i = capGetStatus(cap, &st, sizeof st);
    check(i && st.uiImageWidth == (UINT)now.biWidth && st.uiImageHeight == (UINT)now.biHeight && !st.fLiveWindow && !st.fCapturingNow,
          "CAPSTATUS: %u x %u", st.uiImageWidth, st.uiImageHeight);
    check(now.biBitCount == 24 && now.biCompression == BI_RGB && capGetVideoFormatSize(cap) >= sizeof now, "the format: %ld x %ld, %d bits", now.biWidth, now.biHeight, now.biBitCount);

    capPreviewScale(cap, TRUE);
    capSetCallbackOnFrame(cap, on_frame);
    check(capGrabFrame(cap) && frames == 1, "WM_CAP_GRAB_FRAME calls the frame callback");
    check(frame_size == (int)now.biSizeImage && frame_bars == 8, "it shows the bars: %d of 8 (%d bytes)", frame_bars, frame_size);
    check(bars_on(cap) == 8, "they are on the window: %d of 8", bars_on(cap));
    mark = 1;
    capGrabFrameNoStop(cap);
    mark = 0;
    {
        HDC h = GetDC(cap);
        COLORREF c = GetPixel(h, 5, 236);
        ReleaseDC(cap, h);
        check(near_(GetRValue(c), 128) && near_(GetGValue(c), 128) && near_(GetBValue(c), 128), "what the callback draws is shown (%06lx)", c);
    }

    frames = numbers = 0;
    capPreviewRate(cap, 30);
    check(capPreview(cap, TRUE), "WM_CAP_SET_PREVIEW");
    pump(4000);
    capGetStatus(cap, &st, sizeof st);
    for (i = 0; numbers; numbers &= numbers - 1)
        i++;
    check(frames >= 8 && i >= 4 && frame_bars == 8 && st.fLiveWindow, "the preview: %d pictures in 4 s, %d different ones", frames, i);
    capPreviewRate(cap, 1000);
    frames = 0;
    pump(3200);
    check(frames >= 2 && frames <= 4, "one a second: %d in 3.2 s", frames);
    check(capGrabFrame(cap), "a picture while it runs");
    capGetStatus(cap, &st, sizeof st);
    check(!st.fLiveWindow, "that ends the preview");

    {
        static const struct { int w, h, bpp; } f[] = { { 320, 240, 24 }, { 320, 240, 32 }, { 320, 240, 16 }, { 160, 120, 24 }, { 640, 480, 32 }, { 640, 480, 24 } };
        for (i = 0; i < 6; i++) {
            int ok = set_format(f[i].w, f[i].h, f[i].bpp, BI_RGB);
            frame_bars = 0;
            ok = ok && capGrabFrame(cap);
            check(ok && frame_bars == 8 && frame_size == (int)now.biSizeImage && bars_on(cap) == 8, "%d x %d, %d bits: %d bytes, %d bars, %d on the window", f[i].w, f[i].h, f[i].bpp, frame_size, frame_bars, bars_on(cap));
        }
    }
    if (set_format(640, 480, 16, mmioFOURCC('Y', 'U', 'Y', '2')) && check(capGrabFrame(cap), "YUY2"))
        check(frame_size == 640 * 480 * 2 && bars_on(cap) == 8, "640 x 480, YUY2: %d bytes, %d bars on the window", frame_size, bars_on(cap));
    i = errors;
    check(!set_format(5000, 5000, 24, BI_RGB) && errors == i + 1, "5000 x 5000 is refused");
    set_format(640, 480, 24, BI_RGB);
    capGrabFrame(cap);

    check(capEditCopy(cap), "WM_CAP_EDIT_COPY");
    if (OpenClipboard(main_wnd)) {
        HANDLE g = GetClipboardData(CF_DIB);
        BITMAPINFOHEADER *b = g ? GlobalLock(g) : NULL;
        check(b && b->biWidth == 640 && b->biHeight == 480 && bars_in((BYTE *)(b + 1), 24, 640, 480) == 8, "the clipboard has it");
        if (b)
            GlobalUnlock(g);
        CloseClipboard();
    }
    DeleteFileA("CAPTEST.BMP");
    check(capFileSaveDIB(cap, "CAPTEST.BMP"), "WM_CAP_FILE_SAVEDIB");
    {
        BYTE *b = calloc(1, 54 + 640 * 480 * 3);
        FILE *f = fopen("CAPTEST.BMP", "rb");
        i = f ? (int)fread(b, 1, 54 + 640 * 480 * 3, f) : 0;
        if (f)
            fclose(f);
        check(i == 54 + 640 * 480 * 3 && b[0] == 'B' && b[10] == 54 && bars_in(b + 54, 24, 640, 480) == 8, "the file has it: %d bytes", i);
        free(b);
    }
    i = errors;
    check(!capFileSaveDIB(cap, "C:\\NO\\SUCH\\DIR\\A.BMP") && errors == i + 1 && last_error == 406, "a path that is not there");

    /* A sequence, on this thread and on its own. */
    capSetCallbackOnFrame(cap, NULL);
    capSetCallbackOnVideoStream(cap, on_stream);
    capSetCallbackOnYield(cap, on_yield);
    capCaptureGetSetup(cap, &cp, sizeof cp);
    check(cp.vKeyAbort == VK_ESCAPE && cp.dwRequestMicroSecPerFrame == 66667, "CAPTUREPARMS");
    cp.fLimitEnabled = TRUE;
    cp.wTimeLimit = 2;
    cp.fCaptureAudio = FALSE;
    check(capCaptureSetSetup(cap, &cp, sizeof cp), "WM_CAP_SET_SEQUENCE_SETUP");
    t = GetTickCount();
    i = capCaptureSequenceNoFile(cap);
    check(i && streamed >= 4 && stream_bars == 8 && yields > 0, "WM_CAP_SEQUENCE_NOFILE: %d pictures in %lu ms", streamed, GetTickCount() - t);
    check(statuses[300] == 1 && statuses[301] == 1, "its status callbacks");
    cp.fLimitEnabled = FALSE;
    cp.fYield = TRUE;
    capCaptureSetSetup(cap, &cp, sizeof cp);
    streamed = 0;
    t = GetTickCount();
    check(capCaptureSequenceNoFile(cap) && GetTickCount() - t < 1000, "on a thread of its own");
    pump(2000);
    capGetStatus(cap, &st, sizeof st);
    check(st.fCapturingNow && st.dwCurrentVideoFrame > 2 && streamed > 2, "it goes on: %d pictures", streamed);
    capCaptureStop(cap);
    pump(700);
    capGetStatus(cap, &st, sizeof st);
    check(!st.fCapturingNow && statuses[301] == 2, "WM_CAP_STOP");
    capSetCallbackOnVideoStream(cap, NULL);

    check(capDriverDisconnect(cap) && !capDriverDisconnect(cap) && !capGrabFrame(cap), "WM_CAP_DRIVER_DISCONNECT");
    DestroyWindow(cap);
    check(!IsWindow(cap), "the window goes");
    cap = 0;
}

/* ---- DirectShow ---- */

static volatile LONG cb_calls, cb_samples, cb_bars;
static int cb_w, cb_h;

static HRESULT STDMETHODCALLTYPE cb_qi(ISampleGrabberCB *t, REFIID iid, void **o)
{
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &iid_grabber_cb)) {
        *o = t;
        return S_OK;
    }
    *o = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE cb_ref(ISampleGrabberCB *t) { return 1; }
static HRESULT STDMETHODCALLTYPE cb_sample(ISampleGrabberCB *t, double time, IMediaSample *s)
{
    BYTE *p;
    REFERENCE_TIME a, b;
    if (IMediaSample_GetPointer(s, &p) == S_OK && IMediaSample_GetActualDataLength(s) == cb_w * cb_h * 3 && IMediaSample_GetTime(s, &a, &b) == S_OK && b > a)
        InterlockedExchange(&cb_bars, bars_in(p, 24, cb_w, cb_h));
    InterlockedIncrement(&cb_samples);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE cb_buffer(ISampleGrabberCB *t, double time, BYTE *p, LONG n)
{
    if (n == cb_w * cb_h * 3)
        InterlockedExchange(&cb_bars, bars_in(p, 24, cb_w, cb_h));
    InterlockedIncrement(&cb_calls);
    return S_OK;
}
static ISampleGrabberCBVtbl cb_vtbl = { cb_qi, cb_ref, cb_ref, cb_sample, cb_buffer };
static ISampleGrabberCB callback = { &cb_vtbl };

static void free_type(AM_MEDIA_TYPE *t)
{
    if (t) {
        CoTaskMemFree(t->pbFormat);
        CoTaskMemFree(t);
    }
}

/* A camera's moniker. */
static IMoniker *device(int i, int *count)
{
    ICreateDevEnum *e;
    IEnumMoniker *all = NULL;
    IMoniker *m, *it = NULL;
    *count = 0;
    if (CoCreateInstance(&CLSID_SystemDeviceEnum, NULL, CLSCTX_INPROC_SERVER, &IID_ICreateDevEnum, (void **)&e) != S_OK)
        return NULL;
    if (ICreateDevEnum_CreateClassEnumerator(e, &CLSID_VideoInputDeviceCategory, &all, 0) == S_OK) {
        while (IEnumMoniker_Next(all, 1, &m, NULL) == S_OK) {
            if (*count == i)
                it = m;
            else
                IMoniker_Release(m);
            ++*count;
        }
        IEnumMoniker_Release(all);
    }
    ICreateDevEnum_Release(e);
    return it;
}

static int text_of(IMoniker *m, const WCHAR *what, char *out, int n)
{
    IPropertyBag *b;
    VARIANT v;
    int ok;
    *out = 0;
    if (IMoniker_BindToStorage(m, 0, 0, &IID_IPropertyBag, (void **)&b) != S_OK)
        return 0;
    VariantInit(&v);
    ok = IPropertyBag_Read(b, what, &v, NULL) == S_OK && v.vt == VT_BSTR;
    if (ok)
        WideCharToMultiByte(CP_ACP, 0, v.bstrVal, -1, out, n, 0, 0);
    VariantClear(&v);
    IPropertyBag_Release(b);
    return ok;
}

struct graph {
    IGraphBuilder *g;
    ICaptureGraphBuilder2 *b;
    IMediaControl *c;
    IMediaEventEx *e;
    IVideoWindow *w;
    IBaseFilter *cam;
};

static int make_graph(struct graph *g)
{
    int n;
    HRESULT r;
    IMoniker *m = device(0, &n);
    memset(g, 0, sizeof *g);
    if (!m)
        return 0;
    r = IMoniker_BindToObject(m, 0, 0, &IID_IBaseFilter, (void **)&g->cam);
    IMoniker_Release(m);
    if (r != S_OK)
        return 0;
    r = CoCreateInstance(&CLSID_FilterGraph, NULL, CLSCTX_INPROC_SERVER, &IID_IGraphBuilder, (void **)&g->g);
    if (r == S_OK)
        r = CoCreateInstance(&CLSID_CaptureGraphBuilder2, NULL, CLSCTX_INPROC_SERVER, &IID_ICaptureGraphBuilder2, (void **)&g->b);
    if (r == S_OK)
        r = ICaptureGraphBuilder2_SetFiltergraph(g->b, g->g);
    if (r == S_OK)
        r = IGraphBuilder_AddFilter(g->g, g->cam, L"Camera");
    if (r == S_OK)
        r = IGraphBuilder_QueryInterface(g->g, &IID_IMediaControl, (void **)&g->c);
    if (r == S_OK)
        r = IGraphBuilder_QueryInterface(g->g, &IID_IMediaEventEx, (void **)&g->e);
    if (r == S_OK)
        r = IGraphBuilder_QueryInterface(g->g, &IID_IVideoWindow, (void **)&g->w);
    return r == S_OK;
}

/* How many references are left to the graph. */
static int drop_graph(struct graph *g)
{
    ULONG n = 0;
    if (g->c)
        IMediaControl_Stop(g->c);
    if (g->w) {
        IVideoWindow_put_Visible(g->w, OAFALSE);
        IVideoWindow_put_Owner(g->w, 0);
        IVideoWindow_Release(g->w);
    }
    if (g->c)
        IMediaControl_Release(g->c);
    if (g->e)
        IMediaEventEx_Release(g->e);
    if (g->b)
        ICaptureGraphBuilder2_Release(g->b);
    if (g->cam)
        IBaseFilter_Release(g->cam);
    if (g->g)
        n = IGraphBuilder_Release(g->g);
    return n;
}

/* A picture size and format for the camera (0: any). */
static int choose(struct graph *g, int w, int h, DWORD four, int say_all)
{
    IAMStreamConfig *s;
    AM_MEDIA_TYPE *t;
    BYTE caps[256];
    int i, n = 0, size = 0, ok = 0;
    if (ICaptureGraphBuilder2_FindInterface(g->b, &PIN_CATEGORY_CAPTURE, &MEDIATYPE_Video, g->cam, &IID_IAMStreamConfig, (void **)&s) != S_OK)
        return 0;
    IAMStreamConfig_GetNumberOfCapabilities(s, &n, &size);
    for (i = 0; i < n; i++) {
        VIDEOINFOHEADER *v;
        if (size != sizeof(VIDEO_STREAM_CONFIG_CAPS) || IAMStreamConfig_GetStreamCaps(s, i, &t, caps) != S_OK)
            break;
        v = (VIDEOINFOHEADER *)t->pbFormat;
        if (say_all) {
            VIDEO_STREAM_CONFIG_CAPS *c = (VIDEO_STREAM_CONFIG_CAPS *)caps;
            say(ME ":   %ld x %ld %.4s, %d bits, %.1f to %.1f a second", v->bmiHeader.biWidth, v->bmiHeader.biHeight, (char *)&t->subtype, v->bmiHeader.biBitCount,
                1e7 / c->MaxFrameInterval, 1e7 / c->MinFrameInterval);
        }
        if (!ok && v->bmiHeader.biWidth == w && v->bmiHeader.biHeight == h && (!four || t->subtype.Data1 == four))
            ok = IAMStreamConfig_SetFormat(s, t) == S_OK;
        free_type(t);
    }
    if (ok && IAMStreamConfig_GetFormat(s, &t) == S_OK) {
        ok = ((VIDEOINFOHEADER *)t->pbFormat)->bmiHeader.biWidth == w;
        free_type(t);
    }
    IAMStreamConfig_Release(s);
    return ok;
}

static void test_grabber(int w, int h, DWORD four, int shown)
{
    struct graph g;
    IBaseFilter *f = NULL, *null = NULL;
    ISampleGrabber *sg = NULL;
    AM_MEDIA_TYPE want, got;
    HRESULT r;
    LONG n = 0, code = 0;
    LONG_PTR a, b;
    OAFilterState st;
    BYTE *buf;
    int left;

    if (!make_graph(&g) || !choose(&g, w, h, four, 0)) {
        check(0, "a graph for %d x %d %.4s", w, h, (char *)&four);
        drop_graph(&g);
        return;
    }
    CoCreateInstance(&clsid_grabber, NULL, CLSCTX_INPROC_SERVER, &IID_IBaseFilter, (void **)&f);
    CoCreateInstance(&clsid_null, NULL, CLSCTX_INPROC_SERVER, &IID_IBaseFilter, (void **)&null);
    if (!f || !null || IBaseFilter_QueryInterface(f, &iid_grabber, (void **)&sg) != S_OK) {
        check(0, "the sample grabber");
        return;
    }
    memset(&want, 0, sizeof want);
    want.majortype = MEDIATYPE_Video;
    want.subtype = MEDIASUBTYPE_RGB24;
    want.formattype = FORMAT_VideoInfo;
    ISampleGrabber_SetMediaType(sg, &want);
    IGraphBuilder_AddFilter(g.g, f, L"Grabber");
    if (!shown)
        IGraphBuilder_AddFilter(g.g, null, L"Null");
    r = ICaptureGraphBuilder2_RenderStream(g.b, &PIN_CATEGORY_CAPTURE, &MEDIATYPE_Video, (IUnknown *)g.cam, f, shown ? NULL : null);
    check(r == S_OK, "RenderStream: %d x %d %.4s to a grabber%s (%08lx)", w, h, (char *)&four, shown ? " and a window" : "", r);
    memset(&got, 0, sizeof got);
    r = ISampleGrabber_GetConnectedMediaType(sg, &got);
    check(r == S_OK && IsEqualGUID(&got.subtype, &MEDIASUBTYPE_RGB24) && ((VIDEOINFOHEADER *)got.pbFormat)->bmiHeader.biWidth == w, "the grabber gets RGB24");
    CoTaskMemFree(got.pbFormat);
    cb_w = w;
    cb_h = h;
    cb_calls = cb_samples = cb_bars = 0;
    ISampleGrabber_SetBufferSamples(sg, TRUE);
    ISampleGrabber_SetCallback(sg, &callback, 1);
    if (shown) {
        IVideoWindow_put_Owner(g.w, (OAHWND)main_wnd);
        IVideoWindow_put_WindowStyle(g.w, WS_CHILD | WS_CLIPSIBLINGS);
        IVideoWindow_SetWindowPosition(g.w, 0, 0, 320, 240);
    }
    r = IMediaControl_Run(g.c);
    check(SUCCEEDED(r), "Run (%08lx)", r);
    pump(3000);
    check(IMediaControl_GetState(g.c, 1000, &st) == S_OK && st == State_Running, "it runs");
    check(cb_calls >= 4 && cb_bars == 8, "BufferCB: %ld pictures in 3 s, %ld bars", cb_calls, cb_bars);
    r = ISampleGrabber_GetCurrentBuffer(sg, &n, NULL);
    buf = malloc(w * h * 3);
    memset(buf, 0, w * h * 3);
    if (r == S_OK && n == w * h * 3)
        r = ISampleGrabber_GetCurrentBuffer(sg, &n, (long *)buf);
    check(r == S_OK && n == w * h * 3 && bars_in(buf, 24, w, h) == 8, "GetCurrentBuffer: %ld bytes", n);
    free(buf);
    if (shown) {
        HWND kid = GetWindow(main_wnd, GW_CHILD);
        IBasicVideo *bv;
        LONG iw = 0, ih = 0, size = 0;
        RECT r1, r2;
        GetWindowRect(kid, &r1);
        GetClientRect(kid, &r2);
        check(r1.right - r1.left == 320 && r2.right == 320 && r2.bottom == 240, "its window has no frame: %ld x %ld", r2.right, r2.bottom);
        check(kid && GetParent(kid) == main_wnd && bars_on(kid) == 8, "the picture is in our window: %d bars", kid ? bars_on(kid) : 0);
        if (IGraphBuilder_QueryInterface(g.g, &IID_IBasicVideo, (void **)&bv) == S_OK) {
            BITMAPINFOHEADER *d;
            IBasicVideo_GetVideoSize(bv, &iw, &ih);
            IBasicVideo_GetCurrentImage(bv, &size, NULL);
            d = calloc(1, size + 1);
            r = IBasicVideo_GetCurrentImage(bv, &size, (long *)d);
            check(iw == w && ih == h && r == S_OK && bars_in((BYTE *)(d + 1), d->biBitCount, w, h) == 8, "IBasicVideo::GetCurrentImage: %ld x %ld", iw, ih);
            free(d);
            IBasicVideo_Release(bv);
        }
    }
    IMediaControl_Stop(g.c);
    n = cb_calls;
    pump(300);
    check(cb_calls == n, "Stop");
    ISampleGrabber_SetCallback(sg, &callback, 0);
    IMediaControl_Run(g.c);
    pump(2000);
    check(cb_samples >= 2 && cb_bars == 8, "again, with SampleCB: %ld pictures", cb_samples);
    IMediaControl_Stop(g.c);
    if (!shown) {
        while (IMediaEventEx_GetEvent(g.e, &code, &a, &b, 0) == S_OK)
            IMediaEventEx_FreeEventParams(g.e, code, a, b);
        ISampleGrabber_SetOneShot(sg, TRUE);
        IMediaControl_Run(g.c);
        code = 0;
        r = IMediaEventEx_WaitForCompletion(g.e, 8000, &code);
        check(r == S_OK && code == EC_COMPLETE, "one picture, then EC_COMPLETE (%08lx, %ld)", r, code);
        IMediaControl_Stop(g.c);
    }
    ISampleGrabber_SetCallback(sg, NULL, 0);
    ISampleGrabber_Release(sg);
    IBaseFilter_Release(f);
    IBaseFilter_Release(null);
    left = drop_graph(&g);
    check(left == 0, "all is let go (%d)", left);
}

static void test_dshow(void)
{
    struct graph g;
    IMoniker *m, *m2 = NULL;
    IBindCtx *bc;
    LPOLESTR name = NULL;
    ULONG eaten;
    int n;
    char s[300], path[300];
    IEnumMoniker *none = (void *)1;
    ICreateDevEnum *e;

    HRESULT r = CoCreateInstance(&CLSID_SystemDeviceEnum, NULL, CLSCTX_INPROC_SERVER, &IID_ICreateDevEnum, (void **)&e);
    if (check(r == S_OK, "the system device enumerator (%08lx)", r)) {
        check(ICreateDevEnum_CreateClassEnumerator(e, &CLSID_AudioCompressorCategory, &none, 0) == S_FALSE && !none, "an empty category");
        ICreateDevEnum_Release(e);
    }
    m = device(0, &n);
    if (!check(m != NULL, "ICreateDevEnum: %d cameras", n))
        return;
    check(text_of(m, L"FriendlyName", s, 300) && text_of(m, L"DevicePath", path, 300), "\"%s\" at \"%s\"", s, path);
    CreateBindCtx(0, &bc);
    IMoniker_GetDisplayName(m, bc, NULL, &name);
    check(name && MkParseDisplayName(bc, name, &eaten, &m2) == S_OK && m2 && IMoniker_IsEqual(m, m2) == S_OK, "its display name leads to it");
    CoTaskMemFree(name);
    if (m2)
        IMoniker_Release(m2);
    IBindCtx_Release(bc);
    IMoniker_Release(m);

    if (!check(make_graph(&g), "a filter graph with the camera"))
        return;
    check(choose(&g, 640, 480, 0, 1), "IAMStreamConfig");
    {
        IAMVideoProcAmp *pa;
        long lo, hi, step, def, flags, v = -1, was;
        if (check(IBaseFilter_QueryInterface(g.cam, &IID_IAMVideoProcAmp, (void **)&pa) == S_OK, "IAMVideoProcAmp")) {
            HRESULT r = IAMVideoProcAmp_GetRange(pa, VideoProcAmp_Brightness, &lo, &hi, &step, &def, &flags);
            IAMVideoProcAmp_Get(pa, VideoProcAmp_Brightness, &was, &flags);
            IAMVideoProcAmp_Set(pa, VideoProcAmp_Brightness, hi, VideoProcAmp_Flags_Manual);
            IAMVideoProcAmp_Get(pa, VideoProcAmp_Brightness, &v, &flags);
            check(r == S_OK && lo < hi && v == hi, "brightness: %ld to %ld", lo, hi);
            IAMVideoProcAmp_Set(pa, VideoProcAmp_Brightness, was, VideoProcAmp_Flags_Manual);
            IAMVideoProcAmp_Release(pa);
        }
    }
    check(drop_graph(&g) == 0, "a graph that never ran goes");

    test_grabber(640, 480, mmioFOURCC('Y', 'U', 'Y', '2'), 0);
    test_grabber(640, 480, mmioFOURCC('M', 'J', 'P', 'G'), 1);
}

/* ---- The window ---- */

static struct graph shown;

static void show(void)
{
    HRESULT r = E_FAIL;
    cap = capCreateCaptureWindowA("capture", WS_CHILD | WS_VISIBLE, 0, 0, 400, 300, main_wnd, 1);
    if (!capDriverConnect(cap, 0))
        say(ME ": no camera");
    capPreviewScale(cap, TRUE);
    capPreviewRate(cap, 33);
    capPreview(cap, TRUE);
    /* (Both watch the camera in one mode: the one AVICAP32's window took.) */
    if (make_graph(&shown) && choose(&shown, 640, 480, mmioFOURCC('Y', 'U', 'Y', '2'), 0)) {
        r = ICaptureGraphBuilder2_RenderStream(shown.b, &PIN_CATEGORY_PREVIEW, &MEDIATYPE_Video, (IUnknown *)shown.cam, NULL, NULL);
        IVideoWindow_put_Owner(shown.w, (OAHWND)main_wnd);
        IVideoWindow_put_WindowStyle(shown.w, WS_CHILD | WS_CLIPSIBLINGS);
        IVideoWindow_SetWindowPosition(shown.w, 408, 0, 400, 300);
        r = IMediaControl_Run(shown.c);
    }
    say(ME ": DirectShow's preview: %08lx", r);
}

static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    switch (m) {
    case WM_COMMAND:
        switch (LOWORD(w)) {
        case 1: capDlgVideoFormat(cap); break;
        case 2: capDlgVideoSource(cap); break;
        case 3: capEditCopy(cap); break;
        case 4: capFileSaveDIB(cap, "CAPTURE.BMP"); break;
        }
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(h, m, w, l);
}

int main(int argc, char **argv)
{
    WNDCLASSA wc;
    HMENU bar, menu;
    RECT r = { 0, 0, 808, 300 };
    int test = argc > 1 && !strcmp(argv[1], "-test");
    int seconds = test ? (argc > 2 ? atoi(argv[2]) : 0) : -1;
    MSG m;

    CoInitialize(NULL);
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = proc;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.hCursor = LoadCursorA(NULL, IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_BTNFACE + 1);
    wc.lpszClassName = ME;
    RegisterClassA(&wc);
    PeekMessageA(&m, 0, 0, 0, PM_NOREMOVE);
    bar = CreateMenu();
    menu = CreatePopupMenu();
    AppendMenuA(menu, MF_STRING, 1, "Video &Format...");
    AppendMenuA(menu, MF_STRING, 2, "Video &Source...");
    AppendMenuA(menu, MF_STRING, 3, "&Copy");
    AppendMenuA(menu, MF_STRING, 4, "Sa&ve as CAPTURE.BMP");
    AppendMenuA(bar, MF_POPUP, (UINT_PTR)menu, "&Camera");
    AdjustWindowRect(&r, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, TRUE);
    main_wnd = CreateWindowA(ME, ME ": AVICAP32 and DirectShow", WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, 40, 40, r.right - r.left, r.bottom - r.top, 0, bar, wc.hInstance, 0);
    ShowWindow(main_wnd, SW_SHOW);
    SetForegroundWindow(main_wnd);
    pump(300);

    if (test) {
        log_ = fopen(ME ".LOG", "w");
        test_avicap();
        test_dshow();
        if (failures)
            say(ME ": FAIL %d of %d checks", failures, checks);
        else
            say(ME ": PASS %d checks", checks);
        if (log_)
            fclose(log_);
        log_ = NULL;
        if (seconds > 0) {
            show();
            pump(seconds * 1000);
        }
        if (shown.g)
            drop_graph(&shown);
        return failures != 0;
    }
    show();
    if (argc > 2 && !strcmp(argv[1], "-menu")) {
        pump(2000);
        PostMessageA(main_wnd, WM_COMMAND, atoi(argv[2]), 0);
    }
    while (GetMessageA(&m, 0, 0, 0) > 0) {
        TranslateMessage(&m);
        DispatchMessageA(&m);
    }
    if (shown.g)
        drop_graph(&shown);
    CoUninitialize();
    return 0;
}
