/* GL32: checks of rs2's OPENGL32, GLU32 and GDI32's pixel formats
 * (W32GL.DLL on OGL64.DLL; docs/GPU.md, "OPENGL32") from a Windows GUI
 * program built with MinGW-w64. Each check's result goes to the debugger
 * output (OutputDebugString: rs2's kernel log), then
 * "gl32 done: N failure(s) in M checks"; the exit code is N.
 * "GL32 WAIT" then keeps a spinning triangle on the screen.
 *
 *     i686-w64-mingw32-gcc -O1 -mwindows -o GL32.EXE gl32.c -lopengl32 -lglu32
 */
#include <windows.h>
#include <dde.h>
#include <ddeml.h>
#include <winspool.h>
#include <GL/gl.h>
#include <GL/glu.h>
#include <GL/glext.h>
#include <GL/wglext.h>
#include <stdio.h>
#include <string.h>

static int failures, checks;
static HWND main_wnd;

static void out(const char *s)
{
    OutputDebugStringA(s);
}

static void check(const char *what, int ok)
{
    char b[300];
    checks++;
    if (!ok)
        failures++;
    snprintf(b, sizeof b, "gl32 %s: %s", ok ? "ok" : "FAILED", what);
    out(b);
}

static void checkv(const char *what, int ok, long v)
{
    char b[300];
    snprintf(b, sizeof b, "%s (%ld)", what, v);
    check(b, ok);
}

static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_DESTROY && h == main_wnd) {
        PostQuitMessage(0);
        return 0;
    }
    if (m == WM_ERASEBKGND)
        return 1;
    return DefWindowProcA(h, m, wp, lp);
}

static HWND make_window(const char *title, int x)
{
    HWND w = CreateWindowA("GL32", title, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_CLIPSIBLINGS, x, 40, 280, 300,
                           NULL, NULL, GetModuleHandleA(NULL), NULL);
    ShowWindow(w, SW_SHOW);
    UpdateWindow(w);
    return w;
}

/* The pixel at (x, y) as 0xRRGGBB. */
static unsigned pixel(int x, int y)
{
    unsigned char p[4] = {0};
    glReadPixels(x, y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, p);
    return p[0] << 16 | p[1] << 8 | p[2];
}

static void triangle(float r, float g, float b)
{
    glColor3f(r, g, b);
    glBegin(GL_TRIANGLES);
    glVertex2f(-1, -1);
    glVertex2f(3, -1);
    glVertex2f(-1, 3);
    glEnd();
}

/* ---- GLU's tessellator (CALLBACK: stdcall) ---- */

/* A .FON of one raster font, "RS2 Test": 6 x 10 cells (ascent 8), the
   characters 32 to 126, each a solid 6 x 10 block but the space. */
static int make_fon(BYTE *b)
{
    enum { FNT = 256, NCH = 126 - 32 + 2, FACE = FNT + 118 + 4 * NCH, BITS = FNT + 512 + 0x80 };
    int size = BITS + NCH * 10 - FNT;
    memset(b, 0, BITS + NCH * 10 + 16);
    b[0] = 'M', b[1] = 'Z', b[0x3c] = 64;
    BYTE *ne = b + 64;
    ne[0] = 'N', ne[1] = 'E';
    ne[0x24] = 64; /* the resource table at 128 */
    ne[0x2c] = 160; /* the non-resident names */
    ne[0x36] = 2; /* Windows */
    WORD *rt = (WORD *)(b + 128);
    rt[0] = 4; /* alignment shift */
    rt[1] = 0x8008, rt[2] = 1;
    rt[5] = FNT >> 4, rt[6] = (size + 15) >> 4, rt[7] = 0x30, rt[8] = 0x8001;
    const char *desc = "FONTRES 100,96,96 : RS2 Test 7";
    b[160] = (BYTE)strlen(desc);
    memcpy(b + 161, desc, strlen(desc));
    BYTE *f = b + FNT;
#define W16(o, v) (f[o] = (BYTE)(v), f[(o) + 1] = (BYTE)((v) >> 8))
#define W32(o, v) (W16(o, (v) & 0xffff), W16((o) + 2, (unsigned)(v) >> 16))
    W16(0, 0x200);
    W32(2, size);
    W16(68, 7);
    W16(70, 96);
    W16(72, 96);
    W16(74, 8);
    W16(83, 400);
    W16(86, 6);
    W16(88, 10);
    f[90] = 0x30;
    W16(91, 6);
    W16(93, 6);
    f[95] = 32, f[96] = 126, f[97] = '?' - 32;
    W16(99, 1);
    W32(105, FACE - FNT);
    W32(113, BITS - FNT);
    for (int i = 0; i < NCH; i++) {
        W16(118 + 4 * i, 6);
        W16(120 + 4 * i, BITS - FNT + 10 * i);
        for (int r = 0; r < 10; r++)
            b[BITS + 10 * i + r] = i == 0 ? 0 : 0xfc;
    }
    memcpy(b + FACE, "RS2 Test", 9);
#undef W16
#undef W32
    return BITS + NCH * 10;
}

/* LineDDA and EnumObjects: count the calls. */
static void CALLBACK count_dda(int x, int y, LPARAM lp)
{
    (void)x, (void)y;
    ++*(int *)lp;
}

static int CALLBACK count_objs(LPVOID o, LPARAM lp)
{
    (void)o;
    ++*(int *)lp;
    return 1;
}

/* EnumMetaFile/EnumEnhMetaFile: play each record, count them. */
static int CALLBACK wmf_rec(HDC dc, HANDLETABLE *ht, METARECORD *r, int n, LPARAM lp)
{
    ++*(int *)lp;
    return PlayMetaFileRecord(dc, ht, r, n);
}

static int CALLBACK emf_rec(HDC dc, HANDLETABLE *ht, const ENHMETARECORD *r, int n, LPARAM lp)
{
    ++*(int *)lp;
    return PlayEnhMetaFileRecord(dc, ht, r, n);
}

/* Windows metafiles and enhanced metafile enumeration. */
static void metafiles(HDC wdc)
{
    HDC m = CreateCompatibleDC(wdc);
    HBITMAP bm = CreateCompatibleBitmap(wdc, 100, 100);
    HBITMAP obm = SelectObject(m, bm);
    RECT all = {0, 0, 100, 100};
#define CLEAR() FillRect(m, &all, GetStockObject(WHITE_BRUSH))
    HDC md = CreateMetaFileA(NULL);
    int mdt = GetObjectType(md) == OBJ_METADC;
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    HBRUSH ob = SelectObject(md, red);
    SelectObject(md, GetStockObject(NULL_PEN));
    Rectangle(md, 10, 10, 30, 30);
    SelectObject(md, GetStockObject(BLACK_PEN));
    MoveToEx(md, 40, 40, NULL);
    LineTo(md, 60, 40);
    SelectObject(md, ob);
    HMETAFILE hmf = CloseMetaFile(md);
    DeleteObject(red);
    UINT wsz = GetMetaFileBitsEx(hmf, 0, NULL);
    CLEAR();
    int played = hmf && PlayMetaFile(m, hmf) && GetPixel(m, 20, 20) == RGB(255, 0, 0) && GetPixel(m, 50, 40) == RGB(0, 0, 0) &&
                 GetPixel(m, 50, 50) == RGB(255, 255, 255);
    checkv("CreateMetaFile, CloseMetaFile, PlayMetaFile", mdt && wsz > 18 && played && GetObjectType(hmf) == OBJ_METAFILE, (long)wsz);
    int nrec = 0;
    CLEAR();
    int en = EnumMetaFile(m, hmf, wmf_rec, (LPARAM)&nrec) && GetPixel(m, 20, 20) == RGB(255, 0, 0);
    char tmp[MAX_PATH], fname[MAX_PATH];
    GetTempPathA(sizeof tmp, tmp);
    snprintf(fname, sizeof fname, "%sRS2TEST.WMF", tmp);
    DeleteFileA(fname);
    HMETAFILE cp = CopyMetaFileA(hmf, fname);
    HMETAFILE ld = GetMetaFileA(fname);
    CLEAR();
    int fl = cp && ld && GetMetaFileBitsEx(ld, 0, NULL) == wsz && PlayMetaFile(m, ld) && GetPixel(m, 20, 20) == RGB(255, 0, 0);
    DeleteMetaFile(cp);
    DeleteMetaFile(ld);
    DeleteFileA(fname);
    checkv("EnumMetaFile, PlayMetaFileRecord, CopyMetaFile, GetMetaFile", en && nrec >= 6 && fl, nrec);
    /* To and from enhanced metafiles. */
    BYTE *bits = HeapAlloc(GetProcessHeap(), 0, wsz);
    GetMetaFileBitsEx(hmf, wsz, bits);
    METAFILEPICT mfp = {MM_ANISOTROPIC, 2540, 2540, NULL};
    HENHMETAFILE he = SetWinMetaFileBits(wsz, bits, NULL, &mfp);
    HeapFree(GetProcessHeap(), 0, bits);
    RECT er = {0, 0, 100, 100};
    CLEAR();
    int toemf = he && PlayEnhMetaFile(m, he, &er);
    int px = GetPixel(m, 20, 20);
    UINT back = he ? GetWinMetaFileBits(he, 0, NULL, MM_ANISOTROPIC, wdc) : 0;
    BYTE *wb = back ? HeapAlloc(GetProcessHeap(), 0, back) : NULL;
    HMETAFILE again = wb && GetWinMetaFileBits(he, back, wb, MM_ANISOTROPIC, wdc) == back ? SetMetaFileBitsEx(back, wb) : NULL;
    CLEAR();
    int round = again && PlayMetaFile(m, again) && GetPixel(m, 20, 20) == RGB(255, 0, 0);
    checkv("SetWinMetaFileBits, GetWinMetaFileBits, SetMetaFileBitsEx", toemf && px == RGB(255, 0, 0) && round, (long)back);
    int erec = 0;
    CLEAR();
    int ee = he && EnumEnhMetaFile(m, he, emf_rec, &erec, &er) && GetPixel(m, 20, 20) == RGB(255, 0, 0);
    checkv("EnumEnhMetaFile, PlayEnhMetaFileRecord, GetEnhMetaFilePixelFormat",
           ee && erec >= 4 && GetEnhMetaFilePixelFormat(he, 0, NULL) == 0, erec);
    if (wb)
        HeapFree(GetProcessHeap(), 0, wb);
    DeleteMetaFile(again);
    DeleteEnhMetaFile(he);
    DeleteMetaFile(hmf);
#undef CLEAR
    SelectObject(m, obm);
    DeleteObject(bm);
    DeleteDC(m);
}

/* WINSPOOL: forms, ports, processors, printer data, raw jobs. */
static void spooler(void)
{
    char name[128];
    DWORD n = sizeof name;
    HANDLE h = NULL;
    if (!GetDefaultPrinterA(name, &n) || !OpenPrinterA(name, &h, NULL)) {
        check("WINSPOOL: a printer to try", 0);
        return;
    }
    static BYTE buf[16384];
    DWORD need = 0, ret = 0;
    int papers = DeviceCapabilitiesA(name, NULL, DC_PAPERS, NULL, NULL);
    int forms = EnumFormsA(h, 1, buf, sizeof buf, &need, &ret) && (int)ret == papers;
    FORM_INFO_1A fi = {0, "RS2 Card", {100000, 150000}, {0, 0, 100000, 150000}};
    int addf = AddFormA(h, 1, (BYTE *)&fi) && GetFormA(h, "RS2 Card", 1, buf, sizeof buf, &need) &&
               ((FORM_INFO_1A *)buf)->Size.cx == 100000 && DeleteFormA(h, "RS2 Card");
    int a4 = GetFormA(h, "A4", 1, buf, sizeof buf, &need) && ((FORM_INFO_1A *)buf)->Size.cx == 210000 &&
             ((FORM_INFO_1A *)buf)->Size.cy == 297000;
    DWORD nports = 0, nproc = 0, ndt = 0;
    int ports = EnumPortsA(NULL, 2, buf, sizeof buf, &need, &nports) && nports >= 1;
    int procs = EnumPrintProcessorsA(NULL, NULL, 1, buf, sizeof buf, &need, &nproc) && nproc >= 1;
    int dts = EnumPrintProcessorDatatypesA(NULL, "PMPRINT", 1, buf, sizeof buf, &need, &ndt) && ndt == 1 &&
              !strcmp(((DATATYPES_INFO_1A *)buf)->pName, "RAW");
    checkv("WINSPOOL: EnumForms, GetForm, AddForm, EnumPorts, EnumPrintProcessors",
           forms && addf && a4 && ports && procs && dts, (long)ret);
    DWORD v = 1234, t = 0, got = 0;
    int data = SetPrinterDataA(h, "RS2Value", REG_DWORD, (BYTE *)&v, 4) == 0 &&
               GetPrinterDataA(h, "RS2Value", &t, (BYTE *)&got, 4, &need) == 0 && got == 1234 && t == REG_DWORD &&
               SetPrinterDataExA(h, "RS2Key\\Sub", "X", REG_SZ, (BYTE *)"y", 2) == 0 &&
               EnumPrinterKeyA(h, "RS2Key", (char *)buf, sizeof buf, &need) == 0 && !strcmp((char *)buf, "SUB") &&
               DeletePrinterDataA(h, "RS2Value") == 0 && GetPrinterDataA(h, "RS2Value", &t, (BYTE *)&got, 4, &need) != 0;
    char dir[260];
    int dd = GetPrinterDriverDirectoryA(NULL, NULL, 1, (BYTE *)dir, sizeof dir, &need) && strstr(dir, "DRIVERS") != NULL;
    checkv("WINSPOOL: printer data, GetPrinterDriverDirectory", data && dd, (long)got);
    /* A raw job to the queue, and one to a file. */
    DOC_INFO_1A di = {"GL32 raw job", NULL, "RAW"};
    DWORD job = StartDocPrinterA(h, 1, (BYTE *)&di), w = 0;
    const char *ps = "%!PS\nshowpage\n";
    int raw = job && StartPagePrinter(h) && WritePrinter(h, (void *)ps, strlen(ps), &w) && w == strlen(ps) && EndPagePrinter(h) &&
              EndDocPrinter(h) && !WritePrinter(h, (void *)ps, 1, &w);
    char tmp[MAX_PATH], fname[MAX_PATH];
    GetTempPathA(sizeof tmp, tmp);
    snprintf(fname, sizeof fname, "%sRS2RAW.PRN", tmp);
    DeleteFileA(fname);
    DOC_INFO_1A df = {"GL32 file job", fname, "RAW"};
    int tofile = StartDocPrinterA(h, 1, (BYTE *)&df) && WritePrinter(h, "abc", 3, &w) && EndDocPrinter(h);
    HANDLE fh = CreateFileA(fname, GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    char back[8] = "";
    DWORD rd = 0;
    if (fh != INVALID_HANDLE_VALUE) {
        ReadFile(fh, back, 3, &rd, NULL);
        CloseHandle(fh);
    }
    DeleteFileA(fname);
    checkv("WINSPOOL: StartDocPrinter, WritePrinter, EndDocPrinter (queue and file)", raw && tofile && rd == 3 && !memcmp(back, "abc", 3),
           (long)job);
    ClosePrinter(h);
}

/* DDEML: a server and a client instance in this process. */
static DWORD dde_srv, dde_cli;
static HSZ dde_topic, dde_item;
static char dde_poked[16], dde_exec[16], dde_adv[16];
static int dde_registers, dde_disconnects, dde_advises;

static HDDEDATA CALLBACK srv_cb(UINT t, UINT fmt, HCONV c, HSZ a, HSZ b, HDDEDATA d, ULONG_PTR d1, ULONG_PTR d2)
{
    (void)fmt, (void)c, (void)b, (void)d1, (void)d2;
    switch (t) {
    case XTYP_CONNECT:
        return (HDDEDATA)(UINT_PTR)(a == dde_topic);
    case XTYP_REQUEST:
        return DdeCreateDataHandle(dde_srv, (BYTE *)"hello", 6, 0, b, CF_TEXT, 0);
    case XTYP_POKE:
        DdeGetData(d, (BYTE *)dde_poked, sizeof dde_poked, 0);
        return (HDDEDATA)DDE_FACK;
    case XTYP_EXECUTE:
        DdeGetData(d, (BYTE *)dde_exec, sizeof dde_exec, 0);
        return (HDDEDATA)DDE_FACK;
    case XTYP_ADVSTART:
        return (HDDEDATA)TRUE;
    case XTYP_ADVREQ:
        return DdeCreateDataHandle(dde_srv, (BYTE *)"tick", 5, 0, b, CF_TEXT, 0);
    case XTYP_DISCONNECT:
        dde_disconnects++;
        return 0;
    }
    return 0;
}

static HDDEDATA CALLBACK cli_cb(UINT t, UINT fmt, HCONV c, HSZ a, HSZ b, HDDEDATA d, ULONG_PTR d1, ULONG_PTR d2)
{
    (void)fmt, (void)c, (void)a, (void)b, (void)d1, (void)d2;
    if (t == XTYP_REGISTER)
        dde_registers++;
    if (t == XTYP_ADVDATA) {
        dde_advises++;
        DdeGetData(d, (BYTE *)dde_adv, sizeof dde_adv, 0);
        return (HDDEDATA)DDE_FACK;
    }
    return 0;
}

static void ddeml(void)
{
    int init = DdeInitializeA(&dde_srv, srv_cb, APPCLASS_STANDARD, 0) == DMLERR_NO_ERROR &&
               DdeInitializeA(&dde_cli, cli_cb, APPCMD_CLIENTONLY, 0) == DMLERR_NO_ERROR;
    HSZ svc = DdeCreateStringHandleA(dde_srv, "RS2SRV", CP_WINANSI);
    dde_topic = DdeCreateStringHandleA(dde_srv, "Topic", CP_WINANSI);
    dde_item = DdeCreateStringHandleA(dde_srv, "Item", CP_WINANSI);
    HSZ svc2 = DdeCreateStringHandleA(dde_cli, "rs2srv", CP_WINANSI);
    DdeNameService(dde_srv, svc, NULL, DNS_REGISTER);
    HCONV cv = DdeConnect(dde_cli, svc2, dde_topic, NULL);
    DWORD res = 0;
    HDDEDATA rq = cv ? DdeClientTransaction(NULL, 0, cv, dde_item, CF_TEXT, XTYP_REQUEST, 1000, &res) : NULL;
    char got[16] = "";
    if (rq) {
        DdeGetData(rq, (BYTE *)got, sizeof got, 0);
        DdeFreeDataHandle(rq);
    }
    checkv("DDEML: DdeInitialize, DdeNameService, DdeConnect, a request",
           init && svc == svc2 && dde_registers == 1 && cv && !strcmp(got, "hello"), dde_registers);
    int poke = DdeClientTransaction((BYTE *)"abc", 4, cv, dde_item, CF_TEXT, XTYP_POKE, 1000, &res) && !strcmp(dde_poked, "abc");
    int exe = DdeClientTransaction((BYTE *)"[run]", 6, cv, NULL, 0, XTYP_EXECUTE, 1000, &res) && !strcmp(dde_exec, "[run]");
    int adv = DdeClientTransaction(NULL, 0, cv, dde_item, CF_TEXT, XTYP_ADVSTART, 1000, &res) &&
              DdePostAdvise(dde_srv, dde_topic, dde_item) && dde_advises == 1 && !strcmp(dde_adv, "tick");
    CONVINFO ci = {sizeof ci};
    int info = DdeQueryConvInfo(cv, QID_SYNC, &ci) && (ci.wStatus & ST_CONNECTED) && (ci.wStatus & ST_CLIENT) && ci.hszTopic == dde_topic;
    char name[16];
    int q = DdeQueryStringA(dde_cli, dde_topic, name, sizeof name, CP_WINANSI) == 5 && !strcmp(name, "Topic");
    checkv("DDEML: poke, execute, advise, DdeQueryConvInfo, DdeQueryString", poke && exe && adv && info && q, dde_advises);
    int dis = DdeDisconnect(cv) && dde_disconnects == 1;
    HSZ none = DdeCreateStringHandleA(dde_cli, "NOSUCH", CP_WINANSI);
    int nc = !DdeConnect(dde_cli, none, dde_topic, NULL) && DdeGetLastError(dde_cli) == DMLERR_NO_CONV_ESTABLISHED;
    DdeFreeStringHandle(dde_cli, none);
    DdeFreeStringHandle(dde_cli, svc2);
    DdeFreeStringHandle(dde_srv, svc);
    checkv("DDEML: DdeDisconnect, no server, DdeUninitialize", dis && nc && DdeUninitialize(dde_cli) && DdeUninitialize(dde_srv),
           dde_disconnects);
}

/* USER32's less common calls. */
static int props_seen, props_sum, callbacks;

static BOOL CALLBACK count_prop(HWND h, LPSTR name, HANDLE data, ULONG_PTR lp)
{
    (void)h, (void)name, (void)lp;
    props_seen++;
    props_sum += (int)(INT_PTR)data;
    return TRUE;
}

static VOID CALLBACK sent_cb(HWND h, UINT m, ULONG_PTR data, LRESULT r)
{
    (void)h, (void)m, (void)r;
    callbacks += (int)data;
}

static BOOL CALLBACK count_desk(LPSTR name, LPARAM lp)
{
    (void)name;
    ++*(int *)lp;
    return TRUE;
}

static void user_extra(HWND w)
{
    HMODULE u = GetModuleHandleA("USER32.DLL");
    typedef UINT(WINAPI * UINTV)(void);
    typedef UINT(WINAPI * UINTH)(HWND);
    typedef INT_PTR(WINAPI * PV)(void);
    typedef INT_PTR(WINAPI * PP)(INT_PTR);
    typedef int(WINAPI * IP)(INT_PTR);
    typedef BOOL(WINAPI * BPP)(INT_PTR, INT_PTR);
    UINTV dpisys = (UINTV)GetProcAddress(u, "GetDpiForSystem");
    UINTH dpiwnd = (UINTH)GetProcAddress(u, "GetDpiForWindow");
    PV thctx = (PV)GetProcAddress(u, "GetThreadDpiAwarenessContext");
    PP setctx = (PP)GetProcAddress(u, "SetThreadDpiAwarenessContext");
    IP aware = (IP)GetProcAddress(u, "GetAwarenessFromDpiAwarenessContext");
    BPP eq = (BPP)GetProcAddress(u, "AreDpiAwarenessContextsEqual");
    HDC sdc = GetDC(NULL);
    int lpx = GetDeviceCaps(sdc, LOGPIXELSX);
    ReleaseDC(NULL, sdc);
    INT_PTR ctx = thctx ? thctx() : 0;
    INT_PTR old = setctx ? setctx(-4) : 0;
    int dpi = dpisys && dpiwnd && thctx && setctx && aware && eq && dpisys() == (UINT)lpx && dpiwnd(w) == (UINT)lpx && ctx == -2 &&
              old == -2 && aware(thctx()) == 2 && eq(-1, -1) && !eq(-1, -2) && setctx(-2) == -4;
    checkv("DPI: the system DPI and awareness contexts", dpi, lpx);
    SetPropA(w, "One", (HANDLE)1);
    SetPropA(w, "Two", (HANDLE)2);
    EnumPropsExA(w, count_prop, 0);
    RemovePropA(w, "One");
    RemovePropA(w, "Two");
    int desks = 0;
    EnumDesktopsA(GetProcessWindowStation(), count_desk, (LPARAM)&desks);
    UINT nraw = 0;
    GetRawInputDeviceList(NULL, &nraw, sizeof(RAWINPUTDEVICELIST));
    RAWINPUTDEVICE rid = {1, 2, 0, w};
    RAWINPUTDEVICE got[4];
    UINT ng = 4;
    int raw = RegisterRawInputDevices(&rid, 1, sizeof rid) && GetRegisteredRawInputDevices(got, &ng, sizeof rid) == 1 && got[0].usUsage == 2;
    checkv("EnumPropsEx, EnumDesktops, OpenWindowStation, raw input devices",
           props_seen >= 2 && props_sum >= 3 && desks == 1 && OpenWindowStationA("WinSta0", FALSE, 0) && nraw == 2 && raw, props_seen);
    WCHAR lw[4] = {0xc4, 'B', 'C', 0};
    CharLowerBuffW(lw, 3);
    WCHAR oe[2];
    char ob[2];
    CharToOemW(L"\xe9", ob);
    OemToCharW(ob, oe);
    LPARAM pk = PackDDElParam(WM_DDE_ACK, 0x1234, 0xabcdef);
    UINT_PTR lo = 0, hi = 0;
    int dde = UnpackDDElParam(WM_DDE_ACK, pk, &lo, &hi) && lo == 0x1234 && hi == 0xabcdef && FreeDDElParam(WM_DDE_ACK, pk);
    checkv("CharLowerBuffW, IsCharUpperW, CharToOemW, PackDDElParam",
           lw[0] == 0xe4 && lw[1] == 'b' && IsCharUpperW(0xc4) && !IsCharUpperW(0xe4) && oe[0] == 0xe9 && dde, lw[0]);
    callbacks = 0;
    SendMessageCallbackA(w, WM_NULL, 0, 0, sent_cb, 5);
    TITLEBARINFO tbi = {sizeof tbi};
    CURSORINFO ci = {sizeof ci};
    LASTINPUTINFO li = {sizeof li};
    int info = GetTitleBarInfo(w, &tbi) && tbi.rcTitleBar.bottom - tbi.rcTitleBar.top == GetSystemMetrics(SM_CYCAPTION) &&
               !(tbi.rgstate[5] & STATE_SYSTEM_INVISIBLE) && GetCursorInfo(&ci) && ci.flags == CURSOR_SHOWING &&
               GetLastInputInfo(&li) && li.dwTime <= GetTickCount();
    checkv("SendMessageCallback, GetTitleBarInfo, GetCursorInfo, GetLastInputInfo", callbacks == 5 && info, callbacks);
    HWND lw2 = CreateWindowExA(WS_EX_LAYERED, "STATIC", "", WS_POPUP, 0, 0, 10, 10, NULL, NULL, NULL, NULL);
    BYTE alpha = 0;
    DWORD lfl = 0;
    int lay = SetLayeredWindowAttributes(lw2, 0, 128, LWA_ALPHA) && GetLayeredWindowAttributes(lw2, NULL, &alpha, &lfl) &&
              alpha == 128 && lfl == LWA_ALPHA;
    DestroyWindow(lw2);
    HWND k1 = CreateWindowA("STATIC", "", WS_CHILD | WS_VISIBLE, 0, 0, 10, 10, w, NULL, NULL, NULL);
    HWND k2 = CreateWindowA("STATIC", "", WS_CHILD | WS_VISIBLE, 0, 0, 10, 10, w, NULL, NULL, NULL);
    HWND kids[2] = {k1, k2};
    RECT tr = {0, 0, 200, 100};
    WORD nt = TileWindows(w, MDITILE_VERTICAL, &tr, 2, kids);
    RECT r1, r2;
    GetWindowRect(k1, &r1);
    GetWindowRect(k2, &r2);
    int tile = nt == 2 && r2.left - r1.left == 100 && r1.right - r1.left == 100;
    DestroyWindow(k1);
    DestroyWindow(k2);
    BYTE andm[128], xorm[128];
    memset(andm, 0xff, sizeof andm);
    memset(xorm, 0, sizeof xorm);
    HCURSOR cur = CreateCursor(NULL, 3, 4, 32, 32, andm, xorm);
    ICONINFO ii;
    int curok = cur && GetIconInfo(cur, &ii) && !ii.fIcon && ii.xHotspot == 3 && ii.yHotspot == 4;
    DestroyCursor(cur);
    checkv("Layered attributes, TileWindows, CreateCursor, GetGuiResources",
           lay && tile && curok && GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) > 0, (long)nt);
    typedef LONG(WINAPI * GDCBS)(UINT32, UINT32 *, UINT32 *);
    typedef LONG(WINAPI * QDC)(UINT32, UINT32 *, void *, UINT32 *, void *, void *);
    GDCBS sizes = (GDCBS)GetProcAddress(u, "GetDisplayConfigBufferSizes");
    QDC query = (QDC)GetProcAddress(u, "QueryDisplayConfig");
    UINT32 np = 0, nm = 0;
    static BYTE paths[72 * 2], modes[64 * 4];
    int disp = sizes && query && sizes(2, &np, &nm) == 0 && np == 1 && nm == 2 && query(2, &np, paths, &nm, modes, NULL) == 0 &&
               *(UINT32 *)(modes + 16) == (UINT32)GetSystemMetrics(SM_CXSCREEN);
    HMENU m = CreateMenu();
    ChangeMenuA(m, 0, "Item", 100, MF_APPEND | MF_STRING);
    checkv("QueryDisplayConfig, ChangeMenu", disp && GetMenuItemCount(m) == 1, (long)nm);
    DestroyMenu(m);
}

/* Paths and GDI's less common calls, on a 100 x 100 memory DC. */
static void gdi_extra(HDC wdc)
{
    HDC m = CreateCompatibleDC(wdc);
    HBITMAP bm = CreateCompatibleBitmap(wdc, 100, 100);
    HBITMAP obm = SelectObject(m, bm);
    RECT all = {0, 0, 100, 100};
    FillRect(m, &all, GetStockObject(WHITE_BRUSH));
    /* A path: a closed triangle and a rectangle. */
    BeginPath(m);
    MoveToEx(m, 10, 10, NULL);
    LineTo(m, 50, 10);
    LineTo(m, 50, 50);
    CloseFigure(m);
    Rectangle(m, 60, 60, 80, 80);
    EndPath(m);
    POINT pp[16];
    BYTE pt[16];
    int np = GetPath(m, NULL, NULL, 0);
    int got = GetPath(m, pp, pt, 16);
    int nothing = GetPixel(m, 50, 30) == RGB(255, 255, 255);
    checkv("GetPath: figures, types, nothing drawn",
           np == 7 && got == 7 && pt[0] == PT_MOVETO && pt[1] == PT_LINETO && pt[2] == (PT_LINETO | PT_CLOSEFIGURE) &&
               pt[3] == PT_MOVETO && pt[6] == (PT_LINETO | PT_CLOSEFIGURE) && pp[1].x == 50 && pp[3].x == 60 && nothing,
           np);
    SelectObject(m, GetStockObject(BLACK_BRUSH));
    SelectObject(m, GetStockObject(NULL_PEN));
    FillPath(m);
    check("FillPath", GetPixel(m, 45, 20) == RGB(0, 0, 0) && GetPixel(m, 70, 70) == RGB(0, 0, 0) &&
                          GetPixel(m, 20, 45) == RGB(255, 255, 255) && GetPath(m, NULL, NULL, 0) == -1);
    BeginPath(m);
    Ellipse(m, 10, 60, 40, 90);
    EndPath(m);
    HRGN pr = PathToRegion(m);
    RECT rb;
    GetRgnBox(pr, &rb);
    DeleteObject(pr);
    checkv("PathToRegion", rb.left >= 9 && rb.left <= 11 && rb.right >= 39 && rb.right <= 41 && rb.top >= 59 && rb.bottom <= 91,
           rb.right);
    BeginPath(m);
    MoveToEx(m, 0, 0, NULL);
    POINT bz[3] = {{10, 0}, {20, 10}, {20, 20}};
    PolyBezierTo(m, bz, 3);
    POINT dp[3] = {{30, 30}, {40, 30}, {40, 40}};
    BYTE dt[3] = {PT_MOVETO, PT_LINETO, PT_LINETO | PT_CLOSEFIGURE};
    PolyDraw(m, dp, dt, 3);
    EndPath(m);
    int nb = GetPath(m, pp, pt, 16);
    int bez = nb == 7 && pt[1] == PT_BEZIERTO && pt[3] == PT_BEZIERTO && pt[4] == PT_MOVETO && pt[6] == (PT_LINETO | PT_CLOSEFIGURE);
    FlattenPath(m);
    int nf = GetPath(m, pp, pt, 16), flat = nf > 4;
    for (int i = 0; i < nf; i++)
        flat &= (pt[i] & ~PT_CLOSEFIGURE) != PT_BEZIERTO;
    AbortPath(m);
    checkv("PolyBezierTo, PolyDraw, FlattenPath", bez && flat, nb);
    /* The current position after AngleArc and ArcTo. */
    POINT cp;
    MoveToEx(m, 0, 0, NULL);
    SelectObject(m, GetStockObject(BLACK_PEN));
    AngleArc(m, 50, 50, 30, 0, 90);
    GetCurrentPositionEx(m, &cp);
    POINT cp2;
    ArcTo(m, 10, 10, 90, 90, 90, 50, 50, 10);
    GetCurrentPositionEx(m, &cp2);
    checkv("AngleArc and ArcTo move the current position",
           cp.x >= 49 && cp.x <= 51 && cp.y >= 19 && cp.y <= 21 && cp2.x >= 49 && cp2.x <= 51 && cp2.y >= 9 && cp2.y <= 11,
           cp.y);
    int ad = SetArcDirection(m, AD_CLOCKWISE), ad2 = GetArcDirection(m);
    FLOAT ml = 0, oml = 0;
    SetMiterLimit(m, 4.0f, &oml);
    GetMiterLimit(m, &ml);
    COLORREF opc = SetDCPenColor(m, RGB(1, 2, 3));
    check("SetArcDirection, SetMiterLimit, SetDCPenColor kept",
          ad == AD_COUNTERCLOCKWISE && ad2 == AD_CLOCKWISE && oml == 10.0f && ml == 4.0f && opc == RGB(0, 0, 0) &&
              GetDCPenColor(m) == RGB(1, 2, 3) && GetDCBrushColor(m) == RGB(255, 255, 255));
    int dda = 0, pens = 0, brushes = 0;
    LineDDA(0, 0, 10, 5, count_dda, (LPARAM)&dda);
    EnumObjects(m, OBJ_PEN, count_objs, (LPARAM)&pens);
    EnumObjects(m, OBJ_BRUSH, count_objs, (LPARAM)&brushes);
    XFORM sc = {2, 0, 0, 2, 0, 0}, tr = {1, 0, 0, 1, 5, 7}, out;
    CombineTransform(&out, &sc, &tr);
    CHARSETINFO ci;
    int tci = TranslateCharsetInfo((DWORD *)(UINT_PTR)1251, &ci, TCI_SRCCODEPAGE) && ci.ciCharset == RUSSIAN_CHARSET;
    RASTERIZER_STATUS rs;
    GetRasterizerCaps(&rs, sizeof rs);
    checkv("LineDDA, EnumObjects, CombineTransform, TranslateCharsetInfo, GetRasterizerCaps",
           dda == 10 && pens == 16 && brushes == 22 && out.eM11 == 2 && out.eDx == 5 && out.eDy == 7 && tci &&
               rs.wFlags == (TT_AVAILABLE | TT_ENABLED),
           dda);
    RECT br = {5, 6, 7, 8}, bo;
    SetBoundsRect(m, &br, DCB_ENABLE | DCB_ACCUMULATE);
    UINT bst = GetBoundsRect(m, &bo, 0);
    LOGCOLORSPACEA lcs = {0};
    lcs.lcsSignature = LCS_SIGNATURE, lcs.lcsVersion = 0x400, lcs.lcsSize = sizeof lcs, lcs.lcsCSType = LCS_sRGB;
    HCOLORSPACE cs = CreateColorSpaceA(&lcs);
    HCOLORSPACE ocs = SetColorSpace(m, cs);
    LOGCOLORSPACEA back = {0};
    int csok = cs && ocs && GetLogColorSpaceA(cs, &back, sizeof back) && back.lcsCSType == LCS_sRGB && SetColorSpace(m, ocs) == cs &&
               DeleteColorSpace(cs);
    static WORD ramp[768], ramp2[768];
    int gam = GetDeviceGammaRamp(wdc, ramp) && ramp[255] == 0xffff && ramp[256] == 0;
    check("GetBoundsRect, color spaces, the gamma ramp", bst == DCB_SET && bo.right == 7 && csok && gam &&
                                                              SetDeviceGammaRamp(wdc, ramp) && GetDeviceGammaRamp(wdc, ramp2) &&
                                                              !memcmp(ramp, ramp2, sizeof ramp));
    /* PlgBlt: an upright parallelogram copies like BitBlt. */
    HDC s2 = CreateCompatibleDC(wdc);
    HBITMAP sbm = CreateCompatibleBitmap(wdc, 10, 10);
    HBITMAP osb = SelectObject(s2, sbm);
    RECT sr = {0, 0, 10, 10};
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    FillRect(s2, &sr, red);
    POINT para[3] = {{80, 0}, {90, 0}, {80, 10}};
    int plg = PlgBlt(m, para, s2, 0, 0, 10, 10, NULL, 0, 0) && GetPixel(m, 85, 5) == RGB(255, 0, 0);
    check("PlgBlt", plg);
    SelectObject(s2, osb);
    DeleteObject(sbm);
    DeleteObject(red);
    DeleteDC(s2);
    SelectObject(m, obm);
    DeleteObject(bm);
    DeleteDC(m);
}

/* EnumFontFamilies: counts the faces. */
static int CALLBACK count_faces(const LOGFONTA *lf, const TEXTMETRICA *tm, DWORD type, LPARAM lp)
{
    (void)lf, (void)tm, (void)type;
    ++*(int *)lp;
    return 1;
}

static int tess_begin, tess_vertices, tess_end;

static void CALLBACK tbegin(GLenum mode)
{
    (void)mode;
    tess_begin++;
}

static void CALLBACK tvertex(void *data)
{
    (void)data;
    tess_vertices++;
}

static void CALLBACK tend(void)
{
    tess_end++;
}

/* ---- GL_KHR_debug's callback ---- */

static int debug_calls;
static GLuint debug_id;
static const void *debug_user;

/* GLU_TESS_COMBINE: a new vertex where edges cross. */
static GLdouble combined[8][3];
static int combines, combine_ok = 1;
static void CALLBACK tcombine(GLdouble c[3], void *d[4], GLfloat w[4], void **out)
{
    combine_ok &= d[0] != NULL && w[0] >= 0 && w[0] <= 1 && c[0] == 1 && c[1] == 1;
    memcpy(combined[combines & 7], c, sizeof combined[0]);
    *out = combined[combines++ & 7];
}

/* A callback that calls GLU again, and one that does not return. */
static GLUquadric *inner;
static int nested, quad_errors;
static void *jump[5];
static void CALLBACK quad_error_nested(GLenum e)
{
    quad_errors += e == GLU_INVALID_ENUM;
    if (nested++ < 3)
        gluQuadricDrawStyle(inner, 0x7777);
}
static void CALLBACK quad_error_jumps(GLenum e)
{
    quad_errors += e == GLU_INVALID_ENUM;
    __builtin_longjmp(jump, 1);
}
static volatile int jumps;
static __attribute__((noinline)) void jump_out(GLUquadric *q)
{
    if (!__builtin_setjmp(jump))
        gluQuadricDrawStyle(q, 0x7777);
    else
        jumps++;
}

/* Memory above 4 GB in a 64-bit program, any in a 32-bit one. */
static void *high_memory(SIZE_T n)
{
#ifdef _WIN64
    /* rs2's Rs2VmMap: VirtualAlloc's memory is below for now. */
    void *p = NULL;
    HMODULE m = LoadLibraryA("RS2API");
    unsigned(__attribute__((sysv_abi)) * map)(void **, void *, SIZE_T, unsigned, unsigned) =
        (void *)GetProcAddress(m, MAKEINTRESOURCEA(722));
    return map && map(&p, NULL, n, 3, 0) == 0 ? p : NULL;
#else
    return VirtualAlloc(NULL, n, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
#endif
}

static void APIENTRY debug_cb(GLenum source, GLenum type, GLuint id, GLenum severity, GLsizei length,
                              const GLchar *message, const void *user)
{
    (void)source, (void)type, (void)severity, (void)length, (void)message;
    debug_calls++;
    debug_id = id;
    debug_user = user;
}

/* ---- Another thread, its own context ---- */

static HDC thread_dc;
static HGLRC thread_ctx;
static int thread_ok;

static DWORD WINAPI thread_main(void *arg)
{
    (void)arg;
    thread_ok = wglGetCurrentContext() == NULL;
    thread_ok &= wglMakeCurrent(thread_dc, thread_ctx) != 0;
    thread_ok &= wglGetCurrentContext() == thread_ctx;
    glClearColor(1, 1, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    thread_ok &= pixel(10, 10) == 0xffff00;
    wglMakeCurrent(NULL, NULL);
    return 0;
}

static const char *vs_src =
    "#version 120\n"
    "attribute vec2 pos;\n"
    "void main() { gl_Position = vec4(pos, 0.0, 1.0); }\n";
static const char *fs_src =
    "#version 120\n"
    "uniform vec4 colour;\n"
    "void main() { gl_FragColor = colour; }\n";

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)prev, (void)show;
    char b[300];
    WNDCLASSA wc = {CS_OWNDC, proc, 0, 0, inst, NULL, LoadCursor(NULL, IDC_ARROW), NULL, NULL, "GL32"};
    RegisterClassA(&wc);
    HWND w = main_wnd = make_window("GL32 (double-buffered)", 40);
    HDC dc = GetDC(w);
    check("a window and its DC", w && dc);

    /* Pixel formats. */
    int n = DescribePixelFormat(dc, 1, 0, NULL);
    checkv("DescribePixelFormat: how many", n > 0, n);
    PIXELFORMATDESCRIPTOR pfd = {sizeof pfd, 1, PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                                 PFD_TYPE_RGBA, 32};
    pfd.cDepthBits = 24;
    pfd.iLayerType = PFD_MAIN_PLANE;
    int fmt = ChoosePixelFormat(dc, &pfd);
    checkv("ChoosePixelFormat", fmt > 0 && fmt <= n, fmt);
    PIXELFORMATDESCRIPTOR got;
    memset(&got, 0, sizeof got);
    int r = DescribePixelFormat(dc, fmt, sizeof got, &got);
    checkv("DescribePixelFormat: double-buffered with depth", r == n && (got.dwFlags & PFD_DOUBLEBUFFER) &&
                                                               (got.dwFlags & PFD_SUPPORT_OPENGL) && got.cDepthBits >= 16 &&
                                                               got.cRedBits == 8,
           got.dwFlags);
    check("GetPixelFormat before SetPixelFormat", GetPixelFormat(dc) == 0);
    check("SetPixelFormat", SetPixelFormat(dc, fmt, &pfd));
    check("GetPixelFormat", GetPixelFormat(dc) == fmt);

    /* A context. */
    HGLRC ctx = wglCreateContext(dc);
    check("wglCreateContext", ctx != NULL);
    check("wglGetCurrentContext: none yet", wglGetCurrentContext() == NULL);
    check("wglMakeCurrent", wglMakeCurrent(dc, ctx));
    check("wglGetCurrentContext", wglGetCurrentContext() == ctx);
    check("wglGetCurrentDC", wglGetCurrentDC() == dc);
    const char *ver = (const char *)glGetString(GL_VERSION);
    const char *ren = (const char *)glGetString(GL_RENDERER);
    snprintf(b, sizeof b, "glGetString: %s / %s", ver ? ver : "-", ren ? ren : "-");
    check(b, ver && ren && ver[0] >= '1' && ver[0] <= '9');

    /* GL 1.1 drawing, read back. */
    glViewport(0, 0, 256, 256);
    glClearColor(0, 0, 1, 1);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    checkv("glClear: blue", pixel(20, 20) == 0x0000ff, pixel(20, 20));
    triangle(1, 0, 0);
    checkv("glBegin/glVertex: red", pixel(20, 20) == 0xff0000, pixel(20, 20));
    check("glGetError", glGetError() == GL_NO_ERROR);
    glEnable(GL_DEPTH_TEST);
    glClear(GL_DEPTH_BUFFER_BIT);
    glColor3f(0, 1, 0);
    glBegin(GL_QUADS);
    glVertex3f(-1, -1, -0.5f), glVertex3f(1, -1, -0.5f), glVertex3f(1, 1, -0.5f), glVertex3f(-1, 1, -0.5f);
    glEnd();
    glColor3f(1, 1, 1);
    glBegin(GL_QUADS);
    glVertex3f(-1, -1, 0.5f), glVertex3f(1, -1, 0.5f), glVertex3f(1, 1, 0.5f), glVertex3f(-1, 1, 0.5f);
    glEnd();
    checkv("the depth buffer keeps the nearer green", pixel(128, 128) == 0x00ff00, pixel(128, 128));
    glDisable(GL_DEPTH_TEST);
    /* glClearDepth: a double on the stack. */
    glClearDepth(0.25);
    GLdouble cd = 0;
    glGetDoublev(GL_DEPTH_CLEAR_VALUE, &cd);
    check("glClearDepth/glGetDoublev (doubles)", cd > 0.24 && cd < 0.26);
    GLfloat va[] = {0, 0, 1, 0, 0, 1};
    glVertexPointer(2, GL_FLOAT, 0, va);
    void *vp = NULL;
    glGetPointerv(GL_VERTEX_ARRAY_POINTER, &vp);
    check("glGetPointerv (a pointer back)", vp == va);
    GLuint tex = 0;
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_2D, tex);
    check("glGenTextures/glIsTexture", tex && glIsTexture(tex));

    /* wglUseFontBitmaps: a display list per glyph of the DC's font. */
    HFONT font = CreateFontA(-20, 0, 0, 0, FW_BOLD, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Helvetica");
    HGDIOBJ oldfont = SelectObject(dc, font);
    GLuint fbase = glGenLists(96);
    check("wglUseFontBitmapsA", fbase && wglUseFontBitmapsA(dc, 32, 96, fbase));
    check("wglUseFontBitmaps: a list for each glyph", glIsList(fbase) && glIsList(fbase + 95));
    glClearColor(0, 0, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glColor3f(1, 1, 1);
    glRasterPos2f(-0.9f, 0);
    GLfloat rp0[4], rp1[4];
    glGetFloatv(GL_CURRENT_RASTER_POSITION, rp0);
    glListBase(fbase - 32);
    glCallLists(5, GL_UNSIGNED_BYTE, "WMHgy");
    glGetFloatv(GL_CURRENT_RASTER_POSITION, rp1);
    checkv("glCallLists: the raster position moves on", rp1[0] - rp0[0] > 30, (long)(rp1[0] - rp0[0]));
    {
        static unsigned char img[256 * 40 * 4];
        glReadPixels(0, 108, 256, 40, GL_RGBA, GL_UNSIGNED_BYTE, img);
        int lit = 0;
        for (int i = 0; i < 256 * 40; i++)
            lit += img[4 * i] > 128;
        checkv("the glyphs are drawn", lit > 60 && lit < 256 * 40 / 2, lit);
    }
    GLuint wbase = glGenLists(1);
    check("wglUseFontBitmapsW", wglUseFontBitmapsW(dc, 0x41, 1, wbase) && glIsList(wbase));
    glDeleteLists(wbase, 1);

    /* GetGlyphOutline (GDI): the H of the 20-pel bold Helvetica. */
    {
        static const MAT2 ident = {{0, 1}, {0, 0}, {0, 0}, {0, 1}};
        static const MAT2 turn = {{0, 0}, {0, 1}, {0, -1}, {0, 0}};
        GLYPHMETRICS g = {0}, gt = {0};
        DWORD r = GetGlyphOutlineA(dc, 'H', GGO_METRICS, &g, 0, NULL, &ident);
        checkv("GetGlyphOutline: metrics",
               r != GDI_ERROR && g.gmBlackBoxX >= 10 && g.gmBlackBoxX <= 16 && g.gmBlackBoxY >= 13 &&
                   g.gmBlackBoxY <= 15 && g.gmptGlyphOrigin.y == (int)g.gmBlackBoxY && g.gmCellIncX >= 13 &&
                   g.gmCellIncX <= 16 && g.gmCellIncY == 0,
               (long)(g.gmBlackBoxX << 16 | g.gmBlackBoxY << 8 | g.gmCellIncX));
        check("GetGlyphOutline: no MAT2 is an error", GetGlyphOutlineA(dc, 'H', GGO_METRICS, &g, 0, NULL, NULL) == GDI_ERROR);
        GetGlyphOutlineA(dc, 'H', GGO_METRICS, &gt, 0, NULL, &turn);
        checkv("GetGlyphOutline: a MAT2 turns the glyph", gt.gmCellIncX == 0 && gt.gmCellIncY == g.gmCellIncX &&
                   gt.gmBlackBoxX == g.gmBlackBoxY && gt.gmBlackBoxY == g.gmBlackBoxX,
               (long)(gt.gmCellIncY << 8 | gt.gmBlackBoxX));

        static unsigned char gb[8192];
        DWORD n = GetGlyphOutlineA(dc, 'H', GGO_BITMAP, &g, 0, NULL, &ident);
        DWORD stride = (g.gmBlackBoxX + 31) / 32 * 4;
        r = n == stride * g.gmBlackBoxY ? GetGlyphOutlineA(dc, 'H', GGO_BITMAP, &g, sizeof gb, gb, &ident) : GDI_ERROR;
        /* The H's left stem, half way down; its middle between the stems
         * above the crossbar. */
        int y = g.gmBlackBoxY / 2, yt = g.gmBlackBoxY / 6;
        int stem = gb[y * stride] & 0x80, gap = gb[yt * stride + g.gmBlackBoxX / 2 / 8] & (0x80 >> (g.gmBlackBoxX / 2 % 8));
        checkv("GetGlyphOutline: GGO_BITMAP", r == n && stem && !gap, (long)n);
        check("GetGlyphOutline: a small buffer is an error",
              GetGlyphOutlineA(dc, 'H', GGO_BITMAP, &g, n - 1, gb, &ident) == GDI_ERROR);
        n = GetGlyphOutlineA(dc, 'H', GGO_GRAY8_BITMAP, &g, sizeof gb, gb, &ident);
        DWORD gstride = (g.gmBlackBoxX + 3) & ~3u, maxv = 0;
        for (DWORD i = 0; i < n; i++)
            maxv = gb[i] > maxv ? gb[i] : maxv;
        checkv("GetGlyphOutline: GGO_GRAY8_BITMAP", n == gstride * g.gmBlackBoxY && maxv == 64, (long)maxv);

        /* The outlines: one closed contour of lines for the H; quadratic
         * splines in an O, cubic in GGO_BEZIER. */
        n = GetGlyphOutlineW(dc, L'H', GGO_NATIVE, &g, sizeof gb, gb, &ident);
        TTPOLYGONHEADER *ph = (TTPOLYGONHEADER *)gb;
        int lines_only = 1, curves = 0;
        for (BYTE *c = gb + sizeof *ph; n != GDI_ERROR && c < gb + ph->cb;) {
            TTPOLYCURVE *pc = (TTPOLYCURVE *)c;
            lines_only &= pc->wType == TT_PRIM_LINE;
            curves++;
            c += 4 + 8 * pc->cpfx;
        }
        checkv("GetGlyphOutline: GGO_NATIVE", n != GDI_ERROR && ph->dwType == TT_POLYGON_TYPE && ph->cb == n &&
                   lines_only && curves >= 1 && ph->pfxStart.x.value >= 0 && ph->pfxStart.x.value <= 16,
               (long)n);
        int types[4] = {0};
        for (int bez = 0; bez < 2; bez++) {
            n = GetGlyphOutlineA(dc, 'O', bez ? GGO_BEZIER : GGO_NATIVE, &g, sizeof gb, gb, &ident);
            int contours = 0;
            for (BYTE *h = gb; n != GDI_ERROR && h < gb + n; h += ((TTPOLYGONHEADER *)h)->cb) {
                contours++;
                for (BYTE *c = h + sizeof *ph; c < h + ((TTPOLYGONHEADER *)h)->cb;) {
                    TTPOLYCURVE *pc = (TTPOLYCURVE *)c;
                    types[pc->wType & 3] |= 1 << bez;
                    c += 4 + 8 * pc->cpfx;
                }
                if (((TTPOLYGONHEADER *)h)->cb < sizeof *ph)
                    break;
            }
            types[0] += contours << (4 * (bez + 1));
        }
        /* The O: two contours each way; splines, then only Béziers. */
        checkv("GetGlyphOutline: GGO_NATIVE and GGO_BEZIER curves",
               (types[0] >> 4 & 15) == 2 && (types[0] >> 8 & 15) == 2 && (types[TT_PRIM_QSPLINE] & 1) &&
                   !(types[TT_PRIM_QSPLINE] & 2) && (types[TT_PRIM_CSPLINE] & 2),
               (long)types[0]);
    }

    /* GetOutlineTextMetrics (GDI): the same font's design metrics. */
    {
        static BYTE ob[1024];
        OUTLINETEXTMETRICA *om = (OUTLINETEXTMETRICA *)ob;
        TEXTMETRICA tm;
        GetTextMetricsA(dc, &tm);
        UINT need = GetOutlineTextMetricsA(dc, 0, NULL);
        UINT r = need > sizeof *om && need <= sizeof ob ? GetOutlineTextMetricsA(dc, sizeof ob, om) : 0;
        checkv("GetOutlineTextMetricsA: the size, then the metrics", r == need && om->otmSize == need, (long)need);
        checkv("GetOutlineTextMetrics: its TEXTMETRIC is GetTextMetrics'",
               om->otmTextMetrics.tmHeight == tm.tmHeight && om->otmTextMetrics.tmAscent == tm.tmAscent &&
                   om->otmTextMetrics.tmWeight == tm.tmWeight,
               om->otmTextMetrics.tmHeight);
        checkv("GetOutlineTextMetrics: the design metrics at 20 pels",
               (om->otmEMSquare == 2048 || om->otmEMSquare == 1000) && om->otmAscent >= 14 && om->otmAscent <= 18 &&
                   om->otmDescent <= -3 && om->otmDescent >= -6 && om->otmsCapEmHeight >= 13 &&
                   om->otmsCapEmHeight <= 15 && om->otmsXHeight >= 9 && om->otmsXHeight <= 12 &&
                   om->otmrcFontBox.top > om->otmAscent && om->otmrcFontBox.bottom < om->otmDescent &&
                   om->otmsUnderscoreSize >= 1 && om->otmsUnderscorePosition <= 0 && om->otmItalicAngle == 0 &&
                   om->otmsCharSlopeRun == 0 && (om->otmfsSelection & 0x20) && om->otmPanoseNumber.bFamilyType == 2,
               om->otmsCapEmHeight);
        const char *fam = (const char *)ob + (UINT_PTR)om->otmpFamilyName;
        const char *face = (const char *)ob + (UINT_PTR)om->otmpFaceName;
        const char *style = (const char *)ob + (UINT_PTR)om->otmpStyleName;
        check("GetOutlineTextMetrics: the names",
              (UINT_PTR)om->otmpFullName < need && !strcmp(fam, "Arial") && !strcmp(face, "Arial Bold") &&
                  !strcmp(style, "Bold"));
        check("GetOutlineTextMetrics: a short buffer gets what fits",
              GetOutlineTextMetricsA(dc, sizeof *om, om) == sizeof *om);
        OUTLINETEXTMETRICW *ow = (OUTLINETEXTMETRICW *)ob;
        r = GetOutlineTextMetricsW(dc, sizeof ob, ow);
        check("GetOutlineTextMetricsW",
              r > sizeof *ow && ow->otmSize == r && !lstrcmpW((WCHAR *)(ob + (UINT_PTR)ow->otmpFamilyName), L"Arial"));
        /* GetKerningPairs: the same face's pairs at 20 pels. */
        static KERNINGPAIR kp[4096];
        DWORD nk = GetKerningPairsA(dc, 0, NULL);
        DWORD got = nk && nk <= 4096 ? GetKerningPairsA(dc, nk, kp) : 0;
        int av = 99;
        for (DWORD i = 0; i < got; i++)
            if (kp[i].wFirst == 'A' && kp[i].wSecond == 'V')
                av = kp[i].iKernAmount;
        checkv("GetKerningPairsA: A then V closes up", nk > 100 && got == nk && av < 0 && av > -5, av);
        check("GetKerningPairs: as many as asked", GetKerningPairsA(dc, 3, kp) == 3);
        DWORD nw = GetKerningPairsW(dc, 0, NULL);
        checkv("GetKerningPairsW", nw >= nk && GetKerningPairsW(dc, 4096, kp) == (nw < 4096 ? nw : 4096), (long)nw);
        /* GetCharABCWidths: from the outlines, adding up to GetCharWidth. */
        static ABC abc[256];
        static INT cw[256];
        int sums = GetCharABCWidthsA(dc, 32, 255, abc + 32) && GetCharWidth32A(dc, 32, 255, cw + 32);
        for (int i = 32; i < 256; i++)
            sums &= abc[i].abcA + (int)abc[i].abcB + abc[i].abcC == cw[i];
        ABC hw;
        GetCharABCWidthsW(dc, L'H', L'H', &hw);
        checkv("GetCharABCWidths: A + B + C is the advance", sums, abc['H'].abcB);
        checkv("GetCharABCWidths: the H's bearings and black box",
               abc['H'].abcA >= 1 && abc['H'].abcB >= 9 && abc['H'].abcB <= 13 && abc['H'].abcC >= 0 &&
                   abc[' '].abcB == 1 && hw.abcA == abc['H'].abcA && hw.abcB == abc['H'].abcB,
               abc['H'].abcA);
        ABCFLOAT hf, sp;
        int fl = GetCharABCWidthsFloatA(dc, 'H', 'H', &hf) && GetCharABCWidthsFloatW(dc, L' ', L' ', &sp);
        float hsum = hf.abcfA + hf.abcfB + hf.abcfC;
        checkv("GetCharABCWidthsFloat: unrounded",
               fl && hf.abcfA > abc['H'].abcA - 0.01f && hf.abcfA < abc['H'].abcA + 1 && hf.abcfB > abc['H'].abcB - 2 &&
                   hf.abcfB <= abc['H'].abcB && hsum > cw['H'] - 1 && hsum < cw['H'] + 1 && sp.abcfB == 0 &&
                   sp.abcfC > 3,
               (long)(hf.abcfB * 100));
        /* GetCharWidth32W: by Unicode, as GetTextExtentPoint32W measures it;
           widths past 255 pels. */
        {
            INT we = 0, wa = 0, wu = 0, big = 0;
            ABC au;
            int ok = GetCharWidth32W(dc, 0x20ac, 0x20ac, &we) && GetCharWidth32A(dc, 0x80, 0x80, &wa) &&
                     GetCharWidth32W(dc, 0x101, 0x101, &wu) && GetCharABCWidthsW(dc, 0x101, 0x101, &au);
            HFONT huge = CreateFontA(-330, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Arial");
            HFONT oh = SelectObject(dc, huge);
            SIZE hw;
            ok = ok && GetCharWidth32A(dc, 'W', 'W', &big) && GetTextExtentPoint32A(dc, "W", 1, &hw);
            SelectObject(dc, oh);
            DeleteObject(huge);
            SIZE se, su;
            ok = ok && GetTextExtentPoint32W(dc, L"\x20ac", 1, &se) && GetTextExtentPoint32W(dc, L"\x101", 1, &su);
            checkv("GetCharWidth32: Unicode as the W text functions draw it, widths past 255",
                   ok && we == se.cx && we > 0 && wu == su.cx && wu == au.abcA + (int)au.abcB + au.abcC && big > 255 &&
                       big == hw.cx,
                   (long)big);
        }
        WORD gi[3];
        DWORD ng = GetGlyphIndicesW(dc, L"HV\x4e00", 3, gi, GGI_MARK_NONEXISTING_GLYPHS);
        checkv("GetGlyphIndices", ng == 3 && gi[0] && gi[1] && gi[0] != gi[1] && gi[2] == 0xffff, gi[0]);
        ABC ai[2], a1;
        checkv("GetCharABCWidthsI: by glyph index",
               GetCharABCWidthsI(dc, 0, 2, gi, ai) && ai[0].abcA == abc['H'].abcA && ai[0].abcB == abc['H'].abcB &&
                   ai[1].abcB == abc['V'].abcB && GetCharABCWidthsI(dc, gi[1], 1, NULL, &a1) &&
                   a1.abcA == ai[1].abcA && a1.abcC == ai[1].abcC,
               ai[0].abcB);
        INT wi[2], w1 = 0;
        SIZE si, sa;
        int wok = GetCharWidthI(dc, 0, 2, gi, wi) && GetCharWidthI(dc, gi[0], 1, NULL, &w1);
        checkv("GetCharWidthI: as GetCharWidth",
               wok && wi[0] == cw['H'] && wi[1] == cw['V'] && w1 == cw['H'] &&
                   ai[0].abcA + (int)ai[0].abcB + ai[0].abcC == cw['H'],
               wi[0]);
        checkv("GetTextExtentPointI: as GetTextExtentPoint32",
               GetTextExtentPointI(dc, gi, 2, &si) && GetTextExtentPoint32A(dc, "HV", 2, &sa) && si.cx == sa.cx &&
                   si.cy == sa.cy,
               si.cx);
        {
            WORD g4[4] = {gi[0], gi[1], gi[0], gi[1]};
            int fit = -1, dxi[4];
            SIZE se;
            int eok = GetTextExtentExPointI(dc, g4, 4, cw['H'] + cw['V'] + 1, &fit, dxi, &se);
            checkv("GetTextExtentExPointI: running extents and fit",
                   eok && fit == 2 && dxi[0] == cw['H'] && dxi[1] == cw['H'] + cw['V'] &&
                       dxi[3] == 2 * (cw['H'] + cw['V']) && se.cx == dxi[3] && se.cy == si.cy,
                   (long)fit);
        }
        checkv("GetFontLanguageInfo: kerning", GetFontLanguageInfo(dc) == GCP_USEKERNING, (long)GetFontLanguageInfo(dc));
        /* GetFontData: the face's TrueType file. */
        {
#define TTAG(a, b, c, d) ((DWORD)(a) | (DWORD)(b) << 8 | (DWORD)(c) << 16 | (DWORD)(d) << 24)
            BYTE fb[8], hb[8];
            DWORD whole = GetFontData(dc, 0, 0, NULL, 0);
            DWORD got = GetFontData(dc, 0, 0, fb, 4);
            DWORD head = GetFontData(dc, TTAG('h', 'e', 'a', 'd'), 0, NULL, 0);
            DWORD part = GetFontData(dc, TTAG('h', 'e', 'a', 'd'), 12, hb, 8);
            checkv("GetFontData: the file and its head table",
                   whole > 10000 && whole != GDI_ERROR && got == 4 && fb[0] == 0 && fb[1] == 1 && fb[2] == 0 &&
                       fb[3] == 0 && head == 54 && part == 8 && hb[0] == 0x5f && hb[1] == 0x0f && hb[2] == 0x3c &&
                       hb[3] == 0xf5 && (hb[6] << 8 | hb[7]) == 2048 &&
                       GetFontData(dc, TTAG('h', 'e', 'a', 'd'), 50, hb, 8) == 4 &&
                       GetFontData(dc, TTAG('h', 'e', 'a', 'd'), 60, hb, 8) == GDI_ERROR &&
                       GetFontData(dc, TTAG('z', 'z', 'z', 'z'), 0, NULL, 0) == GDI_ERROR,
                   (long)whole);
        }
        /* GetFontResourceInfo: what a font file holds. */
        {
            typedef BOOL(WINAPI * FRIW)(LPCWSTR, LPDWORD, LPVOID, DWORD);
            typedef BOOL(WINAPI * FRIA)(LPCSTR, LPDWORD, LPVOID, DWORD);
            HMODULE g32 = GetModuleHandleA("GDI32.DLL");
            FRIW friw = (FRIW)GetProcAddress(g32, "GetFontResourceInfoW");
            FRIA fria = (FRIA)GetProcAddress(g32, "GetFontResourceInfo");
            DWORD cnt = 0, istt = 0, n = 4;
            WCHAR desc[64], path[260];
            char desca[64];
            LOGFONTW lfw;
            int ok = friw && fria && friw(L"LIBSANSB.TTF", &n, &cnt, 0) && cnt == 1 && (n = 4, friw(L"LIBSANSB.TTF", &n, &istt, 3)) &&
                     istt == 1;
            n = sizeof desc;
            ok = ok && friw(L"LIBSANSB.TTF", &n, desc, 1) && !wcscmp(desc, L"Liberation Sans Bold") && n == 42;
            n = sizeof lfw;
            ok = ok && friw(L"LIBSANSB.TTF", &n, &lfw, 2) && n == sizeof lfw && lfw.lfWeight == 700 && lfw.lfHeight == 0 &&
                 !wcscmp(lfw.lfFaceName, L"Liberation Sans");
            n = sizeof path;
            ok = ok && friw(L"LIBSANSB.TTF", &n, path, 4) && wcslen(path) > 12 &&
                 !_wcsicmp(path + wcslen(path) - 12, L"LIBSANSB.TTF");
            n = sizeof desca;
            ok = ok && fria("LIBSANSB.TTF", &n, desca, 1) && !strcmp(desca, "Liberation Sans Bold");
            DWORD z = 0;
            BOOL sized = friw && friw(L"LIBSANSB.TTF", &z, NULL, 1) && z == 42;
            n = 8;
            SetLastError(0);
            BOOL small = friw && !friw(L"LIBSANSB.TTF", &n, desc, 1) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && n == 42;
            n = 4;
            SetLastError(0);
            BOOL missing = friw && !friw(L"NOSUCH.TTF", &n, &cnt, 0) && GetLastError() == ERROR_FILE_NOT_FOUND;
            checkv("GetFontResourceInfo: count, description, LOGFONT, TrueType, path", ok, (long)n);
            checkv("GetFontResourceInfo: sizes and errors", sized && small && missing, (long)z);
        }
        /* AddFontResource: a family from TrueType files. */
        {
            HFONT lsf = CreateFontA(-40, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Liberation Serif");
            HFONT lsb = CreateFontA(-40, 0, 0, 0, FW_BOLD, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Liberation Serif");
            HFONT ari = CreateFontA(-40, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Arial");
            HFONT was = SelectObject(dc, lsf);
            char tf[64] = "";
            GetTextFaceA(dc, sizeof tf, tf);
            check("AddFontResource: an unknown serif face is Times New Roman before", !strcmp(tf, "Times New Roman"));
            int added = AddFontResourceA("LIBSERIF.TTF") + AddFontResourceExA("LIBSERFB.TTF", FR_PRIVATE, 0);
            int none = AddFontResourceA("NOSUCH.TTF");
            DeleteObject(lsf);
            lsf = CreateFontA(-40, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Liberation Serif");
            SelectObject(dc, lsf);
            GetTextFaceA(dc, sizeof tf, tf);
            SIZE ls, as;
            GetTextExtentPoint32A(dc, "Hello, wide world", 17, &ls);
            ABC lh;
            int abcok = GetCharABCWidthsA(dc, 'H', 'H', &lh) && lh.abcB > 0;
            static char om2[512];
            OUTLINETEXTMETRICA *o2 = (OUTLINETEXTMETRICA *)om2;
            int otm = GetOutlineTextMetricsA(dc, sizeof om2, o2) && !strcmp(om2 + (UINT_PTR)o2->otmpFullName, "Liberation Serif");
            BYTE hb[2];
            int data = GetFontData(dc, 0x64616568, 18, hb, 2) == 2 && (hb[0] << 8 | hb[1]) == 2048;
            SelectObject(dc, lsb);
            int botm = GetOutlineTextMetricsA(dc, sizeof om2, o2) && !strcmp(om2 + (UINT_PTR)o2->otmpFullName, "Liberation Serif Bold");
            SelectObject(dc, ari);
            GetTextExtentPoint32A(dc, "Hello, wide world", 17, &as);
            int listed = 0;
            EnumFontFamiliesA(dc, "Liberation Serif", (FONTENUMPROCA)count_faces, (LPARAM)&listed);
            checkv("AddFontResource: the face draws, measures and enumerates",
                   added == 2 && none == 0 && !strcmp(tf, "Liberation Serif") && ls.cx != as.cx && ls.cx > 0 && abcok &&
                       otm && data && botm && listed == 4,
                   (long)ls.cx);
            int r1 = RemoveFontResourceA("LIBSERIF.TTF"), r2 = RemoveFontResourceA("LIBSERIF.TTF");
            int r3 = RemoveFontResourceExA("LIBSERFB.TTF", FR_PRIVATE, 0);
            HFONT gone = CreateFontA(-40, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Liberation Serif");
            SelectObject(dc, gone);
            GetTextFaceA(dc, sizeof tf, tf);
            listed = 0;
            EnumFontFamiliesA(dc, "Liberation Serif", (FONTENUMPROCA)count_faces, (LPARAM)&listed);
            checkv("RemoveFontResource: the face goes", r1 && !r2 && r3 && !strcmp(tf, "Times New Roman") && listed == 0, (long)listed);
            SelectObject(dc, was);
            DeleteObject(lsf);
            DeleteObject(lsb);
            DeleteObject(ari);
            DeleteObject(gone);
        }
        /* .FON fonts: from memory (AddFontMemResourceEx) and from a file. */
        {
            static BYTE fon[2048];
            int fsize = make_fon(fon);
            DWORD nf = 0;
            HANDLE mh = AddFontMemResourceEx(fon, fsize, NULL, &nf);
            HDC mdc = CreateCompatibleDC(dc);
            HBITMAP mbm = CreateCompatibleBitmap(dc, 64, 16);
            HBITMAP obm = SelectObject(mdc, mbm);
            HFONT tf = CreateFontA(10, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "RS2 Test");
            HFONT otf = SelectObject(mdc, tf);
            char face[32] = "";
            GetTextFaceA(mdc, sizeof face, face);
            SIZE fe;
            GetTextExtentPoint32A(mdc, "MMMM", 4, &fe);
            TEXTMETRICA ftm;
            GetTextMetricsA(mdc, &ftm);
            RECT all = {0, 0, 64, 16};
            FillRect(mdc, &all, GetStockObject(WHITE_BRUSH));
            SetTextColor(mdc, RGB(0, 0, 0));
            SetBkMode(mdc, TRANSPARENT);
            TextOutA(mdc, 0, 0, "M M", 3);
            int ink = GetPixel(mdc, 3, 5) == RGB(0, 0, 0) && GetPixel(mdc, 9, 5) == RGB(255, 255, 255) &&
                      GetPixel(mdc, 15, 5) == RGB(0, 0, 0) && GetPixel(mdc, 3, 12) == RGB(255, 255, 255);
            int mlisted = 0;
            EnumFontFamiliesA(mdc, "RS2 Test", (FONTENUMPROCA)count_faces, (LPARAM)&mlisted);
            SelectObject(mdc, otf);
            checkv("AddFontMemResourceEx: a .FON's raster font draws",
                   mh && nf == 1 && !strcmp(face, "RS2 Test") && fe.cx == 24 && fe.cy == 10 && ftm.tmHeight == 10 &&
                       ftm.tmAscent == 8 && !(ftm.tmPitchAndFamily & TMPF_TRUETYPE) && ink && mlisted == 0,
                   (long)fe.cx);
            int mr1 = RemoveFontMemResourceEx(mh), mr2 = RemoveFontMemResourceEx(mh);
            HFONT after = CreateFontA(10, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "RS2 Test");
            SelectObject(mdc, after);
            GetTextFaceA(mdc, sizeof face, face);
            check("RemoveFontMemResourceEx", mr1 && !mr2 && strcmp(face, "RS2 Test") != 0);
            /* The same bytes as a file. */
            char tmp[MAX_PATH], fname[MAX_PATH];
            GetTempPathA(sizeof tmp, tmp);
            snprintf(fname, sizeof fname, "%sRS2TEST.FON", tmp);
            HANDLE fh = CreateFileA(fname, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
            DWORD wr = 0;
            WriteFile(fh, fon, fsize, &wr, NULL);
            CloseHandle(fh);
            int fa = AddFontResourceA(fname);
            int flisted = 0;
            EnumFontFamiliesA(mdc, "RS2 Test", (FONTENUMPROCA)count_faces, (LPARAM)&flisted);
            HFONT ft = CreateFontA(-8, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "RS2 Test");
            SelectObject(mdc, ft);
            GetTextFaceA(mdc, sizeof face, face);
            GetTextExtentPoint32A(mdc, "MM", 2, &fe);
            int fr = RemoveFontResourceA(fname);
            checkv("AddFontResource: a .FON file", wr == (DWORD)fsize && fa == 1 && flisted == 1 && !strcmp(face, "RS2 Test") &&
                                                       fe.cx == 12 && fr,
                   (long)flisted);
            DeleteFileA(fname);
            SelectObject(mdc, otf);
            SelectObject(mdc, obm);
            DeleteObject(mbm);
            DeleteDC(mdc);
            DeleteObject(tf);
            DeleteObject(after);
            DeleteObject(ft);
            /* A TrueType file's bytes: the selected face's (bold Arial,
               Liberation Sans Bold) as another family. */
            DWORD tsz = GetFontData(dc, 0, 0, NULL, 0);
            BYTE *ttf = tsz != GDI_ERROR ? HeapAlloc(GetProcessHeap(), 0, tsz) : NULL;
            SIZE ae, le;
            GetTextExtentPoint32A(dc, "Hello, wide world", 17, &ae);
            DWORD tn = 0;
            HANDLE th = ttf && GetFontData(dc, 0, 0, ttf, tsz) == tsz ? AddFontMemResourceEx(ttf, tsz, NULL, &tn) : NULL;
            HFONT lb = CreateFontA(-20, 0, 0, 0, FW_BOLD, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Liberation Sans");
            HFONT olb = SelectObject(dc, lb);
            GetTextFaceA(dc, sizeof face, face);
            GetTextExtentPoint32A(dc, "Hello, wide world", 17, &le);
            SelectObject(dc, olb);
            DeleteObject(lb);
            checkv("AddFontMemResourceEx: TrueType bytes", th && tn == 1 && !strcmp(face, "Liberation Sans") && le.cx == ae.cx &&
                                                             RemoveFontMemResourceEx(th),
                   (long)le.cx);
            if (ttf)
                HeapFree(GetProcessHeap(), 0, ttf);
        }
        /* GetCharacterPlacement: left to right, kerned when asked. */
        {
            char os[8] = {0};
            UINT ord[4];
            int dx[4], cp[4];
            WORD gl[4];
            GCP_RESULTSA gr = {sizeof gr, os, ord, dx, cp, NULL, (LPWSTR)gl, 4, 0};
            SIZE ext;
            GetTextExtentPoint32A(dc, "AVAH", 4, &ext);
            DWORD e0 = GetCharacterPlacementA(dc, "AVAH", 4, 0, NULL, 0);
            DWORD e1 = GetCharacterPlacementA(dc, "AVAH", 4, 0, &gr, GCP_USEKERNING);
            checkv("GetCharacterPlacement: the extent", e0 == MAKELONG(ext.cx, ext.cy), (long)LOWORD(e0));
            checkv("GetCharacterPlacement: kerned advances, carets, glyphs",
                   e1 && gr.nGlyphs == 4 && gr.nMaxFit == 4 && !strcmp(os, "AVAH") && ord[2] == 2 &&
                       dx[0] == cw['A'] + av && dx[3] == cw['H'] && cp[0] == 0 && cp[1] == dx[0] &&
                       cp[3] == dx[0] + dx[1] + dx[2] && gl[3] == gi[0] && gl[1] == gi[1] &&
                       LOWORD(e1) == dx[0] + dx[1] + dx[2] + dx[3],
                   dx[0]);
            GCP_RESULTSA g2 = {sizeof g2, NULL, NULL, dx, NULL, NULL, NULL, 4, 0};
            DWORD e2 = GetCharacterPlacementA(dc, "AVAH", 4, cw['A'] + cw['V'], &g2, GCP_MAXEXTENT);
            checkv("GetCharacterPlacement: GCP_MAXEXTENT",
                   g2.nMaxFit == 2 && g2.nGlyphs == 2 && LOWORD(e2) == cw['A'] + cw['V'], g2.nMaxFit);
            WCHAR ow[4];
            GCP_RESULTSW gw = {sizeof gw, ow, NULL, NULL, NULL, NULL, gl, 2, 0};
            checkv("GetCharacterPlacementW",
                   GetCharacterPlacementW(dc, L"HV", 2, 0, &gw, 0) && gw.nGlyphs == 2 && ow[1] == L'V' &&
                       gl[0] == gi[0] && gl[1] == gi[1],
                   gl[0]);
        }
        /* GetFontUnicodeRanges: the face's characters as runs. */
        static union { GLYPHSET g; BYTE b[16384]; } us;
        DWORD ucb = GetFontUnicodeRanges(dc, NULL);
        DWORD ucb2 = ucb <= sizeof us ? GetFontUnicodeRanges(dc, &us.g) : 0;
        int uin = 0, ucjk = 0, ueuro = 0, usum = 0, usorted = 1;
        for (DWORD i = 0; ucb2 && i < us.g.cRanges; i++) {
            WCRANGE w = us.g.ranges[i];
            uin |= w.wcLow <= 'A' && 'A' < w.wcLow + w.cGlyphs;
            ueuro |= w.wcLow <= 0x20ac && 0x20ac < w.wcLow + w.cGlyphs;
            ucjk |= w.wcLow <= 0x4e00 && 0x4e00 < w.wcLow + w.cGlyphs;
            usum += w.cGlyphs;
            if (i)
                usorted &= us.g.ranges[i - 1].wcLow + us.g.ranges[i - 1].cGlyphs < w.wcLow;
        }
        checkv("GetFontUnicodeRanges",
               ucb && ucb2 == ucb && us.g.cbThis == ucb && ucb == 16 + 4 * us.g.cRanges && us.g.flAccel == 0 &&
                   us.g.cGlyphsSupported > 200 && usum == (int)us.g.cGlyphsSupported && usorted && uin && ueuro &&
                   !ucjk,
               (long)us.g.cGlyphsSupported);
        {
            FLOAT fw = 0;
            INT iw = 0;
            GetCharWidthFloatA(dc, 'H', 'H', &fw);
            GetCharWidth32A(dc, 'H', 'H', &iw);
            POLYTEXTA ptx = {0, 0, 2, "Hi", 0, {0, 0, 0, 0}, NULL};
            checkv("GetCharWidthFloat, PolyTextOut", fw * 16 > iw - 1 && fw * 16 < iw + 1 && PolyTextOutA(dc, &ptx, 1), iw);
        }
        {
            /* Undocumented: CHWIDTHINFO and FONT_REALIZATION_INFO. */
            HMODULE g = GetModuleHandleA("GDI32.DLL");
            typedef BOOL(WINAPI * CWI)(HDC, LONG *);
            typedef BOOL(WINAPI * FRI)(HDC, DWORD *);
            CWI cwi = (CWI)GetProcAddress(g, "GetCharWidthInfo");
            FRI fri = (FRI)GetProcAddress(g, "GetFontRealizationInfo");
            LONG wi[3] = {1, 1, 0};
            DWORD ri[6] = {24}, r16[4] = {16}, bad[6] = {20};
            int ok = cwi && fri && cwi(dc, wi) && wi[0] <= 0 && wi[1] <= 0 && wi[2] > 0 && wi[2] <= cw['i'] && fri(dc, ri) &&
                     ri[1] == 1 && ri[3] != 0 && ri[4] == 1 && (ri[5] >> 16) == 0 && fri(dc, r16) && r16[3] == ri[3] && !fri(dc, bad);
            checkv("GetCharWidthInfo, GetFontRealizationInfo", ok, wi[2]);
        }
        {
            HMODULE g = GetModuleHandleA("GDI32.DLL");
            typedef int(WINAPI * TFA)(HDC, int, LPWSTR);
            typedef ULONG(WINAPI * FAS)(HDC);
            TFA tfa = (TFA)GetProcAddress(g, "GetTextFaceAliasW");
            FAS fas = (FAS)GetProcAddress(g, "GetFontAssocStatus");
            HFONT sd = CreateFontA(-12, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "MS Shell Dlg");
            HFONT osd = SelectObject(dc, sd);
            WCHAR al[32] = L"", real[32] = L"", al2[32] = L"";
            int k = tfa ? tfa(dc, 32, al) : 0;
            GetTextFaceW(dc, 32, real);
            HFONT ar = CreateFontA(-12, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Arial");
            SelectObject(dc, ar);
            if (tfa)
                tfa(dc, 32, al2);
            WCHAR now[32] = L"";
            GetTextFaceW(dc, 32, now);
            SelectObject(dc, osd);
            DeleteObject(sd);
            DeleteObject(ar);
            checkv("GetTextFaceAliasW, GetFontAssocStatus",
                   tfa && fas && k > 0 && !wcscmp(al, L"MS Shell Dlg") && wcscmp(real, L"MS Shell Dlg") && !wcscmp(al2, now) && fas(dc) == 0,
                   k);
        }
        gdi_extra(dc);
        metafiles(dc);
        user_extra(main_wnd);
        ddeml();
        spooler();
        HFONT sys = SelectObject(dc, GetStockObject(SYSTEM_FONT));
        check("GetOutlineTextMetrics: none for a raster font", GetOutlineTextMetricsA(dc, 0, NULL) == 0);
        check("GetKerningPairs: none for a raster font", GetKerningPairsA(dc, 0, NULL) == 0);
        check("GetCharABCWidthsI: none for a raster font", !GetCharABCWidthsI(dc, 0, 1, NULL, ai));
        check("GetFontLanguageInfo: nothing for a raster font", GetFontLanguageInfo(dc) == 0);
        check("GetFontData: none for a raster font", GetFontData(dc, 0, 0, NULL, 0) == GDI_ERROR);
        check("GetFontLanguageInfo: GCP_ERROR for a bad DC", GetFontLanguageInfo((HDC)0x1234) == GCP_ERROR);
        DWORD rcb = GetFontUnicodeRanges(dc, &us.g);
        int reuro = 0, rhigh = 1;
        for (DWORD i = 0; rcb && i < us.g.cRanges; i++) {
            WCRANGE w = us.g.ranges[i];
            reuro |= w.wcLow <= 0x20ac && 0x20ac < w.wcLow + w.cGlyphs;
            rhigh &= w.wcLow >= 0x20;
        }
        checkv("GetFontUnicodeRanges: a raster font's code page",
               rcb == 16 + 4 * us.g.cRanges && us.g.flAccel == GS_8BIT_INDICES && us.g.cGlyphsSupported >= 190 &&
                   us.g.cGlyphsSupported <= 224 && reuro && rhigh,
               (long)us.g.cGlyphsSupported);
        HFONT ti = CreateFontA(-40, 0, 0, 0, FW_NORMAL, 1, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Times New Roman");
        SelectObject(dc, ti);
        ABC fa;
        check("GetCharABCWidths: an italic f overhangs",
              GetCharABCWidthsA(dc, 'f', 'f', &fa) && (fa.abcA < 0 || fa.abcC < 0) && fa.abcB > 0);
        r = GetOutlineTextMetricsA(dc, sizeof ob, om);
        checkv("GetOutlineTextMetrics: an italic face slants",
               r && om->otmItalicAngle < 0 && om->otmsCharSlopeRun > 0 && (om->otmfsSelection & 1) &&
                   !strcmp((char *)ob + (UINT_PTR)om->otmpFaceName, "Times New Roman Italic"),
               om->otmItalicAngle);
        SelectObject(dc, sys);
        DeleteObject(ti);
    }

    /* wglUseFontOutlines: each glyph as geometry, the em 1.0 high. */
    GLYPHMETRICSFLOAT gm[2] = {0};
    GLuint obase = glGenLists(2);
    check("wglUseFontOutlinesA: polygons, extruded",
          wglUseFontOutlinesA(dc, 'H', 2, obase, 0.01f, 0.2f, WGL_FONT_POLYGONS, gm) && glIsList(obase + 1));
    checkv("wglUseFontOutlines: the glyphs' metrics",
           gm[0].gmfBlackBoxX > 0.5f && gm[0].gmfBlackBoxX < 0.8f && gm[0].gmfBlackBoxY > 0.6f &&
               gm[0].gmfBlackBoxY < 0.8f && gm[0].gmfptGlyphOrigin.y == gm[0].gmfBlackBoxY &&
               gm[0].gmfCellIncX > gm[0].gmfBlackBoxX && gm[1].gmfCellIncX > 0.2f &&
               gm[1].gmfCellIncX < gm[0].gmfCellIncX,
           (long)(gm[0].gmfCellIncX * 1000));
    glClear(GL_COLOR_BUFFER_BIT);
    glMatrixMode(GL_PROJECTION);
    glPushMatrix();
    glLoadIdentity();
    glOrtho(-0.1, 0.9, -0.1, 0.9, -2, 2);
    glMatrixMode(GL_MODELVIEW);
    glPushMatrix();
    glLoadIdentity();
    glCallList(obase);
    GLfloat mv[16];
    glGetFloatv(GL_MODELVIEW_MATRIX, mv);
    glPopMatrix();
    glMatrixMode(GL_PROJECTION);
    glPopMatrix();
    glMatrixMode(GL_MODELVIEW);
    checkv("wglUseFontOutlines: a list moves on by the advance", mv[12] == gm[0].gmfCellIncX, (long)(mv[12] * 1000));
    {
        static unsigned char img[256 * 256 * 4];
        glReadPixels(0, 0, 256, 256, GL_RGBA, GL_UNSIGNED_BYTE, img);
        int lit = 0;
        for (int i = 0; i < 256 * 256; i++)
            lit += img[4 * i] > 128;
        /* The H's crossbar: the middle of the glyph's box. */
        int cx = (int)((gm[0].gmfptGlyphOrigin.x + gm[0].gmfBlackBoxX / 2 + 0.1f) * 256);
        int cy = (int)((gm[0].gmfBlackBoxY / 2 + 0.1f) * 256);
        int mid = img[4 * (cy * 256 + cx)];
        checkv("wglUseFontOutlines: the H is drawn", lit > 256 * 256 / 10 && lit < 256 * 256 / 2 && mid > 128, lit);
    }
    /* Edge on (turned 90 degrees about y): only the extruded sides show. */
    glClear(GL_COLOR_BUFFER_BIT);
    glMatrixMode(GL_PROJECTION);
    glPushMatrix();
    glLoadIdentity();
    glOrtho(-0.5, 0.5, -0.1, 0.9, -2, 2);
    glMatrixMode(GL_MODELVIEW);
    glPushMatrix();
    glLoadIdentity();
    glRotatef(90, 0, 1, 0);
    glCallList(obase);
    glPopMatrix();
    glMatrixMode(GL_PROJECTION);
    glPopMatrix();
    glMatrixMode(GL_MODELVIEW);
    {
        static unsigned char img[256 * 256 * 4];
        glReadPixels(0, 0, 256, 256, GL_RGBA, GL_UNSIGNED_BYTE, img);
        int lit = 0;
        for (int i = 0; i < 256 * 256; i++)
            lit += img[4 * i] > 128;
        /* About 0.2 wide and 0.69 high: 51 by 177 pixels. */
        checkv("wglUseFontOutlines: the extruded sides", lit > 6000 && lit < 12000, lit);
    }
    /* An O: its counter (the hole) stays empty. */
    GLYPHMETRICSFLOAT go = {0};
    GLuint olist = glGenLists(1);
    wglUseFontOutlinesA(dc, 'O', 1, olist, 0.01f, 0, WGL_FONT_POLYGONS, &go);
    glClear(GL_COLOR_BUFFER_BIT);
    glMatrixMode(GL_PROJECTION);
    glPushMatrix();
    glLoadIdentity();
    glOrtho(-0.1, 0.9, -0.1, 0.9, -2, 2);
    glMatrixMode(GL_MODELVIEW);
    glPushMatrix();
    glLoadIdentity();
    glCallList(olist);
    glPopMatrix();
    glMatrixMode(GL_PROJECTION);
    glPopMatrix();
    glMatrixMode(GL_MODELVIEW);
    {
        unsigned char in_[4], ring[4];
        float y = (go.gmfptGlyphOrigin.y - go.gmfBlackBoxY / 2 + 0.1f) * 256;
        float x = (go.gmfptGlyphOrigin.x + go.gmfBlackBoxX / 2 + 0.1f) * 256;
        float xl = (go.gmfptGlyphOrigin.x + 0.03f + 0.1f) * 256;
        glReadPixels((int)x, (int)y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, in_);
        glReadPixels((int)xl, (int)y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, ring);
        checkv("wglUseFontOutlines: an O's hole", in_[0] < 128 && ring[0] > 128, in_[0] << 8 | ring[0]);
    }
    glDeleteLists(olist, 1);
    GLuint lbase = glGenLists(1);
    check("wglUseFontOutlinesW: lines", wglUseFontOutlinesW(dc, 'O', 1, lbase, 0, 0, WGL_FONT_LINES, NULL) && glIsList(lbase));
    glDeleteLists(lbase, 1);
    glDeleteLists(obase, 2);
    SelectObject(dc, oldfont);

    /* Extensions through wglGetProcAddress. */
    PFNWGLGETEXTENSIONSSTRINGARBPROC getext = (void *)wglGetProcAddress("wglGetExtensionsStringARB");
    const char *wext = getext ? getext(dc) : NULL;
    check("wglGetExtensionsStringARB", wext && strstr(wext, "WGL_ARB_create_context"));
    check("wglGetProcAddress: unknown names", wglGetProcAddress("glNoSuchFunctionRS2") == NULL);
    PFNGLGENBUFFERSPROC genbuffers = (void *)wglGetProcAddress("glGenBuffers");
    PFNGLBINDBUFFERPROC bindbuffer = (void *)wglGetProcAddress("glBindBuffer");
    PFNGLBUFFERDATAPROC bufferdata = (void *)wglGetProcAddress("glBufferData");
    PFNGLGETBUFFERSUBDATAPROC getsub = (void *)wglGetProcAddress("glGetBufferSubData");
    PFNGLMAPBUFFERPROC mapbuffer = (void *)wglGetProcAddress("glMapBuffer");
    PFNGLUNMAPBUFFERPROC unmapbuffer = (void *)wglGetProcAddress("glUnmapBuffer");
    check("wglGetProcAddress: buffer objects", genbuffers && bindbuffer && bufferdata && getsub && mapbuffer && unmapbuffer);
    if (genbuffers && bindbuffer && bufferdata && getsub && mapbuffer && unmapbuffer) {
        GLuint buf = 0;
        genbuffers(1, &buf);
        bindbuffer(GL_ARRAY_BUFFER, buf);
        static const int data[4] = {11, 22, 33, 44};
        bufferdata(GL_ARRAY_BUFFER, sizeof data, data, GL_STATIC_DRAW);
        int back[4] = {0};
        getsub(GL_ARRAY_BUFFER, 4, 8, back);
        check("glBufferData/glGetBufferSubData (GLintptr, GLsizeiptr)", back[0] == 22 && back[1] == 33);
        int *m = mapbuffer(GL_ARRAY_BUFFER, GL_READ_WRITE);
        check("glMapBuffer (a pointer from GL)", m && m[3] == 44);
        if (m)
            m[0] = 99;
        check("glUnmapBuffer", unmapbuffer(GL_ARRAY_BUFFER));
        getsub(GL_ARRAY_BUFFER, 0, 4, back);
        check("glMapBuffer: written through", back[0] == 99);
        bindbuffer(GL_ARRAY_BUFFER, 0);
    }

    /* Shaders: glShaderSource takes an array of pointers. */
    PFNGLCREATESHADERPROC createshader = (void *)wglGetProcAddress("glCreateShader");
    PFNGLSHADERSOURCEPROC shadersource = (void *)wglGetProcAddress("glShaderSource");
    PFNGLCOMPILESHADERPROC compileshader = (void *)wglGetProcAddress("glCompileShader");
    PFNGLGETSHADERIVPROC getshaderiv = (void *)wglGetProcAddress("glGetShaderiv");
    PFNGLCREATEPROGRAMPROC createprogram = (void *)wglGetProcAddress("glCreateProgram");
    PFNGLATTACHSHADERPROC attachshader = (void *)wglGetProcAddress("glAttachShader");
    PFNGLLINKPROGRAMPROC linkprogram = (void *)wglGetProcAddress("glLinkProgram");
    PFNGLGETPROGRAMIVPROC getprogramiv = (void *)wglGetProcAddress("glGetProgramiv");
    PFNGLUSEPROGRAMPROC useprogram = (void *)wglGetProcAddress("glUseProgram");
    PFNGLGETUNIFORMLOCATIONPROC getuniform = (void *)wglGetProcAddress("glGetUniformLocation");
    PFNGLUNIFORM4FPROC uniform4f = (void *)wglGetProcAddress("glUniform4f");
    PFNGLBINDATTRIBLOCATIONPROC bindattrib = (void *)wglGetProcAddress("glBindAttribLocation");
    PFNGLVERTEXATTRIBPOINTERPROC attribptr = (void *)wglGetProcAddress("glVertexAttribPointer");
    PFNGLENABLEVERTEXATTRIBARRAYPROC enableattrib = (void *)wglGetProcAddress("glEnableVertexAttribArray");
    if (createshader && shadersource && compileshader && getshaderiv && createprogram && attachshader && linkprogram &&
        getprogramiv && useprogram && getuniform && uniform4f && bindattrib && attribptr && enableattrib) {
        GLuint vs = createshader(GL_VERTEX_SHADER), fs = createshader(GL_FRAGMENT_SHADER);
        /* The vertex shader in two pieces, with lengths. */
        const char *parts[2] = {vs_src, vs_src + 13};
        GLint lens[2] = {13, -1};
        shadersource(vs, 2, parts, lens);
        shadersource(fs, 1, &fs_src, NULL);
        compileshader(vs);
        compileshader(fs);
        GLint okv = 0, okf = 0, okl = 0;
        getshaderiv(vs, GL_COMPILE_STATUS, &okv);
        getshaderiv(fs, GL_COMPILE_STATUS, &okf);
        check("glShaderSource/glCompileShader", okv && okf);
        GLuint prog = createprogram();
        attachshader(prog, vs);
        attachshader(prog, fs);
        bindattrib(prog, 0, "pos");
        linkprogram(prog);
        getprogramiv(prog, GL_LINK_STATUS, &okl);
        check("glLinkProgram", okl);
        useprogram(prog);
        uniform4f(getuniform(prog, "colour"), 1, 0, 1, 1);
        static const float quad[] = {-1, -1, 1, -1, 1, 1, -1, 1};
        attribptr(0, 2, GL_FLOAT, GL_FALSE, 0, quad);
        enableattrib(0);
        glDrawArrays(GL_TRIANGLE_FAN, 0, 4);
        checkv("a GLSL program draws magenta", pixel(128, 128) == 0xff00ff, pixel(128, 128));
        useprogram(0);
        /* Fixed-function drawing with generic attribute 0 still enabled: it
         * is the vertex, before glVertexPointer's, from the program's
         * memory or a buffer. */
        PFNGLDISABLEVERTEXATTRIBARRAYPROC disableattrib = (void *)wglGetProcAddress("glDisableVertexAttribArray");
        static const float left[] = {-1, -1, 0, -1, 0, 1, -1, 1};
        GLuint vbo = 0;
        genbuffers(1, &vbo);
        bindbuffer(GL_ARRAY_BUFFER, vbo);
        bufferdata(GL_ARRAY_BUFFER, sizeof left, left, GL_STATIC_DRAW);
        glDisable(GL_DEPTH_TEST);
        glMatrixMode(GL_MODELVIEW);
        glPushMatrix();
        glLoadIdentity();
        glEnableClientState(GL_VERTEX_ARRAY);
        static const char *const cases[] = {"both from memory", "attribute 0 from a buffer", "attribute 0 from memory, the other from a buffer",
                                            "attribute 0 disabled again"};
        for (int i = 0; i < 4; i++) {
            bindbuffer(GL_ARRAY_BUFFER, i == 1 ? vbo : 0);
            attribptr(0, 2, GL_FLOAT, GL_FALSE, 0, i == 1 ? NULL : left);
            bindbuffer(GL_ARRAY_BUFFER, i == 2 ? vbo : 0);
            glVertexPointer(2, GL_FLOAT, 0, i == 2 ? NULL : quad);
            if (i == 3)
                disableattrib(0);
            glClearColor(0, 0, 0, 1);
            glClear(GL_COLOR_BUFFER_BIT);
            glColor3f(1, 1, 0);
            glDrawArrays(GL_TRIANGLE_FAN, 0, 4);
            DWORD l = pixel(64, 128), r = pixel(192, 128);
            snprintf(b, sizeof b, "fixed-function drawing with attribute 0 enabled: %s", cases[i]);
            checkv(b, l == 0xffff00 && r == (i == 3 ? 0xffff00 : 0), l ^ r);
        }
        bindbuffer(GL_ARRAY_BUFFER, 0);
        glDisableClientState(GL_VERTEX_ARRAY);
        glPopMatrix();
    } else
        check("wglGetProcAddress: shader calls", 0);

    /* GLU. */
    const GLubyte *es = gluErrorString(GL_INVALID_ENUM);
    check("gluErrorString", es && strlen((const char *)es) > 3);
    glMatrixMode(GL_PROJECTION);
    glLoadIdentity();
    gluPerspective(60.0, 1.0, 0.5, 10.0);
    GLdouble proj[16];
    glGetDoublev(GL_PROJECTION_MATRIX, proj);
    check("gluPerspective (doubles)", proj[0] > 1.7 && proj[0] < 1.74 && proj[11] == -1.0);
    glLoadIdentity();
    GLUtesselator *t = gluNewTess();
    gluTessCallback(t, GLU_TESS_BEGIN, (void (CALLBACK *)(void))tbegin);
    gluTessCallback(t, GLU_TESS_VERTEX, (void (CALLBACK *)(void))tvertex);
    gluTessCallback(t, GLU_TESS_END, (void (CALLBACK *)(void))tend);
    GLdouble v[5][3] = {{0, 0, 0}, {2, 0, 0}, {2, 2, 0}, {1, 1, 0}, {0, 2, 0}};
    gluTessBeginPolygon(t, NULL);
    gluTessBeginContour(t);
    for (int i = 0; i < 5; i++)
        gluTessVertex(t, v[i], v[i]);
    gluTessEndContour(t);
    gluTessEndPolygon(t);
    gluDeleteTess(t);
    snprintf(b, sizeof b, "gluTess: stdcall callbacks (%d begin, %d vertices, %d end)", tess_begin, tess_vertices, tess_end);
    check(b, tess_begin > 0 && tess_vertices >= 5 && tess_end == tess_begin);
    /* Edges that cross: the program makes the vertex there. */
    t = gluNewTess();
    gluTessCallback(t, GLU_TESS_BEGIN, (void (CALLBACK *)(void))tbegin);
    gluTessCallback(t, GLU_TESS_VERTEX, (void (CALLBACK *)(void))glVertex3dv);
    gluTessCallback(t, GLU_TESS_END, (void (CALLBACK *)(void))tend);
    gluTessCallback(t, GLU_TESS_COMBINE, (void (CALLBACK *)(void))tcombine);
    GLdouble bow[4][3] = {{0, 0, 0}, {2, 2, 0}, {2, 0, 0}, {0, 2, 0}};
    gluTessBeginPolygon(t, NULL);
    gluTessBeginContour(t);
    for (int i = 0; i < 4; i++)
        gluTessVertex(t, bow[i], bow[i]);
    gluTessEndContour(t);
    gluTessEndPolygon(t);
    gluDeleteTess(t);
    checkv("gluTess: the combine callback", combines > 0 && combine_ok, combines);
    inner = gluNewQuadric();
    gluQuadricCallback(inner, GLU_ERROR, (void (CALLBACK *)(void))quad_error_nested);
    gluQuadricDrawStyle(inner, 0x7777);
    checkv("gluQuadricCallback: errors, from the callback too", quad_errors == 4, quad_errors);
    gluQuadricCallback(inner, GLU_ERROR, (void (CALLBACK *)(void))quad_error_jumps);
    for (int i = 0; i < 20000; i++)
        jump_out(inner);
    checkv("a callback that jumps out, 20000 times", jumps == 20000 && quad_errors == 20004, jumps);
    gluDeleteQuadric(inner);

    /* A program's arrays, wherever they are. */
    char *mem = high_memory(0x10000);
#ifdef _WIN64
    check("memory above 4 GB", (UINT_PTR)mem >> 32);
#endif
    if (mem) {
        static const float square[] = {-1, -1, 1, -1, 1, 1, -1, 1};
        static const GLubyte order[] = {0, 1, 2, 0, 2, 3};
        memcpy(mem, square, sizeof square);
        memcpy(mem + 256, order, sizeof order);
        glMatrixMode(GL_MODELVIEW);
        glPushMatrix();
        glLoadIdentity();
        glDisable(GL_DEPTH_TEST);
        glEnableClientState(GL_VERTEX_ARRAY);
        glVertexPointer(2, GL_FLOAT, 0, mem);
        void *back = NULL;
        glGetPointerv(GL_VERTEX_ARRAY_POINTER, &back);
        glColor3f(0, 1, 1);
        glDrawElements(GL_TRIANGLES, 6, GL_UNSIGNED_BYTE, mem + 256);
        glDisableClientState(GL_VERTEX_ARRAY);
        glReadPixels(128, 128, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, mem + 512);
        glPopMatrix();
        DWORD px = *(DWORD *)(mem + 512) & 0xffffff;
        checkv("arrays, indices and pixels in the program's memory", back == mem && px == 0xffff00, px);
    }
    GLUquadric *q = gluNewQuadric();
    gluSphere(q, 0.5, 16, 8);
    gluDeleteQuadric(q);
    check("gluSphere", glGetError() == GL_NO_ERROR);

    /* SwapBuffers shows the back buffer. */
    glClearColor(0, 0.5f, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    check("SwapBuffers", SwapBuffers(dc));
    DWORD(WINAPI * swapmany)(UINT, const WGLSWAP *) = (void *)GetProcAddress(GetModuleHandleA("OPENGL32"), "wglSwapMultipleBuffers");
    WGLSWAP sw[2] = {{dc, WGL_SWAP_OVERLAY1}, {dc, WGL_SWAP_MAIN_PLANE}};
    DWORD swapped = swapmany ? swapmany(2, sw) : 0;
    checkv("wglSwapMultipleBuffers", swapped == 2, swapped);

    /* wglShareLists: a texture of one context is the other's. */
    HGLRC shared = wglCreateContext(dc);
    check("wglShareLists", shared && wglShareLists(ctx, shared));
    check("wglMakeCurrent: the sharing context", wglMakeCurrent(dc, shared));
    check("a shared texture", glIsTexture(tex));
    wglMakeCurrent(dc, ctx);

    /* Another thread with its own context while this one keeps its own. */
    thread_dc = dc;
    thread_ctx = wglCreateContext(dc);
    HANDLE th = CreateThread(NULL, 0, thread_main, NULL, 0, NULL);
    WaitForSingleObject(th, 20000);
    check("another thread's context", thread_ok);
    check("this thread's context stays", wglGetCurrentContext() == ctx);
    wglDeleteContext(thread_ctx);

    /* WGL_ARB_pixel_format and WGL_ARB_create_context. */
    PFNWGLCHOOSEPIXELFORMATARBPROC choosearb = (void *)wglGetProcAddress("wglChoosePixelFormatARB");
    PFNWGLGETPIXELFORMATATTRIBIVARBPROC attrib = (void *)wglGetProcAddress("wglGetPixelFormatAttribivARB");
    PFNWGLCREATECONTEXTATTRIBSARBPROC createarb = (void *)wglGetProcAddress("wglCreateContextAttribsARB");
    check("wglGetProcAddress: WGL extensions", choosearb && attrib && createarb);
    if (choosearb && attrib && createarb) {
        const int want[] = {WGL_DRAW_TO_WINDOW_ARB, 1, WGL_SUPPORT_OPENGL_ARB, 1, WGL_DOUBLE_BUFFER_ARB, 1,
                            WGL_PIXEL_TYPE_ARB, WGL_TYPE_RGBA_ARB, WGL_COLOR_BITS_ARB, 24, WGL_DEPTH_BITS_ARB, 24,
                            WGL_STENCIL_BITS_ARB, 8, 0};
        int formats[8];
        UINT nf = 0;
        BOOL ok = choosearb(dc, want, NULL, 8, formats, &nf);
        checkv("wglChoosePixelFormatARB", ok && nf > 0, nf);
        int names[3] = {WGL_DEPTH_BITS_ARB, WGL_STENCIL_BITS_ARB, WGL_DOUBLE_BUFFER_ARB}, vals[3] = {0};
        ok = nf && attrib(dc, formats[0], 0, 3, names, vals);
        check("wglGetPixelFormatAttribivARB", ok && vals[0] >= 24 && vals[1] >= 8 && vals[2] == 1);
        const int attrs[] = {WGL_CONTEXT_MAJOR_VERSION_ARB, 3, WGL_CONTEXT_MINOR_VERSION_ARB, 3,
                             WGL_CONTEXT_PROFILE_MASK_ARB, WGL_CONTEXT_CORE_PROFILE_BIT_ARB,
                             WGL_CONTEXT_FLAGS_ARB, WGL_CONTEXT_DEBUG_BIT_ARB, 0};
        /* virgl on a host with GLSL 1.30 (ANGLE on macOS) has desktop GL
         * 2.1 only: no core context there. */
        const char *ren = (const char *)glGetString(GL_RENDERER);
        int virgl = ren && strncmp(ren, "virgl", 5) == 0;
        HGLRC core = createarb(dc, NULL, attrs);
        if (!core && virgl) {
            check("wglCreateContextAttribsARB: no 3.3 core on virgl (GL 2.1 host)", 1);
        } else {
            check("wglCreateContextAttribsARB: 3.3 core", core && wglMakeCurrent(dc, core));
            GLint major = 0, profile = 0;
            glGetIntegerv(GL_MAJOR_VERSION, &major);
            glGetIntegerv(GL_CONTEXT_PROFILE_MASK, &profile);
            snprintf(b, sizeof b, "a core context: %s", (const char *)glGetString(GL_VERSION));
            check(b, major >= 3 && (profile & GL_CONTEXT_CORE_PROFILE_BIT));
            PFNGLDEBUGMESSAGECALLBACKPROC debugcb = (void *)wglGetProcAddress("glDebugMessageCallback");
            PFNGLDEBUGMESSAGEINSERTPROC debuginsert = (void *)wglGetProcAddress("glDebugMessageInsert");
            if (debugcb && debuginsert) {
                glEnable(GL_DEBUG_OUTPUT);
                glEnable(GL_DEBUG_OUTPUT_SYNCHRONOUS);
                debugcb(debug_cb, (void *)0x1234);
                debuginsert(GL_DEBUG_SOURCE_APPLICATION, GL_DEBUG_TYPE_MARKER, 4321, GL_DEBUG_SEVERITY_NOTIFICATION, -1,
                            "rs2");
                check("glDebugMessageCallback: the program's callback",
                      debug_calls == 1 && debug_id == 4321 && debug_user == (void *)0x1234);
            } else
                check("wglGetProcAddress: KHR_debug", 0);
            wglMakeCurrent(dc, ctx);
            check("wglDeleteContext: the core context", wglDeleteContext(core));
        }
    }

    /* A single-buffered window: drawing shows when flushed. */
    HWND w2 = make_window("GL32 (single-buffered)", 340);
    HDC dc2 = GetDC(w2);
    PIXELFORMATDESCRIPTOR spfd = {sizeof spfd, 1, PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_SUPPORT_GDI,
                                  PFD_TYPE_RGBA, 24};
    int sfmt = ChoosePixelFormat(dc2, &spfd);
    PIXELFORMATDESCRIPTOR sgot;
    DescribePixelFormat(dc2, sfmt, sizeof sgot, &sgot);
    check("ChoosePixelFormat: single-buffered", sfmt > 0 && !(sgot.dwFlags & PFD_DOUBLEBUFFER));
    SetPixelFormat(dc2, sfmt, &spfd);
    HGLRC ctx2 = wglCreateContext(dc2);
    check("wglMakeCurrent: the single-buffered window", ctx2 && wglMakeCurrent(dc2, ctx2));
    glViewport(0, 0, 256, 256);
    glClearColor(1, 0.5f, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    triangle(0, 0, 0.5f);
    glFlush();
    /* 127.5 of 255: NVIDIA's GPUs round it down. */
    checkv("single-buffered drawing", pixel(20, 20) == 0x000080 || pixel(20, 20) == 0x00007f, pixel(20, 20));
    check("wglMakeCurrent(NULL, NULL)", wglMakeCurrent(NULL, NULL) && wglGetCurrentContext() == NULL);
    check("wglDeleteContext", wglDeleteContext(ctx2));

    /* A color index window: index 5 on 3 shown in the default palette's
     * colors (magenta on yellow). */
    HWND w3 = make_window("GL32 (color index)", 380);
    HDC dc3 = GetDC(w3);
    PIXELFORMATDESCRIPTOR ipfd = {sizeof ipfd, 1, PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                                  PFD_TYPE_COLORINDEX, 8};
    int ifmt = ChoosePixelFormat(dc3, &ipfd);
    PIXELFORMATDESCRIPTOR igot = {0};
    DescribePixelFormat(dc3, ifmt, sizeof igot, &igot);
    checkv("ChoosePixelFormat: color index", ifmt > 0 && igot.iPixelType == PFD_TYPE_COLORINDEX && igot.cColorBits == 8,
           ifmt);
    SetPixelFormat(dc3, ifmt, &ipfd);
    HGLRC ctx3 = wglCreateContext(dc3);
    check("wglMakeCurrent: the color index window", ctx3 && wglMakeCurrent(dc3, ctx3));
    GLint index_mode = 0;
    glGetIntegerv(GL_INDEX_MODE, &index_mode);
    glViewport(0, 0, 256, 256);
    glClearIndex(3);
    glClear(GL_COLOR_BUFFER_BIT);
    glIndexi(5);
    glBegin(GL_TRIANGLES);
    glVertex2f(-0.8f, -0.8f);
    glVertex2f(0.8f, -0.8f);
    glVertex2f(0, 0.8f);
    glEnd();
    unsigned char in = 0, out_ = 0;
    glReadPixels(128, 100, 1, 1, GL_COLOR_INDEX, GL_UNSIGNED_BYTE, &in);
    glReadPixels(2, 250, 1, 1, GL_COLOR_INDEX, GL_UNSIGNED_BYTE, &out_);
    if (mem) {
        mem[0] = mem[4] = 0;
        glReadPixels(128, 100, 1, 1, GL_COLOR_INDEX, GL_UNSIGNED_BYTE, mem);
        glGetIntegerv(GL_CURRENT_INDEX, (GLint *)(mem + 4));
        checkv("color index: results in the program's memory", mem[0] == 5 && mem[4] == 5, mem[0] << 8 | mem[4]);
    }
    checkv("color index drawing", index_mode == 1 && in == 5 && out_ == 3, in << 8 | out_);
    check("SwapBuffers: color index", SwapBuffers(dc3));
    COLORREF shown = GetPixel(dc3, 128, 256 - 100), bg = GetPixel(dc3, 2, 256 - 250);
    checkv("color index: the window shows the palette's colors", shown == RGB(255, 0, 255) && bg == RGB(255, 255, 0),
           (long)shown);
    /* With a logical palette selected into the DC: its colors. */
    struct {
        WORD version, n;
        PALETTEENTRY e[8];
    } lp = {0x300, 8};
    lp.e[3] = (PALETTEENTRY){0, 128, 255, 0};
    lp.e[5] = (PALETTEENTRY){200, 100, 0, 0};
    HPALETTE hpal = CreatePalette((LOGPALETTE *)&lp);
    HPALETTE old_pal = SelectPalette(dc3, hpal, FALSE);
    RealizePalette(dc3);
    glClear(GL_COLOR_BUFFER_BIT);
    glBegin(GL_TRIANGLES);
    glVertex2f(-0.8f, -0.8f);
    glVertex2f(0.8f, -0.8f);
    glVertex2f(0, 0.8f);
    glEnd();
    SwapBuffers(dc3);
    shown = GetPixel(dc3, 128, 256 - 100), bg = GetPixel(dc3, 2, 256 - 250);
    checkv("color index: the window shows the DC's palette", shown == RGB(200, 100, 0) && bg == RGB(0, 128, 255),
           (long)shown);
    SelectPalette(dc3, old_pal, FALSE);
    DeleteObject(hpal);
    wglMakeCurrent(NULL, NULL);
    check("wglDeleteContext: color index", wglDeleteContext(ctx3));
    ReleaseDC(w3, dc3);
    DestroyWindow(w3);

    snprintf(b, sizeof b, "gl32 done: %d failure(s) in %d checks", failures, checks);
    out(b);

    if (cmd && strstr(cmd, "WAIT")) {
        DestroyWindow(w2);
        wglMakeCurrent(dc, ctx);
        glMatrixMode(GL_PROJECTION);
        glLoadIdentity();
        glMatrixMode(GL_MODELVIEW);
        float angle = 0;
        MSG msg;

        for (;;) {
            while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
                if (msg.message == WM_QUIT)
                    goto quit;
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
            RECT rc;
            GetClientRect(w, &rc);
            glViewport(0, 0, rc.right, rc.bottom);
            glClearColor(0.1f, 0.1f, 0.2f, 1);
            glClear(GL_COLOR_BUFFER_BIT);
            glLoadIdentity();
            glRotatef(angle, 0, 0, 1);
            glBegin(GL_TRIANGLES);
            glColor3f(1, 0, 0), glVertex2f(0, 0.8f);
            glColor3f(0, 1, 0), glVertex2f(-0.7f, -0.6f);
            glColor3f(0, 0, 1), glVertex2f(0.7f, -0.6f);
            glEnd();
            glLoadIdentity();
            glColor3f(1, 1, 0.6f);
            glRasterPos2f(-0.9f, -0.9f);
            glListBase(fbase - 32);
            glCallLists(14, GL_UNSIGNED_BYTE, "OpenGL on rs2!");
            SwapBuffers(dc);
            angle += 2;
            Sleep(20);
        }
    }
quit:
    wglMakeCurrent(NULL, NULL);
    wglDeleteContext(ctx);
    wglDeleteContext(shared);
    return failures;
}
