/* A driver for ODBC32's tests (odbc32.c), built three ways (build.sh):
 * ODBCDRV3.DLL  an ODBC 3 driver with UTF-16 strings (-DWIDE),
 * ODBCDRVA.DLL  an ODBC 3 driver with the code page's bytes,
 * ODBCDRV2.DLL  an ODBC 2 driver (-DV2): other functions, types, states.
 * For x64: ODBDR643.DLL, ODBDR64A.DLL, ODBDR642.DLL.
 * Its one table, EMP, has three rows: ID, NAME, HIRED. Statements:
 *   SELECT...        the table
 *   UPDATE...        two rows changed
 *   INSERT...?       the parameter's number of rows changed; a parameter
 *                    given at execution (SQL_DATA_AT_EXEC): its length
 *   ASYNC...         SQL_STILL_EXECUTING twice, then the table
 *   WARN...          a warning, then as UPDATE
 *   anything else    a syntax error with the text in the message
 * It is its own setup DLL (ConfigDSN). */
#define SQL_NOUNICODEMAP
#include <windows.h>
#include <sql.h>
#include <sqlext.h>
#include <odbcinst.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>

#define EX __declspec(dllexport) SQLRETURN SQL_API

#ifdef WIDE
typedef WCHAR CH;
#define F(n) n##W
#else
typedef SQLCHAR CH;
#define F(n) n
#endif

#define MAGIC 0x0DBC0DBC

typedef struct {
    int kind, magic;
    struct { char state[6]; int native; char text[300]; } rec[4];
    int nrec, next;
} Hdr;

typedef struct { Hdr h; int version; } Env;
typedef struct { Hdr h; Env *env; int on, autocommit, login, ansi, ended; char catalog[64]; } Dbc;
typedef struct { Hdr h; } Desc;
typedef struct {
    Hdr h;
    Dbc *dbc;
    char sql[300];
    int prepared, done, cursor, row, count, polls, need;
    struct { SQLSMALLINT type; void *p; SQLLEN cap, *ind; } col[4];
    void *param; SQLLEN *pind; SQLSMALLINT ptype;
    SQLULEN array; SQLUSMALLINT *status; SQLULEN *fetched;
    int put, got;
    char cursor_name[40], echo[300];
    Desc ard, ird;
} Stmt;

static const char *const names[3] = { "Smith", "J\xf6rg", "O'Hara" };

static void clear(void *h) { ((Hdr *)h)->nrec = ((Hdr *)h)->next = 0; }

static SQLRETURN fail(void *p, const char *v3, const char *v2, int native, const char *text)
{
    Hdr *h = p;
    if (h->nrec < 4) {
#ifdef V2
        strcpy(h->rec[h->nrec].state, v2);
#else
        strcpy(h->rec[h->nrec].state, v3);
#endif
        h->rec[h->nrec].native = native;
        snprintf(h->rec[h->nrec].text, 300, "[rs2][Test driver] %s", text);
        h->nrec++;
    }
    return SQL_ERROR;
}

static void *make(int kind, size_t n)
{
    Hdr *h = calloc(1, n);
    h->kind = kind;
    h->magic = MAGIC;
    return h;
}

static int is(void *h, int kind)
{
    return h && ((Hdr *)h)->magic == MAGIC && ((Hdr *)h)->kind == kind;
}

/* The driver's own text is Latin-1; its ANSI strings are in the system's
 * code page (on rs2 the OS/2 one, 437 or 850). Byte by byte. */
static unsigned char to_ansi(unsigned char c)
{
    WCHAR w = c;
    char a = '?';
    WideCharToMultiByte(CP_ACP, 0, &w, 1, &a, 1, NULL, NULL);
    return a;
}

#ifdef WIDE
#define GIVE(c) ((unsigned char)(c))
#define TAKE(c) (c)
#else
#define GIVE to_ansi
#define TAKE from_ansi
static char from_ansi(char c)
{
    WCHAR w = '?';
    MultiByteToWideChar(CP_ACP, 0, &c, 1, &w, 1);
    return (char)w;
}
#endif

/* A string argument as text. */
static void in(char *out, int cap, const CH *p, int n)
{
    int i = 0;
    if (p)
        for (; i < cap - 1 && (n == SQL_NTS ? p[i] != 0 : i < n); i++)
            out[i] = (char)TAKE(p[i]);
    out[i] = 0;
}

/* A text to an output argument: cap in characters; the whole length. */
static int out(const char *s, CH *p, int cap)
{
    int i, n = strlen(s);
    if (p && cap > 0) {
        for (i = 0; i < n && i < cap - 1; i++)
            p[i] = GIVE(s[i]);
        p[i] = 0;
    }
    return n;
}

BOOL WINAPI DllMain(HINSTANCE h, DWORD why, void *r) { return TRUE; }

/* ---- Handles ---- */

static SQLRETURN alloc(int kind, void *parent, void **h)
{
    if (kind == SQL_HANDLE_ENV)
        *h = make(kind, sizeof(Env));
    else if (kind == SQL_HANDLE_DBC && is(parent, SQL_HANDLE_ENV)) {
        Dbc *d = make(kind, sizeof *d);
        d->env = parent;
        d->autocommit = 1;
        *h = d;
    } else if (kind == SQL_HANDLE_STMT && is(parent, SQL_HANDLE_DBC)) {
        Stmt *s = make(kind, sizeof *s);
        s->dbc = parent;
        s->array = 1;
        s->ard.h.kind = s->ird.h.kind = SQL_HANDLE_DESC;
        s->ard.h.magic = s->ird.h.magic = MAGIC;
        strcpy(s->cursor_name, "SQL_CUR1");
        *h = s;
    } else if (kind == SQL_HANDLE_DESC && is(parent, SQL_HANDLE_DBC))
        *h = make(kind, sizeof(Desc));
    else
        return SQL_INVALID_HANDLE;
    return SQL_SUCCESS;
}

static SQLRETURN release(int kind, void *h)
{
    if (!is(h, kind))
        return SQL_INVALID_HANDLE;
    ((Hdr *)h)->magic = 0;
    free(h);
    return SQL_SUCCESS;
}

#ifdef V2
EX SQLAllocEnv(SQLHENV *h) { return alloc(SQL_HANDLE_ENV, 0, h); }
EX SQLAllocConnect(SQLHENV e, SQLHDBC *h) { return alloc(SQL_HANDLE_DBC, e, h); }
EX SQLAllocStmt(SQLHDBC d, SQLHSTMT *h) { return alloc(SQL_HANDLE_STMT, d, h); }
EX SQLFreeEnv(SQLHENV h) { return release(SQL_HANDLE_ENV, h); }
EX SQLFreeConnect(SQLHDBC h) { return release(SQL_HANDLE_DBC, h); }

EX SQLError(SQLHENV e, SQLHDBC d, SQLHSTMT s, SQLCHAR *state, SQLINTEGER *native, SQLCHAR *msg, SQLSMALLINT cap, SQLSMALLINT *len)
{
    Hdr *h = s ? s : d ? d : e;
    int n;
    if (h->next >= h->nrec)
        return SQL_NO_DATA;
    strcpy((char *)state, h->rec[h->next].state);
    *native = h->rec[h->next].native;
    n = out(h->rec[h->next].text, (CH *)msg, cap);
    *len = n;
    h->next++;
    return n >= cap ? SQL_SUCCESS_WITH_INFO : SQL_SUCCESS;
}
#else
EX SQLAllocHandle(SQLSMALLINT kind, SQLHANDLE p, SQLHANDLE *h) { return alloc(kind, p, h); }
EX SQLFreeHandle(SQLSMALLINT kind, SQLHANDLE h) { return release(kind, h); }

EX SQLSetEnvAttr(SQLHENV h, SQLINTEGER id, SQLPOINTER v, SQLINTEGER len)
{
    if (id != SQL_ATTR_ODBC_VERSION)
        return SQL_ERROR;
    ((Env *)h)->version = (int)(INT_PTR)v;
    return SQL_SUCCESS;
}

EX F(SQLGetDiagRec)(SQLSMALLINT kind, SQLHANDLE hh, SQLSMALLINT i, CH *state, SQLINTEGER *native, CH *msg, SQLSMALLINT cap, SQLSMALLINT *len)
{
    Hdr *h = hh;
    int n;
    if (!is(h, kind))
        return SQL_INVALID_HANDLE;
    if (i > h->nrec)
        return SQL_NO_DATA;
    if (state)
        out(h->rec[i - 1].state, state, 6);
    if (native)
        *native = h->rec[i - 1].native;
    n = out(h->rec[i - 1].text, msg, cap);
    if (len)
        *len = n;
    return n >= cap ? SQL_SUCCESS_WITH_INFO : SQL_SUCCESS;
}

EX F(SQLGetDiagField)(SQLSMALLINT kind, SQLHANDLE hh, SQLSMALLINT i, SQLSMALLINT id, SQLPOINTER v, SQLSMALLINT cap, SQLSMALLINT *len)
{
    Hdr *h = hh;
    int n;
    if (id == SQL_DIAG_NUMBER) {
        *(SQLINTEGER *)v = h->nrec;
        return SQL_SUCCESS;
    }
    if (id == SQL_DIAG_ROW_COUNT) {
        *(SQLLEN *)v = ((Stmt *)h)->count;
        return SQL_SUCCESS;
    }
    if (i < 1 || i > h->nrec)
        return SQL_NO_DATA;
    if (id == SQL_DIAG_SERVER_NAME) {
        n = out("testserver", v, cap / sizeof(CH)) * sizeof(CH);
        if (len)
            *len = n;
        return SQL_SUCCESS;
    }
    return SQL_ERROR;
}
#endif

/* ---- Connecting ---- */

static SQLRETURN login(Dbc *d, const char *uid, const char *pwd)
{
    clear(d);
    if (!strcmp(uid, "nobody")) {
        fail(d, "28000", "28000", 1017, "login denied");
        return fail(d, "01000", "01000", 7, "second record");
    }
    d->on = 1;
    return SQL_SUCCESS;
}

EX F(SQLConnect)(SQLHDBC h, CH *dsn, SQLSMALLINT n, CH *uid, SQLSMALLINT un, CH *pwd, SQLSMALLINT pn)
{
    char u[64], p[64];
    in(u, 64, uid, un);
    in(p, 64, pwd, pn);
    return login(h, u, p);
}

EX F(SQLDriverConnect)(SQLHDBC h, HWND w, CH *s, SQLSMALLINT n, CH *o, SQLSMALLINT cap, SQLSMALLINT *len, SQLUSMALLINT how)
{
    char t[400], *u;
    int k;
    in(t, 300, s, n);
    u = strstr(t, "UID=nobody");
    if (login(h, u ? "nobody" : "", "") != SQL_SUCCESS)
        return SQL_ERROR;
    strcat(t, ";DBQ=test");
    k = out(t, o, cap);
    if (len)
        *len = k;
    if (o && k >= cap) {
        fail(h, "01004", "01004", 0, "truncated");
        return SQL_SUCCESS_WITH_INFO;
    }
    return SQL_SUCCESS;
}

EX F(SQLBrowseConnect)(SQLHDBC h, CH *s, SQLSMALLINT n, CH *o, SQLSMALLINT cap, SQLSMALLINT *len)
{
    char t[300];
    int k;
    in(t, 300, s, n);
    k = out(strstr(t, "UID=") ? "DSN=x;UID=y" : "UID:User=?;PWD:Password=?", o, cap);
    if (len)
        *len = k;
    if (!strstr(t, "UID="))
        return SQL_NEED_DATA;
    return login(h, "", "");
}

EX SQLDisconnect(SQLHDBC h) { ((Dbc *)h)->on = 0; return SQL_SUCCESS; }

#ifdef V2
EX SQLTransact(SQLHENV e, SQLHDBC d, SQLUSMALLINT how) { ((Dbc *)d)->ended = how + 1; return SQL_SUCCESS; }

EX SQLSetConnectOption(SQLHDBC h, SQLUSMALLINT id, SQLULEN v)
{
#else
EX SQLEndTran(SQLSMALLINT kind, SQLHANDLE h, SQLSMALLINT how) { ((Dbc *)h)->ended = how + 1; return SQL_SUCCESS; }

EX F(SQLSetConnectAttr)(SQLHDBC h, SQLINTEGER id, SQLPOINTER v, SQLINTEGER len)
{
#endif
    Dbc *d = h;
    clear(d);
    switch (id) {
    case SQL_AUTOCOMMIT: d->autocommit = (int)(INT_PTR)v; break;
    case SQL_LOGIN_TIMEOUT: d->login = (int)(INT_PTR)v; break;
#ifdef V2
    case SQL_CURRENT_QUALIFIER: in(d->catalog, 64, (CH *)v, SQL_NTS); break;
#else
    case SQL_ATTR_ANSI_APP: d->ansi = 1; break;
    case SQL_CURRENT_QUALIFIER: in(d->catalog, 64, v, len == SQL_NTS ? len : len / (int)sizeof(CH)); break;
#endif
    default: return fail(d, "HY092", "S1092", 0, "no such attribute");
    }
    return SQL_SUCCESS;
}

#ifdef V2
EX SQLGetConnectOption(SQLHDBC h, SQLUSMALLINT id, SQLPOINTER v)
{
    const int cap = 256;
    SQLINTEGER *len = NULL;
#else
EX F(SQLGetConnectAttr)(SQLHDBC h, SQLINTEGER id, SQLPOINTER v, SQLINTEGER cap, SQLINTEGER *len)
{
#endif
    Dbc *d = h;
    int n;
    clear(d);
    switch (id) {
    case SQL_AUTOCOMMIT: *(SQLUINTEGER *)v = d->autocommit; break;
    case SQL_LOGIN_TIMEOUT: *(SQLUINTEGER *)v = d->login; break;
    case 115: *(SQLUINTEGER *)v = d->ansi; break;
    case 1300: *(SQLUINTEGER *)v = d->ended; break;
    case SQL_CURRENT_QUALIFIER:
        n = out(d->catalog, v, cap / (int)sizeof(CH)) * sizeof(CH);
        if (len)
            *len = n;
        break;
    default: return fail(d, "HY092", "S1092", 0, "no such attribute");
    }
    return SQL_SUCCESS;
}

EX F(SQLGetInfo)(SQLHDBC h, SQLUSMALLINT id, SQLPOINTER v, SQLSMALLINT cap, SQLSMALLINT *len)
{
    const char *t;
    int n;
    clear(h);
    switch (id) {
    case SQL_DRIVER_NAME: t = "ODBCDRV"; break;
    case SQL_DBMS_NAME: t = "D\xe4tabase"; break;
    case SQL_MAX_COLUMNS_IN_SELECT: *(SQLUSMALLINT *)v = 77; return SQL_SUCCESS;
    default: return fail(h, "HY096", "S1096", 0, "no such information");
    }
    n = out(t, v, cap / (int)sizeof(CH)) * sizeof(CH);
    if (len)
        *len = n;
    return v && n >= cap ? SQL_SUCCESS_WITH_INFO : SQL_SUCCESS;
}

EX F(SQLNativeSql)(SQLHDBC h, CH *s, SQLINTEGER n, CH *o, SQLINTEGER cap, SQLINTEGER *len)
{
    char t[300] = "native ";
    int k;
    in(t + 7, 290, s, n);
    k = out(t, o, cap);
    if (len)
        *len = k;
    return SQL_SUCCESS;
}

/* ---- Statements ---- */

static SQLRETURN run(Stmt *s)
{
    s->row = -1;
    s->cursor = s->count = s->got = 0;
    if (!strncmp(s->sql, "ASYNC", 5) && s->polls++ < 2)
        return SQL_STILL_EXECUTING;
    s->polls = 0;
    if (!strncmp(s->sql, "SELECT", 6) || !strncmp(s->sql, "ASYNC", 5))
        s->cursor = 1, s->count = -1;
    else if (!strncmp(s->sql, "UPDATE", 6))
        s->count = 2;
    else if (!strncmp(s->sql, "WARN", 4)) {
        s->count = 2;
        s->done = 1;
        fail(s, "01000", "01000", 5, "a warning");
        return SQL_SUCCESS_WITH_INFO;
    } else if (!strncmp(s->sql, "INSERT", 6)) {
        if (s->pind && *s->pind <= SQL_DATA_AT_EXEC) {
            s->need = 1;
            s->put = 0;
            return SQL_NEED_DATA;
        }
        s->count = s->param ? *(int *)s->param : 0;
    } else {
        char t[330];
        snprintf(t, sizeof t, "syntax error: %.250s", s->sql);
        return fail(s, "42000", "37000", 900, t);
    }
    s->done = 1;
    return SQL_SUCCESS;
}

EX F(SQLExecDirect)(SQLHSTMT h, CH *q, SQLINTEGER n)
{
    Stmt *s = h;
    clear(s);
    s->prepared = 0;
    in(s->sql, 300, q, n);
    return run(s);
}

EX F(SQLPrepare)(SQLHSTMT h, CH *q, SQLINTEGER n)
{
    Stmt *s = h;
    clear(s);
    s->prepared = 1;
    in(s->sql, 300, q, n);
    s->cursor = !strncmp(s->sql, "SELECT", 6);
    return SQL_SUCCESS;
}

EX SQLExecute(SQLHSTMT h) { clear(h); return run(h); }

EX SQLParamData(SQLHSTMT h, SQLPOINTER *v)
{
    Stmt *s = h;
    clear(s);
    if (s->need == 1) {
        s->need = 2;
        *v = s->param;
        return SQL_NEED_DATA;
    }
    s->need = 0;
    s->count = s->put;
    s->done = 1;
    return SQL_SUCCESS;
}

EX SQLPutData(SQLHSTMT h, SQLPOINTER v, SQLLEN n)
{
    ((Stmt *)h)->put += n == SQL_NTS ? (int)strlen(v) : n;
    return SQL_SUCCESS;
}

EX SQLCancel(SQLHSTMT h) { ((Stmt *)h)->need = 0; return SQL_SUCCESS; }

EX SQLFreeStmt(SQLHSTMT h, SQLUSMALLINT what)
{
    Stmt *s = h;
    if (what == SQL_DROP)
        return release(SQL_HANDLE_STMT, s);
    if (what == SQL_CLOSE)
        s->cursor = 0;
    if (what == SQL_UNBIND)
        memset(s->col, 0, sizeof s->col);
    if (what == SQL_RESET_PARAMS)
        s->param = NULL, s->pind = NULL;
    return SQL_SUCCESS;
}

EX SQLRowCount(SQLHSTMT h, SQLLEN *n) { *n = ((Stmt *)h)->count; return SQL_SUCCESS; }
EX SQLNumResultCols(SQLHSTMT h, SQLSMALLINT *n) { *n = ((Stmt *)h)->cursor ? 3 : 0; return SQL_SUCCESS; }

EX SQLBindParameter(SQLHSTMT h, SQLUSMALLINT n, SQLSMALLINT io, SQLSMALLINT c, SQLSMALLINT t, SQLULEN size, SQLSMALLINT dec, SQLPOINTER p, SQLLEN cap, SQLLEN *ind)
{
    Stmt *s = h;
    s->param = p;
    s->pind = ind;
    s->ptype = c;
    return SQL_SUCCESS;
}

EX F(SQLTables)(SQLHSTMT h, CH *c, SQLSMALLINT cn, CH *o, SQLSMALLINT on, CH *t, SQLSMALLINT tn, CH *y, SQLSMALLINT yn)
{
    Stmt *s = h;
    char a[60], b[60], d[60], e[60];
    clear(s);
    in(a, 60, c, cn);
    in(b, 60, o, on);
    in(d, 60, t, tn);
    in(e, 60, y, yn);
    snprintf(s->echo, sizeof s->echo, "%s.%s.%s.%s", c ? a : "null", b, d, e);
    strcpy(s->sql, "SELECT");
    return run(s);
}

#ifdef V2
#define TYPE_DATE SQL_DATE
#define C_DATE SQL_C_DATE
#else
#define TYPE_DATE (s->dbc->env->version == 2 ? SQL_DATE : SQL_TYPE_DATE)
#define C_DATE SQL_C_TYPE_DATE
#endif

static const char *const cols[3] = { "ID", "NAME", "HIRED" };

EX F(SQLGetTypeInfo)(SQLHSTMT h, SQLSMALLINT t)
{
    Stmt *s = h;
    clear(s);
    if (t != TYPE_DATE && t != SQL_ALL_TYPES)
        return fail(s, "HY004", "S1004", t, "no such type");
    strcpy(s->sql, "SELECT");
    return run(s);
}

EX F(SQLDescribeCol)(SQLHSTMT h, SQLUSMALLINT i, CH *name, SQLSMALLINT cap, SQLSMALLINT *len, SQLSMALLINT *type, SQLULEN *size, SQLSMALLINT *dec, SQLSMALLINT *null)
{
    Stmt *s = h;
    int n;
    clear(s);
    if (i < 1 || i > 3)
        return fail(s, "07009", "S1002", 0, "no such column");
    n = out(cols[i - 1], name, cap);
    if (len)
        *len = n;
    if (type)
        *type = i == 1 ? SQL_INTEGER : i == 2 ? SQL_VARCHAR : TYPE_DATE;
    if (size)
        *size = 10 * i;
    if (dec)
        *dec = 0;
    if (null)
        *null = i != 1;
    if (name && n >= cap) {
        fail(s, "01004", "01004", 0, "truncated");
        return SQL_SUCCESS_WITH_INFO;
    }
    return SQL_SUCCESS;
}

#ifdef V2
EX SQLColAttributes(SQLHSTMT h, SQLUSMALLINT i, SQLUSMALLINT id, SQLPOINTER v, SQLSMALLINT cap, SQLSMALLINT *len, SQLLEN *num)
{
    enum { COUNT = SQL_COLUMN_COUNT, NAME = SQL_COLUMN_NAME, NUL = SQL_COLUMN_NULLABLE };
#else
#ifdef _WIN64
typedef SQLLEN *NUM;
#else
typedef SQLPOINTER NUM;
#endif
EX F(SQLColAttribute)(SQLHSTMT h, SQLUSMALLINT i, SQLUSMALLINT id, SQLPOINTER v, SQLSMALLINT cap, SQLSMALLINT *len, NUM pnum)
{
    SQLLEN *num = pnum;
    enum { COUNT = SQL_DESC_COUNT, NAME = SQL_DESC_NAME, NUL = SQL_DESC_NULLABLE };
#endif
    Stmt *s = h;
    int n;
    clear(s);
    switch (id) {
    case COUNT: *num = 3; return SQL_SUCCESS;
    case NUL: *num = i != 1; return SQL_SUCCESS;
    case SQL_COLUMN_TYPE: *num = i == 3 ? TYPE_DATE : SQL_INTEGER; return SQL_SUCCESS;
    case NAME:
        n = out(cols[i - 1], v, cap / (int)sizeof(CH)) * sizeof(CH);
        if (len)
            *len = n;
        return SQL_SUCCESS;
    }
    return fail(s, "HY091", "S1091", id, "no such attribute");
}

EX SQLBindCol(SQLHSTMT h, SQLUSMALLINT i, SQLSMALLINT t, SQLPOINTER p, SQLLEN cap, SQLLEN *ind)
{
    Stmt *s = h;
    if (i < 1 || i > 3)
        return fail(s, "07009", "S1002", 0, "no such column");
    s->col[i].type = t;
    s->col[i].p = p;
    s->col[i].cap = cap;
    s->col[i].ind = ind;
    return SQL_SUCCESS;
}

static SQLRETURN value(Stmt *s, int row, int i, int t, void *p, SQLLEN cap, SQLLEN *ind)
{
    char b[300];
    int n;
    if (t == SQL_C_DEFAULT)
        t = i == 1 ? SQL_C_LONG : i == 2 ? SQL_C_CHAR : C_DATE;
    if (i == 1)
        sprintf(b, "%d", row + 1);
    else if (i == 2)
        strcpy(b, s->echo[0] ? s->echo : names[row]);
    else
        sprintf(b, "1999-12-%02d", row + 10);
    if (t == SQL_C_LONG || t == SQL_C_SLONG) {
        *(SQLINTEGER *)p = atoi(b);
        n = 4;
    } else if (t == C_DATE) {
        DATE_STRUCT *d = p;
        if (i != 3)
            return fail(s, "07006", "07006", 0, "not a date");
        d->year = 1999;
        d->month = 12;
        d->day = row + 10;
        n = sizeof *d;
    } else if (t == SQL_C_CHAR) {
        n = strlen(b);
        if (cap > 0)
            snprintf(p, cap, "%s", b);
        for (char *c = p; cap > 0 && *c; c++)
            *c = to_ansi(*c);
    } else if (t == SQL_C_WCHAR) {
        int k;
        n = strlen(b) * 2;
        for (k = 0; b[k] && k < cap / 2 - 1; k++)
            ((WCHAR *)p)[k] = (unsigned char)b[k];
        ((WCHAR *)p)[k] = 0;
    } else
        return fail(s, "HY003", "S1003", t, "no such C type");
    if (ind)
        *ind = n;
    if ((t == SQL_C_CHAR || t == SQL_C_WCHAR) && n >= cap) {
        fail(s, "01004", "01004", 0, "truncated");
        return SQL_SUCCESS_WITH_INFO;
    }
    return SQL_SUCCESS;
}

/* Rows from `at` into the bound columns (column-wise arrays). */
static SQLRETURN rows(Stmt *s, int at, int max, SQLULEN *got, SQLUSMALLINT *status)
{
    int k, i, n = 0;
    clear(s);
    if (!s->cursor)
        return fail(s, "24000", "24000", 0, "no cursor");
    for (k = 0; k < max; k++) {
        int have = at + k >= 0 && at + k < 3;
        if (status)
            status[k] = have ? SQL_ROW_SUCCESS : SQL_ROW_NOROW;
        if (!have)
            continue;
        n++;
        for (i = 1; i <= 3; i++)
            if (s->col[i].p) {
                SQLRETURN r = value(s, at + k, i, s->col[i].type, (char *)s->col[i].p + k * (s->col[i].type == SQL_C_LONG ? 4 : s->col[i].cap), s->col[i].cap, s->col[i].ind ? s->col[i].ind + k : NULL);
                if (r == SQL_ERROR)
                    return r;
            }
    }
    s->row = at;
    if (got)
        *got = n;
    return n ? SQL_SUCCESS : SQL_NO_DATA;
}

#ifdef V2
EX SQLFetch(SQLHSTMT h) { Stmt *s = h; return rows(s, s->row + 1, 1, NULL, NULL); }

EX SQLExtendedFetch(SQLHSTMT h, SQLUSMALLINT how, SQLLEN off, SQLULEN *got, SQLUSMALLINT *status)
{
    Stmt *s = h;
    int at = how == SQL_FETCH_NEXT ? (s->row < 0 ? 0 : s->row + (int)s->array) : how == SQL_FETCH_FIRST ? 0 : how == SQL_FETCH_ABSOLUTE ? off - 1 : -1;
    return rows(s, at, s->array, got, status);
}

EX SQLSetStmtOption(SQLHSTMT h, SQLUSMALLINT id, SQLULEN v)
{
    Stmt *s = h;
    clear(s);
    if (id == SQL_ROWSET_SIZE)
        s->array = v;
    else if (id != SQL_QUERY_TIMEOUT && id != SQL_CURSOR_TYPE && id != SQL_CONCURRENCY && id != SQL_ASYNC_ENABLE)
        return fail(s, "HY092", "S1092", id, "no such option");
    return SQL_SUCCESS;
}

EX SQLGetStmtOption(SQLHSTMT h, SQLUSMALLINT id, SQLPOINTER v)
{
    *(SQLULEN *)v = id == SQL_ROWSET_SIZE ? ((Stmt *)h)->array : 0;
    return SQL_SUCCESS;
}
#else
EX SQLFetchScroll(SQLHSTMT h, SQLSMALLINT how, SQLLEN off)
{
    Stmt *s = h;
    int at = how == SQL_FETCH_NEXT ? (s->row < 0 ? 0 : s->row + (int)s->array) : how == SQL_FETCH_FIRST ? 0 : how == SQL_FETCH_ABSOLUTE ? off - 1 : -1;
    return rows(s, at, s->array, s->fetched, s->status);
}

EX SQLFetch(SQLHSTMT h) { return SQLFetchScroll(h, SQL_FETCH_NEXT, 0); }

EX F(SQLSetStmtAttr)(SQLHSTMT h, SQLINTEGER id, SQLPOINTER v, SQLINTEGER len)
{
    Stmt *s = h;
    clear(s);
    switch (id) {
    case SQL_ATTR_ROW_ARRAY_SIZE: s->array = (SQLULEN)v; break;
    case SQL_ATTR_ROW_STATUS_PTR: s->status = v; break;
    case SQL_ATTR_ROWS_FETCHED_PTR: s->fetched = v; break;
    case SQL_ROWSET_SIZE: s->count = (int)(INT_PTR)v; break;
    case SQL_ATTR_APP_ROW_DESC:
        if (v && !is(v, SQL_HANDLE_DESC))
            return fail(s, "HY024", "S1009", 0, "not a descriptor of mine");
        break;
    case SQL_QUERY_TIMEOUT: case SQL_CURSOR_TYPE: case SQL_CONCURRENCY: case SQL_ASYNC_ENABLE: break;
    default: return fail(s, "HY092", "S1092", id, "no such attribute");
    }
    return SQL_SUCCESS;
}

EX F(SQLGetStmtAttr)(SQLHSTMT h, SQLINTEGER id, SQLPOINTER v, SQLINTEGER cap, SQLINTEGER *len)
{
    Stmt *s = h;
    void *p = NULL;
    clear(s);
    switch (id) {
    case SQL_ATTR_ROW_ARRAY_SIZE: p = (void *)s->array; break;
    case SQL_ATTR_ROW_STATUS_PTR: p = s->status; break;
    case SQL_ATTR_ROWS_FETCHED_PTR: p = s->fetched; break;
    case SQL_ROWSET_SIZE: p = (void *)2; break;
    case SQL_ATTR_APP_ROW_DESC: p = &s->ard; break;
    case SQL_ATTR_IMP_ROW_DESC: p = &s->ird; break;
    }
    *(void **)v = p;
    return SQL_SUCCESS;
}

EX F(SQLGetDescField)(SQLHDESC h, SQLSMALLINT i, SQLSMALLINT id, SQLPOINTER v, SQLINTEGER cap, SQLINTEGER *len)
{
    int n;
    if (!is(h, SQL_HANDLE_DESC))
        return SQL_INVALID_HANDLE;
    clear(h);
    if (id == SQL_DESC_COUNT) {
        *(SQLSMALLINT *)v = 3;
        return SQL_SUCCESS;
    }
    if (id != SQL_DESC_NAME || i < 1 || i > 3)
        return fail(h, "HY091", "S1091", id, "no such field");
    n = out(cols[i - 1], v, cap / (int)sizeof(CH)) * sizeof(CH);
    if (len)
        *len = n;
    return SQL_SUCCESS;
}

EX SQLCloseCursor(SQLHSTMT h) { ((Stmt *)h)->cursor = 0; return SQL_SUCCESS; }
#endif

EX SQLGetData(SQLHSTMT h, SQLUSMALLINT i, SQLSMALLINT t, SQLPOINTER p, SQLLEN cap, SQLLEN *ind)
{
    Stmt *s = h;
    clear(s);
    return value(s, s->row, i, t, p, cap, ind);
}

EX F(SQLSetCursorName)(SQLHSTMT h, CH *p, SQLSMALLINT n) { in(((Stmt *)h)->cursor_name, 40, p, n); return SQL_SUCCESS; }

EX F(SQLGetCursorName)(SQLHSTMT h, CH *p, SQLSMALLINT cap, SQLSMALLINT *len)
{
    int n = out(((Stmt *)h)->cursor_name, p, cap);
    if (len)
        *len = n;
    return SQL_SUCCESS;
}

/* ---- Setup: "DSN=name\0Keyword=value\0" without a dialog ---- */

__declspec(dllexport) BOOL INSTAPI ConfigDSN(HWND w, WORD req, LPCSTR driver, LPCSTR attrs)
{
    const char *a, *dsn = NULL;
    for (a = attrs; a && *a; a += strlen(a) + 1)
        if (!_strnicmp(a, "DSN=", 4))
            dsn = a + 4;
    if (!dsn)
        return SQLPostInstallerError(ODBC_ERROR_INVALID_DSN, "The test driver wants DSN="), FALSE;
    if (req == ODBC_REMOVE_DSN)
        return SQLRemoveDSNFromIni(dsn);
    if (req == ODBC_ADD_DSN && !SQLWriteDSNToIni(dsn, driver))
        return FALSE;
    for (a = attrs; *a; a += strlen(a) + 1) {
        char key[64];
        const char *e = strchr(a, '=');
        if (e && e - a < 64 && _strnicmp(a, "DSN=", 4)) {
            memcpy(key, a, e - a);
            key[e - a] = 0;
            SQLWritePrivateProfileString(dsn, key, e + 1, "ODBC.INI");
        }
    }
    return TRUE;
}
