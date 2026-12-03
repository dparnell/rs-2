/* DDECLI32: a Win32 DDE client for DDESRV32 (a DDEML server in another
 * process; "DDECLI32 16" uses WIN16's DDESRV16 instead). First in the
 * WM_DDE_* messages themselves (PackDDElParam's lParams, GMEM_DDESHARE
 * blocks): it initiates a conversation with RS2DDE|Clock, requests,
 * pokes, executes, starts and stops an advise loop, is refused an
 * unknown item and terminates. Then with DDEML: DdeConnect, synchronous
 * and asynchronous transactions, an advise loop, DdeQueryConvInfo and
 * the server's XTYP_DISCONNECT as it quits ("[quit]"). Writes PASS/FAIL
 * lines and "ddecli32 done: N failure(s)" to standard output. It starts
 * the server (CreateProcess) when none answers. A test of rs2's DDE
 * between processes (docs/WIN32.md). "DDECLI32 START" only starts
 * DDESRV32 and returns once it answers, for DDECLI16 to talk to it.
 * Then (or alone: "DDECLI32 PM") a PM program's DDE server, PMXTEST
 * DDESERVER, in messages and with DDEML: PM's DDE bridged. Meanwhile a
 * DDEML instance of this process sees the server's XTYP_REGISTER and
 * XTYP_UNREGISTER, and a monitor (APPCLASS_MONITOR) the server process's
 * callbacks, conversations, advise loops and messages (XTYP_MONITOR).
 * Held callbacks (DdeEnableCallback, CBR_BLOCK, DdeAbandonTransaction)
 * with a server of its own process and the other's ("[block]"). Last, a
 * PM program's DDEML server, PMXTEST DDEMLSERVER: its registrations and
 * callbacks reach this process's instance and monitor. */

#include <windows.h>
#include <dde.h>
#include <ddeml.h>
#include <stdio.h>
#include <string.h>

static HWND hMain, server;
static int failures, ndata, nack;
static UINT_PTR ack_status, ack_hi;
static char data[128], line[200];
static BOOL terminated;
static char shown[24][100];
static int nshown;

static void out(const char *s)
{
    fputs(s, stdout);
    fflush(stdout);
    if (nshown < 24)
        lstrcpynA(shown[nshown++], s, 100);
    if (hMain)
        InvalidateRect(hMain, NULL, TRUE);
}

static void check(int ok, const char *what)
{
    sprintf(line, "%s %s\n", ok ? "PASS" : "FAIL", what);
    out(line);
    if (!ok)
        failures++;
}

/* Run the message loop until *flag changes from `was` or ms pass. */
static BOOL wait_for(int *flag, int was, DWORD ms)
{
    DWORD start = GetTickCount();
    MSG msg;
    while (*flag == was && GetTickCount() - start < ms) {
        if (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        } else {
            Sleep(10);
        }
    }
    return *flag != was;
}

static void delay(DWORD ms)
{
    int never = 0;
    wait_for(&never, 0, ms);
}

static void post(UINT msg, LPARAM lp)
{
    if (!PostMessageA(server, msg, (WPARAM)hMain, lp))
        check(0, "PostMessage to the server");
}

/* WM_DDE_REQUEST: the data (TRUE) or a negative WM_DDE_ACK. */
static BOOL request(const char *item)
{
    int n = ndata, a = nack;
    DWORD start = GetTickCount();
    post(WM_DDE_REQUEST, PackDDElParam(WM_DDE_REQUEST, CF_TEXT, GlobalAddAtomA(item)));
    while (ndata == n && nack == a && GetTickCount() - start < 5000)
        wait_for(&ndata, n, 50);
    return ndata != n;
}

/* A DDESHARE block: flags, format, text (WM_DDE_POKE, WM_DDE_ADVISE). */
static HGLOBAL block(WORD flags, const char *text)
{
    HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE | GMEM_DDESHARE, 4 + (text ? lstrlenA(text) + 1 : 0));
    WORD *p = (WORD *)GlobalLock(h);
    p[0] = flags;
    p[1] = CF_TEXT;
    if (text)
        lstrcpyA((LPSTR)(p + 2), text);
    GlobalUnlock(h);
    return h;
}

static BOOL wait_ack(void)
{
    int a = nack;
    return wait_for(&nack, a, 5000);
}

static BOOL execute(const char *cmd)
{
    HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE | GMEM_DDESHARE, lstrlenA(cmd) + 1);
    int a = nack;
    lstrcpyA((LPSTR)GlobalLock(h), cmd);
    GlobalUnlock(h);
    post(WM_DDE_EXECUTE, (LPARAM)h);
    if (!wait_for(&nack, a, 5000))
        return FALSE;
    /* The server gives the commands back with the ACK: ours to free. */
    if ((HGLOBAL)ack_hi != h)
        check(0, "WM_DDE_ACK of an execute names its commands");
    GlobalFree((HGLOBAL)ack_hi);
    return (ack_status & 0x8000) != 0;
}

static void start_server(const char *exe)
{
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    char cmd[64];
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    lstrcpyA(cmd, exe);
    check(CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi), "no server yet: CreateProcess of the server");
}

/* ---- In WM_DDE_* messages ---- */

/* A conversation with app|topic: the server (command line `exe`)
 * started if none answers. */
static void initiate_with(const char *exe, const char *app_, const char *topic_)
{
    ATOM app = GlobalAddAtomA(app_), topic = GlobalAddAtomA(topic_);
    int tries;
    server = 0;
    terminated = FALSE;
    SendMessageA(HWND_BROADCAST, WM_DDE_INITIATE, (WPARAM)hMain, MAKELONG(app, topic));
    if (!server)
        start_server(exe);
    for (tries = 0; tries < 40 && !server; tries++) {
        SendMessageA(HWND_BROADCAST, WM_DDE_INITIATE, (WPARAM)hMain, MAKELONG(app, topic));
        if (!server)
            delay(250);
    }
    check(server != 0, "WM_DDE_INITIATE: the server answers with WM_DDE_ACK");
    GlobalDeleteAtom(app);
    GlobalDeleteAtom(topic);
}

static void initiate(const char *exe)
{
    initiate_with(exe, "RS2DDE", "Clock");
}

static void messages(const char *exe)
{
    int n;
    HGLOBAL h;

    sprintf(line, "ddecli32: DDE messages with %s\n", exe);
    out(line);
    initiate(exe);
    if (!server)
        return;
    {
        DWORD pid = 0;
        GetWindowThreadProcessId(server, &pid);
        check(pid != GetCurrentProcessId() && IsWindow(server), "the server's window is another process's");
        check(ImpersonateDdeClientWindow(hMain, server), "ImpersonateDdeClientWindow");
    }

    check(request("Time") && lstrlenA(data) == 8 && data[2] == ':' && data[5] == ':', "WM_DDE_REQUEST Time: WM_DDE_DATA with hh:mm:ss");
    sprintf(line, "  Time is %s\n", data);
    out(line);

    /* fRelease: the server frees it. */
    h = block(0x2000, "Hello from DDECLI32");
    post(WM_DDE_POKE, PackDDElParam(WM_DDE_POKE, (UINT_PTR)h, GlobalAddAtomA("Text")));
    check(wait_ack() && (ack_status & 0x8000), "WM_DDE_POKE Text: a positive WM_DDE_ACK");
    check(request("Text") && lstrcmpA(data, "Hello from DDECLI32") == 0, "WM_DDE_REQUEST Text: the text poked");

    check(execute("[set 41]") && execute("[inc]"), "WM_DDE_EXECUTE [set 41] and [inc]: positive ACKs");
    check(request("Counter") && lstrcmpA(data, "42") == 0, "WM_DDE_REQUEST Counter: 42");

    /* An advise loop with acknowledgements (fAckReq). */
    h = block(0x8000, NULL);
    post(WM_DDE_ADVISE, PackDDElParam(WM_DDE_ADVISE, (UINT_PTR)h, GlobalAddAtomA("Counter")));
    check(wait_ack() && (ack_status & 0x8000), "WM_DDE_ADVISE Counter: a positive WM_DDE_ACK");
    n = ndata;
    execute("[inc]");
    wait_for(&ndata, n, 5000);
    check(ndata != n && lstrcmpA(data, "43") == 0, "the advise loop sends WM_DDE_DATA 43 after [inc]");

    check(!request("Nope") && (ack_status & 0x8000) == 0, "WM_DDE_REQUEST of an unknown item: a negative WM_DDE_ACK");

    post(WM_DDE_UNADVISE, PackDDElParam(WM_DDE_UNADVISE, CF_TEXT, GlobalAddAtomA("Counter")));
    check(wait_ack() && (ack_status & 0x8000), "WM_DDE_UNADVISE Counter: a positive WM_DDE_ACK");
    n = ndata;
    execute("[inc]");
    check(!wait_for(&ndata, n, 1000), "no WM_DDE_DATA after the advise loop stopped");

    /* Our end of the conversation: the server answers. */
    post(WM_DDE_TERMINATE, 0);
    wait_for(&terminated, FALSE, 5000);
    check(terminated, "WM_DDE_TERMINATE: the server's WM_DDE_TERMINATE");
    server = 0;
}

/* ---- Another process's registrations, a monitor ---- */

static DWORD watch, mon;
static int registered, unregistered, mon_exec, mon_conv, mon_link, mon_msgs, mon_pm_data, mon_item;
static char reg_svc[64], reg_spec[64];
/* The service whose registrations are counted. */
static const char *watch_name = "RS2DDE";

static HDDEDATA CALLBACK WatchCallback(UINT type, UINT fmt, HCONV conv, HSZ hsz1, HSZ hsz2,
                                       HDDEDATA hdata, ULONG_PTR d1, ULONG_PTR d2)
{
    char n[64];
    DdeQueryStringA(watch, hsz1, n, sizeof n, CP_WINANSI);
    if (lstrcmpiA(n, watch_name) != 0)
        return 0;
    if (type == XTYP_REGISTER) {
        lstrcpyA(reg_svc, n);
        DdeQueryStringA(watch, hsz2, reg_spec, sizeof reg_spec, CP_WINANSI);
        registered++;
    } else if (type == XTYP_UNREGISTER) {
        unregistered++;
    }
    return 0;
}

static HDDEDATA CALLBACK MonCallback(UINT type, UINT fmt, HCONV conv, HSZ hsz1, HSZ hsz2,
                                     HDDEDATA hdata, ULONG_PTR d1, ULONG_PTR d2)
{
    char n[64];
    DWORD me = GetCurrentProcessId();
    if (type != XTYP_MONITOR || !hdata)
        return 0;
    switch (d2) {
    case MF_CALLBACKS: {
        MONCBSTRUCT *m = (MONCBSTRUCT *)DdeAccessData(hdata, NULL);
        /* (Windows' is 120 bytes; Open Watcom's enums in CONVCONTEXT's
         * SECURITY_QUALITY_OF_SERVICE are bytes: its sizeof is less.) */
        if (m && m->cb == 120 && (DWORD)(ULONG_PTR)m->hTask != me && m->wType == XTYP_EXECUTE)
            mon_exec++;
        DdeUnaccessData(hdata);
        break;
    }
    case MF_CONV: {
        MONCONVSTRUCT *m = (MONCONVSTRUCT *)DdeAccessData(hdata, NULL);
        n[0] = 0;
        if (m && m->cb == sizeof *m)
            DdeQueryStringA(mon, m->hszSvc, n, sizeof n, CP_WINANSI);
        if (m && (DWORD)(ULONG_PTR)m->hTask != me && m->fConnect && lstrcmpiA(n, "RS2DDE") == 0)
            mon_conv++;
        DdeUnaccessData(hdata);
        break;
    }
    case MF_LINKS: {
        MONLINKSTRUCT *m = (MONLINKSTRUCT *)DdeAccessData(hdata, NULL);
        n[0] = 0;
        if (m && m->cb == sizeof *m)
            DdeQueryStringA(mon, m->hszItem, n, sizeof n, CP_WINANSI);
        if (m && (DWORD)(ULONG_PTR)m->hTask != me && m->fEstablished && m->fServer && lstrcmpiA(n, "Counter") == 0)
            mon_link++;
        DdeUnaccessData(hdata);
        break;
    }
    case MF_POSTMSGS: {
        MONMSGSTRUCT *m = (MONMSGSTRUCT *)DdeAccessData(hdata, NULL);
        /* The server's WM_DDE_DATA to our window. */
        if (m && m->cb == sizeof *m && (DWORD)(ULONG_PTR)m->hTask != me && m->wMsg == WM_DDE_DATA && m->hwndTo == hMain)
            mon_msgs++;
        /* Any process's (a PM program's DDESTRUCT as PMDDEML's hooks see
         * it taken off our queue). */
        if (m && m->cb == sizeof *m && m->wMsg == WM_DDE_DATA && m->hwndTo == hMain)
            mon_pm_data++;
        /* Its item: the atom in lParam's high word (held for us). */
        if (m && m->cb == sizeof *m && m->wMsg == WM_DDE_DATA && m->hwndTo == hMain) {
            char it[32];
            it[0] = 0;
            GlobalGetAtomNameA((ATOM)m->dmhd.uiHi, it, sizeof it);
            if (lstrcmpiA(it, "Time") == 0 || lstrcmpiA(it, "Text") == 0 || lstrcmpiA(it, "Counter") == 0 || lstrcmpiA(it, "Greeting") == 0)
                mon_item++;
        }
        DdeUnaccessData(hdata);
        break;
    }
    }
    return 0;
}

/* Before the server starts: an instance for its registrations, a
 * monitor for what it does. */
static void watch_start(void)
{
    watch = mon = 0;
    check(DdeInitializeA(&watch, WatchCallback, APPCMD_CLIENTONLY, 0) == DMLERR_NO_ERROR, "DdeInitialize: an instance to see registrations");
    check(DdeInitializeA(&mon, MonCallback, APPCLASS_MONITOR | MF_CALLBACKS | MF_CONV | MF_LINKS | MF_POSTMSGS, 0) == DMLERR_NO_ERROR,
          "DdeInitialize: APPCLASS_MONITOR");
}

static void watch_registered(void)
{
    wait_for(&registered, 0, 3000);
    check(registered > 0, "XTYP_REGISTER RS2DDE from the server process");
    check(_strnicmp(reg_spec, "RS2DDE(0x", 9) == 0, "XTYP_REGISTER's hsz2: the instance-specific name");
}

static void watch_end(void)
{
    wait_for(&unregistered, 0, 3000);
    check(unregistered > 0, "XTYP_UNREGISTER RS2DDE as the server quits");
    check(mon_conv > 0, "XTYP_MONITOR MF_CONV: the server process's conversation with RS2DDE");
    check(mon_link > 0, "XTYP_MONITOR MF_LINKS: the server's advise loop on Counter");
    check(mon_exec > 0, "XTYP_MONITOR MF_CALLBACKS: the server's XTYP_EXECUTE");
    check(mon_msgs > 0, "XTYP_MONITOR MF_POSTMSGS: the server's WM_DDE_DATA to us");
    check(mon_item > 0, "MF_POSTMSGS: its item, the atom in lParam's high word, still there for the monitor");
    check(DdeUninitialize(mon) && DdeUninitialize(watch), "DdeUninitialize of both");
}

/* ---- DDEML ---- */

static DWORD inst;
static int advdata, completed, disconnected;
static char advtext[64], asynctext[64];
static DWORD async_id, async_done_id;

static HDDEDATA CALLBACK CliCallback(UINT type, UINT fmt, HCONV conv, HSZ hsz1, HSZ hsz2,
                                     HDDEDATA hdata, ULONG_PTR d1, ULONG_PTR d2)
{
    switch (type) {
    case XTYP_ADVDATA:
        DdeGetData(hdata, (BYTE *)advtext, sizeof advtext, 0);
        advdata++;
        return (HDDEDATA)DDE_FACK;
    case XTYP_XACT_COMPLETE:
        if (hdata)
            DdeGetData(hdata, (BYTE *)asynctext, sizeof asynctext, 0);
        async_done_id = (DWORD)d1;
        completed++;
        return 0;
    case XTYP_DISCONNECT:
        disconnected++;
        return 0;
    }
    return 0;
}

/* ---- Held callbacks: a server of this process ---- */

static DWORD lsrv;
static HSZ lsvc, ltopic;
static int local_block, local_requests;

static HDDEDATA CALLBACK LocalCallback(UINT type, UINT fmt, HCONV conv, HSZ hsz1, HSZ hsz2,
                                       HDDEDATA hdata, ULONG_PTR d1, ULONG_PTR d2)
{
    switch (type) {
    case XTYP_CONNECT:
        return (HDDEDATA)(DdeCmpStringHandles(hsz1, ltopic) == 0);
    case XTYP_REQUEST:
        if (local_block) {
            /* Held; enabled again by a timer (CliWndProc). */
            local_block = 0;
            SetTimer(hMain, 7, 300, NULL);
            return CBR_BLOCK;
        }
        local_requests++;
        return DdeCreateDataHandle(lsrv, (BYTE *)"local", 6, 0, hsz2, CF_TEXT, 0);
    }
    return 0;
}

/* The client's callbacks (DdeEnableCallback, CBR_BLOCK), an
 * asynchronous transaction abandoned: with a server in this process,
 * then with the other process's (cv; its counter at `count`). */
static void held(HCONV cv, HSZ counter, int count)
{
    HSZ item;
    HCONV lcv;
    HDDEDATA d;
    DWORD res, id1, id2, t0;
    char got[64], want[16];
    int n;

    check(DdeInitializeA(&lsrv, LocalCallback, CBF_SKIP_REGISTRATIONS | CBF_SKIP_UNREGISTRATIONS, 0) == DMLERR_NO_ERROR,
          "DdeInitialize: a server of this process (LOCAL|Test)");
    lsvc = DdeCreateStringHandleA(lsrv, "LOCAL", CP_WINANSI);
    ltopic = DdeCreateStringHandleA(lsrv, "Test", CP_WINANSI);
    item = DdeCreateStringHandleA(inst, "Thing", CP_WINANSI);
    DdeNameService(lsrv, lsvc, 0, DNS_REGISTER);
    lcv = DdeConnect(inst, lsvc, ltopic, NULL);
    check(lcv != 0, "DdeConnect LOCAL|Test");

    /* Disabled: an asynchronous request waits; the server has it held. */
    check(DdeEnableCallback(lsrv, 0, EC_DISABLE), "DdeEnableCallback(server, 0, EC_DISABLE)");
    n = completed;
    check(DdeClientTransaction(NULL, 0, lcv, item, CF_TEXT, XTYP_REQUEST, TIMEOUT_ASYNC, &id1) != 0, "XTYP_REQUEST TIMEOUT_ASYNC to it");
    delay(300);
    check(completed == n && local_requests == 0 && DdeEnableCallback(lsrv, 0, EC_QUERYWAITING), "held: no callback yet, EC_QUERYWAITING says so");
    {
        CONVINFO ci;
        memset(&ci, 0, sizeof ci);
        ci.cb = sizeof ci;
        check(DdeQueryConvInfo(lcv, id1, &ci) && ci.wType == XTYP_REQUEST && ci.wFmt == CF_TEXT && DdeCmpStringHandles(ci.hszItem, item) == 0,
              "DdeQueryConvInfo of the held transaction: its type, format, item");
    }
    /* A synchronous one times out meanwhile. */
    check(!DdeClientTransaction(NULL, 0, lcv, item, CF_TEXT, XTYP_REQUEST, 300, &res) && DdeGetLastError(inst) == DMLERR_DATAACKTIMEOUT,
          "a synchronous XTYP_REQUEST times out (DMLERR_DATAACKTIMEOUT)");
    check(DdeEnableCallback(lsrv, 0, EC_ENABLEALL), "EC_ENABLEALL");
    asynctext[0] = 0;
    wait_for(&completed, n, 3000);
    check(completed != n && async_done_id == id1 && lstrcmpA(asynctext, "local") == 0, "the held request runs: XTYP_XACT_COMPLETE with its data");

    /* EC_ENABLEONE: one of two held requests. */
    DdeEnableCallback(lsrv, 0, EC_DISABLE);
    n = completed;
    DdeClientTransaction(NULL, 0, lcv, item, CF_TEXT, XTYP_REQUEST, TIMEOUT_ASYNC, &id1);
    DdeClientTransaction(NULL, 0, lcv, item, CF_TEXT, XTYP_REQUEST, TIMEOUT_ASYNC, &id2);
    DdeEnableCallback(lsrv, 0, EC_ENABLEONE);
    delay(400);
    check(completed == n + 1 && async_done_id == id1, "EC_ENABLEONE: one of two held requests");
    DdeEnableCallback(lsrv, 0, EC_ENABLEALL);
    wait_for(&completed, n + 1, 3000);
    check(completed == n + 2 && async_done_id == id2, "EC_ENABLEALL: the other");

    /* DdeAbandonTransaction: a held one is forgotten. */
    DdeEnableCallback(lsrv, 0, EC_DISABLE);
    n = completed;
    DdeClientTransaction(NULL, 0, lcv, item, CF_TEXT, XTYP_REQUEST, TIMEOUT_ASYNC, &id1);
    check(DdeAbandonTransaction(inst, lcv, id1), "DdeAbandonTransaction of a held request");
    DdeEnableCallback(lsrv, 0, EC_ENABLEALL);
    delay(400);
    check(completed == n, "no XTYP_XACT_COMPLETE for it");

    /* CBR_BLOCK: the callback holds a synchronous request; a timer
     * enables callbacks again and the request is answered. */
    local_block = 1;
    t0 = GetTickCount();
    d = DdeClientTransaction(NULL, 0, lcv, item, CF_TEXT, XTYP_REQUEST, 3000, &res);
    got[0] = 0;
    if (d) {
        DdeGetData(d, (BYTE *)got, sizeof got, 0);
        DdeFreeDataHandle(d);
    }
    check(lstrcmpA(got, "local") == 0 && GetTickCount() - t0 >= 200, "CBR_BLOCK: the synchronous request answered once enabled");
    DdeDisconnect(lcv);
    DdeFreeStringHandle(inst, item);
    DdeFreeStringHandle(lsrv, lsvc);
    DdeFreeStringHandle(lsrv, ltopic);
    DdeUninitialize(lsrv);

    /* The other process's server: CBR_BLOCK there ("[block]"). */
    sprintf(want, "%d", count);
    check(DdeClientTransaction((BYTE *)"[block]", 8, cv, 0, 0, XTYP_EXECUTE, 5000, &res) != 0, "XTYP_EXECUTE [block]");
    t0 = GetTickCount();
    d = DdeClientTransaction(NULL, 0, cv, counter, CF_TEXT, XTYP_REQUEST, 5000, &res);
    got[0] = 0;
    if (d) {
        DdeGetData(d, (BYTE *)got, sizeof got, 0);
        DdeFreeDataHandle(d);
    }
    check(lstrcmpA(got, want) == 0 && GetTickCount() - t0 >= 300, "the server's CBR_BLOCK: the request answered once it enables callbacks");

    /* Our callbacks disabled: its advise data waits. */
    check(DdeClientTransaction(NULL, 0, cv, counter, CF_TEXT, XTYP_ADVSTART, 5000, &res) != 0, "XTYP_ADVSTART Counter");
    check(DdeEnableCallback(inst, cv, EC_DISABLE), "DdeEnableCallback(client, conversation, EC_DISABLE)");
    n = advdata;
    DdeClientTransaction((BYTE *)"[inc]", 6, cv, 0, 0, XTYP_EXECUTE, 5000, &res);
    delay(500);
    check(advdata == n && DdeEnableCallback(inst, cv, EC_QUERYWAITING), "the server's advise data held (EC_QUERYWAITING)");
    DdeEnableCallback(inst, cv, EC_ENABLEALL);
    wait_for(&advdata, n, 3000);
    sprintf(want, "%d", count + 1);
    check(advdata != n && lstrcmpA(advtext, want) == 0, "EC_ENABLEALL: the held XTYP_ADVDATA");
    DdeClientTransaction(NULL, 0, cv, counter, CF_TEXT, XTYP_ADVSTOP, 5000, &res);

    /* An asynchronous request the server holds, abandoned. */
    DdeClientTransaction((BYTE *)"[block]", 8, cv, 0, 0, XTYP_EXECUTE, 5000, &res);
    n = completed;
    DdeClientTransaction(NULL, 0, cv, counter, CF_TEXT, XTYP_REQUEST, TIMEOUT_ASYNC, &id1);
    check(DdeAbandonTransaction(inst, cv, id1), "DdeAbandonTransaction of the server's held request");
    delay(1000);
    check(completed == n, "no XTYP_XACT_COMPLETE for it (its late answer let go)");
}

/* Program Manager: nothing serves PROGMAN, so W32USER's stand-in
 * answers (setup programs make their groups this way). */
static void progman(void)
{
    DWORD pinst = 0, res;
    HSZ pm, groups;
    HCONV pc;
    HDDEDATA d;
    char got[512];

    out("ddecli32: Program Manager (PROGMAN)\n");
    check(DdeInitializeA(&pinst, CliCallback, APPCMD_CLIENTONLY, 0) == DMLERR_NO_ERROR, "DdeInitialize (for PROGMAN)");
    pm = DdeCreateStringHandleA(pinst, "PROGMAN", CP_WINANSI);
    groups = DdeCreateStringHandleA(pinst, "Groups", CP_WINANSI);
    pc = DdeConnect(pinst, pm, pm, NULL);
    check(pc != 0, "DdeConnect PROGMAN|PROGMAN: the stand-in answers");
    if (pc) {
        static const char make[] = "[CreateGroup(\"RS2 DDE Test\")][AddItem(\"C:\\RS2\\DDESRV32.EXE\",\"DDE Server\")]";
        static const char drop[] = "[DeleteGroup(\"RS2 DDE Test\")]";
        check(DdeClientTransaction((BYTE *)make, sizeof make, pc, 0, 0, XTYP_EXECUTE, 5000, &res) && (res & DDE_FACK),
              "XTYP_EXECUTE [CreateGroup][AddItem]: DDE_FACK");
        d = DdeClientTransaction(NULL, 0, pc, groups, CF_TEXT, XTYP_REQUEST, 5000, &res);
        got[0] = 0;
        if (d) {
            DdeGetData(d, (BYTE *)got, sizeof got - 1, 0);
            DdeFreeDataHandle(d);
        }
        check(strstr(got, "RS2 DDE Test") != NULL, "XTYP_REQUEST Groups: lists the new group");
        check(DdeClientTransaction((BYTE *)drop, sizeof drop, pc, 0, 0, XTYP_EXECUTE, 5000, &res) && (res & DDE_FACK),
              "XTYP_EXECUTE [DeleteGroup]: DDE_FACK");
        d = DdeClientTransaction(NULL, 0, pc, groups, CF_TEXT, XTYP_REQUEST, 5000, &res);
        got[0] = 0;
        if (d) {
            DdeGetData(d, (BYTE *)got, sizeof got - 1, 0);
            DdeFreeDataHandle(d);
        }
        check(strstr(got, "RS2 DDE Test") == NULL, "XTYP_REQUEST Groups: the group is gone");
        check(DdeDisconnect(pc), "DdeDisconnect PROGMAN");
    }
    DdeFreeStringHandle(pinst, pm);
    DdeFreeStringHandle(pinst, groups);
    DdeUninitialize(pinst);
}

static void ddeml(void)
{
    HSZ svc, topic, time_, text, counter, nope;
    HCONV cv;
    HDDEDATA d;
    DWORD res = 0;
    char got[64];
    CONVINFO ci;
    int n;

    out("ddecli32: DDEML\n");
    check(DdeInitializeA(&inst, CliCallback, APPCMD_CLIENTONLY, 0) == DMLERR_NO_ERROR, "DdeInitialize (client only)");
    svc = DdeCreateStringHandleA(inst, "RS2DDE", CP_WINANSI);
    topic = DdeCreateStringHandleA(inst, "Clock", CP_WINANSI);
    time_ = DdeCreateStringHandleA(inst, "Time", CP_WINANSI);
    text = DdeCreateStringHandleA(inst, "Text", CP_WINANSI);
    counter = DdeCreateStringHandleA(inst, "Counter", CP_WINANSI);
    nope = DdeCreateStringHandleA(inst, "Nope", CP_WINANSI);

    cv = DdeConnect(inst, svc, topic, NULL);
    check(cv != 0, "DdeConnect RS2DDE|Clock: the server in the other process");
    if (!cv)
        return;
    memset(&ci, 0, sizeof ci);
    ci.cb = sizeof ci;
    check(DdeQueryConvInfo(cv, QID_SYNC, &ci) && (ci.wStatus & ST_CONNECTED) && (ci.wStatus & ST_CLIENT) &&
          DdeCmpStringHandles(ci.hszTopic, topic) == 0 && ci.hwndPartner != 0,
          "DdeQueryConvInfo: connected, a client, the topic, the server's window");

    d = DdeClientTransaction(NULL, 0, cv, time_, CF_TEXT, XTYP_REQUEST, 5000, &res);
    got[0] = 0;
    if (d) {
        DdeGetData(d, (BYTE *)got, sizeof got, 0);
        DdeFreeDataHandle(d);
    }
    check(d && lstrlenA(got) == 8 && got[2] == ':', "XTYP_REQUEST Time: hh:mm:ss");

    check(DdeClientTransaction((BYTE *)"Poked by DDEML", 15, cv, text, CF_TEXT, XTYP_POKE, 5000, &res) && (res & DDE_FACK),
          "XTYP_POKE Text: DDE_FACK");
    d = DdeClientTransaction(NULL, 0, cv, text, CF_TEXT, XTYP_REQUEST, 5000, &res);
    got[0] = 0;
    if (d) {
        DdeGetData(d, (BYTE *)got, sizeof got, 0);
        DdeFreeDataHandle(d);
    }
    check(lstrcmpA(got, "Poked by DDEML") == 0, "XTYP_REQUEST Text: the text poked");

    check(DdeClientTransaction((BYTE *)"[set 7]", 8, cv, 0, 0, XTYP_EXECUTE, 5000, &res) != 0, "XTYP_EXECUTE [set 7]");
    check(!DdeClientTransaction(NULL, 0, cv, nope, CF_TEXT, XTYP_REQUEST, 5000, &res), "XTYP_REQUEST of an unknown item fails");

    check(DdeClientTransaction(NULL, 0, cv, counter, CF_TEXT, XTYP_ADVSTART | XTYPF_ACKREQ, 5000, &res) != 0, "XTYP_ADVSTART Counter");
    n = advdata;
    DdeClientTransaction((BYTE *)"[inc]", 6, cv, 0, 0, XTYP_EXECUTE, 5000, &res);
    wait_for(&advdata, n, 5000);
    check(advdata != n && lstrcmpA(advtext, "8") == 0, "XTYP_ADVDATA Counter 8 after [inc]");

    /* An asynchronous request completes with XTYP_XACT_COMPLETE. */
    n = completed;
    check(DdeClientTransaction(NULL, 0, cv, counter, CF_TEXT, XTYP_REQUEST, TIMEOUT_ASYNC, &async_id) != 0 && async_id != 0,
          "XTYP_REQUEST TIMEOUT_ASYNC: a transaction ID");
    wait_for(&completed, n, 5000);
    check(completed != n && async_done_id == async_id && lstrcmpA(asynctext, "8") == 0, "XTYP_XACT_COMPLETE with the data");

    check(DdeClientTransaction(NULL, 0, cv, counter, CF_TEXT, XTYP_ADVSTOP, 5000, &res) != 0, "XTYP_ADVSTOP Counter");
    n = advdata;
    DdeClientTransaction((BYTE *)"[inc]", 6, cv, 0, 0, XTYP_EXECUTE, 5000, &res);
    check(!wait_for(&advdata, n, 1000), "no XTYP_ADVDATA after XTYP_ADVSTOP");

    held(cv, counter, 9);

    /* The server quits: its conversations end. */
    n = disconnected;
    check(DdeClientTransaction((BYTE *)"[quit]", 7, cv, 0, 0, XTYP_EXECUTE, 5000, &res) != 0, "XTYP_EXECUTE [quit]");
    wait_for(&disconnected, n, 5000);
    check(disconnected != n, "XTYP_DISCONNECT as the server quits");

    DdeFreeStringHandle(inst, svc);
    DdeFreeStringHandle(inst, topic);
    DdeFreeStringHandle(inst, time_);
    DdeFreeStringHandle(inst, text);
    DdeFreeStringHandle(inst, counter);
    DdeFreeStringHandle(inst, nope);
    check(DdeUninitialize(inst), "DdeUninitialize");
}

static LRESULT CALLBACK CliWndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp)
{
    switch (msg) {
    case WM_TIMER:
        if (wp == 7) {
            KillTimer(hwnd, 7);
            DdeEnableCallback(lsrv, 0, EC_ENABLEALL);
        }
        return 0;
    case WM_DDE_ACK: {
        UINT_PTR lo, hi;
        if (!server) {
            /* The answer to WM_DDE_INITIATE (sent, not packed). */
            server = (HWND)wp;
            GlobalDeleteAtom(LOWORD(lp));
            GlobalDeleteAtom(HIWORD(lp));
            return 0;
        }
        if ((HWND)wp != server) {
            /* A second server: not wanted. */
            if (!InSendMessage())
                FreeDDElParam(msg, lp);
            PostMessageA((HWND)wp, WM_DDE_TERMINATE, (WPARAM)hwnd, 0);
            return 0;
        }
        UnpackDDElParam(msg, lp, &lo, &hi);
        FreeDDElParam(msg, lp);
        ack_status = lo;
        ack_hi = hi;
        if (hi && hi < 0x10000)
            GlobalDeleteAtom((ATOM)hi);
        nack++;
        return 0;
    }
    case WM_DDE_DATA: {
        UINT_PTR lo, hi;
        HGLOBAL h;
        WORD *p, flags;
        UnpackDDElParam(msg, lp, &lo, &hi);
        h = (HGLOBAL)lo;
        p = (WORD *)GlobalLock(h);
        flags = p ? p[0] : 0;
        if (p)
            lstrcpynA(data, (LPSTR)(p + 2), sizeof data);
        GlobalUnlock(h);
        /* fAckReq: acknowledge (with the item); fRelease: ours to free. */
        if (flags & 0x8000)
            PostMessageA((HWND)wp, WM_DDE_ACK, (WPARAM)hwnd, ReuseDDElParam(lp, WM_DDE_DATA, WM_DDE_ACK, 0x8000, hi));
        else {
            FreeDDElParam(msg, lp);
            GlobalDeleteAtom((ATOM)hi);
        }
        if (flags & 0x2000)
            GlobalFree(h);
        ndata++;
        return 0;
    }
    case WM_DDE_TERMINATE:
        terminated = TRUE;
        return 0;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(hwnd, &ps);
        TEXTMETRICA tm;
        int i;
        GetTextMetricsA(dc, &tm);
        for (i = 0; i < nshown; i++) {
            int n = lstrlenA(shown[i]);
            while (n && (shown[i][n - 1] == '\n' || shown[i][n - 1] == '\r'))
                n--;
            TextOutA(dc, 8, 6 + i * tm.tmHeight, shown[i], n);
        }
        EndPaint(hwnd, &ps);
        return 0;
    }
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(hwnd, msg, wp, lp);
}

/* ---- A PM program's DDE server (PMXTEST DDESERVER: PMXTEST|System) ---- */

#define PMXTEST "C:\\RS2\\PMXTEST.EXE DDESERVER"

/* A PM program's DDEML server (PMXTEST DDEMLSERVER: PMXDDEML|Test): its
 * registration reaches our instance, its callbacks our monitor. */
static void pm_ddeml_server(void)
{
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    char cmd[64] = "C:\\RS2\\PMXTEST.EXE DDEMLSERVER";
    HSZ svc, topic, item;
    HCONV cv;
    HDDEDATA d;
    DWORD res;
    char got[64];

    out("ddecli32: a PM program's DDEML server (PMXTEST DDEMLSERVER)\n");
    watch_name = "PMXDDEML";
    registered = unregistered = mon_exec = 0;
    watch_start();
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    check(CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi), "CreateProcess PMXTEST DDEMLSERVER");
    wait_for(&registered, 0, 10000);
    check(registered > 0, "the PM server's XTYP_REGISTER PMXDDEML (PMDDEML to Windows DDEML)");
    inst = 0;
    check(DdeInitializeA(&inst, CliCallback, APPCMD_CLIENTONLY, 0) == DMLERR_NO_ERROR, "DdeInitialize (client only)");
    svc = DdeCreateStringHandleA(inst, "PMXDDEML", CP_WINANSI);
    topic = DdeCreateStringHandleA(inst, "Test", CP_WINANSI);
    item = DdeCreateStringHandleA(inst, "Greeting", CP_WINANSI);
    cv = DdeConnect(inst, svc, topic, NULL);
    check(cv != 0, "DdeConnect PMXDDEML|Test: the PM DDEML server");
    if (cv) {
        d = DdeClientTransaction(NULL, 0, cv, item, CF_TEXT, XTYP_REQUEST, 5000, &res);
        got[0] = 0;
        if (d) {
            DdeGetData(d, (BYTE *)got, sizeof got - 1, 0);
            DdeFreeDataHandle(d);
        }
        check(_strnicmp(got, "hello from ddeml", 16) == 0, "XTYP_REQUEST Greeting: its data");
        DdeClientTransaction((BYTE *)"[bye]", 6, cv, 0, 0, XTYP_EXECUTE, 5000, &res);
        DdeDisconnect(cv);
    }
    wait_for(&unregistered, 0, 5000);
    check(unregistered > 0, "the PM server's XTYP_UNREGISTER as it quits");
    check(mon_exec > 0, "XTYP_MONITOR MF_CALLBACKS: the PM server's XTYP_EXECUTE (PMDDEML's report)");
    check(DdeUninitialize(mon) && DdeUninitialize(watch), "DdeUninitialize of both");
    DdeFreeStringHandle(inst, svc);
    DdeFreeStringHandle(inst, topic);
    DdeFreeStringHandle(inst, item);
    DdeUninitialize(inst);
    WaitForSingleObject(pi.hProcess, 5000);
}

static void pm_server(void)
{
    HGLOBAL h;
    HSZ svc, topic, item;
    HCONV cv;
    HDDEDATA d;
    DWORD res = 0;
    char got[64];
    int n;

    out("ddecli32: a PM program's DDE server (PMXTEST DDESERVER)\n");
    /* A monitor: the PM server's own DDE messages reach it too. */
    mon_pm_data = mon_item = 0;
    watch_start();
    initiate_with(PMXTEST, "PMXTEST", "System");
    check(server != 0, "WM_DDE_INITIATE reaches the PM server: WM_DDE_ACK (its WM_DDE_INITIATEACK)");
    if (server) {
        char what[160];
        int got_data = request("Greeting");
        sprintf(what, "WM_DDE_REQUEST to the PM server: WM_DDE_DATA (from its DDESTRUCT) (%d, %d acks, status %x, \"%s\")",
                got_data, nack, (unsigned)ack_status, got_data ? data : "");
        check(got_data && lstrcmpA(data, "hello from the server") == 0, what);
        h = block(0x2000, "12345");
        post(WM_DDE_POKE, PackDDElParam(WM_DDE_POKE, (UINT_PTR)h, GlobalAddAtomA("Value")));
        check(wait_ack() && (ack_status & 0x8000) && (ack_status & 0xff) == 6, "WM_DDE_POKE to the PM server: a positive WM_DDE_ACK (its status byte)");
        check(execute("[quit]"), "WM_DDE_EXECUTE to the PM server: a positive ACK with the commands back");
        post(WM_DDE_TERMINATE, 0);
        wait_for(&terminated, FALSE, 5000);
        check(terminated, "WM_DDE_TERMINATE: the PM server terminates too");
        server = 0;
    }
    delay(300);
    check(mon_pm_data > 0, "XTYP_MONITOR MF_POSTMSGS: the PM server's own DDE message (its DDESTRUCT's WM_DDE_DATA to us)");
    check(mon_item > 0, "MF_POSTMSGS: the DDESTRUCT's item as an atom in lParam's high word");
    check(DdeUninitialize(mon) && DdeUninitialize(watch), "DdeUninitialize of the monitor");

    /* DDEML: the server (started again) as a DDEML client sees it. */
    out("ddecli32: DDEML with the PM server\n");
    start_server(PMXTEST);
    inst = 0;
    check(DdeInitializeA(&inst, CliCallback, APPCMD_CLIENTONLY, 0) == DMLERR_NO_ERROR, "DdeInitialize");
    svc = DdeCreateStringHandleA(inst, "PMXTEST", CP_WINANSI);
    topic = DdeCreateStringHandleA(inst, "System", CP_WINANSI);
    item = DdeCreateStringHandleA(inst, "Greeting", CP_WINANSI);
    cv = 0;
    for (n = 0; n < 40 && !cv; n++) {
        cv = DdeConnect(inst, svc, topic, NULL);
        if (!cv)
            delay(250);
    }
    check(cv != 0, "DdeConnect PMXTEST|System: the PM server");
    if (cv) {
        d = DdeClientTransaction(NULL, 0, cv, item, CF_TEXT, XTYP_REQUEST, 5000, &res);
        got[0] = 0;
        if (d) {
            DdeGetData(d, (BYTE *)got, sizeof got, 0);
            DdeFreeDataHandle(d);
        }
        check(lstrcmpA(got, "hello from the server") == 0, "XTYP_REQUEST Greeting: the PM server's data");
        DdeFreeStringHandle(inst, item);
        item = DdeCreateStringHandleA(inst, "Value", CP_WINANSI);
        check(DdeClientTransaction((BYTE *)"678", 4, cv, item, CF_TEXT, XTYP_POKE, 5000, &res) && (res & DDE_FACK),
              "XTYP_POKE Value: DDE_FACK");
        check(DdeClientTransaction((BYTE *)"[quit]", 7, cv, 0, 0, XTYP_EXECUTE, 5000, &res) && (res & DDE_FACK),
              "XTYP_EXECUTE [quit]: DDE_FACK");
        check(DdeDisconnect(cv), "DdeDisconnect (the PM server ends)");
    }
    DdeFreeStringHandle(inst, svc);
    DdeFreeStringHandle(inst, topic);
    DdeFreeStringHandle(inst, item);
    check(DdeUninitialize(inst), "DdeUninitialize");
}

int main(int argc, char **argv)
{
    WNDCLASSA wc;
    MSG msg;
    HINSTANCE hInst = GetModuleHandleA(NULL);
    const char *exe = argc > 1 && strcmp(argv[1], "16") == 0 ? "DDESRV16.EXE" : "DDESRV32.EXE";
    int show = argc > 1 && strcmp(argv[argc - 1], "show") == 0;

    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = CliWndProc;
    wc.hInstance = hInst;
    wc.hCursor = LoadCursorA(NULL, (LPCSTR)IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = "DdeCli32";
    RegisterClassA(&wc);
    hMain = CreateWindowA("DdeCli32", "DDE Client (Win32)", WS_OVERLAPPEDWINDOW,
                          20, 20, 620, 400, NULL, NULL, hInst, NULL);
    ShowWindow(hMain, SW_SHOWNORMAL);
    UpdateWindow(hMain);
    if (argc > 1 && _stricmp(argv[1], "start") == 0) {
        /* The server, left running. */
        initiate("DDESRV32.EXE");
        if (server) {
            post(WM_DDE_TERMINATE, 0);
            wait_for(&terminated, FALSE, 5000);
        }
        DestroyWindow(hMain);
        return server == 0;
    }
    if (argc > 1 && _stricmp(argv[1], "pm") == 0) {
        pm_server();
        pm_ddeml_server();
    } else {
        watch_start();
        messages(exe);
        watch_registered();
        ddeml();
        watch_end();
        progman();
        if (argc < 2) {
            pm_server();
            pm_ddeml_server();
        }
    }
    sprintf(line, "ddecli32 done: %d failure(s)\n", failures);
    out(line);
    delay(show ? 20000 : 2000);
    DestroyWindow(hMain);
    while (GetMessageA(&msg, NULL, 0, 0))
        DispatchMessageA(&msg);
    return failures;
}
