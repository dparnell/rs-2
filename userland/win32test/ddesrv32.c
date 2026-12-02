/* DDESRV32: a Win32 DDE server written with DDEML. Service "RS2DDE",
 * topic "Clock" (the names WIN16's DDESRV16 serves), items "Time" (the
 * time, advised every second), "Counter" (advised when it changes) and
 * "Text" (any text poked to it); execute "[inc]" adds one to the
 * counter, "[set n]" sets it, "[quit]" ends the server, "[block]" has
 * the next request's callback answer CBR_BLOCK (enabled again half a
 * second later). Its window lists what clients did. With DDECLI32
 * (another process) a test of rs2's DDE between Win32 processes
 * (docs/WIN32.md); DDECLI16 talks to it too.
 */

#include <windows.h>
#include <ddeml.h>
#include <stdlib.h>
#include <string.h>

static HWND hMain;
static DWORD inst;
static HSZ hszService, hszTopic, hszTime, hszCounter, hszText;
static long counter;
/* "[block]": the next request's callback answers CBR_BLOCK, and the
 * callbacks are enabled again half a second later. */
static int block_next;
static char text[128] = "(nothing yet)";
static char log_[12][80];
static int nlog;

static void note(const char *s)
{
    int i;
    if (nlog == 12) {
        for (i = 1; i < 12; i++)
            lstrcpyA(log_[i - 1], log_[i]);
        nlog = 11;
    }
    lstrcpynA(log_[nlog++], s, 80);
    if (hMain)
        InvalidateRect(hMain, NULL, TRUE);
}

/* The data of an item, as text (CF_TEXT). */
static HDDEDATA item_data(HSZ item)
{
    char t[140];
    if (DdeCmpStringHandles(item, hszTime) == 0) {
        SYSTEMTIME st;
        GetLocalTime(&st);
        wsprintfA(t, "%02d:%02d:%02d", st.wHour, st.wMinute, st.wSecond);
    } else if (DdeCmpStringHandles(item, hszCounter) == 0)
        wsprintfA(t, "%ld", counter);
    else if (DdeCmpStringHandles(item, hszText) == 0)
        lstrcpyA(t, text);
    else
        return 0;
    return DdeCreateDataHandle(inst, (BYTE *)t, lstrlenA(t) + 1, 0, item, CF_TEXT, 0);
}

static HDDEDATA CALLBACK DdeCallback(UINT type, UINT fmt, HCONV conv, HSZ hsz1, HSZ hsz2,
                                     HDDEDATA data, ULONG_PTR d1, ULONG_PTR d2)
{
    char t[200], item[40];
    switch (type) {
    case XTYP_CONNECT:
        /* hsz1 is the topic. */
        return (HDDEDATA)(DdeCmpStringHandles(hsz1, hszTopic) == 0);
    case XTYP_CONNECT_CONFIRM:
        note("client connected");
        return 0;
    case XTYP_DISCONNECT:
        note("client disconnected");
        return 0;
    case XTYP_REQUEST:
    case XTYP_ADVREQ:
        if (fmt != CF_TEXT)
            return 0;
        if (type == XTYP_REQUEST && block_next) {
            block_next = 0;
            note("request held (CBR_BLOCK)");
            SetTimer(hMain, 2, 500, NULL);
            return CBR_BLOCK;
        }
        DdeQueryStringA(inst, hsz2, item, sizeof item, CP_WINANSI);
        if (type == XTYP_REQUEST) {
            wsprintfA(t, "request %s", item);
            note(t);
        }
        return item_data(hsz2);
    case XTYP_POKE:
        if (DdeCmpStringHandles(hsz2, hszText) != 0 || fmt != CF_TEXT)
            return DDE_FNOTPROCESSED;
        DdeGetData(data, (BYTE *)text, sizeof text - 1, 0);
        text[sizeof text - 1] = 0;
        wsprintfA(t, "poke Text: %s", text);
        note(t);
        DdePostAdvise(inst, hszTopic, hszText);
        return (HDDEDATA)DDE_FACK;
    case XTYP_EXECUTE: {
        char cmd[80];
        DdeGetData(data, (BYTE *)cmd, sizeof cmd - 1, 0);
        cmd[sizeof cmd - 1] = 0;
        wsprintfA(t, "execute %s", cmd);
        note(t);
        if (lstrcmpiA(cmd, "[inc]") == 0)
            counter++;
        else if (lstrcmpiA(cmd, "[block]") == 0)
            block_next = 1;
        else if (_strnicmp(cmd, "[set ", 5) == 0)
            counter = atol(cmd + 5);
        else if (lstrcmpiA(cmd, "[quit]") == 0)
            PostMessageA(hMain, WM_CLOSE, 0, 0);
        else
            return DDE_FNOTPROCESSED;
        DdePostAdvise(inst, hszTopic, hszCounter);
        return (HDDEDATA)DDE_FACK;
    }
    case XTYP_ADVSTART:
        DdeQueryStringA(inst, hsz2, item, sizeof item, CP_WINANSI);
        wsprintfA(t, "advise %s", item);
        note(t);
        return (HDDEDATA)(fmt == CF_TEXT && (DdeCmpStringHandles(hsz2, hszTime) == 0 ||
                          DdeCmpStringHandles(hsz2, hszCounter) == 0 || DdeCmpStringHandles(hsz2, hszText) == 0));
    case XTYP_ADVSTOP:
        DdeQueryStringA(inst, hsz2, item, sizeof item, CP_WINANSI);
        wsprintfA(t, "unadvise %s", item);
        note(t);
        return 0;
    }
    return 0;
}

static LRESULT CALLBACK SrvWndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp)
{
    switch (msg) {
    case WM_TIMER:
        if (wp == 2) {
            KillTimer(hwnd, 2);
            note("callbacks enabled");
            DdeEnableCallback(inst, 0, EC_ENABLEALL);
            return 0;
        }
        DdePostAdvise(inst, hszTopic, hszTime);
        return 0;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(hwnd, &ps);
        char t[200];
        int i;
        TEXTMETRICA tm;
        GetTextMetricsA(dc, &tm);
        wsprintfA(t, "DDE server RS2DDE|Clock (Win32): counter %ld, text \"%s\"", counter, text);
        TextOutA(dc, 8, 6, t, lstrlenA(t));
        for (i = 0; i < nlog; i++)
            TextOutA(dc, 8, 10 + (i + 1) * tm.tmHeight, log_[i], lstrlenA(log_[i]));
        EndPaint(hwnd, &ps);
        return 0;
    }
    case WM_DESTROY:
        KillTimer(hwnd, 1);
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(hwnd, msg, wp, lp);
}

int WINAPI WinMain(HINSTANCE hInst, HINSTANCE hPrev, LPSTR cmd, int show)
{
    WNDCLASSA wc;
    MSG msg;

    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = SrvWndProc;
    wc.hInstance = hInst;
    wc.hCursor = LoadCursorA(NULL, (LPCSTR)IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = "DdeSrv32";
    RegisterClassA(&wc);
    hMain = CreateWindowA("DdeSrv32", "DDE Server (Win32 DDEML)", WS_OVERLAPPEDWINDOW,
                          20, 260, 520, 230, NULL, NULL, hInst, NULL);
    if (DdeInitializeA(&inst, DdeCallback, APPCLASS_STANDARD | CBF_SKIP_REGISTRATIONS | CBF_SKIP_UNREGISTRATIONS, 0)) {
        MessageBoxA(NULL, "DdeInitialize failed", "DDESRV32", MB_OK);
        return 1;
    }
    hszService = DdeCreateStringHandleA(inst, "RS2DDE", CP_WINANSI);
    hszTopic = DdeCreateStringHandleA(inst, "Clock", CP_WINANSI);
    hszTime = DdeCreateStringHandleA(inst, "Time", CP_WINANSI);
    hszCounter = DdeCreateStringHandleA(inst, "Counter", CP_WINANSI);
    hszText = DdeCreateStringHandleA(inst, "Text", CP_WINANSI);
    DdeNameService(inst, hszService, 0, DNS_REGISTER);
    note("serving RS2DDE|Clock");
    SetTimer(hMain, 1, 1000, NULL);
    ShowWindow(hMain, show);
    UpdateWindow(hMain);
    while (GetMessageA(&msg, NULL, 0, 0)) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    DdeNameService(inst, hszService, 0, DNS_UNREGISTER);
    DdeFreeStringHandle(inst, hszService);
    DdeFreeStringHandle(inst, hszTopic);
    DdeFreeStringHandle(inst, hszTime);
    DdeFreeStringHandle(inst, hszCounter);
    DdeFreeStringHandle(inst, hszText);
    DdeUninitialize(inst);
    return (int)msg.wParam;
}
