/* PGL, OS/2's binding of OpenGL to PM windows, on EGL (docs/GPU.md,
 * "PGL").
 *
 * Visual configurations are EGL's configs that desktop GL draws into a
 * window, double- and single-buffered, each saying it has a depth and
 * stencil buffer, a depth buffer alone, or neither: programs (LIBTK)
 * look for exactly what they asked for. The surfaces have both anyway. A single-buffered window's surface keeps its buffer
 * (EGL_BUFFER_PRESERVED) and is shown when the program flushes (glFlush,
 * glFinish), as a single-buffered window shows drawing as it is done.
 * Contexts are EGL contexts (compatibility profile); HGCs are small
 * numbers. The current context is the process's, as OS/2's PGL has it
 * (IBM's LIBTK makes it current on one thread and draws on another):
 * every GL and GLU call first makes it current on the calling thread if
 * it is not (ogl_bind), taking it from the thread that had it (EGL.DLL
 * allows that when RS2_EGL_MIGRATE_CONTEXTS is set, as OGL64 does). Each window gets one EGL surface, made on its first
 * pglMakeCurrent. Color index visuals, stereo, overlays and auxiliary
 * buffers are not offered; accumulation buffers are accepted but not
 * there (Mesa's Gallium drivers have none). */

#include "ogl64.h"

#include <pthread.h>
#include <stdlib.h>

/* VISUALCONFIG as 32-bit programs see it (all fields 4 bytes). */
struct visualconfig {
    uint32_t vid;
    uint32_t rgba;
    int32_t redSize, greenSize, blueSize, alphaSize;
    uint32_t redMask, greenMask, blueMask;
    int32_t accumRedSize, accumGreenSize, accumBlueSize, accumAlphaSize;
    uint32_t doubleBuffer;
    uint32_t stereo;
    int32_t bufferSize;
    int32_t depthSize;
    int32_t stencilSize;
    int32_t auxBuffers;
    int32_t level;
    uint32_t reserved;
    uint32_t next;
};
_Static_assert(sizeof(struct visualconfig) == 88, "VISUALCONFIG");

enum {
    PGL_USE_GL = 1, PGL_BUFFER_SIZE, PGL_LEVEL, PGL_RGBA, PGL_DOUBLEBUFFER, PGL_STEREO, PGL_AUX_BUFFERS,
    PGL_RED_SIZE, PGL_GREEN_SIZE, PGL_BLUE_SIZE, PGL_ALPHA_SIZE, PGL_DEPTH_SIZE, PGL_STENCIL_SIZE,
    PGL_ACCUM_RED_SIZE, PGL_ACCUM_GREEN_SIZE, PGL_ACCUM_BLUE_SIZE, PGL_ACCUM_ALPHA_SIZE, PGL_SINGLEBUFFER
};

#define MAX_VISUALS 32
#define MAX_CONTEXTS 64
#define MAX_SURFACES 64

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static EGLDisplay dpy = EGL_NO_DISPLAY;
/* The visuals (MAX_VISUALS), then pglQueryConfigs' list. Programs free
 * what PGL gives them with their C library's free (IBM's LIBTK: VisualAge
 * C++'s, which reads the word before the block and leaves alone blocks
 * that are not its own): each has such a word before it, pointing to a
 * word that is not VisualAge's heap signature. */
struct block {
    uint32_t guard[4];
    struct visualconfig v[MAX_VISUALS];
    uint32_t guard2[4];
    uint32_t list[MAX_VISUALS + 1];
};
static struct block *block;
static struct visualconfig *visuals;
static EGLConfig configs[MAX_VISUALS];
static int nvisuals;

static struct context {
    EGLContext ctx;
    EGLConfig cfg;
    int single;
    uint32_t hwnd;
} contexts[MAX_CONTEXTS];

static struct surface {
    uint32_t hwnd;
    EGLSurface surf;
    EGLConfig cfg;
    int single;
} surfaces[MAX_SURFACES];

/* The process's current context and its window's surface. */
static struct context *volatile proc_ctx;
static EGLSurface proc_surf = EGL_NO_SURFACE;

void ogl_bind(void)
{
    struct context *c = proc_ctx;
    if (!c || eglGetCurrentContext() == c->ctx)
        return;
    pthread_mutex_lock(&lock);
    c = proc_ctx;
    if (c && !eglMakeCurrent(dpy, proc_surf, proc_surf, c->ctx))
        ogl_log("the current context cannot move to this thread (%#x)", eglGetError());
    pthread_mutex_unlock(&lock);
    TRACE("the current context moves to this thread");
}

/* EGL and the visuals, once. */
static int init(void)
{
    if (dpy != EGL_NO_DISPLAY)
        return 1;
    EGLDisplay d = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    if (d == EGL_NO_DISPLAY || !eglInitialize(d, 0, 0)) {
        ogl_log("no EGL display (%#x)", eglGetError());
        return 0;
    }
    static const EGLint want[] = {EGL_SURFACE_TYPE, EGL_WINDOW_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT,
                                  EGL_COLOR_BUFFER_TYPE, EGL_RGB_BUFFER, EGL_NONE};
    EGLConfig found[4];
    EGLint n = 0;
    eglChooseConfig(d, want, found, 4, &n);
    block = calloc(1, sizeof *block);
    if (!block || n <= 0) {
        ogl_log("no EGL configs for OpenGL in windows");
        return 0;
    }
    for (int i = 0; i < 4; i++) {
        block->guard[i] = ogl_ptr32(&block->guard[0], "");
        block->guard2[i] = ogl_ptr32(&block->guard2[0], "");
    }
    visuals = block->v;
    static const int ds[3][2] = {{24, 8}, {24, 0}, {0, 0}};
    for (int i = 0; i < n; i++) {
        EGLint r, g, b, a, depth, stencil, size;
        eglGetConfigAttrib(d, found[i], EGL_RED_SIZE, &r);
        eglGetConfigAttrib(d, found[i], EGL_GREEN_SIZE, &g);
        eglGetConfigAttrib(d, found[i], EGL_BLUE_SIZE, &b);
        eglGetConfigAttrib(d, found[i], EGL_ALPHA_SIZE, &a);
        eglGetConfigAttrib(d, found[i], EGL_DEPTH_SIZE, &depth);
        eglGetConfigAttrib(d, found[i], EGL_STENCIL_SIZE, &stencil);
        eglGetConfigAttrib(d, found[i], EGL_BUFFER_SIZE, &size);
        for (int single = 0; single < 2; single++) {
            for (int k = 0; k < 3 && nvisuals < MAX_VISUALS; k++) {
                if (ds[k][0] > depth || ds[k][1] > stencil)
                    continue;
                struct visualconfig *v = &visuals[nvisuals];
                v->vid = nvisuals + 1;
                v->rgba = 1;
                v->redSize = r;
                v->greenSize = g;
                v->blueSize = b;
                v->alphaSize = a;
                v->redMask = ((1u << r) - 1) << (g + b);
                v->greenMask = ((1u << g) - 1) << b;
                v->blueMask = (1u << b) - 1;
                v->doubleBuffer = !single;
                v->bufferSize = size;
                v->depthSize = ds[k][0];
                v->stencilSize = ds[k][1];
                configs[nvisuals] = found[i];
                nvisuals++;
            }
        }
    }
    for (int i = 0; i + 1 < nvisuals; i++)
        visuals[i].next = ogl_ptr32(&visuals[i + 1], "VISUALCONFIG");
    for (int i = 0; i < nvisuals; i++)
        block->list[i] = ogl_ptr32(&visuals[i], "VISUALCONFIG");
    dpy = d;
    return 1;
}

static struct visualconfig *visual(uint32_t p)
{
    for (int i = 0; i < nvisuals; i++)
        if (ogl_ptr32(&visuals[i], "") == p || (p && ((struct visualconfig *)P(p))->vid == visuals[i].vid))
            return &visuals[i];
    return 0;
}

uint32_t ogl_pglQueryConfigs(uint32_t hab)
{
    (void)hab;
    pthread_mutex_lock(&lock);
    int ok = init();
    pthread_mutex_unlock(&lock);
    return ok ? ogl_ptr32(block->list, "pglQueryConfigs") : 0;
}

uint32_t ogl_pglChooseConfig(uint32_t hab, uint32_t attribs)
{
    (void)hab;
    pthread_mutex_lock(&lock);
    int ok = init();
    pthread_mutex_unlock(&lock);
    if (!ok)
        return 0;
    int rgba = 0, dbl = 0, stereo = 0, level = 0, aux = 0;
    int r = 0, g = 0, b = 0, a = 0, depth = 0, stencil = 0, size = 0;
    const int32_t *at = P(attribs);
    for (int i = 0; at && at[i] && i < 64; i++) {
        switch (at[i]) {
        case PGL_USE_GL: break;
        case PGL_RGBA: rgba = 1; break;
        case PGL_DOUBLEBUFFER: dbl = 1; break;
        case PGL_SINGLEBUFFER: dbl = 0; break;
        case PGL_STEREO: stereo = 1; break;
        case PGL_BUFFER_SIZE: size = at[++i]; break;
        case PGL_LEVEL: level = at[++i]; break;
        case PGL_AUX_BUFFERS: aux = at[++i]; break;
        case PGL_RED_SIZE: r = at[++i]; break;
        case PGL_GREEN_SIZE: g = at[++i]; break;
        case PGL_BLUE_SIZE: b = at[++i]; break;
        case PGL_ALPHA_SIZE: a = at[++i]; break;
        case PGL_DEPTH_SIZE: depth = at[++i]; break;
        case PGL_STENCIL_SIZE: stencil = at[++i]; break;
        case PGL_ACCUM_RED_SIZE: case PGL_ACCUM_GREEN_SIZE: case PGL_ACCUM_BLUE_SIZE: case PGL_ACCUM_ALPHA_SIZE:
            i++;
            break;
        default:
            ogl_log("pglChooseConfig: unknown attribute %d", at[i]);
            return 0;
        }
    }
    if (!rgba || stereo || level || aux > 0) {
        ogl_log("pglChooseConfig: no such visual (%s%s%s%s)", rgba ? "" : "color index ", stereo ? "stereo " : "",
                level ? "overlay " : "", aux > 0 ? "aux buffers" : "");
        return 0;
    }
    /* Of those that have what was asked for, the one with least of what
     * was not asked for (alpha, depth, stencil). */
    struct visualconfig *best = 0;
    int best_extra = 0;
    for (int i = 0; i < nvisuals; i++) {
        struct visualconfig *v = &visuals[i];
        if ((int)v->doubleBuffer != dbl || v->redSize < r || v->greenSize < g || v->blueSize < b || v->alphaSize < a ||
            v->depthSize < depth || v->stencilSize < stencil || v->bufferSize < size)
            continue;
        int extra = (a ? 0 : v->alphaSize) + (depth ? 0 : v->depthSize) + (stencil ? 0 : v->stencilSize);
        if (!best || extra < best_extra) {
            best = v;
            best_extra = extra;
        }
    }
    TRACE("pglChooseConfig: rgba %d double %d depth %d stencil %d alpha %d: visual %u", rgba, dbl, depth, stencil, a,
          best ? best->vid : 0);
    return best ? ogl_ptr32(best, "pglChooseConfig") : 0;
}

static struct context *context(uint32_t hgc)
{
    return hgc >= 1 && hgc <= MAX_CONTEXTS && contexts[hgc - 1].ctx ? &contexts[hgc - 1] : 0;
}

uint32_t ogl_pglCreateContext(uint32_t hab, uint32_t vc, uint32_t share, uint32_t direct)
{
    (void)hab;
    (void)direct;
    pthread_mutex_lock(&lock);
    uint32_t h = 0;
    struct visualconfig *v = init() ? visual(vc) : 0;
    struct context *s = context(share);
    for (int i = 0; v && i < MAX_CONTEXTS; i++) {
        if (contexts[i].ctx)
            continue;
        EGLConfig cfg = configs[v - visuals];
        eglBindAPI(EGL_OPENGL_API);
        EGLContext c = eglCreateContext(dpy, cfg, s ? s->ctx : EGL_NO_CONTEXT, 0);
        if (c == EGL_NO_CONTEXT) {
            ogl_log("pglCreateContext: eglCreateContext failed (%#x)", eglGetError());
            break;
        }
        contexts[i] = (struct context){c, cfg, !v->doubleBuffer, 0};
        h = i + 1;
        break;
    }
    pthread_mutex_unlock(&lock);
    TRACE("pglCreateContext(visual %u): %u", v ? v->vid : 0, h);
    return h;
}

/* The surface of window `hwnd` for config `cfg` (made if needed). */
static struct surface *surface_for(uint32_t hwnd, EGLConfig cfg, int single)
{
    struct surface *free_slot = 0;
    for (int i = 0; i < MAX_SURFACES; i++) {
        struct surface *s = &surfaces[i];
        if (s->surf && s->hwnd == hwnd) {
            if (s->cfg == cfg && s->single == single)
                return s;
            if (eglGetCurrentSurface(EGL_DRAW) == s->surf)
                eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            eglDestroySurface(dpy, s->surf);
            s->surf = 0;
        }
        /* A window that is gone frees its surface. */
        if (s->surf && !WinIsWindow(0, s->hwnd) && eglGetCurrentSurface(EGL_DRAW) != s->surf) {
            eglDestroySurface(dpy, s->surf);
            s->surf = 0;
        }
        if (!s->surf && !free_slot)
            free_slot = s;
    }
    if (!free_slot)
        return 0;
    EGLSurface surf = eglCreateWindowSurface(dpy, cfg, (EGLNativeWindowType)(uintptr_t)hwnd, 0);
    if (surf == EGL_NO_SURFACE) {
        ogl_log("pglMakeCurrent: eglCreateWindowSurface failed (%#x)", eglGetError());
        return 0;
    }
    if (single)
        eglSurfaceAttrib(dpy, surf, EGL_SWAP_BEHAVIOR, EGL_BUFFER_PRESERVED);
    *free_slot = (struct surface){hwnd, surf, cfg, single};
    return free_slot;
}

uint32_t ogl_pglMakeCurrent(uint32_t hab, uint32_t hgc, uint32_t hwnd)
{
    (void)hab;
    if (dpy == EGL_NO_DISPLAY)
        return hgc == 0;
    if (hgc == 0) {
        pthread_mutex_lock(&lock);
        proc_ctx = 0;
        proc_surf = EGL_NO_SURFACE;
        pthread_mutex_unlock(&lock);
        return eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    }
    pthread_mutex_lock(&lock);
    struct context *c = context(hgc);
    struct surface *s = c && hwnd ? surface_for(hwnd, c->cfg, c->single) : 0;
    EGLBoolean ok = EGL_FALSE;
    if (c)
        ok = eglMakeCurrent(dpy, s ? s->surf : EGL_NO_SURFACE, s ? s->surf : EGL_NO_SURFACE, c->ctx);
    TRACE("pglMakeCurrent(%u, %#x): %d", hgc, hwnd, ok);
    if (ok) {
        c->hwnd = s ? hwnd : 0;
        proc_surf = s ? s->surf : EGL_NO_SURFACE;
        proc_ctx = c;
    }
    else
        ogl_log("pglMakeCurrent(%u, %#x) failed (%#x)", hgc, hwnd, eglGetError());
    pthread_mutex_unlock(&lock);
    return ok;
}

uint32_t ogl_pglDestroyContext(uint32_t hab, uint32_t hgc)
{
    (void)hab;
    pthread_mutex_lock(&lock);
    struct context *c = context(hgc);
    if (c) {
        if (eglGetCurrentContext() == c->ctx)
            eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
        if (proc_ctx == c) {
            proc_ctx = 0;
            proc_surf = EGL_NO_SURFACE;
        }
        eglDestroyContext(dpy, c->ctx);
        c->ctx = 0;
    }
    pthread_mutex_unlock(&lock);
    return c != 0;
}

static struct context *current(void)
{
    return proc_ctx;
}

uint32_t ogl_pglGetCurrentContext(uint32_t hab)
{
    (void)hab;
    struct context *c = current();
    return c ? (uint32_t)(c - contexts) + 1 : 0;
}

uint32_t ogl_pglGetCurrentWindow(uint32_t hab)
{
    (void)hab;
    struct context *c = current();
    return c ? c->hwnd : 0;
}

void ogl_pglSwapBuffers(uint32_t hab, uint32_t hwnd)
{
    (void)hab;
    struct context *c = current();
    TRACE("pglSwapBuffers(%#x)", hwnd);
    if (c && c->hwnd == hwnd) {
        ogl_bind();
        eglSwapBuffers(dpy, proc_surf);
    } else
        ogl_log("pglSwapBuffers(%#x): not the current window", hwnd);
}

/* A single-buffered window shows what was drawn. */
static void show_single(void)
{
    struct context *c = current();
    TRACE("flush: %s", c ? (c->single ? "shown" : "double-buffered") : "no context");
    if (c && c->single && c->hwnd)
        eglSwapBuffers(dpy, proc_surf);
}

void ogl_glFlush(void)
{
    glFlush();
    show_single();
}

void ogl_glFinish(void)
{
    glFinish();
    show_single();
}

uint32_t ogl_pglIsIndirect(uint32_t hab, uint32_t hgc)
{
    (void)hab;
    (void)hgc;
    return 0;
}

uint32_t ogl_pglCopyContext(uint32_t hab, uint32_t src, uint32_t dst, uint32_t mask)
{
    (void)hab;
    ogl_log("pglCopyContext(%u, %u, %#x): not supported", src, dst, mask);
    return 0;
}

uint32_t ogl_pglSelectColorIndexPalette(uint32_t hab, uint32_t hpal, uint32_t hgc)
{
    (void)hab;
    (void)hpal;
    (void)hgc;
    return 0;
}

uint32_t ogl_pglWaitGL(uint32_t hab)
{
    (void)hab;
    if (current())
        ogl_glFinish();
    return 0;
}

void ogl_pglWaitPM(uint32_t hab)
{
    (void)hab;
}

/* Nonzero: OpenGL is there (LIBTK gives up on 0). */
uint32_t ogl_pglQueryCapability(uint32_t hab)
{
    (void)hab;
    return 1;
}

void ogl_pglQueryVersion(uint32_t hab, uint32_t major, uint32_t minor)
{
    (void)hab;
    if (major)
        *(int32_t *)P(major) = 1;
    if (minor)
        *(int32_t *)P(minor) = 1;
}

uint32_t ogl_pglUseFont(uint32_t hab, uint32_t hps, uint32_t fattrs, uint32_t lcid, uint32_t first, uint32_t count,
                        uint32_t base)
{
    (void)hab;
    (void)hps;
    (void)fattrs;
    (void)lcid;
    ogl_log("pglUseFont(%u..%u -> %u): not supported yet", first, first + count, base);
    return 0;
}

uint32_t ogl_pglUsePMBitmapFont(uint32_t hab, uint32_t lcid, uint32_t first, uint32_t count, uint32_t base)
{
    (void)hab;
    (void)lcid;
    ogl_log("pglUsePMBitmapFont(%u..%u -> %u): not supported yet", first, first + count, base);
    return 0;
}

uint32_t ogl_pglGrabFrontBitmap(uint32_t hab, uint32_t phps, uint32_t phbm)
{
    (void)hab;
    (void)phps;
    (void)phbm;
    return 0;
}

uint32_t ogl_pglReleaseFrontBitmap(uint32_t hab)
{
    (void)hab;
    return 0;
}
