/* WHEEL32: the mouse wheel in Win32 programs. A multi-line EDIT, a
 * LISTBOX, a tree view and a list view (list mode, or report mode with
 * "WHEEL32 report") of 100 lines each ("quit=N" ends it after N
 * seconds, for the profiler: profile=WHEEL32.EXE; "check" runs the list
 * view's layout checks below and logs "wheel32 checks: N failed"); every WM_MOUSEWHEEL
 * (WM_MOUSEHWHEEL) one of them or the main window gets is logged
 * (OutputDebugString, so it reaches the kernel log) with where each has
 * scrolled to after it. Turn the wheel with xtask's {wheel down} over
 * each (docs/WIN32.md, WHEEL32). The window is at 0,0, 640x560; the
 * controls' centres on the screen are about: edit 159,139, list box
 * 469,139, tree view 159,359, list view 469,359, the bare main window
 * 312,509. */
#include <windows.h>
#include <commctrl.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>

#ifndef WM_MOUSEWHEEL
#define WM_MOUSEWHEEL 0x020a
#endif
#ifndef WM_MOUSEHWHEEL
#define WM_MOUSEHWHEEL 0x020e
#endif

static HWND edit, list, tree, lv;

typedef struct {
    HWND *h;
    const char *name;
    WNDPROC old;
} Sub;

static Sub subs[4];

static void logwheel(const char *who, UINT m, WPARAM w, LPARAM l)
{
    char b[200];
    snprintf(b, sizeof b, "wheel32 %s %s delta=%d keys=%x at %d,%d", who, m == WM_MOUSEWHEEL ? "WHEEL" : "HWHEEL",
        (short)HIWORD(w), (unsigned)LOWORD(w), (short)LOWORD(l), (short)HIWORD(l));
    OutputDebugStringA(b);
}

/* The tree's first visible item's text. */
static void tree_top(char *t, int n)
{
    TVITEMA it = {0};
    HTREEITEM i = (HTREEITEM)SendMessageA(tree, TVM_GETNEXTITEM, TVGN_FIRSTVISIBLE, 0);
    t[0] = 0;
    if (!i)
        return;
    it.mask = TVIF_TEXT;
    it.hItem = i;
    it.pszText = t;
    it.cchTextMax = n;
    SendMessageA(tree, TVM_GETITEMA, 0, (LPARAM)&it);
}

static void logpos(void)
{
    char b[200], t[64];
    tree_top(t, sizeof t);
    snprintf(b, sizeof b, "wheel32 edit top %d, list top %d, tree top \"%s\", list view top %d",
        (int)SendMessageA(edit, EM_GETFIRSTVISIBLELINE, 0, 0), (int)SendMessageA(list, LB_GETTOPINDEX, 0, 0), t,
        (int)SendMessageA(lv, LVM_GETTOPINDEX, 0, 0));
    OutputDebugStringA(b);
}

static LRESULT CALLBACK sub_proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    int i;
    LRESULT r;
    for (i = 0; i < 4 && *subs[i].h != h; i++)
        ;
    if (i == 4)
        return 0;
    if (m == WM_MOUSEWHEEL || m == WM_MOUSEHWHEEL)
        logwheel(subs[i].name, m, w, l);
    if (m == WM_PAINT) {
        /* How long the control takes to paint. */
        DWORD t0 = GetTickCount();
        char b[80];
        r = CallWindowProcA(subs[i].old, h, m, w, l);
        snprintf(b, sizeof b, "wheel32 %s paint %lu ms", subs[i].name, (unsigned long)(GetTickCount() - t0));
        OutputDebugStringA(b);
        return r;
    }
    r = CallWindowProcA(subs[i].old, h, m, w, l);
    if (m == WM_MOUSEWHEEL || m == WM_MOUSEHWHEEL)
        logpos();
    return r;
}

static LRESULT CALLBACK wnd(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_MOUSEWHEEL || m == WM_MOUSEHWHEEL)
        logwheel("main", m, w, l);
    if (m == WM_NOTIFY && ((NMHDR *)l)->code == TVN_GETDISPINFOA) {
        TVITEMA *it = &((NMTVDISPINFOA *)l)->item;
        if (it->mask & TVIF_TEXT)
            lstrcpynA(it->pszText, "node 1, whose name is longer than the tree is wide", it->cchTextMax);
        return 0;
    }
    if (m == WM_TIMER && w == 1)
        DestroyWindow(h);
    if (m == WM_DESTROY)
        PostQuitMessage(0);
    return DefWindowProcA(h, m, w, l);
}

/* An item's cell in the list view (LVIR_BOUNDS). */
static RECT cell(int i)
{
    RECT r = {0};
    r.left = LVIR_BOUNDS;
    SendMessageA(lv, LVM_GETITEMRECT, i, (LPARAM)&r);
    return r;
}

static int failed, checks;

static void check(const char *what, int ok)
{
    char b[120];
    checks++;
    if (!ok)
        failed++;
    snprintf(b, sizeof b, "wheel32 %s: %s", ok ? "PASS" : "FAIL", what);
    OutputDebugStringA(b);
}

static void set_text(int i, char *s)
{
    LVITEMA it = {0};
    it.iSubItem = 0;
    it.pszText = s;
    SendMessageA(lv, LVM_SETITEMTEXTA, i, (LPARAM)&it);
}

/* The list mode's cells follow the widest item and the font: the list
 * view measures them once and again after each change (W32CCTL's
 * forget_sizes). */
static void list_checks(void)
{
    LVITEMA it = {0};
    HFONT big, old;
    RECT r0 = cell(0), r;
    int w0 = r0.right - r0.left, h0 = r0.bottom - r0.top;
    char b[100];

    set_text(5, "a much longer entry than the others");
    r = cell(0);
    check("a longer text widens the cells", r.right - r.left > w0);
    set_text(5, "entry 5");
    r = cell(0);
    check("the text back narrows them again", r.right - r.left == w0);
    it.mask = LVIF_TEXT;
    it.iItem = 100;
    it.pszText = "another much longer entry than the others";
    SendMessageA(lv, LVM_INSERTITEMA, 0, (LPARAM)&it);
    r = cell(0);
    check("a longer item inserted widens the cells", r.right - r.left > w0);
    SendMessageA(lv, LVM_DELETEITEM, 100, 0);
    r = cell(0);
    check("deleting it narrows them again", r.right - r.left == w0);
    big = CreateFontA(-28, 0, 0, 0, FW_NORMAL, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, 0, "Arial");
    old = (HFONT)SendMessageA(lv, WM_GETFONT, 0, 0);
    SendMessageA(lv, WM_SETFONT, (WPARAM)big, TRUE);
    r = cell(0);
    check("a bigger font makes taller and wider cells", r.bottom - r.top > h0 && r.right - r.left > w0);
    SendMessageA(lv, WM_SETFONT, (WPARAM)old, TRUE);
    r = cell(0);
    check("the font back makes them as before", r.bottom - r.top == h0 && r.right - r.left == w0);
    DeleteObject(big);
    SendMessageA(lv, LVM_DELETEALLITEMS, 0, 0);
    it.iItem = 0;
    it.pszText = "x";
    SendMessageA(lv, LVM_INSERTITEMA, 0, (LPARAM)&it);
    r = cell(0);
    check("after deleting all, a short item has a narrow cell", r.right - r.left < w0);
    snprintf(b, sizeof b, "wheel32 checks: %d failed of %d", failed, checks);
    OutputDebugStringA(b);
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    static char text[100 * 12];
    WNDCLASSA wc = {0};
    MSG msg;
    HWND f;
    char b[100];
    int i, n = 0, report = strstr(cmd, "report") != NULL;
    HMODULE cc = LoadLibraryA("COMCTL32.DLL");
    void(WINAPI * init)(void) = cc ? (void(WINAPI *)(void))GetProcAddress(cc, "InitCommonControls") : NULL;
    HTREEITEM parent = TVI_ROOT;

    if (init)
        init();
    wc.lpfnWndProc = wnd;
    wc.hInstance = inst;
    wc.hbrBackground = (HBRUSH)(COLOR_BTNFACE + 1);
    wc.lpszClassName = "Wheel32";
    RegisterClassA(&wc);
    /* Edit and list box on top, tree view and list view below them, a
     * bare strip of the main window at the bottom. */
    f = CreateWindowA("Wheel32", "Wheel", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 640, 560, NULL, NULL, inst, NULL);
    for (i = 0; i < 100; i++)
        n += sprintf(text + n, "line %d\r\n", i);
    edit = CreateWindowA("EDIT", text, WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | ES_MULTILINE, 10, 10, 290, 200, f, NULL,
        inst, NULL);
    list = CreateWindowA("LISTBOX", "", WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | LBS_NOINTEGRALHEIGHT, 320, 10, 290, 200, f,
        NULL, inst, NULL);
    tree = CreateWindowA(WC_TREEVIEWA, "", WS_CHILD | WS_VISIBLE | WS_BORDER | TVS_HASLINES | TVS_HASBUTTONS | TVS_LINESATROOT, 10,
        230, 290, 200, f, NULL, inst, NULL);
    lv = CreateWindowA(WC_LISTVIEWA, "", WS_CHILD | WS_VISIBLE | WS_BORDER | (report ? LVS_REPORT : LVS_LIST), 320, 230, 290, 200,
        f, NULL, inst, NULL);
    for (i = 0; i < 100; i++) {
        sprintf(b, "item %d", i);
        SendMessageA(list, LB_ADDSTRING, 0, (LPARAM)b);
    }
    /* The tree: 20 folders of 5 nodes, expanded. */
    for (i = 0; i < 100; i++) {
        TVINSERTSTRUCTA ins = {0};
        HTREEITEM it;
        sprintf(b, i % 5 == 0 ? "folder %d" : "node %d", i);
        ins.hParent = i % 5 == 0 ? TVI_ROOT : parent;
        ins.hInsertAfter = TVI_LAST;
        ins.item.mask = TVIF_TEXT;
        /* Node 1's text comes on request (as Delphi's TTreeNodes give
           theirs) and is wider than the tree: the horizontal bar. */
        ins.item.pszText = i == 1 ? LPSTR_TEXTCALLBACKA : b;
        it = (HTREEITEM)SendMessageA(tree, TVM_INSERTITEMA, 0, (LPARAM)&ins);
        if (i % 5 == 0)
            parent = it;
    }
    for (parent = (HTREEITEM)SendMessageA(tree, TVM_GETNEXTITEM, TVGN_ROOT, 0); parent;
         parent = (HTREEITEM)SendMessageA(tree, TVM_GETNEXTITEM, TVGN_NEXT, (LPARAM)parent))
        SendMessageA(tree, TVM_EXPAND, TVE_EXPAND, (LPARAM)parent);
    if (report) {
        LVCOLUMNA c = {0};
        c.mask = LVCF_TEXT | LVCF_WIDTH;
        c.cx = 200;
        c.pszText = "Name";
        SendMessageA(lv, LVM_INSERTCOLUMNA, 0, (LPARAM)&c);
    }
    for (i = 0; i < 100; i++) {
        LVITEMA it = {0};
        sprintf(b, "entry %d", i);
        it.mask = LVIF_TEXT;
        it.iItem = i;
        it.pszText = b;
        SendMessageA(lv, LVM_INSERTITEMA, 0, (LPARAM)&it);
    }
    subs[0].h = &edit, subs[0].name = "edit";
    subs[1].h = &list, subs[1].name = "list";
    subs[2].h = &tree, subs[2].name = "tree";
    subs[3].h = &lv, subs[3].name = "listview";
    for (i = 0; i < 4; i++)
        subs[i].old = (WNDPROC)SetWindowLongPtrA(*subs[i].h, GWLP_WNDPROC, (LONG_PTR)sub_proc);
    snprintf(b, sizeof b, "wheel32 ready (%s), SM_MOUSEWHEELPRESENT %d", report ? "report" : "list",
        GetSystemMetrics(SM_MOUSEWHEELPRESENT));
    OutputDebugStringA(b);
    logpos();
    if (strstr(cmd, "check") && !report)
        list_checks();
    if (strstr(cmd, "quit="))
        SetTimer(f, 1, atoi(strstr(cmd, "quit=") + 5) * 1000, NULL);
    while (GetMessageA(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    return 0;
}
