/* GUI32: checks of rs2's USER32 and GDI32 (W32USER.DLL) from a Windows
 * GUI program built with MinGW-w64. Each check's result goes to the
 * debugger output (OutputDebugString: rs2's kernel log), then
 * "gui32 done: N failure(s) in M checks"; the exit code is N.
 *
 *     i686-w64-mingw32-windres gui32.rc -o gui32res.o
 *     i686-w64-mingw32-gcc -O1 -mwindows -o GUI32.EXE gui32.c gui32res.o
 */
#include <windows.h>
#include <winspool.h>
#include <commdlg.h>
#include <dlgs.h>
#include <commctrl.h>
#include <stdio.h>
#include <string.h>
#include "gui32.h"

static int failures, checks;
static UINT find_msg;
static int find_seen;
static char find_what[40];
static HINSTANCE inst;
static HWND main_wnd;

static void out(const char *s)
{
    OutputDebugStringA(s);
}

static void check(const char *what, int ok)
{
    char b[300];
    checks++;
    if (!ok)
        failures++;
    snprintf(b, sizeof b, "gui32 %s: %s", ok ? "ok" : "FAILED", what);
    out(b);
}

static void checkv(const char *what, int ok, long v)
{
    char b[300];
    snprintf(b, sizeof b, "%s (%ld)", what, v);
    check(b, ok);
}

/* ---- The main window's procedure ---- */

static int got_create, got_create_param, got_size, got_paint, got_timer, got_user2, got_command, got_destroy, got_ncdestroy;
static DWORD main_tid, proc_tid;
static LPARAM create_param;

static LRESULT CALLBACK main_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    switch (m) {
    case WM_CREATE: {
        CREATESTRUCTA *cs = (CREATESTRUCTA *)lp;
        got_create++;
        create_param = (LPARAM)cs->lpCreateParams;
        got_create_param = cs->lpszName && strcmp(cs->lpszName, "GUI32 test") == 0;
        return 0;
    }
    case WM_SIZE:
        got_size++;
        return 0;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        RECT r;
        HDC dc = BeginPaint(h, &ps);
        HBRUSH br = CreateSolidBrush(RGB(0, 128, 255));
        HFONT f, of;
        got_paint++;
        GetClientRect(h, &r);
        FillRect(dc, &r, (HBRUSH)(COLOR_WINDOW + 1));
        SetRect(&r, 10, 10, 110, 60);
        FillRect(dc, &r, br);
        DeleteObject(br);
        SelectObject(dc, GetStockObject(LTGRAY_BRUSH));
        Ellipse(dc, 130, 10, 230, 60);
        MoveToEx(dc, 10, 70, NULL);
        LineTo(dc, 230, 70);
        SetBkMode(dc, TRANSPARENT);
        f = CreateFontA(-16, 0, 0, 0, FW_BOLD, 0, 0, 0, ANSI_CHARSET, 0, 0, 0, VARIABLE_PITCH | FF_SWISS, "Arial");
        of = SelectObject(dc, f);
        TextOutA(dc, 10, 80, "Hello from Win32 on rs2", 23);
        SelectObject(dc, of);
        DeleteObject(f);
        SetRect(&r, 10, 110, 300, 140);
        DrawTextA(dc, "DrawText, centred", -1, &r, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        EndPaint(h, &ps);
        return 0;
    }
    case WM_TIMER:
        if (wp == 7)
            got_timer++;
        return 0;
    case WM_USER + 2:
        got_user2 += (wp == 5 && lp == 6);
        return 0;
    case WM_USER + 3:
        proc_tid = GetCurrentThreadId();
        return 0x1234;
    case WM_COMMAND:
        if (LOWORD(wp) == IDM_HELLO)
            got_command++;
        return 0;
    case WM_DESTROY:
        got_destroy++;
        return 0;
    case WM_NCDESTROY:
        got_ncdestroy++;
        break;
    }
    if (m == find_msg && find_msg)
        find_seen++;
    return DefWindowProcA(h, m, wp, lp);
}

/* ---- A W window ---- */

static int w_settext_ok;
static WCHAR w_seen[64];

static LRESULT CALLBACK w_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_SETTEXT && lp) {
        lstrcpynW(w_seen, (const WCHAR *)lp, 64);
        w_settext_ok = 1;
    }
    return DefWindowProcW(h, m, wp, lp);
}

/* ---- Subclassing ---- */

static WNDPROC old_proc;
static int sub_seen;

static LRESULT CALLBACK sub_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_USER + 1)
        sub_seen++;
    return CallWindowProcA(old_proc, h, m, wp, lp);
}

static DWORD WINAPI sender(LPVOID p)
{
    (void)p;
    return (DWORD)SendMessageA(main_wnd, WM_USER + 3, 0, 0);
}

/* Pump messages for `ms` milliseconds. */
static void pump(DWORD ms)
{
    DWORD start = GetTickCount();
    MSG msg;
    while (GetTickCount() - start < ms) {
        while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
        Sleep(10);
    }
}

/* ---- Dialogs ---- */

static int dlg_init, dlg_clicked;
static HWND modeless;

static INT_PTR CALLBACK test_dlg(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    (void)lp;
    switch (m) {
    case WM_INITDIALOG:
        dlg_init++;
        return TRUE;
    case WM_COMMAND:
        if (LOWORD(wp) == IDC_CHECK && HIWORD(wp) == BN_CLICKED)
            dlg_clicked++;
        return TRUE;
    }
    return FALSE;
}

static INT_PTR CALLBACK modal_dlg(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    switch (m) {
    case WM_INITDIALOG:
        check("modal WM_INITDIALOG's lParam", lp == 77);
        PostMessageA(h, WM_COMMAND, IDOK, 0);
        return TRUE;
    case WM_COMMAND:
        if (LOWORD(wp) == IDOK)
            EndDialog(h, 42);
        return TRUE;
    }
    return FALSE;
}

static int w_dlg_text_ok;

static INT_PTR CALLBACK w_dlg(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    WCHAR b[40];
    (void)wp;
    (void)lp;
    if (m == WM_INITDIALOG) {
        SetDlgItemTextW(h, IDC_EDIT, L"wide text");
        GetDlgItemTextW(h, IDC_EDIT, b, 40);
        w_dlg_text_ok = lstrcmpW(b, L"wide text") == 0;
        EndDialog(h, 7);
        return TRUE;
    }
    return FALSE;
}

static void dialog_checks(void)
{
    char t[100];
    HWND d, list, combo, edit;
    int ok = 0, v;
    MSG msg;

    d = CreateDialogParamA(inst, MAKEINTRESOURCEA(IDD_TEST), main_wnd, test_dlg, 0);
    modeless = d;
    check("CreateDialogParamA", d != NULL);
    if (!d)
        return;
    check("WM_INITDIALOG", dlg_init == 1);
    edit = GetDlgItem(d, IDC_EDIT);
    list = GetDlgItem(d, IDC_LIST);
    combo = GetDlgItem(d, IDC_COMBO);
    check("GetDlgItem (the controls)", edit && list && combo && GetDlgItem(d, IDOK) && GetDlgItem(d, IDC_PIC));
    GetClassNameA(edit, t, sizeof t);
    check("the edit control's class", lstrcmpiA(t, "Edit") == 0);
    ShowWindow(d, SW_SHOW);
    check("the focus is on the first tab stop", GetFocus() == edit);

    SetDlgItemTextA(d, IDC_EDIT, "hello");
    GetDlgItemTextA(d, IDC_EDIT, t, sizeof t);
    check("SetDlgItemText / GetDlgItemText", strcmp(t, "hello") == 0);
    SendMessageA(edit, EM_SETSEL, 1, 3);
    {
        DWORD a = 0, b = 0;
        SendMessageA(edit, EM_GETSEL, (WPARAM)&a, (LPARAM)&b);
        check("EM_SETSEL / EM_GETSEL", a == 1 && b == 3);
    }
    SendMessageA(edit, EM_REPLACESEL, FALSE, (LPARAM) "ipp");
    GetWindowTextA(edit, t, sizeof t);
    check("EM_REPLACESEL", strcmp(t, "hipplo") == 0);
    SetDlgItemInt(d, IDC_EDIT, (UINT)-42, TRUE);
    v = (int)GetDlgItemInt(d, IDC_EDIT, &ok, TRUE);
    checkv("SetDlgItemInt / GetDlgItemInt (signed)", ok && v == -42, v);

    SendMessageA(list, LB_ADDSTRING, 0, (LPARAM) "pear");
    SendMessageA(list, LB_ADDSTRING, 0, (LPARAM) "apple");
    SendMessageA(list, LB_ADDSTRING, 0, (LPARAM) "fig");
    checkv("LB_GETCOUNT", SendMessageA(list, LB_GETCOUNT, 0, 0) == 3, (long)SendMessageA(list, LB_GETCOUNT, 0, 0));
    SendMessageA(list, LB_GETTEXT, 0, (LPARAM)t);
    check("LBS_SORT: LB_GETTEXT(0)", strcmp(t, "apple") == 0);
    SendMessageA(list, LB_INSERTSTRING, 0, (LPARAM) "zebra");
    SendMessageA(list, LB_GETTEXT, 0, (LPARAM) t);
    check("LBS_SORT: LB_INSERTSTRING stays where it is put", strcmp(t, "zebra") == 0);
    check("LB_INSERTSTRING past the end fails", SendMessageA(list, LB_INSERTSTRING, 99, (LPARAM) "far") == LB_ERR);
    SendMessageA(list, LB_DELETESTRING, 0, 0);
    check("LB_FINDSTRINGEXACT", SendMessageA(list, LB_FINDSTRINGEXACT, (WPARAM)-1, (LPARAM) "fig") == 1);
    SendMessageA(list, LB_SETCURSEL, 2, 0);
    check("LB_SETCURSEL / LB_GETCURSEL", SendMessageA(list, LB_GETCURSEL, 0, 0) == 2);
    SendMessageA(list, LB_SETITEMDATA, 1, 0x1234);
    check("LB_SETITEMDATA / LB_GETITEMDATA", SendMessageA(list, LB_GETITEMDATA, 1, 0) == 0x1234);
    check("LB_GETTEXTLEN", SendMessageA(list, LB_GETTEXTLEN, 2, 0) == 4);

    SendMessageA(combo, CB_ADDSTRING, 0, (LPARAM) "first");
    SendMessageA(combo, CB_ADDSTRING, 0, (LPARAM) "second");
    SendMessageA(combo, CB_SETCURSEL, 1, 0);
    check("CB_GETCURSEL", SendMessageA(combo, CB_GETCURSEL, 0, 0) == 1);
    GetWindowTextA(combo, t, sizeof t);
    check("a drop-down list's text is its selection", strcmp(t, "second") == 0);
    SendMessageA(combo, CB_GETLBTEXT, 0, (LPARAM)t);
    check("CB_GETLBTEXT", strcmp(t, "first") == 0);
    check("CB_GETCOUNT", SendMessageA(combo, CB_GETCOUNT, 0, 0) == 2);

    CheckDlgButton(d, IDC_CHECK, BST_CHECKED);
    check("CheckDlgButton / IsDlgButtonChecked", IsDlgButtonChecked(d, IDC_CHECK) == BST_CHECKED);
    SendMessageA(GetDlgItem(d, IDC_CHECK), BM_CLICK, 0, 0);
    check("BM_CLICK toggles an auto check box", IsDlgButtonChecked(d, IDC_CHECK) == BST_UNCHECKED);
    check("BN_CLICKED reaches the dialog procedure", dlg_clicked == 1);
    CheckRadioButton(d, IDC_R1, IDC_R2, IDC_R2);
    check("CheckRadioButton", IsDlgButtonChecked(d, IDC_R2) && !IsDlgButtonChecked(d, IDC_R1));
    v = (int)SendMessageA(d, DM_GETDEFID, 0, 0);
    check("DM_GETDEFID", HIWORD(v) == DC_HASDEFID && LOWORD(v) == IDOK);

    /* The dialog manager's keys: Tab from the edit control. */
    SetFocus(edit);
    PostMessageA(edit, WM_KEYDOWN, VK_TAB, 0);
    while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE))
        if (!IsDialogMessageA(d, &msg)) {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
    check("IsDialogMessage: Tab moves the focus", GetFocus() == list);

    /* Modal dialogs. */
    checkv("DialogBoxParamA's result (EndDialog)", DialogBoxParamA(inst, MAKEINTRESOURCEA(IDD_TEST), main_wnd, modal_dlg, 77) == 42, 0);
    checkv("DialogBoxParamW", DialogBoxParamW(inst, MAKEINTRESOURCEW(IDD_TEST), main_wnd, w_dlg, 0) == 7, 0);
    check("a W dialog procedure's text", w_dlg_text_ok);
}

/* ---- The common dialogs: hooks press OK ---- */


/* An Explorer-style hook: the procedure of a child dialog of the file
   dialog, told of it with WM_NOTIFY's CDN_ codes (Delphi's CLX takes the
   file name on CDN_FILEOK). The first CDN_FILEOK is refused. */
static int xp_init, xp_initdone, xp_fileok, xp_child;
static char xp_path[260];
static OPENFILENAMEA *xp_ofn;

static UINT_PTR CALLBACK xp_hook(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    HWND d = GetParent(h);
    (void)wp;
    if (m == WM_INITDIALOG) {
        xp_init = (OPENFILENAMEA *)lp == xp_ofn;
        xp_child = (GetWindowLongA(h, GWL_STYLE) & WS_CHILD) != 0 && d != NULL;
        return TRUE;
    }
    if (m == WM_NOTIFY) {
        OFNOTIFYA *n = (OFNOTIFYA *)lp;
        if (n->hdr.code == CDN_INITDONE) {
            xp_initdone++;
            SetDlgItemTextA(d, edt1, "C:\\RS2\\GUI32.EXE");
            PostMessageA(d, WM_COMMAND, IDOK, 0);
        } else if (n->hdr.code == CDN_FILEOK) {
            xp_fileok++;
            SendMessageA(d, CDM_GETFILEPATH, sizeof xp_path, (LPARAM)xp_path);
            if (xp_fileok == 1) {
                PostMessageA(d, WM_COMMAND, IDOK, 0);
                SetWindowLongPtrA(h, DWLP_MSGRESULT, 1);
                return TRUE;
            }
        }
    }
    return 0;
}

static UINT_PTR CALLBACK file_hook(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    (void)wp;
    (void)lp;
    if (m == WM_INITDIALOG) {
        SetDlgItemTextA(h, edt1, "C:\\RS2\\GUI32.EXE");
        PostMessageA(h, WM_COMMAND, IDOK, 0);
        return TRUE;
    }
    return 0;
}

static UINT_PTR CALLBACK file_hook_w(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    (void)wp;
    (void)lp;
    if (m == WM_INITDIALOG) {
        SetDlgItemTextW(h, edt1, L"C:\\RS2\\HELLO32.EXE");
        PostMessageW(h, WM_COMMAND, IDOK, 0);
        return TRUE;
    }
    return 0;
}

static UINT_PTR CALLBACK color_hook(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    (void)wp;
    (void)lp;
    if (m == WM_INITDIALOG) {
        /* The ninth basic colour (red), then OK. */
        PostMessageA(h, WM_COMMAND, MAKEWPARAM(800 + 8, BN_CLICKED), 0);
        PostMessageA(h, WM_COMMAND, IDOK, 0);
        return TRUE;
    }
    return 0;
}

static UINT_PTR CALLBACK font_hook(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    (void)wp;
    (void)lp;
    if (m == WM_INITDIALOG) {
        PostMessageA(h, WM_COMMAND, IDOK, 0);
        return TRUE;
    }
    return 0;
}

static int print_hook_init;

static UINT_PTR CALLBACK print_hook(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    (void)wp;
    (void)lp;
    if (m == WM_INITDIALOG) {
        print_hook_init = GetDlgItem(h, 0x482) != NULL;
        PostMessageA(h, WM_COMMAND, IDOK, 0);
    }
    return 0;
}

static void comdlg_checks(void)
{
    OPENFILENAMEA of;
    OPENFILENAMEW ofw;
    CHOOSECOLORA cc;
    CHOOSEFONTA cf;
    LOGFONTA lf;
    FINDREPLACEA fr;
    PRINTDLGA pd;
    COLORREF cust[16];
    char file[260] = "", title[64] = "";
    WCHAR wfile[260] = L"";
    char t[64];
    HWND fd;

    memset(&of, 0, sizeof of);
    of.lStructSize = sizeof of;
    of.hwndOwner = main_wnd;
    of.lpstrFilter = "Programs\0*.exe\0All files\0*.*\0";
    of.lpstrFile = file;
    of.nMaxFile = sizeof file;
    of.lpstrFileTitle = title;
    of.nMaxFileTitle = sizeof title;
    of.lpstrInitialDir = "C:\\RS2";
    of.Flags = OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_ENABLEHOOK;
    of.lpfnHook = file_hook;
    check("GetOpenFileNameA", GetOpenFileNameA(&of));
    check("lpstrFile", lstrcmpiA(file, "c:\\rs2\\gui32.exe") == 0);
    check("lpstrFileTitle", lstrcmpiA(title, "gui32.exe") == 0);
    checkv("nFileOffset, nFileExtension", of.nFileOffset == 7 && of.nFileExtension == 13, of.nFileExtension);

    memset(&of, 0, sizeof of);
    file[0] = 0;
    of.lStructSize = sizeof of;
    of.hwndOwner = main_wnd;
    of.lpstrFilter = "Programs\0*.exe\0";
    of.lpstrFile = file;
    of.nMaxFile = sizeof file;
    of.lpstrInitialDir = "C:\\RS2";
    of.Flags = OFN_FILEMUSTEXIST | OFN_EXPLORER | OFN_ENABLEHOOK;
    of.lpfnHook = xp_hook;
    xp_ofn = &of;
    check("GetOpenFileNameA (Explorer hook)", GetOpenFileNameA(&of));
    check("Explorer hook: WM_INITDIALOG with the structure, a child dialog", xp_init && xp_child);
    checkv("Explorer hook: CDN_INITDONE, CDN_FILEOK twice (refused once)", xp_initdone == 1 && xp_fileok == 2, xp_fileok);
    check("Explorer hook: CDM_GETFILEPATH", lstrcmpiA(xp_path, "c:\\rs2\\gui32.exe") == 0);
    check("Explorer hook: lpstrFile", lstrcmpiA(file, "c:\\rs2\\gui32.exe") == 0);

    memset(&ofw, 0, sizeof ofw);
    ofw.lStructSize = sizeof ofw;
    ofw.hwndOwner = main_wnd;
    ofw.lpstrFilter = L"All files\0*.*\0";
    ofw.lpstrFile = wfile;
    ofw.nMaxFile = 260;
    ofw.Flags = OFN_FILEMUSTEXIST | OFN_ENABLEHOOK;
    ofw.lpfnHook = file_hook_w;
    check("GetOpenFileNameW", GetOpenFileNameW(&ofw));
    check("GetOpenFileNameW's file", lstrcmpiW(wfile, L"c:\\rs2\\hello32.exe") == 0);

    memset(&cc, 0, sizeof cc);
    memset(cust, 0xff, sizeof cust);
    cc.lStructSize = sizeof cc;
    cc.hwndOwner = main_wnd;
    cc.lpCustColors = cust;
    cc.Flags = CC_ENABLEHOOK;
    cc.lpfnHook = color_hook;
    check("ChooseColorA", ChooseColorA(&cc));
    checkv("ChooseColor's colour", cc.rgbResult == RGB(255, 0, 0), (long)cc.rgbResult);

    memset(&cf, 0, sizeof cf);
    memset(&lf, 0, sizeof lf);
    lf.lfHeight = -16;
    lf.lfWeight = FW_BOLD;
    strcpy(lf.lfFaceName, "Courier New");
    cf.lStructSize = sizeof cf;
    cf.hwndOwner = main_wnd;
    cf.lpLogFont = &lf;
    cf.Flags = CF_INITTOLOGFONTSTRUCT | CF_SCREENFONTS | CF_ENABLEHOOK;
    cf.lpfnHook = font_hook;
    check("ChooseFontA", ChooseFontA(&cf));
    checkv("ChooseFont's LOGFONT", strcmp(lf.lfFaceName, "Courier New") == 0 && lf.lfWeight == FW_BOLD, lf.lfWeight);
    checkv("ChooseFont's iPointSize", cf.iPointSize == 120, cf.iPointSize);

    find_msg = RegisterWindowMessageA(FINDMSGSTRINGA);
    memset(&fr, 0, sizeof fr);
    strcpy(find_what, "abc");
    fr.lStructSize = sizeof fr;
    fr.hwndOwner = main_wnd;
    fr.lpstrFindWhat = find_what;
    fr.wFindWhatLen = sizeof find_what;
    fr.Flags = FR_DOWN;
    fd = FindTextA(&fr);
    check("FindTextA", fd != NULL);
    GetDlgItemTextA(fd, edt1, t, sizeof t);
    check("FindText shows the text", strcmp(t, "abc") == 0);
    SetDlgItemTextA(fd, edt1, "needle");
    SendMessageA(fd, WM_COMMAND, IDOK, 0);
    check("FINDMSGSTRING to the owner (FR_FINDNEXT)", find_seen == 1 && (fr.Flags & FR_FINDNEXT) && strcmp(find_what, "needle") == 0);
    SendMessageA(fd, WM_COMMAND, IDCANCEL, 0);
    check("FR_DIALOGTERM, and the dialog goes", find_seen == 2 && (fr.Flags & FR_DIALOGTERM) && !IsWindow(fd));

    check("GetFileTitleA", GetFileTitleA("c:\\a\\b.txt", t, sizeof t) == 0 && strcmp(t, "b.txt") == 0);
    memset(&pd, 0, sizeof pd);
    pd.lStructSize = sizeof pd;
    pd.hwndOwner = main_wnd;
    pd.Flags = PD_ENABLEPRINTHOOK | PD_RETURNIC | PD_NOSELECTION;
    pd.nCopies = 2;
    pd.lpfnPrintHook = print_hook;
    check("PrintDlgA (OK from its hook)", PrintDlgA(&pd) && pd.hDC != NULL && print_hook_init);
    check("PrintDlg's copies", pd.nCopies == 2);
    DeleteDC(pd.hDC);
    GlobalFree(pd.hDevMode);
    GlobalFree(pd.hDevNames);
}

/* A 1-bit DIB into a monochrome bitmap: Windows takes each pel's colour
   from the DIB's table to the nearer of black (0) and white (1), so a
   table in the other order (white first) gives the other bits. Qt (CLX)
   makes its masks so; the glyphs of CLX buttons came out with their
   transparent colour shown. */
static void mono_dib_checks(HDC screen)
{
    struct { BITMAPINFOHEADER h; RGBQUAD c[2]; } bi;
    BYTE bits[4] = { 0xF0, 0, 0, 0 };   /* pels 0-3 index 1, 4-7 index 0 */
    HDC dc = CreateCompatibleDC(screen);
    HBITMAP mb = CreateBitmap(8, 1, 1, 1, NULL), old, cb;
    COLORREF a, b;
    memset(&bi, 0, sizeof bi);
    bi.h.biSize = sizeof bi.h;
    bi.h.biWidth = 8;
    bi.h.biHeight = 1;
    bi.h.biPlanes = 1;
    bi.h.biBitCount = 1;
    bi.h.biCompression = BI_RGB;
    bi.c[0].rgbRed = bi.c[0].rgbGreen = bi.c[0].rgbBlue = 255;   /* index 0 white */
    SetDIBits(dc, mb, 0, 1, bits, (BITMAPINFO *)&bi, DIB_RGB_COLORS);
    old = SelectObject(dc, mb);
    a = GetPixel(dc, 0, 0);
    b = GetPixel(dc, 7, 0);
    checkv("SetDIBits 1-bit, white first, to monochrome: index 1 is black", a == 0, (long)a);
    checkv("SetDIBits 1-bit, white first, to monochrome: index 0 is white", b == 0xFFFFFF, (long)b);
    SelectObject(dc, old);
    DeleteObject(mb);
    /* Drawn into a DC with a monochrome bitmap, as Qt turns its images
       into pixmaps (StretchDIBits when the DC has RC_STRETCHDIB). */
    mb = CreateBitmap(8, 1, 1, 1, NULL);
    old = SelectObject(dc, mb);
    StretchDIBits(dc, 0, 0, 8, 1, 0, 0, 8, 1, bits, (BITMAPINFO *)&bi, DIB_RGB_COLORS, SRCCOPY);
    a = GetPixel(dc, 0, 0);
    b = GetPixel(dc, 7, 0);
    checkv("StretchDIBits 1-bit, white first, to monochrome: index 1 is black", a == 0, (long)a);
    checkv("StretchDIBits 1-bit, white first, to monochrome: index 0 is white", b == 0xFFFFFF, (long)b);
    SetDIBitsToDevice(dc, 0, 0, 8, 1, 0, 0, 0, 1, bits, (BITMAPINFO *)&bi, DIB_RGB_COLORS);
    a = GetPixel(dc, 0, 0);
    b = GetPixel(dc, 7, 0);
    check("SetDIBitsToDevice 1-bit, white first, to monochrome", a == 0 && b == 0xFFFFFF);
    SelectObject(dc, old);
    DeleteObject(mb);
    /* CreateDIBitmap for a DC with a monochrome bitmap: monochrome. */
    mb = CreateBitmap(8, 1, 1, 1, NULL);
    old = SelectObject(dc, mb);
    cb = CreateDIBitmap(dc, &bi.h, CBM_INIT, bits, (BITMAPINFO *)&bi, DIB_RGB_COLORS);
    SelectObject(dc, old);
    DeleteObject(mb);
    old = SelectObject(dc, cb);
    a = GetPixel(dc, 0, 0);
    b = GetPixel(dc, 7, 0);
    check("CreateDIBitmap 1-bit, white first, for a monochrome DC", a == 0 && b == 0xFFFFFF);
    SelectObject(dc, old);
    DeleteObject(cb);
    /* The same DIB to a colour bitmap: the table's colours. */
    cb = CreateCompatibleBitmap(screen, 8, 1);
    SetDIBits(dc, cb, 0, 1, bits, (BITMAPINFO *)&bi, DIB_RGB_COLORS);
    old = SelectObject(dc, cb);
    a = GetPixel(dc, 0, 0);
    b = GetPixel(dc, 7, 0);
    check("SetDIBits 1-bit, white first, to colour: its colours", a == 0 && b == 0xFFFFFF);
    SelectObject(dc, old);
    DeleteObject(cb);
    DeleteDC(dc);
}

/* The rows of a size x size DC with black in them. */
static int black_rows(HDC dc, int size)
{
    int x, y, n = 0;
    for (y = 0; y < size; y++)
        for (x = 0; x < size; x++)
            if (GetPixel(dc, x, y) == 0) {
                n++;
                break;
            }
    return n;
}

static HFONT rec_font;
static int rec_seen;
static int helv_seen;

static int CALLBACK own_font_rec(HDC dc, HANDLETABLE *t, const ENHMETARECORD *r, int n, LPARAM lp)
{
    if (r->iType == EMR_EXTTEXTOUTW || r->iType == EMR_EXTTEXTOUTA) {
        POINT p[2] = { { 0, 0 }, { 1440, 1440 } };
        LPtoDP(dc, p, 2);
        rec_seen = p[1].x - p[0].x > 80 && p[1].x - p[0].x < 110 && p[1].y - p[0].y > 80 && p[1].y - p[0].y < 110;
        SelectObject(dc, rec_font);
    }
    if (r->iType == EMR_EXTCREATEFONTINDIRECTW && !lstrcmpW(((const EMREXTCREATEFONTINDIRECTW *)r)->elfw.elfLogFont.lfFaceName, L"Helv"))
        helv_seen = 1;
    return PlayEnhMetaFileRecord(dc, t, r, n);
}

static void gdi_checks(void)
{
    HDC screen = GetDC(NULL), mem = CreateCompatibleDC(screen);
    HBITMAP bm = CreateCompatibleBitmap(screen, 16, 16), old;
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    RECT r = { 0, 0, 16, 16 };
    COLORREF c;
    SIZE sz;
    TEXTMETRICA tm;
    HRGN a, b;
    BITMAPINFO bi;
    DWORD *bits = NULL;
    HBITMAP dib;
    HDC mem2;
    BYTE buf[16 * 16 * 4];
    BITMAP bmo;

    check("GetDC(NULL)", screen != NULL);
    check("CreateCompatibleDC", mem != NULL);
    old = SelectObject(mem, bm);
    check("SelectObject (bitmap)", old != NULL);
    FillRect(mem, &r, red);
    c = GetPixel(mem, 5, 5);
    checkv("FillRect then GetPixel is red", c == RGB(255, 0, 0), (long)c);
    SetPixel(mem, 3, 4, RGB(0, 255, 0));
    c = GetPixel(mem, 3, 4);
    checkv("SetPixel / GetPixel", c == RGB(0, 255, 0), (long)c);
    SelectObject(mem, GetStockObject(BLACK_PEN));
    MoveToEx(mem, 0, 10, NULL);
    LineTo(mem, 16, 10);
    c = GetPixel(mem, 8, 10);
    checkv("LineTo draws with the pen", c == RGB(0, 0, 0), (long)c);
    check("GetObject (BITMAP)", GetObjectA(bm, sizeof bmo, &bmo) == sizeof bmo && bmo.bmWidth == 16 && bmo.bmHeight == 16);

    /* GetDIBits: 32 bits per pel, top-down. */
    memset(&bi, 0, sizeof bi);
    bi.bmiHeader.biSize = sizeof bi.bmiHeader;
    bi.bmiHeader.biWidth = 16;
    bi.bmiHeader.biHeight = -16;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    SelectObject(mem, old);
    memset(buf, 0x55, sizeof buf);
    checkv("GetDIBits", GetDIBits(mem, bm, 0, 16, buf, &bi, DIB_RGB_COLORS) == 16, 0);
    checkv("GetDIBits: pel (5,5) red", ((DWORD *)buf)[5 * 16 + 5] == 0x00ff0000 || ((DWORD *)buf)[5 * 16 + 5] == 0xffff0000, (long)((DWORD *)buf)[5 * 16 + 5]);
    checkv("GetDIBits: pel (3,4) green", (((DWORD *)buf)[4 * 16 + 3] & 0xffffff) == 0x0000ff00, (long)((DWORD *)buf)[4 * 16 + 3]);

    /* A DIB section: the program's bits show in the bitmap, and what GDI
       draws shows in the bits. */
    dib = CreateDIBSection(screen, &bi, DIB_RGB_COLORS, (void **)&bits, NULL, 0);
    check("CreateDIBSection", dib != NULL && bits != NULL);
    if (dib && bits) {
        int i;
        for (i = 0; i < 256; i++)
            bits[i] = 0x000000ff; /* blue */
        bits[2 * 16 + 7] = 0x00ffff00; /* (7,2) yellow */
        mem2 = CreateCompatibleDC(screen);
        SelectObject(mem2, dib);
        c = GetPixel(mem2, 0, 0);
        checkv("DIB section: written bits read back (blue)", c == RGB(0, 0, 255), (long)c);
        c = GetPixel(mem2, 7, 2);
        checkv("DIB section: top-down row 2 (yellow)", c == RGB(255, 255, 0), (long)c);
        SelectObject(mem, bm);
        BitBlt(mem, 0, 0, 16, 16, mem2, 0, 0, SRCCOPY);
        c = GetPixel(mem, 7, 2);
        checkv("BitBlt from a DIB section", c == RGB(255, 255, 0), (long)c);
        SetRect(&r, 0, 0, 4, 4);
        FillRect(mem2, &r, red);
        GdiFlush();
        checkv("GDI drawing shows in a DIB section's bits", (bits[1 * 16 + 1] & 0xffffff) == 0x00ff0000, (long)bits[17]);
        DeleteDC(mem2);
        DeleteObject(dib);
    }

    /* MaskBlt: the background ROP where the mask is 0, the foreground
       one where it is 1; MAKEROP4(D, SRCCOPY) as Qt draws its labels,
       with the mask still selected in a DC of its own. */
    {
        HDC ms = CreateCompatibleDC(screen), md = CreateCompatibleDC(screen);
        HBITMAP sb = CreateCompatibleBitmap(screen, 8, 8), mk = CreateBitmap(8, 8, 1, 1, NULL);
        HBRUSH blue = CreateSolidBrush(RGB(0, 0, 255));
        RECT q = {0, 0, 8, 8}, all = {0, 0, 16, 16};
        HGDIOBJ o1 = SelectObject(ms, sb), o2 = SelectObject(md, mk);
        SelectObject(mem, bm);
        FillRect(mem, &all, red);
        FillRect(ms, &q, blue);
        PatBlt(md, 0, 0, 8, 8, WHITENESS);
        PatBlt(md, 0, 0, 4, 8, BLACKNESS);
        check("MaskBlt", MaskBlt(mem, 0, 0, 8, 8, ms, 0, 0, mk, 0, 0, MAKEROP4(0x00AA0029, SRCCOPY)));
        c = GetPixel(mem, 1, 1);
        checkv("MaskBlt: the source where the mask is 0", c == RGB(0, 0, 255), (long)c);
        c = GetPixel(mem, 6, 6);
        checkv("MaskBlt: the target kept where the mask is 1", c == RGB(255, 0, 0), (long)c);
        c = GetPixel(mem, 10, 1);
        checkv("MaskBlt: nothing outside", c == RGB(255, 0, 0), (long)c);
        SelectObject(ms, o1);
        SelectObject(md, o2);
        DeleteDC(ms);
        DeleteDC(md);
        DeleteObject(sb);
        DeleteObject(mk);
        DeleteObject(blue);
    }

    /* A colour DIB on a monochrome bitmap: each pel the nearer of black
       and white (white is 1), as the VCL's glyph cache makes its masks. */
    {
        HDC md = CreateCompatibleDC(screen);
        HBITMAP mk = CreateBitmap(4, 1, 1, 1, NULL);
        HGDIOBJ o = SelectObject(md, mk);
        DWORD pels[4] = {0x00ffffff, 0x00000000, 0x00c0c0c0, 0x00404040};
        BITMAPINFO bi;
        COLORREF w, k, l, d;
        memset(&bi, 0, sizeof bi);
        bi.bmiHeader.biSize = sizeof bi.bmiHeader;
        bi.bmiHeader.biWidth = 4;
        bi.bmiHeader.biHeight = 1;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        StretchDIBits(md, 0, 0, 4, 1, 0, 0, 4, 1, pels, &bi, DIB_RGB_COLORS, SRCCOPY);
        w = GetPixel(md, 0, 0); k = GetPixel(md, 1, 0); l = GetPixel(md, 2, 0); d = GetPixel(md, 3, 0);
        checkv("StretchDIBits to a monochrome bitmap: white, light grey 1; black, dark grey 0",
               w == RGB(255, 255, 255) && k == 0 && l == RGB(255, 255, 255) && d == 0, (long)(w & 1) | (long)(k & 1) << 1 | (long)(l & 1) << 2 | (long)(d & 1) << 3);
        SelectObject(md, o);
        DeleteDC(md);
        DeleteObject(mk);
    }

    /* A font's size is in logical units: drawn scaled by the mapping,
       measured in logical units; and an enhanced metafile enumerated as
       Access does its reports (its own font selected between records). */
    {
        HDC md = CreateCompatibleDC(screen), me;
        HBITMAP b1 = CreateBitmap(200, 200, 1, 1, NULL);
        HFONT big = CreateFontA(-1440, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, "Arial");
        HENHMETAFILE he;
        RECT all = { 0, 0, 200, 200 };
        SIZE e1;
        int rows;
        SelectObject(md, b1);
        PatBlt(md, 0, 0, 200, 200, WHITENESS);
        SetMapMode(md, MM_ANISOTROPIC);
        SetWindowExtEx(md, 1440, 1440, NULL);
        SetViewportExtEx(md, 96, 96, NULL);
        SelectObject(md, big);
        GetTextExtentPoint32A(md, "H", 1, &e1);
        checkv("text measured in logical units", e1.cx > 900 && e1.cx < 1200 && e1.cy > 1440 && e1.cy < 1800, e1.cy);
        TextOutA(md, 0, 0, "H", 1);
        SetMapMode(md, MM_TEXT);
        rows = black_rows(md, 200);
        checkv("text drawn scaled by the mapping", rows > 60 && rows < 76, rows);

        me = CreateEnhMetaFileA(screen, NULL, NULL, NULL);
        SetMapMode(me, MM_ANISOTROPIC);
        SetWindowExtEx(me, 1440, 1440, NULL);
        SetViewportExtEx(me, 96, 96, NULL);
        SelectObject(me, big);
        SetBkMode(me, TRANSPARENT);
        Rectangle(me, 0, 0, 2900, 2900);
        TextOutA(me, 200, 200, "H", 1);
        {
            HFONT helv = CreateFontA(-11, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, "Helv");
            SelectObject(me, SelectObject(me, helv));
            he = CloseEnhMetaFile(me);
            DeleteObject(helv);
        }
        PatBlt(md, 0, 0, 200, 200, WHITENESS);
        rec_font = big;
        rec_seen = 0;
        EnumEnhMetaFile(md, he, own_font_rec, NULL, &all);
        checkv("EnumEnhMetaFile: the DC has the metafile's mapping", rec_seen == 1, rec_seen);
        check("a metafile's font has the face asked for", helv_seen);
        BitBlt(md, 0, 0, 200, 4, NULL, 0, 0, WHITENESS);
        BitBlt(md, 0, 190, 200, 10, NULL, 0, 0, WHITENESS);
        BitBlt(md, 0, 0, 4, 200, NULL, 0, 0, WHITENESS);
        BitBlt(md, 190, 0, 10, 200, NULL, 0, 0, WHITENESS);
        rows = black_rows(md, 200);
        checkv("text of a metafile in a font selected meanwhile", rows > 60 && rows < 80, rows);
        DeleteEnhMetaFile(he);
        DeleteDC(md);
        DeleteObject(b1);
        DeleteObject(big);
    }

    /* SaveDC and RestoreDC: a memory DC's bitmap is part of the state
       (Access draws its record buttons so). */
    {
        HDC md = CreateCompatibleDC(screen);
        HBITMAP b1 = CreateBitmap(4, 4, 1, 1, NULL), b2 = CreateBitmap(8, 8, 1, 1, NULL);
        HGDIOBJ o = GetCurrentObject(md, OBJ_BITMAP);
        SaveDC(md);
        SelectObject(md, b1);
        SaveDC(md);
        SelectObject(md, b2);
        check("RestoreDC selects the bitmap back", RestoreDC(md, -1) && GetCurrentObject(md, OBJ_BITMAP) == (HGDIOBJ)b1);
        check("RestoreDC selects the default bitmap back", RestoreDC(md, -1) && GetCurrentObject(md, OBJ_BITMAP) == o);
        DeleteDC(md);
        DeleteObject(b1);
        DeleteObject(b2);
    }

    /* Text. */
    SelectObject(mem, GetStockObject(SYSTEM_FONT));
    check("GetTextExtentPoint32A", GetTextExtentPoint32A(mem, "Hello", 5, &sz) && sz.cx > 0 && sz.cy > 0);
    check("GetTextMetricsA", GetTextMetricsA(mem, &tm) && tm.tmHeight > 0 && tm.tmAveCharWidth > 0);

    /* FillRgn combines brush and screen as SetROP2 says. */
    {
        HDC md = CreateCompatibleDC(screen);
        HBITMAP bm = CreateCompatibleBitmap(screen, 8, 8), ob = SelectObject(md, bm);
        HBRUSH blue = CreateSolidBrush(RGB(0, 0, 255));
        HRGN rg = CreateRectRgn(0, 0, 4, 8);
        PatBlt(md, 0, 0, 8, 8, WHITENESS);
        SetROP2(md, R2_XORPEN);
        FillRgn(md, rg, blue);
        checkv("FillRgn with R2_XORPEN", GetPixel(md, 1, 1) == RGB(255, 255, 0) && GetPixel(md, 5, 1) == RGB(255, 255, 255), GetPixel(md, 1, 1));
        SetROP2(md, R2_NOT);
        FillRgn(md, rg, blue);
        checkv("FillRgn with R2_NOT", GetPixel(md, 1, 1) == RGB(0, 0, 255), GetPixel(md, 1, 1));
        SetROP2(md, R2_COPYPEN);
        FillRgn(md, rg, GetStockObject(BLACK_BRUSH));
        checkv("FillRgn with R2_COPYPEN", GetPixel(md, 1, 1) == 0, GetPixel(md, 1, 1));
        SelectObject(md, ob);
        DeleteDC(md);
        DeleteObject(bm);
        DeleteObject(blue);
        DeleteObject(rg);
    }

    /* Regions. */
    a = CreateRectRgn(0, 0, 10, 10);
    b = CreateRectRgn(5, 5, 20, 20);
    checkv("CombineRgn RGN_OR", CombineRgn(a, a, b, RGN_OR) == COMPLEXREGION, 0);
    GetRgnBox(a, &r);
    check("GetRgnBox", r.left == 0 && r.top == 0 && r.right == 20 && r.bottom == 20);
    check("PtInRegion", PtInRegion(a, 15, 15) && !PtInRegion(a, 15, 2));
    DeleteObject(a);
    DeleteObject(b);

    DeleteObject(red);
    DeleteDC(mem);
    DeleteObject(bm);
    mono_dib_checks(screen);
    ReleaseDC(NULL, screen);
}

/* SetParent keeps a child's place from its parent's top left (an
 * ActiveX control moves out of a 0-pixel parking window into its form). */
static void setparent_checks(void)
{
    HWND park = CreateWindowA("STATIC", "", WS_POPUP, 0, 0, 0, 0, NULL, NULL, NULL, NULL);
    HWND b = CreateWindowA("BUTTON", "x", WS_CHILD | WS_VISIBLE, 30, 20, 40, 15, park, NULL, NULL, NULL);
    RECT r;
    POINT p = {0, 0};

    check("SetParent: the old parent", SetParent(b, main_wnd) == park);
    GetWindowRect(b, &r);
    ClientToScreen(main_wnd, &p);
    checkv("SetParent: the same place from the new parent's top left", r.left - p.x == 30 && r.top - p.y == 20
        && r.right - r.left == 40 && r.bottom - r.top == 15, (r.top - p.y) * 1000 + (r.left - p.x));
    DestroyWindow(b);
    DestroyWindow(park);
}

/* An owner-drawn item comes with the DC clipped to it, and GetClipRgn
 * gives that clip back: TCheckListBox saves it, clips its check box,
 * then selects the saved region back before it draws the text. */
static int clip_ret = -2, clip_items;
static RECT clip_box, clip_item;
static LRESULT CALLBACK clip_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_DRAWITEM) {
        DRAWITEMSTRUCT *di = (DRAWITEMSTRUCT *)lp;
        HRGN save = CreateRectRgn(0, 0, 0, 0), box;
        HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
        if (di->itemID == 0) {
            clip_ret = GetClipRgn(di->hDC, save);
            GetRgnBox(save, &clip_box);
            clip_item = di->rcItem;
        } else {
            GetClipRgn(di->hDC, save);
        }
        box = CreateRectRgn(di->rcItem.left, di->rcItem.top, di->rcItem.left + 4, di->rcItem.top + 4);
        SelectClipRgn(di->hDC, box);
        DeleteObject(box);
        SelectClipRgn(di->hDC, save);
        DeleteObject(save);
        FillRect(di->hDC, &di->rcItem, red);
        DeleteObject(red);
        clip_items++;
        return TRUE;
    }
    return DefWindowProcA(h, m, wp, lp);
}

static void ownerdraw_clip_checks(void)
{
    WNDCLASSA wc = {0};
    HWND host, lb;
    HDC dc;
    HRGN r = CreateRectRgn(0, 0, 0, 0);
    RECT b;
    COLORREF px;

    dc = GetDC(main_wnd);
    check("GetClipRgn: none at first", GetClipRgn(dc, r) == 0);
    IntersectClipRect(dc, 10, 12, 50, 40);
    check("GetClipRgn: 1 after IntersectClipRect", GetClipRgn(dc, r) == 1);
    GetRgnBox(r, &b);
    checkv("GetClipRgn: the clip rectangle", b.left == 10 && b.top == 12 && b.right == 50 && b.bottom == 40, b.left * 1000 + b.top);
    SelectClipRgn(dc, NULL);
    check("GetClipRgn: none after SelectClipRgn(NULL)", GetClipRgn(dc, r) == 0);
    ReleaseDC(main_wnd, dc);
    DeleteObject(r);

    wc.lpfnWndProc = clip_proc;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "Gui32ClipHost";
    RegisterClassA(&wc);
    host = CreateWindowA("Gui32ClipHost", "", WS_POPUP | WS_VISIBLE, 0, 0, 200, 120, NULL, NULL, wc.hInstance, NULL);
    lb = CreateWindowA("LISTBOX", "", WS_CHILD | WS_VISIBLE | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT,
        0, 0, 150, 100, host, (HMENU)7, wc.hInstance, NULL);
    SendMessageA(lb, LB_ADDSTRING, 0, (LPARAM)"one");
    SendMessageA(lb, LB_ADDSTRING, 0, (LPARAM)"two");
    InvalidateRect(lb, NULL, TRUE);
    UpdateWindow(lb);
    check("owner-drawn list: items drawn", clip_items >= 2);
    check("owner-drawn list: GetClipRgn finds a clip", clip_ret == 1);
    checkv("owner-drawn list: the clip is the item", EqualRect(&clip_box, &clip_item), clip_box.right * 1000 + clip_box.bottom);
    dc = GetDC(lb);
    px = GetPixel(dc, clip_item.right - 3, clip_item.bottom - 2);
    ReleaseDC(lb, dc);
    checkv("owner-drawn list: drawing after the saved clip is put back shows", px == RGB(255, 0, 0), (long)px);
    DestroyWindow(host);
}

/* The built-in icons are real icons: GetIconInfo knows them, and the
 * warning is a yellow triangle with see-through corners (it was a
 * yellow square with an invisible white "!"). */
static void system_icon_checks(void)
{
    HICON w = LoadIconA(NULL, (LPCSTR)IDI_EXCLAMATION);
    ICONINFO ii;
    BITMAP bm = {0};
    HDC screen = GetDC(NULL), mem = CreateCompatibleDC(screen);
    HBITMAP b = CreateCompatibleBitmap(screen, 40, 40), old;
    RECT r = {0, 0, 40, 40};
    COLORREF corner, base;

    check("LoadIcon(IDI_EXCLAMATION)", w != NULL);
    check("GetIconInfo of a built-in icon", GetIconInfo(w, &ii));
    GetObjectA(ii.hbmColor ? ii.hbmColor : ii.hbmMask, sizeof bm, &bm);
    checkv("built-in icon: 32 x 32", bm.bmWidth == 32 && bm.bmHeight == 32, bm.bmWidth * 1000 + bm.bmHeight);
    DeleteObject(ii.hbmMask);
    DeleteObject(ii.hbmColor);
    old = SelectObject(mem, b);
    FillRect(mem, &r, GetStockObject(WHITE_BRUSH));
    DrawIcon(mem, 4, 4, w);
    corner = GetPixel(mem, 5, 5);
    base = GetPixel(mem, 4 + 10, 4 + 26);
    checkv("warning icon: its corner shows what is behind", corner == RGB(255, 255, 255), (long)corner);
    checkv("warning icon: yellow near its base", GetRValue(base) > 200 && GetGValue(base) > 150 && GetBValue(base) < 100, (long)base);
    SelectObject(mem, old);
    DeleteObject(b);
    DeleteDC(mem);
    ReleaseDC(NULL, screen);
}

/* CBN_EDITCHANGE is for what the user types. */
static int combo_notes;

static LRESULT CALLBACK combo_owner(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_COMMAND && LOWORD(w) == 78 && (HIWORD(w) == CBN_EDITCHANGE || HIWORD(w) == CBN_EDITUPDATE))
        combo_notes++;
    return DefWindowProcA(h, m, w, l);
}

static void combo_edit_notes(void)
{
    WNDCLASSA wc = {0};
    HWND p, c;
    char t[16];
    wc.lpfnWndProc = combo_owner;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "Gui32ComboOwner";
    RegisterClassA(&wc);
    p = CreateWindowA("Gui32ComboOwner", "", WS_POPUP, 0, 0, 200, 100, main_wnd, NULL, wc.hInstance, NULL);
    c = CreateWindowA("COMBOBOX", "", WS_CHILD | WS_VISIBLE | CBS_DROPDOWN, 0, 0, 100, 90, p, (HMENU)78, wc.hInstance, NULL);
    SendMessageA(c, CB_ADDSTRING, 0, (LPARAM)"first");
    SetWindowTextA(c, "text");
    SendMessageA(c, CB_SETCURSEL, 0, 0);
    check("no CBN_EDITCHANGE for the program's text", combo_notes == 0 && GetWindowTextA(c, t, sizeof t) == 5);
    SendMessageA(GetWindow(c, GW_CHILD), WM_CHAR, 'x', 1);
    check("but for a typed letter", combo_notes == 2 && GetWindowTextA(c, t, sizeof t) == 1);
    DestroyWindow(p);
}

/* Buttons with a picture, push-like check boxes. */
/* The built-in cursors are not the built-in icons, though IDC_IBEAM and
   IDI_HAND, IDC_CROSS and IDI_EXCLAMATION... have the same numbers. */
static void system_cursors(void)
{
    static const struct { int id, x, y; } c[] = {{32512, 0, 0}, {32513, -1, -1}, {32514, -1, -1}, {32515, 10, 10}, {32516, 4, 0}, {32649, 5, 0}, {32651, 0, 0}, {32648, -1, -1}};
    HDC dc = GetDC(main_wnd);
    ICONINFO ii;
    HCURSOR was;
    int i;
    for (i = 0; i < 8; i++) {
        HCURSOR h = LoadCursorA(NULL, MAKEINTRESOURCEA(c[i].id));
        BOOL ok = h && GetIconInfo(h, &ii);
        check("GetIconInfo of a built-in cursor", ok && !ii.fIcon && (c[i].x < 0 || ((int)ii.xHotspot == c[i].x && (int)ii.yHotspot == c[i].y)));
        if (ok) {
            DeleteObject(ii.hbmMask);
            DeleteObject(ii.hbmColor);
        }
    }
    check("a cursor is not the icon of its number", (HANDLE)LoadCursorA(NULL, MAKEINTRESOURCEA(32515)) != (HANDLE)LoadIconA(NULL, MAKEINTRESOURCEA(32515)));
    check("GetIconInfo of a built-in icon", GetIconInfo(LoadIconA(NULL, MAKEINTRESOURCEA(32515)), &ii) && ii.fIcon);
    was = SetCursor(LoadCursorA(NULL, MAKEINTRESOURCEA(32515)));
    check("SetCursor gives the cursor back", SetCursor(was) == LoadCursorA(NULL, MAKEINTRESOURCEA(32515)));
    /* The cross inverts: a white line on black, nothing beside it. */
    {
        RECT r = {0, 0, 32, 32};
        HDC mem = CreateCompatibleDC(dc);
        HBITMAP bm = CreateCompatibleBitmap(dc, 32, 32);
        HGDIOBJ old = SelectObject(mem, bm);
        FillRect(mem, &r, GetStockObject(BLACK_BRUSH));
        DrawIconEx(mem, 0, 0, LoadCursorA(NULL, MAKEINTRESOURCEA(32515)), 32, 32, 0, NULL, DI_NORMAL);
        check("DrawIconEx draws the cross", GetPixel(mem, 10, 3) == RGB(255, 255, 255) && GetPixel(mem, 3, 10) == RGB(255, 255, 255) && GetPixel(mem, 3, 3) == 0);
        SelectObject(mem, old);
        DeleteObject(bm);
        DeleteDC(mem);
    }
    ReleaseDC(main_wnd, dc);
}

/* A LOGFONT's width is the average character width: the face's own gives
   the face as it is, twice it characters twice as wide and as high. */
/* The raster fonts' cells are Windows' own (VCL scales its forms by
   them), and their opaque background is the cell. */
static void raster_cells(void)
{
    static const struct { const char *face; int size, h, asc, lead, ave; } w[] = {
        {"MS Sans Serif", -11, 13, 11, 2, 5}, {"MS Sans Serif", 13, 13, 11, 2, 5}, {"MS Sans Serif", -13, 16, 13, 3, 7},
        {"MS Sans Serif", -16, 20, 16, 4, 8}, {"MS Sans Serif", -32, 37, 29, 5, 16}, {"MS Serif", -11, 13, 11, 2, 5}, {"MS Serif", -19, 21, 16, 3, 9},
    };
    HDC dc = GetDC(main_wnd), mem = CreateCompatibleDC(dc);
    HBITMAP bm = CreateCompatibleBitmap(dc, 100, 40), obm = SelectObject(mem, bm);
    RECT all = {0, 0, 100, 40};
    int i;
    for (i = 0; i < 7; i++) {
        HFONT f = CreateFontA(w[i].size, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, w[i].face), old = SelectObject(mem, f);
        TEXTMETRICA t;
        SIZE s;
        GetTextMetricsA(mem, &t);
        GetTextExtentPoint32A(mem, "0", 1, &s);
        checkv(w[i].face, t.tmHeight == w[i].h && t.tmAscent == w[i].asc && t.tmInternalLeading == w[i].lead && t.tmAveCharWidth == w[i].ave && s.cy == w[i].h, t.tmHeight);
        FillRect(mem, &all, GetStockObject(WHITE_BRUSH));
        SetBkColor(mem, RGB(255, 0, 0));
        TextOutA(mem, 2, 0, "iii", 3);
        checkv("a raster font's background is its cell", GetPixel(mem, 2, w[i].h - 1) == RGB(255, 0, 0) && GetPixel(mem, 2, w[i].h) == RGB(255, 255, 255), i);
        DeleteObject(SelectObject(mem, old));
    }
    SelectObject(mem, obm);
    DeleteObject(bm);
    DeleteDC(mem);
    ReleaseDC(main_wnd, dc);
}

/* A CS_OWNDC window has one DC, which keeps what was selected into it
   (Word's dialogs select their font when they are made); other windows
   get a fresh one each time. */
static HDC own_erase, own_paint;
static HFONT own_font, own_seen;
static int own_clipped;

static LRESULT CALLBACK own_proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_ERASEBKGND)
        own_erase = (HDC)w;
    if (m == WM_PAINT) {
        PAINTSTRUCT ps;
        RECT all;
        own_paint = BeginPaint(h, &ps);
        own_seen = GetCurrentObject(own_paint, OBJ_FONT);
        GetClientRect(h, &all);
        FillRect(ps.hdc, &all, GetStockObject(BLACK_BRUSH));
        SetTextColor(ps.hdc, RGB(1, 2, 3));
        own_clipped = GetDC(h) == ps.hdc && ReleaseDC(h, ps.hdc);
        EndPaint(h, &ps);
        return 0;
    }
    return DefWindowProcA(h, m, w, l);
}

static void own_dcs(void)
{
    WNDCLASSA wc = {0};
    HWND h, k;
    HDC dc, dc2;
    HRGN rgn;
    RECT part = {0, 0, 20, 20}, box;
    HFONT old;
    wc.lpfnWndProc = own_proc;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "Gui32Own";
    wc.style = CS_OWNDC;
    RegisterClassA(&wc);
    wc.lpfnWndProc = DefWindowProcA;
    wc.lpszClassName = "Gui32NotOwn";
    wc.style = 0;
    RegisterClassA(&wc);
    h = CreateWindowExA(WS_EX_TOPMOST, "Gui32Own", "", WS_POPUP | WS_VISIBLE, 0, 0, 60, 60, NULL, NULL, wc.hInstance, NULL);
    k = CreateWindowA("Gui32NotOwn", "", WS_POPUP, 0, 0, 60, 60, NULL, NULL, wc.hInstance, NULL);
    own_font = CreateFontA(-11, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, "Arial");
    dc = GetDC(h);
    old = SelectObject(dc, own_font);
    SetTextColor(dc, RGB(9, 8, 7));
    check("ReleaseDC of a CS_OWNDC window's DC", ReleaseDC(h, dc) == 1);
    dc2 = GetDC(h);
    check("a CS_OWNDC window keeps its DC", dc2 == dc && GetCurrentObject(dc2, OBJ_FONT) == own_font && GetTextColor(dc2) == RGB(9, 8, 7));
    check("with DCX_CACHE it gives another", (dc2 = GetDCEx(h, NULL, DCX_CACHE)) != dc && GetCurrentObject(dc2, OBJ_FONT) != own_font);
    ReleaseDC(h, dc2);
    UpdateWindow(h);
    own_erase = own_paint = NULL;
    InvalidateRect(h, &part, TRUE);
    SetPixel(dc, 40, 40, RGB(255, 255, 255));
    UpdateWindow(h);
    check("BeginPaint gives it too", own_paint == dc && own_erase == dc && own_seen == own_font && own_clipped);
    check("within the update region", GetPixel(dc, 5, 5) == 0 && GetPixel(dc, 40, 40) == RGB(255, 255, 255));
    check("and keeps what painting set", GetTextColor(dc) == RGB(1, 2, 3) && GetCurrentObject(dc, OBJ_FONT) == own_font);
    rgn = CreateRectRgn(10, 10, 30, 30);
    SelectClipRgn(dc, rgn);
    DeleteObject(rgn);
    InvalidateRect(h, NULL, TRUE);
    SetPixel(dc, 15, 15, RGB(255, 0, 0));
    UpdateWindow(h);
    check("its clip region lasts", GetClipBox(dc, &box) == SIMPLEREGION && box.left == 10 && box.top == 10 && box.right == 30 && box.bottom == 30);
    check("while painting too", GetPixel(dc, 15, 15) == 0);
    SelectClipRgn(dc, NULL);
    SetWindowPos(h, NULL, 0, 0, 80, 90, SWP_NOMOVE | SWP_NOZORDER);
    SetPixel(dc, 70, 80, RGB(0, 255, 0));
    check("and it follows the window's size", GetPixel(dc, 70, 80) == RGB(0, 255, 0));
    SelectObject(dc, old);
    dc2 = GetDC(k);
    SelectObject(dc2, own_font);
    ReleaseDC(k, dc2);
    dc2 = GetDC(k);
    check("other windows' DCs start afresh", GetCurrentObject(dc2, OBJ_FONT) != own_font);
    ReleaseDC(k, dc2);
    DestroyWindow(h);
    check("it goes with its window", GetCurrentObject(dc, OBJ_FONT) == NULL);
    DestroyWindow(k);
    DeleteObject(own_font);
}

/* ScrollDC copies only what can be seen: what a window above covers is
   not moved and is in the update region (the Office Assistant over
   Excel's sheet). */
static void scroll_dc(void)
{
    WNDCLASSA wc = {0};
    HWND h, top;
    HDC dc;
    HRGN upd = CreateRectRgn(0, 0, 0, 0);
    RECT r = {0, 0, 100, 100}, u, c;
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0)), blue = CreateSolidBrush(RGB(0, 0, 255));
    wc.lpfnWndProc = DefWindowProcA;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "Gui32Scroll";
    RegisterClassA(&wc);
    h = CreateWindowExA(WS_EX_TOPMOST, "Gui32Scroll", "", WS_POPUP | WS_VISIBLE, 0, 0, 100, 100, NULL, NULL, wc.hInstance, NULL);
    UpdateWindow(h);
    dc = GetDC(h);
    FillRect(dc, &r, red);
    SetPixel(dc, 5, 50, RGB(0, 255, 0));
    ScrollDC(dc, 0, -20, &r, &r, upd, &u);
    check("ScrollDC moves the pels", GetPixel(dc, 5, 30) == RGB(0, 255, 0));
    check("and tells what is uncovered", u.left == 0 && u.top == 80 && u.right == 100 && u.bottom == 100 && PtInRegion(upd, 50, 90) && !PtInRegion(upd, 50, 70));
    FillRect(dc, &r, red);
    top = CreateWindowExA(WS_EX_TOPMOST, "Gui32Scroll", "", WS_POPUP | WS_VISIBLE, 60, 60, 20, 20, NULL, NULL, wc.hInstance, NULL);
    UpdateWindow(top);
    {
        HDC t = GetDC(top);
        FillRect(t, &r, blue);
        ReleaseDC(top, t);
    }
    UpdateWindow(h);
    ScrollDC(dc, 0, -30, &r, &r, upd, &u);
    check("ScrollDC leaves a window above out", GetPixel(dc, 65, 35) == RGB(255, 0, 0));
    check("and has its place in the update region", PtInRegion(upd, 65, 35) && PtInRegion(upd, 50, 90) && !PtInRegion(upd, 50, 35) && !PtInRegion(upd, 65, 65) && u.top == 30);
    ValidateRect(h, NULL);
    c.left = 20, c.top = 50, c.right = 30, c.bottom = 60;
    InvalidateRect(h, &c, FALSE);
    ScrollDC(dc, 0, -30, &r, &r, upd, &u);
    check("ScrollDC leaves out what is to be painted", PtInRegion(upd, 25, 25) && !PtInRegion(upd, 35, 25));
    ValidateRect(h, NULL);
    c.left = 0, c.top = 0, c.right = 100, c.bottom = 20;
    ScrollDC(dc, 0, 5, &r, &c, upd, &u);
    check("ScrollDC within a clip rectangle", u.left == 0 && u.top == 0 && u.right == 100 && u.bottom == 5);
    SetViewportOrgEx(dc, 10, 10, NULL);
    SetPixel(dc, 0, 0, RGB(0, 255, 0));
    c.left = -10, c.top = -10, c.right = 40, c.bottom = 40;
    ScrollDC(dc, 3, 4, &c, &c, upd, &u);
    check("ScrollDC in logical units", GetPixel(dc, 3, 4) == RGB(0, 255, 0) && u.left == -10 && u.top == -10 && PtInRegion(upd, 1, 1));
    ReleaseDC(h, dc);
    DestroyWindow(top);
    DestroyWindow(h);
    DeleteObject(upd);
    DeleteObject(red);
    DeleteObject(blue);
}

static void font_widths(void)
{
    static const char *faces[] = {"Arial", "Times New Roman", "Courier New"};
    static const int sizes[] = {-16, -42, -300};
    HDC dc = GetDC(main_wnd);
    int i, k;
    for (i = 0; i < 3; i++)
        for (k = 0; k < 3; k++) {
            HFONT f = CreateFontA(sizes[k], 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, faces[i]), f1, f2, old;
            TEXTMETRICA t, t1, t2;
            SIZE s, s1, s2;
            old = SelectObject(dc, f);
            GetTextMetricsA(dc, &t);
            GetTextExtentPoint32A(dc, "Home page", 9, &s);
            f1 = CreateFontA(sizes[k], t.tmAveCharWidth, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, faces[i]);
            f2 = CreateFontA(sizes[k], 2 * t.tmAveCharWidth, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, faces[i]);
            SelectObject(dc, f1);
            GetTextMetricsA(dc, &t1);
            GetTextExtentPoint32A(dc, "Home page", 9, &s1);
            SelectObject(dc, f2);
            GetTextMetricsA(dc, &t2);
            GetTextExtentPoint32A(dc, "Home page", 9, &s2);
            SelectObject(dc, old);
            check("a font of its own average width is itself", s1.cx == s.cx && t1.tmAveCharWidth == t.tmAveCharWidth && t1.tmHeight == t.tmHeight);
            check("a font twice as wide", abs(s2.cx - 2 * s.cx) <= 12 && abs(t2.tmAveCharWidth - 2 * t.tmAveCharWidth) <= 2 && abs(t2.tmHeight - t.tmHeight) <= 2);
            if (abs(s2.cx - 2 * s.cx) > 12 || abs(t2.tmHeight - t.tmHeight) > 2 || s1.cx != s.cx)
                printf("%s %d: %ld %ld %ld ave %ld %ld %ld high %ld %ld %ld\n", faces[i], sizes[k], s.cx, s1.cx, s2.cx, t.tmAveCharWidth, t1.tmAveCharWidth, t2.tmAveCharWidth, t.tmHeight, t1.tmHeight, t2.tmHeight);
            DeleteObject(f);
            DeleteObject(f1);
            DeleteObject(f2);
        }
    ReleaseDC(main_wnd, dc);
}

static void button_styles(void)
{
    HWND b = CreateWindowA("BUTTON", "", WS_CHILD | WS_VISIBLE | BS_BITMAP, 0, 0, 40, 30, main_wnd, (HMENU)77, NULL, NULL);
    HDC dc = GetDC(b), mem;
    HBITMAP bm = CreateCompatibleBitmap(dc, 10, 10);
    RECT r = {0, 0, 10, 10};
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    HGDIOBJ old;
    mem = CreateCompatibleDC(dc);
    old = SelectObject(mem, bm);
    FillRect(mem, &r, red);
    SelectObject(mem, old);
    DeleteDC(mem);
    DeleteObject(red);
    check("BM_SETIMAGE", SendMessageA(b, BM_SETIMAGE, IMAGE_BITMAP, (LPARAM)bm) == 0 && SendMessageA(b, BM_GETIMAGE, IMAGE_BITMAP, 0) == (LRESULT)bm);
    UpdateWindow(b);
    check("a picture button shows it in the middle", GetPixel(dc, 20, 15) == RGB(255, 0, 0) && GetPixel(dc, 10, 15) != RGB(255, 0, 0));
    SendMessageA(b, BM_SETSTYLE, BS_DEFPUSHBUTTON, TRUE);
    UpdateWindow(b);
    check("BM_SETSTYLE leaves BS_BITMAP", (GetWindowLongA(b, GWL_STYLE) & 0xffff) == (BS_BITMAP | BS_DEFPUSHBUTTON) && GetPixel(dc, 20, 15) == RGB(255, 0, 0));
    EnableWindow(b, FALSE);
    UpdateWindow(b);
    check("a disabled one is grey", GetPixel(dc, 20, 15) == GetSysColor(COLOR_BTNSHADOW));
    ReleaseDC(b, dc);
    DestroyWindow(b);
    DeleteObject(bm);
    b = CreateWindowA("BUTTON", "", WS_CHILD | WS_VISIBLE | BS_AUTOCHECKBOX | BS_PUSHLIKE, 0, 0, 40, 30, main_wnd, (HMENU)77, NULL, NULL);
    dc = GetDC(b);
    UpdateWindow(b);
    {
        COLORREF up = GetPixel(dc, 10, 1), down;
        SendMessageA(b, BM_CLICK, 0, 0);
        UpdateWindow(b);
        down = GetPixel(dc, 10, 1);
        check("a push-like check box is down while checked", up == RGB(255, 255, 255) && down == GetSysColor(COLOR_BTNSHADOW) && SendMessageA(b, BM_GETCHECK, 0, 0) == 1);
    }
    ReleaseDC(b, dc);
    DestroyWindow(b);
}

/* A checked check box shows a tick, not an X: the tick's first column
 * is low in the box, where an X's arm is high. */
static void tick_checks(void)
{
    HWND b = CreateWindowA("BUTTON", "tick", WS_CHILD | WS_VISIBLE | BS_CHECKBOX, 0, 0, 100, 19, main_wnd, NULL, NULL, NULL);
    HDC dc;
    COLORREF high, low;

    SendMessageA(b, BM_SETCHECK, BST_CHECKED, 0);
    UpdateWindow(b);
    dc = GetDC(b);
    high = GetPixel(dc, 3, 3 + 3);
    low = GetPixel(dc, 3, 3 + 6);
    ReleaseDC(b, dc);
    checkv("check box: a tick's first column is low", low == RGB(0, 0, 0), (long)low);
    checkv("check box: no X arm at the top left", high != RGB(0, 0, 0), (long)high);
    DestroyWindow(b);
}

static void user_checks(void)
{
    char t[100];
    WCHAR wt[100];
    RECT r, w;
    POINT p = { 5, 7 };
    HMENU menu, sub;
    HWND child, wchild, sb;
    WNDCLASSW wc;
    SCROLLINFO si;
    MSG msg;
    HANDLE th;
    DWORD code = 0;

    setparent_checks();
    ownerdraw_clip_checks();
    system_icon_checks();
    tick_checks();
    button_styles();
    font_widths();
    raster_cells();
    own_dcs();
    scroll_dc();
    system_cursors();
    combo_edit_notes();
    check("WM_CREATE", got_create == 1);
    check("CREATESTRUCT lpCreateParams", create_param == 0x5150);
    check("CREATESTRUCT lpszName", got_create_param);
    GetWindowTextA(main_wnd, t, sizeof t);
    check("GetWindowTextA", strcmp(t, "GUI32 test") == 0);
    SetWindowTextA(main_wnd, "GUI32 title");
    GetWindowTextA(main_wnd, t, sizeof t);
    check("SetWindowTextA", strcmp(t, "GUI32 title") == 0);
    check("GetWindowTextLengthA", GetWindowTextLengthA(main_wnd) == 11);
    GetWindowTextW(main_wnd, wt, 100);
    check("GetWindowTextW", lstrcmpW(wt, L"GUI32 title") == 0);
    GetClientRect(main_wnd, &r);
    GetWindowRect(main_wnd, &w);
    checkv("GetClientRect", r.right > 100 && r.bottom > 100, r.right);
    check("GetWindowRect is bigger", w.right - w.left > r.right && w.bottom - w.top > r.bottom);
    ClientToScreen(main_wnd, &p);
    ScreenToClient(main_wnd, &p);
    check("ClientToScreen / ScreenToClient", p.x == 5 && p.y == 7);
    SetWindowLongPtrA(main_wnd, GWLP_USERDATA, 0x1234);
    check("GWL_USERDATA", GetWindowLongPtrA(main_wnd, GWLP_USERDATA) == 0x1234);
    SetWindowLongA(main_wnd, 4, 0xabcd);
    check("window extra bytes", GetWindowLongA(main_wnd, 4) == 0xabcd);
    check("GetWindowLong GWL_STYLE", (GetWindowLongA(main_wnd, GWL_STYLE) & WS_CAPTION) == WS_CAPTION);

    /* Subclassing. */
    old_proc = (WNDPROC)SetWindowLongPtrA(main_wnd, GWLP_WNDPROC, (LONG_PTR)sub_proc);
    check("SetWindowLong GWL_WNDPROC gives the old one", old_proc == main_proc);
    SendMessageA(main_wnd, WM_USER + 1, 0, 0);
    check("subclass procedure gets messages", sub_seen == 1);
    SetWindowLongPtrA(main_wnd, GWLP_WNDPROC, (LONG_PTR)old_proc);

    /* Child windows. */
    child = CreateWindowExA(0, "GUI32Child", "child", WS_CHILD | WS_VISIBLE, 10, 150, 100, 40, main_wnd, (HMENU)101, inst, NULL);
    check("child window", child != NULL);
    check("GetParent", GetParent(child) == main_wnd);
    check("GetDlgItem", GetDlgItem(main_wnd, 101) == child);
    check("GetDlgCtrlID", GetDlgCtrlID(child) == 101);
    check("IsChild", IsChild(main_wnd, child));
    GetWindowRect(child, &w);
    p.x = w.left;
    p.y = w.top;
    ScreenToClient(main_wnd, &p);
    checkv("child placed at (10,150)", p.x == 10 && p.y == 150, p.y);

    /* A W window: its procedure gets W text. */
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = w_proc;
    wc.hInstance = inst;
    wc.lpszClassName = L"GUI32Wide";
    check("RegisterClassW", RegisterClassW(&wc) != 0);
    wchild = CreateWindowExW(0, L"GUI32Wide", L"wide", WS_CHILD, 0, 0, 10, 10, main_wnd, NULL, inst, NULL);
    check("CreateWindowExW", wchild != NULL);
    check("IsWindowUnicode", IsWindowUnicode(wchild) && !IsWindowUnicode(main_wnd));
    SendMessageA(wchild, WM_SETTEXT, 0, (LPARAM) "from A");
    check("A text reaches a W procedure as W", w_settext_ok && lstrcmpW(w_seen, L"from A") == 0);
    GetWindowTextA(wchild, t, sizeof t);
    check("GetWindowTextA of a W window", strcmp(t, "from A") == 0);

    /* Scroll bars. */
    sb = CreateWindowExA(0, "GUI32Child", "", WS_CHILD | WS_VSCROLL, 200, 150, 50, 80, main_wnd, NULL, inst, NULL);
    si.cbSize = sizeof si;
    si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
    si.nMin = 0;
    si.nMax = 99;
    si.nPage = 10;
    si.nPos = 95;
    SetScrollInfo(sb, SB_VERT, &si, TRUE);
    memset(&si, 0, sizeof si);
    si.cbSize = sizeof si;
    si.fMask = SIF_ALL;
    GetScrollInfo(sb, SB_VERT, &si);
    checkv("SetScrollInfo / GetScrollInfo (position kept below max - page)", si.nMax == 99 && si.nPage == 10 && si.nPos == 90, si.nPos);

    /* Menus from the resources. */
    menu = GetMenu(main_wnd);
    check("GetMenu (the class's menu)", menu != NULL);
    checkv("GetMenuItemCount", GetMenuItemCount(menu) == 2, GetMenuItemCount(menu));
    sub = GetSubMenu(menu, 0);
    check("GetSubMenu", sub != NULL);
    GetMenuStringA(sub, IDM_HELLO, t, sizeof t, MF_BYCOMMAND);
    check("GetMenuStringA", strcmp(t, "&Hello") == 0);
    EnableMenuItem(menu, IDM_EXIT, MF_BYCOMMAND | MF_GRAYED);
    check("EnableMenuItem / GetMenuState", (GetMenuState(menu, IDM_EXIT, MF_BYCOMMAND) & MF_GRAYED) != 0);
    CheckMenuItem(menu, IDM_HELLO, MF_BYCOMMAND | MF_CHECKED);
    check("CheckMenuItem", (GetMenuState(menu, IDM_HELLO, MF_BYCOMMAND) & MF_CHECKED) != 0);
    check("AppendMenuA", AppendMenuA(sub, MF_STRING, 300, "&Added"));
    checkv("item count after AppendMenu", GetMenuItemCount(sub) == 4, GetMenuItemCount(sub));
    check("LoadAcceleratorsA", LoadAcceleratorsA(inst, MAKEINTRESOURCEA(IDA_MAIN)) != NULL);
    SendMessageA(main_wnd, WM_COMMAND, IDM_HELLO, 0);
    check("WM_COMMAND", got_command == 1);

    /* Strings. */
    LoadStringA(inst, IDS_HELLO, t, sizeof t);
    check("LoadStringA", strcmp(t, "Hello, resources") == 0);
    LoadStringW(inst, IDS_HELLO, wt, 100);
    check("LoadStringW", lstrcmpW(wt, L"Hello, resources") == 0);
    check("LoadIconA (the program's)", LoadIconA(inst, MAKEINTRESOURCEA(IDI_MAIN)) != NULL);
    check("LoadCursorA (IDC_ARROW)", LoadCursorA(NULL, IDC_ARROW) != NULL);

    /* Posting, the message loop, timers. */
    PostMessageA(main_wnd, WM_USER + 2, 5, 6);
    check("PeekMessage finds a posted message", PeekMessageA(&msg, main_wnd, WM_USER + 2, WM_USER + 2, PM_NOREMOVE) && msg.message == WM_USER + 2);
    pump(100);
    check("posted message dispatched", got_user2 == 1);
    SetTimer(main_wnd, 7, 30, NULL);
    pump(400);
    KillTimer(main_wnd, 7);
    checkv("WM_TIMER", got_timer > 0, got_timer);
    checkv("WM_PAINT", got_paint > 0, got_paint);
    check("WM_SIZE", got_size > 0);
    PostThreadMessageA(GetCurrentThreadId(), WM_USER + 9, 1, 2);
    check("PostThreadMessage", PeekMessageA(&msg, NULL, WM_USER + 9, WM_USER + 9, PM_REMOVE) && msg.hwnd == NULL && msg.wParam == 1);

    /* Another thread's SendMessage runs on the window's thread. */
    th = CreateThread(NULL, 0, sender, NULL, 0, NULL);
    pump(300);
    WaitForSingleObject(th, 2000);
    GetExitCodeThread(th, &code);
    CloseHandle(th);
    checkv("SendMessage from another thread: on the window's thread", proc_tid == main_tid, (long)proc_tid);
    checkv("SendMessage from another thread: the result", code == 0x1234, (long)code);

    /* The clipboard. */
    if (OpenClipboard(main_wnd)) {
        HGLOBAL g = GlobalAlloc(GMEM_MOVEABLE, 6);
        HANDLE d;
        memcpy(GlobalLock(g), "clip!", 6);
        GlobalUnlock(g);
        EmptyClipboard();
        SetClipboardData(CF_TEXT, g);
        d = GetClipboardData(CF_TEXT);
        check("clipboard text", d && strcmp((char *)GlobalLock(d), "clip!") == 0);
        CloseClipboard();
    } else {
        check("OpenClipboard", 0);
    }

    check("GetSystemMetrics(SM_CXSCREEN)", GetSystemMetrics(SM_CXSCREEN) > 0);
    check("GetSysColor(COLOR_WINDOW)", GetSysColor(COLOR_WINDOW) == RGB(255, 255, 255));
    r.left = 0, r.top = 0, r.right = 100, r.bottom = 100;
    AdjustWindowRect(&r, WS_OVERLAPPEDWINDOW, TRUE);
    check("AdjustWindowRect", r.left < 0 && r.top < -10 && r.right > 100);

    DestroyWindow(child);
    check("IsWindow after DestroyWindow", !IsWindow(child));
}

/* ---- A program's own non-client area (WM_NCCALCSIZE, WM_NCPAINT),
 * as VCL's BorderWidth, bevels and tool window edges are ---- */

static int nc_inset = 3, nc_paints;
static COLORREF nc_seen;

static LRESULT CALLBACK nc_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_NCCALCSIZE) {
        LRESULT r = DefWindowProcA(h, m, wp, lp);
        InflateRect((RECT *)lp, -nc_inset, -nc_inset);
        return r;
    }
    if (m == WM_NCPAINT) {
        HDC dc = GetWindowDC(h);
        RECT r;
        HBRUSH b = CreateSolidBrush(RGB(255, 0, 0));
        GetWindowRect(h, &r);
        OffsetRect(&r, -r.left, -r.top);
        FillRect(dc, &r, b);
        nc_seen = GetPixel(dc, 1, 1);
        DeleteObject(b);
        ReleaseDC(h, dc);
        nc_paints++;
        return 0;
    }
    return DefWindowProcA(h, m, wp, lp);
}

static void nc_checks(void)
{
    WNDCLASSA wc;
    HWND h, b;
    RECT r, w;
    POINT p = { 0, 0 };
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = nc_proc;
    wc.hInstance = inst;
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = "Gui32Nc";
    RegisterClassA(&wc);
    h = CreateWindowExA(0, "Gui32Nc", "", WS_CHILD | WS_VISIBLE, 10, 10, 100, 60, main_wnd, NULL, inst, NULL);
    GetClientRect(h, &r);
    checkv("WM_NCCALCSIZE: the client area is what the program left", r.right == 94 && r.bottom == 54, r.right * 1000 + r.bottom);
    GetWindowRect(h, &w);
    ClientToScreen(h, &p);
    checkv("WM_NCCALCSIZE: the client is inset", p.x - w.left == 3 && p.y - w.top == 3, (p.x - w.left) * 100 + p.y - w.top);
    UpdateWindow(h);
    pump(200);
    check("WM_NCPAINT, painted with GetWindowDC", nc_paints > 0 && nc_seen == RGB(255, 0, 0));
    nc_inset = 5;
    SetWindowPos(h, 0, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
    GetClientRect(h, &r);
    checkv("SWP_FRAMECHANGED: WM_NCCALCSIZE again", r.right == 90 && r.bottom == 50, r.right * 1000 + r.bottom);
    MoveWindow(h, 10, 10, 120, 80, TRUE);
    GetClientRect(h, &r);
    checkv("resized: the inset stays", r.right == 110 && r.bottom == 70, r.right * 1000 + r.bottom);
    DestroyWindow(h);
    /* DefWindowProc's WM_NCCALCSIZE takes off a border. */
    b = CreateWindowExA(0, "Gui32Nc", "", WS_CHILD | WS_BORDER, 10, 10, 100, 60, main_wnd, NULL, inst, NULL);
    r.left = 0, r.top = 0, r.right = 100, r.bottom = 60;
    DefWindowProcA(b, WM_NCCALCSIZE, FALSE, (LPARAM)&r);
    checkv("DefWindowProc WM_NCCALCSIZE: WS_BORDER", r.left == 1 && r.top == 1 && r.right == 99 && r.bottom == 59, r.left * 1000 + r.right);
    DestroyWindow(b);
    /* A rectangle's outline ends left of and above its right and bottom
     * coordinates: drawn round a child on its parent (clipped out), none
     * of it shows beside the child (Delphi's designer draws one round a
     * control it selects). */
    {
        HWND p = CreateWindowExA(0, "Gui32Nc", "", WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, 300, 60, main_wnd, NULL, inst, NULL);
        HWND k = CreateWindowExA(0, "STATIC", "", WS_CHILD | WS_VISIBLE | SS_WHITERECT, 9, 9, 250, 27, p, NULL, inst, NULL);
        HDC dc;
        HBRUSH grey = CreateSolidBrush(RGB(128, 128, 128));
        RECT all = { 0, 0, 300, 60 };
        COLORREF right, below, edge;
        UpdateWindow(p);
        pump(100);
        dc = GetDC(p);
        FillRect(dc, &all, grey);
        SelectObject(dc, GetStockObject(BLACK_PEN));
        SelectObject(dc, GetStockObject(NULL_BRUSH));
        Rectangle(dc, 10, 10, 259, 36);
        right = GetPixel(dc, 259, 20);
        below = GetPixel(dc, 100, 36);
        edge = GetPixel(dc, 258, 20);
        ReleaseDC(p, dc);
        checkv("Rectangle's right edge is r - 1 (clipped by the child)", right == RGB(128, 128, 128) && edge == RGB(255, 255, 255), (long)right);
        checkv("Rectangle's bottom edge is b - 1", below == RGB(128, 128, 128), (long)below);
        DeleteObject(grey);
        DestroyWindow(k);
        DestroyWindow(p);
    }
    /* Win32's EM_SETSEL does not scroll the caret into view (Delphi's
     * Object Inspector selects all of a long value: its start shows);
     * EM_SCROLLCARET does. */
    {
        HWND e = CreateWindowExA(0, "EDIT", "A value much too long for the box it is in", WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL, 0, 0, 60, 20, main_wnd, NULL, inst, NULL);
        LRESULT before, after, scrolled;
        SetFocus(e);
        before = SendMessageA(e, EM_POSFROMCHAR, 0, 0);
        SendMessageA(e, EM_SETSEL, 0, -1);
        after = SendMessageA(e, EM_POSFROMCHAR, 0, 0);
        SendMessageA(e, EM_SCROLLCARET, 0, 0);
        scrolled = SendMessageA(e, EM_POSFROMCHAR, 0, 0);
        checkv("EM_SETSEL(0, -1) leaves the start in view", (short)LOWORD(after) == (short)LOWORD(before), (long)(short)LOWORD(after));
        checkv("EM_SCROLLCARET scrolls to the caret", (short)LOWORD(scrolled) < (short)LOWORD(before), (long)(short)LOWORD(scrolled));
        SetFocus(main_wnd);
        DestroyWindow(e);
    }
    /* Keys to characters (Delphi's editor key bindings): ToAscii with a
     * key state; VkKeyScan of punctuation. */
    {
        BYTE ks[256];
        WORD w = 0;
        int n;
        memset(ks, 0, sizeof ks);
        n = ToAscii('A', 0x1e, ks, &w, 0);
        checkv("ToAscii('A')", n == 1 && w == 'a', (long)w);
        ks[VK_SHIFT] = 0x80;
        n = ToAscii(0xba, 0x27, ks, &w, 0);
        checkv("ToAscii(VK_OEM_1, Shift) is ':'", n == 1 && w == ':', (long)w);
        ks[VK_SHIFT] = 0;
        ks[VK_CONTROL] = 0x80;
        n = ToAscii('C', 0x2e, ks, &w, 0);
        checkv("ToAscii(Ctrl+C) is 3", n == 1 && w == 3, (long)w);
        n = ToAscii(VK_F1, 0x3b, ks, &w, 0);
        check("ToAscii(F1): no character", n == 0);
        checkv("VkKeyScanA(':') is Shift+VK_OEM_1", VkKeyScanA(':') == 0x1ba, (long)VkKeyScanA(':'));
    }
    /* LB_SETCOUNT: a no-data list box has as many items as it is told
     * (Delphi's Code Insight list); other list boxes refuse. */
    {
        HWND nd = CreateWindowExA(0, "LISTBOX", "", WS_CHILD | LBS_NODATA | LBS_OWNERDRAWFIXED, 0, 0, 100, 100, main_wnd, NULL, inst, NULL);
        HWND pl = CreateWindowExA(0, "LISTBOX", "", WS_CHILD, 0, 0, 100, 100, main_wnd, NULL, inst, NULL);
        check("LB_SETCOUNT of a no-data list box", SendMessageA(nd, LB_SETCOUNT, 464, 0) == 0 && SendMessageA(nd, LB_GETCOUNT, 0, 0) == 464);
        check("LB_SETCOUNT of another is LB_ERR", SendMessageA(pl, LB_SETCOUNT, 5, 0) == LB_ERR && SendMessageA(pl, LB_GETCOUNT, 0, 0) == 0);
        DestroyWindow(nd);
        DestroyWindow(pl);
    }
    /* SetROP2 applies to the pen: an R2_XORPEN outline drawn twice is
     * gone (Delphi's designer), R2_NOT inverts. */
    {
        HDC screen = GetDC(NULL), mem = CreateCompatibleDC(screen);
        HBITMAP bm = CreateCompatibleBitmap(screen, 32, 32), old;
        HBRUSH silver = CreateSolidBrush(RGB(192, 192, 192));
        HPEN grey = CreatePen(PS_SOLID, 1, RGB(128, 128, 128));
        RECT all = { 0, 0, 32, 32 };
        COLORREF once, twice, inv;
        old = SelectObject(mem, bm);
        FillRect(mem, &all, silver);
        SelectObject(mem, grey);
        SelectObject(mem, GetStockObject(NULL_BRUSH));
        SetROP2(mem, R2_XORPEN);
        Rectangle(mem, 2, 2, 20, 20);
        once = GetPixel(mem, 2, 10);
        Rectangle(mem, 2, 2, 20, 20);
        twice = GetPixel(mem, 2, 10);
        SetROP2(mem, R2_NOT);
        MoveToEx(mem, 0, 25, NULL);
        LineTo(mem, 10, 25);
        inv = GetPixel(mem, 5, 25);
        SetROP2(mem, R2_COPYPEN);
        checkv("R2_XORPEN Rectangle: pen XOR screen", once == RGB(64, 64, 64), (long)once);
        checkv("R2_XORPEN Rectangle twice: gone", twice == RGB(192, 192, 192), (long)twice);
        checkv("R2_NOT LineTo inverts", inv == RGB(63, 63, 63), (long)inv);
        SelectObject(mem, old);
        DeleteObject(bm);
        DeleteObject(grey);
        DeleteObject(silver);
        DeleteDC(mem);
        ReleaseDC(NULL, screen);
    }
}

/* ---- Printing ---- */

static int abort_calls;

static BOOL CALLBACK abort_proc(HDC hdc, int err)
{
    (void)hdc;
    (void)err;
    abort_calls++;
    return TRUE;
}

static void print_checks(void)
{
    PRINTDLGA pd;
    DOCINFOA di;
    DEVNAMES *dn;
    char b[64];
    memset(&pd, 0, sizeof pd);
    pd.lStructSize = sizeof pd;
    pd.hwndOwner = main_wnd;
    pd.Flags = PD_RETURNDEFAULT | PD_RETURNDC;
    check("PrintDlgA (PD_RETURNDEFAULT | PD_RETURNDC)", PrintDlgA(&pd) && pd.hDC != NULL);
    dn = (DEVNAMES *)GlobalLock(pd.hDevNames);
    check("hDevNames: the driver and port", dn != NULL && strcmp((char *)dn + dn->wDriverOffset, "PSCRIPT") == 0 && strchr((char *)dn + dn->wOutputOffset, ':') != NULL);
    GlobalUnlock(pd.hDevNames);
    {
        DEVMODEA *dm = (DEVMODEA *)GlobalLock(pd.hDevMode);
        check("hDevMode: a DEVMODEA", dm != NULL && dm->dmSize == sizeof(DEVMODEA) && (dm->dmFields & DM_ORIENTATION));
        GlobalUnlock(pd.hDevMode);
    }
    checkv("GetDeviceCaps (a printer: TECHNOLOGY, LOGPIXELSY)", GetDeviceCaps(pd.hDC, TECHNOLOGY) == DT_RASPRINTER && GetDeviceCaps(pd.hDC, LOGPIXELSY) == 300, GetDeviceCaps(pd.hDC, HORZRES));
    check("SetAbortProc", SetAbortProc(pd.hDC, abort_proc) > 0);
    memset(&di, 0, sizeof di);
    di.cbSize = sizeof di;
    di.lpszDocName = "GUI32 page";
    check("StartDocA", StartDocA(pd.hDC, &di) > 0);
    check("StartPage", StartPage(pd.hDC) > 0);
    snprintf(b, sizeof b, "GUI32 printed this.");
    check("TextOut on a printer", TextOutA(pd.hDC, 300, 300, b, (int)strlen(b)));
    Rectangle(pd.hDC, 300, 400, 1200, 900);
    check("EndPage (the abort procedure is asked)", EndPage(pd.hDC) > 0 && abort_calls == 1);
    check("EndDoc", EndDoc(pd.hDC) > 0);
    check("DeleteDC (a printer)", DeleteDC(pd.hDC));
    GlobalFree(pd.hDevMode);
    GlobalFree(pd.hDevNames);
    /* WINSPOOL: the printers, as Delphi's TPrinter finds them. */
    {
        DWORD need = 0, n = 0, sz = sizeof b;
        BYTE buf[2048];
        HANDLE hp = NULL;
        PRINTER_INFO_4A *p4 = (PRINTER_INFO_4A *)buf;
        PRINTER_INFO_2A *p2 = (PRINTER_INFO_2A *)buf;
        LONG dmsize;
        DEVMODEA *dm;
        check("EnumPrintersA asks for room", !EnumPrintersA(PRINTER_ENUM_LOCAL, NULL, 4, NULL, 0, &need, &n) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && need > sizeof(PRINTER_INFO_4A));
        check("EnumPrintersA level 4", EnumPrintersA(PRINTER_ENUM_LOCAL, NULL, 4, buf, sizeof buf, &need, &n) && n >= 1 && p4->pPrinterName && p4->pPrinterName[0]);
        check("EnumPrintersA level 5 (default): its port", EnumPrintersA(PRINTER_ENUM_DEFAULT, NULL, 5, buf, sizeof buf, &need, &n) && n == 1 && strchr(((PRINTER_INFO_5A *)buf)->pPortName, ':') != NULL);
        check("GetDefaultPrinterA", GetDefaultPrinterA(b, &sz) && sz == strlen(b) + 1);
        check("OpenPrinterA the default", OpenPrinterA(b, &hp, NULL) && hp != NULL);
        check("GetPrinterA level 2: the driver and a DEVMODE", GetPrinterA(hp, 2, buf, sizeof buf, &need) && strcmp(p2->pDriverName, "PSCRIPT") == 0 && p2->pDevMode && p2->pDevMode->dmSize == sizeof(DEVMODEA));
        check("GetPrinterDriverA asks for room", !GetPrinterDriverA(hp, NULL, 3, NULL, 0, &need) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && need > sizeof(DRIVER_INFO_3A));
        {
            DRIVER_INFO_3A *d3 = (DRIVER_INFO_3A *)buf;
            check("GetPrinterDriverA level 3", GetPrinterDriverA(hp, NULL, 3, buf, sizeof buf, &need) && d3->cVersion == 3 && strcmp(d3->pName, "PSCRIPT") == 0
                && strstr(d3->pDriverPath, "PSCRIPT5.DLL") && d3->pDependentFiles && d3->pDependentFiles[0] && strcmp(d3->pDefaultDataType, "RAW") == 0);
        }
        dmsize = DocumentPropertiesA(NULL, hp, b, NULL, NULL, 0);
        dm = (DEVMODEA *)buf;
        check("DocumentPropertiesA: the size, then the defaults", dmsize == sizeof(DEVMODEA) && DocumentPropertiesA(NULL, hp, b, dm, NULL, DM_OUT_BUFFER) == IDOK && (dm->dmFields & DM_PAPERSIZE));
        check("DeviceCapabilitiesA(DC_PAPERS)", DeviceCapabilitiesA(b, NULL, DC_PAPERS, NULL, NULL) == 6);
        check("ClosePrinter", ClosePrinter(hp));
        check("OpenPrinterA of no printer", !OpenPrinterA("No such printer", &hp, NULL));
    }
}

/* ---- Hooks ---- */

static HHOOK cwp_hook, cwp_hook2, gm_hook;
static int cwp_seen, cwp2_seen, gm_seen;

static LRESULT CALLBACK cwp_proc(int code, WPARAM wp, LPARAM lp)
{
    CWPSTRUCT *c = (CWPSTRUCT *)lp;
    if (c->message == WM_USER + 7 && c->lParam == 0x1234)
        cwp_seen++;
    return CallNextHookEx(cwp_hook, code, wp, lp);
}

static LRESULT CALLBACK cwp_proc2(int code, WPARAM wp, LPARAM lp)
{
    CWPSTRUCT *c = (CWPSTRUCT *)lp;
    if (c->message == WM_USER + 7)
        cwp2_seen++;
    return CallNextHookEx(cwp_hook2, code, wp, lp);
}

/* WH_CBT the MFC way: the class's procedure is DefWindowProc and the hook
 * subclasses each new window before its first message. */
static HHOOK cbt_hook;
static HWND cbt_created, cbt_destroyed;
static int cbt_nccreate, cbt_create;
static const char *cbt_class;

static LRESULT CALLBACK cbt_wnd_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_NCCREATE)
        cbt_nccreate++;
    if (m == WM_CREATE)
        cbt_create++;
    return DefWindowProcA(h, m, wp, lp);
}

static LRESULT CALLBACK cbt_proc(int code, WPARAM wp, LPARAM lp)
{
    if (code == HCBT_CREATEWND) {
        CBT_CREATEWNDA *c = (CBT_CREATEWNDA *)lp;
        cbt_created = (HWND)wp;
        cbt_class = c->lpcs->lpszClass;
        SetWindowLongPtrA((HWND)wp, GWLP_WNDPROC, (LONG_PTR)cbt_wnd_proc);
    } else if (code == HCBT_DESTROYWND)
        cbt_destroyed = (HWND)wp;
    return CallNextHookEx(cbt_hook, code, wp, lp);
}

static LRESULT CALLBACK gm_proc(int code, WPARAM wp, LPARAM lp)
{
    MSG *m = (MSG *)lp;
    if (m->message == WM_USER + 8 && wp == PM_REMOVE) {
        gm_seen++;
        m->wParam = 99;
    }
    return CallNextHookEx(gm_hook, code, wp, lp);
}

/* What windows hear when their parent goes: "a" to "c" for WM_DESTROY of
   the frame, the view and the view's child, "A" to "C" for WM_NCDESTROY. */
static char going[16];
static LRESULT CALLBACK going_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_DESTROY || m == WM_NCDESTROY) {
        char s[2] = { (char)((m == WM_DESTROY ? 'a' : 'A') + GetWindowLongA(h, GWL_ID)), 0 };
        if (m == WM_DESTROY && GetWindowLongA(h, GWL_ID) && !GetWindowLongPtrA(GetParent(h), GWLP_WNDPROC))
            s[0] = '?';
        lstrcatA(going, s);
        if (m == WM_DESTROY)
            DestroyWindow(h); /* (under way already) */
    }
    return DefWindowProcA(h, m, wp, lp);
}

static void going_checks(void)
{
    WNDCLASSA wc = {0};
    HWND a, b, s;
    RECT r;
    wc.lpfnWndProc = going_proc;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "Gui32Going";
    RegisterClassA(&wc);
    a = CreateWindowA("Gui32Going", "", WS_CHILD | WS_VISIBLE, 0, 0, 100, 100, main_wnd, (HMENU)0, wc.hInstance, NULL);
    b = CreateWindowA("Gui32Going", "", WS_CHILD | WS_VISIBLE, 0, 0, 90, 90, a, (HMENU)1, wc.hInstance, NULL);
    CreateWindowA("Gui32Going", "", WS_CHILD | WS_VISIBLE, 0, 0, 80, 80, b, (HMENU)2, wc.hInstance, NULL);
    s = CreateWindowA("SCROLLBAR", "", WS_CHILD | SBS_VERT | SBS_RIGHTALIGN, 0, 0, 80, 90, a, (HMENU)9, wc.hInstance, NULL);
    GetWindowRect(s, &r);
    MapWindowPoints(NULL, a, (POINT *)&r, 2);
    if (r.right != 80 || r.bottom != 90)
        printf("  %ld,%ld-%ld,%ld\n", r.left, r.top, r.right, r.bottom);
    check("SBS_RIGHTALIGN: the standard width at the right", r.right == 80 && r.right - r.left == GetSystemMetrics(SM_CXVSCROLL) && r.bottom == 90);
    DestroyWindow(a);
    check("WM_DESTROY from the parent down, then WM_NCDESTROY from the children up", !lstrcmpA(going, "abcCBA"));
    check("... all gone", !IsWindow(a) && !IsWindow(b) && !IsWindow(s));
}

/* A dialog hidden while its owner is still disabled (FrontPage). */
static void hidden_dialog(void)
{
    HWND d;
    SetActiveWindow(main_wnd);
    d = CreateWindowA("Gui32Going", "dialog", WS_POPUP | WS_CAPTION | WS_VISIBLE, 50, 50, 200, 100, main_wnd, NULL, GetModuleHandleA(NULL), NULL);
    SetActiveWindow(d);
    EnableWindow(main_wnd, FALSE);
    ShowWindow(d, SW_HIDE);
    EnableWindow(main_wnd, TRUE);
    if (GetActiveWindow() == d)
        SetActiveWindow(main_wnd);
    DestroyWindow(d);
    check("the owner is active after a dialog", GetActiveWindow() == main_wnd);
}

static void hook_checks(void)
{
    going_checks();
    hidden_dialog();
    MSG m;
    cwp_hook = SetWindowsHookExA(WH_CALLWNDPROC, cwp_proc, NULL, GetCurrentThreadId());
    cwp_hook2 = SetWindowsHookExA(WH_CALLWNDPROC, cwp_proc2, NULL, GetCurrentThreadId());
    check("SetWindowsHookExA (WH_CALLWNDPROC)", cwp_hook != NULL && cwp_hook2 != NULL);
    SendMessageA(main_wnd, WM_USER + 7, 0, 0x1234);
    check("WH_CALLWNDPROC hooks see SendMessage, the chain passes it on", cwp_seen == 1 && cwp2_seen == 1);
    check("UnhookWindowsHookEx", UnhookWindowsHookEx(cwp_hook2));
    SendMessageA(main_wnd, WM_USER + 7, 0, 0x1234);
    check("an unhooked hook is not called", cwp_seen == 2 && cwp2_seen == 1);
    UnhookWindowsHookEx(cwp_hook);
    gm_hook = SetWindowsHookExA(WH_GETMESSAGE, gm_proc, NULL, GetCurrentThreadId());
    PostMessageA(main_wnd, WM_USER + 8, 1, 0);
    check("PeekMessage (a message for WH_GETMESSAGE)", PeekMessageA(&m, main_wnd, WM_USER + 8, WM_USER + 8, PM_REMOVE));
    check("WH_GETMESSAGE hooks see and change the message", gm_seen == 1 && m.wParam == 99);
    UnhookWindowsHookEx(gm_hook);
    {
        WNDCLASSA wc = {0};
        HWND w;
        wc.lpfnWndProc = DefWindowProcA;
        wc.hInstance = GetModuleHandleA(NULL);
        wc.lpszClassName = "Gui32Cbt";
        RegisterClassA(&wc);
        cbt_hook = SetWindowsHookExA(WH_CBT, cbt_proc, NULL, GetCurrentThreadId());
        w = CreateWindowA("Gui32Cbt", "cbt", WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, NULL, NULL, wc.hInstance, NULL);
        check("WH_CBT: HCBT_CREATEWND with the window and its CREATESTRUCT", w && cbt_created == w && cbt_class
            && lstrcmpA(cbt_class, "Gui32Cbt") == 0);
        check("... the hook's subclass gets WM_NCCREATE and WM_CREATE", cbt_nccreate == 1 && cbt_create == 1);
        DestroyWindow(w);
        check("WH_CBT: HCBT_DESTROYWND", cbt_destroyed == w);
        UnhookWindowsHookEx(cbt_hook);
    }
}

/* ---- MDI ---- */

static HWND mdi_client;
static int mdi_activations;
/* The child that lost its activation last, and whether it had by its
   WM_DESTROY (and wasn't the active one any more). */
static HWND mdi_lost;
static int mdi_order;

static LRESULT CALLBACK mdi_frame_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_CREATE) {
        CLIENTCREATESTRUCT ccs;
        ccs.hWindowMenu = GetSubMenu(GetMenu(h), 0);
        ccs.idFirstChild = 5000;
        mdi_client = CreateWindowExA(0, "MDICLIENT", NULL, WS_CHILD | WS_CLIPCHILDREN | WS_VISIBLE, 0, 0, 0, 0, h, (HMENU)1, inst, &ccs);
        return 0;
    }
    return DefFrameProcA(h, mdi_client, m, wp, lp);
}

static LRESULT CALLBACK mdi_child_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_MDIACTIVATE && (HWND)lp == h)
        mdi_activations++;
    if (m == WM_MDIACTIVATE && (HWND)wp == h)
        mdi_lost = h;
    if (m == WM_DESTROY)
        mdi_order = mdi_lost == h && (HWND)SendMessageA(mdi_client, WM_MDIGETACTIVE, 0, 0) != h;
    if (m == WM_ACTIVATE)
        mdi_order = -100;
    return DefMDIChildProcA(h, m, wp, lp);
}

static void mdi_checks(void)
{
    WNDCLASSA wc;
    HWND frame, a, b, c;
    HMENU bar, win;
    MDICREATESTRUCTA mcs;
    BOOL max = FALSE;
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = mdi_frame_proc;
    wc.hInstance = inst;
    wc.hCursor = LoadCursorA(NULL, IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = "GUI32Frame";
    RegisterClassA(&wc);
    wc.lpfnWndProc = mdi_child_proc;
    wc.lpszClassName = "GUI32Doc";
    check("RegisterClassA (MDI child)", RegisterClassA(&wc) != 0);
    bar = CreateMenu();
    win = CreatePopupMenu();
    AppendMenuA(win, MF_STRING, 100, "&Tile");
    AppendMenuA(bar, MF_POPUP, (UINT_PTR)win, "&Window");
    frame = CreateWindowExA(0, "GUI32Frame", "MDI frame", WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, 60, 60, 500, 360, NULL, bar, inst, NULL);
    check("MDI frame and client", frame != NULL && mdi_client != NULL);
    ShowWindow(frame, SW_SHOW);
    memset(&mcs, 0, sizeof mcs);
    mcs.szClass = "GUI32Doc";
    mcs.szTitle = "Doc A";
    mcs.hOwner = inst;
    mcs.x = mcs.y = mcs.cx = mcs.cy = CW_USEDEFAULT;
    a = (HWND)SendMessageA(mdi_client, WM_MDICREATE, 0, (LPARAM)&mcs);
    b = CreateMDIWindowA("GUI32Doc", "Doc B", 0, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, mdi_client, inst, 0);
    check("WM_MDICREATE, CreateMDIWindowA", a != NULL && b != NULL);
    check("an MDI child's parent is the client", GetParent(a) == mdi_client);
    check("WM_MDIGETACTIVE (the newest)", (HWND)SendMessageA(mdi_client, WM_MDIGETACTIVE, 0, (LPARAM)&max) == b && !max);
    check("WM_MDIACTIVATE reached the children", mdi_activations == 2);
    check("the Window menu lists the children", GetMenuItemCount(win) == 4 && GetMenuItemID(win, 2) == 5000 && GetMenuItemID(win, 3) == 5001);
    SendMessageA(mdi_client, WM_MDINEXT, (WPARAM)b, 0);
    check("WM_MDINEXT", (HWND)SendMessageA(mdi_client, WM_MDIGETACTIVE, 0, 0) == a);
    SendMessageA(mdi_client, WM_MDIMAXIMIZE, (WPARAM)a, 0);
    SendMessageA(mdi_client, WM_MDIGETACTIVE, 0, (LPARAM)&max);
    check("WM_MDIMAXIMIZE", max && IsZoomed(a));
    {
        char t[80];
        GetWindowTextA(frame, t, sizeof t);
        check("the frame's title while maximized", strcmp(t, "MDI frame - [Doc A]") == 0);
    }
    c = CreateMDIWindowA("GUI32Doc", "Doc C", 0, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, mdi_client, inst, 0);
    SendMessageA(mdi_client, WM_MDIGETACTIVE, 0, (LPARAM)&max);
    check("a new child is maximized too", max && IsZoomed(c));
    SendMessageA(mdi_client, WM_MDIRESTORE, (WPARAM)c, 0);
    SendMessageA(mdi_client, WM_MDIGETACTIVE, 0, (LPARAM)&max);
    check("WM_MDIRESTORE", !max && !IsZoomed(c));
    check("WM_MDITILE", SendMessageA(mdi_client, WM_MDITILE, MDITILE_VERTICAL, 0) != 0);
    mdi_order = 0;
    SendMessageA(mdi_client, WM_MDIDESTROY, (WPARAM)c, 0);
    check("a child is deactivated, then destroyed", mdi_order == 1);
    check("WM_MDIDESTROY", !IsWindow(c) && GetMenuItemCount(win) == 4);
    check("the next child is active", (HWND)SendMessageA(mdi_client, WM_MDIGETACTIVE, 0, 0) != NULL);
    pump(200);
    SendMessageA(mdi_client, WM_MDIDESTROY, (WPARAM)a, 0);
    mdi_order = 0;
    SendMessageA(mdi_client, WM_MDIDESTROY, (WPARAM)b, 0);
    check("the last child too", mdi_order == 1 && !SendMessageA(mdi_client, WM_MDIGETACTIVE, 0, 0));
    DestroyWindow(frame);
    check("DestroyWindow (MDI frame)", !IsWindow(a) && !IsWindow(mdi_client));
}

/* ---- WinMain ---- */

/* Enhanced metafiles: record on a metafile DC, play it into a bitmap. */
static int emf_has(HENHMETAFILE h, DWORD type)
{
    static BYTE b[65536];
    UINT n = GetEnhMetaFileBits(h, sizeof b, b), o = ((ENHMETAHEADER *)b)->nSize;
    while (o + 8 <= n) {
        EMR *r = (EMR *)(b + o);
        if (r->iType == type)
            return 1;
        if (r->nSize < 8)
            break;
        o += r->nSize;
    }
    return 0;
}

static void emf_checks(void)
{
    HDC mf = CreateEnhMetaFileA(NULL, NULL, NULL, "GUI32\0emf\0\0");
    HDC mem;
    HBITMAP bm, old;
    HBRUSH blue = CreateSolidBrush(RGB(0, 0, 255)), red = CreateSolidBrush(RGB(255, 0, 0));
    HENHMETAFILE h, h2;
    ENHMETAHEADER hdr;
    RECT r = {0, 0, 40, 40}, tr = {0, 0, 40, 12};
    BYTE bits[8192];
    UINT n;
    check("CreateEnhMetaFileA: a metafile DC", mf && GetObjectType(mf) == OBJ_ENHMETADC);
    check("a metafile DC's caps are its reference device's", GetDeviceCaps(mf, LOGPIXELSX) == GetDeviceCaps(GetDC(NULL), LOGPIXELSX));
    FillRect(mf, &r, blue);
    SelectObject(mf, red);
    SelectObject(mf, GetStockObject(NULL_PEN));
    Rectangle(mf, 10, 10, 30, 30);
    SetBkMode(mf, TRANSPARENT);
    DrawTextA(mf, "Hi", -1, &tr, DT_LEFT | DT_SINGLELINE);
    h = CloseEnhMetaFile(mf);
    check("CloseEnhMetaFile", h && GetObjectType(h) == OBJ_ENHMETAFILE);
    memset(&hdr, 0, sizeof hdr);
    check("GetEnhMetaFileHeader: signature, records, bounds", GetEnhMetaFileHeader(h, sizeof hdr, &hdr) && hdr.dSignature == ENHMETA_SIGNATURE && hdr.nRecords >= 6
        && hdr.rclBounds.left == 0 && hdr.rclBounds.top == 0 && hdr.rclBounds.right >= 39 && hdr.rclBounds.bottom >= 39);
    check("its records: FillRect's blit, the rectangle, DrawText's text", emf_has(h, EMR_BITBLT) && emf_has(h, EMR_RECTANGLE) && emf_has(h, EMR_EXTTEXTOUTW));
    n = GetEnhMetaFileBits(h, 0, NULL);
    check("GetEnhMetaFileBits: its size, then the bytes", n == hdr.nBytes && n <= sizeof bits && GetEnhMetaFileBits(h, sizeof bits, bits) == n);
    h2 = SetEnhMetaFileBits(n, bits);
    check("SetEnhMetaFileBits: the same metafile back", h2 && GetEnhMetaFileBits(h2, 0, NULL) == n);
    check("SetEnhMetaFileBits of no metafile", !SetEnhMetaFileBits(8, (BYTE *)"notanemf"));
    mem = CreateCompatibleDC(NULL);
    bm = CreateCompatibleBitmap(GetDC(NULL), 80, 80);
    old = SelectObject(mem, bm);
    PatBlt(mem, 0, 0, 80, 80, WHITENESS);
    check("PlayEnhMetaFile", PlayEnhMetaFile(mem, h2, &r));
    checkv("played: the fill", GetPixel(mem, 5, 35) == RGB(0, 0, 255), (long)GetPixel(mem, 5, 35));
    checkv("played: the rectangle", GetPixel(mem, 20, 20) == RGB(255, 0, 0), (long)GetPixel(mem, 20, 20));
    checkv("played: outside the frame untouched", GetPixel(mem, 60, 60) == RGB(255, 255, 255), (long)GetPixel(mem, 60, 60));
    {
        RECT big = {0, 0, 80, 80};
        PlayEnhMetaFile(mem, h, &big);
        checkv("played twice the size: the rectangle scaled", GetPixel(mem, 40, 40) == RGB(255, 0, 0) && GetPixel(mem, 15, 15) == RGB(0, 0, 255), (long)GetPixel(mem, 15, 15));
    }
    {
        HENHMETAFILE c = CopyEnhMetaFileA(h, NULL);
        check("CopyEnhMetaFileA in memory", c && GetEnhMetaFileBits(c, 0, NULL) == n);
        DeleteEnhMetaFile(c);
    }
    check("DeleteEnhMetaFile", DeleteEnhMetaFile(h) && DeleteEnhMetaFile(h2) && !DeleteEnhMetaFile(h));
    SelectObject(mem, old);
    DeleteObject(bm);
    DeleteDC(mem);
    DeleteObject(blue);
    DeleteObject(red);
}


/* ---- Property sheets and wizards (COMCTL32) ---- */

static int ps_init[2], ps_init_lp[2], ps_active[2], ps_next, ps_finish, ps_apply[2], ps_kill;
static HWND ps_page[2], ps_tab;
static int ps_wizard, ps_fits = -1, ps_nav = -1;
static char ps_title[64];

static INT_PTR CALLBACK ps_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    int i;
    (void)wp;
    if (m == WM_INITDIALOG) {
        PROPSHEETPAGEA *p = (PROPSHEETPAGEA *)lp;
        i = p->lParam == 222;
        ps_init[i]++;
        ps_init_lp[i] = p->lParam == 111 || p->lParam == 222;
        ps_page[i] = h;
        SetWindowLongPtrA(h, DWLP_USER, i);
        return TRUE;
    }
    if (m == WM_APP && ps_nav < 0) {
        /* Tab and a label's mnemonic, through the sheet's dialog manager,
         * reach the page's controls. */
        HWND sheet = GetParent(h), e1 = GetDlgItem(h, IDC_PEDIT), e2 = GetDlgItem(h, IDC_PEDIT2);
        MSG km = {0};
        SetFocus(e1);
        ps_nav = GetNextDlgTabItem(sheet, e1, FALSE) == e2;
        SetFocus(e1);
        km.hwnd = e1;
        km.message = WM_SYSCHAR;
        km.wParam = 'o';
        km.lParam = 1 << 29;
        ps_nav |= (IsDialogMessageA(sheet, &km) && GetFocus() == e2) << 1;
        return TRUE;
    }
    if (m == WM_NOTIFY) {
        NMHDR *n = (NMHDR *)lp;
        HWND sheet = GetParent(h);
        i = (int)GetWindowLongPtrA(h, DWLP_USER);
        switch (n->code) {
        case PSN_SETACTIVE:
            ps_active[i]++;
            if (ps_wizard && i == 1) {
                /* The second page, in a bigger font than the sheet's,
                 * has room for the control at its template's corner. */
                RECT pr, cr;
                GetClientRect(h, &pr);
                GetWindowRect(GetDlgItem(h, 1234), &cr);
                MapWindowPoints(NULL, h, (POINT *)&cr, 2);
                ps_fits = GetDlgItem(h, 1234) && cr.right <= pr.right && cr.bottom <= pr.bottom;
                GetWindowTextA(sheet, ps_title, sizeof ps_title);
            }
            if (ps_wizard && i == 0 && ps_nav < 0)
                PostMessageA(h, WM_APP, 0, 0); /* once the page is shown */
            if (ps_wizard) {
                /* The first page greys Back and Next, as a "please wait"
                 * page does, and goes on by PSM_PRESSBUTTON anyway. */
                PropSheet_SetWizButtons(sheet, i == 0 ? 0 : PSWIZB_BACK | PSWIZB_FINISH);
                PostMessageA(sheet, PSM_PRESSBUTTON, i == 0 ? PSBTN_NEXT : PSBTN_FINISH, 0);
            } else if (i == 0) {
                ps_tab = PropSheet_GetTabControl(sheet);
                PostMessageA(sheet, PSM_SETCURSEL, 1, 0);
            } else {
                PostMessageA(sheet, PSM_PRESSBUTTON, PSBTN_OK, 0);
            }
            SetWindowLongPtrA(h, DWLP_MSGRESULT, 0);
            return TRUE;
        case PSN_WIZNEXT:
            ps_next++;
            SetWindowLongPtrA(h, DWLP_MSGRESULT, 0);
            return TRUE;
        case PSN_WIZFINISH:
            ps_finish++;
            SetWindowLongPtrA(h, DWLP_MSGRESULT, FALSE);
            return TRUE;
        case PSN_KILLACTIVE:
            ps_kill++;
            SetWindowLongPtrA(h, DWLP_MSGRESULT, FALSE);
            return TRUE;
        case PSN_APPLY:
            ps_apply[i]++;
            SetWindowLongPtrA(h, DWLP_MSGRESULT, PSNRET_NOERROR);
            return TRUE;
        }
    }
    return FALSE;
}

/* A modeless sheet made as MFC does: a WH_CBT hook subclasses it before its
 * WM_INITDIALOG, whose answer must leave its buttons and first page made. */
static HHOOK mfc_hook;
static HWND mfc_sheet;
static WNDPROC mfc_old;
static int mfc_ready;

static INT_PTR CALLBACK mfc_page_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    (void)h, (void)wp, (void)lp;
    return m == WM_INITDIALOG;
}

static LRESULT CALLBACK mfc_sheet_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    LRESULT r = CallWindowProcA(mfc_old, h, m, wp, lp);
    if (m == WM_INITDIALOG)
        mfc_ready = (GetDlgItem(h, IDOK) && GetDlgItem(h, IDCANCEL)) | (PropSheet_GetCurrentPageHwnd(h) != NULL) << 1;
    return r;
}

static LRESULT CALLBACK mfc_cbt(int code, WPARAM wp, LPARAM lp)
{
    if (code == HCBT_CREATEWND && !mfc_sheet) {
        mfc_sheet = (HWND)wp;
        mfc_old = (WNDPROC)SetWindowLongPtrA(mfc_sheet, GWLP_WNDPROC, (LONG_PTR)mfc_sheet_proc);
    }
    return CallNextHookEx(mfc_hook, code, wp, lp);
}

static void mfc_sheet_checks(PROPSHEETHEADERA *s, PROPSHEETPAGEA *p)
{
    HWND h, tab, page, w;
    RECT a, r;
    int k, above = 0;
    for (k = 0; k < 2; k++)
        p[k].pfnDlgProc = mfc_page_proc;
    s->dwFlags = PSH_PROPSHEETPAGE | PSH_MODELESS;
    mfc_hook = SetWindowsHookExA(WH_CBT, mfc_cbt, NULL, GetCurrentThreadId());
    h = (HWND)PropertySheetA(s);
    UnhookWindowsHookEx(mfc_hook);
    checkv("a sheet's buttons and first page are there after WM_INITDIALOG", h == mfc_sheet && mfc_ready == 3, mfc_ready);
    tab = PropSheet_GetTabControl(h);
    page = PropSheet_GetCurrentPageHwnd(h);
    for (w = GetWindow(h, GW_CHILD); w && w != tab; w = GetWindow(w, GW_HWNDNEXT))
        above |= w == page;
    check("a sheet's page is above its tab control", tab && page && above);
    GetWindowRect(tab, &r);
    SetWindowPos(tab, NULL, 0, 0, r.right - r.left - 20, r.bottom - r.top - 10, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    GetWindowRect(tab, &a);
    TabCtrl_AdjustRect(tab, FALSE, &a);
    PropSheet_SetCurSel(h, NULL, 1);
    GetWindowRect(PropSheet_GetCurrentPageHwnd(h), &r);
    checkv("a page shown takes the tab control's present size", PropSheet_GetCurrentPageHwnd(h) != page && EqualRect(&a, &r), r.right - a.right);
    DestroyWindow(h);
}

/* ExtTextOut with the font's own advances draws what one call for each
 * character does, and other advances are kept. */
static void dx_checks(void)
{
    static const struct { const char *name; int h; } fonts[] = { { "Courier New", -13 }, { "Arial", -13 }, { "Times New Roman", -27 }, { "MS Sans Serif", -11 } };
    static const char text[] = "Wave 0123, AVAToy fi~{}|";
    int n = sizeof text - 1;
    HDC sc = GetDC(0), dc = CreateCompatibleDC(sc);
    BITMAPINFO bi;
    memset(&bi, 0, sizeof bi);
    bi.bmiHeader.biSize = sizeof bi.bmiHeader;
    bi.bmiHeader.biWidth = 500; bi.bmiHeader.biHeight = -40;
    bi.bmiHeader.biPlanes = 1; bi.bmiHeader.biBitCount = 32;
    DWORD *px;
    HBITMAP bm = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, (void **)&px, 0, 0);
    HGDIOBJ ob = SelectObject(dc, bm);
    static DWORD one[500 * 40];
    for (int k = 0; k < 8; k++) {
        const char *name = fonts[k / 2].name;
        HFONT f = CreateFontA(fonts[k / 2].h, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, name);
        HGDIOBJ of = SelectObject(dc, f);
        INT ex[64], dx[64];
        SIZE z;
        GetTextExtentExPointA(dc, text, n, 0, 0, ex, &z);
        for (int i = 0; i < n; i++)
            dx[i] = ex[i] - (i ? ex[i - 1] : 0) + (k & 1 ? i % 3 : 0);
        SetBkMode(dc, TRANSPARENT);
        PatBlt(dc, 0, 0, 500, 40, WHITENESS);
        for (int i = 0, x = 3; i < n; x += dx[i++])
            ExtTextOutA(dc, x, 2, 0, 0, text + i, 1, 0);
        GdiFlush();
        memcpy(one, px, sizeof one);
        PatBlt(dc, 0, 0, 500, 40, WHITENESS);
        ExtTextOutA(dc, 3, 2, 0, 0, text, n, dx);
        GdiFlush();
        int bad = 0, ink = 0;
        for (int i = 0; i < 500 * 40; i++) {
            bad += (px[i] ^ one[i]) << 8 != 0;
            ink += px[i] << 8 != 0xffffff00;
        }
        char what[96];
        snprintf(what, sizeof what, "ExtTextOut's advances (%s, %s)", name, k & 1 ? "some wider" : "the font's own");
        checkv(what, !bad && ink > 100, bad ? bad : -ink);
        SelectObject(dc, of);
        DeleteObject(f);
    }
    SelectObject(dc, ob);
    DeleteObject(bm);
    DeleteDC(dc);
    ReleaseDC(0, sc);
}

/* What a program writes to a DIB section's bits stays, the alpha too. */
/* A caret's blinking is no timer of the program's (Git Bash's window calls
   the function a timer's ID points to); the icons of a program. */
static int own_ticks, other_ticks;
static LRESULT CALLBACK caret_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_TIMER) {
        if (wp == 77) own_ticks++; else other_ticks++;
        return 0;
    }
    return DefWindowProcA(h, m, wp, lp);
}

static void caret_checks(void)
{
    WNDCLASSA wc;
    HWND h;
    MSG m;
    DWORD end;
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = caret_proc;
    wc.lpszClassName = "CaretTest";
    wc.hInstance = GetModuleHandleA(NULL);
    RegisterClassA(&wc);
    h = CreateWindowA("CaretTest", "Caret", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 50, 50, 200, 100, NULL, NULL, wc.hInstance, NULL);
    SetForegroundWindow(h);
    SetFocus(h);
    CreateCaret(h, NULL, 2, 14);
    ShowCaret(h);
    SetTimer(h, 77, 100, NULL);
    for (end = GetTickCount() + 2000; GetTickCount() < end; Sleep(10))
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE)) DispatchMessageA(&m);
    checkv("no WM_TIMER but the program's own with a caret", own_ticks > 3 && other_ticks == 0, other_ticks);
    KillTimer(h, 77);
    DestroyCaret();
    DestroyWindow(h);
}

static void section_checks(void)
{
    BITMAPINFO bi;
    DWORD *px = NULL, got[4] = { 0 };
    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bm;
    HGDIOBJ old;
    memset(&bi, 0, sizeof bi);
    bi.bmiHeader.biSize = 40;
    bi.bmiHeader.biWidth = 2;
    bi.bmiHeader.biHeight = -2;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bm = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, (void **)&px, NULL, 0);
    px[0] = 0xff102030; px[1] = 0x80405060; px[2] = 0x01ffffff; px[3] = 0;
    old = SelectObject(dc, bm);
    SelectObject(dc, old);
    check("a DIB section selected and deselected keeps its bits", px[0] == 0xff102030 && px[1] == 0x80405060 && px[2] == 0x01ffffff);
    check("GetDIBits has its alpha", GetDIBits(dc, bm, 0, 2, got, &bi, DIB_RGB_COLORS) == 2 && got[0] == 0xff102030 && got[1] == 0x80405060);
    old = SelectObject(dc, bm);
    PatBlt(dc, 0, 0, 1, 1, WHITENESS);
    SelectObject(dc, old);
    check("drawing keeps the alpha of the others", (px[0] & 0xffffff) == 0xffffff && px[1] == 0x80405060);
    got[3] = 0x77010203;
    check("SetDIBits takes the alpha", SetDIBits(dc, bm, 0, 2, got, &bi, DIB_RGB_COLORS) == 2 && px[3] == 0x77010203 && px[0] == 0xff102030);
    DeleteObject(bm);
    DeleteDC(dc);
}

static void richedit_load_checks(void)
{
    WNDCLASSW wc;
    HWND h;
    HMODULE m = LoadLibraryA("MSFTEDIT.DLL");
    check("LoadLibrary of MSFTEDIT registers its class", m && GetClassInfoW(NULL, L"RICHEDIT50W", &wc));
    h = CreateWindowExW(0, L"RICHEDIT50W", L"abc", WS_CHILD | ES_MULTILINE, 0, 0, 100, 50, main_wnd, NULL, inst, NULL);
    check("and EM_GETTEXTLENGTHEX answers", h && SendMessageW(h, WM_USER + 95, (WPARAM)(DWORD[]){ 0, 1200 }, 0) == 3);
    DestroyWindow(h);
}

static void propsheet_checks(void)
{
    PROPSHEETPAGEA p[2];
    PROPSHEETHEADERA s;
    INT_PTR r;
    int k;
    /* MFC takes its property pages' font from these dialogs: style, menu,
       class and title, then the size (a sane one) and the face. */
    for (k = 0; k < 2; k++) {
        HMODULE c = GetModuleHandleA("COMCTL32.DLL");
        HRSRC r = FindResourceA(c, MAKEINTRESOURCEA(k ? 1020 : 1006), (LPCSTR)RT_DIALOG);
        const WORD *t = r ? (const WORD *)LockResource(LoadResource(c, r)) : NULL;
        checkv(k ? "COMCTL32's wizard dialog and its font" : "COMCTL32's property sheet dialog and its font",
               t && SizeofResource(c, r) >= 26 && (*(const DWORD *)t & DS_SETFONT) && !t[9] && !t[10] && !t[11] && t[12] == 8 &&
               lstrcmpW((LPCWSTR)t + 13, L"MS Sans Serif") == 0, t ? t[12] : -1);
    }
    for (k = 0; k < 2; k++) {
        memset(&p[k], 0, sizeof p[k]);
        p[k].dwSize = sizeof p[k];
        p[k].hInstance = inst;
        p[k].pszTemplate = MAKEINTRESOURCEA(k ? IDD_PAGE2 : IDD_PAGE1);
        p[k].pfnDlgProc = ps_proc;
        p[k].lParam = k ? 222 : 111;
    }
    memset(&s, 0, sizeof s);
    s.dwSize = sizeof s;
    s.dwFlags = PSH_PROPSHEETPAGE | PSH_WIZARD | PSH_PROPTITLE;
    s.pszCaption = "GUI32 wizard";
    s.hwndParent = main_wnd;
    s.hInstance = inst;
    s.nPages = 2;
    s.ppsp = p;
    ps_wizard = 1;
    r = PropertySheetA(&s);
    checkv("PropertySheetA (wizard) ends with Finish", r > 0, (long)r);
    check("a wizard page gets WM_INITDIALOG with its PROPSHEETPAGE", ps_init[0] == 1 && ps_init[1] == 1 && ps_init_lp[0] && ps_init_lp[1]);
    check("PSN_SETACTIVE for each wizard page", ps_active[0] == 1 && ps_active[1] == 1);
    check("PSN_WIZNEXT (Next greyed, pressed by PSM_PRESSBUTTON), then PSN_WIZFINISH", ps_next == 1 && ps_finish == 1);
    check("the owner is enabled again", IsWindowEnabled(main_wnd));
    checkv("a page in a bigger font than the sheet's fits in it", ps_fits == 1, ps_fits);
    checkv("a wizard's caption has no \"Properties for\"", !strcmp(ps_title, "GUI32 wizard"), (long)strlen(ps_title));
    checkv("a sheet's Tab and mnemonics reach its page's controls (GetNextDlgTabItem, IsDialogMessage)", ps_nav == 3, ps_nav);
    /* A Wizard 97 with a header: its pages are below the header, each as
       tall as the largest page (Internet Connection Wizard's SMTP box). */
    ps_fits = -1;
    s.dwFlags = PSH_PROPSHEETPAGE | PSH_WIZARD97 | PSH_HEADER;
    r = PropertySheetA(&s);
    checkv("PropertySheetA (Wizard 97, a header) ends with Finish", r > 0, (long)r);
    checkv("a Wizard 97 page under a header is its full height", ps_fits == 1, ps_fits);

    memset(ps_init, 0, sizeof ps_init);
    memset(ps_active, 0, sizeof ps_active);
    ps_wizard = 0;
    s.dwFlags = PSH_PROPSHEETPAGE | PSH_NOAPPLYNOW;
    s.pszCaption = "GUI32";
    r = PropertySheetA(&s);
    checkv("PropertySheetA (tabs) ends with OK", r > 0, (long)r);
    check("PSM_GETTABCONTROL", ps_tab != NULL);
    check("PSM_SETCURSEL shows the second page", ps_init[1] == 1 && ps_active[1] == 1 && ps_kill >= 1);
    check("PSN_APPLY to both pages on OK", ps_apply[0] == 1 && ps_apply[1] == 1);
    check("the pages are destroyed with the sheet", !IsWindow(ps_page[0]) && !IsWindow(ps_page[1]));
    mfc_sheet_checks(&s, p);
}

/* ---- Menus made before the thread has a queue ---- */

/* Menus belong to no thread: one made by the program's first call, or by
 * another thread, is drawn in the window that uses it. */
static HMENU make_menu(BOOL bar)
{
    HMENU m = bar ? CreateMenu() : CreatePopupMenu(), sub = CreatePopupMenu();
    AppendMenuA(sub, MF_STRING, 1, "One item of this menu");
    AppendMenuA(sub, MF_STRING, 2, "Another item of this menu");
    AppendMenuA(m, MF_POPUP, (UINT_PTR)sub, "First");
    AppendMenuA(m, MF_STRING, 3, "Second");
    return m;
}

static DWORD WINAPI menu_thread(void *p)
{
    ((HMENU *)p)[0] = make_menu(TRUE);
    ((HMENU *)p)[1] = make_menu(FALSE);
    return 0;
}

/* Of 40 x 10 points of the screen from (x, y), those in the menus' colour
 * (the colour of a bar that is drawn; not the desktop's, at its corner). */
static COLORREF menu_colour;

static int menu_pixels(int x, int y)
{
    HDC dc = GetDC(NULL);
    int i, n = 0;
    if (menu_colour != GetPixel(dc, GetSystemMetrics(SM_CXSCREEN) - 2, 2))
        for (i = 0; i < 400; i++)
            n += GetPixel(dc, x + i % 40, y + i / 40) == menu_colour;
    ReleaseDC(NULL, dc);
    return n;
}

static int popup_seen;
static POINT popup_at;

static LRESULT CALLBACK menus_proc(HWND h, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_TIMER) {
        KillTimer(h, wp);
        popup_seen = menu_pixels(popup_at.x + 50, popup_at.y + 30);
        EndMenu();
        return 0;
    }
    return DefWindowProcA(h, m, wp, lp);
}

static void first_menu_checks(HMENU first)
{
    static const char *who[3] = { "the program's first call", "the main thread", "another thread" };
    WNDCLASSA wc;
    HMENU by_thread[2] = { NULL, NULL }, popups[2];
    HANDLE th;
    HWND w[3];
    MSG m;
    DWORD t;
    int i;
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = menus_proc;
    wc.hInstance = inst;
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = "GUI32Menus";
    RegisterClassA(&wc);
    popups[0] = make_menu(FALSE);
    th = CreateThread(NULL, 0, menu_thread, by_thread, 0, NULL);
    WaitForSingleObject(th, INFINITE);
    CloseHandle(th);
    popups[1] = by_thread[1];
    for (i = 0; i < 3; i++) {
        w[i] = CreateWindowA("GUI32Menus", "Menus", WS_OVERLAPPEDWINDOW, 40, 40 + i * 130, 400, 120, NULL, i == 0 ? first : i == 1 ? make_menu(TRUE) : by_thread[0], inst, NULL);
        ShowWindow(w[i], SW_SHOW);
        UpdateWindow(w[i]);
    }
    for (t = GetTickCount(); GetTickCount() - t < 500; Sleep(10))
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE))
            DispatchMessageA(&m);
    {
        /* (The second window's menu was made when there was a queue.) */
        POINT p = { 300, -15 };
        HDC dc = GetDC(NULL);
        ClientToScreen(w[1], &p);
        menu_colour = GetPixel(dc, p.x, p.y);
        ReleaseDC(NULL, dc);
    }
    for (i = 0; i < 3; i++) {
        char b[100];
        POINT p = { 300, -15 };
        int n;
        ClientToScreen(w[i], &p);
        n = menu_pixels(p.x, p.y);
        snprintf(b, sizeof b, "a menu bar made by %s is drawn", who[i]);
        checkv(b, n == 400, n);
    }
    for (i = 0; i < 2; i++) {
        char b[100];
        popup_at.x = 500;
        popup_at.y = 100;
        popup_seen = -1;
        SetTimer(w[0], 7, 400, NULL);
        TrackPopupMenu(popups[i], TPM_RETURNCMD, popup_at.x, popup_at.y, 0, w[0], NULL);
        snprintf(b, sizeof b, "a pop-up menu made by %s is drawn", who[i + 1]);
        checkv(b, popup_seen > 100, popup_seen);
        DestroyMenu(popups[i]);
    }
    for (i = 0; i < 3; i++)
        DestroyWindow(w[i]);
}

int WINAPI WinMain(HINSTANCE hi, HINSTANCE prev, LPSTR cmd, int show)
{
    WNDCLASSEXA wc;
    MSG msg;
    HMENU first = make_menu(TRUE);   /* (before any other call to USER32) */
    (void)prev;
    inst = hi;
    main_tid = GetCurrentThreadId();
    first_menu_checks(first);
    memset(&wc, 0, sizeof wc);
    wc.cbSize = sizeof wc;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = main_proc;
    wc.cbWndExtra = 8;
    wc.hInstance = hi;
    wc.hIcon = LoadIconA(hi, MAKEINTRESOURCEA(IDI_MAIN));
    wc.hCursor = LoadCursorA(NULL, IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszMenuName = MAKEINTRESOURCEA(IDM_MAIN);
    wc.lpszClassName = "GUI32Main";
    check("RegisterClassExA", RegisterClassExA(&wc) != 0);
    check("RegisterClassExA again fails", RegisterClassExA(&wc) == 0);
    /* The children's class: DefWindowProc is its procedure. */
    wc.lpfnWndProc = DefWindowProcA;
    wc.lpszMenuName = NULL;
    wc.hbrBackground = (HBRUSH)(COLOR_BTNFACE + 1);
    wc.lpszClassName = "GUI32Child";
    check("RegisterClassExA (DefWindowProc as the procedure)", RegisterClassExA(&wc) != 0);
    main_wnd = CreateWindowExA(0, "GUI32Main", "GUI32 test", WS_OVERLAPPEDWINDOW, 40, 40, 480, 320, NULL, NULL, hi, (LPVOID)0x5150);
    check("CreateWindowExA", main_wnd != NULL);
    ShowWindow(main_wnd, show);
    UpdateWindow(main_wnd);
    check("IsWindowVisible", IsWindowVisible(main_wnd));
    {
        /* WM_SETREDRAW TRUE shows a hidden window; a list box keeps it. */
        HWND k = CreateWindowExA(0, "GUI32Child", "", WS_CHILD, 0, 0, 20, 20, main_wnd, NULL, hi, NULL);
        HWND l = CreateWindowExA(0, "LISTBOX", "", WS_CHILD, 0, 0, 20, 20, main_wnd, NULL, hi, NULL);
        BOOL was = IsWindowVisible(k);
        SendMessageA(k, WM_SETREDRAW, TRUE, 0);
        SendMessageA(l, WM_SETREDRAW, TRUE, 0);
        check("WM_SETREDRAW shows a hidden window", !was && IsWindowVisible(k));
        check("WM_SETREDRAW: not a list box", !IsWindowVisible(l));
        DestroyWindow(k);
        DestroyWindow(l);
    }
    user_checks();
    nc_checks();
    gdi_checks();
    dialog_checks();
    comdlg_checks();
    section_checks();
    caret_checks();
    richedit_load_checks();
    propsheet_checks();
    dx_checks();
    mdi_checks();
    hook_checks();
    print_checks();
    emf_checks();
    InvalidateRect(main_wnd, NULL, TRUE);
    pump(1500);
    /* GUI32 WAIT: the window stays until it is closed. */
    /* GUI32 OPEN, COLOR, FONT: that dialog stays up (for a look). */
    if (strstr(cmd, "open")) {
        OPENFILENAMEA o;
        char f[260] = "";
        memset(&o, 0, sizeof o);
        o.lStructSize = sizeof o;
        o.hwndOwner = main_wnd;
        o.lpstrFilter = "Programs (*.exe)\0*.exe\0All files (*.*)\0*.*\0";
        o.lpstrFile = f;
        o.nMaxFile = sizeof f;
        o.lpstrInitialDir = "C:\\RS2";
        GetOpenFileNameA(&o);
    }
    if (strstr(cmd, "color")) {
        CHOOSECOLORA c;
        COLORREF cu[16];
        memset(&c, 0, sizeof c);
        c.lStructSize = sizeof c;
        c.hwndOwner = main_wnd;
        c.lpCustColors = cu;
        c.Flags = CC_FULLOPEN;
        ChooseColorA(&c);
    }
    if (strstr(cmd, "font")) {
        CHOOSEFONTA c;
        LOGFONTA l;
        memset(&c, 0, sizeof c);
        memset(&l, 0, sizeof l);
        c.lStructSize = sizeof c;
        c.hwndOwner = main_wnd;
        c.lpLogFont = &l;
        c.Flags = CF_SCREENFONTS | CF_EFFECTS;
        ChooseFontA(&c);
    }
    if (strstr(cmd, "wait")) {
        while (GetMessageA(&msg, NULL, 0, 0) > 0) {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
    }
    if (modeless)
        DestroyWindow(modeless);
    {
        int d = got_destroy, n = got_ncdestroy;
        DestroyWindow(main_wnd);
        check("WM_DESTROY", got_destroy == d + 1);
        check("WM_NCDESTROY", got_ncdestroy == n + 1);
    }
    check("IsWindow after DestroyWindow (main)", !IsWindow(main_wnd));
    PostQuitMessage(failures);
    while (GetMessageA(&msg, NULL, 0, 0) > 0)
        DispatchMessageA(&msg);
    check("WM_QUIT's wParam", (int)msg.wParam == failures);
    {
        char b[100];
        snprintf(b, sizeof b, "gui32 done: %d failure(s) in %d checks", failures, checks);
        out(b);
    }
    return failures;
}
