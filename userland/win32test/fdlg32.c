/* FDLG32.EXE and FDLG64.EXE: Vista's file dialogs (IFileOpenDialog,
 * IFileSaveDialog) and shell items, driven through their events. Makes
 * its files in the temporary directory, or on a drive with long names. */
#define _WIN32_WINNT 0x0601
#define COBJMACROS
#include <initguid.h>
#include <windows.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <stdio.h>

static int checks, failures;

static void check(int ok, const char *what)
{
    checks++;
    if (!ok)
        failures++;
    printf("fdlg32 %s: %s\n", ok ? "ok" : "FAILED", what);
    fflush(stdout);
}

/* The CLSIDs, whatever the import library has. */
static const GUID OPEN = { 0xdc1c5a9c, 0xe88a, 0x4dde, { 0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7 } };
static const GUID SAVE = { 0xc0b4e2f3, 0xba21, 0x4773, { 0x8d, 0xba, 0x33, 0x5e, 0xc9, 0x46, 0xeb, 0x8b } };

static const GUID COMPUTER = { 0x0ac0837c, 0xbbf8, 0x452a, { 0x85, 0x0d, 0x79, 0xd0, 0x8e, 0x66, 0x7c, 0xa7 } };

static WCHAR base[MAX_PATH];

/* What the sink does when the dialog is there. */
enum { TYPE_NAME, PICK_SHOWN, CLOSE_IT, CANCEL_IT, REFUSE_ONCE } act;
static const WCHAR *name;
static int folder_changes, selections, oks;
static HWND window;
static IFileDialog *source;
static WCHAR label[64], shown[MAX_PATH], chosen[MAX_PATH];

static int path_of(IShellItem *i, WCHAR *out)
{
    WCHAR *p = 0;
    out[0] = 0;
    HRESULT r = IShellItem_GetDisplayName(i, SIGDN_FILESYSPATH, &p);
    if (r == S_OK && p)
        lstrcpynW(out, p, MAX_PATH);
    CoTaskMemFree(p);
    return r == S_OK;
}

static HRESULT STDMETHODCALLTYPE sQuery(IFileDialogEvents *t, REFIID id, void **o)
{
    if (IsEqualGUID(id, &IID_IUnknown) || IsEqualGUID(id, &IID_IFileDialogEvents)) {
        *o = t;
        return S_OK;
    }
    *o = 0;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE sRef(IFileDialogEvents *t) { return 2; }
static HRESULT STDMETHODCALLTYPE sOk(IFileDialogEvents *t, IFileDialog *d)
{
    IShellItem *i = 0;
    oks++;
    if (IFileDialog_GetResult(d, &i) == S_OK) {
        path_of(i, chosen);
        IShellItem_Release(i);
    }
    if (act == REFUSE_ONCE && oks == 1) {
        PostMessageW(window, WM_COMMAND, IDOK, 0);
        return S_FALSE;
    }
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE sChanging(IFileDialogEvents *t, IFileDialog *d, IShellItem *i) { return S_OK; }
static HRESULT STDMETHODCALLTYPE sChange(IFileDialogEvents *t, IFileDialog *d)
{
    folder_changes++;
    if (window)
        return S_OK;
    IOleWindow *w = 0;
    source = d;
    if (IFileDialog_QueryInterface(d, &IID_IOleWindow, (void **)&w) == S_OK) {
        IOleWindow_GetWindow(w, &window);
        IOleWindow_Release(w);
    }
    IFileDialog_SetOkButtonLabel(d, L"Take it");
    GetDlgItemTextW(window, IDOK, label, 64);
    IShellItem *i = 0;
    if (IFileDialog_GetFolder(d, &i) == S_OK) {
        path_of(i, shown);
        IShellItem_Release(i);
    }
    if (act == TYPE_NAME || act == REFUSE_ONCE)
        IFileDialog_SetFileName(d, name);
    PostMessageW(window, WM_COMMAND, act == CANCEL_IT ? IDCANCEL : act == CLOSE_IT ? 9999 : IDOK, 0);
    if (act == CLOSE_IT)
        IFileDialog_Close(d, 0x80041234);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE sSelect(IFileDialogEvents *t, IFileDialog *d) { selections++; return S_OK; }
static HRESULT STDMETHODCALLTYPE sShare(IFileDialogEvents *t, IFileDialog *d, IShellItem *i, FDE_SHAREVIOLATION_RESPONSE *r) { return S_OK; }
static HRESULT STDMETHODCALLTYPE sType(IFileDialogEvents *t, IFileDialog *d) { return S_OK; }
static HRESULT STDMETHODCALLTYPE sOver(IFileDialogEvents *t, IFileDialog *d, IShellItem *i, FDE_OVERWRITE_RESPONSE *r) { return S_OK; }
static IFileDialogEventsVtbl vt = { sQuery, sRef, sRef, sOk, sChanging, sChange, sSelect, sShare, sType, sOver };
static IFileDialogEvents sink = { &vt };

/* Shows a dialog; the chosen path. */
static HRESULT run(const GUID *cls, DWORD more, int what, const WCHAR *n, WCHAR *out)
{
    IFileDialog *d = 0;
    IShellItem *dir = 0, *i = 0;
    DWORD c = 0, o = 0;
    static const COMDLG_FILTERSPEC types[] = { { L"All files", L"*.*" }, { L"Text", L"*.txt" } };
    act = what, name = n;
    window = 0, folder_changes = selections = oks = 0;
    label[0] = shown[0] = chosen[0] = out[0] = 0;
    HRESULT r = CoCreateInstance(cls, 0, CLSCTX_INPROC_SERVER, &IID_IFileDialog, (void **)&d);
    if (r != S_OK)
        return r;
    IFileDialog_GetOptions(d, &o);
    IFileDialog_SetOptions(d, o | more);
    IFileDialog_SetFileTypes(d, 2, types);
    IFileDialog_SetTitle(d, L"A title");
    SHCreateItemFromParsingName(base, 0, &IID_IShellItem, (void **)&dir);
    if (dir) {
        IFileDialog_SetFolder(d, dir);
        IShellItem_Release(dir);
    }
    IFileDialog_Advise(d, &sink, &c);
    r = IFileDialog_Show(d, 0);
    if (r == S_OK && IFileDialog_GetResult(d, &i) == S_OK) {
        path_of(i, out);
        IShellItem_Release(i);
    }
    IFileDialog_Unadvise(d, c);
    IFileDialog_Release(d);
    return r;
}

static void items(const WCHAR *file)
{
    IShellItem *i = 0, *p = 0, *q = 0;
    WCHAR s[MAX_PATH], *n = 0;
    SFGAOF a = 0;
    int o = 1;
    check(SHCreateItemFromParsingName(file, 0, &IID_IShellItem, (void **)&i) == S_OK && i, "SHCreateItemFromParsingName");
    if (!i)
        return;
    check(path_of(i, s) && !lstrcmpW(s, file), "its path, in the file system's case");
    check(IShellItem_GetDisplayName(i, SIGDN_NORMALDISPLAY, &n) == S_OK && !lstrcmpW(n, L"One File.txt"), "its name");
    CoTaskMemFree(n);
    check(IShellItem_GetAttributes(i, SFGAO_FOLDER | SFGAO_FILESYSTEM, &a) == S_FALSE && a == SFGAO_FILESYSTEM, "its attributes");
    check(IShellItem_GetParent(i, &p) == S_OK && path_of(p, s) && !lstrcmpiW(s, base), "its folder");
    check(IShellItem_Compare(i, i, SICHINT_CANONICAL, &o) == S_OK && o == 0, "compared with itself");
    check(IShellItem_Compare(i, p, SICHINT_CANONICAL, &o) == S_FALSE && o != 0, "and with its folder");
    IShellItem_Release(p);
    IShellItem_Release(i);
    lstrcpyW(s, base);
    lstrcatW(s, L"\\none");
    check(SHCreateItemFromParsingName(s, 0, &IID_IShellItem, (void **)&q) != S_OK && !q, "none for a file that is not there");
}

int main(void)
{
    WCHAR file[MAX_PATH], sub[MAX_PATH], want[MAX_PATH], got[MAX_PATH];
    CoInitialize(0);
    GetTempPathW(MAX_PATH - 40, base);
    lstrcatW(base, L"Fdlg Test");
    /* (A FAT drive takes no such name: the next one that does.) */
    for (WCHAR c = L'D'; !CreateDirectoryW(base, 0) && GetLastError() != ERROR_ALREADY_EXISTS && c <= L'Z'; c++)
        wsprintfW(base, L"%c:\\Fdlg Test", c);
    lstrcpyW(file, base), lstrcatW(file, L"\\One File.txt");
    lstrcpyW(sub, base), lstrcatW(sub, L"\\Sub");
    CreateDirectoryW(sub, 0);
    CloseHandle(CreateFileW(file, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0));
    items(file);

    HRESULT r = run(&OPEN, 0, TYPE_NAME, L"one file.txt", got);
    check(r == S_OK && !lstrcmpW(got, file), "open: the file named");
    check(folder_changes >= 1 && selections >= 1 && oks == 1 && source, "... its events");
    check(IsWindow(window) == 0 && !lstrcmpW(label, L"Take it"), "... its window and the button's text");
    check(!lstrcmpiW(shown, base), "... the folder shown");
    check(!lstrcmpW(chosen, file), "... GetResult in OnFileOk");
    r = run(&OPEN, 0, REFUSE_ONCE, L"One File.txt", got);
    check(r == S_OK && oks == 2 && !lstrcmpW(got, file), "open: OnFileOk refuses once");
    r = run(&OPEN, FOS_PICKFOLDERS, PICK_SHOWN, 0, got);
    check(r == S_OK && !lstrcmpW(got, base), "pick folders: the one shown");
    r = run(&OPEN, FOS_PICKFOLDERS, TYPE_NAME, L"sub", got);
    check(r == S_OK && !lstrcmpW(got, sub), "pick folders: one in it");
    r = run(&OPEN, 0, CANCEL_IT, 0, got);
    check(r == HRESULT_FROM_WIN32(ERROR_CANCELLED), "cancelled");
    r = run(&OPEN, 0, CLOSE_IT, 0, got);
    check(r == (HRESULT)0x80041234, "Close: its result is Show's");
    lstrcpyW(want, base), lstrcatW(want, L"\\New One.txt");
    r = run(&SAVE, 0, TYPE_NAME, L"New One.txt", got);
    check(r == S_OK && !lstrcmpW(got, want), "save: a new file, its case kept");

    IFileOpenDialog *d = 0;
    IShellItemArray *l = 0;
    check(CoCreateInstance(&OPEN, 0, CLSCTX_INPROC_SERVER, &IID_IFileOpenDialog, (void **)&d) == S_OK && d, "IFileOpenDialog");
    if (d) {
        check(IFileOpenDialog_GetResults(d, &l) != S_OK && !l, "... no results before it was shown");
        void *s = (void *)1;
        check(IFileOpenDialog_QueryInterface(d, &IID_IFileSaveDialog, &s) == E_NOINTERFACE && !s, "... it is no IFileSaveDialog");
        IShellItem *pc = 0;
        WCHAR *n = 0;
        check(SHCreateItemInKnownFolder(&COMPUTER, 0, 0, &IID_IShellItem, (void **)&pc) == S_OK && pc, "the computer as an item");
        if (pc) {
            check(IShellItem_GetDisplayName(pc, SIGDN_FILESYSPATH, &n) != S_OK && !n, "... which has no path");
            check(IFileOpenDialog_SetFolder(d, pc) == S_OK, "... and may be the dialog's folder (Java's)");
            IShellItem_Release(pc);
        }
        check(IFileOpenDialog_Release(d) == 0, "... released");
    }
    DeleteFileW(file);
    RemoveDirectoryW(sub);
    RemoveDirectoryW(base);
    printf("fdlg32 done: %d failure(s) in %d checks\n", failures, checks);
    return failures != 0;
}
