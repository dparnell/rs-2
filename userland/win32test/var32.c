/* VAR32: tests of OLEAUT32's VARIANT operators (W32OLE's varmath.rs),
 * VarFormat and its family (varfmt.rs), dates as text (oledate.rs),
 * records (recinfo.rs) and the arrays of them (docs/WIN32.md). Each
 * failed check prints a line, then "var32 done: N failure(s) in M
 * checks". Built with MinGW-w64 (build.sh).
 */
#define COBJMACROS
#include <windows.h>
#include <oleauto.h>
#include <stdio.h>
#include <string.h>

static int failures, checks;

static void say(const char *s)
{
    printf("%s\n", s);
    OutputDebugStringA(s);
}

static void fail(const char *what, const char *got)
{
    char b[400];
    failures++;
    snprintf(b, sizeof b, "var32: FAILED %s: got %s", what, got);
    say(b);
}

static VARIANT vi(VARTYPE vt, LONG n)
{
    VARIANT v;
    memset(&v, 0, sizeof v);
    v.vt = vt;
    v.lVal = n;
    return v;
}
static VARIANT vr(double d) { VARIANT v = vi(VT_R8, 0); v.dblVal = d; return v; }
static VARIANT vf(float f) { VARIANT v = vi(VT_R4, 0); v.fltVal = f; return v; }
static VARIANT vd(double d) { VARIANT v = vi(VT_DATE, 0); v.date = d; return v; }
static VARIANT vc(double d) { VARIANT v = vi(VT_CY, 0); VarCyFromR8(d, &v.cyVal); return v; }
static VARIANT vs(const WCHAR *s) { VARIANT v = vi(VT_BSTR, 0); v.bstrVal = SysAllocString(s); return v; }
static VARIANT vdec(const WCHAR *s)
{
    VARIANT v = vi(VT_DECIMAL, 0), t = vs(s);
    VariantChangeType(&v, &t, 0, VT_DECIMAL);
    return v;
}

static void show(char *b, size_t n, HRESULT r, VARIANT *v)
{
    VARIANT t;
    memset(&t, 0, sizeof t);
    if (FAILED(r)) {
        snprintf(b, n, "error %08lx", r);
        return;
    }
    if (v->vt == VT_NULL) {
        snprintf(b, n, "Null");
        return;
    }
    if (VariantChangeType(&t, v, VARIANT_ALPHABOOL, VT_BSTR) != S_OK)
        snprintf(b, n, "?/%d", v->vt);
    else
        snprintf(b, n, "%ls/%d", t.bstrVal ? t.bstrVal : L"", v->vt);
    VariantClear(&t);
}

typedef HRESULT (WINAPI *BIN)(LPVARIANT, LPVARIANT, LPVARIANT);

static void bin(const char *what, BIN f, VARIANT a, VARIANT b, const char *want)
{
    VARIANT r;
    char got[200];
    HRESULT h;
    memset(&r, 0, sizeof r);
    h = f(&a, &b, &r);
    show(got, sizeof got, h, &r);
    checks++;
    if (strcmp(got, want))
        fail(what, got);
    VariantClear(&a);
    VariantClear(&b);
    VariantClear(&r);
}

typedef HRESULT (WINAPI *UNA)(LPVARIANT, LPVARIANT);
static void una(const char *what, UNA f, VARIANT a, const char *want)
{
    VARIANT r;
    char got[200];
    HRESULT h;
    memset(&r, 0, sizeof r);
    h = f(&a, &r);
    show(got, sizeof got, h, &r);
    checks++;
    if (strcmp(got, want))
        fail(what, got);
    VariantClear(&a);
    VariantClear(&r);
}

static void text(const char *what, HRESULT h, BSTR s, const char *want)
{
    char got[200];
    if (FAILED(h))
        snprintf(got, sizeof got, "error %08lx", h);
    else
        snprintf(got, sizeof got, "%ls", s ? s : L"");
    checks++;
    if (strcmp(got, want))
        fail(what, got);
    SysFreeString(s);
}

static void fmt(VARIANT v, const WCHAR *f, const char *want)
{
    BSTR s = NULL;
    char what[200];
    HRESULT h = VarFormat(&v, (LPOLESTR)f, 0, 0, 0, &s);
    snprintf(what, sizeof what, "VarFormat %ls (want %s)", f, want);
    text(what, h, s, want);
    VariantClear(&v);
}

static void cmp(const char *what, VARIANT a, VARIANT b, HRESULT want)
{
    char got[40];
    HRESULT h = VarCmp(&a, &b, LOCALE_USER_DEFAULT, 0);
    checks++;
    snprintf(got, sizeof got, "%08lx", h);
    if (h != want)
        fail(what, got);
    VariantClear(&a);
    VariantClear(&b);
}

static void date(const WCHAR *s, double want)
{
    DATE d = -1;
    char what[100], got[60];
    HRESULT h = VarDateFromStr((LPOLESTR)s, LOCALE_USER_DEFAULT, 0, &d);
    checks++;
    snprintf(what, sizeof what, "VarDateFromStr %ls", s);
    snprintf(got, sizeof got, "%08lx %f", h, d);
    if (want < 0 ? SUCCEEDED(h) : FAILED(h) || d < want - 1e-6 || d > want + 1e-6)
        fail(what, got);
}

static void datetext(double d, DWORD flags, const char *want)
{
    BSTR s = NULL;
    HRESULT h = VarBstrFromDate(d, LOCALE_USER_DEFAULT, flags, &s);
    text("VarBstrFromDate", h, s, want);
}

static void arithmetic(void)
{
    VARIANT r, v;
    char got[100];

    bin("2+3", VarAdd, vi(VT_I2, 2), vi(VT_I2, 3), "5/2");
    bin("I2 overflow", VarAdd, vi(VT_I2, 32767), vi(VT_I2, 1), "32768/3");
    bin("I4 overflow", VarAdd, vi(VT_I4, 0x7fffffff), vi(VT_I4, 1), "2147483648/5");
    bin("bytes", VarAdd, vi(VT_UI1, 200), vi(VT_UI1, 100), "300/2");
    bin("I2+R8", VarAdd, vi(VT_I2, 1), vr(0.5), "1.5/5");
    bin("strings", VarAdd, vs(L"1"), vs(L"2"), "12/8");
    bin("string+number", VarAdd, vs(L"1"), vi(VT_I2, 2), "3/5");
    bin("date+1", VarAdd, vd(36526), vi(VT_I2, 1), "1/2/2000/7");
    bin("date-date", VarSub, vd(36527), vd(36526), "1/5");
    bin("null", VarAdd, vi(VT_NULL, 0), vi(VT_I2, 2), "Null");
    bin("cy", VarMul, vc(12.5), vi(VT_I2, 3), "37.5/6");
    bin("R4*I4", VarMul, vf(0.5f), vi(VT_I4, 3), "1.5/5");
    bin("dec+", VarAdd, vdec(L"0.1"), vdec(L"0.25"), "0.35/14");
    bin("dec*", VarMul, vdec(L"12345678901234567890"), vdec(L"1000000001"), "12345678913580246791234567890/14");
    bin("dec/", VarDiv, vdec(L"1"), vdec(L"8"), "0.125/14");
    bin("dec 1/3", VarDiv, vdec(L"1"), vdec(L"3"), "0.3333333333333333333333333333/14");
    bin("1/4", VarDiv, vi(VT_I2, 1), vi(VT_I2, 4), "0.25/5");
    bin("1/0", VarDiv, vi(VT_I2, 1), vi(VT_I2, 0), "error 80020012");
    bin("7\\2", VarIdiv, vi(VT_I2, 7), vi(VT_I2, 2), "3/2");
    bin("7.5\\2", VarIdiv, vr(7.5), vi(VT_I2, 2), "4/3");
    bin("-7 mod 3", VarMod, vi(VT_I2, -7), vi(VT_I2, 3), "-1/2");
    bin("2^10", VarPow, vi(VT_I2, 2), vi(VT_I2, 10), "1024/5");
    bin("2^0.5", VarPow, vi(VT_I2, 2), vr(0.5), "1.4142135623731/5");
    bin("cat", VarCat, vs(L"a"), vi(VT_I2, 5), "a5/8");
    bin("cat null", VarCat, vi(VT_NULL, 0), vs(L"x"), "x/8");
    bin("and", VarAnd, vi(VT_BOOL, 0xffff), vi(VT_BOOL, 0), "False/11");
    bin("null and 0", VarAnd, vi(VT_NULL, 0), vi(VT_BOOL, 0), "False/11");
    bin("or", VarOr, vi(VT_I2, 5), vi(VT_I4, 2), "7/3");
    bin("null or true", VarOr, vi(VT_NULL, 0), vi(VT_BOOL, 0xffff), "True/11");
    bin("xor", VarXor, vi(VT_I2, 5), vi(VT_I2, 1), "4/2");
    una("not true", VarNot, vi(VT_BOOL, 0xffff), "False/11");
    una("not 0", VarNot, vi(VT_I2, 0), "-1/2");
    una("neg", VarNeg, vi(VT_I2, -32768), "32768/3");
    una("neg string", VarNeg, vs(L"4"), "-4/5");
    una("abs", VarAbs, vr(-2.5), "2.5/5");
    una("fix", VarFix, vr(-2.5), "-2/5");
    una("int", VarInt, vr(-2.5), "-3/5");
    una("int cy", VarInt, vc(-2.5), "-3/6");
    v = vr(2.675);
    show(got, sizeof got, VarRound(&v, 2, &r), &r);
    checks++;
    if (strcmp(got, "2.68/5"))
        fail("round 2.675", got);
    cmp("1<2", vi(VT_I2, 1), vr(2), VARCMP_LT);
    cmp("equal", vc(1.5), vr(1.5), VARCMP_EQ);
    cmp("string > number", vs(L"1"), vi(VT_I2, 9), VARCMP_GT);
    cmp("strings", vs(L"a"), vs(L"b"), VARCMP_LT);
    cmp("null", vi(VT_NULL, 0), vi(VT_I2, 1), VARCMP_NULL);
    cmp("dates", vd(36526), vd(36525), VARCMP_GT);
}

static void formats(void)
{
    BSTR s;
    VARIANT v;
    HRESULT h;

    fmt(vr(1234.5), L"#,##0.00", "1,234.50");
    fmt(vr(-1234.5), L"#,##0.00;(#,##0.00)", "(1,234.50)");
    fmt(vr(0), L"0.0;-0.0;\"zero\"", "zero");
    fmt(vi(VT_NULL, 0), L"0;0;0;\"none\"", "none");
    fmt(vr(0.256), L"0.0%", "25.6%");
    fmt(vr(5), L"#.##", "5.");
    fmt(vr(5.1), L"#.##", "5.1");
    fmt(vi(VT_I2, 7), L"000", "007");
    fmt(vi(VT_I4, 5551234), L"000-0000", "555-1234");
    fmt(vr(12345678), L"0.00E+00", "1.23E+07");
    fmt(vr(1234567), L"#,##0,", "1,235");
    fmt(vr(1234.5), L"Currency", "$1,234.50");
    fmt(vr(-1234.5), L"Currency", "($1,234.50)");
    fmt(vr(1234.5), L"Standard", "1,234.50");
    fmt(vr(0.5), L"Percent", "50.00%");
    fmt(vi(VT_BOOL, 0xffff), L"Yes/No", "Yes");
    fmt(vd(36540.75), L"dd mmm yyyy", "15 Jan 2000");
    fmt(vd(36540.75), L"mm/dd/yy h:mm AM/PM", "01/15/00 6:00 PM");
    fmt(vd(36540.75), L"dddd, mmmm d", "Saturday, January 15");
    fmt(vd(36540.75), L"hh:nn:ss", "18:00:00");
    fmt(vd(36540.75), L"Short Date", "1/15/2000");
    fmt(vd(36540.75), L"Medium Date", "15-Jan-00");
    fmt(vd(36540.75), L"Short Time", "18:00");
    fmt(vd(36540), L"q ww w y", "1 3 7 15");
    fmt(vs(L"1/15/2000"), L"yyyy-mm-dd", "2000-01-15");
    fmt(vs(L"5551234"), L"@@@-@@@@", "555-1234");
    fmt(vs(L"abc"), L">", "ABC");
    fmt(vs(L"abc"), L"@@@@@", "  abc");
    fmt(vs(L"hello"), L"0.00", "hello");

    v = vr(-1234.567);
    s = NULL;
    h = VarFormatNumber(&v, 2, -2, -2, -2, 0, &s);
    text("VarFormatNumber", h, s, "-1,234.57");
    s = NULL;
    h = VarFormatCurrency(&v, -1, -2, -2, -2, 0, &s);
    text("VarFormatCurrency", h, s, "($1,234.57)");
    v = vr(0.123);
    s = NULL;
    h = VarFormatPercent(&v, 1, -2, -2, -2, 0, &s);
    text("VarFormatPercent", h, s, "12.3%");
    v = vd(36540.75);
    s = NULL;
    h = VarFormatDateTime(&v, 2, 0, &s);
    text("VarFormatDateTime", h, s, "1/15/2000");
    s = NULL;
    h = VarWeekdayName(1, 0, 1, 0, &s);
    text("VarWeekdayName", h, s, "Sunday");
    s = NULL;
    h = VarMonthName(2, 1, 0, &s);
    text("VarMonthName", h, s, "Feb");
}

static void dates(void)
{
    VARIANT v, r;
    char got[100];
    BSTR s = NULL;
    HRESULT h;

    date(L"1/15/2000", 36540);
    date(L"1/15/2000 6:00 PM", 36540.75);
    date(L"15 January 2000", 36540);
    date(L"Jan 15, 2000", 36540);
    date(L"Saturday, January 15, 2000", 36540);
    date(L"15/1/2000", 36540);
    date(L"2000-01-15", 36540);
    date(L"1/15/00", 36540);
    date(L"6:00 PM", 0.75);
    date(L"12:00 AM", 0);
    date(L"18:00:00", 0.75);
    date(L"February 2000", 36557);
    date(L"2/30/2000", -1);
    date(L"nonsense", -1);
    date(L"", -1);
    datetext(36540, 0, "1/15/2000");
    datetext(36540.75, 0, "1/15/2000 6:00:00 PM");
    datetext(0.75, 0, "6:00:00 PM");
    datetext(36540.75, VAR_DATEVALUEONLY, "1/15/2000");
    datetext(36540.75, VAR_TIMEVALUEONLY, "6:00:00 PM");

    /* Numbers as text, and back. */
    h = VarBstrFromR8(0.1 + 0.2, 0, 0, &s);
    text("0.1+0.2", h, s, "0.3");
    h = VarBstrFromR8(1e15, 0, 0, &s);
    text("1e15", h, s, "1E+15");
    h = VarBstrFromR4(0.1f, 0, 0, &s);
    text("R4", h, s, "0.1");
    v = vi(VT_BOOL, 0xffff);
    memset(&r, 0, sizeof r);
    show(got, sizeof got, VariantChangeType(&r, &v, 0, VT_BSTR), &r);
    checks++;
    if (strcmp(got, "-1/8"))
        fail("a Boolean as text", got);
    VariantClear(&r);
    v = vs(L"$1,234.50");
    show(got, sizeof got, VariantChangeType(&r, &v, 0, VT_CY), &r);
    checks++;
    if (strcmp(got, "1234.5/6"))
        fail("money", got);
    VariantClear(&v);
    v = vs(L"&H1F");
    show(got, sizeof got, VariantChangeType(&r, &v, 0, VT_I4), &r);
    checks++;
    if (strcmp(got, "31/3"))
        fail("hex", got);
    VariantClear(&v);
    v = vs(L"infinity");
    checks++;
    if (VariantChangeType(&r, &v, 0, VT_R8) != DISP_E_TYPEMISMATCH)
        fail("infinity", "a number");
    VariantClear(&v);
}

/* A record type made with CreateTypeLib2: { long n; BSTR s; }. */
typedef struct { LONG n; BSTR s; } PAIR;

static void ok(const char *what, int good, long got)
{
    char b[40];
    checks++;
    if (!good) {
        snprintf(b, sizeof b, "%lx", got);
        fail(what, b);
    }
}

static void records(void)
{
    ICreateTypeLib2 *ctl = NULL;
    ICreateTypeInfo *cti = NULL;
    ITypeInfo *ti = NULL;
    IRecordInfo *ri = NULL, *rj = NULL;
    static const GUID g = { 0x12345678, 1, 2, { 1, 2, 3, 4, 5, 6, 7, 8 } };
    VARDESC vd1;
    SAFEARRAYBOUND b = { 3, 0 };
    SAFEARRAY *a, *c = NULL;
    PAIR p, *q;
    VARIANT v, w;
    ULONG size = 0, n = 0;
    LONG i = 1;
    HRESULT h;
    VARTYPE vt = 0;

    h = CreateTypeLib2(SYS_WIN32, L"C:\\VAR32.TLB", &ctl);
    ok("CreateTypeLib2", h == S_OK, h);
    if (h != S_OK)
        return;
    h = ICreateTypeLib2_CreateTypeInfo(ctl, (LPOLESTR)L"Pair", TKIND_RECORD, &cti);
    ok("CreateTypeInfo", h == S_OK, h);
    if (h != S_OK)
        return;
    ICreateTypeInfo_SetGuid(cti, &g);
    memset(&vd1, 0, sizeof vd1);
    vd1.memid = MEMBERID_NIL;
    vd1.varkind = VAR_PERINSTANCE;
    vd1.elemdescVar.tdesc.vt = VT_I4;
    h = ICreateTypeInfo_AddVarDesc(cti, 0, &vd1);
    ok("AddVarDesc", h == S_OK, h);
    ICreateTypeInfo_SetVarName(cti, 0, (LPOLESTR)L"n");
    vd1.oInst = 4;
    vd1.elemdescVar.tdesc.vt = VT_BSTR;
    ICreateTypeInfo_AddVarDesc(cti, 1, &vd1);
    ICreateTypeInfo_SetVarName(cti, 1, (LPOLESTR)L"s");
    ICreateTypeInfo_LayOut(cti);
    h = ICreateTypeInfo_QueryInterface(cti, &IID_ITypeInfo, (void **)&ti);
    ok("ITypeInfo", h == S_OK, h);
    if (h != S_OK)
        return;
    h = GetRecordInfoFromTypeInfo(ti, &ri);
    ok("GetRecordInfoFromTypeInfo", h == S_OK, h);
    if (h != S_OK)
        return;
    IRecordInfo_GetSize(ri, &size);
    ok("GetSize", size == sizeof(PAIR), size);
    IRecordInfo_GetFieldNames(ri, &n, NULL);
    ok("GetFieldNames", n == 2, n);

    p.n = 7;
    p.s = SysAllocString(L"seven");
    memset(&v, 0, sizeof v);
    memset(&w, 0, sizeof w);
    h = IRecordInfo_GetField(ri, &p, L"S", &v);
    ok("GetField", h == S_OK && v.vt == VT_BSTR && !wcscmp(v.bstrVal, L"seven") && v.bstrVal != p.s, h);
    VariantClear(&v);
    v = vi(VT_I2, 8);
    h = IRecordInfo_PutField(ri, 0, &p, L"n", &v);
    ok("PutField", h == S_OK && p.n == 8, h);

    v.vt = VT_RECORD;
    v.pvRecord = &p;
    v.pRecInfo = ri;
    h = VariantCopy(&w, &v);
    q = w.pvRecord;
    ok("a record's copy", h == S_OK && w.vt == VT_RECORD && q != &p && q->n == 8 && q->s != p.s && !wcscmp(q->s, L"seven"), h);
    VariantClear(&w);

    a = SafeArrayCreateEx(VT_RECORD, 1, &b, ri);
    ok("SafeArrayCreateEx", a && SafeArrayGetElemsize(a) == sizeof(PAIR), 0);
    if (a) {
        PAIR e = { 0, NULL };
        ok("PutElement", (h = SafeArrayPutElement(a, &i, &p)) == S_OK, h);
        ok("GetElement", (h = SafeArrayGetElement(a, &i, &e)) == S_OK && e.n == 8 && e.s && e.s != p.s, h);
        SysFreeString(e.s);
        ok("GetVartype", (h = SafeArrayGetVartype(a, &vt)) == S_OK && vt == VT_RECORD, vt);
        ok("GetRecordInfo", (h = SafeArrayGetRecordInfo(a, &rj)) == S_OK && rj == ri, h);
        if (rj)
            IRecordInfo_Release(rj);
        ok("SafeArrayCopy", (h = SafeArrayCopy(a, &c)) == S_OK && !wcscmp(((PAIR *)c->pvData)[1].s, L"seven"), h);
        ok("Destroy", (h = SafeArrayDestroy(c)) == S_OK, h);
        ok("Destroy 2", (h = SafeArrayDestroy(a)) == S_OK, h);
    }
    a = SafeArrayCreate(VT_BSTR, 1, &b);
    SafeArrayPutElement(a, &i, p.s);
    c = SafeArrayCreate(VT_BSTR, 1, &b);
    ok("SafeArrayCopyData", (h = SafeArrayCopyData(a, c)) == S_OK && !wcscmp(((BSTR *)c->pvData)[1], L"seven"), h);
    SafeArrayDestroy(a);
    SafeArrayDestroy(c);
    SysFreeString(p.s);
    IRecordInfo_Release(ri);
}

/* ITypeComp of the library and of a type (typecomp.rs). */
static void bindings(void)
{
    static const IID stdole = { 0x00020430, 0, 0, { 0xc0, 0, 0, 0, 0, 0, 0, 0x46 } };
    ITypeLib *tl = NULL;
    ITypeComp *tc = NULL, *tc2 = NULL;
    ITypeInfo *ti = NULL;
    DESCKIND k;
    BINDPTR p;
    HRESULT h = LoadRegTypeLib(&stdole, 2, 0, 0, &tl);
    ok("LoadRegTypeLib stdole2", h == S_OK && tl, h);
    if (h != S_OK)
        return;
    h = ITypeLib_GetTypeComp(tl, &tc);
    ok("ITypeLib::GetTypeComp", h == S_OK && tc, h);
    if (h != S_OK)
        return;
    h = ITypeComp_Bind(tc, L"checked", 0, 0, &ti, &k, &p);
    ok("an enumeration's constant", h == S_OK && k == DESCKIND_VARDESC && ti && p.lpvardesc->varkind == VAR_CONST && V_I4(p.lpvardesc->lpvarValue) == 1, h);
    h = ITypeComp_Bind(tc, L"OLE_TRISTATE", 0, 0, &ti, &k, &p);
    ok("an enumeration's name", h == S_OK && k == DESCKIND_TYPECOMP && p.lptcomp, h);
    h = ITypeComp_Bind(tc, L"IUnknown", 0, 0, &ti, &k, &p);
    ok("an interface's name", h == S_OK && k == DESCKIND_NONE, h);
    h = ITypeComp_BindType(tc, L"IFont", 0, &ti, &tc2);
    ok("BindType", h == S_OK && ti, h);
    if (h != S_OK || !ti)
        return;
    h = ITypeInfo_GetTypeComp(ti, &tc2);
    ok("ITypeInfo::GetTypeComp", h == S_OK && tc2, h);
    h = ITypeComp_Bind(tc2, L"Bold", 0, DISPATCH_PROPERTYPUT, &ti, &k, &p);
    ok("a property's put", h == S_OK && k == DESCKIND_FUNCDESC && p.lpfuncdesc->invkind == INVOKE_PROPERTYPUT, h);
    h = ITypeComp_Bind(tc2, L"Bold", 0, DISPATCH_METHOD, &ti, &k, &p);
    ok("not a method", h == TYPE_E_TYPEMISMATCH && k == DESCKIND_NONE, h);
    h = ITypeComp_Bind(tc2, L"AddRef", 0, 0, &ti, &k, &p);
    ok("an inherited function", h == S_OK && k == DESCKIND_FUNCDESC, h);
}

/* Strings with a NUL inside, and VARIANTs of no type. */
static void odd(void)
{
    VARIANT s = vi(VT_BSTR, 0), d = vi(VT_EMPTY, 0);
    HRESULT h;
    s.bstrVal = SysAllocStringLen(L"42\0x=?", 6);
    h = VariantChangeTypeEx(&d, &s, 0x409, 0, VT_R8);
    ok("a number ends at a NUL", h == S_OK && V_R8(&d) == 42.0, h);
    h = VariantChangeType(&d, &s, 0, VT_BSTR);
    ok("a copy doesn't", h == S_OK && SysStringLen(V_BSTR(&d)) == 6, h);
    VariantClear(&d);
    VariantClear(&s);
    V_VT(&d) = 0x3456; /* VT_ARRAY of nothing */
    V_I4(&d) = 8;
    ok("VariantClear of no type", (h = VariantClear(&d)) == DISP_E_BADVARTYPE, h);
    /* The whole pointer is written, whatever was there. */
    {
        BSTR t;
        memset(&t, 0xff, sizeof t);
        h = VarBstrFromI8(-42, 0, 0, &t);
        text("VarBstrFromI8", h, t, "-42");
        memset(&t, 0xff, sizeof t);
        h = VarBstrFromUI8(43, 0, 0, &t);
        text("VarBstrFromUI8", h, t, "43");
    }
    s = vi(VT_I4, 7);
    ok("VariantChangeType onto no type", (h = VariantChangeType(&d, &s, 0, VT_R8)) == DISP_E_BADVARTYPE, h);
}

int main(void)
{
    char b[80];
    CoInitialize(NULL);
    odd();
    arithmetic();
    formats();
    dates();
    records();
    bindings();
    snprintf(b, sizeof b, "var32 done: %d failure(s) in %d checks", failures, checks);
    say(b);
    return failures != 0;
}
