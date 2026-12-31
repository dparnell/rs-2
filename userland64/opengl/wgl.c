/* WGL, Windows' binding of OpenGL to windows, on EGL, for Win32 programs
 * (docs/GPU.md, "OPENGL32"): what W32GL.DLL's stubs reach.
 *
 * Pixel formats are PGL's visuals (pgl.c), numbered from 1; a window's
 * format is kept here by its PM window, which W32USER's Rs2W32DcWindow
 * gives for a DC. Contexts are EGL contexts; HGLRCs are small numbers
 * with a tag. The current context is the thread's, as on Windows (EGL's
 * own), with the DC it was made current with; each window has one EGL
 * surface (pgl.c's). A single-buffered window's drawing is shown when the
 * program flushes, as PGL's. */

#include "ogl64.h"

#include <EGL/eglext.h>

#include <pthread.h>
#include <stdlib.h>

#define HGLRC_TAG 0x47000u
#define MAX_WCONTEXTS 64
#define MAX_WINDOWS 256
#define MAX_WSURFACES 64

/* PIXELFORMATDESCRIPTOR's dwFlags. */
#define PFD_DOUBLEBUFFER 0x1
#define PFD_STEREO 0x2
#define PFD_DRAW_TO_WINDOW 0x4
#define PFD_DRAW_TO_BITMAP 0x8
#define PFD_SUPPORT_GDI 0x10
#define PFD_SUPPORT_OPENGL 0x20
#define PFD_SWAP_COPY 0x400
#define PFD_SWAP_EXCHANGE 0x200
#define PFD_DEPTH_DONTCARE 0x20000000u
#define PFD_DOUBLEBUFFER_DONTCARE 0x40000000u
#define PFD_STEREO_DONTCARE 0x80000000u
#define PFD_TYPE_RGBA 0
#define PFD_TYPE_COLORINDEX 1

struct pfd {
    uint16_t nSize, nVersion;
    uint32_t dwFlags;
    uint8_t iPixelType, cColorBits, cRedBits, cRedShift, cGreenBits, cGreenShift, cBlueBits, cBlueShift;
    uint8_t cAlphaBits, cAlphaShift, cAccumBits, cAccumRedBits, cAccumGreenBits, cAccumBlueBits, cAccumAlphaBits;
    uint8_t cDepthBits, cStencilBits, cAuxBuffers, iLayerType, bReserved;
    uint32_t dwLayerMask, dwVisibleMask, dwDamageMask;
};
_Static_assert(sizeof(struct pfd) == 40, "PIXELFORMATDESCRIPTOR");

/* WGL_ARB_pixel_format's attributes and values. */
enum {
    WGL_NUMBER_PIXEL_FORMATS_ARB = 0x2000, WGL_DRAW_TO_WINDOW_ARB, WGL_DRAW_TO_BITMAP_ARB, WGL_ACCELERATION_ARB,
    WGL_NEED_PALETTE_ARB, WGL_NEED_SYSTEM_PALETTE_ARB, WGL_SWAP_LAYER_BUFFERS_ARB, WGL_SWAP_METHOD_ARB,
    WGL_NUMBER_OVERLAYS_ARB, WGL_NUMBER_UNDERLAYS_ARB, WGL_TRANSPARENT_ARB,
    WGL_SHARE_DEPTH_ARB = 0x200C, WGL_SHARE_STENCIL_ARB, WGL_SHARE_ACCUM_ARB, WGL_SUPPORT_GDI_ARB,
    WGL_SUPPORT_OPENGL_ARB, WGL_DOUBLE_BUFFER_ARB, WGL_STEREO_ARB, WGL_PIXEL_TYPE_ARB, WGL_COLOR_BITS_ARB,
    WGL_RED_BITS_ARB, WGL_RED_SHIFT_ARB, WGL_GREEN_BITS_ARB, WGL_GREEN_SHIFT_ARB, WGL_BLUE_BITS_ARB,
    WGL_BLUE_SHIFT_ARB, WGL_ALPHA_BITS_ARB, WGL_ALPHA_SHIFT_ARB, WGL_ACCUM_BITS_ARB, WGL_ACCUM_RED_BITS_ARB,
    WGL_ACCUM_GREEN_BITS_ARB, WGL_ACCUM_BLUE_BITS_ARB, WGL_ACCUM_ALPHA_BITS_ARB, WGL_DEPTH_BITS_ARB,
    WGL_STENCIL_BITS_ARB, WGL_AUX_BUFFERS_ARB,
    WGL_NO_ACCELERATION_ARB = 0x2025, WGL_GENERIC_ACCELERATION_ARB, WGL_FULL_ACCELERATION_ARB,
    WGL_SWAP_EXCHANGE_ARB, WGL_SWAP_COPY_ARB, WGL_SWAP_UNDEFINED_ARB, WGL_TYPE_RGBA_ARB, WGL_TYPE_COLORINDEX_ARB,
    WGL_SAMPLE_BUFFERS_ARB = 0x2041, WGL_SAMPLES_ARB = 0x2042,
    WGL_FRAMEBUFFER_SRGB_CAPABLE_ARB = 0x20A9,
};
/* WGL_ARB_create_context. */
#define WGL_CONTEXT_MAJOR_VERSION_ARB 0x2091
#define WGL_CONTEXT_MINOR_VERSION_ARB 0x2092
#define WGL_CONTEXT_LAYER_PLANE_ARB 0x2093
#define WGL_CONTEXT_FLAGS_ARB 0x2094
#define WGL_CONTEXT_PROFILE_MASK_ARB 0x9126
#define WGL_CONTEXT_DEBUG_BIT_ARB 1
#define WGL_CONTEXT_FORWARD_COMPATIBLE_BIT_ARB 2

static const char extensions[] =
    "WGL_ARB_extensions_string WGL_EXT_extensions_string WGL_ARB_pixel_format WGL_ARB_create_context "
    "WGL_ARB_create_context_profile WGL_EXT_swap_control WGL_ARB_make_current_read";

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static EGLDisplay dpy = EGL_NO_DISPLAY;
static struct visualconfig *visuals;
static EGLConfig *configs;
static int nformats;
/* W32USER's Rs2W32DcWindow (stdcall, or 64-bit): a DC's PM window. */
static uintptr_t dcwindow, current_object, palette_entries;
static uint32_t stock_palette;

static struct wcontext {
    EGLContext ctx;
    int format;
    int used;
    /* Its EGL attributes (to make it again for wglShareLists). */
    EGLint attribs[16];
} contexts[MAX_WCONTEXTS];

static struct window {
    uint32_t hwnd;
    int format;
} windows[MAX_WINDOWS];

/* The thread's current context: its HGLRC, DCs and window. */
struct current {
    uint32_t hglrc, hdc, read_hdc, hwnd;
    EGLSurface surf;
    int single;
};

/* The surfaces: whose current context draws in each (0: none's). */
static struct wsurface {
    uint32_t hwnd;
    EGLSurface surf;
    EGLConfig cfg;
    int single;
    struct current *owner;
} wsurfaces[MAX_WSURFACES];

static pthread_key_t cur_key;
static pthread_once_t cur_once = PTHREAD_ONCE_INIT;

static void disown(struct current *c)
{
    for (int i = 0; i < MAX_WSURFACES; i++)
        if (wsurfaces[i].owner == c)
            wsurfaces[i].owner = 0;
}

static void thread_ends(void *p)
{
    pthread_mutex_lock(&lock);
    disown(p);
    pthread_mutex_unlock(&lock);
    free(p);
}

static void make_key(void) { pthread_key_create(&cur_key, thread_ends); }

static struct current *cur(void)
{
    pthread_once(&cur_once, make_key);
    struct current *c = pthread_getspecific(cur_key);
    if (!c) {
        c = calloc(1, sizeof *c);
        pthread_setspecific(cur_key, c);
    }
    return c;
}

/* W32GL's table of W32USER's functions: Rs2W32DcWindow,
 * GetCurrentObject, GetPaletteEntries, GetStockObject. */
static void user_functions(const uintptr_t *t)
{
    dcwindow = t[0];
    current_object = t[1];
    palette_entries = t[2];
    uint64_t a = 15; /* DEFAULT_PALETTE */
    stock_palette = t[3] ? ogl_callback(t[3], &a, 1) : 0;
}

uint32_t ogl_w32_init(uint32_t table)
{
    const uint32_t *t = P(table);
    if (t) {
        uintptr_t f[4] = {t[0], t[1], t[2], t[3]};
        user_functions(f);
    }
    return 1;
}

/* The 64-bit W32GL.DLL starts with this (System V): the same table, of
 * 64-bit functions; its entries (dispatch64.c) and how many. */
extern void *const ogl_entries_w64[];
extern const unsigned ogl_nentries_w64;

__attribute__((visibility("default"))) void *const *ogl_w64_start(const uintptr_t *user, uint32_t *n)
{
    ogl_w64 = 1;
    user_functions(user);
    *n = ogl_nentries_w64;
    return ogl_entries_w64;
}

static int init(void)
{
    if (dpy != EGL_NO_DISPLAY)
        return 1;
    nformats = ogl_visuals(&dpy, &visuals, &configs);
    return nformats > 0;
}

static uint32_t hwnd_of(uint32_t hdc)
{
    uint64_t a = hdc;
    return hdc && dcwindow ? ogl_callback(dcwindow, &a, 1) : 0;
}

/* Before showing window hwnd through DC hdc: a color index context's
 * colours are the logical palette selected into the DC (PALETTEENTRY:
 * red, green, blue, flags), the default ones past its end; with the
 * stock palette, the default ones. */
static void present(uint32_t hdc, uint32_t hwnd)
{
    uint32_t pal[256], n = 0;
    if (ogl_ci_is(eglGetCurrentContext()) && current_object && palette_entries) {
        uint64_t a[2] = {hdc, 5 /* OBJ_PAL */};
        uint32_t hpal = ogl_callback(current_object, a, 2);
        uint64_t b[4] = {hpal, 0, 256, ogl_ptr(pal, "a palette")};
        if (hpal && (hpal & 0xffff) != (stock_palette & 0xffff) && b[3])
            n = ogl_callback(palette_entries, b, 4);
        for (uint32_t i = 0; i < n && i < 256; i++)
            pal[i] = (pal[i] & 0xff) << 16 | (pal[i] & 0xff00) | (pal[i] >> 16 & 0xff);
    }
    ogl_ci_present(hwnd, pal, n > 256 ? 256 : n);
}

static struct window *window(uint32_t hwnd, int make)
{
    struct window *free_slot = 0;
    for (int i = 0; i < MAX_WINDOWS; i++) {
        if (windows[i].hwnd == hwnd)
            return &windows[i];
        if (windows[i].hwnd && !WinIsWindow(0, windows[i].hwnd))
            windows[i].hwnd = 0;
        if (!windows[i].hwnd && !free_slot)
            free_slot = &windows[i];
    }
    if (!make || !free_slot)
        return 0;
    free_slot->hwnd = hwnd;
    free_slot->format = 0;
    return free_slot;
}

static int window_format(uint32_t hdc)
{
    uint32_t hwnd = hwnd_of(hdc);
    pthread_mutex_lock(&lock);
    struct window *w = hwnd ? window(hwnd, 0) : 0;
    int f = w ? w->format : 0;
    pthread_mutex_unlock(&lock);
    return f;
}

/* A surface of window `hwnd` for this thread (lock held). */
static struct wsurface *surface_for(uint32_t hwnd, EGLConfig cfg, int single, struct current *me)
{
    struct wsurface *free_slot = 0;
    for (int i = 0; i < MAX_WSURFACES; i++) {
        struct wsurface *s = &wsurfaces[i];
        if (!s->surf)
            continue;
        if (s->hwnd == hwnd && (s->owner == me || !s->owner)) {
            if (s->cfg == cfg && s->single == single)
                return s;
            if (s->owner == me)
                eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            eglDestroySurface(dpy, s->surf);
            s->surf = 0;
        } else if (!s->owner && !WinIsWindow(0, s->hwnd)) {
            eglDestroySurface(dpy, s->surf);
            s->surf = 0;
        }
    }
    for (int i = 0; i < MAX_WSURFACES && !free_slot; i++)
        if (!wsurfaces[i].surf)
            free_slot = &wsurfaces[i];
    if (!free_slot)
        return 0;
    EGLSurface surf = eglCreateWindowSurface(dpy, cfg, (EGLNativeWindowType)(uintptr_t)hwnd, 0);
    if (surf == EGL_NO_SURFACE) {
        ogl_log("wglMakeCurrent: eglCreateWindowSurface failed (%#x)", eglGetError());
        return 0;
    }
    if (single)
        eglSurfaceAttrib(dpy, surf, EGL_SWAP_BEHAVIOR, EGL_BUFFER_PRESERVED);
    *free_slot = (struct wsurface){hwnd, surf, cfg, single, 0};
    return free_slot;
}

static struct wcontext *context(uint32_t h)
{
    uint32_t i = h - HGLRC_TAG - 1;
    return i < MAX_WCONTEXTS && contexts[i].ctx ? &contexts[i] : 0;
}

static void describe(int f, struct pfd *p)
{
    const struct visualconfig *v = &visuals[f - 1];
    memset(p, 0, sizeof *p);
    p->nSize = sizeof *p;
    p->nVersion = 1;
    p->dwFlags = PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL |
                 (v->doubleBuffer ? PFD_DOUBLEBUFFER | PFD_SWAP_EXCHANGE : PFD_SUPPORT_GDI);
    p->iPixelType = v->rgba ? PFD_TYPE_RGBA : PFD_TYPE_COLORINDEX;
    p->cColorBits = v->rgba ? v->redSize + v->greenSize + v->blueSize + v->alphaSize : v->bufferSize;
    p->cRedBits = v->redSize;
    p->cRedShift = v->greenSize + v->blueSize;
    p->cGreenBits = v->greenSize;
    p->cGreenShift = v->blueSize;
    p->cBlueBits = v->blueSize;
    p->cBlueShift = 0;
    p->cAlphaBits = v->alphaSize;
    p->cAlphaShift = v->alphaSize ? v->redSize + v->greenSize + v->blueSize : 0;
    p->cDepthBits = v->depthSize;
    p->cStencilBits = v->stencilSize;
}

uint32_t ogl_wglDescribePixelFormat(uint32_t hdc, uint32_t f, uint32_t n, uintptr_t ppfd)
{
    (void)hdc;
    if (!init())
        return 0;
    if (ppfd) {
        if (f < 1 || (int)f > nformats || n < sizeof(struct pfd))
            return 0;
        describe(f, P(ppfd));
    }
    return nformats;
}

uint32_t ogl_wglChoosePixelFormat(uint32_t hdc, uintptr_t ppfd)
{
    (void)hdc;
    if (!init() || !ppfd)
        return 0;
    const struct pfd *want = P(ppfd);
    int dbl = (want->dwFlags & PFD_DOUBLEBUFFER) != 0;
    int any_dbl = (want->dwFlags & PFD_DOUBLEBUFFER_DONTCARE) != 0;
    int any_depth = (want->dwFlags & PFD_DEPTH_DONTCARE) != 0;
    /* Of those with the buffering and at least the depth, stencil and
     * alpha asked for, the one with least of what was not asked for;
     * failing the buffering, the other buffering. */
    int best = 0, best_score = 0;
    for (int pass = 0; pass < 2 && !best; pass++) {
        for (int f = 1; f <= nformats; f++) {
            const struct visualconfig *v = &visuals[f - 1];
            if (!any_dbl && (int)v->doubleBuffer != (pass ? !dbl : dbl))
                continue;
            if ((want->iPixelType == PFD_TYPE_COLORINDEX) != !v->rgba)
                continue;
            if (v->depthSize < (want->cDepthBits ? 1 : 0) || v->stencilSize < want->cStencilBits ||
                v->alphaSize < want->cAlphaBits)
                continue;
            int score = (want->cAlphaBits ? 0 : v->alphaSize) + (want->cStencilBits ? 0 : v->stencilSize) +
                        (want->cDepthBits || any_depth ? 0 : v->depthSize);
            if (!best || score < best_score) {
                best = f;
                best_score = score;
            }
        }
    }
    TRACE("ChoosePixelFormat(flags %#x depth %u stencil %u alpha %u): %d", want->dwFlags, want->cDepthBits,
          want->cStencilBits, want->cAlphaBits, best);
    return best;
}

uint32_t ogl_wglGetPixelFormat(uint32_t hdc)
{
    return window_format(hdc);
}

uint32_t ogl_wglSetPixelFormat(uint32_t hdc, uint32_t f, uintptr_t ppfd)
{
    (void)ppfd;
    uint32_t hwnd = hwnd_of(hdc);
    if (!init() || !hwnd || f < 1 || (int)f > nformats) {
        ogl_log("SetPixelFormat(%#x, %u): no window or no such format", hdc, f);
        return 0;
    }
    pthread_mutex_lock(&lock);
    struct window *w = window(hwnd, 1);
    int ok = w && (!w->format || w->format == (int)f);
    if (ok)
        w->format = f;
    pthread_mutex_unlock(&lock);
    TRACE("SetPixelFormat(%#x: window %#x, %u): %d", hdc, hwnd, f, ok);
    return ok;
}

static uint32_t create(uint32_t hdc, uint32_t share, const EGLint *attribs)
{
    int f = window_format(hdc);
    if (!init() || !f) {
        ogl_log("wglCreateContext(%#x): the window has no pixel format", hdc);
        return 0;
    }
    pthread_mutex_lock(&lock);
    struct wcontext *s = share ? context(share) : 0;
    uint32_t h = 0;
    for (int i = 0; i < MAX_WCONTEXTS; i++) {
        if (contexts[i].ctx)
            continue;
        eglBindAPI(EGL_OPENGL_API);
        EGLContext c = eglCreateContext(dpy, configs[f - 1], s ? s->ctx : EGL_NO_CONTEXT, attribs);
        if (c == EGL_NO_CONTEXT) {
            ogl_log("wglCreateContext: eglCreateContext failed (%#x)", eglGetError());
            break;
        }
        contexts[i] = (struct wcontext){c, f, 0, {EGL_NONE}};
        if (!visuals[f - 1].rgba)
            ogl_ci_add(c);
        for (int k = 0; attribs && k < 15 && attribs[k] != EGL_NONE; k++) {
            contexts[i].attribs[k] = attribs[k];
            contexts[i].attribs[k + 1] = EGL_NONE;
        }
        h = HGLRC_TAG + i + 1;
        break;
    }
    pthread_mutex_unlock(&lock);
    TRACE("wglCreateContext(%#x, format %d): %#x", hdc, f, h);
    return h;
}

uint32_t ogl_wglCreateContext(uint32_t hdc)
{
    return create(hdc, 0, 0);
}

uint32_t ogl_wglCreateLayerContext(uint32_t hdc, uint32_t layer)
{
    return layer ? 0 : create(hdc, 0, 0);
}

uint32_t ogl_wglCreateContextAttribsARB(uint32_t hdc, uint32_t share, uintptr_t pattribs)
{
    EGLint e[16];
    int n = 0;
    const int32_t *a = P(pattribs);
    for (int i = 0; a && a[i] && i < 32; i += 2) {
        switch (a[i]) {
        case WGL_CONTEXT_MAJOR_VERSION_ARB: e[n++] = EGL_CONTEXT_MAJOR_VERSION; e[n++] = a[i + 1]; break;
        case WGL_CONTEXT_MINOR_VERSION_ARB: e[n++] = EGL_CONTEXT_MINOR_VERSION; e[n++] = a[i + 1]; break;
        case WGL_CONTEXT_PROFILE_MASK_ARB: e[n++] = EGL_CONTEXT_OPENGL_PROFILE_MASK; e[n++] = a[i + 1]; break;
        case WGL_CONTEXT_FLAGS_ARB:
            /* EGL_KHR_create_context's flags are WGL's. */
            e[n++] = EGL_CONTEXT_FLAGS_KHR;
            e[n++] = a[i + 1] & (WGL_CONTEXT_DEBUG_BIT_ARB | WGL_CONTEXT_FORWARD_COMPATIBLE_BIT_ARB);
            break;
        case WGL_CONTEXT_LAYER_PLANE_ARB:
            if (a[i + 1])
                return 0;
            break;
        default:
            ogl_log("wglCreateContextAttribsARB: attribute %#x left out", a[i]);
        }
        if (n > 11)
            break;
    }
    e[n] = EGL_NONE;
    return create(hdc, share, e);
}

static void release(struct current *c)
{
    eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    disown(c);
    *c = (struct current){0};
}

uint32_t ogl_wglDeleteContext(uint32_t h)
{
    struct current *me = cur();
    pthread_mutex_lock(&lock);
    struct wcontext *c = context(h);
    if (c) {
        if (me->hglrc == h)
            release(me);
        else
            for (int i = 0; i < MAX_WSURFACES; i++)
                if (wsurfaces[i].owner && wsurfaces[i].owner->hglrc == h)
                    ogl_log("wglDeleteContext(%#x): current on another thread", h);
        ogl_ci_remove(c->ctx);
        eglDestroyContext(dpy, c->ctx);
        c->ctx = 0;
    }
    pthread_mutex_unlock(&lock);
    TRACE("wglDeleteContext(%#x): %d", h, c != 0);
    return c != 0;
}

static uint32_t make_current(uint32_t draw, uint32_t read, uint32_t h)
{
    struct current *me = cur();
    if (!h) {
        if (dpy != EGL_NO_DISPLAY) {
            pthread_mutex_lock(&lock);
            release(me);
            pthread_mutex_unlock(&lock);
        }
        return 1;
    }
    uint32_t hwnd = hwnd_of(draw);
    pthread_mutex_lock(&lock);
    struct wcontext *c = context(h);
    EGLBoolean ok = EGL_FALSE;
    if (c && hwnd) {
        const struct visualconfig *v = &visuals[c->format - 1];
        struct wsurface *s = surface_for(hwnd, configs[c->format - 1], !v->doubleBuffer, me);
        if (s)
            ok = eglMakeCurrent(dpy, s->surf, s->surf, c->ctx);
        if (ok) {
            c->used = 1;
            disown(me);
            s->owner = me;
            *me = (struct current){h, draw, read, hwnd, s->surf, !v->doubleBuffer};
        }
    }
    pthread_mutex_unlock(&lock);
    if (!ok)
        ogl_log("wglMakeCurrent(%#x: window %#x, %#x) failed (%#x)", draw, hwnd, h, eglGetError());
    TRACE("wglMakeCurrent(%#x: window %#x, %#x): %d", draw, hwnd, h, ok);
    return ok;
}

uint32_t ogl_wglMakeCurrent(uint32_t hdc, uint32_t h)
{
    return make_current(hdc, hdc, h);
}

uint32_t ogl_wglMakeContextCurrentARB(uint32_t draw, uint32_t read, uint32_t h)
{
    return make_current(draw, read, h);
}

uint32_t ogl_wglGetCurrentContext(void)
{
    return cur()->hglrc;
}

uint32_t ogl_wglGetCurrentDC(void)
{
    return cur()->hdc;
}

uint32_t ogl_wglGetCurrentReadDCARB(void)
{
    return cur()->read_hdc;
}

uint32_t ogl_wglSwapBuffers(uint32_t hdc)
{
    struct current *me = cur();
    uint32_t hwnd = hwnd_of(hdc);
    if (me->hglrc && me->hwnd == hwnd) {
        present(hdc, hwnd);
        return eglSwapBuffers(dpy, me->surf);
    }
    ogl_log("SwapBuffers(%#x): not the thread's current window", hdc);
    return 0;
}

uint32_t ogl_wglSwapLayerBuffers(uint32_t hdc, uint32_t planes)
{
    return (planes & 1) ? ogl_wglSwapBuffers(hdc) : 0;
}

uint32_t ogl_wglSwapMultipleBuffers(uint32_t n, uintptr_t list)
{
    /* WGLSWAP: an HDC (64 bits for a 64-bit program) and the planes. */
    const uint32_t *w = P(list);
    int k = ogl_w64 ? 2 : 1;
    uint32_t done = 0;
    for (uint32_t i = 0; w && i < n; i++)
        if (ogl_wglSwapLayerBuffers(w[2 * k * i], w[2 * k * i + k]))
            done |= 1u << i;
    return done;
}

void ogl_wgl_show_single(void)
{
    struct current *me = cur();
    if (me->hglrc && me->single) {
        present(me->hdc, me->hwnd);
        eglSwapBuffers(dpy, me->surf);
    }
}

uint32_t ogl_wglShareLists(uint32_t a, uint32_t b)
{
    pthread_mutex_lock(&lock);
    struct wcontext *s = context(a), *d = context(b);
    int ok = 0;
    /* EGL shares when a context is made: one never current yet is made
     * again sharing. */
    if (s && d && !d->used) {
        eglBindAPI(EGL_OPENGL_API);
        EGLContext c = eglCreateContext(dpy, configs[d->format - 1], s->ctx, d->attribs[0] == EGL_NONE ? 0 : d->attribs);
        if (c != EGL_NO_CONTEXT) {
            if (ogl_ci_is(d->ctx)) {
                ogl_ci_remove(d->ctx);
                ogl_ci_add(c);
            }
            eglDestroyContext(dpy, d->ctx);
            d->ctx = c;
            ok = 1;
        }
    }
    pthread_mutex_unlock(&lock);
    if (!ok)
        ogl_log("wglShareLists(%#x, %#x): not possible", a, b);
    return ok;
}

uint32_t ogl_wglCopyContext(uint32_t a, uint32_t b, uint32_t mask)
{
    ogl_log("wglCopyContext(%#x, %#x, %#x): not supported", a, b, mask);
    return 0;
}

uint32_t ogl_wglDescribeLayerPlane(uint32_t hdc, uint32_t f, uint32_t layer, uint32_t n, uintptr_t p)
{
    (void)hdc, (void)f, (void)layer, (void)n, (void)p;
    return 0;
}

uint32_t ogl_wglSetLayerPaletteEntries(uint32_t hdc, uint32_t layer, uint32_t start, uint32_t n, uintptr_t p)
{
    (void)hdc, (void)layer, (void)start, (void)n, (void)p;
    return 0;
}

uint32_t ogl_wglGetLayerPaletteEntries(uint32_t hdc, uint32_t layer, uint32_t start, uint32_t n, uintptr_t p)
{
    (void)hdc, (void)layer, (void)start, (void)n, (void)p;
    return 0;
}

uint32_t ogl_wglRealizeLayerPalette(uint32_t hdc, uint32_t layer, uint32_t realize)
{
    (void)hdc, (void)layer, (void)realize;
    return 0;
}

uint32_t ogl_wglGetExtensionsStringARB(uint32_t hdc)
{
    (void)hdc;
    return R(extensions);
}

uint32_t ogl_wglGetExtensionsStringEXT(void)
{
    return R(extensions);
}

static int swap_interval = 1;

uint32_t ogl_wglSwapIntervalEXT(uint32_t n)
{
    if (!cur()->hglrc)
        return 0;
    swap_interval = n;
    return eglSwapInterval(dpy, n);
}

uint32_t ogl_wglGetSwapIntervalEXT(void)
{
    return swap_interval;
}

/* WGL_ARB_pixel_format: one attribute of format f; 0 if there is no
 * such attribute. */
static int attribute(int f, int32_t name, int32_t *value)
{
    const struct visualconfig *v = &visuals[f - 1];
    int32_t x;
    switch (name) {
    case WGL_NUMBER_PIXEL_FORMATS_ARB: x = nformats; break;
    case WGL_DRAW_TO_WINDOW_ARB: x = 1; break;
    case WGL_SUPPORT_OPENGL_ARB: x = 1; break;
    case WGL_SUPPORT_GDI_ARB: x = !v->doubleBuffer; break;
    case WGL_DOUBLE_BUFFER_ARB: x = v->doubleBuffer; break;
    case WGL_ACCELERATION_ARB: x = WGL_FULL_ACCELERATION_ARB; break;
    case WGL_SWAP_METHOD_ARB: x = v->doubleBuffer ? WGL_SWAP_EXCHANGE_ARB : WGL_SWAP_UNDEFINED_ARB; break;
    case WGL_PIXEL_TYPE_ARB: x = v->rgba ? WGL_TYPE_RGBA_ARB : WGL_TYPE_COLORINDEX_ARB; break;
    case WGL_COLOR_BITS_ARB: x = v->rgba ? v->redSize + v->greenSize + v->blueSize + v->alphaSize : v->bufferSize; break;
    case WGL_RED_BITS_ARB: x = v->redSize; break;
    case WGL_RED_SHIFT_ARB: x = v->greenSize + v->blueSize; break;
    case WGL_GREEN_BITS_ARB: x = v->greenSize; break;
    case WGL_GREEN_SHIFT_ARB: x = v->blueSize; break;
    case WGL_BLUE_BITS_ARB: x = v->blueSize; break;
    case WGL_ALPHA_BITS_ARB: x = v->alphaSize; break;
    case WGL_ALPHA_SHIFT_ARB: x = v->alphaSize ? v->redSize + v->greenSize + v->blueSize : 0; break;
    case WGL_DEPTH_BITS_ARB: x = v->depthSize; break;
    case WGL_STENCIL_BITS_ARB: x = v->stencilSize; break;
    case WGL_DRAW_TO_BITMAP_ARB: case WGL_NEED_PALETTE_ARB: case WGL_NEED_SYSTEM_PALETTE_ARB:
    case WGL_SWAP_LAYER_BUFFERS_ARB: case WGL_NUMBER_OVERLAYS_ARB: case WGL_NUMBER_UNDERLAYS_ARB:
    case WGL_TRANSPARENT_ARB: case WGL_SHARE_DEPTH_ARB: case WGL_SHARE_STENCIL_ARB: case WGL_SHARE_ACCUM_ARB:
    case WGL_STEREO_ARB: case WGL_BLUE_SHIFT_ARB: case WGL_ACCUM_BITS_ARB: case WGL_ACCUM_RED_BITS_ARB:
    case WGL_ACCUM_GREEN_BITS_ARB: case WGL_ACCUM_BLUE_BITS_ARB: case WGL_ACCUM_ALPHA_BITS_ARB:
    case WGL_AUX_BUFFERS_ARB: case WGL_SAMPLE_BUFFERS_ARB: case WGL_SAMPLES_ARB:
    case WGL_FRAMEBUFFER_SRGB_CAPABLE_ARB:
        x = 0;
        break;
    default:
        return 0;
    }
    *value = x;
    return 1;
}

uint32_t ogl_wglGetPixelFormatAttribivARB(uint32_t hdc, uint32_t f, uint32_t layer, uint32_t n, uintptr_t names,
                                          uintptr_t values)
{
    (void)hdc;
    if (!init() || layer || (f < 1 && !(n == 1 && ((int32_t *)P(names))[0] == WGL_NUMBER_PIXEL_FORMATS_ARB)))
        return 0;
    const int32_t *at = P(names);
    int32_t *out = P(values);
    for (uint32_t i = 0; i < n; i++) {
        if (at[i] == WGL_NUMBER_PIXEL_FORMATS_ARB) {
            out[i] = nformats;
            continue;
        }
        if ((int)f > nformats || !attribute(f, at[i], &out[i]))
            return 0;
    }
    return 1;
}

uint32_t ogl_wglGetPixelFormatAttribfvARB(uint32_t hdc, uint32_t f, uint32_t layer, uint32_t n, uintptr_t names,
                                          uintptr_t values)
{
    int32_t tmp[64];
    if (n > 64 || !ogl_wglGetPixelFormatAttribivARB(hdc, f, layer, n, names, (uintptr_t)tmp))
        return 0;
    float *out = P(values);
    for (uint32_t i = 0; i < n; i++)
        out[i] = tmp[i];
    return 1;
}

/* Attributes asked for at least (sizes) rather than exactly. */
static int at_least(int32_t name)
{
    return name == WGL_COLOR_BITS_ARB || (name >= WGL_RED_BITS_ARB && name <= WGL_AUX_BUFFERS_ARB) ||
           name == WGL_SAMPLES_ARB || name == WGL_SAMPLE_BUFFERS_ARB;
}

uint32_t ogl_wglChoosePixelFormatARB(uint32_t hdc, uintptr_t iattr, uintptr_t fattr, uint32_t max, uintptr_t formats,
                                     uintptr_t pcount)
{
    (void)hdc;
    if (!init())
        return 0;
    const int32_t *ia = P(iattr);
    const float *fa = P(fattr);
    int order[64], score[64], n = 0;
    /* No WGL_PIXEL_TYPE_ARB: RGBA. */
    int typed = 0;
    for (int i = 0; ia && ia[i] && i < 64; i += 2)
        typed |= ia[i] == WGL_PIXEL_TYPE_ARB;
    for (int f = 1; f <= nformats && n < 64; f++) {
        int ok = typed || visuals[f - 1].rgba, extra = 0;
        int want_alpha = 0, want_depth = 0, want_stencil = 0;
        for (int pass = 0; pass < 2 && ok; pass++) {
            for (int i = 0; ok && i < 64; i += 2) {
                int32_t name, want;
                if (pass == 0) {
                    if (!ia || !ia[i])
                        break;
                    name = ia[i];
                    want = ia[i + 1];
                } else {
                    if (!fa || !fa[i])
                        break;
                    name = (int32_t)fa[i];
                    want = (int32_t)fa[i + 1];
                }
                int32_t have;
                if (!attribute(f, name, &have)) {
                    ok = 0;
                    break;
                }
                if (name == WGL_ACCELERATION_ARB && want == WGL_GENERIC_ACCELERATION_ARB)
                    ok = 0;
                else if (name == WGL_SWAP_METHOD_ARB || name == WGL_ACCELERATION_ARB)
                    ok = name != WGL_ACCELERATION_ARB || have == want;
                else if (at_least(name))
                    ok = have >= want;
                else
                    ok = have == want;
                want_alpha |= name == WGL_ALPHA_BITS_ARB && want > 0;
                want_depth |= name == WGL_DEPTH_BITS_ARB && want > 0;
                want_stencil |= name == WGL_STENCIL_BITS_ARB && want > 0;
            }
        }
        if (!ok)
            continue;
        const struct visualconfig *v = &visuals[f - 1];
        extra = (want_alpha ? 0 : v->alphaSize) + (want_depth ? 0 : v->depthSize) + (want_stencil ? 0 : v->stencilSize);
        int k = n++;
        while (k > 0 && score[k - 1] > extra) {
            order[k] = order[k - 1];
            score[k] = score[k - 1];
            k--;
        }
        order[k] = f;
        score[k] = extra;
    }
    int32_t *out = P(formats);
    uint32_t m = 0;
    for (int i = 0; i < n && m < max; i++)
        out[m++] = order[i];
    if (pcount)
        *(uint32_t *)P(pcount) = m;
    TRACE("wglChoosePixelFormatARB: %u formats, first %d", m, m ? out[0] : 0);
    return 1;
}

/* What wglGetProcAddress may give: GL's commands that Mesa has and the
 * WGL extensions here. */
uint32_t ogl_w32_has(uintptr_t pname)
{
    const char *name = (const char *)pname;
    if (!name)
        return 0;
    if (!strncmp(name, "wgl", 3))
        return 1;
    return ogl_proc(name) != 0;
}

/* GL_KHR_debug's callback into the program (APIENTRY). */
static uintptr_t debug_fn, debug_user;

static void debug_thunk(GLenum source, GLenum type, GLuint id, GLenum severity, GLsizei length,
                        const GLchar *message, const void *user)
{
    (void)user;
    uint64_t a[7] = {source, type, id, severity, (uint32_t)length, ogl_ptr(message, __func__), debug_user};
    if (debug_fn)
        ogl_callback(debug_fn, a, 7);
}

void ogl_glDebugMessageCallback(uintptr_t fn, uintptr_t user)
{
    static PFNGLDEBUGMESSAGECALLBACKPROC f;
    if (!f && !(f = (PFNGLDEBUGMESSAGECALLBACKPROC)ogl_proc("glDebugMessageCallback")))
        return;
    debug_fn = fn;
    debug_user = user;
    f(fn ? debug_thunk : 0, 0);
}

void ogl_glDebugMessageCallbackARB(uintptr_t fn, uintptr_t user)
{
    ogl_glDebugMessageCallback(fn, user);
}
