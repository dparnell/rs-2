/* HEAP16: what Windows 3.x programs count on below the API: how local
 * handles work, that heaps and data segments grow, and how little of the
 * stack a call uses. (W16TEST's code segment is full.)
 *
 *   cargo xtask run --headless --init "RS2\\HEAP16.EXE" */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int fails, checks;
static char line[200];
static char copied[80];

static void check(const char *what, int ok)
{
    checks++;
    fails += !ok;
    sprintf(line, "%s %s", ok ? "PASS" : "FAIL", what);
    OutputDebugString(line);
}

/* A moveable block's handle is a near pointer to its address (Visual
 * Basic's run-time follows it itself), and stays when the block moves. */
static void handles(void)
{
    HLOCAL a = LocalAlloc(LMEM_MOVEABLE, 20), b = LocalAlloc(LMEM_MOVEABLE, 20);
    HLOCAL f = LocalAlloc(LMEM_FIXED, 20);
    WORD NEAR *e = (WORD NEAR *)a;
    char NEAR *p = LocalLock(a);

    check("moveable handles: 2 more than a multiple of 4", (a & 3) == 2 && (b & 3) == 2 && a != b);
    check("a fixed block's handle is its address", (f & 3) == 0 && LocalLock(f) == (char NEAR *)f);
    check("a handle holds the block's address", e[0] == (WORD)p);
    check("and its lock count", HIBYTE(e[1]) == 1 && LocalFlags(a) == 1);
    check("LocalHandle", LocalHandle((void NEAR *)p) == a);
    strcpy(p, "moves");
    LocalUnlock(a);
    check("LocalReAlloc keeps the handle", LocalReAlloc(a, 3000, LMEM_MOVEABLE) == a);
    check("which follows the block", strcmp((char NEAR *)e[0], "moves") == 0 && LocalSize(a) >= 3000);
    check("LocalFree", LocalFree(a) == 0 && LocalFree(b) == 0 && LocalFree(f) == 0);
    check("a freed handle is none", LocalLock(a) == NULL);
}

/* A heap in a block of the program's own grows with it. */
static void heaps(void)
{
    HGLOBAL g = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 0x810);
    WORD block = HIWORD((DWORD)GlobalLock(g)), h = 0;
    BOOL ok = LocalInit(block, 0x10, 0x80f);

    check("LocalInit of a block", ok);
    if (ok) {
        _asm {
            push ds
            mov ax, block
            mov ds, ax
        }
        /* DS is the block's: only the stack and registers here. */
        h = LocalAlloc(LMEM_MOVEABLE | LMEM_ZEROINIT, 8000);
        _asm pop ds
    }
    check("LocalAlloc grows its segment", h != 0 && GlobalSize(g) > 8000);
    GlobalUnlock(g);
    GlobalFree(g);
    check("GlobalReAlloc of the data segment", GlobalReAlloc((HGLOBAL)HIWORD((DWORD)(void FAR *)copied), 60000L, 0) != 0);
}

static int records, objects;

int CALLBACK _export each(HDC dc, HANDLETABLE FAR *t, METARECORD FAR *r, int n, LPARAM data)
{
    records++;
    PlayMetaFileRecord(dc, t, r, n);
    if (n && t->objectHandle[0])
        objects = 1;
    return data == 7;
}

/* A metafile is a global block with its bits (CS-Hearts' cards). */
static void metafiles(void)
{
    HDC mdc = CreateMetaFile(NULL), s = GetDC(NULL), dc = CreateCompatibleDC(s);
    HBITMAP bm = CreateCompatibleBitmap(s, 40, 40), old = SelectObject(dc, bm);
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    HMETAFILE m, c;
    HGLOBAL g;

    SelectObject(mdc, red);
    PatBlt(mdc, 5, 5, 10, 10, PATCOPY);
    m = CloseMetaFile(mdc);
    PatBlt(dc, 0, 0, 40, 40, WHITENESS);
    check("PlayMetaFile", m != 0 && PlayMetaFile(dc, m) && GetPixel(dc, 7, 7) == RGB(255, 0, 0) && GetPixel(dc, 20, 20) == RGB(255, 255, 255));
    c = CopyMetaFile(m, "HEAP16.WMF");
    DeleteMetaFile(c);
    c = GetMetaFile("HEAP16.WMF");
    g = GetMetaFileBits(m);
    check("GetMetaFileBits: a block that starts with a METAHEADER", g != 0 && *(WORD FAR *)GlobalLock(g) == 1 && ((WORD FAR *)GlobalLock(g))[1] == 9);
    m = SetMetaFileBits(g);
    PatBlt(dc, 0, 0, 40, 40, WHITENESS);
    check("EnumMetaFile, PlayMetaFileRecord", EnumMetaFile(dc, m, each, 7) && records >= 3 && objects && GetPixel(dc, 7, 7) == RGB(255, 0, 0));
    check("DeleteMetaFile", DeleteMetaFile(m) && !PlayMetaFile(dc, m));
    PatBlt(dc, 0, 0, 40, 40, WHITENESS);
    check("CopyMetaFile to a file, GetMetaFile", c != 0 && PlayMetaFile(dc, c) && GetPixel(dc, 7, 7) == RGB(255, 0, 0));
    DeleteMetaFile(c);
    remove("HEAP16.WMF");
    SelectObject(dc, old);
    DeleteObject(bm);
    DeleteObject(red);
    DeleteDC(dc);
    ReleaseDC(NULL, s);
}

typedef HBITMAP (CALLBACK *CREATE)(int, int, UINT, UINT, const void FAR *);

static void keys(void)
{
    char b[32];
    BITMAP bm;
    /* BYTE arguments are words with anything in the high byte. */
    HBITMAP h = ((CREATE)CreateBitmap)(71, 96, 0x5001, 0x5018, NULL);
    int n = GetKeyNameText(0x001e0001L, b, sizeof b);

    check("CreateBitmap: the low bytes of its planes and bits", GetObject(h, sizeof bm, &bm) && bm.bmPlanes == 1 && bm.bmBitsPixel == 24);
    DeleteObject(h);
    check("GetKeyNameText", n == 1 && strcmp(b, "A") == 0);
    check("MapVirtualKey, VkKeyScan", MapVirtualKey('A', 0) == 0x1e && VkKeyScan('a') == 'A' && VkKeyScan('A') == (0x100 | 'A'));
    check("GlobalSize: whole 32 bytes", GlobalSize(GlobalAlloc(GMEM_MOVEABLE, 0xd9)) == 0xe0);
}

/* WIN87EM's __FPMATH: 6 rounds the top of the stack by AX (Visual Basic's
 * Int and Fix), 7 takes it as a long in DX:AX. */
static long fpmath(double v, WORD how)
{
    HINSTANCE m = LoadLibrary("WIN87EM.DLL");
    FARPROC f = GetProcAddress(m, MAKEINTRESOURCE(1));
    WORD lo = 0, hi = 0;

    if (f)
        _asm {
            fld v
            fwait
            mov bx, 6
            mov ax, how
            call dword ptr f
            mov bx, 7
            call dword ptr f
            mov lo, ax
            mov hi, dx
        }
    FreeLibrary(m);
    return MAKELONG(lo, hi);
}

/* The address of a local, as SouthBay's Runner returns it to lstrcpy. */
static char FAR *below_sp(void)
{
    char b[0x80];
    char FAR *volatile p = b;
    lstrcpy(b, "D:\\GAMES\\RUNNER10\\RUNNER.DAT");
    return p;
}

int PASCAL WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    char FAR *p;

    handles();
    _asm { cli
        sti }
    check("CLI and STI do nothing", 1);
    heaps();
    check("__FPMATH: round down, truncate", fpmath(-70000.5, 0x400) == -70001L && fpmath(-70000.5, 0xc00) == -70000L && fpmath(2.75, 0x400) == 2);
    metafiles();
    keys();
    p = below_sp();
    lstrcpy(copied, p);
    check("a call uses little of its caller's stack", lstrcmp(copied, "D:\\GAMES\\RUNNER10\\RUNNER.DAT") == 0);
    sprintf(line, "heap16: %d checks, %d failed", checks, fails);
    OutputDebugString(line);
    return fails != 0;
}
