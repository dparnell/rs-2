/* REGSVR32: register (or with /u unregister) a COM server DLL by calling
 * its DllRegisterServer (DllUnregisterServer), as Windows' regsvr32 does.
 * rs2 uses it to set up the Delphi 7 debugger kernel (BORDBK70.DLL) that
 * the installer would register (docs/WIN32.md, "Delphi 7").
 *
 *     REGSVR32 [/s] [/u] FILE.DLL
 *
 * Prints the result (unless /s) and exits 0, or 1 on an error. */
#include <windows.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv)
{
    int quiet = 0, unreg = 0;
    const char *file = NULL;
    for (int i = 1; i < argc; i++) {
        if (argv[i][0] == '/' || argv[i][0] == '-') {
            char c = argv[i][1] | 0x20;
            if (c == 's') quiet = 1;
            else if (c == 'u') unreg = 1;
        } else {
            file = argv[i];
        }
    }
    if (!file) {
        printf("usage: REGSVR32 [/s] [/u] FILE.DLL\n");
        return 1;
    }
    OleInitialize(NULL);
    HMODULE dll = LoadLibraryA(file);
    if (!dll) {
        printf("REGSVR32: cannot load %s (error %lu)\n", file, GetLastError());
        return 1;
    }
    const char *entry = unreg ? "DllUnregisterServer" : "DllRegisterServer";
    HRESULT (WINAPI *fn)(void) = (HRESULT (WINAPI *)(void))GetProcAddress(dll, entry);
    if (!fn) {
        printf("REGSVR32: %s has no %s\n", file, entry);
        return 1;
    }
    HRESULT hr = fn();
    if (hr != S_OK) {
        printf("REGSVR32: %s in %s failed (%08lx)\n", entry, file, (unsigned long)hr);
        return 1;
    }
    if (!quiet)
        printf("%s in %s succeeded.\n", entry, file);
    return 0;
}
