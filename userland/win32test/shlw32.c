/* SHLW32: SHLWAPI's path and string calls (W32SHLW), each checked against
 * what Windows gives. Prints a FAIL line for each that differs and a
 * count at the end. */
#include <windows.h>
#include <shlwapi.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int fails = 0, checks = 0;

static void eq(const char *what, const char *got, const char *want)
{
    checks++;
    if (strcmp(got ? got : "(null)", want ? want : "(null)") != 0) {
        fails++;
        printf("FAIL %s: got [%s], want [%s]\n", what, got ? got : "(null)", want ? want : "(null)");
    }
}

static void is(const char *what, long got, long want)
{
    checks++;
    if (got != want) {
        fails++;
        printf("FAIL %s: got %ld, want %ld\n", what, got, want);
    }
}

static void append(const char *a, const char *b, const char *want)
{
    char p[MAX_PATH];
    strcpy(p, a);
    PathAppendA(p, b);
    char what[200];
    snprintf(what, sizeof what, "PathAppend(%s, %s)", a, b);
    eq(what, p, want);
}

static void combine(const char *a, const char *b, const char *want)
{
    char p[MAX_PATH];
    char *r = PathCombineA(p, a, b);
    char what[200];
    snprintf(what, sizeof what, "PathCombine(%s, %s)", a ? a : "NULL", b ? b : "NULL");
    eq(what, r, want);
}

static void canon(const char *a, const char *want)
{
    char p[MAX_PATH];
    PathCanonicalizeA(p, a);
    char what[200];
    snprintf(what, sizeof what, "PathCanonicalize(%s)", a);
    eq(what, p, want);
}

static void remove_spec(const char *a, const char *want, int ret)
{
    char p[MAX_PATH];
    strcpy(p, a);
    int r = PathRemoveFileSpecA(p);
    char what[200];
    snprintf(what, sizeof what, "PathRemoveFileSpec(%s)", a);
    eq(what, p, want);
    is(what, r != 0, ret);
}

/* QISearch, by its number: an object with two interfaces. */
typedef HRESULT (WINAPI *qisearch_t)(void *, const void *, const GUID *, void **);
struct qitab { const GUID *id; DWORD offset; };
static struct { void **a, **b; } obj;
static void *added;
static ULONG WINAPI add_ref(void *p) { added = p; return 2; }
static void qi_search(void)
{
    static const GUID unk = { 0, 0, 0, { 0xc0, 0, 0, 0, 0, 0, 0, 0x46 } }, a = { 1, 2, 3, { 4 } }, b = { 1, 2, 3, { 5 } }, c = { 1, 2, 3, { 6 } };
    static void *vt[3];
    struct qitab t[] = { { &a, 0 }, { &b, sizeof(void *) }, { 0, 0 } };
    qisearch_t f = (qisearch_t)GetProcAddress(GetModuleHandleA("SHLWAPI.DLL"), (LPCSTR)219);
    void *p = 0;
    vt[1] = (void *)add_ref;
    obj.a = obj.b = vt;
    is("QISearch is number 219", f != 0, 1);
    if (!f)
        return;
    is("QISearch: the second interface", f(&obj, t, &b, &p) == 0 && p == &obj.b && added == p, 1);
    is("QISearch: IUnknown is the first", f(&obj, t, &unk, &p) == 0 && p == &obj.a && added == p, 1);
    added = 0;
    is("QISearch: one it has not", f(&obj, t, &c, &p) == (HRESULT)0x80004002 && !p && !added, 1);
    is("QISearch: nowhere to put it", f(&obj, t, &a, 0) == (HRESULT)0x80004003, 1);
}

int main(void)
{
    append("C:\\dir", "name.txt", "C:\\dir\\name.txt");
    append("C:\\dir\\", "name.txt", "C:\\dir\\name.txt");
    append("C:\\dir", "\\name.txt", "C:\\dir\\name.txt");
    append("C:\\dir", "..\\other", "C:\\other");
    append("C:\\", "a", "C:\\a");
    append("dir", "a", "dir\\a");

    combine("C:\\dir", "file", "C:\\dir\\file");
    combine("C:\\dir", "D:\\x", "D:\\x");
    combine("C:\\dir\\sub", "\\top", "C:\\top");
    combine("C:\\dir", "..\\up", "C:\\up");
    combine("C:\\dir", ".\\here", "C:\\dir\\here");
    combine("C:\\", NULL, "C:\\");

    canon("C:\\a\\.\\b\\..\\c", "C:\\a\\c");
    canon("C:\\..", "C:\\");
    canon("C:\\a\\b\\", "C:\\a\\b\\");

    remove_spec("C:\\dir\\name.txt", "C:\\dir", 1);
    remove_spec("C:\\name.txt", "C:\\", 1);
    remove_spec("C:\\", "C:\\", 0);
    remove_spec("name.txt", "", 1);

    char p[MAX_PATH];
    strcpy(p, "C:\\dir");
    PathAddBackslashA(p);
    eq("PathAddBackslash", p, "C:\\dir\\");
    PathRemoveBackslashA(p);
    eq("PathRemoveBackslash", p, "C:\\dir");
    strcpy(p, "C:\\");
    PathRemoveBackslashA(p);
    eq("PathRemoveBackslash(C:\\)", p, "C:\\");

    eq("PathFindFileName", PathFindFileNameA("C:\\dir\\name.txt"), "name.txt");
    eq("PathFindFileName(C:\\dir\\)", PathFindFileNameA("C:\\dir\\"), "dir\\");
    eq("PathFindExtension", PathFindExtensionA("C:\\a.b\\name.txt"), ".txt");
    eq("PathFindExtension(none)", PathFindExtensionA("C:\\a.b\\name"), "");

    strcpy(p, "C:\\dir\\name.txt");
    PathRemoveExtensionA(p);
    eq("PathRemoveExtension", p, "C:\\dir\\name");
    PathAddExtensionA(p, ".doc");
    eq("PathAddExtension", p, "C:\\dir\\name.doc");
    PathRenameExtensionA(p, ".bak");
    eq("PathRenameExtension", p, "C:\\dir\\name.bak");
    PathStripPathA(p);
    eq("PathStripPath", p, "name.bak");

    strcpy(p, "C:\\dir\\name");
    PathStripToRootA(p);
    eq("PathStripToRoot", p, "C:\\");
    eq("PathSkipRoot", PathSkipRootA("C:\\dir\\name"), "dir\\name");

    is("PathIsRelative(a\\b)", PathIsRelativeA("a\\b") != 0, 1);
    is("PathIsRelative(C:\\a)", PathIsRelativeA("C:\\a") != 0, 0);
    is("PathIsRoot(C:\\)", PathIsRootA("C:\\") != 0, 1);
    is("PathIsRoot(C:\\a)", PathIsRootA("C:\\a") != 0, 0);
    is("PathIsUNC", PathIsUNCA("\\\\server\\share") != 0, 1);
    is("PathIsFileSpec", PathIsFileSpecA("name.txt") != 0, 1);
    is("PathMatchSpec(*.txt)", PathMatchSpecA("C:\\a\\name.txt", "*.txt") != 0, 1);
    is("PathMatchSpec(*.doc)", PathMatchSpecA("C:\\a\\name.txt", "*.doc") != 0, 0);
    is("PathMatchSpec(*.doc;*.TXT)", PathMatchSpecA("name.txt", "*.doc;*.TXT") != 0, 1);
    is("PathGetDriveNumber", PathGetDriveNumberA("e:\\x"), 4);

    strcpy(p, "C:\\Program Files\\x");
    PathQuoteSpacesA(p);
    eq("PathQuoteSpaces", p, "\"C:\\Program Files\\x\"");
    PathUnquoteSpacesA(p);
    eq("PathUnquoteSpaces", p, "C:\\Program Files\\x");
    eq("PathGetArgs", PathGetArgsA("\"C:\\a b\\p.exe\" -x y"), "-x y");

    char sys[MAX_PATH];
    GetWindowsDirectoryA(sys, MAX_PATH);
    is("PathFileExists(windows)", PathFileExistsA(sys) != 0, 1);
    is("PathIsDirectory(windows)", PathIsDirectoryA(sys) != 0, 1);
    is("PathFileExists(nothing)", PathFileExistsA("C:\\no\\such\\file") != 0, 0);

    wchar_t w[MAX_PATH];
    wcscpy(w, L"C:\\dir");
    PathAppendW(w, L"name.txt");
    checks++;
    if (wcscmp(w, L"C:\\dir\\name.txt") != 0) {
        fails++;
        printf("FAIL PathAppendW\n");
    }
    checks++;
    if (wcscmp(PathFindExtensionW(L"x\\a.txt"), L".txt") != 0) {
        fails++;
        printf("FAIL PathFindExtensionW\n");
    }

    is("StrCmpI", StrCmpIA("Hello", "hELLO"), 0);
    is("StrCmpI(<)", StrCmpIA("abc", "abd") < 0, 1);
    is("StrCmpNI", StrCmpNIA("HelloX", "helloY", 5), 0);
    eq("StrStrI", StrStrIA("The Quick Fox", "quick"), "Quick Fox");
    eq("StrChr", StrChrA("a=b", '='), "=b");
    eq("StrRChr", StrRChrA("a\\b\\c", NULL, '\\'), "\\c");
    is("StrToInt", StrToIntA("-123x"), -123);
    char t[32] = "  pad  ";
    StrTrimA(t, " ");
    eq("StrTrim", t, "pad");

    qi_search();
    printf("SHLW32: %d checks, %d failed\n", checks, fails);
    return fails != 0;
}
