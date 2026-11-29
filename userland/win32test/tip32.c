/* TIP32: tooltips to look at (docs/WIN32.md, COMCTL32): a button that
 * is a tool (TTF_IDISHWND | TTF_SUBCLASS), a rectangle of the window
 * whose text is asked for (LPSTR_TEXTCALLBACK, relayed with
 * TTM_RELAYEVENT), and a toolbar with TBSTYLE_TOOLTIPS whose tips come
 * from TBN_GETINFOTIP or the parent's TTN_GETDISPINFO. A label shows
 * what the tooltips said. Below, toolbars with every one of COMCTL32's
 * standard images (TB_LOADIMAGES): the standard, view and history sets
 * small, and the standard set large. Built with MinGW-w64 (build.sh).
 */
#include <windows.h>
#include <commctrl.h>
#include <stdio.h>

static HWND tip, label, tb;
static int asked;

/* A toolbar at y of `n` buttons, images first..first+n-1. */
static HWND image_bar(HWND parent, HINSTANCE hi, int y, int id, int n, int big)
{
    HWND t = CreateWindowExA(0, TOOLBARCLASSNAMEA, "", WS_CHILD | WS_VISIBLE | TBSTYLE_FLAT | TBSTYLE_WRAPABLE | CCS_NOPARENTALIGN | CCS_NORESIZE | CCS_NODIVIDER,
                             0, y, 780, big ? 70 : 50, parent, (HMENU)(INT_PTR)(100 + y), hi, NULL);
    TBBUTTON b[40];
    int i;
    SendMessageA(t, TB_BUTTONSTRUCTSIZE, sizeof(TBBUTTON), 0);
    if (big) {
        SendMessageA(t, TB_LOADIMAGES, IDB_STD_LARGE_COLOR, (LPARAM)HINST_COMMCTRL);
    } else {
        SendMessageA(t, TB_LOADIMAGES, IDB_STD_SMALL_COLOR, (LPARAM)HINST_COMMCTRL);
        SendMessageA(t, TB_LOADIMAGES, IDB_VIEW_SMALL_COLOR, (LPARAM)HINST_COMMCTRL);
        SendMessageA(t, TB_LOADIMAGES, IDB_HIST_SMALL_COLOR, (LPARAM)HINST_COMMCTRL);
    }
    for (i = 0; i < n; i++) {
        TBBUTTON z = { i, 1000 + i, TBSTATE_ENABLED, BTNS_BUTTON, { 0 }, 0, 0 };
        b[i] = z;
    }
    SendMessageA(t, TB_ADDBUTTONSA, n, (LPARAM)b);
    (void)id;
    return t;
}

static void say(const char *s)
{
    SetWindowTextA(label, s);
    OutputDebugStringA(s);
}

static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    switch (m) {
    case WM_MOUSEMOVE:
    case WM_LBUTTONDOWN:
    case WM_LBUTTONUP: {
        MSG msg = { h, m, w, l };
        SendMessageA(tip, TTM_RELAYEVENT, 0, (LPARAM)&msg);
        break;
    }
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(h, &ps);
        RECT r = { 20, 120, 220, 180 };
        FillRect(dc, &r, GetSysColorBrush(COLOR_HIGHLIGHT));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, RGB(255, 255, 255));
        DrawTextA(dc, "rest the pointer here", -1, &r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        EndPaint(h, &ps);
        return 0;
    }
    case WM_NOTIFY: {
        NMHDR *n = (NMHDR *)l;
        char b[96];
        if (n->code == TTN_GETDISPINFOA) {
            NMTTDISPINFOA *d = (NMTTDISPINFOA *)l;
            if (n->hwndFrom == tip) {
                snprintf(d->szText, sizeof d->szText, "Asked %d time(s) for this text", ++asked);
            } else {
                /* The toolbar's second button: the parent's answer. */
                if (n->idFrom == 102)
                    d->lpszText = "Second, from TTN_GETDISPINFO";
            }
            return 0;
        }
        if (n->code == TBN_GETINFOTIPA) {
            NMTBGETINFOTIPA *g = (NMTBGETINFOTIPA *)l;
            if (g->iItem == 101)
                lstrcpynA(g->pszText, "First, from TBN_GETINFOTIP", g->cchTextMax);
            return 0;
        }
        if (n->code == TTN_SHOW) {
            snprintf(b, sizeof b, "TTN_SHOW for tool %u", (unsigned)n->idFrom);
            say(b);
        } else if (n->code == TTN_POP) {
            snprintf(b, sizeof b, "TTN_POP for tool %u", (unsigned)n->idFrom);
            say(b);
        }
        return 0;
    }
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(h, m, w, l);
}

int WINAPI WinMain(HINSTANCE hi, HINSTANCE prev, LPSTR cmd, int show)
{
    WNDCLASSA wc = { 0 };
    HWND main, btn;
    TOOLINFOA ti = { sizeof ti };
    TBBUTTON bb[3] = {
        { STD_FILENEW, 101, TBSTATE_ENABLED, BTNS_BUTTON, { 0 }, 0, 0 },
        { STD_FILEOPEN, 102, TBSTATE_ENABLED, BTNS_BUTTON, { 0 }, 0, 0 },
        { STD_FILESAVE, 103, TBSTATE_ENABLED, BTNS_BUTTON, { 0 }, 0, (INT_PTR) "Save (its text)" },
    };
    TBADDBITMAP ab = { HINST_COMMCTRL, IDB_STD_SMALL_COLOR };
    MSG msg;

    InitCommonControls();
    wc.lpfnWndProc = proc;
    wc.hInstance = hi;
    wc.hCursor = LoadCursor(NULL, IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_BTNFACE + 1);
    wc.lpszClassName = "Tip32";
    RegisterClassA(&wc);
    main = CreateWindowA("Tip32", "tip32", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 60, 60, 800, 420, NULL, NULL, hi, NULL);
    tb = CreateWindowExA(0, TOOLBARCLASSNAMEA, "", WS_CHILD | WS_VISIBLE | TBSTYLE_FLAT | TBSTYLE_TOOLTIPS, 0, 0, 0, 0, main, (HMENU)1, hi, NULL);
    SendMessageA(tb, TB_BUTTONSTRUCTSIZE, sizeof(TBBUTTON), 0);
    SendMessageA(tb, TB_ADDBITMAP, 0, (LPARAM)&ab);
    SendMessageA(tb, TB_ADDBUTTONSA, 3, (LPARAM)bb);
    SendMessageA(tb, TB_AUTOSIZE, 0, 0);
    btn = CreateWindowA("BUTTON", "A button", WS_CHILD | WS_VISIBLE, 20, 60, 120, 28, main, (HMENU)2, hi, NULL);
    label = CreateWindowA("STATIC", "nothing yet", WS_CHILD | WS_VISIBLE, 20, 200, 360, 20, main, (HMENU)3, hi, NULL);
    image_bar(main, hi, 240, 0, 33, 0);
    image_bar(main, hi, 290, 1, 15, 1);
    tip = CreateWindowExA(WS_EX_TOPMOST, TOOLTIPS_CLASSA, NULL, WS_POPUP | TTS_ALWAYSTIP, 0, 0, 0, 0, main, NULL, hi, NULL);
    /* The button: a window tool that relays its own mouse messages. */
    ti.uFlags = TTF_IDISHWND | TTF_SUBCLASS;
    ti.hwnd = main;
    ti.uId = (UINT_PTR)btn;
    ti.lpszText = "The button's tip";
    SendMessageA(tip, TTM_ADDTOOLA, 0, (LPARAM)&ti);
    /* The blue rectangle: its text asked for each time. */
    ti.uFlags = 0;
    ti.uId = 7;
    SetRect(&ti.rect, 20, 120, 220, 180);
    ti.lpszText = LPSTR_TEXTCALLBACK;
    SendMessageA(tip, TTM_ADDTOOLA, 0, (LPARAM)&ti);
    while (GetMessageA(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    return 0;
}
