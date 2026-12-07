/* WHEEL32: the mouse wheel in Win32 programs. A multi-line EDIT and a
 * LISTBOX of 100 lines each; every WM_MOUSEWHEEL (WM_MOUSEHWHEEL) one of
 * them or the main window gets is logged (OutputDebugString, so it
 * reaches the kernel log) with the edit's first visible line and the
 * list's top index after it. Turn the wheel with xtask's {wheel down}
 * over each (docs/PM.md, The mouse wheel). */
#include <windows.h>
#include <stdio.h>

#ifndef WM_MOUSEWHEEL
#define WM_MOUSEWHEEL 0x020a
#endif
#ifndef WM_MOUSEHWHEEL
#define WM_MOUSEHWHEEL 0x020e
#endif

static HWND edit, list;
static WNDPROC edit_proc, list_proc;

static void logwheel(const char *who, UINT m, WPARAM w, LPARAM l)
{
    char b[200];
    if (m != WM_MOUSEWHEEL && m != WM_MOUSEHWHEEL)
        return;
    snprintf(b, sizeof b, "wheel32 %s %s delta=%d keys=%x at %d,%d", who, m == WM_MOUSEWHEEL ? "WHEEL" : "HWHEEL",
        (short)HIWORD(w), (unsigned)LOWORD(w), (short)LOWORD(l), (short)HIWORD(l));
    OutputDebugStringA(b);
}

static void logpos(void)
{
    char b[100];
    snprintf(b, sizeof b, "wheel32 edit top %d, list top %d", (int)SendMessageA(edit, EM_GETFIRSTVISIBLELINE, 0, 0),
        (int)SendMessageA(list, LB_GETTOPINDEX, 0, 0));
    OutputDebugStringA(b);
}

static LRESULT CALLBACK edit_sub(HWND h, UINT m, WPARAM w, LPARAM l)
{
    LRESULT r;
    logwheel("edit", m, w, l);
    r = CallWindowProcA(edit_proc, h, m, w, l);
    if (m == WM_MOUSEWHEEL)
        logpos();
    return r;
}

static LRESULT CALLBACK list_sub(HWND h, UINT m, WPARAM w, LPARAM l)
{
    LRESULT r;
    logwheel("list", m, w, l);
    r = CallWindowProcA(list_proc, h, m, w, l);
    if (m == WM_MOUSEWHEEL)
        logpos();
    return r;
}

static LRESULT CALLBACK wnd(HWND h, UINT m, WPARAM w, LPARAM l)
{
    logwheel("main", m, w, l);
    if (m == WM_DESTROY)
        PostQuitMessage(0);
    return DefWindowProcA(h, m, w, l);
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    static char text[100 * 12];
    WNDCLASSA wc = {0};
    MSG msg;
    HWND f;
    char b[100];
    int i, n = 0;

    wc.lpfnWndProc = wnd;
    wc.hInstance = inst;
    wc.hbrBackground = (HBRUSH)(COLOR_BTNFACE + 1);
    wc.lpszClassName = "Wheel32";
    RegisterClassA(&wc);
    /* Edit on the left, list on the right, a bare strip of the main
     * window below them. */
    f = CreateWindowA("Wheel32", "Wheel", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 640, 480, NULL, NULL, inst, NULL);
    for (i = 0; i < 100; i++)
        n += sprintf(text + n, "line %d\r\n", i);
    edit = CreateWindowA("EDIT", text, WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | ES_MULTILINE, 10, 10, 290, 300, f, NULL,
        inst, NULL);
    list = CreateWindowA("LISTBOX", "", WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | LBS_NOINTEGRALHEIGHT, 320, 10, 290, 300, f,
        NULL, inst, NULL);
    for (i = 0; i < 100; i++) {
        sprintf(b, "item %d", i);
        SendMessageA(list, LB_ADDSTRING, 0, (LPARAM)b);
    }
    edit_proc = (WNDPROC)SetWindowLongPtrA(edit, GWLP_WNDPROC, (LONG_PTR)edit_sub);
    list_proc = (WNDPROC)SetWindowLongPtrA(list, GWLP_WNDPROC, (LONG_PTR)list_sub);
    snprintf(b, sizeof b, "wheel32 ready, SM_MOUSEWHEELPRESENT %d", GetSystemMetrics(SM_MOUSEWHEELPRESENT));
    OutputDebugStringA(b);
    while (GetMessageA(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    return 0;
}
