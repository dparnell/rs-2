/* RUST32 / RUST64: what Rust's window programs (winit, egui, ureq) ask of
 * Windows that others do not (docs/WIN64.md, "ArtCraft"): DirectWrite's
 * font collection, RedrawWindow's internal paints, icons from PNG files,
 * socket timeouts in milliseconds, a directory's FlushFileBuffers,
 * ReadFileEx on a pipe. Prints "RUST: n failed". */
#define COBJMACROS
#define INITGUID
#include <winsock2.h>
#include <windows.h>
#include <dwrite_2.h>
#include <wincrypt.h>
#include <stdio.h>

static int failed;
#define CHECK(c, ...) do { int ok_ = !!(c); if (!ok_) failed++; printf("%s ", ok_ ? "ok  " : "FAIL"); printf(__VA_ARGS__); printf("\n"); } while (0)

static void dwrite(void)
{
    IDWriteFactory *f = NULL;
    IDWriteFactory2 *f2 = NULL;
    IDWriteFontCollection *c = NULL;
    IDWriteFontFallback *fb = NULL;
    UINT32 n, i, at;
    WINBOOL there;
    HRESULT hr = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, &IID_IDWriteFactory, (IUnknown **)&f);
    CHECK(hr == S_OK && f, "DWriteCreateFactory %08lx", hr);
    if (!f) return;
    hr = IDWriteFactory_GetSystemFontCollection(f, &c, FALSE);
    CHECK(hr == S_OK && c, "GetSystemFontCollection %08lx", hr);
    if (!c) return;
    n = IDWriteFontCollection_GetFontFamilyCount(c);
    CHECK(n >= 6, "%u families", n);
    for (i = 0; i < n; i++) {
        IDWriteFontFamily *fam;
        IDWriteLocalizedStrings *s;
        WCHAR name[64] = L"";
        if (IDWriteFontCollection_GetFontFamily(c, i, &fam)) { CHECK(0, "family %u", i); continue; }
        IDWriteFontFamily_GetFamilyNames(fam, &s);
        IDWriteLocalizedStrings_GetString(s, 0, name, 64);
        printf("     %ls: %u fonts\n", name, IDWriteFontFamily_GetFontCount(fam));
        IDWriteLocalizedStrings_Release(s);
        CHECK(IDWriteFontFamily_Release(fam) == 0, "released");
    }
    CHECK(IDWriteFontCollection_FindFamilyName(c, L"no such font", &at, &there) == S_OK && !there, "a font not there");
    hr = IDWriteFontCollection_FindFamilyName(c, L"arial", &at, &there);
    CHECK(hr == S_OK && there, "Arial");
    if (there) {
        IDWriteFontFamily *fam = NULL;
        IDWriteFont *font = NULL;
        IDWriteFontFace *face = NULL, *face2 = NULL;
        IDWriteFontFile *file = NULL;
        IDWriteFontFileLoader *ld = NULL;
        IDWriteLocalFontFileLoader *local = NULL;
        DWRITE_FONT_METRICS m;
        DWRITE_GLYPH_METRICS gm;
        UINT32 cps[2] = { 'A', 0x4e00 }, one = 1, ks, len = 0, size = 0;
        UINT16 g[2] = { 9, 9 };
        const void *key, *tab;
        void *ctx;
        WCHAR path[260] = L"";
        HANDLE h;
        IDWriteFontCollection_GetFontFamily(c, at, &fam);
        hr = IDWriteFontFamily_GetFirstMatchingFont(fam, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC, &font);
        CHECK(hr == S_OK && IDWriteFont_GetWeight(font) == 700 && IDWriteFont_GetStyle(font) == DWRITE_FONT_STYLE_ITALIC, "bold italic");
        CHECK(IDWriteFont_CreateFontFace(font, &face) == S_OK, "its face");
        IDWriteFontFace_GetMetrics(face, &m);
        CHECK(m.designUnitsPerEm == 2048 && m.ascent > 1500 && m.descent > 300 && m.capHeight > 1200, "metrics %u %u %u %u", m.designUnitsPerEm, m.ascent, m.descent, m.capHeight);
        hr = IDWriteFontFace_GetGlyphIndices(face, cps, 2, g);
        CHECK(hr == S_OK && g[0] && !g[1], "glyphs %u %u", g[0], g[1]);
        hr = IDWriteFontFace_GetDesignGlyphMetrics(face, g, 1, &gm, FALSE);
        CHECK(hr == S_OK && gm.advanceWidth == 1479, "A is %u wide", gm.advanceWidth);
        hr = IDWriteFontFace_TryGetFontTable(face, DWRITE_MAKE_OPENTYPE_TAG('h','e','a','d'), &tab, &size, &ctx, &there);
        CHECK(hr == S_OK && there && size == 54, "head: %u bytes", size);
        CHECK(IDWriteFontFace_GetFiles(face, &one, &file) == S_OK && one == 1 && file, "its file");
        IDWriteFontFile_GetReferenceKey(file, &key, &ks);
        IDWriteFontFile_GetLoader(file, &ld);
        hr = IDWriteFontFileLoader_QueryInterface(ld, &IID_IDWriteLocalFontFileLoader, (void **)&local);
        CHECK(hr == S_OK, "a local file's loader");
        IDWriteLocalFontFileLoader_GetFilePathLengthFromKey(local, key, ks, &len);
        hr = IDWriteLocalFontFileLoader_GetFilePathFromKey(local, key, ks, path, len + 1);
        CHECK(hr == S_OK && lstrlenW(path) == (int)len, "%ls", path);
        h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(h != INVALID_HANDLE_VALUE, "opens");
        CloseHandle(h);
        hr = IDWriteFactory_CreateFontFace(f, DWRITE_FONT_FACE_TYPE_TRUETYPE, 1, &file, 0, DWRITE_FONT_SIMULATIONS_NONE, &face2);
        CHECK(hr == S_OK && face2 && IDWriteFontFace_GetGlyphCount(face2) == IDWriteFontFace_GetGlyphCount(face), "a face from the file");
    }
    CHECK(IDWriteFactory_QueryInterface(f, &IID_IDWriteFactory2, (void **)&f2) == S_OK, "IDWriteFactory2");
    CHECK(IDWriteFactory2_GetSystemFontFallback(f2, &fb) == S_OK && fb, "the fallback");
}

/* ---- Internal paints ---- */
static int paints, erases;
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_PAINT) {
        PAINTSTRUCT ps;
        BeginPaint(h, &ps);
        EndPaint(h, &ps);
        paints++;
        return 0;
    }
    if (m == WM_ERASEBKGND) erases++;
    return DefWindowProcW(h, m, w, l);
}

static void pump(void)
{
    MSG m;
    while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) DispatchMessageW(&m);
}

static HWND target;
static DWORD WINAPI other(LPVOID p)
{
    (void)p;
    Sleep(200);
    RedrawWindow(target, NULL, NULL, RDW_INTERNALPAINT);
    return 0;
}

static void internal(void)
{
    WNDCLASSW wc = { 0 };
    HWND h;
    MSG m;
    DWORD r, t;
    wc.lpfnWndProc = proc;
    wc.lpszClassName = L"rust32";
    wc.hInstance = GetModuleHandleW(NULL);
    RegisterClassW(&wc);
    h = target = CreateWindowW(L"rust32", L"RUST32", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 40, 40, 300, 200, NULL, NULL, wc.hInstance, NULL);
    for (r = 0; r < 20; r++) { pump(); Sleep(10); }
    paints = erases = 0;
    CHECK(!PeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE), "the queue is empty");
    RedrawWindow(h, NULL, NULL, RDW_INTERNALPAINT);
    t = GetTickCount();
    r = MsgWaitForMultipleObjectsEx(0, NULL, 1000, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    CHECK(r == WAIT_OBJECT_0 && GetTickCount() - t < 500, "a wait ends for it (%lu)", r);
    CHECK(PeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE) && m.message == WM_PAINT && m.hwnd == h, "WM_PAINT waits");
    pump();
    CHECK(paints == 1 && !erases, "one paint (%d), nothing erased (%d)", paints, erases);
    RedrawWindow(h, NULL, NULL, RDW_INTERNALPAINT);
    InvalidateRect(h, NULL, FALSE);
    pump();
    CHECK(paints == 2, "one paint for both kinds (%d)", paints);
    RedrawWindow(h, NULL, NULL, RDW_INTERNALPAINT);
    RedrawWindow(h, NULL, NULL, RDW_NOINTERNALPAINT);
    pump();
    CHECK(paints == 2, "none when taken back (%d)", paints);
    RedrawWindow(h, NULL, NULL, RDW_INTERNALPAINT);
    PostMessageW(h, WM_APP, 0, 0);
    GetMessageW(&m, NULL, 0, 0);
    CHECK(m.message == WM_APP, "posted messages first");
    GetMessageW(&m, NULL, 0, 0);
    CHECK(m.message == WM_PAINT, "then the paint");
    RedrawWindow(h, NULL, NULL, RDW_INTERNALPAINT);
    CHECK(!PeekMessageW(&m, NULL, WM_KEYFIRST, WM_KEYLAST, PM_REMOVE) && PeekMessageW(&m, NULL, WM_PAINT, WM_PAINT, PM_REMOVE), "by ranges");
    CloseHandle(CreateThread(NULL, 0, other, NULL, 0, NULL));
    t = GetTickCount();
    do GetMessageW(&m, NULL, 0, 0); while (m.message != WM_PAINT && GetTickCount() - t < 3000);
    CHECK(m.message == WM_PAINT, "asked for by another thread");
    DestroyWindow(h);
}

/* A key's character comes right after it, before its release and the
 * next keys, which wait already. */
static void keys(void)
{
    HWND h = CreateWindowW(L"rust32", L"RUST32", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 40, 40, 300, 200, NULL, NULL, GetModuleHandleW(NULL), NULL);
    MSG m, next;
    char got[32];
    int n = 0;
    DWORD t;
    pump();
    for (t = 'A'; t < 'D'; t++) {
        PostMessageW(h, WM_KEYDOWN, t, 1 | MapVirtualKeyW(t, 0) << 16);
        PostMessageW(h, WM_KEYUP, t, 0xc0000001 | MapVirtualKeyW(t, 0) << 16);
    }
    for (t = GetTickCount(); GetTickCount() - t < 1000 && n < 28; Sleep(1))
        while (n < 28 && PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&m);
            if (m.message == WM_KEYDOWN) {
                got[n++] = 'd';
                got[n++] = PeekMessageW(&next, h, WM_KEYFIRST, WM_KEYLAST, PM_NOREMOVE) && next.message == WM_CHAR ? '+' : '-';
            }
            else if (m.message == WM_CHAR) got[n++] = (char)m.wParam;
            else if (m.message == WM_KEYUP) got[n++] = 'u';
            DispatchMessageW(&m);
        }
    got[n] = 0;
    CHECK(!strcmp(got, "d+aud+bud+cu"), "keys and characters: %s", got);
    DestroyWindow(h);
}

/* ---- Icons, sockets, files ---- */
/* A 2 x 2 PNG: red, green, blue, transparent. */
static const BYTE png[] = {
    0x89,'P','N','G',13,10,26,10, 0,0,0,13,'I','H','D','R',0,0,0,2,0,0,0,2,8,6,0,0,0,0x72,0xb6,0x0d,0x24,
    0x00,0x00,0x00,0x13,0x49,0x44,0x41,0x54,0x78,0x9c,0x63,0xf8,0xcf,0xc0,0xf0,0x1f,0x0c,0x81,0x34,0x88,0x60,0x00,0x00,0x3f,0xd2,0x05,0xfb,0xcb,0x17,0xa6,0xce,
    0,0,0,0,'I','E','N','D',0xae,0x42,0x60,0x82 };

static void icon(void)
{
    HICON i = CreateIconFromResourceEx((BYTE *)png, sizeof png, TRUE, 0x30000, 0, 0, 0);
    ICONINFO ii;
    BITMAP b = { 0 };
    CHECK(i != NULL, "an icon from a PNG file");
    CHECK(i && GetIconInfo(i, &ii) && GetObjectW(ii.hbmColor, sizeof b, &b) && b.bmWidth == 2 && b.bmHeight == 2, "%ld x %ld", b.bmWidth, b.bmHeight);
    if (i) DestroyIcon(i);
}

static void timeouts(void)
{
    WSADATA wd;
    SOCKET s;
    DWORD ms = 1500, t;
    int n = sizeof ms;
    struct sockaddr_in a = { 0 };
    char c;
    WSAStartup(0x202, &wd);
    s = socket(AF_INET, SOCK_DGRAM, 0);
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    bind(s, (struct sockaddr *)&a, sizeof a);
    CHECK(setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, (char *)&ms, 4) == 0, "SO_SNDTIMEO %d", WSAGetLastError());
    ms = 300;
    CHECK(setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (char *)&ms, 4) == 0, "SO_RCVTIMEO");
    ms = 0;
    CHECK(getsockopt(s, SOL_SOCKET, SO_SNDTIMEO, (char *)&ms, &n) == 0 && n == 4 && ms == 1500, "read back: %lu", ms);
    t = GetTickCount();
    n = recv(s, &c, 1, 0);
    t = GetTickCount() - t;
    CHECK(n == -1 && WSAGetLastError() == WSAETIMEDOUT && t >= 250 && t < 1500, "recv: error %d after %lu ms", WSAGetLastError(), t);
    closesocket(s);
}

static DWORD got_error, got_bytes, got;
static VOID CALLBACK done(DWORD e, DWORD n, LPOVERLAPPED o) { (void)o; got_error = e; got_bytes = n; got++; }

static void files(void)
{
    char dir[MAX_PATH], b[8];
    HANDLE h, p, q;
    OVERLAPPED o = { 0 };
    DWORD n;
    GetTempPathA(sizeof dir, dir);
    h = CreateFileA(dir, GENERIC_READ | GENERIC_WRITE, 7, NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && FlushFileBuffers(h), "a directory flushed (%lu)", GetLastError());
    CloseHandle(h);
    p = CreateNamedPipeA("\\\\.\\pipe\\rust32", PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED, 0, 1, 4096, 4096, 0, NULL);
    q = CreateFileA("\\\\.\\pipe\\rust32", GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(ReadFileEx(p, b, sizeof b, &o, done), "ReadFileEx on an empty pipe");
    SleepEx(50, TRUE);
    CHECK(!got, "it waits");
    WriteFile(q, "abc", 3, &n, NULL);
    SleepEx(2000, TRUE);
    CHECK(got == 1 && !got_error && got_bytes == 3 && !memcmp(b, "abc", 3), "then it has %lu bytes", got_bytes);
    CloseHandle(q);
    CloseHandle(p);
}

/* A web server's certificate, its authority's and a root (the unit test's
 * of crates/authenticode, web.rs), the root installed for the test. */
static const BYTE root_cer[] = {48,130,1,147,48,130,1,24,160,3,2,1,2,2,20,94,244,222,22,101,89,161,171,113,170,154,235,190,98,160,219,87,129,88,191,48,10,6,8,42,134,72,206,61,4,3,3,48,24,49,22,48,20,6,3,85,4,3,12,13,84,101,115,116,32,119,101,98,32,114,111,111,116,48,30,23,13,50,54,48,49,48,49,48,48,48,48,48,48,90,23,13,52,48,48,49,48,49,48,48,48,48,48,48,90,48,24,49,22,48,20,6,3,85,4,3,12,13,84,101,115,116,32,119,101,98,32,114,111,111,116,48,118,48,16,6,7,42,134,72,206,61,2,1,6,5,43,129,4,0,34,3,98,0,4,144,58,244,27,227,248,22,0,194,97,50,123,247,120,106,33,129,137,35,55,47,60,56,156,66,109,26,248,12,140,117,135,202,58,38,114,66,118,231,174,162,192,59,118,14,96,216,155,40,217,210,8,91,63,228,8,189,216,23,203,58,21,80,106,246,65,51,46,50,75,73,107,230,5,45,220,65,208,141,218,122,0,45,50,98,78,175,186,22,166,200,38,24,206,77,94,163,35,48,33,48,15,6,3,85,29,19,1,1,255,4,5,48,3,1,1,255,48,14,6,3,85,29,15,1,1,255,4,4,3,2,1,6,48,10,6,8,42,134,72,206,61,4,3,3,3,105,0,48,102,2,49,0,192,35,84,242,8,55,212,87,192,40,86,147,252,192,212,10,218,174,55,233,206,107,136,2,41,90,112,237,68,121,96,120,192,33,164,234,8,245,173,76,157,99,163,170,192,103,41,119,2,49,0,217,192,23,211,101,120,145,58,103,122,164,199,11,161,250,197,206,221,223,218,183,223,166,159,52,227,100,58,155,218,55,155,228,35,1,6,40,153,154,250,162,12,242,15,29,147,21,88};
static const BYTE int_cer[] = {48,130,1,105,48,129,240,160,3,2,1,2,2,2,46,132,48,10,6,8,42,134,72,206,61,4,3,3,48,24,49,22,48,20,6,3,85,4,3,12,13,84,101,115,116,32,119,101,98,32,114,111,111,116,48,30,23,13,50,54,48,49,48,49,48,48,48,48,48,48,90,23,13,52,48,48,49,48,49,48,48,48,48,48,48,90,48,28,49,26,48,24,6,3,85,4,3,12,17,84,101,115,116,32,105,110,116,101,114,109,101,100,105,97,116,101,48,89,48,19,6,7,42,134,72,206,61,2,1,6,8,42,134,72,206,61,3,1,7,3,66,0,4,35,124,167,131,19,168,132,59,40,206,60,234,235,96,197,156,11,43,52,29,213,214,107,216,100,157,81,39,240,233,209,115,100,250,219,196,48,111,80,137,122,134,10,114,66,142,157,13,40,47,221,184,167,224,176,68,129,74,29,158,17,191,79,37,163,38,48,36,48,18,6,3,85,29,19,1,1,255,4,8,48,6,1,1,255,2,1,0,48,14,6,3,85,29,15,1,1,255,4,4,3,2,1,6,48,10,6,8,42,134,72,206,61,4,3,3,3,104,0,48,101,2,49,0,191,157,216,161,65,142,247,121,221,61,1,207,61,86,61,192,239,77,254,99,254,66,164,139,217,197,63,63,112,67,106,179,127,171,100,0,113,134,217,183,63,166,255,135,169,39,131,102,2,48,2,148,238,226,170,171,141,96,190,199,107,159,149,129,70,150,135,19,239,233,103,228,228,98,91,155,205,227,30,46,215,59,115,65,106,87,236,143,23,251,159,34,116,1,224,134,136,222};
static const BYTE leaf_cer[] = {48,130,1,124,48,130,1,34,160,3,2,1,2,2,2,64,233,48,10,6,8,42,134,72,206,61,4,3,2,48,28,49,26,48,24,6,3,85,4,3,12,17,84,101,115,116,32,105,110,116,101,114,109,101,100,105,97,116,101,48,30,23,13,50,54,48,49,48,49,48,48,48,48,48,48,90,23,13,52,48,48,49,48,49,48,48,48,48,48,48,90,48,23,49,21,48,19,6,3,85,4,3,12,12,101,120,97,109,112,108,101,46,116,101,115,116,48,89,48,19,6,7,42,134,72,206,61,2,1,6,8,42,134,72,206,61,3,1,7,3,66,0,4,243,240,220,139,86,4,121,149,141,125,20,243,142,50,8,150,64,174,252,85,31,39,213,162,236,245,173,198,168,26,189,103,148,209,247,195,69,50,155,143,197,175,229,137,1,21,240,189,214,231,79,244,168,43,29,128,93,111,173,209,65,221,35,247,163,89,48,87,48,50,6,3,85,29,17,4,43,48,41,130,12,101,120,97,109,112,108,101,46,116,101,115,116,130,19,42,46,97,112,112,115,46,101,120,97,109,112,108,101,46,116,101,115,116,135,4,10,1,2,3,48,19,6,3,85,29,37,4,12,48,10,6,8,43,6,1,5,5,7,3,1,48,12,6,3,85,29,19,1,1,255,4,2,48,0,48,10,6,8,42,134,72,206,61,4,3,2,3,72,0,48,69,2,32,79,247,81,244,74,99,179,86,252,221,173,2,224,55,242,224,234,249,67,126,242,219,250,117,186,30,21,246,241,172,144,96,2,33,0,248,32,79,49,47,12,112,190,205,168,181,49,173,218,167,118,152,127,65,12,181,121,20,235,134,36,60,49,48,205,252,215};

static DWORD policy(PCCERT_CHAIN_CONTEXT c, const WCHAR *host)
{
    HTTPSPolicyCallbackData h = { { sizeof h }, AUTHTYPE_SERVER, 0, (WCHAR *)host };
    CERT_CHAIN_POLICY_PARA p = { sizeof p, 0, &h };
    CERT_CHAIN_POLICY_STATUS s = { sizeof s };
    if (!CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_SSL, c, &p, &s)) return 1;
    return s.dwError;
}

static PCCERT_CHAIN_CONTEXT chain_of(HCERTSTORE more)
{
    static char auth[] = szOID_PKIX_KP_SERVER_AUTH;
    char *use[] = { auth };
    CERT_CHAIN_PARA p = { sizeof p, { USAGE_MATCH_TYPE_AND, { 1, use } } };
    PCCERT_CONTEXT c = CertCreateCertificateContext(X509_ASN_ENCODING, leaf_cer, sizeof leaf_cer);
    PCCERT_CHAIN_CONTEXT ch = NULL;
    CertGetCertificateChain(NULL, c, NULL, more, &p, 0, NULL, &ch);
    CertFreeCertificateContext(c);
    return ch;
}

static void certificates(void)
{
    HCERTSTORE more = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    HCERTSTORE root = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_CURRENT_USER, L"ROOT");
    PCCERT_CHAIN_CONTEXT ch;
    PCCERT_CONTEXT c = NULL;
    CertAddEncodedCertificateToStore(more, X509_ASN_ENCODING, int_cer, sizeof int_cer, CERT_STORE_ADD_ALWAYS, NULL);
    ch = chain_of(more);
    CHECK(ch && policy(ch, L"example.test") == (DWORD)CERT_E_CHAINING, "ECDSA chain, root unknown: %08lx", ch ? policy(ch, L"example.test") : 0);
    CHECK(CertAddEncodedCertificateToStore(root, X509_ASN_ENCODING, root_cer, sizeof root_cer, CERT_STORE_ADD_REPLACE_EXISTING, &c), "root installed (%lx)", GetLastError());
    ch = chain_of(more);
    CHECK(ch && ch->TrustStatus.dwErrorStatus == 0 && ch->rgpChain[0]->cElement == 3, "ECDSA chain: %lx, %lu long", ch ? ch->TrustStatus.dwErrorStatus : 0, ch ? ch->rgpChain[0]->cElement : 0);
    CHECK(ch && policy(ch, L"example.test") == 0, "its name");
    CHECK(ch && policy(ch, L"www.apps.example.test") == 0, "its wildcard");
    CHECK(ch && policy(ch, L"example.org") == (DWORD)CERT_E_CN_NO_MATCH, "another's name: %08lx", ch ? policy(ch, L"example.org") : 0);
    if (c) CertDeleteCertificateFromStore(c);
    ch = chain_of(more);
    CHECK(ch && policy(ch, L"example.test") != 0, "root gone");
}

/* Waitable timers: many of them, set again and again (Rust's sleep and
 * winit's loop do), are no threads that stay. */
static void timers(void)
{
    LARGE_INTEGER due, f, a, b;
    HANDLE t = CreateWaitableTimerW(NULL, TRUE, NULL), p = CreateWaitableTimerW(NULL, FALSE, NULL);
    int i, n = 0;
    double ms;
    QueryPerformanceFrequency(&f);
    due.QuadPart = -100000000; /* 10 s */
    for (i = 0; i < 3000; i++) n += SetWaitableTimer(t, &due, 0, NULL, NULL, FALSE);
    CHECK(n == 3000 && WaitForSingleObject(t, 0) == WAIT_TIMEOUT, "set again %d times", n);
    for (i = n = 0; i < 1500; i++) {
        HANDLE x = CreateWaitableTimerW(NULL, TRUE, NULL);
        n += x && SetWaitableTimer(x, &due, 0, NULL, NULL, FALSE);
        CloseHandle(x);
    }
    CHECK(n == 1500, "%d timers closed while they run", n);
    due.QuadPart = -200000; /* 20 ms */
    QueryPerformanceCounter(&a);
    SetWaitableTimer(t, &due, 0, NULL, NULL, FALSE);
    n = WaitForSingleObject(t, 2000);
    QueryPerformanceCounter(&b);
    ms = (b.QuadPart - a.QuadPart) * 1000.0 / f.QuadPart;
    CHECK(n == 0 && ms >= 20 && ms < 60, "20 ms: %d.%02d", (int)ms, (int)(ms * 100) % 100);
    CHECK(WaitForSingleObject(t, 0) == 0, "stays signaled (manual reset)");
    SetWaitableTimer(p, &due, 20, NULL, NULL, FALSE);
    for (i = n = 0; i < 5; i++) n += WaitForSingleObject(p, 1000) == 0;
    QueryPerformanceCounter(&a);
    ms = (a.QuadPart - b.QuadPart) * 1000.0 / f.QuadPart;
    CHECK(n == 5 && ms >= 100 && ms < 200, "five periods of 20 ms: %d ms", (int)ms);
    CancelWaitableTimer(p);
    WaitForSingleObject(p, 0);
    CHECK(WaitForSingleObject(p, 60) == WAIT_TIMEOUT, "cancelled");
    due.QuadPart = 0;
    SetWaitableTimer(p, &due, 0, NULL, NULL, FALSE);
    CHECK(WaitForSingleObject(p, 500) == 0, "due at once");
    CloseHandle(t);
    CloseHandle(p);
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    dwrite();
    internal();
    keys();
    icon();
    timeouts();
    files();
    CHECK(ImpersonateAnonymousToken(GetCurrentThread()) && RevertToSelf(), "ImpersonateAnonymousToken");
    certificates();
    timers();
    printf("RUST: %d failed\n", failed);
    return failed != 0;
}
