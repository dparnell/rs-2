/* REGQ: print a registry key's values and subkeys, recursively, as
 * "reg query KEY /s" does on Windows.
 *
 *     REGQ HKCR\CLSID\{...}
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static void dump(HKEY root, const char *path, int depth)
{
    HKEY k;
    if (RegOpenKeyExA(root, path, 0, KEY_READ, &k) != ERROR_SUCCESS) {
        printf("%*s%s: cannot open\n", depth * 2, "", path);
        return;
    }
    printf("%*s[%s]\n", depth * 2, "", path);
    for (DWORD i = 0;; i++) {
        char name[256], data[512];
        DWORD nn = sizeof name, dn = sizeof data - 1, ty;
        if (RegEnumValueA(k, i, name, &nn, NULL, &ty, (BYTE *)data, &dn) != ERROR_SUCCESS)
            break;
        data[dn] = 0;
        if (ty == REG_SZ || ty == REG_EXPAND_SZ)
            printf("%*s  \"%s\"=\"%s\"\n", depth * 2, "", name[0] ? name : "@", data);
        else
            printf("%*s  \"%s\"=type %lu, %lu bytes (%08lx)\n", depth * 2, "", name[0] ? name : "@", ty, dn, dn >= 4 ? *(DWORD *)data : 0);
    }
    for (DWORD i = 0;; i++) {
        char name[256], sub[1024];
        DWORD nn = sizeof name;
        if (RegEnumKeyExA(k, i, name, &nn, NULL, NULL, NULL, NULL) != ERROR_SUCCESS)
            break;
        snprintf(sub, sizeof sub, "%s%s%s", path, path[0] ? "\\" : "", name);
        if (depth < 6)
            dump(root, sub, depth + 1);
    }
    RegCloseKey(k);
}

int main(int argc, char **argv)
{
    static const struct { const char *name; HKEY key; } roots[] = {
        {"HKLM", HKEY_LOCAL_MACHINE}, {"HKCU", HKEY_CURRENT_USER},
        {"HKCR", HKEY_CLASSES_ROOT}, {"HKU", HKEY_USERS},
    };
    if (argc < 2) {
        printf("usage: REGQ HKLM|HKCU|HKCR|HKU\\KEY\n");
        return 1;
    }
    for (size_t i = 0; i < sizeof roots / sizeof roots[0]; i++) {
        size_t n = strlen(roots[i].name);
        if (_strnicmp(argv[1], roots[i].name, n) == 0 && (argv[1][n] == '\\' || argv[1][n] == 0)) {
            dump(roots[i].key, argv[1][n] ? argv[1] + n + 1 : "", 0);
            return 0;
        }
    }
    printf("REGQ: unknown root in %s\n", argv[1]);
    return 1;
}
