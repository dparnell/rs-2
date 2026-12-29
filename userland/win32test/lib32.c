/* LIB32.EXE and LIB64.EXE: what GUI32 leaves out of the DLLs a window
 * program uses, in a form both builds share (docs/WIN64.md): Winsock,
 * SHELL32, SHLWAPI and COMCTL32, above all where the structures, the
 * exports' numbers and pointer-sized values differ between Win32 and
 * Win64. Without a network: only the loopback interface. */
#define _WIN32_WINNT 0x0601
#define COBJMACROS
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <windows.h>
#include <commctrl.h>
#include <setjmp.h>
#include <shellapi.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <string.h>

static int checks, failures;

static void check(int ok, const char *what)
{
    checks++;
    if (!ok)
        failures++;
    printf("lib32 %s: %s\n", ok ? "ok" : "FAILED", what);
    fflush(stdout);
}

/* A value whose upper half shows whether it was kept (in Win64). */
#define WIDE ((LPARAM)(sizeof(void *) == 8 ? 0x1234567812345678ll : 0x12345678))

/* ---- The exports' numbers ---- */

static void ordinals(void)
{
    static const struct { const char *dll; int n; const char *name; } t[] = {
        { "COMCTL32", 17, "InitCommonControls" },
        { "COMCTL32", 6, "CreateStatusWindowA" },
        { "WS2_32", 1, "accept" },
        { "WS2_32", 3, "closesocket" },
        { "WS2_32", 9, "htons" },
        { "WS2_32", 23, "socket" },
        { "WS2_32", 52, "gethostbyname" },
        { "WS2_32", 111, "WSAGetLastError" },
        { "WS2_32", 115, "WSAStartup" },
        { "WS2_32", 151, "__WSAFDIsSet" },
        { "SHELL32", 18, "ILClone" },
        { "SHELL32", 155, "ILFree" },
    };
    char s[80];
    for (int i = 0; i < (int)(sizeof t / sizeof *t); i++) {
        HMODULE m = LoadLibraryA(t[i].dll);
        FARPROC a = GetProcAddress(m, (LPCSTR)(ULONG_PTR)t[i].n), b = GetProcAddress(m, t[i].name);
        sprintf(s, "%s #%d is %s", t[i].dll, t[i].n, t[i].name);
        check(m && a && a == b, s);
    }
    /* (No names: SetWindowSubclass and its kin.) */
    HMODULE m = GetModuleHandleA("COMCTL32");
    check(GetProcAddress(m, (LPCSTR)410) != 0 && GetProcAddress(m, (LPCSTR)413) != 0, "COMCTL32 #410 and #413 are there");
}

/* ---- Winsock ---- */

static SOCKET listener(struct sockaddr_in *a)
{
    SOCKET s = socket(AF_INET, SOCK_STREAM, 0);
    int n = sizeof *a;
    memset(a, 0, sizeof *a);
    a->sin_family = AF_INET;
    a->sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    check(s != INVALID_SOCKET, "socket");
    check(bind(s, (struct sockaddr *)a, sizeof *a) == 0 && listen(s, 2) == 0, "bind and listen on 127.0.0.1");
    check(getsockname(s, (struct sockaddr *)a, &n) == 0 && a->sin_port != 0, "getsockname: the port");
    return s;
}

static int events[6];

static LRESULT CALLBACK sock_proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_APP) {
        switch (WSAGETSELECTEVENT(l)) {
        case FD_CONNECT: events[0]++; break;
        case FD_READ: events[1]++; break;
        case FD_WRITE: events[2]++; break;
        case FD_CLOSE: events[3]++; break;
        case FD_ACCEPT: events[4]++; break;
        }
        return 0;
    }
    return DefWindowProcA(h, m, w, l);
}

static int pump(int *flag)
{
    MSG msg;
    DWORD end = GetTickCount() + 5000;
    while (!*flag && (LONG)(end - GetTickCount()) > 0) {
        while (PeekMessageA(&msg, 0, 0, 0, PM_REMOVE))
            DispatchMessageA(&msg);
        Sleep(10);
    }
    return *flag;
}

static void winsock(void)
{
    WSADATA d;
    struct sockaddr_in a;
    char buf[64];

    memset(&d, 0xcc, sizeof d);
    check(WSAStartup(MAKEWORD(2, 2), &d) == 0 && d.wVersion == 0x202 && d.wHighVersion == 0x202, "WSAStartup 2.2");
    check(d.szDescription[0] && strlen(d.szDescription) < 64 && !strcmp(d.szSystemStatus, "Running") && d.iMaxSockets == 0, "WSADATA's strings and limits");

    SOCKET l = listener(&a), c = socket(AF_INET, SOCK_STREAM, 0);
    check(connect(c, (struct sockaddr *)&a, sizeof a) == 0, "connect");
    SOCKET s = accept(l, 0, 0);
    check(s != INVALID_SOCKET, "accept");
    check(accept((SOCKET)99999, 0, 0) == INVALID_SOCKET && WSAGetLastError() == WSAENOTSOCK, "accept on no socket: INVALID_SOCKET, WSAENOTSOCK");

    fd_set rd, wr;
    struct timeval tv = { 0, 1000 };
    FD_ZERO(&rd); FD_SET(l, &rd); FD_SET(s, &rd);
    check(select(0, &rd, 0, 0, &tv) == 0 && rd.fd_count == 0, "select: nothing to read");
    check(send(c, "hello", 5, 0) == 5, "send");
    tv.tv_sec = 5;
    FD_ZERO(&rd); FD_SET(l, &rd); FD_SET(s, &rd);
    FD_ZERO(&wr); FD_SET(c, &wr);
    check(select(0, &rd, &wr, 0, &tv) == 2 && FD_ISSET(s, &rd) && !FD_ISSET(l, &rd) && FD_ISSET(c, &wr), "select: the one with data, and the one with room");
    u_long n = 0;
    check(ioctlsocket(s, FIONREAD, &n) == 0 && n == 5, "FIONREAD");
    check(recv(s, buf, sizeof buf, 0) == 5 && !memcmp(buf, "hello", 5), "recv");

    WSABUF b[2] = { { 3, "abc" }, { 4, "defg" } }, r = { sizeof buf, buf };
    DWORD sent = 0, got = 0, flags = 0;
    WSAOVERLAPPED ov;
    memset(&ov, 0, sizeof ov);
    ov.hEvent = WSACreateEvent();
    check(WSASend(c, b, 2, &sent, 0, 0, 0) == 0 && sent == 7, "WSASend of two buffers");
    check(WSARecv(s, &r, 1, &got, &flags, &ov, 0) == 0 && got > 0 && !memcmp(buf, "abcdefg", got), "WSARecv");
    check(ov.Internal == 0 && ov.InternalHigh == got && WSAWaitForMultipleEvents(1, &ov.hEvent, TRUE, 0, FALSE) == WSA_WAIT_EVENT_0, "... its OVERLAPPED is complete, its event set");
    WSACloseEvent(ov.hEvent);
    if (got < 7)
        recv(s, buf, 7 - got, 0);

    /* Messages (WSAAsyncSelect), as PuTTY has them. */
    WNDCLASSA wc = { 0, sock_proc, 0, 0, GetModuleHandleA(0), 0, 0, 0, 0, "Lib32Sock" };
    RegisterClassA(&wc);
    HWND h = CreateWindowA("Lib32Sock", "", 0, 0, 0, 0, 0, 0, 0, 0, 0);
    SOCKET c2 = socket(AF_INET, SOCK_STREAM, 0);
    check(WSAAsyncSelect(l, h, WM_APP, FD_ACCEPT) == 0 && WSAAsyncSelect(c2, h, WM_APP, FD_CONNECT | FD_READ | FD_WRITE | FD_CLOSE) == 0, "WSAAsyncSelect");
    int e = connect(c2, (struct sockaddr *)&a, sizeof a);
    check(e == 0 || WSAGetLastError() == WSAEWOULDBLOCK, "connect without waiting");
    check(pump(&events[0]) && pump(&events[2]), "FD_CONNECT, then FD_WRITE");
    check(pump(&events[4]), "FD_ACCEPT");
    SOCKET s2 = accept(l, 0, 0);
    WSAAsyncSelect(s2, h, 0, 0);
    send(s2, "x", 1, 0);
    check(pump(&events[1]) && recv(c2, buf, 9, 0) == 1, "FD_READ");
    closesocket(s2);
    check(pump(&events[3]), "FD_CLOSE");
    closesocket(c2);
    DestroyWindow(h);

    /* The database's structures. */
    struct hostent *he = gethostbyname("127.0.0.1");
    check(he && he->h_addrtype == AF_INET && he->h_length == 4 && he->h_addr_list[0] && *(u_long *)he->h_addr_list[0] == htonl(INADDR_LOOPBACK) && !he->h_addr_list[1], "gethostbyname: a hostent");
    struct servent *se = getservbyname("telnet", "tcp");
    check(!se || (ntohs(se->s_port) == 23 && !strcmp(se->s_name, "telnet") && !strcmp(se->s_proto, "tcp")), "getservbyname: a servent");
    printf("lib32 (%s)\n", se ? "SERVICES has telnet" : "no telnet in SERVICES");
    struct protoent *pe = getprotobyname("tcp");
    check(!pe || (pe->p_proto == 6 && !strcmp(pe->p_name, "tcp")), "getprotobyname: a protoent");
    struct addrinfo hint, *ai = 0;
    memset(&hint, 0, sizeof hint);
    hint.ai_family = AF_INET;
    hint.ai_flags = AI_CANONNAME;
    check(getaddrinfo("127.0.0.1", "80", &hint, &ai) == 0 && ai, "getaddrinfo");
    check(ai && ai->ai_addrlen == 16 && ((struct sockaddr_in *)ai->ai_addr)->sin_port == htons(80) && ((struct sockaddr_in *)ai->ai_addr)->sin_addr.s_addr == htonl(INADDR_LOOPBACK) && ai->ai_canonname && !strcmp(ai->ai_canonname, "127.0.0.1"), "... its address and name");
    check(ai && ai->ai_next && ai->ai_next->ai_socktype == SOCK_DGRAM && !ai->ai_next->ai_next, "... the next one, for UDP, is the last");
    freeaddrinfo(ai);
    check(!strcmp(inet_ntoa(a.sin_addr), "127.0.0.1") && inet_addr("1.2.3.4") == htonl(0x1020304), "inet_ntoa, inet_addr");

    static ULONG_PTR big[4096];
    ULONG size = sizeof big;
    IP_ADAPTER_ADDRESSES *aa = (IP_ADAPTER_ADDRESSES *)big;
    check(GetAdaptersAddresses(AF_INET, 0, 0, aa, &size) == 0, "GetAdaptersAddresses");
    int loop = 0;
    for (; aa; aa = aa->Next)
        if (aa->IfType == IF_TYPE_SOFTWARE_LOOPBACK && aa->FirstUnicastAddress && !strcmp(aa->AdapterName, "lo") && aa->OperStatus == IfOperStatusUp)
            loop = ((struct sockaddr_in *)aa->FirstUnicastAddress->Address.lpSockaddr)->sin_addr.s_addr == htonl(INADDR_LOOPBACK) && aa->FriendlyName && aa->FriendlyName[0] == 'l';
    check(loop, "... the loopback, up, 127.0.0.1");
    size = sizeof big;
    FIXED_INFO *fi = (FIXED_INFO *)big;
    gethostname(buf, sizeof buf);
    check(GetNetworkParams(fi, &size) == 0 && !strcmp(fi->HostName, buf) && fi->NodeType == 1 && fi->EnableDns == 1, "GetNetworkParams");

    closesocket(s); closesocket(c); closesocket(l);
    check(WSACleanup() == 0, "WSACleanup");
}

/* ---- SHELL32 and SHLWAPI ---- */

static void shell(void)
{
    char dir[MAX_PATH], p[MAX_PATH], q[MAX_PATH];
    int n = 0;
    LPWSTR *v = CommandLineToArgvW(L"prog \"a b\" c\\\"d", &n);
    check(v && n == 3 && !lstrcmpW(v[1], L"a b") && !lstrcmpW(v[2], L"c\"d") && !v[3], "CommandLineToArgvW");
    LocalFree(v);

    GetTempPathA(sizeof dir, dir);
    PathAppendA(dir, "LIB32TMP");
    CreateDirectoryA(dir, 0);
    PathCombineA(p, dir, "ONE.TXT");
    HANDLE f = CreateFileA(p, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    DWORD done;
    WriteFile(f, "twelve bytes", 12, &done, 0);
    CloseHandle(f);

    SHFILEINFOA fi;
    memset(&fi, 0, sizeof fi);
    DWORD_PTR r = SHGetFileInfoA(p, 0, &fi, sizeof fi, SHGFI_DISPLAYNAME | SHGFI_TYPENAME | SHGFI_ICON | SHGFI_ATTRIBUTES);
    check(r && !lstrcmpiA(fi.szDisplayName, "ONE.TXT") && !strcmp(fi.szTypeName, "Text Document") && fi.hIcon && (fi.dwAttributes & SFGAO_FILESYSTEM), "SHGetFileInfoA: name, type, icon, attributes");
    check(DestroyIcon(fi.hIcon), "... the icon is one");
    HIMAGELIST il = (HIMAGELIST)SHGetFileInfoA(p, 0, &fi, sizeof fi, SHGFI_SYSICONINDEX | SHGFI_SMALLICON);
    int cx = 0, cy = 0;
    check(ImageList_GetIconSize(il, &cx, &cy) && cx == 16 && fi.iIcon >= 0 && fi.iIcon < ImageList_GetImageCount(il), "... the system image list");

    /* COM: the desktop folder, a file's folder, its items. */
    IShellFolder *desk = 0, *sf = 0;
    LPITEMIDLIST id = 0, item;
    WCHAR w[MAX_PATH];
    MultiByteToWideChar(CP_ACP, 0, dir, -1, w, MAX_PATH);
    check(SHGetDesktopFolder(&desk) == S_OK && desk, "SHGetDesktopFolder");
    check(IShellFolder_ParseDisplayName(desk, 0, 0, w, 0, &id, 0) == S_OK && id, "ParseDisplayName");
    check(SHGetPathFromIDListA(id, q) && !lstrcmpiA(q, dir), "SHGetPathFromIDList: the same path");
    check(IShellFolder_BindToObject(desk, id, 0, &IID_IShellFolder, (void **)&sf) == S_OK && sf, "BindToObject");
    IEnumIDList *en = 0;
    check(sf && IShellFolder_EnumObjects(sf, 0, SHCONTF_FOLDERS | SHCONTF_NONFOLDERS, &en) == S_OK && en, "EnumObjects");
    ULONG got = 0;
    check(en && IEnumIDList_Next(en, 1, &item, &got) == S_OK && got == 1, "... Next");
    STRRET sr;
    check(IShellFolder_GetDisplayNameOf(sf, item, SHGDN_NORMAL, &sr) == S_OK && StrRetToBufW(&sr, item, w, MAX_PATH) == S_OK && !lstrcmpiW(w, L"ONE.TXT"), "... GetDisplayNameOf, StrRetToBuf");
    ILFree(item);
    check(IEnumIDList_Next(en, 1, &item, &got) == S_FALSE && got == 0, "... that was all");
    IEnumIDList_Release(en);
    IShellFolder_Release(sf);
    ILFree(id);

    /* A shortcut, by SHELL32's class factory. */
    HRESULT (WINAPI *get)(REFCLSID, REFIID, void **) = (void *)GetProcAddress(GetModuleHandleA("SHELL32"), "DllGetClassObject");
    IClassFactory *cf = 0;
    IShellLinkA *sl = 0;
    IPersistFile *pf = 0;
    check(get && get(&CLSID_ShellLink, &IID_IClassFactory, (void **)&cf) == S_OK && IClassFactory_CreateInstance(cf, 0, &IID_IShellLinkA, (void **)&sl) == S_OK, "ShellLink: made");
    if (sl) {
        IShellLinkA_SetPath(sl, p);
        IShellLinkA_SetArguments(sl, "/x");
        IShellLinkW *slw = 0;
        check(IShellLinkA_QueryInterface(sl, &IID_IShellLinkW, (void **)&slw) == S_OK && slw->lpVtbl->GetArguments(slw, w, MAX_PATH) == S_OK && !lstrcmpW(w, L"/x"), "... IShellLinkW is the same link");
        slw->lpVtbl->Release(slw);
        check(IShellLinkA_QueryInterface(sl, &IID_IPersistFile, (void **)&pf) == S_OK, "... IPersistFile");
        PathCombineA(q, dir, "L.LNK");
        MultiByteToWideChar(CP_ACP, 0, q, -1, w, MAX_PATH);
        check(IPersistFile_Save(pf, w, TRUE) == S_OK && PathFileExistsA(q), "... saved");
        IShellLinkA_SetPath(sl, "C:\\");
        check(IPersistFile_Load(pf, w, 0) == S_OK && IShellLinkA_GetPath(sl, q, sizeof q, 0, 0) == S_OK && !lstrcmpiA(q, p), "... loaded: the path is back");
        IPersistFile_Release(pf);
        IShellLinkA_Release(sl);
    }

    /* An IStream on the file. */
    IStream *st = 0;
    LARGE_INTEGER z;
    ULARGE_INTEGER at;
    STATSTG stat;
    check(SHCreateStreamOnFileA(p, STGM_READWRITE, &st) == S_OK && st, "SHCreateStreamOnFile");
    z.QuadPart = 7;
    check(IStream_Seek(st, z, STREAM_SEEK_SET, &at) == S_OK && at.QuadPart == 7, "... Seek");
    check(IStream_Read(st, q, 5, &got) == S_OK && got == 5 && !memcmp(q, "bytes", 5), "... Read");
    memset(&stat, 0xcc, sizeof stat);
    check(IStream_Stat(st, &stat, STATFLAG_DEFAULT) == S_OK && stat.type == STGTY_STREAM && stat.cbSize.QuadPart == 12 && stat.mtime.dwHighDateTime && stat.grfMode == STGM_READWRITE && stat.pwcsName, "... Stat");
    CoTaskMemFree(stat.pwcsName);
    at.QuadPart = 3;
    check(IStream_SetSize(st, at) == S_OK, "... SetSize");
    IStream_Release(st);

    char str[32];
    check(wnsprintfA(str, sizeof str, "%s %d %x", "n", -5, 255) == 7 && !strcmp(str, "n -5 ff"), "wnsprintfA");

    /* SHFileOperation: a copy, then the folder gone. */
    SHFILEOPSTRUCTA op;
    memset(&op, 0, sizeof op);
    memset(q, 0, sizeof q);
    strcpy(q, p);
    PathCombineA(p, dir, "TWO.TXT");
    p[strlen(p) + 1] = 0;
    op.wFunc = FO_COPY; op.pFrom = q; op.pTo = p; op.fFlags = FOF_NOCONFIRMATION | FOF_SILENT;
    op.fAnyOperationsAborted = 5;
    check(SHFileOperationA(&op) == 0 && !op.fAnyOperationsAborted && PathFileExistsA(p), "SHFileOperation: FO_COPY");
    memset(q, 0, sizeof q);
    strcpy(q, dir);
    op.wFunc = FO_DELETE; op.pTo = 0;
    check(SHFileOperationA(&op) == 0 && !PathFileExistsA(dir), "SHFileOperation: FO_DELETE of the folder");
    IShellFolder_Release(desk);

    SHELLEXECUTEINFOA se;
    memset(&se, 0, sizeof se);
    se.cbSize = sizeof se; se.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
    GetModuleFileNameA(0, p, sizeof p);
    se.lpFile = p; se.lpParameters = "child"; se.nShow = SW_HIDE;
    DWORD code = 0;
    check(ShellExecuteExA(&se) && (ULONG_PTR)se.hInstApp > 32 && se.hProcess, "ShellExecuteEx of this program");
    check(WaitForSingleObject(se.hProcess, 20000) == 0 && GetExitCodeProcess(se.hProcess, &code) && code == 77, "... it ran, its exit code");
    CloseHandle(se.hProcess);
}

/* ---- COMCTL32 ---- */

static LPARAM sorted[2];

static int CALLBACK by_param(LPARAM a, LPARAM b, LPARAM data)
{
    sorted[0] = data;
    return a < b ? -1 : a > b;
}

/* A ComboBoxEx's parent: the last CBEN_ENDEDIT (either kind). */
static WNDPROC oldp;
static int ends, end_why, end_sel;
static char end_text[CBEMAXSTRLEN];

static LRESULT CALLBACK endproc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_NOTIFY) {
        NMHDR *n = (NMHDR *)l;
        if (n->code == CBEN_ENDEDITA) {
            NMCBEENDEDITA *e = (NMCBEENDEDITA *)l;
            ends++; end_why = e->iWhy; end_sel = e->iNewSelection;
            strcpy(end_text, e->szText);
        } else if (n->code == CBEN_ENDEDITW) {
            NMCBEENDEDITW *e = (NMCBEENDEDITW *)l;
            ends++; end_why = e->iWhy; end_sel = e->iNewSelection;
            WideCharToMultiByte(CP_ACP, 0, e->szText, -1, end_text, sizeof end_text, 0, 0);
        }
    }
    return CallWindowProcA(oldp, h, m, w, l);
}

static LRESULT CALLBACK sub(HWND h, UINT m, WPARAM w, LPARAM l, UINT_PTR id, DWORD_PTR ref)
{
    if (m == WM_APP + 1)
        return (LRESULT)ref + id;
    return DefSubclassProc(h, m, w, l);
}

static LPARAM page_param;

static INT_PTR CALLBACK page(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_INITDIALOG) {
        page_param = ((PROPSHEETPAGEA *)l)->lParam;
        PostMessageA(GetParent(h), PSM_PRESSBUTTON, PSBTN_OK, 0);
    }
    if (m == WM_NOTIFY && ((NMHDR *)l)->code == PSN_APPLY) {
        SetWindowLongPtrA(h, DWLP_MSGRESULT, PSNRET_NOERROR);
        return TRUE;
    }
    return FALSE;
}

static void controls(void)
{
    INITCOMMONCONTROLSEX ic = { sizeof ic, ICC_WIN95_CLASSES };
    char t[32];
    check(InitCommonControlsEx(&ic), "InitCommonControlsEx");
    HWND lv = CreateWindowA(WC_LISTVIEWA, "", LVS_REPORT, 0, 0, 200, 100, 0, 0, 0, 0);
    LVCOLUMNA c = { LVCF_TEXT | LVCF_WIDTH, 0, 90, "Name" };
    check(lv && ListView_InsertColumn(lv, 0, &c) == 0, "a list view with a column");
    LVITEMA it;
    for (int i = 0; i < 3; i++) {
        memset(&it, 0, sizeof it);
        sprintf(t, "item %d", i);
        it.mask = LVIF_TEXT | LVIF_PARAM; it.iItem = i; it.pszText = t; it.lParam = WIDE - i;
        ListView_InsertItem(lv, &it);
    }
    it.mask = LVIF_PARAM; it.iItem = 2;
    check(ListView_GetItem(lv, &it) && it.lParam == WIDE - 2, "an item's lParam, all of it");
    LVFINDINFOA fi;
    memset(&fi, 0, sizeof fi);
    fi.flags = LVFI_PARAM; fi.lParam = WIDE - 1;
    check(ListView_FindItem(lv, -1, &fi) == 1, "LVM_FINDITEM by it");
    check(ListView_SortItems(lv, by_param, WIDE) && sorted[0] == WIDE, "LVM_SORTITEMS: the function's data");
    ListView_GetItemText(lv, 0, 0, t, sizeof t);
    check(!strcmp(t, "item 2"), "... the order");
    check(ListView_GetNextItem(lv, -1, LVNI_SELECTED) == -1, "LVM_GETNEXTITEM: -1 for none");
    HIMAGELIST il = ImageList_Create(16, 16, ILC_COLOR, 1, 1);
    ListView_SetImageList(lv, il, LVSIL_SMALL);
    check(il && ListView_GetImageList(lv, LVSIL_SMALL) == il, "an image list there and back");
    check(SetWindowSubclass(lv, sub, 7, WIDE) && SendMessageA(lv, WM_APP + 1, 0, 0) == WIDE + 7, "SetWindowSubclass: its data");
    DWORD_PTR ref = 0;
    check(GetWindowSubclass(lv, sub, 7, &ref) && ref == (DWORD_PTR)WIDE && RemoveWindowSubclass(lv, sub, 7), "GetWindowSubclass, RemoveWindowSubclass");
    DestroyWindow(lv);

    HWND tv = CreateWindowA(WC_TREEVIEWA, "", TVS_HASLINES, 0, 0, 200, 100, 0, 0, 0, 0);
    TVINSERTSTRUCTA in;
    memset(&in, 0, sizeof in);
    in.hInsertAfter = TVI_LAST; in.item.mask = TVIF_TEXT | TVIF_PARAM; in.item.pszText = "root"; in.item.lParam = WIDE;
    HTREEITEM root = TreeView_InsertItem(tv, &in);
    in.hParent = root; in.item.pszText = "leaf"; in.item.lParam = WIDE + 1;
    HTREEITEM leaf = TreeView_InsertItem(tv, &in);
    TVITEMA ti;
    memset(&ti, 0, sizeof ti);
    ti.mask = TVIF_PARAM | TVIF_TEXT; ti.hItem = leaf; ti.pszText = t; ti.cchTextMax = sizeof t;
    check(root && leaf && TreeView_GetItem(tv, &ti) && ti.lParam == WIDE + 1 && !strcmp(t, "leaf"), "a tree view's item");
    check(TreeView_GetChild(tv, root) == leaf && TreeView_GetParent(tv, leaf) == root, "... child and parent");
    DestroyWindow(tv);

    TBBUTTON b[2] = { { 0, 100, TBSTATE_ENABLED, BTNS_BUTTON, { 0 }, (DWORD_PTR)WIDE, 0 }, { 0, 101, TBSTATE_ENABLED, BTNS_CHECK, { 0 }, 5, 0 } }, g;
    HWND on = CreateWindowA("STATIC", "", WS_POPUP, 0, 0, 200, 100, 0, 0, 0, 0);
    HWND tb = CreateToolbarEx(on, 0, 1, 0, HINST_COMMCTRL, IDB_STD_SMALL_COLOR, b, 2, 16, 16, 16, 16, sizeof(TBBUTTON));
    memset(&g, 0, sizeof g);
    check(tb && SendMessageA(tb, TB_BUTTONCOUNT, 0, 0) == 2 && SendMessageA(tb, TB_GETBUTTON, 0, (LPARAM)&g) && g.idCommand == 100 && g.dwData == (DWORD_PTR)WIDE, "CreateToolbarEx: a button's data");
    check(SendMessageA(tb, TB_COMMANDTOINDEX, 101, 0) == 1 && (int)SendMessageA(tb, TB_COMMANDTOINDEX, 9, 0) == -1, "... TB_COMMANDTOINDEX");
    DestroyWindow(on);
    HWND on2 = CreateWindowA("STATIC", "", WS_POPUP, 0, 0, 200, 100, 0, 0, 0, 0);

    HWND cx = CreateWindowExA(0, "ComboBoxEx32", 0, WS_BORDER | WS_CHILD | WS_VISIBLE | CBS_DROPDOWN | CBS_AUTOHSCROLL, 0, 0, 100, 620, on2, 0, 0, 0);
    RECT cr;
    GetWindowRect(cx, &cr);
    check(cx && cr.bottom - cr.top > 10 && cr.bottom - cr.top < 40, "ComboBoxEx32: made 620 high, one line high");
    int high = cr.bottom - cr.top;
    SetWindowPos(cx, 0, 0, 0, 150, 300, SWP_NOMOVE | SWP_NOZORDER);
    GetWindowRect(cx, &cr);
    check(cr.right - cr.left == 150 && cr.bottom - cr.top == high, "... resized: wider, no higher");
    COMBOBOXEXITEMA ci;
    memset(&ci, 0, sizeof ci);
    ci.mask = CBEIF_TEXT | CBEIF_LPARAM; ci.pszText = "entry"; ci.lParam = WIDE;
    check(SendMessageA(cx, CBEM_INSERTITEMA, 0, (LPARAM)&ci) == 0, "... an item");
    ci.lParam = 0; ci.pszText = t; ci.cchTextMax = sizeof t;
    check(SendMessageA(cx, CBEM_GETITEMA, 0, (LPARAM)&ci) && ci.lParam == WIDE && !strcmp(t, "entry"), "... its text and lParam");
    /* The end of an edit is told to the parent. */
    oldp = (WNDPROC)SetWindowLongPtrA(on2, GWLP_WNDPROC, (LONG_PTR)endproc);
    HWND ed = (HWND)SendMessageA(cx, CBEM_GETEDITCONTROL, 0, 0);
    check(ed != 0, "... CBEM_GETEDITCONTROL");
    SetWindowTextA(cx, "entry");
    SendMessageA(ed, WM_KEYDOWN, VK_RETURN, 1);
    check(ends == 1 && end_why == CBENF_RETURN && end_sel == 0 && !strcmp(end_text, "entry"), "... Enter: CBEN_ENDEDIT with an item's text");
    SetWindowTextA(cx, "other");
    SendMessageA(ed, WM_KEYDOWN, VK_ESCAPE, 1);
    check(ends == 2 && end_why == CBENF_ESCAPE && end_sel == -1 && !strcmp(end_text, "other"), "... Esc: CBEN_ENDEDIT with another text");
    DestroyWindow(on2);

    /* A property sheet with a dialog template of its own. */
    struct { DLGTEMPLATE d; WORD menu, class, title; } dlg = { { DS_CONTROL | WS_CHILD, 0, 0, 0, 0, 100, 50 }, 0, 0, 0 };
    PROPSHEETPAGEA pg;
    memset(&pg, 0, sizeof pg);
    pg.dwSize = sizeof pg; pg.dwFlags = PSP_DLGINDIRECT | PSP_USETITLE; pg.pResource = &dlg.d; pg.pszTitle = "One"; pg.pfnDlgProc = page; pg.lParam = WIDE;
    PROPSHEETHEADERA hd;
    memset(&hd, 0, sizeof hd);
    hd.dwSize = sizeof hd; hd.dwFlags = PSH_PROPSHEETPAGE; hd.pszCaption = "Sheet"; hd.nPages = 1; hd.ppsp = &pg;
    INT_PTR pr = PropertySheetA(&hd);
    check(pr >= 0 && page_param == WIDE, "PropertySheet: the page's lParam, closed by OK");

    HDPA dpa = DPA_Create(4);
    int i = dpa ? DPA_InsertPtr(dpa, 0, (void *)WIDE) : -1;
    check(i == 0 && DPA_GetPtr(dpa, 0) == (void *)WIDE, "DPA: a pointer");
    DPA_Destroy(dpa);
}

/* ---- Out of a window procedure ---- */

static jmp_buf out;

static LRESULT CALLBACK jump_proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_APP)
        longjmp(out, 5);
    if (m == WM_APP + 2)
        return WIDE + l;
    return DefWindowProcA(h, m, w, l);
}

static void jumps(void)
{
    WNDCLASSA wc = { 0, jump_proc, 0, 0, GetModuleHandleA(0), 0, 0, 0, 0, "Lib32Jump" };
    RegisterClassA(&wc);
    volatile HWND h = CreateWindowA("Lib32Jump", "", 0, 0, 0, 0, 0, 0, 0, 0, 0);
    check(SendMessageA(h, WM_APP + 2, 0, 1) == WIDE + 1, "a message's result, all of it");
    volatile int n = 0;
    int r = setjmp(out);
    if (r == 0 || ++n < 100)
        SendMessageA(h, WM_APP, 0, 0);
    check(r == 5 && n == 100, "longjmp out of a window procedure, 100 times");
    check(SendMessageA(h, WM_APP + 2, 0, 2) == WIDE + 2 && DestroyWindow(h), "... the window still works");
}

/* What Microsoft's C runtime reads of the PEB at exit, and near it. */
static void peb(void)
{
#ifdef _WIN64
    char *peb = (char *)__readgsqword(0x60);
#else
    char *peb = (char *)__readfsdword(0x30);
#endif
    int w = sizeof(void *);
    char *p = *(char **)(peb + 4 * w);
    check(p && *(int *)(p + 8) == 1, "PEB: ProcessParameters, normalized");
    if (!p)
        return;
    check(*(HANDLE *)(p + 0x10 + 3 * w) == GetStdHandle(STD_OUTPUT_HANDLE), "... the standard output");
    check(!lstrcmpW(*(WCHAR **)(p + 0x10 + 13 * w), GetCommandLineW()), "... the command line");
    check(*(WORD *)(p + 0x10 + 12 * w) == 2 * lstrlenW(GetCommandLineW()), "... its length");
    CRITICAL_SECTION *lock = *(CRITICAL_SECTION **)(peb + (w == 8 ? 0x110 : 0xa0));
    check(lock && lock->OwningThread == 0, "PEB: LoaderLock, which nobody holds");
}

/* ---- The UCRT's standard streams ---- */

/* The UCRT's FILE: code with a UCRT of its own linked in writes through
 * the stdout it is given (IntelliJ's launcher does, for the Java VM). */
struct ufile {
    char *ptr, *base;
    int cnt, flags, file, charbuf, bufsiz;
    char *tmpfname;
    CRITICAL_SECTION lock;
};

static void ustreams(void)
{
    HMODULE m = LoadLibraryA("UCRTBASE");
    struct ufile *(__cdecl *iob)(unsigned) = (void *)GetProcAddress(m, "__acrt_iob_func");
    int (__cdecl *flush)(void *) = (void *)GetProcAddress(m, "fflush");
    int (__cdecl *put)(const char *, void *) = (void *)GetProcAddress(m, "fputs");
    int (__cdecl *no)(void *) = (void *)GetProcAddress(m, "_fileno");
    void (__cdecl *lock)(void *) = (void *)GetProcAddress(m, "_lock_file");
    void (__cdecl *unlock)(void *) = (void *)GetProcAddress(m, "_unlock_file");
    check(iob && flush && put && no && lock && unlock, "UCRTBASE's stream functions");
    if (!iob || !flush || !put || !no || !lock || !unlock)
        return;
    struct ufile *o = iob(1), *e = iob(2), was = *e;
    check(o->file == 1 && e->file == 2 && no(o) == 1 && no(e) == 2 && no(iob(0)) == 0, "UCRT FILEs: the descriptors");
    check((o->flags & 2) && (e->flags & 2) && o->base && o->bufsiz > 2 && o->ptr == o->base, "... flags and buffer");
    char name[MAX_PATH], got[128] = "";
    DWORD n = 0;
    GetTempPathA(sizeof name - 16, name);
    strcat(name, "ustream.tmp");
    fflush(stdout);
    int fd = _open(name, _O_CREAT | _O_TRUNC | _O_RDWR | _O_BINARY, 0600), save = _dup(1);
    _dup2(fd, 1);
    lock(o);
    int held = (DWORD)(ULONG_PTR)o->lock.OwningThread == GetCurrentThreadId();
    EnterCriticalSection(&o->lock);
    memcpy(o->ptr, "lib32: text put into stdout's buffer\n", 37);
    o->ptr += 37;
    LeaveCriticalSection(&o->lock);
    unlock(o);
    int r = put("then fputs\n", o), f = flush(o);
    _dup2(save, 1);
    _close(save);
    _close(fd);
    HANDLE h = CreateFileA(name, GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0);
    ReadFile(h, got, sizeof got - 1, &n, 0);
    CloseHandle(h);
    DeleteFileA(name);
    check(held && o->lock.OwningThread == 0, "... _lock_file takes the FILE's lock");
    check(r >= 0 && f == 0 && o->ptr == o->base && !memcmp(got, "lib32: text put into stdout's buffer", 36) && strstr(got, "then fputs"), "... what was put there comes out, in order");
    check(!memcmp(&was, e, sizeof was), "... stderr's is untouched");
}

int main(int argc, char **argv)
{
    peb();
    if (argc > 1 && !strcmp(argv[1], "child"))
        return 77;
    ordinals();
    winsock();
    shell();
    controls();
    jumps();
    ustreams();
    printf("lib32 done: %d failure(s) in %d checks\n", failures, checks);
    return failures != 0;
}
