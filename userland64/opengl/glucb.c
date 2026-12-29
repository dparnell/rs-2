/* GLU's callbacks into the program (docs/GPU.md, "PGL").
 *
 * A program gives gluTessCallback (gluQuadricCallback, gluNurbsCallback)
 * a 32-bit _System function; GLU gets a 64-bit trampoline for that kind
 * of callback instead, which calls the program's function (ogl_call32)
 * with the arguments as dwords. GLU calls back during calls on the
 * object (gluEndPolygon, gluTessVertex, ...), and each of those first
 * makes the object this thread's current one (dispatch.c): the
 * trampolines find the program's functions there. A 64-bit Win32
 * program's functions go the same way (ogl_callback), with whole
 * pointers. */

#include "ogl64.h"

#include <pthread.h>
#include <stdlib.h>

#define KINDS 16 /* which - GLU_TESS_BEGIN (100100) */

struct glu_object {
    void *obj;
    uintptr_t fn[KINDS];
    struct glu_object *next;
};

static struct glu_object *objects;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_key_t current_key;
static pthread_once_t once = PTHREAD_ONCE_INIT;

static void make_key(void) { pthread_key_create(&current_key, 0); }

void ogl_glu_object(void *obj)
{
    pthread_once(&once, make_key);
    pthread_setspecific(current_key, obj);
}

static struct glu_object *find(void *obj, int make)
{
    pthread_mutex_lock(&lock);
    struct glu_object *o = objects;
    while (o && o->obj != obj)
        o = o->next;
    if (!o && make && (o = calloc(1, sizeof *o))) {
        o->obj = obj;
        o->next = objects;
        objects = o;
    }
    pthread_mutex_unlock(&lock);
    return o;
}

/* The program's function of the current object for callback `kind`. */
static uintptr_t target(int kind)
{
    pthread_once(&once, make_key);
    struct glu_object *o = find(pthread_getspecific(current_key), 0);
    return o ? o->fn[kind] : 0;
}

static void call0(int kind)
{
    uintptr_t f = target(kind);
    if (f)
        ogl_callback(f, 0, 0);
}

static void call1(int kind, uint64_t a)
{
    uintptr_t f = target(kind);
    if (f)
        ogl_callback(f, &a, 1);
}

static void call2(int kind, uint64_t a, uint64_t b)
{
    uintptr_t f = target(kind);
    uint64_t v[2] = {a, b};
    if (f)
        ogl_callback(f, v, 2);
}

#define K(which) ((which) - GLU_TESS_BEGIN)

static void GLAPIENTRY t_begin(GLenum t) { call1(K(GLU_TESS_BEGIN), t); }
static void GLAPIENTRY t_vertex(void *d) { call1(K(GLU_TESS_VERTEX), ogl_ptr(d, "GLU_TESS_VERTEX")); }
static void GLAPIENTRY t_end(void) { call0(K(GLU_TESS_END)); }
static void GLAPIENTRY t_error(GLenum e) { call1(K(GLU_TESS_ERROR), e); }
static void GLAPIENTRY t_edge(GLboolean f) { call1(K(GLU_TESS_EDGE_FLAG), f); }
static void GLAPIENTRY t_begin_d(GLenum t, void *p) { call2(K(GLU_TESS_BEGIN_DATA), t, ogl_ptr(p, "")); }
static void GLAPIENTRY t_vertex_d(void *d, void *p) { call2(K(GLU_TESS_VERTEX_DATA), ogl_ptr(d, ""), ogl_ptr(p, "")); }
static void GLAPIENTRY t_end_d(void *p) { call1(K(GLU_TESS_END_DATA), ogl_ptr(p, "")); }
static void GLAPIENTRY t_error_d(GLenum e, void *p) { call2(K(GLU_TESS_ERROR_DATA), e, ogl_ptr(p, "")); }
static void GLAPIENTRY t_edge_d(GLboolean f, void *p) { call2(K(GLU_TESS_EDGE_FLAG_DATA), f, ogl_ptr(p, "")); }

/* GLU_TESS_COMBINE(coords, data[4], weight[4], outData): the vertex
 * pointers as dwords, the new one back from a dword. */
static void combine(int kind, GLdouble *coords, void **data, GLfloat *weight, void **out, void *poly)
{
    uintptr_t f = target(kind);
    uint32_t d32[4], o32 = 0;
    if (!f)
        return;
    if (ogl_w64) {
        uint64_t a[5] = {(uintptr_t)coords, (uintptr_t)data, (uintptr_t)weight, (uintptr_t)out, (uintptr_t)poly};
        ogl_callback(f, a, kind == K(GLU_TESS_COMBINE) ? 4 : 5);
        return;
    }
    for (int i = 0; i < 4; i++)
        d32[i] = ogl_ptr32(data[i], "GLU_TESS_COMBINE");
    uint32_t a[5] = {ogl_ptr32(coords, ""), ogl_ptr32(d32, ""), ogl_ptr32(weight, ""), ogl_ptr32(&o32, ""),
                     ogl_ptr32(poly, "")};
    ogl_call32(f, a, kind == K(GLU_TESS_COMBINE) ? 4 : 5);
    *out = P(o32);
}

static void GLAPIENTRY t_combine(GLdouble *c, void **d, GLfloat *w, void **o) { combine(K(GLU_TESS_COMBINE), c, d, w, o, 0); }
static void GLAPIENTRY t_combine_d(GLdouble *c, void **d, GLfloat *w, void **o, void *p) { combine(K(GLU_TESS_COMBINE_DATA), c, d, w, o, p); }

/* Quadrics' and NURBS objects' only callback in GLU 1.1: GLU_ERROR (the
 * value of GLU_TESS_ERROR). */
static void GLAPIENTRY q_error(GLenum e) { call1(K(GLU_ERROR), e); }

static _GLUfuncptr tess_trampoline(uint32_t which)
{
    switch (which) {
    case GLU_TESS_BEGIN: return (_GLUfuncptr)t_begin;
    case GLU_TESS_VERTEX: return (_GLUfuncptr)t_vertex;
    case GLU_TESS_END: return (_GLUfuncptr)t_end;
    case GLU_TESS_ERROR: return (_GLUfuncptr)t_error;
    case GLU_TESS_EDGE_FLAG: return (_GLUfuncptr)t_edge;
    case GLU_TESS_COMBINE: return (_GLUfuncptr)t_combine;
    case GLU_TESS_BEGIN_DATA: return (_GLUfuncptr)t_begin_d;
    case GLU_TESS_VERTEX_DATA: return (_GLUfuncptr)t_vertex_d;
    case GLU_TESS_END_DATA: return (_GLUfuncptr)t_end_d;
    case GLU_TESS_ERROR_DATA: return (_GLUfuncptr)t_error_d;
    case GLU_TESS_EDGE_FLAG_DATA: return (_GLUfuncptr)t_edge_d;
    case GLU_TESS_COMBINE_DATA: return (_GLUfuncptr)t_combine_d;
    }
    return 0;
}

/* Record the program's function; whether GLU is to call a trampoline. */
static int record(void *obj, uint32_t which, uintptr_t fn)
{
    if (which < GLU_TESS_BEGIN || which - GLU_TESS_BEGIN >= KINDS)
        return 0;
    struct glu_object *o = find(obj, 1);
    if (!o)
        return 0;
    o->fn[which - GLU_TESS_BEGIN] = fn;
    return 1;
}

void ogl_gluTessCallback(void *tess, uint32_t which, uintptr_t fn)
{
    _GLUfuncptr t = tess_trampoline(which);
    if (!t || !record(tess, which, fn)) {
        ogl_log("gluTessCallback: callback %u not supported", which);
        return;
    }
    gluTessCallback(tess, which, fn ? t : 0);
}

void ogl_gluQuadricCallback(void *quad, uint32_t which, uintptr_t fn)
{
    if (which != GLU_ERROR || !record(quad, which, fn))
        return;
    gluQuadricCallback(quad, which, fn ? (_GLUfuncptr)q_error : 0);
}

void ogl_gluNurbsCallback(void *nurb, uint32_t which, uintptr_t fn)
{
    if (which != GLU_ERROR || !record(nurb, which, fn)) {
        ogl_log("gluNurbsCallback: callback %u not supported", which);
        return;
    }
    gluNurbsCallback(nurb, which, fn ? (_GLUfuncptr)q_error : 0);
}
