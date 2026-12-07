/* WHEEL32: the mouse wheel in Win32 programs. A multi-line EDIT, a
 * LISTBOX, a tree view and a list view (list mode, or report mode with
 * "WHEEL32 report") of 100 lines each; every WM_MOUSEWHEEL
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
    r = CallWindowProcA(subs[i].old, h, m, w, l);
    if (m == WM_MOUSEWHEEL || m == WM_MOUSEHWHEEL)
        logpos();
    return r;
}

static LRESULT CALLBACK wnd(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_MOUSEWHEEL || m == WM_MOUSEHWHEEL)
        logwheel("main", m, w, l);
    if (m == WM_DESTROY)
        PostQuitMessage(0);
    return DefWindowProcA(h, m, w, l);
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
        ins.item.pszText = b;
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
    while (GetMessageA(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    return 0;
}
