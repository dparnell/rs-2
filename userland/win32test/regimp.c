/* REGIMP: merge a .reg file (REGEDIT4, or version 5 saved as ANSI) into
 * the registry, as "regedit /s FILE.REG" does on Windows. rs2 uses it to
 * set up programs whose Windows installer cannot run (the Delphi 7 IDE:
 * docs/WIN32.md, "Delphi 7").
 *
 *     REGIMP FILE.REG
 *
 * Handles [KEY] and [-KEY], "name"="string", @="string", dword:,
 * hex: and hex(N): (with backslash continuation lines), "name"=-.
 * Prints the number of keys and values set and exits 0, or 1 on an
 * error (with the line). */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static HKEY root_of(const char *s, const char **rest)
{
    static const struct { const char *name; HKEY key; } roots[] = {
        {"HKEY_LOCAL_MACHINE", HKEY_LOCAL_MACHINE}, {"HKLM", HKEY_LOCAL_MACHINE},
        {"HKEY_CURRENT_USER", HKEY_CURRENT_USER}, {"HKCU", HKEY_CURRENT_USER},
        {"HKEY_CLASSES_ROOT", HKEY_CLASSES_ROOT}, {"HKCR", HKEY_CLASSES_ROOT},
        {"HKEY_USERS", HKEY_USERS}, {"HKEY_CURRENT_CONFIG", HKEY_CURRENT_CONFIG},
    };
    for (size_t i = 0; i < sizeof roots / sizeof roots[0]; i++) {
        size_t n = strlen(roots[i].name);
        if (_strnicmp(s, roots[i].name, n) == 0 && (s[n] == '\\' || s[n] == 0)) {
            *rest = s[n] ? s + n + 1 : s + n;
            return roots[i].key;
        }
    }
    return NULL;
}

/* A quoted string at *p (after its '"'): unescapes into out, returns the
 * character after the closing quote or NULL. */
static char *unquote(char *p, char *out)
{
    while (*p && *p != '"') {
        if (*p == '\\' && p[1])
            p++;
        *out++ = *p++;
    }
    *out = 0;
    return *p == '"' ? p + 1 : NULL;
}

static int hexbytes(const char *p, BYTE *out, DWORD *n)
{
    *n = 0;
    while (*p) {
        while (*p == ' ' || *p == ',' || *p == '\t')
            p++;
        if (!*p)
            break;
        char *end;
        unsigned long b = strtoul(p, &end, 16);
        if (end == p)
            return 0;
        out[(*n)++] = (BYTE)b;
        p = end;
    }
    return 1;
}

int main(int argc, char **argv)
{
    if (argc != 2) {
        fprintf(stderr, "usage: REGIMP FILE.REG\n");
        return 1;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        fprintf(stderr, "regimp: cannot open %s\n", argv[1]);
        return 1;
    }
    static char line[65536], full[65536], name[4096], data[65536];
    static BYTE bin[32768];
    HKEY key = NULL;
    int lineno = 0, keys = 0, values = 0, errors = 0;
    while (fgets(line, sizeof line, f)) {
        lineno++;
        size_t n = strlen(line);
        while (n && (line[n - 1] == '\n' || line[n - 1] == '\r'))
            line[--n] = 0;
        strcpy(full, line);
        /* hex continuation lines */
        while (n && full[strlen(full) - 1] == '\\' && fgets(line, sizeof line, f)) {
            lineno++;
            full[strlen(full) - 1] = 0;
            char *q = line;
            while (*q == ' ' || *q == '\t')
                q++;
            size_t m = strlen(q);
            while (m && (q[m - 1] == '\n' || q[m - 1] == '\r'))
                q[--m] = 0;
            strcat(full, q);
        }
        char *p = full;
        while (*p == ' ' || *p == '\t')
            p++;
        if (!*p || *p == ';' || strncmp(p, "REGEDIT", 7) == 0 || strncmp(p, "Windows Registry", 16) == 0)
            continue;
        if (*p == '[') {
            char *e = strrchr(p, ']');
            if (!e) {
                fprintf(stderr, "regimp: line %d: bad key\n", lineno);
                errors++;
                continue;
            }
            *e = 0;
            int del = p[1] == '-';
            const char *sub;
            HKEY r = root_of(p + 1 + del, &sub);
            if (key)
                RegCloseKey(key);
            key = NULL;
            if (!r) {
                fprintf(stderr, "regimp: line %d: unknown root\n", lineno);
                errors++;
                continue;
            }
            if (del) {
                RegDeleteKeyA(r, sub);
                continue;
            }
            LONG rc = RegCreateKeyExA(r, sub, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &key, NULL);
            if (rc != ERROR_SUCCESS) {
                fprintf(stderr, "regimp: line %d: RegCreateKeyEx %s: %ld\n", lineno, sub, rc);
                errors++;
                key = NULL;
            } else
                keys++;
            continue;
        }
        if (!key)
            continue;
        if (*p == '@')
            name[0] = 0, p++;
        else if (*p == '"') {
            p = unquote(p + 1, name);
            if (!p)
                goto bad;
        } else
            goto bad;
        while (*p == ' ')
            p++;
        if (*p++ != '=')
            goto bad;
        while (*p == ' ')
            p++;
        LONG rc;
        if (*p == '-') {
            RegDeleteValueA(key, name);
            continue;
        } else if (*p == '"') {
            if (!unquote(p + 1, data))
                goto bad;
            rc = RegSetValueExA(key, name, 0, REG_SZ, (BYTE *)data, (DWORD)strlen(data) + 1);
        } else if (_strnicmp(p, "dword:", 6) == 0) {
            DWORD d = strtoul(p + 6, NULL, 16);
            rc = RegSetValueExA(key, name, 0, REG_DWORD, (BYTE *)&d, 4);
        } else if (_strnicmp(p, "hex", 3) == 0) {
            DWORD type = REG_BINARY, cb;
            p += 3;
            if (*p == '(') {
                type = strtoul(p + 1, &p, 16);
                if (*p++ != ')')
                    goto bad;
            }
            if (*p++ != ':' || !hexbytes(p, bin, &cb))
                goto bad;
            rc = RegSetValueExA(key, name, 0, type, bin, cb);
        } else
            goto bad;
        if (rc != ERROR_SUCCESS) {
            fprintf(stderr, "regimp: line %d: RegSetValueEx %s: %ld\n", lineno, name, rc);
            errors++;
        } else
            values++;
        continue;
    bad:
        fprintf(stderr, "regimp: line %d: cannot parse\n", lineno);
        errors++;
    }
    if (key)
        RegCloseKey(key);
    fclose(f);
    printf("regimp: %d keys, %d values, %d errors\n", keys, values, errors);
    return errors ? 1 : 0;
}
