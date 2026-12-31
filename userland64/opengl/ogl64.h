/* OGL64.DLL (docs/GPU.md, "PGL"): what OS/2 programs reach through
 * OPENGL.DLL, in long mode: GL (Mesa's EGL.DLL), GLU (Mesa's GLU, built
 * in) and PGL (pgl.c, on EGL). */

#ifndef OGL64_H
#define OGL64_H

#define INCL_DOS
#define INCL_WIN
#define INCL_GPI
#include <os2.h>
#include <stdint.h>
#include <string.h>

#include <EGL/egl.h>
#include <GL/gl.h>
#include <GL/glu.h>

/* The caller's dwords as arguments (dispatch.c). */
static inline void *P(uintptr_t x) { return (void *)x; }
static inline float F(const uint32_t *a) { float f; memcpy(&f, a, 4); return f; }
static inline double D(const uint32_t *a) { double d; memcpy(&d, a, 8); return d; }
static inline uint64_t Q(const uint32_t *a) { uint64_t q; memcpy(&q, a, 8); return q; }
/* GL's other commands (eglGetProcAddress). */
void *ogl_proc(const char *name);
/* A 32-bit array of n pointers or pointer-sized integers, widened
 * (malloc'd; 0 for 0). */
void **ogl_ptrs(uint32_t p, uint32_t n);
intptr_t *ogl_iptrs(uint32_t p, uint32_t n);
/* A pointer for 32-bit code (0 and a message if it is above 4 GB). */
uint32_t ogl_ptr32(const void *p, const char *what);
#define R(x) ogl_ptr32((const void *)(x), __func__)

/* Call a 32-bit (_System) function with n dwords; its EAX. */
uint32_t ogl_call32(uint32_t target, const uint32_t *args, uint64_t n);
/* For the 64-bit W32GL.DLL (dispatch64.c): set when the program is a
 * 64-bit Win32 one; run f(a) on this thread's own stack (ogl64.c). */
extern int ogl_w64;
void ogl_w64_run(void (*f)(void *), void *a);
void *const *ogl_w64_start(const uintptr_t *user, uint32_t *n);
/* Call the program's function (or W32USER's) with n numbers or pointers,
 * dwords for a 32-bit program; its result. A pointer for that. */
uint64_t ogl_callback(uintptr_t f, const uint64_t *args, uint32_t n);
static inline uint64_t ogl_ptr(const void *p, const char *what) { return ogl_w64 ? (uintptr_t)p : ogl_ptr32(p, what); }
void ogl_log(const char *fmt, ...);
/* With OPENGL_TRACE set: PGL's calls and what they did. */
extern int ogl_tracing;
#define TRACE(...) do { if (ogl_tracing) ogl_log(__VA_ARGS__); } while (0)

/* GLU objects and the program's callbacks (glucb.c). */
void ogl_glu_object(void *obj);
void ogl_gluQuadricCallback(void *quad, uint32_t which, uintptr_t fn);
void ogl_gluTessCallback(void *tess, uint32_t which, uintptr_t fn);
void ogl_gluNurbsCallback(void *nurb, uint32_t which, uintptr_t fn);

/* PGL (pgl.c). */
uint32_t ogl_pglCreateContext(uint32_t hab, uint32_t vc, uint32_t share, uint32_t direct);
uint32_t ogl_pglMakeCurrent(uint32_t hab, uint32_t hgc, uint32_t hwnd);
uint32_t ogl_pglChooseConfig(uint32_t hab, uint32_t attribs);
uint32_t ogl_pglQueryConfigs(uint32_t hab);
uint32_t ogl_pglDestroyContext(uint32_t hab, uint32_t hgc);
uint32_t ogl_pglCopyContext(uint32_t hab, uint32_t src, uint32_t dst, uint32_t mask);
uint32_t ogl_pglIsIndirect(uint32_t hab, uint32_t hgc);
uint32_t ogl_pglSelectColorIndexPalette(uint32_t hab, uint32_t hpal, uint32_t hgc);
uint32_t ogl_pglGetCurrentContext(uint32_t hab);
uint32_t ogl_pglGetCurrentWindow(uint32_t hab);
uint32_t ogl_pglWaitGL(uint32_t hab);
void ogl_pglWaitPM(uint32_t hab);
void ogl_pglSwapBuffers(uint32_t hab, uint32_t hwnd);
uint32_t ogl_pglQueryCapability(uint32_t hab);
void ogl_pglQueryVersion(uint32_t hab, uint32_t major, uint32_t minor);
/* PGL's visuals, shared with WGL's pixel formats (pgl.c). */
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

int ogl_visuals(EGLDisplay *dpy, struct visualconfig **v, EGLConfig **cfg);
/* Color index contexts (ci.c). */
extern volatile int ogl_ci_count;
int ogl_ci_add(EGLContext ctx);
void ogl_ci_remove(EGLContext ctx);
int ogl_ci_is(EGLContext ctx);
void ogl_ci_select_palette(EGLContext ctx, uint32_t hpal);
void ogl_ci_present(uint32_t hwnd, const uint32_t *pal, int n);
int ogl_ci_call(uint32_t ordinal, const uint32_t *args, uint64_t *r);
/* The same with the high half of the arguments' one pointer. */
int ogl_ci_call64(uint32_t ordinal, const uint32_t *args, uint32_t high, uint64_t *r);
/* WGL (wgl.c). */
uint32_t ogl_wglChoosePixelFormat(uint32_t a0, uintptr_t a1);
uint32_t ogl_wglDescribePixelFormat(uint32_t a0, uint32_t a1, uint32_t a2, uintptr_t a3);
uint32_t ogl_wglGetPixelFormat(uint32_t a0);
uint32_t ogl_wglSetPixelFormat(uint32_t a0, uint32_t a1, uintptr_t a2);
uint32_t ogl_wglSwapBuffers(uint32_t a0);
uint32_t ogl_wglCreateContext(uint32_t a0);
uint32_t ogl_wglDeleteContext(uint32_t a0);
uint32_t ogl_wglMakeCurrent(uint32_t a0, uint32_t a1);
uint32_t ogl_wglGetCurrentContext(void);
uint32_t ogl_wglGetCurrentDC(void);
uint32_t ogl_wglShareLists(uint32_t a0, uint32_t a1);
uint32_t ogl_wglCopyContext(uint32_t a0, uint32_t a1, uint32_t a2);
uint32_t ogl_wglCreateLayerContext(uint32_t a0, uint32_t a1);
uint32_t ogl_wglDescribeLayerPlane(uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3, uintptr_t a4);
uint32_t ogl_wglSetLayerPaletteEntries(uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3, uintptr_t a4);
uint32_t ogl_wglGetLayerPaletteEntries(uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3, uintptr_t a4);
uint32_t ogl_wglRealizeLayerPalette(uint32_t a0, uint32_t a1, uint32_t a2);
uint32_t ogl_wglSwapLayerBuffers(uint32_t a0, uint32_t a1);
uint32_t ogl_wglSwapMultipleBuffers(uint32_t a0, uintptr_t a1);
uint32_t ogl_wglGetExtensionsStringARB(uint32_t a0);
uint32_t ogl_wglGetExtensionsStringEXT(void);
uint32_t ogl_wglCreateContextAttribsARB(uint32_t a0, uint32_t a1, uintptr_t a2);
uint32_t ogl_wglChoosePixelFormatARB(uint32_t a0, uintptr_t a1, uintptr_t a2, uint32_t a3, uintptr_t a4, uintptr_t a5);
uint32_t ogl_wglGetPixelFormatAttribivARB(uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3, uintptr_t a4, uintptr_t a5);
uint32_t ogl_wglGetPixelFormatAttribfvARB(uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3, uintptr_t a4, uintptr_t a5);
uint32_t ogl_wglSwapIntervalEXT(uint32_t a0);
uint32_t ogl_wglGetSwapIntervalEXT(void);
uint32_t ogl_wglMakeContextCurrentARB(uint32_t a0, uint32_t a1, uint32_t a2);
uint32_t ogl_wglGetCurrentReadDCARB(void);
uint32_t ogl_w32_init(uint32_t dcwindow);
uint32_t ogl_w32_has(uintptr_t name);
void ogl_glDebugMessageCallback(uintptr_t fn, uintptr_t user);
void ogl_glDebugMessageCallbackARB(uintptr_t fn, uintptr_t user);
/* A single-buffered WGL window shows what was drawn (wgl.c). */
void ogl_wgl_show_single(void);
/* The process's current context on this thread (pgl.c). */
void ogl_bind(void);
/* glFlush and glFinish show a single-buffered window. */
void ogl_glFlush(void);
void ogl_glFinish(void);

#endif
