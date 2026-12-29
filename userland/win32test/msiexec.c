/* MSIEXEC: Windows Installer's command line over MSI.DLL (W32MSI).
 *
 *     MSIEXEC /i PACKAGE [PROPERTY=VALUE ...]     install
 *     MSIEXEC /x PACKAGE|{PRODUCT-CODE} [...]     remove
 *     MSIEXEC /f PACKAGE|{PRODUCT-CODE}           repair
 *     MSIEXEC /y DLL, /z DLL                      (un)register a DLL, as
 *                                                 regsvr32 (Office setup)
 *     options: /q /qn (no UI), /qb /passive (basic), /qr /qf (full),
 *              /l[*][v] LOGFILE, /norestart, /promptrestart
 *
 * A package for x64 is MSIEX64.EXE's (this program built for x64): MSIEXEC
 * gives it the command. MSIEX64 gives MSIEXEC a 32-bit package (with
 * 32-bit custom action DLLs, which only a 32-bit program can load).
 *
 * Without /q the package's own dialogs show (full UI, as on Windows).
 * Exits with the install's result (0, 1602 cancelled, 1603 failed...). */
#include <windows.h>
#include <msi.h>
#include <msiquery.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>

static void usage(void)
{
    printf("usage: MSIEXEC /i|/x|/f PACKAGE [/q[n|b|r|f]] [/l*v LOG] [PROPERTY=VALUE ...]\n");
}

/* The other width's program with this command line; its exit code. */
static UINT hand_over(void)
{
    static char line[16384];
    STARTUPINFOA si = {sizeof si};
    PROCESS_INFORMATION pi;
    DWORD code = ERROR_INSTALL_PLATFORM_UNSUPPORTED;
    const char *rest = GetCommandLineA();
    if (*rest == '"') {
        rest = strchr(rest + 1, '"');
        rest = rest ? rest + 1 : "";
    } else {
        rest += strcspn(rest, " \t");
    }
    snprintf(line, sizeof line, "%s%s", sizeof(void *) == 4 ? "MSIEX64.EXE" : "MSIEXEC.EXE", rest);
    if (CreateProcessA(NULL, line, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi)) {
        WaitForSingleObject(pi.hProcess, INFINITE);
        GetExitCodeProcess(pi.hProcess, &code);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
    return code;
}

/* Whether a package's Template says a 32-bit platform. */
static int package32(const char *package)
{
    char b[64] = "x64";
    DWORD n = sizeof b;
    UINT ty;
    MSIHANDLE h;
    if (MsiGetSummaryInformationA(0, package, 0, &h) == ERROR_SUCCESS) {
        if (MsiSummaryInfoGetPropertyA(h, 7 /* PID_TEMPLATE */, &ty, NULL, NULL, b, &n) != ERROR_SUCCESS)
            strcpy(b, "x64");
        MsiCloseHandle(h);
    }
    return _strnicmp(b, "x64", 3) && _strnicmp(b, "AMD64", 5);
}

int main(int argc, char **argv)
{
    char mode = 0;
    const char *package = NULL, *log = NULL;
    INSTALLUILEVEL ui = INSTALLUILEVEL_FULL;
    DWORD logmode = INSTALLLOGMODE_FATALEXIT | INSTALLLOGMODE_ERROR | INSTALLLOGMODE_WARNING |
                    INSTALLLOGMODE_USER | INSTALLLOGMODE_INFO | INSTALLLOGMODE_ACTIONSTART |
                    INSTALLLOGMODE_ACTIONDATA | INSTALLLOGMODE_COMMONDATA | INSTALLLOGMODE_PROPERTYDUMP |
                    INSTALLLOGMODE_VERBOSE;
    static char props[8192];
    size_t pl = 0;
    for (int i = 1; i < argc; i++) {
        char *a = argv[i];
        if (a[0] == '/' || a[0] == '-') {
            char c = a[1] | 0x20;
            if (!_stricmp(a + 1, "passive")) {
                ui = INSTALLUILEVEL_BASIC | INSTALLUILEVEL_PROGRESSONLY;
            } else if (!_stricmp(a + 1, "norestart") || !_stricmp(a + 1, "promptrestart") || !_stricmp(a + 1, "forcerestart")) {
                /* rs2 never needs the restart */
            } else if (c == 'i' || c == 'x' || c == 'f' || c == 'y' || c == 'z') {
                mode = c;
                if (a[2]) package = a + 2;          /* /x{GUID} */
                else if (i + 1 < argc) package = argv[++i];
            } else if (c == 'q') {
                char l = a[2] | 0x20;
                ui = l == 'b' ? INSTALLUILEVEL_BASIC : l == 'r' ? INSTALLUILEVEL_REDUCED : l == 'f' ? INSTALLUILEVEL_FULL : INSTALLUILEVEL_NONE;
            } else if (c == 'l') {
                if (i + 1 < argc) log = argv[++i];
            } else if (c == '?' || c == 'h') {
                usage();
                return 0;
            } else {
                printf("MSIEXEC: option %s is not supported\n", a);
                return 1639; /* ERROR_INVALID_COMMAND_LINE */
            }
        } else if (strchr(a, '=')) {
            /* PROPERTY=VALUE, quoted again when the value has spaces. */
            char *eq = strchr(a, '=');
            int quote = strchr(eq + 1, ' ') != NULL && eq[1] != '"';
            int n = snprintf(props + pl, sizeof props - pl, "%s%.*s=%s%s%s", pl ? " " : "", (int)(eq - a), a,
                             quote ? "\"" : "", eq + 1, quote ? "\"" : "");
            if (n > 0) pl += n;
        } else if (!package) {
            package = a;
        }
    }
    if (!mode || !package) {
        usage();
        return 1639;
    }
    if (mode == 'y' || mode == 'z') {
        /* DllRegisterServer / DllUnregisterServer of a DLL. */
        HMODULE h = LoadLibraryA(package);
        if (!h) return 1157; /* ERROR_DLL_NOT_FOUND */
        HRESULT (WINAPI *f)(void) = (HRESULT (WINAPI *)(void))GetProcAddress(h, mode == 'y' ? "DllRegisterServer" : "DllUnregisterServer");
        HRESULT hr = f ? f() : E_FAIL;
        FreeLibrary(h);
        return SUCCEEDED(hr) ? 0 : 1603;
    }
    if (sizeof(void *) == 8 && package[0] != '{' && package32(package))
        return (int)hand_over();
    MsiSetInternalUI(ui, NULL);
    if (log) MsiEnableLogA(logmode, log, 0);
    UINT r;
    if (package[0] == '{') {
        INSTALLSTATE st = mode == 'x' ? INSTALLSTATE_ABSENT : INSTALLSTATE_DEFAULT;
        r = MsiConfigureProductExA(package, INSTALLLEVEL_DEFAULT, st, props);
    } else {
        if (mode == 'x') {
            int n = snprintf(props + pl, sizeof props - pl, "%sREMOVE=ALL", pl ? " " : "");
            if (n > 0) pl += n;
        } else if (mode == 'f') {
            int n = snprintf(props + pl, sizeof props - pl, "%sREINSTALL=ALL", pl ? " " : "");
            if (n > 0) pl += n;
        }
        r = MsiInstallProductA(package, props);
    }
    if (r == ERROR_INSTALL_PLATFORM_UNSUPPORTED && sizeof(void *) == 4)
        return (int)hand_over();
    if (r && (ui & 0x0f) != INSTALLUILEVEL_NONE)
        printf("MSIEXEC: %s %s: error %u\n", mode == 'x' ? "removing" : "installing", package, r);
    return (int)r;
}
