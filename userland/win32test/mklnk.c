/* MKLNK: make a Windows shortcut (.lnk) through SHELL32's ShellLink
 * class (W32SHELL), as installers do; for testing the desktop's
 * shortcuts (docs/WIN32.md).
 *
 *   MKLNK shortcut.lnk target [arguments [working-directory [show]]]
 *
 * show is the SW_* number the target runs with (3 maximized, 7
 * minimized).
 *
 * Exit code 0 when the shortcut was saved. Built with MinGW-w64
 * (build.sh).
 */
#define COBJMACROS
#include <windows.h>
#include <shlobj.h>
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
    IShellLinkA *sl = NULL;
    IPersistFile *pf = NULL;
    WCHAR w[MAX_PATH];
    HRESULT h;
    if (argc < 3) {
        printf("usage: MKLNK shortcut.lnk target [arguments [working-directory [show]]]\n");
        return 2;
    }
    CoInitialize(NULL);
    h = CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkA, (void **)&sl);
    if (FAILED(h)) {
        printf("mklnk: CoCreateInstance(CLSID_ShellLink) failed: %08lx\n", (unsigned long)h);
        return 1;
    }
    IShellLinkA_SetPath(sl, argv[2]);
    if (argc > 3)
        IShellLinkA_SetArguments(sl, argv[3]);
    if (argc > 4)
        IShellLinkA_SetWorkingDirectory(sl, argv[4]);
    if (argc > 5)
        IShellLinkA_SetShowCmd(sl, atoi(argv[5]));
    IShellLinkA_SetDescription(sl, "Made by MKLNK");
    h = IShellLinkA_QueryInterface(sl, &IID_IPersistFile, (void **)&pf);
    if (SUCCEEDED(h)) {
        MultiByteToWideChar(CP_ACP, 0, argv[1], -1, w, MAX_PATH);
        h = IPersistFile_Save(pf, w, TRUE);
        IPersistFile_Release(pf);
    }
    IShellLinkA_Release(sl);
    printf("mklnk: %s -> %s: %s\n", argv[1], argv[2], SUCCEEDED(h) ? "saved" : "failed");
    return SUCCEEDED(h) ? 0 : 1;
}
