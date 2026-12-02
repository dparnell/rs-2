/* RUNDLL32: calls a DLL's entry point, as Windows' rundll32 does.
 *
 *     RUNDLL32 FILE.DLL,ENTRY [ARGUMENTS]
 *
 * ENTRY is void CALLBACK ENTRY(HWND, HINSTANCE, LPSTR args, int show);
 * its "W" form (wide arguments) is taken when the DLL has one, then its
 * "A" form, then ENTRY itself. Exits 0, or 1 when the DLL or the entry
 * is missing. */
#include <windows.h>
#include <string.h>

typedef void (CALLBACK *EntryA)(HWND, HINSTANCE, LPSTR, int);
typedef void (CALLBACK *EntryW)(HWND, HINSTANCE, LPWSTR, int);

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    char dll[MAX_PATH], entry[256], name[260];
    const char *p = cmd, *comma;
    size_t n;
    (void)prev;
    while (*p == ' ')
        p++;
    if (*p == '"') {
        const char *e = strchr(p + 1, '"');
        if (!e)
            return 1;
        n = e - p - 1;
        if (n >= sizeof dll)
            return 1;
        memcpy(dll, p + 1, n);
        dll[n] = 0;
        p = e + 1;
        comma = strchr(p, ',');
    } else {
        comma = strchr(p, ',');
        if (!comma)
            return 1;
        n = comma - p;
        if (n >= sizeof dll)
            return 1;
        memcpy(dll, p, n);
        dll[n] = 0;
    }
    if (!comma)
        return 1;
    p = comma + 1;
    n = strcspn(p, " ");
    if (n == 0 || n >= sizeof entry - 1)
        return 1;
    memcpy(entry, p, n);
    entry[n] = 0;
    p += n;
    while (*p == ' ')
        p++;
    HMODULE h = LoadLibraryA(dll);
    if (!h) {
        MessageBoxA(NULL, dll, "RUNDLL32: the DLL cannot be loaded", MB_OK | MB_ICONERROR);
        return 1;
    }
    strcpy(name, entry);
    strcat(name, "W");
    EntryW w = (EntryW)GetProcAddress(h, name);
    if (w) {
        WCHAR args[1024];
        MultiByteToWideChar(CP_ACP, 0, p, -1, args, 1024);
        w(NULL, h, args, show);
        return 0;
    }
    strcpy(name, entry);
    strcat(name, "A");
    EntryA a = (EntryA)GetProcAddress(h, name);
    if (!a)
        a = (EntryA)GetProcAddress(h, entry);
    if (!a) {
        MessageBoxA(NULL, entry, "RUNDLL32: the DLL has no such entry point", MB_OK | MB_ICONERROR);
        return 1;
    }
    a(NULL, h, (LPSTR)p, show);
    (void)inst;
    return 0;
}
