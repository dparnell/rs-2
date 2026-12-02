/* CONTROL: opens a Control Panel applet, as Windows' control.exe does.
 *
 *     CONTROL FILE.CPL[,@N | ,NAME][,EXTRA]
 *
 * SHELL32's Control_RunDLL does the work (W32SHELL); ShellExecute of a
 * .cpl runs this. rs2 has no Control Panel folder: with no file named
 * there is nothing to show (exit 1). */
#include <windows.h>

typedef void (CALLBACK *RunDLL)(HWND, HINSTANCE, LPSTR, int);

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)prev;
    while (*cmd == ' ')
        cmd++;
    if (!*cmd) {
        MessageBoxA(NULL, "Usage: CONTROL FILE.CPL[,@N][,EXTRA]", "Control Panel", MB_OK);
        return 1;
    }
    HMODULE shell = LoadLibraryA("SHELL32.DLL");
    RunDLL run = shell ? (RunDLL)GetProcAddress(shell, "Control_RunDLL") : NULL;
    if (!run)
        return 1;
    run(NULL, inst, cmd, show);
    return 0;
}
