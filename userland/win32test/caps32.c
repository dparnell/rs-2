/* CAPS32: the display as programs learn its format: GetDC(NULL),
 * CreateDC("DISPLAY") and the monitor's device (\\.\DISPLAY1, as Java's
 * AWT does), their caps, and GetDIBits of a compatible bitmap (the depth,
 * then the BI_BITFIELDS masks). */
#include <windows.h>
#include <stdio.h>
static void probe(const char *what, HDC dc)
{
    printf("%s: dc %p BITSPIXEL %d PLANES %d NUMCOLORS %d RASTERCAPS %#x SIZEPALETTE %d\n", what, (void *)dc,
           GetDeviceCaps(dc, BITSPIXEL), GetDeviceCaps(dc, PLANES), GetDeviceCaps(dc, NUMCOLORS), GetDeviceCaps(dc, RASTERCAPS), GetDeviceCaps(dc, SIZEPALETTE));
    struct { BITMAPINFOHEADER h; DWORD m[256]; } bi;
    memset(&bi, 0, sizeof bi);
    bi.h.biSize = sizeof bi.h;
    HBITMAP bm = CreateCompatibleBitmap(dc, 1, 1);
    int r = GetDIBits(dc, bm, 0, 1, NULL, (BITMAPINFO *)&bi, DIB_RGB_COLORS);
    printf("  GetDIBits(NULL) %d: %ldx%ld bits %d compression %lu size %lu\n", r, bi.h.biWidth, bi.h.biHeight, bi.h.biBitCount, bi.h.biCompression, bi.h.biSizeImage);
    bi.h.biCompression = BI_BITFIELDS;
    int foo;
    r = GetDIBits(dc, bm, 0, 1, &foo, (BITMAPINFO *)&bi, DIB_RGB_COLORS);
    printf("  GetDIBits(BITFIELDS) %d: bits %d compression %lu masks %#lx %#lx %#lx\n", r, bi.h.biBitCount, bi.h.biCompression, bi.m[0], bi.m[1], bi.m[2]);
    DeleteObject(bm);
}
static BOOL CALLBACK mon(HMONITOR m, HDC d, LPRECT r, LPARAM l)
{
    MONITORINFOEXW mi;
    mi.cbSize = sizeof mi;
    BOOL ok = GetMonitorInfoW(m, (MONITORINFO *)&mi);
    printf("monitor %p ok %d flags %lu device %ls\n", (void *)m, ok, mi.dwFlags, mi.szDevice);
    HDC dc = CreateDCW(mi.szDevice, mi.szDevice, NULL, NULL);
    probe("CreateDC(device)", dc);
    DeleteDC(dc);
    return TRUE;
}
int main(void)
{
    HDC s = GetDC(NULL);
    probe("GetDC(NULL)", s);
    ReleaseDC(NULL, s);
    HDC d = CreateDCA("DISPLAY", NULL, NULL, NULL);
    probe("CreateDC(DISPLAY)", d);
    DeleteDC(d);
    EnumDisplayMonitors(NULL, NULL, mon, 0);
    DISPLAY_DEVICEW dd;
    dd.cb = sizeof dd;
    for (int i = 0; EnumDisplayDevicesW(NULL, i, &dd, 0); i++)
        printf("display device %d: %ls flags %#lx\n", i, dd.DeviceName, dd.StateFlags);
    return 0;
}
