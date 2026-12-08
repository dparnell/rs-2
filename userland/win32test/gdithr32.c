/* GDITHR32: drawing on a window with GetDC from its own thread and from
 * another (as Java2D's GDI pipeline does: AWT's toolkit thread owns the
 * windows, the event dispatch thread paints). Left column: the window's
 * thread; right: a second one. Each row one way of drawing: FillRect,
 * PatBlt, SetDIBitsToDevice, BitBlt from a memory DC, TextOut. What each
 * returned goes to standard output. */
#include <windows.h>
#include <stdio.h>

static HWND win;

static void draw(int x, const char *who)
{
    HDC dc = GetDC(win);
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    RECT r = { x, 10, x + 100, 40 };
    int a = FillRect(dc, &r, red);
    HGDIOBJ old = SelectObject(dc, CreateSolidBrush(RGB(0, 160, 0)));
    int b = PatBlt(dc, x, 50, 100, 30, PATCOPY);
    DeleteObject(SelectObject(dc, old));
    static DWORD px[100 * 30];
    for (int i = 0; i < 100 * 30; i++)
        px[i] = 0x0000ff;
    BITMAPINFO bi = { { sizeof(BITMAPINFOHEADER), 100, -30, 1, 32, BI_RGB } };
    int c = SetDIBitsToDevice(dc, x, 90, 100, 30, 0, 0, 0, 30, px, &bi, DIB_RGB_COLORS);
    HDC mem = CreateCompatibleDC(dc);
    void *bits;
    HBITMAP bm = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &bits, NULL, 0);
    for (int i = 0; i < 100 * 30; i++)
        ((DWORD *)bits)[i] = 0xffff00;
    HGDIOBJ ob = SelectObject(mem, bm);
    int d = BitBlt(dc, x, 130, 100, 30, mem, 0, 0, SRCCOPY);
    SelectObject(mem, ob);
    DeleteObject(bm);
    DeleteDC(mem);
    int e = TextOutA(dc, x, 170, who, lstrlenA(who));
    GdiFlush();
    printf("%s: dc %p FillRect %d PatBlt %d SetDIBitsToDevice %d BitBlt %d TextOut %d\n", who, (void *)dc, a, b, c, d, e);
    fflush(stdout);
    DeleteObject(red);
    ReleaseDC(win, dc);
}

static DWORD WINAPI other(void *p)
{
    (void)p;
    Sleep(1500);
    draw(150, "other thread");
    return 0;
}

static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_DESTROY)
        PostQuitMessage(0);
    return DefWindowProcA(h, m, w, l);
}

int main(void)
{
    WNDCLASSA c = { 0, proc, 0, 0, GetModuleHandleA(NULL), 0, LoadCursor(NULL, IDC_ARROW), (HBRUSH)(COLOR_WINDOW + 1), 0, "GdiThr" };
    RegisterClassA(&c);
    win = CreateWindowA("GdiThr", "GDI from two threads", WS_OVERLAPPEDWINDOW, 100, 300, 300, 250, 0, 0, c.hInstance, 0);
    ShowWindow(win, SW_SHOW);
    UpdateWindow(win);
    draw(20, "own thread");
    CreateThread(NULL, 0, other, NULL, 0, NULL);
    DWORD end = GetTickCount() + 60000;
    MSG msg;
    while (GetTickCount() < end) {
        while (PeekMessageA(&msg, 0, 0, 0, PM_REMOVE)) {
            if (msg.message == WM_QUIT)
                return 0;
            DispatchMessageA(&msg);
        }
        Sleep(20);
    }
    return 0;
}
