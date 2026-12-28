/* KEYLOG32: logs the keyboard messages a window and an EDIT control get
 * (OutputDebugString, so they reach the kernel log), and the edit's text
 * and selection after each key. For finding lost keys and shortcuts:
 * type into it with QEMU's send-key. "KEYLOG32 busy" stalls for 1.5 s
 * after Ctrl or Shift goes down: a key typed meanwhile must still have
 * it (GetKeyState follows the messages), GetAsyncKeyState not.
 * "KEYLOG32 poll" asks GetAsyncKeyState about a few keys every 300 ms
 * and logs the answers that aren't 0: a held key 8001 then 8000, a key
 * tapped in between 0001 once, a released one nothing. */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static HWND edit;
static WNDPROC edit_proc;
static int busy;
static const BYTE polled[] = { 'Z', '1', VK_OEM_COMMA, VK_LEFT, VK_SPACE, VK_SHIFT, VK_LBUTTON };

static void logmsg(const char *who, UINT m, WPARAM w, LPARAM l)
{
    const char *n = m == WM_KEYDOWN ? "KEYDOWN" : m == WM_KEYUP ? "KEYUP" : m == WM_CHAR ? "CHAR"
        : m == WM_SYSKEYDOWN ? "SYSKEYDOWN" : m == WM_SYSKEYUP ? "SYSKEYUP" : m == WM_SYSCHAR ? "SYSCHAR" : NULL;
    char b[200];
    if (!n)
        return;
    snprintf(b, sizeof b, "keylog %s %s vk/ch=%02x lp=%08lx ctrl=%d shift=%d (now %d %d) t=%lu", who, n, (unsigned)w, (unsigned long)l,
        GetKeyState(VK_CONTROL) < 0, GetKeyState(VK_SHIFT) < 0,
        GetAsyncKeyState(VK_CONTROL) < 0, GetAsyncKeyState(VK_SHIFT) < 0, (unsigned long)GetMessageTime());
    OutputDebugStringA(b);
    if (busy && m == WM_KEYDOWN && (w == VK_CONTROL || w == VK_SHIFT))
        Sleep(1500);
}

static LRESULT CALLBACK edit_sub(HWND h, UINT m, WPARAM w, LPARAM l)
{
    LRESULT r;
    logmsg("edit", m, w, l);
    r = CallWindowProcA(edit_proc, h, m, w, l);
    if (m == WM_CHAR || m == WM_KEYDOWN) {
        char t[128], b[200];
        DWORD s = 0, e = 0;
        GetWindowTextA(h, t, sizeof t);
        SendMessageA(h, EM_GETSEL, (WPARAM)&s, (LPARAM)&e);
        snprintf(b, sizeof b, "keylog text \"%s\" sel %lu-%lu", t, (unsigned long)s, (unsigned long)e);
        OutputDebugStringA(b);
    }
    return r;
}

static LRESULT CALLBACK wnd(HWND h, UINT m, WPARAM w, LPARAM l)
{
    logmsg("frame", m, w, l);
    if (m == WM_TIMER) {
        char b[80];
        int i;
        for (i = 0; i < (int)sizeof polled; i++) {
            SHORT s = GetAsyncKeyState(polled[i]);
            if (s) {
                snprintf(b, sizeof b, "keylog poll %02x %04x (messages %04x)", polled[i], (WORD)s, (WORD)GetKeyState(polled[i]));
                OutputDebugStringA(b);
            }
        }
    }
    if (m == WM_DESTROY)
        PostQuitMessage(0);
    return DefWindowProcA(h, m, w, l);
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    WNDCLASSA wc = {0};
    MSG msg;
    HWND f;
    HACCEL acc;
    ACCEL a[2] = {{FCONTROL | FVIRTKEY, VK_F12, 100}, {FCONTROL | FVIRTKEY, 'B', 101}};

    busy = strstr(cmd, "busy") != NULL;
    wc.lpfnWndProc = wnd;
    wc.hInstance = inst;
    wc.hbrBackground = (HBRUSH)(COLOR_BTNFACE + 1);
    wc.lpszClassName = "KeyLog";
    RegisterClassA(&wc);
    f = CreateWindowA("KeyLog", "Key log", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 400, 150, NULL, NULL, inst, NULL);
    edit = CreateWindowA("EDIT", "", WS_CHILD | WS_VISIBLE | WS_BORDER | ES_AUTOHSCROLL, 10, 10, 360, 24, f, NULL, inst, NULL);
    edit_proc = (WNDPROC)SetWindowLongPtrA(edit, GWLP_WNDPROC, (LONG_PTR)edit_sub);
    SetFocus(edit);
    acc = CreateAcceleratorTableA(a, 2);
    if (strstr(cmd, "poll"))
        SetTimer(f, 1, 300, NULL);
    OutputDebugStringA("keylog ready");
    while (GetMessageA(&msg, NULL, 0, 0) > 0) {
        if (TranslateAcceleratorA(f, acc, &msg)) {
            char b[64];
            snprintf(b, sizeof b, "keylog accelerator vk=%02x", (unsigned)msg.wParam);
            OutputDebugStringA(b);
            continue;
        }
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    return 0;
}
