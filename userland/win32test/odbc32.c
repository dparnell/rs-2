/* ODBC32: the driver manager's and the installer's tests (docs/WIN32.md,
 * "ODBC"), against the test drivers (odbcdrv.c). Every check that fails
 * prints a line; then "odbc32 done: N failure(s) in M checks"; the exit
 * code is N.
 *   ODBC32                       the tests
 *   ODBC32 LIST                  the drivers and data sources
 *   ODBC32 CONNECT STRING        SQLDriverConnect, the diagnostics; also
 *   ODBC32 CONNECT DSN USER      SQLConnect (no password: from the
 *                                environment's ODBCPWD)
 *   ODBC32 LOGIN DSN USER        asks for the password (not shown), then
 *                                checks an Oracle database, reading only
 *   ODBC32 MANAGE | PICK         the dialogs
 * (ODBC64: the same for x64, with ODBDR643.DLL, ODBDR64A.DLL and
 * ODBDR642.DLL.) */
#define SQL_NOUNICODEMAP
#include <windows.h>
#include <sql.h>
#include <sqlext.h>
#include <sqlucode.h>
#include <odbcinst.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN64
#define DRV "ODBDR64"
#else
#define DRV "ODBCDRV"
#endif

static int failures, checks;
static const char *part = "";

static void say(const char *s)
{
    printf("%s\n", s);
    fflush(stdout);
    OutputDebugStringA(s);
}

static void checkv(const char *what, int ok, long v)
{
    char b[400];
    checks++;
    if (!ok) {
        failures++;
        snprintf(b, sizeof b, "odbc32: FAILED %s: %s (%ld)", part, what, v);
        say(b);
    }
}

#define check(what, ok) checkv(what, ok, 0)
#define CH(s) ((SQLCHAR *)(s))

/* Text in the system's ANSI code page (1252 on Windows here; 437 or 850 on
 * rs2). */
static const char *ansi(const WCHAR *w)
{
    static char b[4][100];
    static int i;
    i = (i + 1) % 4;
    WideCharToMultiByte(CP_ACP, 0, w, -1, b[i], sizeof b[i], NULL, NULL);
    return b[i];
}

static int good(SQLRETURN r) { return SQL_SUCCEEDED(r); }

/* The first record's SQLSTATE. */
static const char *state(SQLSMALLINT kind, SQLHANDLE h)
{
    static char st[6];
    SQLINTEGER n;
    char m[600];
    SQLSMALLINT l;
    strcpy(st, "none");
    SQLGetDiagRec(kind, h, 1, CH(st), &n, CH(m), sizeof m, &l);
    return st;
}

static void stated(const char *what, SQLSMALLINT kind, SQLHANDLE h, const char *want)
{
    char b[200];
    const char *st = state(kind, h);
    snprintf(b, sizeof b, "%s: state %s, not %s", what, st, want);
    check(b, !strcmp(st, want));
}

static void print_diag(SQLSMALLINT kind, SQLHANDLE h)
{
    char st[6], m[1000], b[1100];
    SQLINTEGER n;
    SQLSMALLINT l, i;
    for (i = 1; good(SQLGetDiagRec(kind, h, i, CH(st), &n, CH(m), sizeof m, &l)); i++) {
        snprintf(b, sizeof b, "odbc32: %s %ld %s", st, (long)n, m);
        say(b);
    }
}

/* ---- The installer ---- */

static const char dir[] = "C:\\RS2";

static void installer(void)
{
    static const char spec[] = "rs2 Test\0Driver=" DRV "3.DLL\0Setup=" DRV "3.DLL\0APILevel=1\0";
    char b[600], list[2000], *p;
    WCHAR wb[100];
    WORD n;
    DWORD use = 99, code;
    UWORD mode;
    int i, seen;

    part = "installer";
    check("SQLInstallDriverEx INQUIRY", SQLInstallDriverEx(spec, dir, b, sizeof b, &n, ODBC_INSTALL_INQUIRY, &use));
    checkv("inquiry's directory", !strcmp(b, dir) && n == strlen(dir) && use == 0, use);
    check("SQLInstallDriverEx", SQLInstallDriverEx(spec, dir, b, sizeof b, &n, ODBC_INSTALL_COMPLETE, &use));
    checkv("usage count", use == 1, use);
    check("SQLInstallDriverEx ANSI", SQLInstallDriverEx("rs2 Test ANSI\0Driver=" DRV "A.DLL\0Setup=" DRV "A.DLL\0", dir, b, sizeof b, &n, ODBC_INSTALL_COMPLETE, &use));
    check("SQLInstallDriverExW", SQLInstallDriverExW(L"rs2 Test 2\0Driver=" DRV "2.DLL\0Setup=" DRV "2.DLL\0", L"C:\\RS2", wb, 100, &n, ODBC_INSTALL_COMPLETE, &use));
    check("SQLInstallDriverEx without a Driver", !SQLInstallDriverEx("rs2 Bad\0Setup=x.dll\0", dir, b, sizeof b, &n, ODBC_INSTALL_COMPLETE, &use));
    checkv("its error", SQLInstallerError(1, &code, b, sizeof b, &n) == SQL_SUCCESS && code == ODBC_ERROR_INVALID_KEYWORD_VALUE, code);
    check("one error only", SQLInstallerError(2, &code, b, sizeof b, &n) == SQL_NO_DATA);
    check("SQLGetInstalledDrivers", SQLGetInstalledDrivers(list, sizeof list, &n));
    for (seen = 0, p = list; *p; p += strlen(p) + 1)
        seen += !strncmp(p, "rs2 Test", 8);
    checkv("the three drivers", seen == 3 && n == p - list, seen);
    i = SQLGetPrivateProfileString("rs2 Test", "Driver", "", b, sizeof b, "ODBCINST.INI");
    check("ODBCINST.INI's Driver", !strcmp(b, "C:\\RS2\\" DRV "3.DLL") && i == (int)strlen(b));

    check("SQLValidDSN", SQLValidDSN("rs2 a_b-c") && !SQLValidDSN("a;b") && !SQLValidDSN("") && !SQLValidDSN("123456789012345678901234567890123"));
    check("SQLConfigDataSource add", SQLConfigDataSource(NULL, ODBC_ADD_DSN, "rs2 Test", "DSN=rs2user\0Server=one\0"));
    check("SQLConfigDataSource add ANSI", SQLConfigDataSource(NULL, ODBC_ADD_DSN, "rs2 Test ANSI", "DSN=rs2ansi\0"));
    check("SQLConfigDataSourceW add system", SQLConfigDataSourceW(NULL, ODBC_ADD_SYS_DSN, L"rs2 Test 2", L"DSN=rs2old\0Server=two\0"));
    check("SQLConfigDataSource of no driver", !SQLConfigDataSource(NULL, ODBC_ADD_DSN, "rs2 None", "DSN=x\0"));
    check("its error", SQLInstallerError(1, &code, b, sizeof b, &n) == SQL_SUCCESS && code == ODBC_ERROR_COMPONENT_NOT_FOUND);
    check("SQLConfigDataSource without a DSN", !SQLConfigDataSource(NULL, ODBC_ADD_DSN, "rs2 Test", "Server=x\0"));
    check("the setup DLL's error", SQLInstallerError(1, &code, b, sizeof b, &n) == SQL_SUCCESS && code == ODBC_ERROR_INVALID_DSN && strstr(b, "wants DSN="));
    SQLGetPrivateProfileString("rs2user", "Server", "none", b, sizeof b, "ODBC.INI");
    check("ODBC.INI's Server", !strcmp(b, "one"));
    check("SQLSetConfigMode", SQLSetConfigMode(ODBC_USER_DSN) && SQLGetConfigMode(&mode) && mode == ODBC_USER_DSN);
    SQLGetPrivateProfileString("rs2old", "Server", "none", b, sizeof b, "ODBC.INI");
    check("a system data source is not the user's", !strcmp(b, "none"));
    SQLSetConfigMode(ODBC_BOTH_DSN);
    SQLGetPrivateProfileStringW(L"rs2old", L"Server", L"none", wb, 100, L"ODBC.INI");
    check("but both modes' together", !wcscmp(wb, L"two"));
    i = SQLGetPrivateProfileString("rs2user", NULL, "", list, sizeof list, "ODBC.INI");
    for (seen = 0, p = list; *p; p += strlen(p) + 1)
        seen += !strcmp(p, "Driver") || !strcmp(p, "Server");
    checkv("a section's entries", seen == 2 && i == p - list, i);

    check("SQLWriteFileDSN", SQLWriteFileDSN("C:\\RS2TEST.DSN", "ODBC", "DRIVER", "rs2 Test") && SQLWriteFileDSN("C:\\RS2TEST.DSN", "ODBC", "Extra", "yes"));
    check("SQLReadFileDSN", SQLReadFileDSN("C:\\RS2TEST.DSN", "ODBC", "Extra", b, sizeof b, &n) && !strcmp(b, "yes") && n == 3);
}

static void uninstall(void)
{
    static const char *const l[] = { "rs2 Test", "rs2 Test ANSI", "rs2 Test 2" };
    char b[100];
    DWORD use;
    int i;
    part = "uninstall";
    check("SQLConfigDataSource remove", SQLConfigDataSource(NULL, ODBC_REMOVE_DSN, "rs2 Test", "DSN=rs2user\0"));
    SQLGetPrivateProfileString("rs2user", "Driver", "none", b, sizeof b, "ODBC.INI");
    check("it is gone", !strcmp(b, "none"));
    for (i = 0; i < 3; i++)
        checkv("SQLRemoveDriver", SQLRemoveDriver(l[i], TRUE, &use) && use == 0, i);
    SQLGetPrivateProfileString("rs2old", "Driver", "none", b, sizeof b, "ODBC.INI");
    check("its data sources went too", !strcmp(b, "none"));
    check("SQLRemoveDriver of none", !SQLRemoveDriver("rs2 Test", TRUE, &use));
    DeleteFileA("C:\\RS2TEST.DSN");
    DeleteFileA("C:\\RS2SAVE.DSN");
}

/* ---- The driver manager by itself ---- */

static void manager(void)
{
    SQLHENV e, e2;
    SQLHDBC d;
    SQLHSTMT s = (SQLHSTMT)1;
    SQLRETURN r;
    SQLINTEGER v;
    SQLSMALLINT n, n2;
    char a[40], b[2000];
    WCHAR wa[40], wb[300];
    int seen, user;
    HMODULE m = LoadLibraryA("ODBC32");
    FARPROC p = GetProcAddress(m, "SQLConnect");

    part = "manager";
    check("ordinals", p && p == GetProcAddress(m, MAKEINTRESOURCE(7)) && GetProcAddress(m, "SQLConnectW") == GetProcAddress(m, MAKEINTRESOURCE(107)));
    check("SQLConnectA is SQLConnect's", GetProcAddress(m, "SQLConnectA") == GetProcAddress(m, MAKEINTRESOURCE(207)));
    check("ODBCCP32's", GetProcAddress(LoadLibraryA("ODBCCP32.DLL"), MAKEINTRESOURCE(6)) == GetProcAddress(GetModuleHandleA("odbccp32"), "SQLConfigDataSource"));

    check("SQLAllocHandle ENV", SQLAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &e) == SQL_SUCCESS);
    check("DBC before the version", SQLAllocHandle(SQL_HANDLE_DBC, e, &d) == SQL_ERROR);
    stated("DBC before the version", SQL_HANDLE_ENV, e, "HY010");
    check("a bad version", SQLSetEnvAttr(e, SQL_ATTR_ODBC_VERSION, (void *)7, 0) == SQL_ERROR);
    check("version 3", SQLSetEnvAttr(e, SQL_ATTR_ODBC_VERSION, (void *)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    check("SQLGetEnvAttr", SQLGetEnvAttr(e, SQL_ATTR_ODBC_VERSION, &v, 0, NULL) == SQL_SUCCESS && v == SQL_OV_ODBC3);
    check("an environment is not a connection", SQLDisconnect((SQLHDBC)e) == SQL_INVALID_HANDLE);

    for (seen = 0, r = SQLDataSources(e, SQL_FETCH_FIRST, CH(a), sizeof a, &n, CH(b), sizeof b, &n2); good(r); r = SQLDataSources(e, SQL_FETCH_NEXT, CH(a), sizeof a, &n, CH(b), sizeof b, &n2))
        seen |= (!strcmp(a, "rs2user") && !strcmp(b, "rs2 Test") && n == 7 && n2 == 8) | (!strcmp(a, "rs2old") && !strcmp(b, "rs2 Test 2")) << 1 | !strcmp(a, "rs2ansi") << 2;
    checkv("SQLDataSources", r == SQL_NO_DATA && seen == 7, seen);
    for (user = 0, r = SQLDataSourcesW(e, SQL_FETCH_FIRST_USER, wa, 40, &n, wb, 300, &n2); good(r); r = SQLDataSourcesW(e, SQL_FETCH_NEXT, wa, 40, &n, wb, 300, &n2))
        user |= (wcscmp(wa, L"rs2user") ? 0 : 1) | (wcscmp(wa, L"rs2old") ? 0 : 2);
    checkv("SQLDataSourcesW, the user's", user == 1, user);
    for (seen = 0, r = SQLDrivers(e, SQL_FETCH_FIRST, CH(a), sizeof a, &n, CH(b), sizeof b, &n2); good(r); r = SQLDrivers(e, SQL_FETCH_NEXT, CH(a), sizeof a, &n, CH(b), sizeof b, &n2))
        if (!strcmp(a, "rs2 Test")) {
            char *q;
            for (q = b; *q; q += strlen(q) + 1)
                seen += !strcmp(q, "APILevel=1") || !strcmp(q, "Driver=C:\\RS2\\" DRV "3.DLL");
        }
    checkv("SQLDrivers", seen == 2, seen);

    check("SQLAllocHandle DBC", SQLAllocHandle(SQL_HANDLE_DBC, e, &d) == SQL_SUCCESS);
    check("a statement before connecting", SQLAllocHandle(SQL_HANDLE_STMT, d, &s) == SQL_ERROR && s == SQL_NULL_HANDLE);
    stated("a statement before connecting", SQL_HANDLE_DBC, d, "08003");
    check("no such data source", SQLConnect(d, CH("rs2 nothing"), SQL_NTS, NULL, 0, NULL, 0) == SQL_ERROR);
    stated("no such data source", SQL_HANDLE_DBC, d, "IM002");
    check("a name too long", SQLConnect(d, CH("123456789012345678901234567890123"), SQL_NTS, NULL, 0, NULL, 0) == SQL_ERROR);
    stated("a name too long", SQL_HANDLE_DBC, d, "IM010");
    check("no such driver", SQLDriverConnect(d, NULL, CH("DRIVER={rs2 none}"), SQL_NTS, NULL, 0, &n, SQL_DRIVER_NOPROMPT) == SQL_ERROR);
    stated("no such driver", SQL_HANDLE_DBC, d, "IM002");
    SQLWritePrivateProfileString("rs2lost", "Driver", "C:\\RS2\\NOSUCH.DLL", "ODBC.INI");
    check("a driver that does not load", SQLConnect(d, CH("rs2lost"), SQL_NTS, NULL, 0, NULL, 0) == SQL_ERROR);
    stated("a driver that does not load", SQL_HANDLE_DBC, d, "IM003");
    SQLWritePrivateProfileString("rs2lost", NULL, NULL, "ODBC.INI");
    check("SQLGetInfo SQL_ODBC_VER", SQLGetInfo(d, SQL_ODBC_VER, a, sizeof a, &n) == SQL_SUCCESS && !strcmp(a, "03.52.0000"));
    check("autocommit before connecting", SQLGetConnectAttr(d, SQL_ATTR_AUTOCOMMIT, &v, 0, NULL) == SQL_SUCCESS && v == 1);
    check("SQLDisconnect unconnected", SQLDisconnect(d) == SQL_ERROR);
    check("freeing an environment in use", SQLFreeHandle(SQL_HANDLE_ENV, e) == SQL_ERROR);
    check("SQLFreeHandle DBC", SQLFreeHandle(SQL_HANDLE_DBC, d) == SQL_SUCCESS);
    check("twice", SQLFreeHandle(SQL_HANDLE_DBC, d) == SQL_INVALID_HANDLE);
    check("SQLFreeHandle ENV", SQLFreeHandle(SQL_HANDLE_ENV, e) == SQL_SUCCESS);

    /* An ODBC 2 program has ODBC 2's states. */
    check("SQLAllocEnv", SQLAllocEnv(&e2) == SQL_SUCCESS && SQLAllocConnect(e2, &d) == SQL_SUCCESS);
    SQLSetConnectOption(d, SQL_ODBC_CURSORS, 77);
    check("SQLError", SQLError(e2, d, SQL_NULL_HSTMT, CH(a), &v, CH(b), sizeof b, &n) == SQL_SUCCESS && !strcmp(a, "S1009"));
    check("once", SQLError(e2, d, SQL_NULL_HSTMT, CH(a), &v, CH(b), sizeof b, &n) == SQL_NO_DATA && !strcmp(a, "00000"));
    SQLFreeConnect(d);
    check("SQLFreeEnv", SQLFreeEnv(e2) == SQL_SUCCESS);
}

/* ---- Through a driver ---- */

/* A program of ODBC version `ver` with data source `dsn`, whose driver is
 * of version `drv` with UTF-16 strings if `wide`. */
static void through(const char *dsn, const char *desc, int ver, int drv, int wide)
{
    SQLHENV e;
    SQLHDBC d;
    SQLHSTMT s, s2;
    SQLRETURN r;
    SQLINTEGER v, ids[3];
    SQLLEN ind[3], num;
    SQLULEN size, got;
    SQLSMALLINT n, type, dec, null;
    SQLUSMALLINT st[3], all[100], bits[250], us;
    char b[700], c[100], name[60], conn[200];
    WCHAR w[300], wc[40], wq[100];
    DATE_STRUCT date;
    void *data;
    int i, date_sql = ver == 2 ? SQL_DATE : SQL_TYPE_DATE, date_c = ver == 2 ? SQL_C_DATE : SQL_C_TYPE_DATE;

    snprintf(name, sizeof name, "%s (program %d)", dsn, ver);
    part = name;
    SQLAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &e);
    SQLSetEnvAttr(e, SQL_ATTR_ODBC_VERSION, (void *)(INT_PTR)ver, 0);
    SQLAllocHandle(SQL_HANDLE_DBC, e, &d);

    /* Refused: both of the driver's records, its native error. */
    check("a refused login", SQLConnect(d, CH(dsn), SQL_NTS, CH("nobody"), SQL_NTS, CH("x"), 1) == SQL_ERROR);
    check("its first record", SQLGetDiagRec(SQL_HANDLE_DBC, d, 1, CH(c), &v, CH(b), sizeof b, &n) == SQL_SUCCESS && !strcmp(c, "28000") && v == 1017 && !strcmp(b, "[rs2][Test driver] login denied") && n == (int)strlen(b));
    check("its second", SQLGetDiagRecW(SQL_HANDLE_DBC, d, 2, wc, &v, w, 300, &n) == SQL_SUCCESS && !wcscmp(wc, L"01000") && v == 7 && wcsstr(w, L"second record"));
    check("a cut message", SQLGetDiagRec(SQL_HANDLE_DBC, d, 1, NULL, NULL, CH(b), 10, &n) == SQL_SUCCESS_WITH_INFO && strlen(b) == 9 && n == 31);
    check("no third", SQLGetDiagRec(SQL_HANDLE_DBC, d, 3, CH(c), &v, CH(b), sizeof b, &n) == SQL_NO_DATA);
    check("SQL_DIAG_NUMBER", SQLGetDiagField(SQL_HANDLE_DBC, d, 0, SQL_DIAG_NUMBER, &v, 0, NULL) == SQL_SUCCESS && v == 2);

    /* Attributes set before and after. */
    check("a login timeout", SQLSetConnectAttr(d, SQL_ATTR_LOGIN_TIMEOUT, (void *)21, 0) == SQL_SUCCESS);
    check("a catalog", SQLSetConnectAttr(d, SQL_ATTR_CURRENT_CATALOG, "before", SQL_NTS) == SQL_SUCCESS);
    r = SQLConnect(d, CH(dsn), SQL_NTS, CH("me"), 2, NULL, 0);
    checkv("SQLConnect", r == SQL_SUCCESS, r);
    if (!good(r)) {
        print_diag(SQL_HANDLE_DBC, d);
        return;
    }
    check("connecting twice", SQLConnect(d, CH(dsn), SQL_NTS, NULL, 0, NULL, 0) == SQL_ERROR);
    stated("connecting twice", SQL_HANDLE_DBC, d, "08002");
    check("the login timeout arrived", SQLGetConnectAttr(d, SQL_ATTR_LOGIN_TIMEOUT, &v, 0, NULL) == SQL_SUCCESS && v == 21);
    check("the catalog arrived", SQLGetConnectAttr(d, SQL_ATTR_CURRENT_CATALOG, b, sizeof b, &v) == SQL_SUCCESS && !strcmp(b, "before") && v == 6);
    check("a catalog in UTF-16", SQLSetConnectAttrW(d, SQL_ATTR_CURRENT_CATALOG, L"K\xf6ln!!", 8) == SQL_SUCCESS);
    check("and back", SQLGetConnectAttrW(d, SQL_ATTR_CURRENT_CATALOG, w, sizeof w, &v) == SQL_SUCCESS && !wcscmp(w, L"K\xf6ln") && v == 8);
    check("in ANSI", SQLGetConnectAttr(d, SQL_ATTR_CURRENT_CATALOG, b, sizeof b, &v) == SQL_SUCCESS && !strcmp(b, ansi(L"K\xf6ln")) && v == 4);
    check("SQL_ATTR_ANSI_APP", !wide || (SQLGetConnectAttr(d, 115, &v, 0, NULL) == SQL_SUCCESS && v == 1));
    check("SQLGetConnectOption", SQLGetConnectOption(d, SQL_AUTOCOMMIT, &v) == SQL_SUCCESS && v == 1);
    check("SQLSetConnectOption", SQLSetConnectOption(d, SQL_AUTOCOMMIT, 0) == SQL_SUCCESS && SQLGetConnectAttr(d, SQL_ATTR_AUTOCOMMIT, &v, 0, NULL) == SQL_SUCCESS && v == 0);
    check("an unknown attribute", SQLSetConnectAttr(d, 1299, 0, 0) == SQL_ERROR);
    stated("an unknown attribute", SQL_HANDLE_DBC, d, ver == 2 && drv == 2 ? "S1092" : "HY092");

    /* What the driver is. */
    check("SQLGetInfo", SQLGetInfo(d, SQL_DBMS_NAME, b, sizeof b, &n) == SQL_SUCCESS && !strcmp(b, ansi(L"D\xe4tabase")) && n == 8);
    check("SQLGetInfoW", SQLGetInfoW(d, SQL_DBMS_NAME, w, sizeof w, &n) == SQL_SUCCESS && !wcscmp(w, L"D\xe4tabase") && n == 16);
    check("SQLGetInfo cut", SQLGetInfo(d, SQL_DBMS_NAME, b, 4, &n) == SQL_SUCCESS_WITH_INFO && !strcmp(b, ansi(L"D\xe4t")) && n == 8);
    check("SQLGetInfo, a number", SQLGetInfo(d, SQL_MAX_COLUMNS_IN_SELECT, &us, 2, &n) == SQL_SUCCESS && us == 77);
    check("SQL_DRIVER_HDBC", SQLGetInfo(d, SQL_DRIVER_HDBC, &data, 4, NULL) == SQL_SUCCESS && data && data != d);
    check("SQLGetFunctions", SQLGetFunctions(d, SQL_API_SQLEXECDIRECT, &us) == SQL_SUCCESS && us == 1 && SQLGetFunctions(d, SQL_API_SQLFOREIGNKEYS, &us) == SQL_SUCCESS && us == 0);
    check("SQLGetFunctions, all", SQLGetFunctions(d, SQL_API_ALL_FUNCTIONS, all) == SQL_SUCCESS && all[SQL_API_SQLFETCH] == 1 && all[SQL_API_SQLSTATISTICS] == 0);
    check("SQLGetFunctions, ODBC 3's", SQLGetFunctions(d, SQL_API_ODBC3_ALL_FUNCTIONS, bits) == SQL_SUCCESS && SQL_FUNC_EXISTS(bits, SQL_API_SQLENDTRAN) && SQL_FUNC_EXISTS(bits, SQL_API_SQLTABLES) && !SQL_FUNC_EXISTS(bits, SQL_API_SQLFOREIGNKEYS));
    check("SQLNativeSql", SQLNativeSql(d, CH("abcdef"), 3, CH(b), sizeof b, &v) == SQL_SUCCESS && !strcmp(b, "native abc") && v == 10);
    check("SQLNativeSqlW", SQLNativeSqlW(d, L"abcdef", SQL_NTS, w, 300, &v) == SQL_SUCCESS && !wcscmp(w, L"native abcdef") && v == 13);

    /* Transactions. */
    check("SQLEndTran", SQLEndTran(SQL_HANDLE_DBC, d, SQL_ROLLBACK) == SQL_SUCCESS && SQLGetConnectAttr(d, 1300, &v, 0, NULL) == SQL_SUCCESS && v == SQL_ROLLBACK + 1);
    check("SQLTransact on the environment", SQLTransact(e, SQL_NULL_HDBC, SQL_COMMIT) == SQL_SUCCESS && SQLGetConnectAttr(d, 1300, &v, 0, NULL) == SQL_SUCCESS && v == SQL_COMMIT + 1);

    /* Statements. */
    r = SQLAllocHandle(SQL_HANDLE_STMT, d, &s);
    checkv("SQLAllocHandle STMT", r == SQL_SUCCESS, r);
    check("fetching before executing", SQLFetch(s) == SQL_ERROR);
    stated("fetching before executing", SQL_HANDLE_STMT, s, ver == 2 ? "S1010" : "HY010");
    check("executing before preparing", SQLExecute(s) == SQL_ERROR);
    check("a syntax error", SQLExecDirect(s, CH(ansi(L"G\xfcnter")), SQL_NTS) == SQL_ERROR);
    check("its record", SQLGetDiagRec(SQL_HANDLE_STMT, s, 1, CH(c), &v, CH(b), sizeof b, &n) == SQL_SUCCESS && v == 900 && strstr(b, ansi(L"syntax error: G\xfcnter")));
    checkv("its state", !strcmp(c, ver == 2 && drv == 2 ? "37000" : "42000"), atoi(c));
    check("again (SQLGetDiagRec keeps it)", SQLGetDiagRecW(SQL_HANDLE_STMT, s, 1, wc, &v, w, 300, &n) == SQL_SUCCESS && v == 900 && wcsstr(w, L"G\xfcnter"));
    check("SQL_DIAG_SQLSTATE", SQLGetDiagField(SQL_HANDLE_STMT, s, 1, SQL_DIAG_SQLSTATE, b, sizeof b, &n) == (drv == 3 ? SQL_ERROR : SQL_SUCCESS));
    check("a wide syntax error", SQLExecDirectW(s, L"Zo\xeb", SQL_NTS) == SQL_ERROR);
    check("by SQLError", SQLError(e, d, s, CH(c), &v, CH(b), sizeof b, &n) == SQL_SUCCESS && strstr(b, ansi(L"Zo\xeb")));
    check("once only", SQLError(e, d, s, CH(c), &v, CH(b), sizeof b, &n) == SQL_NO_DATA);

    check("UPDATE", SQLExecDirect(s, CH("UPDATE x"), SQL_NTS) == SQL_SUCCESS && SQLRowCount(s, &num) == SQL_SUCCESS && num == 2);
    check("no columns", SQLNumResultCols(s, &n) == SQL_SUCCESS && n == 0);
    check("fetching from it", SQLFetch(s) == SQL_ERROR);
    stated("fetching from it", SQL_HANDLE_STMT, s, "24000");
    check("a warning", SQLExecDirect(s, CH("WARN"), SQL_NTS) == SQL_SUCCESS_WITH_INFO);
    stated("a warning", SQL_HANDLE_STMT, s, "01000");

    check("SELECT", SQLExecDirect(s, CH("SELECT * FROM EMP ignored"), 17) == SQL_SUCCESS);
    check("SQLNumResultCols", SQLNumResultCols(s, &n) == SQL_SUCCESS && n == 3);
    check("another while it is open", SQLExecDirect(s, CH("UPDATE"), SQL_NTS) == SQL_ERROR);
    stated("another while it is open", SQL_HANDLE_STMT, s, "24000");
    check("SQLDescribeCol", SQLDescribeCol(s, 2, CH(b), sizeof b, &n, &type, &size, &dec, &null) == SQL_SUCCESS && !strcmp(b, "NAME") && n == 4 && type == SQL_VARCHAR && size == 20 && null == 1);
    check("SQLDescribeColW", SQLDescribeColW(s, 3, w, 300, &n, &type, &size, &dec, &null) == SQL_SUCCESS && !wcscmp(w, L"HIRED") && n == 5);
    checkv("a date's type", type == date_sql, type);
    check("SQLDescribeCol cut", SQLDescribeCol(s, 2, CH(b), 3, &n, NULL, NULL, NULL, NULL) == SQL_SUCCESS_WITH_INFO && !strcmp(b, "NA") && n == 4);
    stated("SQLDescribeCol cut", SQL_HANDLE_STMT, s, "01004");
    check("SQLColAttribute, the name", SQLColAttribute(s, 1, SQL_DESC_NAME, b, sizeof b, &n, NULL) == SQL_SUCCESS && !strcmp(b, "ID") && n == 2);
    check("SQLColAttributes, the name", SQLColAttributes(s, 1, SQL_COLUMN_NAME, b, sizeof b, &n, NULL) == SQL_SUCCESS && !strcmp(b, "ID"));
    check("SQLColAttributeW", SQLColAttributeW(s, 3, SQL_DESC_NAME, w, sizeof w, &n, NULL) == SQL_SUCCESS && !wcscmp(w, L"HIRED") && n == 10);
    check("SQLColAttributes, the count", SQLColAttributes(s, 0, SQL_COLUMN_COUNT, NULL, 0, NULL, &num) == SQL_SUCCESS && num == 3);
    check("SQLColAttribute, the type", SQLColAttribute(s, 3, SQL_DESC_CONCISE_TYPE, NULL, 0, NULL, &num) == SQL_SUCCESS && num == date_sql);
    check("SQLBindCol", SQLBindCol(s, 1, SQL_C_LONG, ids, 4, ind) == SQL_SUCCESS);
    check("SQLFetch", SQLFetch(s) == SQL_SUCCESS && ids[0] == 1 && ind[0] == 4);
    check("SQLGetData", SQLGetData(s, 2, SQL_C_CHAR, b, sizeof b, &num) == SQL_SUCCESS && !strcmp(b, "Smith") && num == 5);
    check("SQLFetch, row 2", SQLFetch(s) == SQL_SUCCESS && ids[0] == 2);
    check("SQLGetData, wide", SQLGetData(s, 2, SQL_C_WCHAR, w, sizeof w, &num) == SQL_SUCCESS && !wcscmp(w, L"J\xf6rg") && num == 8);
    check("SQLGetData, a date", SQLGetData(s, 3, date_c, &date, sizeof date, &num) == SQL_SUCCESS && date.year == 1999 && date.month == 12 && date.day == 11);
    check("SQLFetch, row 3", SQLFetch(s) == SQL_SUCCESS && ids[0] == 3);
    check("SQLFetch, the end", SQLFetch(s) == SQL_NO_DATA);
    check("SQLCloseCursor", SQLCloseCursor(s) == SQL_SUCCESS);
    check("twice", SQLCloseCursor(s) == SQL_ERROR);
    stated("twice", SQL_HANDLE_STMT, s, "24000");

    /* Rows at a time. */
    SQLSetStmtAttr(s, SQL_ATTR_ROW_ARRAY_SIZE, (void *)2, 0);
    SQLSetStmtAttr(s, SQL_ATTR_ROW_STATUS_PTR, st, 0);
    check("SQL_ATTR_ROWS_FETCHED_PTR", SQLSetStmtAttr(s, SQL_ATTR_ROWS_FETCHED_PTR, &got, 0) == SQL_SUCCESS);
    check("SQLGetStmtAttr", SQLGetStmtAttr(s, SQL_ATTR_ROW_ARRAY_SIZE, &size, 0, NULL) == SQL_SUCCESS && size == 2);
    SQLExecDirect(s, CH("SELECT"), SQL_NTS);
    check("SQLFetchScroll", SQLFetchScroll(s, SQL_FETCH_NEXT, 0) == SQL_SUCCESS && got == 2 && ids[0] == 1 && ids[1] == 2 && st[0] == SQL_ROW_SUCCESS && st[1] == SQL_ROW_SUCCESS);
    check("SQLFetchScroll, the last", SQLFetchScroll(s, SQL_FETCH_ABSOLUTE, 3) == SQL_SUCCESS && got == 1 && ids[0] == 3 && st[1] == SQL_ROW_NOROW);
    SQLFreeStmt(s, SQL_CLOSE);
    SQLExecDirect(s, CH("SELECT"), SQL_NTS);
    st[0] = st[1] = 99;
    got = 0;
    check("SQLExtendedFetch", SQLExtendedFetch(s, SQL_FETCH_FIRST, 0, &got, st) == SQL_SUCCESS && got == 2 && ids[1] == 2 && st[1] == SQL_ROW_SUCCESS);
    SQLFreeStmt(s, SQL_CLOSE);
    SQLFreeStmt(s, SQL_UNBIND);
    SQLSetStmtAttr(s, SQL_ATTR_ROW_ARRAY_SIZE, (void *)1, 0);
    SQLSetStmtAttr(s, SQL_ATTR_ROW_STATUS_PTR, NULL, 0);
    SQLSetStmtAttr(s, SQL_ATTR_ROWS_FETCHED_PTR, NULL, 0);

    /* Prepared, with parameters. */
    v = 12;
    check("SQLPrepareW", SQLPrepareW(s, L"INSERT ?", SQL_NTS) == SQL_SUCCESS);
    check("SQLBindParameter", SQLBindParameter(s, 1, SQL_PARAM_INPUT, SQL_C_LONG, SQL_INTEGER, 0, 0, &v, 0, NULL) == SQL_SUCCESS);
    check("SQLExecute", SQLExecute(s) == SQL_SUCCESS && SQLRowCount(s, &num) == SQL_SUCCESS && num == 12);
    v = 13;
    check("SQLExecute again", SQLExecute(s) == SQL_SUCCESS && SQLRowCount(s, &num) == SQL_SUCCESS && num == 13);
    num = SQL_LEN_DATA_AT_EXEC(0);
    SQLBindParameter(s, 1, SQL_PARAM_INPUT, SQL_C_CHAR, SQL_LONGVARCHAR, 0, 0, (void *)0x1234, 0, &num);
    check("data at execution", SQLExecute(s) == SQL_NEED_DATA);
    check("something else meanwhile", SQLNumResultCols(s, &n) == SQL_ERROR);
    check("SQLParamData", SQLParamData(s, &data) == SQL_NEED_DATA && data == (void *)0x1234);
    check("SQLPutData", SQLPutData(s, "hello", 5) == SQL_SUCCESS && SQLPutData(s, " you", SQL_NTS) == SQL_SUCCESS);
    check("SQLParamData, the end", SQLParamData(s, &data) == SQL_SUCCESS && SQLRowCount(s, &num) == SQL_SUCCESS && num == 9);
    SQLFreeStmt(s, SQL_RESET_PARAMS);

    /* While it is executing. */
    r = SQLExecDirectW(s, L"ASYNC", SQL_NTS);
    checkv("still executing", r == SQL_STILL_EXECUTING, r);
    check("another call meanwhile", SQLNumResultCols(s, &n) == SQL_ERROR);
    for (i = 0; i < 5 && (r = SQLExecDirectW(s, L"ASYNC", SQL_NTS)) == SQL_STILL_EXECUTING; i++)
        ;
    checkv("done", r == SQL_SUCCESS && i == 1, i);
    SQLFreeStmt(s, SQL_CLOSE);

    /* The catalog, types, names. */
    check("SQLTables", SQLTables(s, NULL, 0, CH("SCOTT"), SQL_NTS, CH("EMPLOYEE"), 3, CH("TABLE"), SQL_NTS) == SQL_SUCCESS && SQLFetch(s) == SQL_SUCCESS);
    SQLGetData(s, 2, SQL_C_CHAR, b, sizeof b, &num);
    check("its arguments", !strcmp(b, "null.SCOTT.EMP.TABLE"));
    SQLFreeStmt(s, SQL_CLOSE);
    check("SQLTablesW", SQLTablesW(s, L"", 0, L"M\xfcller", SQL_NTS, L"%", 1, NULL, 0) == SQL_SUCCESS && SQLFetch(s) == SQL_SUCCESS);
    SQLGetData(s, 2, SQL_C_CHAR, b, sizeof b, &num);
    check("its arguments", !strcmp(b, ansi(L".M\xfcller.%.")));
    SQLFreeStmt(s, SQL_CLOSE);
    check("SQLGetTypeInfo of a date", SQLGetTypeInfo(s, date_sql) == SQL_SUCCESS);
    SQLFreeStmt(s, SQL_CLOSE);
    check("SQLForeignKeys", SQLForeignKeys(s, NULL, 0, NULL, 0, NULL, 0, NULL, 0, NULL, 0, NULL, 0) == SQL_ERROR);
    stated("SQLForeignKeys", SQL_HANDLE_STMT, s, "IM001");
    check("cursor names", SQLSetCursorNameW(s, L"C_\xe9t\xe9", SQL_NTS) == SQL_SUCCESS && SQLGetCursorName(s, CH(b), sizeof b, &n) == SQL_SUCCESS && !strcmp(b, ansi(L"C_\xe9t\xe9")) && n == 5);

    /* Descriptors. */
    if (drv == 3) {
        SQLHDESC a1, a2, x;
        check("a statement's descriptor", SQLGetStmtAttr(s, SQL_ATTR_APP_ROW_DESC, &a1, 0, NULL) == SQL_SUCCESS && SQLGetStmtAttrW(s, SQL_ATTR_APP_ROW_DESC, &a2, 0, NULL) == SQL_SUCCESS && a1 == a2 && a1);
        check("SQLGetDescField", SQLGetDescField(a1, 0, SQL_DESC_COUNT, &n, 0, NULL) == SQL_SUCCESS && n == 3);
        check("SQLGetDescField, a string", SQLGetDescField(a1, 2, SQL_DESC_NAME, b, sizeof b, &v) == SQL_SUCCESS && !strcmp(b, "NAME") && v == 4);
        check("an unknown field", SQLGetDescFieldW(a1, 2, 999, w, 4, &v) == SQL_ERROR);
        stated("an unknown field", SQL_HANDLE_DESC, a1, "HY091");
        check("freeing a statement's", SQLFreeHandle(SQL_HANDLE_DESC, a1) == SQL_ERROR);
        check("one of the program's", SQLAllocHandle(SQL_HANDLE_DESC, d, &x) == SQL_SUCCESS && SQLSetStmtAttr(s, SQL_ATTR_APP_ROW_DESC, x, 0) == SQL_SUCCESS);
        check("one that is none", SQLSetStmtAttr(s, SQL_ATTR_APP_ROW_DESC, (void *)&i, 0) == SQL_ERROR);
        SQLSetStmtAttr(s, SQL_ATTR_APP_ROW_DESC, SQL_NULL_HDESC, 0);
        check("freed", SQLFreeHandle(SQL_HANDLE_DESC, x) == SQL_SUCCESS);
    } else {
        SQLHDESC x;
        check("no descriptors in ODBC 2", SQLAllocHandle(SQL_HANDLE_DESC, d, &x) == SQL_ERROR);
    }

    check("a second statement", SQLAllocStmt(d, &s2) == SQL_SUCCESS && SQLFreeStmt(s2, SQL_DROP) == SQL_SUCCESS);
    check("a freed statement", SQLFetch(s2) == SQL_INVALID_HANDLE);
    check("freeing a connected connection", SQLFreeHandle(SQL_HANDLE_DBC, d) == SQL_ERROR);
    check("SQLDisconnect", SQLDisconnect(d) == SQL_SUCCESS);
    check("its statement is gone", SQLFetch(s) == SQL_INVALID_HANDLE);

    /* By a string. */
    snprintf(conn, sizeof conn, "DSN=%s;UID=me", dsn);
    r = SQLDriverConnect(d, NULL, CH(conn), SQL_NTS, CH(b), sizeof b, &n, SQL_DRIVER_NOPROMPT);
    strcat(conn, ";DBQ=test");
    checkv("SQLDriverConnect", r == SQL_SUCCESS && !strcmp(b, conn) && n == (int)strlen(conn), r);
    SQLDisconnect(d);
    r = SQLDriverConnect(d, NULL, CH(conn), SQL_NTS, CH(b), 8, &n, SQL_DRIVER_NOPROMPT);
    checkv("cut", r == SQL_SUCCESS_WITH_INFO && strlen(b) == 7 && n == (int)strlen(conn) + 9, r);
    stated("cut", SQL_HANDLE_DBC, d, "01004");
    SQLDisconnect(d);
    snprintf(conn, sizeof conn, "DRIVER={%s};UID=nobody", desc);
    check("by the driver, refused", SQLDriverConnect(d, NULL, CH(conn), SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) == SQL_ERROR);
    stated("by the driver, refused", SQL_HANDLE_DBC, d, "28000");
    snprintf(conn, sizeof conn, "driver={%s};SAVEFILE=C:\\RS2SAVE.DSN;PWD=no;X=1", desc);
    for (i = 0; (wq[i] = (unsigned char)conn[i]) != 0; i++)
        ;
    check("SQLDriverConnectW", SQLDriverConnectW(d, NULL, wq, SQL_NTS, w, 300, &n, SQL_DRIVER_NOPROMPT) == SQL_SUCCESS && wcsstr(w, L";DBQ=test") && n == (int)wcslen(w));
    check("SAVEFILE", SQLReadFileDSN("C:\\RS2SAVE.DSN", "ODBC", "X", b, sizeof b, NULL) && !strcmp(b, "1") && SQLReadFileDSN("C:\\RS2SAVE.DSN", "ODBC", "PWD", b, sizeof b, NULL) && !*b);
    SQLDisconnect(d);
    check("FILEDSN", SQLDriverConnect(d, NULL, CH("FILEDSN=C:\\RS2SAVE.DSN;UID=z"), SQL_NTS, CH(b), sizeof b, &n, SQL_DRIVER_NOPROMPT) == SQL_SUCCESS && strstr(b, "X=1") && strstr(b, "UID=z"));
    SQLDisconnect(d);

    snprintf(conn, sizeof conn, "DSN=%s", dsn);
    check("SQLBrowseConnect", SQLBrowseConnect(d, CH(conn), SQL_NTS, CH(b), sizeof b, &n) == SQL_NEED_DATA && !strcmp(b, "UID:User=?;PWD:Password=?"));
    check("SQLBrowseConnect, the end", SQLBrowseConnect(d, CH("UID=y;PWD=z"), SQL_NTS, CH(b), sizeof b, &n) == SQL_SUCCESS && !strcmp(b, "DSN=x;UID=y"));
    SQLDisconnect(d);
    check("the end", SQLFreeHandle(SQL_HANDLE_DBC, d) == SQL_SUCCESS && SQLFreeHandle(SQL_HANDLE_ENV, e) == SQL_SUCCESS);
}

/* A statement's SQLCancel and use from two connections' threads. */
static DWORD WINAPI worker(void *p)
{
    SQLHENV e = p;
    SQLHDBC d;
    SQLHSTMT s;
    int i, bad = 0;
    for (i = 0; i < 200; i++) {
        SQLINTEGER id = 0;
        SQLLEN ind;
        bad += SQLAllocHandle(SQL_HANDLE_DBC, e, &d) != SQL_SUCCESS;
        bad += SQLConnect(d, CH("rs2user"), SQL_NTS, NULL, 0, NULL, 0) != SQL_SUCCESS;
        bad += SQLAllocHandle(SQL_HANDLE_STMT, d, &s) != SQL_SUCCESS;
        bad += SQLExecDirect(s, CH("SELECT"), SQL_NTS) != SQL_SUCCESS || SQLFetch(s) != SQL_SUCCESS;
        bad += SQLGetData(s, 1, SQL_C_LONG, &id, 4, &ind) != SQL_SUCCESS || id != 1;
        bad += SQLDisconnect(d) != SQL_SUCCESS || SQLFreeHandle(SQL_HANDLE_DBC, d) != SQL_SUCCESS;
    }
    return bad;
}

static void threads(void)
{
    SQLHENV e;
    HANDLE t[4];
    DWORD id, bad;
    int i;
    part = "threads";
    SQLAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &e);
    SQLSetEnvAttr(e, SQL_ATTR_ODBC_VERSION, (void *)SQL_OV_ODBC3, 0);
    for (i = 0; i < 4; i++)
        t[i] = CreateThread(NULL, 0, worker, e, 0, &id);
    WaitForMultipleObjects(4, t, TRUE, 60000);
    for (i = 0; i < 4; i++) {
        bad = 99;
        GetExitCodeThread(t[i], &bad);
        checkv("a thread's connections", bad == 0, bad);
    }
    check("the environment", SQLFreeHandle(SQL_HANDLE_ENV, e) == SQL_SUCCESS);
}

static int list(void)
{
    SQLHENV e;
    SQLRETURN r;
    SQLSMALLINT n, n2;
    char a[300], b[2000], *p;
    SQLAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &e);
    SQLSetEnvAttr(e, SQL_ATTR_ODBC_VERSION, (void *)SQL_OV_ODBC3, 0);
    for (r = SQLDrivers(e, SQL_FETCH_FIRST, CH(a), sizeof a, &n, CH(b), sizeof b, &n2); good(r); r = SQLDrivers(e, SQL_FETCH_NEXT, CH(a), sizeof a, &n, CH(b), sizeof b, &n2)) {
        printf("Driver: %s\n", a);
        for (p = b; *p; p += strlen(p) + 1)
            printf("    %s\n", p);
    }
    for (r = SQLDataSources(e, SQL_FETCH_FIRST, CH(a), sizeof a, &n, CH(b), sizeof b, &n2); good(r); r = SQLDataSources(e, SQL_FETCH_NEXT, CH(a), sizeof a, &n, CH(b), sizeof b, &n2))
        printf("Data source: %s (%s)\n", a, b);
    return 0;
}

/* Connect as the command line says; the diagnostics, or what it is. */
static int connect_to(int argc, char **argv)
{
    SQLHENV e;
    SQLHDBC d;
    SQLHSTMT s;
    SQLRETURN r;
    SQLSMALLINT n;
    SQLLEN ind;
    char b[1200], line[1300];
    const char *pwd = getenv("ODBCPWD");
    SQLAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &e);
    SQLSetEnvAttr(e, SQL_ATTR_ODBC_VERSION, (void *)SQL_OV_ODBC3, 0);
    SQLAllocHandle(SQL_HANDLE_DBC, e, &d);
    if (argc > 3)
        r = SQLConnect(d, CH(argv[2]), SQL_NTS, CH(argv[3]), SQL_NTS, CH(pwd ? pwd : ""), SQL_NTS);
    else
        r = SQLDriverConnect(d, NULL, CH(argv[2]), SQL_NTS, CH(b), sizeof b, &n, SQL_DRIVER_NOPROMPT);
    snprintf(line, sizeof line, "odbc32: connect = %d", r);
    say(line);
    print_diag(SQL_HANDLE_DBC, d);
    if (good(r)) {
        SQLGetInfo(d, SQL_DBMS_VER, b, sizeof b, &n);
        snprintf(line, sizeof line, "odbc32: connected to %s", b);
        say(line);
        SQLAllocHandle(SQL_HANDLE_STMT, d, &s);
        if (good(SQLExecDirect(s, CH("SELECT USER FROM DUAL"), SQL_NTS)) && good(SQLFetch(s)) && good(SQLGetData(s, 1, SQL_C_CHAR, b, sizeof b, &ind))) {
            snprintf(line, sizeof line, "odbc32: user %s", b);
            say(line);
        }
        print_diag(SQL_HANDLE_STMT, s);
        SQLFreeHandle(SQL_HANDLE_STMT, s);
        SQLDisconnect(d);
    }
    SQLFreeHandle(SQL_HANDLE_DBC, d);
    SQLFreeHandle(SQL_HANDLE_ENV, e);
    return r == SQL_SUCCESS || r == SQL_SUCCESS_WITH_INFO ? 0 : 1;
}

/* ---- A real Oracle database ---- */

static const char *one(SQLHSTMT s, const char *sql)
{
    static char b[400];
    SQLLEN ind = 0;
    b[0] = 0;
    if (!good(SQLExecDirect(s, CH(sql), SQL_NTS)) || !good(SQLFetch(s)) || !good(SQLGetData(s, 1, SQL_C_CHAR, b, sizeof b, &ind))) {
        print_diag(SQL_HANDLE_STMT, s);
        strcpy(b, "(failed)");
    }
    SQLFreeStmt(s, SQL_CLOSE);
    return b;
}

static void got(const char *what, const char *v, const char *want)
{
    char b[700];
    snprintf(b, sizeof b, "odbc32: %s: %s", what, v);
    say(b);
    if (want)
        check(what, !strcmp(v, want));
}

static int count(SQLHSTMT s)
{
    int n = 0;
    while (good(SQLFetch(s)))
        n++;
    SQLFreeStmt(s, SQL_CLOSE);
    return n;
}

static int login(const char *dsn, const char *user)
{
    SQLHENV e;
    SQLHDBC d;
    SQLHSTMT s;
    SQLRETURN r;
    SQLSMALLINT n;
    char pwd[100], b[600];
    DWORD mode = 0, len = 0;
    HANDLE in = GetStdHandle(STD_INPUT_HANDLE);
    part = "oracle";
    failures = checks = 0;
    /* Only with the echo off. */
    if (!GetConsoleMode(in, &mode) || !SetConsoleMode(in, ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT)) {
        say("odbc32: no console to ask for the password on");
        return 1;
    }
    printf("Password for %s: ", user);
    fflush(stdout);
    ReadConsoleA(in, pwd, sizeof pwd - 1, &len, NULL);
    SetConsoleMode(in, mode);
    while (len && (pwd[len - 1] == '\r' || pwd[len - 1] == '\n'))
        len--;
    pwd[len] = 0;
    printf("\n");
    SQLAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &e);
    SQLSetEnvAttr(e, SQL_ATTR_ODBC_VERSION, (void *)SQL_OV_ODBC3, 0);
    SQLAllocHandle(SQL_HANDLE_DBC, e, &d);
    r = SQLConnect(d, CH(dsn), SQL_NTS, CH(user), SQL_NTS, CH(pwd), SQL_NTS);
    SecureZeroMemory(pwd, sizeof pwd);
    snprintf(b, sizeof b, "odbc32: connect = %d", r);
    say(b);
    print_diag(SQL_HANDLE_DBC, d);
    if (!good(r)) {
        SQLFreeHandle(SQL_HANDLE_DBC, d);
        SQLFreeHandle(SQL_HANDLE_ENV, e);
        return 1;
    }
    SQLGetInfo(d, SQL_DBMS_NAME, b, sizeof b, &n);
    got("server", b, "Oracle");
    SQLGetInfo(d, SQL_DBMS_VER, b, sizeof b, &n);
    got("version", b, NULL);
    SQLGetInfo(d, SQL_DRIVER_NAME, b, sizeof b, &n);
    got("driver", b, NULL);
    SQLAllocHandle(SQL_HANDLE_STMT, d, &s);
    got("user", one(s, "SELECT USER FROM DUAL"), NULL);
    {
        /* A NUMBER without a precision is a double to Oracle's driver: 15
         * digits. One with a precision is exact. */
        SQLSMALLINT type = 0, digits = 0, null;
        SQLULEN size = 0;
        if (good(SQLExecDirect(s, CH("SELECT 12345678901234567890.5 FROM DUAL"), SQL_NTS)))
            SQLDescribeCol(s, 1, CH(b), sizeof b, &n, &type, &size, &digits, &null);
        SQLFreeStmt(s, SQL_CLOSE);
        checkv("a NUMBER's type is SQL_DOUBLE", type == SQL_DOUBLE, type);
        got("number", one(s, "SELECT 12345678901234567890.5 FROM DUAL"), "12345678901234600000");
        got("number(21,1)", one(s, "SELECT CAST(12345678901234567890.5 AS NUMBER(21,1)) FROM DUAL"), "12345678901234567890.5");
    }
    got("function", one(s, "SELECT {fn UCASE('abc')} FROM DUAL"), "ABC");
    {
        SQL_TIMESTAMP_STRUCT ts;
        SQLLEN i1 = 0, i2 = 0, i3 = 0;
        double f = 0;
        WCHAR w[20] = { 0 };
        memset(&ts, 0, sizeof ts);
        r = SQLExecDirect(s, CH("SELECT TO_DATE('2026-12-16 13:14:15','YYYY-MM-DD HH24:MI:SS'), 2.5, UNISTR('caf\\00e9'), NULL FROM DUAL"), SQL_NTS);
        print_diag(SQL_HANDLE_STMT, s);
        check("types: the row", good(r) && good(SQLFetch(s)));
        SQLGetData(s, 1, SQL_C_TYPE_TIMESTAMP, &ts, sizeof ts, &i1);
        SQLGetData(s, 2, SQL_C_DOUBLE, &f, 0, &i2);
        SQLGetData(s, 3, SQL_C_WCHAR, w, sizeof w, &i3);
        check("a date", ts.year == 2026 && ts.month == 12 && ts.day == 16 && ts.hour == 13 && ts.minute == 14 && ts.second == 15);
        check("a double", f == 2.5);
        check("Unicode text", !wcscmp(w, L"caf\x00e9"));
        SQLGetData(s, 4, SQL_C_CHAR, b, sizeof b, &i1);
        check("NULL", i1 == SQL_NULL_DATA);
        SQLFreeStmt(s, SQL_CLOSE);
    }
    {
        /* A CLOB in pieces. */
        SQLLEN ind;
        int total = 0, bad = 0;
        char piece[301];
        r = SQLExecDirect(s, CH("SELECT TO_CLOB(RPAD('x',4000,'y')) FROM DUAL"), SQL_NTS);
        if (good(r) && good(SQLFetch(s)))
            while (good(r = SQLGetData(s, 1, SQL_C_CHAR, piece, sizeof piece, &ind))) {
                int i, l = (int)strlen(piece);
                for (i = 0; i < l; i++)
                    bad += piece[i] != (total + i ? 'y' : 'x');
                total += l;
            }
        print_diag(SQL_HANDLE_STMT, s);
        checkv("a CLOB in pieces", total == 4000 && !bad, total);
        SQLFreeStmt(s, SQL_CLOSE);
    }
    {
        /* Parameters. */
        SQLINTEGER v = 0, out = 0;
        SQLLEN iv = 0, is = SQL_NTS, ind;
        char in_s[20] = "o'clock", out_s[40] = "";
        int i;
        r = SQLPrepare(s, CH("SELECT ? * 2, UPPER(?) FROM DUAL"), SQL_NTS);
        SQLBindParameter(s, 1, SQL_PARAM_INPUT, SQL_C_SLONG, SQL_INTEGER, 0, 0, &v, 0, &iv);
        SQLBindParameter(s, 2, SQL_PARAM_INPUT, SQL_C_CHAR, SQL_VARCHAR, 20, 0, in_s, sizeof in_s, &is);
        for (i = 1; i <= 3; i++) {
            v = i * 7;
            r = SQLExecute(s);
            print_diag(SQL_HANDLE_STMT, s);
            check("parameters", good(r) && good(SQLFetch(s)) && good(SQLGetData(s, 1, SQL_C_SLONG, &out, 0, &ind))
                && good(SQLGetData(s, 2, SQL_C_CHAR, out_s, sizeof out_s, &ind)) && out == i * 14 && !strcmp(out_s, "O'CLOCK"));
            SQLFreeStmt(s, SQL_CLOSE);
        }
        SQLFreeStmt(s, SQL_RESET_PARAMS);
    }
    {
        /* Rows 100 at a time. */
        static SQLINTEGER v[100];
        static SQLLEN ind[100];
        SQLULEN rows = 0;
        int total = 0, bad = 0;
        SQLSetStmtAttr(s, SQL_ATTR_ROW_ARRAY_SIZE, (void *)100, 0);
        SQLSetStmtAttr(s, SQL_ATTR_ROWS_FETCHED_PTR, &rows, 0);
        SQLBindCol(s, 1, SQL_C_SLONG, v, 0, ind);
        r = SQLExecDirect(s, CH("SELECT LEVEL FROM DUAL CONNECT BY LEVEL <= 3050"), SQL_NTS);
        print_diag(SQL_HANDLE_STMT, s);
        while (good(r) && good(SQLFetch(s))) {
            SQLULEN i;
            for (i = 0; i < rows; i++)
                bad += v[i] != ++total;
        }
        checkv("3050 rows, 100 at a time", total == 3050 && !bad, total);
        SQLFreeStmt(s, SQL_CLOSE);
        SQLFreeStmt(s, SQL_UNBIND);
        SQLSetStmtAttr(s, SQL_ATTR_ROW_ARRAY_SIZE, (void *)1, 0);
        SQLSetStmtAttr(s, SQL_ATTR_ROWS_FETCHED_PTR, NULL, 0);
    }
    r = SQLExecDirect(s, CH("SELECT * FROM no_such_table_rs2"), SQL_NTS);
    check("a missing table", r == SQL_ERROR);
    stated("a missing table", SQL_HANDLE_STMT, s, "42S02");
    print_diag(SQL_HANDLE_STMT, s);
    SQLFreeStmt(s, SQL_CLOSE);
    /* The sample schema, if it is there: rows, the catalog. */
    r = SQLExecDirect(s, CH("SELECT employee_id, last_name, salary, hire_date FROM hr.employees ORDER BY employee_id"), SQL_NTS);
    if (good(r)) {
        char id[20], name[60], pay[20], date[40];
        SQLLEN ind;
        int i;
        for (i = 0; i < 3 && good(SQLFetch(s)); i++) {
            SQLGetData(s, 1, SQL_C_CHAR, id, sizeof id, &ind);
            SQLGetData(s, 2, SQL_C_CHAR, name, sizeof name, &ind);
            SQLGetData(s, 3, SQL_C_CHAR, pay, sizeof pay, &ind);
            SQLGetData(s, 4, SQL_C_CHAR, date, sizeof date, &ind);
            snprintf(b, sizeof b, "%s %s %s %s", id, name, pay, date);
            got("hr.employees", b, NULL);
        }
        snprintf(b, sizeof b, "%d", i + count(s));
        got("hr.employees' rows", b, NULL);
        say("odbc32: asking for HR's tables and EMPLOYEES' columns");
        r = SQLTables(s, NULL, 0, CH("HR"), SQL_NTS, CH("%"), SQL_NTS, CH("TABLE"), SQL_NTS);
        print_diag(SQL_HANDLE_STMT, s);
        snprintf(b, sizeof b, "%d", good(r) ? count(s) : -1);
        got("HR's tables", b, "7");
        r = SQLColumns(s, NULL, 0, CH("HR"), SQL_NTS, CH("EMPLOYEES"), SQL_NTS, NULL, 0);
        print_diag(SQL_HANDLE_STMT, s);
        snprintf(b, sizeof b, "%d", good(r) ? count(s) : -1);
        got("EMPLOYEES' columns", b, "11");
    } else
        say("odbc32: no HR.EMPLOYEES to read");
    SQLFreeHandle(SQL_HANDLE_STMT, s);
    check("disconnect", good(SQLDisconnect(d)));
    SQLFreeHandle(SQL_HANDLE_DBC, d);
    SQLFreeHandle(SQL_HANDLE_ENV, e);
    snprintf(b, sizeof b, "odbc32 login done: %d failure(s) in %d checks", failures, checks);
    say(b);
    return failures;
}

static int pick(void)
{
    SQLHENV e;
    SQLHDBC d;
    SQLRETURN r;
    SQLSMALLINT n;
    char b[600] = "", line[700];
    SQLAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &e);
    SQLSetEnvAttr(e, SQL_ATTR_ODBC_VERSION, (void *)SQL_OV_ODBC3, 0);
    SQLAllocHandle(SQL_HANDLE_DBC, e, &d);
    r = SQLDriverConnect(d, GetDesktopWindow(), CH(""), SQL_NTS, CH(b), sizeof b, &n, SQL_DRIVER_COMPLETE);
    snprintf(line, sizeof line, "odbc32: picked %s (%d)", b, r);
    say(line);
    return 0;
}

int main(int argc, char **argv)
{
    char b[100];
    if (argc > 1 && !_stricmp(argv[1], "list"))
        return list();
    if (argc > 2 && !_stricmp(argv[1], "connect"))
        return connect_to(argc, argv);
    if (argc > 3 && !_stricmp(argv[1], "login"))
        return login(argv[2], argv[3]);
    if (argc > 1 && !_stricmp(argv[1], "manage"))
        return !SQLManageDataSources(GetDesktopWindow());
    installer();
    if (argc > 1 && !_stricmp(argv[1], "pick"))
        return pick();
    manager();
    through("rs2user", "rs2 Test", 3, 3, 1);
    through("rs2ansi", "rs2 Test ANSI", 3, 3, 0);
    through("rs2old", "rs2 Test 2", 3, 2, 0);
    through("rs2user", "rs2 Test", 2, 3, 1);
    through("rs2old", "rs2 Test 2", 2, 2, 0);
    threads();
    uninstall();
    snprintf(b, sizeof b, "odbc32 done: %d failure(s) in %d checks", failures, checks);
    say(b);
    return failures;
}
