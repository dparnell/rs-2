/* FRAME32: windows that draw their own title bar (docs/WIN32.md,
 * "Windows without a frame"). As winit, Electron and others do it: the
 * caption's styles stay and WM_NCCALCSIZE leaves the whole window to the
 * client, WM_NCHITTEST says where the title bar and the borders are, or
 * the program sends WM_NCLBUTTONDOWN itself. Results go to the debugger
 * output, then "frame32 done: N failure(s) in M checks".
 *
 * FRAME32 MOUSE then waits for the mouse (tools/scripts/frametest.py):
 * a drag of the title bar, of the right border, a double click on the
 * title bar, a drag begun with WM_NCLBUTTONDOWN from the client, the
 * limits of WM_GETMINMAXINFO, WM_SIZING and WM_MOVING, and the same with
 * a standard frame.
 *
 *     i686-w64-mingw32-gcc -O1 -mwindows -o FRAME32.EXE frame32.c
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int failures, checks;
static HINSTANCE inst;

static void check(const char *what, int ok, long a, long b)
{
    char s[300];
    checks++;
    if (!ok)
        failures++;
    snprintf(s, sizeof s, "frame32 %s: %s (%ld, %ld)", ok ? "ok" : "FAILED", what, a, b);
    OutputDebugStringA(s);
}

static void pump(int ms)
{
    DWORD t = GetTickCount();
    MSG m;
    while (GetTickCount() - t < (DWORD)ms) {
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&m);
            DispatchMessageA(&m);
        }
        Sleep(5);
    }
}

static int bare = 1, created, early_size, first_wp = -1, asked, entered, left_, ncdown, ncmove, sizes, ups;
static LPARAM nc_at;
static int limits, snap, hold, movings, sizings, sizing_side, posed, limits_asked;

static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    switch (m) {
    case WM_CREATE:
        created = 1;
        break;
    case WM_SIZE:
        sizes++;
        if (!created)
            early_size++;
        break;
    case WM_NCCALCSIZE:
        asked++;
        if (first_wp < 0)
            first_wp = (int)wp;
        if (bare && wp)
            return 0; /* all of it is the client's */
        break;
    case WM_NCHITTEST: {
        POINT p = { (short)LOWORD(lp), (short)HIWORD(lp) };
        RECT r;
        if (!bare)
            break;
        GetClientRect(h, &r);
        ScreenToClient(h, &p);
        if (p.x >= r.right - 6)
            return HTRIGHT;
        if (p.y < 30)
            return HTCAPTION;
        return HTCLIENT;
    }
    case WM_NCLBUTTONDOWN:
        ncdown = (int)wp;
        nc_at = lp;
        break;
    case WM_NCMOUSEMOVE:
        ncmove++;
        break;
    case WM_LBUTTONDOWN:
        /* winit's drag_window */
        ReleaseCapture();
        PostMessageA(h, WM_NCLBUTTONDOWN, HTCAPTION, 0);
        return 0;
    case WM_LBUTTONUP:
        ups++;
        return 0;
    case WM_GETMINMAXINFO:
        if (limits) {
            MINMAXINFO *i = (MINMAXINFO *)lp;
            limits_asked++;
            i->ptMinTrackSize.x = 300;
            i->ptMinTrackSize.y = 200;
            i->ptMaxTrackSize.x = 600;
            i->ptMaxTrackSize.y = 500;
            return 0;
        }
        break;
    case WM_SIZING: {
        RECT *r = (RECT *)lp;
        sizings++;
        sizing_side = (int)wp;
        if (snap)
            r->right = r->left + (r->right - r->left) / 50 * 50;
        return TRUE;
    }
    case WM_MOVING: {
        RECT *r = (RECT *)lp;
        movings++;
        if (hold && r->top < 150)
            OffsetRect(r, 0, 150 - r->top);
        return TRUE;
    }
    case WM_WINDOWPOSCHANGED:
        posed++;
        break;
    case WM_ENTERSIZEMOVE:
        entered++;
        break;
    case WM_EXITSIZEMOVE:
        left_++;
        break;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(h, &ps);
        HBRUSH b = CreateSolidBrush(RGB(200, 60, 0)), c = CreateSolidBrush(RGB(0, 160, 90));
        RECT r, t;
        GetClientRect(h, &r);
        FillRect(dc, &r, c);
        t = r;
        t.bottom = 30;
        FillRect(dc, &t, b);
        DeleteObject(b);
        DeleteObject(c);
        EndPaint(h, &ps);
        return 0;
    }
    }
    return DefWindowProcA(h, m, wp, lp);
}

/* The client area's insets in the window: left, top, right, bottom. */
static void insets(HWND h, int *i)
{
    RECT w, c;
    POINT p = { 0, 0 };
    GetWindowRect(h, &w);
    GetClientRect(h, &c);
    ClientToScreen(h, &p);
    i[0] = p.x - w.left;
    i[1] = p.y - w.top;
    i[2] = w.right - p.x - c.right;
    i[3] = w.bottom - p.y - c.bottom;
}

static int is(HWND h, int l, int t, int r, int b)
{
    int i[4];
    insets(h, i);
    return i[0] == l && i[1] == t && i[2] == r && i[3] == b;
}

static void changed(HWND h)
{
    SetWindowPos(h, 0, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
}

/* As on Windows, the standard frame is what AdjustWindowRect says. */
static int standard(HWND h)
{
    RECT r = { 0, 0, 0, 0 };
    AdjustWindowRectEx(&r, GetWindowLongA(h, GWL_STYLE), FALSE, GetWindowLongA(h, GWL_EXSTYLE));
    return is(h, -r.left, -r.top, r.right, r.bottom);
}

static LONG at(HWND h, int side)
{
    int i[4];
    insets(h, i);
    return i[side];
}

static HWND make(DWORD style)
{
    HWND h;
    created = early_size = asked = 0;
    first_wp = -1;
    h = CreateWindowExA(0, "Frame32", "A frame of its own", style, 200, 150, 400, 300, NULL, NULL, inst, NULL);
    ShowWindow(h, SW_SHOW);
    pump(100);
    return h;
}

static void style_checks(void)
{
    HWND h;
    RECT r;
    int n;
    HDC dc;
    bare = 1;
    h = make(WS_OVERLAPPEDWINDOW);
    check("the first WM_NCCALCSIZE has a RECT", first_wp == 0, first_wp, asked);
    check("no WM_SIZE before WM_CREATE", early_size == 0, early_size, 0);
    changed(h);
    check("WM_NCCALCSIZE 0: the client is the window", is(h, 0, 0, 0, 0), at(h, 0), at(h, 1));
    pump(200);
    dc = GetDC(NULL);
    check("the title bar's place shows the client", GetPixel(dc, 400, 160) == RGB(200, 60, 0) && GetPixel(dc, 202, 300) == RGB(0, 160, 90), GetPixel(dc, 400, 160), GetPixel(dc, 202, 300));
    ReleaseDC(NULL, dc);
    n = sizes;
    MoveWindow(h, 200, 150, 420, 320, TRUE);
    check("resized: still the whole window", is(h, 0, 0, 0, 0) && sizes > n, at(h, 1), sizes - n);
    MoveWindow(h, 200, 150, 400, 300, TRUE);
    bare = 0;
    changed(h);
    check("decorations back: the standard frame", standard(h), at(h, 0), at(h, 1));
    check("DefWindowProc WM_NCHITTEST: title bar", SendMessageA(h, WM_NCHITTEST, 0, MAKELPARAM(400, 165)) == HTCAPTION, SendMessageA(h, WM_NCHITTEST, 0, MAKELPARAM(400, 165)), 0);
    check("DefWindowProc WM_NCHITTEST: corner, border", SendMessageA(h, WM_NCHITTEST, 0, MAKELPARAM(200, 150)) == HTTOPLEFT && SendMessageA(h, WM_NCHITTEST, 0, MAKELPARAM(599, 300)) == HTRIGHT, SendMessageA(h, WM_NCHITTEST, 0, MAKELPARAM(200, 150)), SendMessageA(h, WM_NCHITTEST, 0, MAKELPARAM(599, 300)));
    check("DefWindowProc WM_NCHITTEST: client", SendMessageA(h, WM_NCHITTEST, 0, MAKELPARAM(400, 300)) == HTCLIENT, 0, 0);
    /* Styles taken away and given back (full screen, resizable). */
    SetWindowLongA(h, GWL_STYLE, WS_POPUP | WS_VISIBLE);
    changed(h);
    check("WS_POPUP: no frame", is(h, 0, 0, 0, 0), at(h, 0), at(h, 1));
    GetWindowRect(h, &r);
    check("WS_POPUP: the window stays in its place", r.left == 200 && r.top == 150 && r.right == 600 && r.bottom == 450, r.left, r.top);
    SetWindowLongA(h, GWL_STYLE, (WS_OVERLAPPEDWINDOW & ~(WS_THICKFRAME | WS_MAXIMIZEBOX)) | WS_VISIBLE);
    changed(h);
    check("not resizable: the thinner frame", standard(h), at(h, 0), at(h, 1));
    SetWindowLongA(h, GWL_STYLE, WS_OVERLAPPEDWINDOW | WS_VISIBLE);
    changed(h);
    check("WS_OVERLAPPEDWINDOW again: the standard frame", standard(h), at(h, 0), at(h, 1));
    DestroyWindow(h);
    /* Made without a frame, then given one. */
    h = make(WS_POPUP);
    check("made WS_POPUP: no frame", is(h, 0, 0, 0, 0), at(h, 0), at(h, 1));
    SetWindowLongA(h, GWL_STYLE, WS_OVERLAPPEDWINDOW | WS_VISIBLE);
    changed(h);
    pump(100);
    check("a WS_POPUP window given a frame", standard(h) && IsWindowVisible(h), at(h, 0), at(h, 1));
    GetWindowRect(h, &r);
    check("in its place", r.left == 200 && r.top == 150 && r.right == 600 && r.bottom == 450, r.left, r.top);
    {
        char t[40] = "";
        GetWindowTextA(h, t, sizeof t);
        check("with its title", strcmp(t, "A frame of its own") == 0, 0, 0);
    }
    SendMessageA(h, WM_SYSCOMMAND, SC_CLOSE, 0);
    pump(50);
    check("and it closes", !IsWindow(h), 0, 0);
    /* A thin border. */
    h = make(WS_OVERLAPPED | WS_CAPTION);
    check("WS_CAPTION: the standard frame", standard(h), at(h, 0), at(h, 1));
    DestroyWindow(h);
}

static void ready(const char *what)
{
    char s[80];
    snprintf(s, sizeof s, "frame32 ready: %s", what);
    OutputDebugStringA(s);
}

static void wait_for(int *n, int more)
{
    int was = *n, i;
    for (i = 0; i < 150 && *n < was + more; i++)
        pump(100);
    pump(300);
}

static void mouse_checks(void)
{
    HWND h;
    RECT r;
    bare = 1;
    h = make(WS_OVERLAPPEDWINDOW);
    changed(h);
    SetForegroundWindow(h);
    pump(300);
    /* From 300,165 to 380,215. */
    ready("title");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("dragged by its own title bar", r.left == 280 && r.top == 200 && r.right == 680 && r.bottom == 500, r.left, r.top);
    check("WM_NCLBUTTONDOWN: HTCAPTION, the screen's point", ncdown == HTCAPTION && nc_at == MAKELPARAM(300, 165), ncdown, (long)nc_at);
    check("WM_NCMOUSEMOVE", ncmove > 0, ncmove, 0);
    check("WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE", entered == 1 && left_ == 1, entered, left_);
    check("the button is up", GetKeyState(VK_LBUTTON) >= 0 && GetCapture() == NULL, GetKeyState(VK_LBUTTON), 0);
    /* From 677,400 to 737,400. */
    ready("border");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("sized by its own border", r.left == 280 && r.top == 200 && r.right == 740 && r.bottom == 500, r.right, r.bottom);
    check("still the whole window", is(h, 0, 0, 0, 0), at(h, 0), at(h, 1));
    /* From 400,400 (the client) to 380,380. */
    ready("client");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("dragged with WM_NCLBUTTONDOWN from the client", r.left == 260 && r.top == 180 && r.right == 720, r.left, r.top);
    check("no WM_LBUTTONUP, as on Windows", ups == 0, ups, 0);
    check("WM_MOVING", movings > 0 && sizings > 0, movings, sizings);
    limits = 1;
    /* From 717,380 to 400,380. */
    ready("small");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("WM_GETMINMAXINFO: no smaller", limits_asked > 0 && r.left == 260 && r.right == 560, r.left, r.right);
    /* From 557,380 to 1000,380. */
    ready("large");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("WM_GETMINMAXINFO: no bigger", r.left == 260 && r.right == 860, r.left, r.right);
    snap = 1;
    posed = 0;
    /* From 857,380 to 790,380. */
    ready("snap");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("WM_SIZING changes the size", r.left == 260 && r.right == 760 && sizing_side == WMSZ_RIGHT, r.right, sizing_side);
    check("WM_WINDOWPOSCHANGED while sizing", posed > 0, posed, 0);
    snap = 0;
    hold = 1;
    /* From 400,190 to 420,100. */
    ready("hold");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("WM_MOVING changes the place", r.left == 280 && r.top == 150 && r.right == 780 && r.bottom == 450, r.left, r.top);
    hold = 0;
    /* Without full window drag: an outline, the window at the end. */
    SystemParametersInfoA(SPI_SETDRAGFULLWINDOWS, FALSE, NULL, 0);
    posed = movings = 0;
    /* From 400,160 to 420,180. */
    ready("outline");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    SystemParametersInfoA(SPI_SETDRAGFULLWINDOWS, TRUE, NULL, 0);
    check("an outline, then the window", r.left == 300 && r.top == 170 && posed == 1 && movings > 1, r.left, posed);
    limits = 0;
    /* A double click at 400,190, twice. */
    ready("double");
    wait_for(&sizes, 1);
    check("a double click maximizes", IsZoomed(h), 0, 0);
    ready("again");
    {
        int i;
        for (i = 0; i < 150 && IsZoomed(h); i++)
            pump(100);
    }
    GetWindowRect(h, &r);
    check("and restores", !IsZoomed(h) && r.left == 300 && r.right == 800, r.left, r.right);
    DestroyWindow(h);
    /* PM's own title bar and border. */
    bare = 0;
    limits = 1;
    movings = sizings = entered = left_ = 0;
    h = make(WS_OVERLAPPEDWINDOW);
    SetForegroundWindow(h);
    pump(300);
    /* From 400,165 to 440,205. */
    ready("title2");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("a standard frame: moved", r.left == 240 && r.top == 190 && r.right == 640 && r.bottom == 490, r.left, r.top);
    check("a standard frame: WM_MOVING", movings > 0 && entered == 1 && left_ == 1, movings, entered);
    /* From 638,488 to 500,350. */
    ready("corner");
    wait_for(&left_, 1);
    GetWindowRect(h, &r);
    check("a standard frame: no smaller than the limits", r.left == 240 && r.top == 190 && r.right == 540 && r.bottom == 390, r.right, r.bottom);
    check("a standard frame: WM_SIZING, the corner", sizings > 0 && sizing_side == WMSZ_BOTTOMRIGHT, sizings, sizing_side);
    /* The keyboard: SC_SIZE, the right edge and three steps in; SC_MOVE
     * and Esc. */
    entered = left_ = 0;
    ready("sizekeys");
    SendMessageA(h, WM_SYSCOMMAND, SC_SIZE, 0);
    GetWindowRect(h, &r);
    check("SC_SIZE with the keys: up to the limit", r.left == 240 && r.right == 564 && r.bottom == 390 && entered == 1 && left_ == 1, r.right, entered);
    ready("movekeys");
    SendMessageA(h, WM_SYSCOMMAND, SC_MOVE, 0);
    GetWindowRect(h, &r);
    check("SC_MOVE with the keys, Esc", r.left == 240 && r.right == 564 && left_ == 2, r.left, left_);
    DestroyWindow(h);
}

int WINAPI WinMain(HINSTANCE hi, HINSTANCE prev, LPSTR cmd, int show)
{
    WNDCLASSA wc;
    char b[100];
    (void)prev;
    (void)show;
    inst = hi;
    memset(&wc, 0, sizeof wc);
    wc.style = CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS;
    wc.lpfnWndProc = proc;
    wc.hInstance = hi;
    wc.hCursor = LoadCursorA(NULL, IDC_ARROW);
    wc.lpszClassName = "Frame32";
    RegisterClassA(&wc);
    style_checks();
    if (strstr(cmd, "MOUSE") || strstr(cmd, "mouse"))
        mouse_checks();
    snprintf(b, sizeof b, "frame32 done: %d failure(s) in %d checks", failures, checks);
    OutputDebugStringA(b);
    return failures;
}
