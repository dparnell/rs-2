/* SHOWWIN: a window that stays up, shown as the program was started
 * (WinMain's nCmdShow), for testing shortcuts' "Run" setting and
 * STARTUPINFO's show state (docs/WIN32.md). Writes what it was given:
 *
 *   showwin: STARTF_USESHOWWINDOW 1 wShowWindow 3 nCmdShow 3 zoomed 1 iconic 0
 *
 * With an argument, starts SHOWWIN again through CreateProcess with
 * that show state, then exits. Built with MinGW-w64 (build.sh).
 */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>

static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(h, m, w, l);
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    STARTUPINFOA si;
    WNDCLASSA wc = {0};
    HWND h;
    MSG msg;
    char b[200];
    GetStartupInfoA(&si);
    if (cmd && *cmd) {
        PROCESS_INFORMATION pi;
        char me[MAX_PATH];
        GetModuleFileNameA(NULL, me, MAX_PATH);
        memset(&si, 0, sizeof si);
        si.cb = sizeof si;
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = (WORD)atoi(cmd);
        if (CreateProcessA(me, NULL, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
        return 0;
    }
    wc.lpfnWndProc = proc;
    wc.hInstance = inst;
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.hCursor = LoadCursor(NULL, IDC_ARROW);
    wc.lpszClassName = "ShowWin";
    RegisterClassA(&wc);
    h = CreateWindowA("ShowWin", "SHOWWIN", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 320, 200, NULL, NULL, inst, NULL);
    ShowWindow(h, show);
    UpdateWindow(h);
    snprintf(b, sizeof b, "showwin: STARTF_USESHOWWINDOW %d wShowWindow %d nCmdShow %d zoomed %d iconic %d\n",
             (si.dwFlags & STARTF_USESHOWWINDOW) != 0, si.wShowWindow, show, IsZoomed(h), IsIconic(h));
    OutputDebugStringA(b);
    printf("%s", b);
    fflush(stdout);
    while (GetMessageA(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    return 0;
}
