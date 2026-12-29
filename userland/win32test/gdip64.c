/* GDIP32 and GDIP64: tests of GDIPLUS (W32GDIP) and WINDOWSCODECS
 * (W32WIC), from one source for both widths (docs/WIN64.md): what goes
 * through floating-point arguments, structures with pointers in them,
 * callbacks and COM interfaces. Pictures are checked by their pixels.
 * Each failed check prints a line, then "gdip done: N failure(s) in M
 * checks". Built with MinGW-w64 (build.sh).
 */
#define COBJMACROS
#include <initguid.h>
#include <windows.h>
#include <ole2.h>
#include <wincodec.h>
#include <gdiplus.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

static int failures, checks;

static void say(const char *f, ...)
{
    char b[400];
    va_list a;
    va_start(a, f);
    vsnprintf(b, sizeof b, f, a);
    va_end(a);
    printf("%s\n", b);
    OutputDebugStringA(b);
}

/* A check with a value to show when it fails. */
static int check(const char *what, int ok, double got)
{
    checks++;
    if (!ok) {
        failures++;
        say("gdip: FAILED %s: got %g (%#x)", what, got, (unsigned)(long long)got);
    }
    return ok;
}
#define OK(call) do { unsigned s_ = (call); check(#call, s_ == 0, s_); } while (0)
#define EQ(what, got, want) do { double g_ = (double)(got); check(what, g_ == (double)(want), g_); } while (0)
#define TRUE_(what, c) check(what, (c) != 0, 0)

static int near_(double a, double b) { return a - b < 0.01 && b - a < 0.01; }
#define CLOSE(what, got, want) do { double g_ = (got); check(what, near_(g_, want), g_); } while (0)

#define RED 0xffff0000u
#define GREEN 0xff00ff00u
#define BLUE 0xff0000ffu
#define WHITE 0xffffffffu
#define BLACK 0xff000000u
#define F32 PixelFormat32bppARGB

static ARGB at(void *bmp, int x, int y)
{
    ARGB c = 0x12345678;
    GdipBitmapGetPixel((GpBitmap *)bmp, x, y, &c);
    return c;
}
static void pixel(const char *what, void *bmp, int x, int y, ARGB want)
{
    ARGB c = at(bmp, x, y);
    checks++;
    if (c != want) {
        failures++;
        say("gdip: FAILED %s: pixel %d,%d is %08x, not %08x", what, x, y, (unsigned)c, (unsigned)want);
    }
}

/* A white picture and what draws on it. */
static GpBitmap *canvas(int w, int h, GpGraphics **g)
{
    GpBitmap *b = NULL;
    *g = NULL;
    OK(GdipCreateBitmapFromScan0(w, h, 0, F32, NULL, &b));
    OK(GdipGetImageGraphicsContext((GpImage *)b, g));
    OK(GdipGraphicsClear(*g, WHITE));
    return b;
}

static void test_shapes(void)
{
    static ARGB mem[64 * 64];
    GpBitmap *b = NULL;
    GpGraphics *g = NULL;
    GpSolidFill *red, *green;
    GpPen *pen = NULL;
    GpPath *path = NULL;
    GpRegion *rgn = NULL;
    struct { INT Count; GpPointF *Points; BYTE *Types; } pd; /* PathData */
    GpPointF tri[3] = {{40, 40}, {60, 40}, {40, 60}}, pts[16];
    BYTE types[16];
    REAL v = 0, dash[2] = {2.5f, 1.5f}, got[2] = {0, 0};
    GpRectF rf;
    BOOL in = 9;
    INT n = 0;
    ARGB c = 0;

    OK(GdipCreateBitmapFromScan0(64, 64, 64 * 4, F32, (BYTE *)mem, &b));
    OK(GdipGetImageGraphicsContext((GpImage *)b, &g));
    OK(GdipGraphicsClear(g, WHITE));
    OK(GdipCreateSolidFill(RED, &red));
    OK(GdipCreateSolidFill(GREEN, &green));
    OK(GdipGetSolidFillColor(red, &c));
    EQ("solid fill's color", c, RED);

    OK(GdipFillRectangle(g, (GpBrush *)red, 4.0f, 6.0f, 20.0f, 10.0f));
    pixel("rectangle", b, 14, 11, RED);
    pixel("rectangle, left of it", b, 1, 11, WHITE);
    pixel("rectangle, right of it", b, 27, 11, WHITE);
    pixel("rectangle, under it", b, 14, 19, WHITE);
    TRUE_("the program's own pixels", mem[11 * 64 + 14] == RED);

    OK(GdipFillEllipse(g, (GpBrush *)green, 34.0f, 4.0f, 24.0f, 16.0f));
    pixel("ellipse", b, 46, 12, GREEN);
    pixel("ellipse, its corner", b, 35, 5, WHITE);
    pixel("ellipse, right of it", b, 61, 12, WHITE);

    OK(GdipCreatePen1(BLUE, 5.0f, UnitPixel, &pen));
    OK(GdipGetPenWidth(pen, &v));
    CLOSE("pen's width", v, 5);
    OK(GdipSetPenWidth(pen, 3.0f));
    OK(GdipGetPenWidth(pen, &v));
    CLOSE("pen's new width", v, 3);
    OK(GdipDrawLine(g, pen, 4.0f, 30.5f, 34.0f, 30.5f));
    pixel("line", b, 20, 30, BLUE);
    pixel("line, over it", b, 20, 26, WHITE);
    pixel("line, under it", b, 20, 35, WHITE);
    pixel("line, after its end", b, 38, 30, WHITE);
    OK(GdipSetPenDashArray(pen, dash, 2));
    OK(GdipGetPenDashArray(pen, got, 2));
    CLOSE("dash array", got[1], 1.5);
    OK(GdipSetPenDashStyle(pen, DashStyleSolid));

    OK(GdipCreatePath(FillModeAlternate, &path));
    OK(GdipAddPathLine2(path, tri, 3));
    OK(GdipClosePathFigure(path));
    OK(GdipFillPath(g, (GpBrush *)red, path));
    pixel("path", b, 44, 44, RED);
    pixel("path, beside its long side", b, 57, 57, WHITE);
    OK(GdipIsVisiblePathPoint(path, 45.0f, 45.0f, NULL, &in));
    EQ("point in path", in, 1);
    OK(GdipIsVisiblePathPoint(path, 58.0f, 58.0f, NULL, &in));
    EQ("point out of path", in, 0);
    memset(&pd, 0, sizeof pd);
    pd.Count = 3;
    pd.Points = pts;
    pd.Types = types;
    OK(GdipGetPathData(path, (void *)&pd));
    EQ("path data's count", pd.Count, 3);
    CLOSE("path data's point", pts[1].X, 60);
    EQ("path data's type", types[1] & 7, 1);
    OK(GdipResetPath(path));
    /* Eight fractions after a pointer. */
    OK(GdipAddPathBezier(path, 1.0f, 2.0f, 3.0f, 4.0f, 5.0f, 6.0f, 7.0f, 8.0f));
    OK(GdipGetPointCount(path, &n));
    EQ("bezier's points", n, 4);
    OK(GdipGetPathPoints(path, pts, 4));
    CLOSE("bezier's third point", pts[2].X, 5);
    CLOSE("bezier's last point", pts[3].Y, 8);
    OK(GdipResetPath(path));
    OK(GdipAddPathArc(path, 10.0f, 10.0f, 20.0f, 20.0f, 0.0f, 90.0f));
    OK(GdipGetPathLastPoint(path, pts));
    CLOSE("arc's end x", pts[0].X, 20);
    CLOSE("arc's end y", pts[0].Y, 30);
    OK(GdipDeletePath(path));

    memset(&rf, 0, sizeof rf);
    OK(GdipCreateRegion(&rgn));
    OK(GdipSetEmpty(rgn));
    rf.X = 5; rf.Y = 6; rf.Width = 7; rf.Height = 8;
    OK(GdipCombineRegionRect(rgn, &rf, CombineModeUnion));
    OK(GdipTranslateRegion(rgn, 10.0f, 20.0f));
    OK(GdipGetRegionBounds(rgn, g, &rf));
    CLOSE("region's x", rf.X, 15);
    CLOSE("region's y", rf.Y, 26);
    OK(GdipIsVisibleRegionPoint(rgn, 16.0f, 27.0f, g, &in));
    EQ("point in region", in, 1);
    {
        HRGN h = (HRGN)(LONG_PTR)-1;
        RECT r = {0, 0, 0, 0};
        OK(GdipGetRegionHRgn(rgn, g, &h));
        TRUE_("GDI region", GetRgnBox(h, &r) == SIMPLEREGION && r.left == 15 && r.bottom == 34);
        DeleteObject(h);
    }
    OK(GdipDeleteRegion(rgn));

    OK(GdipSetClipRect(g, 0.0f, 0.0f, 10.0f, 64.0f, CombineModeReplace));
    OK(GdipFillRectangle(g, (GpBrush *)green, 4.0f, 40.0f, 20.0f, 10.0f));
    pixel("inside the clip", b, 7, 45, GREEN);
    pixel("outside the clip", b, 15, 45, WHITE);
    OK(GdipResetClip(g));

    OK(GdipDeletePen(pen));
    OK(GdipDeleteBrush((GpBrush *)red));
    OK(GdipDeleteBrush((GpBrush *)green));
    OK(GdipDeleteGraphics(g));
    OK(GdipDisposeImage((GpImage *)b));
}

static void test_transforms(void)
{
    GpGraphics *g;
    GpBitmap *b = canvas(80, 80, &g);
    GpSolidFill *red = NULL;
    GpMatrix *m = NULL;
    GpLineGradient *lin = NULL;
    REAL e[6];
    GpPointF p[2] = {{0, 0}, {80, 0}}, q = {3, 5};
    GraphicsState st = 0;
    WrapMode wm = WrapModeClamp;
    ARGB l, r;
    int i;

    OK(GdipCreateSolidFill(RED, &red));
    OK(GdipSaveGraphics(g, &st));
    OK(GdipTranslateWorldTransform(g, 20.0f, 30.0f, MatrixOrderPrepend));
    OK(GdipScaleWorldTransform(g, 2.0f, 3.0f, MatrixOrderPrepend));
    OK(GdipCreateMatrix(&m));
    OK(GdipGetWorldTransform(g, m));
    OK(GdipGetMatrixElements(m, e));
    CLOSE("world's m11", e[0], 2);
    CLOSE("world's m22", e[3], 3);
    CLOSE("world's dx", e[4], 20);
    CLOSE("world's dy", e[5], 30);
    OK(GdipDeleteMatrix(m));
    OK(GdipFillRectangle(g, (GpBrush *)red, 0.0f, 0.0f, 10.0f, 5.0f));
    pixel("scaled rectangle", b, 36, 41, RED);
    pixel("scaled rectangle, before it", b, 17, 35, WHITE);
    pixel("scaled rectangle, after it", b, 43, 35, WHITE);
    pixel("scaled rectangle, under it", b, 30, 48, WHITE);
    OK(GdipRestoreGraphics(g, st));

    OK(GdipCreateMatrix2(1.0f, 2.0f, 3.0f, 4.0f, 5.0f, 6.0f, &m));
    OK(GdipGetMatrixElements(m, e));
    for (i = 0; i < 6; i++)
        CLOSE("matrix of six fractions", e[i], i + 1);
    OK(GdipTransformMatrixPoints(m, &q, 1));
    CLOSE("transformed x", q.X, 3 * 1 + 5 * 3 + 5);
    CLOSE("transformed y", q.Y, 3 * 2 + 5 * 4 + 6);
    OK(GdipDeleteMatrix(m));

    OK(GdipResetWorldTransform(g));
    OK(GdipRotateWorldTransform(g, 90.0f, MatrixOrderPrepend));
    q.X = 10; q.Y = 0;
    OK(GdipTransformPoints(g, CoordinateSpaceDevice, CoordinateSpaceWorld, &q, 1));
    CLOSE("rotated x", q.X, 0);
    CLOSE("rotated y", q.Y, 10);
    OK(GdipResetWorldTransform(g));

    OK(GdipCreateLineBrush(&p[0], &p[1], BLACK, WHITE, WrapModeTile, &lin));
    OK(GdipGetLineWrapMode(lin, &wm));
    EQ("gradient's wrap mode", wm, WrapModeTile);
    OK(GdipFillRectangleI(g, (GpBrush *)lin, 0, 0, 80, 20));
    l = at(b, 10, 10) & 255;
    r = at(b, 70, 10) & 255;
    TRUE_("gradient, dark to light", l < 60 && r > 195);
    OK(GdipDeleteBrush((GpBrush *)lin));

    OK(GdipDeleteBrush((GpBrush *)red));
    OK(GdipDeleteGraphics(g));
    OK(GdipDisposeImage((GpImage *)b));
}

static void test_text(void)
{
    GpGraphics *g;
    GpBitmap *b = canvas(200, 60, &g);
    GpFontCollection *all = NULL;
    GpFontFamily *fam = NULL, *list[4];
    GpFont *font = NULL;
    GpSolidFill *black = NULL;
    GpStringFormat *fmt = NULL;
    GpRectF r = {5, 5, 0, 0}, one, two;
    WCHAR name[LF_FACESIZE] = L"";
    LOGFONTW lf;
    REAL size = 0;
    INT n = 0, fitted = 0, lines = 0, dark = 0, x, y;

    OK(GdipNewInstalledFontCollection(&all));
    OK(GdipGetFontCollectionFamilyCount(all, &n));
    TRUE_("there are font families", n > 0);
    OK(GdipGetFontCollectionFamilyList(all, n < 4 ? n : 4, list, &x));
    for (y = 0; y < x; y++)
        OK(GdipGetFamilyName(list[y], name, 0));
    TRUE_("a family's name", name[0] != 0);
    OK(GdipGetGenericFontFamilySansSerif(&fam));
    OK(GdipCreateFont(fam, 20.0f, FontStyleRegular, UnitPixel, &font));
    OK(GdipGetFontSize(font, &size));
    CLOSE("font's size", size, 20);
    memset(&lf, 0, sizeof lf);
    OK(GdipGetLogFontW(font, g, &lf));
    EQ("LOGFONT's height", lf.lfHeight, -20);
    TRUE_("LOGFONT's face", lf.lfFaceName[0] != 0);

    OK(GdipCreateStringFormat(0, 0, &fmt));
    OK(GdipMeasureString(g, L"HHHH", -1, font, &r, fmt, &one, &fitted, &lines));
    EQ("characters measured", fitted, 4);
    EQ("lines measured", lines, 1);
    OK(GdipMeasureString(g, L"HHHHHHHH", 8, font, &r, fmt, &two, NULL, NULL));
    if (!check("a string's width", one.Width > 30 && one.Width < 100, one.Width)
        || !check("a string's height", one.Height > 15 && one.Height < 40, one.Height)
        || !check("twice the characters", two.Width > one.Width * 1.6 && two.Width < one.Width * 2.1, two.Width))
        ;
    OK(GdipCreateSolidFill(BLACK, &black));
    OK(GdipDrawString(g, L"HHHH", -1, font, &r, fmt, (GpBrush *)black));
    for (y = 0; y < 60; y++)
        for (x = 0; x < 200; x++)
            if ((at(b, x, y) & 255) < 100) {
                dark++;
                if (x < 5 || y < 5 || x > 5 + one.Width || y > 5 + one.Height)
                    dark -= 100000;
            }
    check("pixels of the string, where it was measured", dark > 100, dark);

    OK(GdipDeleteStringFormat(fmt));
    OK(GdipDeleteBrush((GpBrush *)black));
    OK(GdipDeleteFont(font));
    OK(GdipDeleteFontFamily(fam));
    OK(GdipDeleteGraphics(g));
    OK(GdipDisposeImage((GpImage *)b));
}

/* The codec for a MIME type, from the list. */
static int codec(const WCHAR *mime, CLSID *id, int encoders)
{
    UINT n = 0, size = 0, i;
    ImageCodecInfo *c;
    int found = 0;
    if (encoders)
        OK(GdipGetImageEncodersSize(&n, &size));
    else
        OK(GdipGetImageDecodersSize(&n, &size));
    check("codecs' list's size", n > 2 && size > n * sizeof *c, size);
    c = calloc(1, size);
    if (encoders)
        OK(GdipGetImageEncoders(n, size, c));
    else
        OK(GdipGetImageDecoders(n, size, c));
    for (i = 0; i < n; i++) {
        const BYTE *e = (BYTE *)c + size;
        TRUE_("a codec's pointers", (BYTE *)c[i].MimeType > (BYTE *)c && (BYTE *)c[i].MimeType < e
              && c[i].SigPattern > (BYTE *)c && c[i].SigPattern < e && c[i].SigMask < e
              && (BYTE *)c[i].CodecName < e && (BYTE *)c[i].FilenameExtension < e);
        if (!wcscmp(c[i].MimeType, mime)) {
            *id = c[i].Clsid;
            found = 1;
            TRUE_("a codec's flags", c[i].Flags & (encoders ? 1 : 2));
            EQ("a codec's mask", c[i].SigMask[0], 255);
            if (!wcscmp(mime, L"image/png")) {
                TRUE_("PNG's signature", c[i].SigSize >= 4 && !memcmp(c[i].SigPattern, "\x89PNG", 4));
                TRUE_("PNG's extension", !wcscmp(c[i].FilenameExtension, L"*.PNG"));
            }
        }
    }
    free(c);
    TRUE_("the codec is in the list", found);
    return found;
}

static void rewind_(IStream *s)
{
    LARGE_INTEGER z;
    z.QuadPart = 0;
    EQ("Seek", IStream_Seek(s, z, STREAM_SEEK_SET, NULL), S_OK);
}

static ULONGLONG length(IStream *s)
{
    STATSTG st;
    memset(&st, 0, sizeof st);
    EQ("Stat", IStream_Stat(s, &st, STATFLAG_NONAME), S_OK);
    return st.cbSize.QuadPart;
}

/* 40 x 30: red, with a clear corner and a blue pixel. */
static GpBitmap *sample(void)
{
    GpGraphics *g;
    GpBitmap *b = canvas(40, 30, &g);
    OK(GdipGraphicsClear(g, RED));
    OK(GdipDeleteGraphics(g));
    OK(GdipBitmapSetPixel(b, 0, 0, 0));
    OK(GdipBitmapSetPixel(b, 39, 29, BLUE));
    return b;
}

static IStream *png_stream(void)
{
    IStream *s = NULL;
    CLSID id;
    GpBitmap *b = sample();
    EQ("CreateStreamOnHGlobal", CreateStreamOnHGlobal(NULL, TRUE, &s), S_OK);
    if (codec(L"image/png", &id, 1))
        OK(GdipSaveImageToStream((GpImage *)b, s, &id, NULL));
    OK(GdipDisposeImage((GpImage *)b));
    rewind_(s);
    return s;
}

static ULONGLONG jpeg_length(GpBitmap *b, const CLSID *id, ULONG quality)
{
    static const GUID q = {0x1d5be4b5, 0xfa4a, 0x452d, {0x9c, 0xdd, 0x5d, 0xb3, 0x51, 0x05, 0xe7, 0xeb}};
    EncoderParameters p;
    IStream *s = NULL;
    ULONGLONG n;
    CreateStreamOnHGlobal(NULL, TRUE, &s);
    p.Count = 1;
    p.Parameter[0].Guid = q;
    p.Parameter[0].NumberOfValues = 1;
    p.Parameter[0].Type = 4; /* EncoderParameterValueTypeLong */
    p.Parameter[0].Value = &quality;
    OK(GdipSaveImageToStream((GpImage *)b, s, id, &p));
    n = length(s);
    IStream_Release(s);
    return n;
}

static void test_files(void)
{
    IStream *s = png_stream();
    GpImage *i = NULL;
    GpGraphics *g;
    GpBitmap *b;
    GpPen *pen = NULL;
    CLSID id;
    GUID raw;
    UINT w = 0, h = 0, n = 0, size = 0;
    REAL dx = 0, dy = 0;
    PixelFormat pf = 0;
    static const GUID png = {0xb96b3caf, 0x0728, 0x11d3, {0x9d, 0x7b, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e}};

    OK(GdipLoadImageFromStream(s, &i));
    IStream_Release(s);
    OK(GdipGetImageWidth(i, &w));
    OK(GdipGetImageHeight(i, &h));
    EQ("PNG's width", w, 40);
    EQ("PNG's height", h, 30);
    OK(GdipGetImageDimension(i, &dx, &dy));
    CLOSE("PNG's height as a fraction", dy, 30);
    OK(GdipGetImageRawFormat(i, &raw));
    TRUE_("PNG's raw format", !memcmp(&raw, &png, sizeof raw));
    OK(GdipGetImagePixelFormat(i, &pf));
    EQ("PNG's pixel format", pf, F32);
    pixel("PNG", i, 20, 15, RED);
    pixel("PNG's clear pixel", i, 0, 0, 0);
    pixel("PNG's last pixel", i, 39, 29, BLUE);

    /* A property: the value is a pointer. */
    {
        PropertyItem item, *back, *two;
        UINT count = 0;
        item.id = 0x010e; /* PropertyTagImageDescription */
        item.length = 6;
        item.type = 2;
        item.value = (void *)"hello";
        OK(GdipSetPropertyItem(i, &item));
        item.id = 0x9999;
        item.length = 4;
        item.type = 7;
        item.value = (void *)"wxyz";
        OK(GdipSetPropertyItem(i, &item));
        OK(GdipGetPropertyItemSize(i, 0x010e, &size));
        EQ("property's size", size, sizeof item + 6);
        back = calloc(1, size + 16);
        OK(GdipGetPropertyItem(i, 0x010e, size, back));
        TRUE_("property", back->id == 0x010e && back->length == 6 && back->type == 2);
        TRUE_("property's value", (void *)(back + 1) == back->value && !strcmp(back->value, "hello"));
        free(back);
        OK(GdipGetPropertySize(i, &size, &count));
        two = calloc(1, size);
        OK(GdipGetAllPropertyItems(i, size, count, two));
        for (n = 0; n < count; n++)
            if (two[n].id == 0x9999)
                TRUE_("one of all properties", two[n].length == 4 && !memcmp(two[n].value, "wxyz", 4));
        free(two);
        OK(GdipRemovePropertyItem(i, 0x9999));
        EQ("a property that is not there", GdipGetPropertyItemSize(i, 0x9999, &size), PropertyNotFound);
    }
    OK(GdipDisposeImage(i));

    /* The quality, through EncoderParameters. */
    b = canvas(64, 64, &g);
    OK(GdipCreatePen1(RED, 1.0f, UnitPixel, &pen));
    for (n = 0; n < 64; n += 3)
        OK(GdipDrawLineI(g, pen, 0, n, 63, (n * 7) & 63));
    OK(GdipDeletePen(pen));
    OK(GdipDeleteGraphics(g));
    if (codec(L"image/jpeg", &id, 1)) {
        ULONGLONG lo = jpeg_length(b, &id, 5), hi = jpeg_length(b, &id, 95);
        check("JPEG's quality", lo > 100 && hi > lo * 3 / 2, (double)hi - (double)lo);
    }
    codec(L"image/gif", &id, 0);
    OK(GdipDisposeImage((GpImage *)b));
}

static void test_bits(void)
{
    GpBitmap *b = sample(), *c = NULL;
    BitmapData d;
    GpRect r = {2, 3, 10, 5};
    BYTE own[5 * 32], *p;
    HBITMAP hbm = NULL;
    HICON ico = NULL;
    BITMAP bm;

    memset(&d, 0, sizeof d);
    OK(GdipBitmapLockBits(b, NULL, ImageLockModeRead, F32, &d));
    EQ("locked width", d.Width, 40);
    EQ("locked height", d.Height, 30);
    EQ("locked stride", d.Stride, 160);
    TRUE_("locked pixels", d.Scan0 && ((ARGB *)d.Scan0)[41] == RED);
    OK(GdipBitmapUnlockBits(b, &d));

    OK(GdipBitmapLockBits(b, &r, ImageLockModeRead | ImageLockModeWrite, PixelFormat24bppRGB, &d));
    EQ("locked part's stride", d.Stride, 32);
    p = (BYTE *)d.Scan0;
    TRUE_("locked part", p && p[0] == 0 && p[2] == 255);
    if (p) {
        p[d.Stride + 3] = 255;
        p[d.Stride + 5] = 0;
    }
    OK(GdipBitmapUnlockBits(b, &d));
    pixel("written by UnlockBits", b, 3, 4, BLUE);
    pixel("beside it", b, 4, 4, RED);

    /* Into the program's memory. */
    memset(&d, 0, sizeof d);
    memset(own, 0x55, sizeof own);
    d.Width = 10;
    d.Height = 5;
    d.Stride = 32;
    d.PixelFormat = PixelFormat24bppRGB;
    d.Scan0 = own;
    OK(GdipBitmapLockBits(b, &r, ImageLockModeRead | ImageLockModeUserInputBuf, PixelFormat24bppRGB, &d));
    TRUE_("the program's buffer", d.Scan0 == own && own[2] == 255 && own[32 + 3] == 255 && own[30] == 0x55);
    OK(GdipBitmapUnlockBits(b, &d));

    OK(GdipCloneBitmapArea(2.0f, 3.0f, 10.0f, 5.0f, F32, b, &c));
    pixel("a part copied", c, 1, 1, BLUE);
    OK(GdipDisposeImage((GpImage *)c));

    OK(GdipCreateHBITMAPFromBitmap(b, &hbm, WHITE));
    memset(&bm, 0, sizeof bm);
    EQ("GetObject", GetObjectW(hbm, sizeof bm, &bm), sizeof bm);
    TRUE_("GDI bitmap", bm.bmWidth == 40 && bm.bmHeight == 30 && bm.bmBitsPixel == 32);
    OK(GdipCreateBitmapFromHBITMAP(hbm, NULL, &c));
    pixel("back from a GDI bitmap", c, 3, 4, BLUE);
    OK(GdipDisposeImage((GpImage *)c));
    DeleteObject(hbm);

    OK(GdipCreateHICONFromBitmap(b, &ico));
    {
        ICONINFO ii;
        memset(&ii, 0, sizeof ii);
        TRUE_("GetIconInfo", GetIconInfo(ico, &ii) && ii.fIcon && ii.hbmMask && ii.hbmColor);
        DeleteObject(ii.hbmMask);
        DeleteObject(ii.hbmColor);
    }
    OK(GdipCreateBitmapFromHICON(ico, &c));
    pixel("back from an icon", c, 20, 15, RED);
    OK(GdipDisposeImage((GpImage *)c));
    DestroyIcon(ico);
    OK(GdipDisposeImage((GpImage *)b));
}

static void test_draw_image(void)
{
    GpGraphics *g;
    GpBitmap *b = canvas(100, 80, &g), *s = sample();
    GpImageAttributes *a = NULL;
    HDC dc = NULL;
    HBRUSH br;
    RECT rc = {0, 60, 20, 80};
    /* Red becomes green. */
    static const ColorMatrix m = {{{0, 1, 0, 0, 0}, {0, 0, 0, 0, 0}, {0, 0, 1, 0, 0}, {0, 0, 0, 1, 0}, {0, 0, 0, 0, 1}}};

    OK(GdipCreateImageAttributes(&a));
    OK(GdipSetImageAttributesColorMatrix(a, ColorAdjustTypeDefault, TRUE, &m, NULL, ColorMatrixFlagsDefault));
    OK(GdipSetInterpolationMode(g, InterpolationModeNearestNeighbor));
    /* Fourteen arguments, eight of them fractions. */
    OK(GdipDrawImageRectRect(g, (GpImage *)s, 10.0f, 20.0f, 60.0f, 30.0f, 5.0f, 5.0f, 20.0f, 10.0f, UnitPixel, a, NULL, NULL));
    pixel("picture through a colour matrix", b, 40, 35, GREEN);
    pixel("picture, left of it", b, 7, 35, WHITE);
    pixel("picture, right of it", b, 73, 35, WHITE);
    pixel("picture, under it", b, 40, 53, WHITE);
    OK(GdipDrawImageI(g, (GpImage *)s, 55, 0));
    pixel("picture at a point", b, 75, 10, RED);
    OK(GdipDisposeImageAttributes(a));

    OK(GdipGetDC(g, &dc));
    TRUE_("a picture's DC", GetObjectType(dc) == OBJ_MEMDC);
    br = CreateSolidBrush(RGB(0, 0, 255));
    FillRect(dc, &rc, br);
    DeleteObject(br);
    OK(GdipReleaseDC(g, dc));
    pixel("drawn by GDI", b, 10, 70, BLUE);

    OK(GdipDeleteGraphics(g));
    OK(GdipDisposeImage((GpImage *)s));
    OK(GdipDisposeImage((GpImage *)b));
}

/* (MinGW's header has not got this one.) */
GpStatus WINGDIPAPI GdipEnumerateMetafileDestRect(GpGraphics *, const GpMetafile *, const GpRectF *, EnumerateMetafileProc, void *, const GpImageAttributes *);

static struct { int magic, records, header, plays; GpMetafile *mf; } seen;

static BOOL CALLBACK each_record(EmfPlusRecordType type, UINT flags, UINT size, const BYTE *data, void *user)
{
    if (user != &seen || seen.magic != 0x1234)
        return FALSE;
    seen.records++;
    if (type == 1) /* EMR_HEADER */
        seen.header = size >= 80 && data != NULL;
    if (GdipPlayMetafileRecord(seen.mf, type, flags, size, data) == 0)
        seen.plays++;
    return TRUE;
}

static void test_metafile(void)
{
    GpGraphics *g = NULL;
    GpBitmap *b;
    GpMetafile *mf = NULL;
    GpSolidFill *red = NULL;
    GpRectF frame = {0, 0, 50, 40};
    GpRectF to = {10, 10, 50, 40};
    MetafileHeader h;
    HENHMETAFILE emf = NULL;
    HDC dc = GetDC(NULL);

    OK(GdipRecordMetafile(dc, EmfTypeEmfOnly, &frame, MetafileFrameUnitPixel, L"rs2", &mf));
    ReleaseDC(NULL, dc);
    OK(GdipGetImageGraphicsContext((GpImage *)mf, &g));
    OK(GdipCreateSolidFill(RED, &red));
    OK(GdipFillRectangle(g, (GpBrush *)red, 0.0f, 0.0f, 50.0f, 40.0f));
    OK(GdipDeleteBrush((GpBrush *)red));
    OK(GdipDeleteGraphics(g));
    memset(&h, 0, sizeof h);
    OK(GdipGetMetafileHeaderFromMetafile(mf, &h));
    EQ("metafile's type", h.Type, MetafileTypeEmf);
    check("metafile's width", h.Width >= 48 && h.Width <= 52, h.Width);

    b = canvas(80, 60, &g);
    seen.magic = 0x1234;
    seen.mf = mf;
    OK(GdipEnumerateMetafileDestRect(g, mf, &to, (EnumerateMetafileProc)each_record, &seen, NULL));
    check("records given to the callback", seen.records >= 3, seen.records);
    TRUE_("the header among them", seen.header);
    EQ("records played", seen.plays, seen.records);
    pixel("the metafile drawn", b, 35, 30, RED);
    pixel("the metafile, beside it", b, 70, 30, WHITE);
    OK(GdipDeleteGraphics(g));
    OK(GdipDisposeImage((GpImage *)b));

    OK(GdipGetHemfFromMetafile(mf, &emf));
    EQ("GDI metafile", GetObjectType((HGDIOBJ)emf), OBJ_ENHMETAFILE);
    DeleteEnhMetaFile(emf);
    OK(GdipDisposeImage((GpImage *)mf));
}

/* ---- WINDOWSCODECS ---- */

#define HR(call) do { HRESULT h_ = (call); check(#call, h_ == S_OK, (unsigned)h_); } while (0)

static void test_wic(void)
{
    IWICImagingFactory *f = NULL;
    IWICBitmapDecoder *dec = NULL;
    IWICBitmapFrameDecode *fr = NULL;
    IWICFormatConverter *cv = NULL;
    IWICBitmap *bmp = NULL;
    IWICBitmapLock *lock = NULL;
    IWICBitmapScaler *sc = NULL;
    IWICBitmapEncoder *enc = NULL;
    IWICBitmapFrameEncode *fe = NULL;
    IWICBitmapSource *src = NULL;
    IWICStream *ws = NULL;
    IWICPalette *pal = NULL;
    IWICComponentInfo *ci = NULL;
    IWICBitmapDecoderInfo *di = NULL;
    IEnumUnknown *en = NULL;
    IUnknown *u = NULL;
    IPropertyBag2 *bag = NULL;
    IStream *s, *out = NULL;
    WICPixelFormatGUID pf;
    WICRect rc = {38, 28, 2, 2};
    UINT w = 0, h = 0, n = 0, got = 0;
    BYTE px[2 * 8], *p = NULL, all[40 * 30 * 4], *mem;
    double dx = 0, dy = 0;
    WICColor colors[2] = {RED, BLUE}, back[2] = {0, 0};
    ULONG k = 0;

    s = png_stream();
    HR(CoCreateInstance(&CLSID_WICImagingFactory, NULL, CLSCTX_INPROC_SERVER, &IID_IWICImagingFactory, (void **)&f));
    if (!f)
        return;
    HR(IWICImagingFactory_CreateDecoderFromStream(f, s, NULL, WICDecodeMetadataCacheOnDemand, &dec));
    if (!dec)
        return;
    HR(IWICBitmapDecoder_GetContainerFormat(dec, &pf));
    TRUE_("container format", IsEqualGUID(&pf, &GUID_ContainerFormatPng));
    HR(IWICBitmapDecoder_GetFrameCount(dec, &n));
    EQ("frames", n, 1);
    HR(IWICBitmapDecoder_GetFrame(dec, 0, &fr));
    EQ("a frame that is not there", (unsigned)IWICBitmapDecoder_GetFrame(dec, 5, (IWICBitmapFrameDecode **)&u), (unsigned)WINCODEC_ERR_FRAMEMISSING);
    TRUE_("its pointer", u == NULL);
    HR(IWICBitmapFrameDecode_GetSize(fr, &w, &h));
    EQ("frame's width", w, 40);
    EQ("frame's height", h, 30);
    HR(IWICBitmapFrameDecode_GetPixelFormat(fr, &pf));
    TRUE_("frame's format", IsEqualGUID(&pf, &GUID_WICPixelFormat32bppBGRA));
    HR(IWICBitmapFrameDecode_GetResolution(fr, &dx, &dy));
    check("frame's resolution", dx > 90 && dx < 100 && dy > 90 && dy < 100, dx);

    /* Converted (a fraction as the sixth argument), and copied. */
    HR(IWICImagingFactory_CreateFormatConverter(f, &cv));
    HR(IWICFormatConverter_Initialize(cv, (IWICBitmapSource *)fr, &GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, NULL, 0.0, WICBitmapPaletteTypeCustom));
    memset(px, 0x55, sizeof px);
    HR(IWICFormatConverter_CopyPixels(cv, &rc, 8, sizeof px, px));
    TRUE_("converted red", px[0] == 0 && px[1] == 0 && px[2] == 255);
    TRUE_("converted blue", px[8 + 3] == 255 && px[8 + 5] == 0);
    EQ("too small a buffer", (unsigned)IWICFormatConverter_CopyPixels(cv, &rc, 8, 5, px), (unsigned)WINCODEC_ERR_INSUFFICIENTBUFFER);

    HR(WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, (IWICBitmapSource *)fr, &src));
    HR(IWICBitmapSource_CopyPixels(src, NULL, 160, sizeof all, all));
    TRUE_("premultiplied", ((DWORD *)all)[0] == 0 && ((DWORD *)all)[1] == RED && ((DWORD *)all)[40 * 30 - 1] == BLUE);
    IWICBitmapSource_Release(src);

    HR(IWICImagingFactory_CreateBitmapScaler(f, &sc));
    HR(IWICBitmapScaler_Initialize(sc, (IWICBitmapSource *)fr, 20, 15, WICBitmapInterpolationModeNearestNeighbor));
    HR(IWICBitmapScaler_CopyPixels(sc, NULL, 80, 80 * 15, all));
    EQ("scaled", ((DWORD *)all)[7 * 20 + 10], RED);
    IWICBitmapScaler_Release(sc);

    /* A bitmap, its pixels changed where they are. */
    HR(IWICImagingFactory_CreateBitmapFromSource(f, (IWICBitmapSource *)fr, WICBitmapCacheOnLoad, &bmp));
    HR(IWICBitmap_SetResolution(bmp, 120.0, 150.0));
    HR(IWICBitmap_GetResolution(bmp, &dx, &dy));
    TRUE_("bitmap's resolution", dx == 120.0 && dy == 150.0);
    rc.X = 10; rc.Y = 4; rc.Width = 3; rc.Height = 2;
    HR(IWICBitmap_Lock(bmp, &rc, WICBitmapLockRead | WICBitmapLockWrite, &lock));
    HR(IWICBitmapLock_GetStride(lock, &w));
    HR(IWICBitmapLock_GetDataPointer(lock, &n, &p));
    EQ("lock's stride", w, 160);
    EQ("lock's size", n, 160 + 12);
    if (p)
        *(DWORD *)(p + 160 + 4) = GREEN;
    IWICBitmapLock_Release(lock);

    /* Encoded: PNG again, into an IStream. */
    HR(CreateStreamOnHGlobal(NULL, TRUE, &out));
    HR(IWICImagingFactory_CreateEncoder(f, &GUID_ContainerFormatPng, NULL, &enc));
    HR(IWICBitmapEncoder_Initialize(enc, out, WICBitmapEncoderNoCache));
    HR(IWICBitmapEncoder_CreateNewFrame(enc, &fe, &bag));
    HR(IWICBitmapFrameEncode_Initialize(fe, bag));
    HR(IWICBitmapFrameEncode_SetSize(fe, 40, 30));
    HR(IWICBitmapFrameEncode_SetResolution(fe, 96.0, 96.0));
    pf = GUID_WICPixelFormat32bppBGRA;
    HR(IWICBitmapFrameEncode_SetPixelFormat(fe, &pf));
    TRUE_("encoder's format", IsEqualGUID(&pf, &GUID_WICPixelFormat32bppBGRA));
    HR(IWICBitmapFrameEncode_WriteSource(fe, (IWICBitmapSource *)bmp, NULL));
    HR(IWICBitmapFrameEncode_Commit(fe));
    HR(IWICBitmapEncoder_Commit(enc));
    IWICBitmapFrameEncode_Release(fe);
    IWICBitmapEncoder_Release(enc);
    if (bag)
        IPropertyBag2_Release(bag);
    rewind_(out);
    {
        GpImage *i = NULL;
        OK(GdipLoadImageFromStream(out, &i));
        pixel("WIC's PNG", i, 11, 5, GREEN);
        pixel("WIC's PNG, beside it", i, 12, 5, RED);
        OK(GdipDisposeImage(i));
    }

    /* JPEG with its quality from the property bag. */
    {
        ULONGLONG len[2];
        int q;
        for (q = 0; q < 2; q++) {
            PROPBAG2 o;
            VARIANT v;
            IStream *j = NULL;
            HR(CreateStreamOnHGlobal(NULL, TRUE, &j));
            HR(IWICImagingFactory_CreateEncoder(f, &GUID_ContainerFormatJpeg, NULL, &enc));
            HR(IWICBitmapEncoder_Initialize(enc, j, WICBitmapEncoderNoCache));
            HR(IWICBitmapEncoder_CreateNewFrame(enc, &fe, &bag));
            memset(&o, 0, sizeof o);
            memset(&v, 0, sizeof v);
            o.pstrName = (LPOLESTR)L"ImageQuality";
            v.vt = VT_R4;
            v.fltVal = q ? 1.0f : 0.05f;
            HR(IPropertyBag2_Write(bag, 1, &o, &v));
            HR(IWICBitmapFrameEncode_Initialize(fe, bag));
            HR(IWICBitmapFrameEncode_SetSize(fe, 40, 30));
            pf = GUID_WICPixelFormat24bppBGR;
            HR(IWICBitmapFrameEncode_SetPixelFormat(fe, &pf));
            HR(IWICBitmapFrameEncode_WriteSource(fe, (IWICBitmapSource *)cv, NULL));
            HR(IWICBitmapFrameEncode_Commit(fe));
            HR(IWICBitmapEncoder_Commit(enc));
            IPropertyBag2_Release(bag);
            IWICBitmapFrameEncode_Release(fe);
            IWICBitmapEncoder_Release(enc);
            len[q] = length(j);
            IStream_Release(j);
        }
        check("WIC's JPEG quality", len[0] > 100 && len[1] > len[0], (double)len[1] - (double)len[0]);
    }

    /* A stream over memory, over the PNG just made. */
    {
        ULONGLONG len = length(out), pos = 0;
        LARGE_INTEGER z;
        mem = malloc((size_t)len);
        rewind_(out);
        IStream_Read(out, mem, (ULONG)len, &k);
        EQ("read back", k, len);
        HR(IWICImagingFactory_CreateStream(f, &ws));
        HR(IWICStream_InitializeFromMemory(ws, mem, (DWORD)len));
        z.QuadPart = -4;
        EQ("IWICStream::Seek", IWICStream_Seek(ws, z, STREAM_SEEK_END, (ULARGE_INTEGER *)&pos), S_OK);
        check("where it is", pos == len - 4, (double)pos);
        EQ("IWICStream's size", length((IStream *)ws), len);
        rewind_((IStream *)ws);
        IWICBitmapDecoder_Release(dec);
        dec = NULL;
        HR(IWICImagingFactory_CreateDecoderFromStream(f, (IStream *)ws, NULL, WICDecodeMetadataCacheOnDemand, &dec));
        IWICStream_Release(ws);
        free(mem);
    }

    /* A palette, component information, an enumeration. */
    HR(IWICImagingFactory_CreatePalette(f, &pal));
    HR(IWICPalette_InitializeCustom(pal, colors, 2));
    HR(IWICPalette_GetColors(pal, 2, back, &got));
    TRUE_("palette's colours", got == 2 && back[0] == RED && back[1] == BLUE);
    IWICPalette_Release(pal);

    HR(IWICImagingFactory_CreateComponentInfo(f, &CLSID_WICPngDecoder, &ci));
    HR(IWICComponentInfo_QueryInterface(ci, &IID_IWICBitmapDecoderInfo, (void **)&di));
    if (di) {
        WICBitmapPattern *pt;
        UINT size = 0;
        WCHAR mime[32] = L"";
        HR(IWICBitmapDecoderInfo_GetMimeTypes(di, 32, mime, &got));
        TRUE_("PNG's MIME type", !wcscmp(mime, L"image/png"));
        HR(IWICBitmapDecoderInfo_GetPatterns(di, 0, NULL, &n, &size));
        check("patterns' size", n == 1 && size >= sizeof *pt + 16, size);
        pt = calloc(1, size);
        HR(IWICBitmapDecoderInfo_GetPatterns(di, size, pt, &n, &size));
        TRUE_("PNG's pattern", pt->Length == 8 && pt->Pattern >= (BYTE *)(pt + 1) && pt->Mask + 8 <= (BYTE *)pt + size && !memcmp(pt->Pattern, "\x89PNG", 4) && pt->Mask[7] == 255);
        free(pt);
        IWICBitmapDecoderInfo_Release(di);
    }
    IWICComponentInfo_Release(ci);
    HR(IWICImagingFactory_CreateComponentEnumerator(f, WICDecoder, WICComponentEnumerateDefault, &en));
    n = 0;
    while (IEnumUnknown_Next(en, 1, &u, &k) == S_OK && k == 1) {
        WICComponentType t = 0;
        ci = NULL;
        IUnknown_QueryInterface(u, &IID_IWICComponentInfo, (void **)&ci);
        if (ci && IWICComponentInfo_GetComponentType(ci, &t) == S_OK && t == WICDecoder)
            n++;
        if (ci)
            IWICComponentInfo_Release(ci);
        IUnknown_Release(u);
    }
    check("decoders enumerated", n >= 5, n);
    IEnumUnknown_Release(en);

    /* The methods as functions. */
    {
        typedef HRESULT (WINAPI *SIZE_PROXY)(IWICBitmapSource *, UINT *, UINT *);
        SIZE_PROXY get = (SIZE_PROXY)(void *)GetProcAddress(GetModuleHandleA("windowscodecs.dll"), "IWICBitmapSource_GetSize_Proxy");
        w = h = 0;
        TRUE_("IWICBitmapSource_GetSize_Proxy", get && get((IWICBitmapSource *)bmp, &w, &h) == S_OK && w == 40 && h == 30);
    }

    IWICBitmap_Release(bmp);
    IWICFormatConverter_Release(cv);
    IWICBitmapFrameDecode_Release(fr);
    if (dec)
        IWICBitmapDecoder_Release(dec);
    IStream_Release(out);
    IStream_Release(s);
    IWICImagingFactory_Release(f);
}

int main(void)
{
    struct GdiplusStartupInput in;
    struct GdiplusStartupOutput out;
    ULONG_PTR token = 0, hook = 0;
    void *p;

    memset(&in, 0, sizeof in);
    memset(&out, 0, sizeof out);
    in.GdiplusVersion = 9;
    EQ("a version there is not", GdiplusStartup(&token, &in, NULL), UnsupportedGdiplusVersion);
    in.GdiplusVersion = 1;
    in.SuppressBackgroundThread = TRUE;
    OK(GdiplusStartup(&token, &in, &out));
    TRUE_("token", token != 0);
    if (TRUE_("hooks", out.NotificationHook && out.NotificationUnhook)) {
        OK(out.NotificationHook(&hook));
        out.NotificationUnhook(hook);
    }
    p = GdipAlloc(1000);
    TRUE_("GdipAlloc", p != NULL && ((ULONG_PTR)p & 7) == 0);
    memset(p, 0x55, 1000);
    GdipFree(p);
    EQ("CoInitialize", CoInitialize(NULL), S_OK);

    test_shapes();
    test_transforms();
    test_text();
    test_files();
    test_bits();
    test_draw_image();
    test_metafile();
    test_wic();

    CoUninitialize();
    GdiplusShutdown(token);
    say("gdip done: %d failure(s) in %d checks", failures, checks);
    return failures != 0;
}
