/* Color index visuals (docs/GPU.md, "PGL"). Mesa draws only RGBA, so a
 * color index context is an RGB one whose red channel holds the index
 * (0-255, as i/255) and whose window has a palette in EGL.DLL
 * (eglRs2SetWindowPaletteRS2): presenting maps red through it. The calls
 * that differ in index mode come here first (ogl_ci_call):
 *
 *  - glIndex* set the color (i/255, 0, 0, 1); glColor* do nothing;
 *    glClearIndex is the clear color, glIndexMask the red write mask.
 *  - Antialiased points, lines and polygons put their coverage in the
 *    index's low 4 bits: drawn as index | 15 blended over what is there
 *    by alpha, which is that over the ramp's first entry. Blending is
 *    otherwise off (index mode has none).
 *  - Lighting with GL_COLOR_INDEXES (ambient a, diffuse d, specular s):
 *    emission a, diffuse d - a, specular s - a (no ambient), so a lit
 *    vertex goes from a towards d and s, and no further than s.
 *  - A fragment program does what RGBA cannot: the lit index's limit s,
 *    and fog, index + (1 - f) * fog index.
 *  - GL_INDEX_LOGIC_OP is the color logic op on the index's bits.
 *  - Color index pixels (glDrawPixels) go through the I_TO_R map, which
 *    is i/255; glReadPixels(GL_COLOR_INDEX) reads red.
 *  - glGet*: index mode, 8 index bits, the current, clear and fog index.
 *
 * The palette is the one pglSelectColorIndexPalette gave the context
 * (read at each present) or else a default one (PGL without one, WGL). */

#include "ogl64.h"
#include "ordinals.h"

#include <math.h>
#include <stdio.h>
#include <pthread.h>

LONG APIENTRY GpiQueryPaletteInfo(HPAL hpal, HPS hps, ULONG flOptions, ULONG ulStart, ULONG ulCount,
                                  PULONG aulArray) __asm__("PMWIN.GpiQueryPaletteInfo");
void eglRs2SetWindowPaletteRS2(uintptr_t hwnd, const uint32_t *entries);

#define MAX_CI 32

struct ci {
    EGLContext ctx;
    int ready;
    uint32_t hpal;
    uint32_t hwnd;
    float index, clear, fog_index;
    uint32_t mask;
    GLenum begin;
    int inside;
    int smooth;
    int blend;
    int lighting, fog;
    GLenum fog_mode;
    float top;
    int dirty;
    uint32_t pal[256];
};

static struct ci cis[MAX_CI];
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
volatile int ogl_ci_count;

/* ARB_fragment_program (ogl_proc). */
static PFNGLGENPROGRAMSARBPROC gen_programs;
static PFNGLBINDPROGRAMARBPROC bind_program;
static PFNGLPROGRAMSTRINGARBPROC program_string;
static PFNGLPROGRAMLOCALPARAMETER4FARBPROC local4f;

/* A pointer among the arguments: its high half beside them (0 for 32-bit
 * programs), as no call here has more than one. */
static __thread uint32_t high;
#define P(x) ((void *)((uintptr_t)high << 32 | (uint32_t)(x)))

typedef uint64_t (*hook)(struct ci *, const uint32_t *);
static hook hooks[4096];

static void default_palette(uint32_t *p)
{
    static const uint32_t first[8] = {0x000000, 0xff0000, 0x00ff00, 0xffff00,
                                      0x0000ff, 0xff00ff, 0x00ffff, 0xffffff};
    for (int i = 0; i < 256; i++) {
        uint32_t g = i < 8 ? 0 : (uint32_t)((i - 8) * 255 / 247);
        p[i] = i < 8 ? first[i] : g << 16 | g << 8 | g;
    }
}

static struct ci *find(EGLContext ctx)
{
    for (int i = 0; ctx && i < MAX_CI; i++)
        if (cis[i].ctx == ctx)
            return &cis[i];
    return 0;
}

int ogl_ci_add(EGLContext ctx)
{
    pthread_mutex_lock(&lock);
    struct ci *c = 0;
    for (int i = 0; i < MAX_CI && !c; i++)
        if (!cis[i].ctx)
            c = &cis[i];
    if (c) {
        memset(c, 0, sizeof *c);
        c->ctx = ctx;
        c->index = 1;
        c->mask = 0xff;
        default_palette(c->pal);
        ogl_ci_count++;
    }
    pthread_mutex_unlock(&lock);
    if (!c)
        ogl_log("too many color index contexts");
    return c != 0;
}

void ogl_ci_remove(EGLContext ctx)
{
    pthread_mutex_lock(&lock);
    struct ci *c = find(ctx);
    if (c) {
        if (c->hwnd)
            eglRs2SetWindowPaletteRS2(c->hwnd, 0);
        c->ctx = 0;
        ogl_ci_count--;
    }
    pthread_mutex_unlock(&lock);
}

int ogl_ci_is(EGLContext ctx)
{
    return ogl_ci_count && find(ctx);
}

void ogl_ci_select_palette(EGLContext ctx, uint32_t hpal)
{
    struct ci *c = find(ctx);
    if (c)
        c->hpal = hpal;
}

/* Before the current context shows window hwnd: its palette, or none.
 * WGL gives the DC's colours, `n` of them, over the default ones. */
void ogl_ci_present(uint32_t hwnd, const uint32_t *pal, int n)
{
    if (!hwnd)
        return;
    struct ci *c = ogl_ci_count ? find(eglGetCurrentContext()) : 0;
    if (!c) {
        if (ogl_ci_count)
            eglRs2SetWindowPaletteRS2(hwnd, 0);
        return;
    }
    if (c->hpal) {
        static uint32_t buf[256];
        static pthread_mutex_t buf_lock = PTHREAD_MUTEX_INITIALIZER;
        pthread_mutex_lock(&buf_lock);
        LONG n = GpiQueryPaletteInfo(c->hpal, 0, 0, 0, 256, (PULONG)buf);
        for (LONG i = 0; i < n && i < 256; i++)
            c->pal[i] = buf[i] & 0xffffff;
        pthread_mutex_unlock(&buf_lock);
    }
    if (pal) {
        default_palette(c->pal);
        for (int i = 0; i < n; i++)
            c->pal[i] = pal[i];
    }
    c->hwnd = hwnd;
    eglRs2SetWindowPaletteRS2(hwnd, c->pal);
}

/* ---- index mode on an RGBA context ---- */

static float wrap(float i)
{
    float m = fmodf(i, 256.0f);
    return m < 0 ? m + 256.0f : m;
}

static int smooth_for(GLenum mode)
{
    switch (mode) {
    case GL_POINTS:
        return glIsEnabled(GL_POINT_SMOOTH);
    case GL_LINES: case GL_LINE_STRIP: case GL_LINE_LOOP:
        return glIsEnabled(GL_LINE_SMOOTH);
    default:
        return glIsEnabled(GL_POLYGON_SMOOTH);
    }
}

static void apply_color(struct ci *c, int smooth)
{
    float i = wrap(c->index);
    if (smooth)
        i = (float)((int)i | 15);
    glColor4f(i / 255.0f, 0, 0, 1);
}

/* The fragment program for the fog mode (0: no fog): the index no more
 * than local[0].x, plus (1 - f) * local[0].y. Mesa's fog coordinate is
 * the signed eye z. */
static GLuint program_for(GLenum mode)
{
    static GLuint programs[4];
    int k = mode == GL_LINEAR ? 1 : mode == GL_EXP ? 2 : mode == GL_EXP2 ? 3 : 0;
    if (programs[k] || !gen_programs)
        return programs[k];
    static const char *const fog[4] = {
        "MOV f.x, 1.0;\n",
        "SUB f.x, fog.z, f.y;\nMUL_SAT f.x, f.x, fog.w;\n",
        "MUL f.x, fog.x, f.y;\nMUL f.x, f.x, -1.4426950;\nEX2_SAT f.x, f.x;\n",
        "MUL f.x, fog.x, f.y;\nMUL f.x, f.x, f.x;\nMUL f.x, f.x, -1.4426950;\nEX2_SAT f.x, f.x;\n",
    };
    char text[1024];
    snprintf(text, sizeof text,
             "!!ARBfp1.0\n"
             "PARAM p = program.local[0];\n"
             "PARAM fog = state.fog.params;\n"
             "TEMP c, f;\n"
             "MIN c.x, fragment.color.x, p.x;\n"
             "ABS f.y, fragment.fogcoord.x;\n"
             "%s"
             "SUB f.x, 1.0, f.x;\n"
             "MAD c.x, f.x, p.y, c.x;\n"
             "MOV result.color, fragment.color;\n"
             "MOV result.color.x, c.x;\n"
             "END\n",
             fog[k]);
    GLuint id;
    gen_programs(1, &id);
    bind_program(GL_FRAGMENT_PROGRAM_ARB, id);
    program_string(GL_FRAGMENT_PROGRAM_ARB, GL_PROGRAM_FORMAT_ASCII_ARB, (GLsizei)strlen(text), text);
    if (glGetError() != GL_NO_ERROR) {
        GLint at;
        glGetIntegerv(GL_PROGRAM_ERROR_POSITION_ARB, &at);
        ogl_log("color index fragment program: error at %d: %s", at, glGetString(GL_PROGRAM_ERROR_STRING_ARB));
    }
    programs[k] = id;
    return id;
}

/* The fragment program and its parameters for c's lighting and fog. */
static void update(struct ci *c)
{
    if (c->inside) {
        c->dirty = 1;
        return;
    }
    c->dirty = 0;
    GLuint id = program_for(c->fog ? c->fog_mode : 0);
    if (!id)
        return;
    bind_program(GL_FRAGMENT_PROGRAM_ARB, id);
    local4f(GL_FRAGMENT_PROGRAM_ARB, 0, c->lighting ? c->top / 255.0f : 1.0f, c->fog ? c->fog_index / 255.0f : 0, 0, 0);
    glEnable(GL_FRAGMENT_PROGRAM_ARB);
}

/* The state a primitive of `mode` is drawn with. */
static void primitive(struct ci *c, GLenum mode)
{
    int smooth = c->smooth = smooth_for(mode);
    if (smooth) {
        glEnable(GL_BLEND);
        glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
    } else
        glDisable(GL_BLEND);
    apply_color(c, smooth);
}

static void setup(struct ci *c)
{
    c->ready = 1;
    if (!gen_programs) {
        gen_programs = (PFNGLGENPROGRAMSARBPROC)ogl_proc("glGenProgramsARB");
        bind_program = (PFNGLBINDPROGRAMARBPROC)ogl_proc("glBindProgramARB");
        program_string = (PFNGLPROGRAMSTRINGARBPROC)ogl_proc("glProgramStringARB");
        local4f = (PFNGLPROGRAMLOCALPARAMETER4FARBPROC)ogl_proc("glProgramLocalParameter4fARB");
        if (!bind_program || !program_string || !local4f)
            gen_programs = 0;
    }
    c->fog_mode = GL_EXP;
    c->top = 1;
    GLfloat r[256], zero[1] = {0}, one[1] = {1};
    for (int i = 0; i < 256; i++)
        r[i] = i / 255.0f;
    glPixelMapfv(GL_PIXEL_MAP_I_TO_R, 256, r);
    glPixelMapfv(GL_PIXEL_MAP_I_TO_G, 1, zero);
    glPixelMapfv(GL_PIXEL_MAP_I_TO_B, 1, zero);
    glPixelMapfv(GL_PIXEL_MAP_I_TO_A, 1, one);
    glDisable(GL_BLEND);
    glClearColor(0, 0, 0, 0);
    GLfloat black[4] = {0, 0, 0, 1}, unit[4] = {1 / 255.0f, 0, 0, 1};
    glMaterialfv(GL_FRONT_AND_BACK, GL_AMBIENT, black);
    glMaterialfv(GL_FRONT_AND_BACK, GL_EMISSION, black);
    glMaterialfv(GL_FRONT_AND_BACK, GL_DIFFUSE, unit);
    glMaterialfv(GL_FRONT_AND_BACK, GL_SPECULAR, unit);
    apply_color(c, 0);
    update(c);
}

static float arg_f(const uint32_t *a) { return F(a); }

static uint64_t h_indexd(struct ci *c, const uint32_t *a) { c->index = (float)D(a); apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexf(struct ci *c, const uint32_t *a) { c->index = arg_f(a); apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexi(struct ci *c, const uint32_t *a) { c->index = (float)(int32_t)a[0]; apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexs(struct ci *c, const uint32_t *a) { c->index = (float)(int16_t)a[0]; apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexub(struct ci *c, const uint32_t *a) { c->index = (float)(uint8_t)a[0]; apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexdv(struct ci *c, const uint32_t *a) { double d; memcpy(&d, P(a[0]), 8); c->index = (float)d; apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexfv(struct ci *c, const uint32_t *a) { c->index = F(P(a[0])); apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexiv(struct ci *c, const uint32_t *a) { c->index = (float)*(const int32_t *)P(a[0]); apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexsv(struct ci *c, const uint32_t *a) { c->index = (float)*(const int16_t *)P(a[0]); apply_color(c, c->inside && c->smooth); return 0; }
static uint64_t h_indexubv(struct ci *c, const uint32_t *a) { c->index = (float)*(const uint8_t *)P(a[0]); apply_color(c, c->inside && c->smooth); return 0; }

static uint64_t h_nothing(struct ci *c, const uint32_t *a) { (void)c; (void)a; return 0; }

static uint64_t h_clear_index(struct ci *c, const uint32_t *a)
{
    c->clear = F(a);
    glClearColor(wrap(c->clear) / 255.0f, 0, 0, 0);
    return 0;
}

static uint64_t h_index_mask(struct ci *c, const uint32_t *a)
{
    c->mask = a[0];
    glColorMask((a[0] & 0xff) != 0, GL_FALSE, GL_FALSE, GL_FALSE);
    return 0;
}

static uint64_t h_begin(struct ci *c, const uint32_t *a)
{
    c->begin = a[0];
    primitive(c, c->begin);
    c->inside = 1;
    glBegin(c->begin);
    return 0;
}

static uint64_t h_end(struct ci *c, const uint32_t *a)
{
    (void)a;
    glEnd();
    c->inside = 0;
    if (c->dirty)
        update(c);
    return 0;
}

static uint64_t h_draw_arrays(struct ci *c, const uint32_t *a)
{
    primitive(c, a[0]);
    glDrawArrays(a[0], (GLint)a[1], (GLsizei)a[2]);
    return 0;
}

static uint64_t h_draw_elements(struct ci *c, const uint32_t *a)
{
    primitive(c, a[0]);
    glDrawElements(a[0], (GLsizei)a[1], a[2], P(a[3]));
    return 0;
}

static uint64_t h_clear(struct ci *c, const uint32_t *a)
{
    glClear(a[0]);
    (void)c;
    return 0;
}

static GLenum cap(struct ci *c, GLenum e, int on)
{
    switch (e) {
    case GL_BLEND:
        c->blend = on;
        return 0;
    case GL_INDEX_LOGIC_OP:
        return GL_COLOR_LOGIC_OP;
    case GL_COLOR_LOGIC_OP: case GL_COLOR_MATERIAL:
        return 0;
    default:
        return e;
    }
}

static void track(struct ci *c, GLenum e, int on)
{
    if (e == GL_LIGHTING || e == GL_FOG) {
        *(e == GL_LIGHTING ? &c->lighting : &c->fog) = on;
        update(c);
    }
}

static uint64_t h_enable(struct ci *c, const uint32_t *a)
{
    track(c, a[0], 1);
    GLenum e = cap(c, a[0], 1);
    if (e)
        glEnable(e);
    return 0;
}

static uint64_t h_disable(struct ci *c, const uint32_t *a)
{
    track(c, a[0], 0);
    GLenum e = cap(c, a[0], 0);
    if (e)
        glDisable(e);
    return 0;
}

static uint64_t h_is_enabled(struct ci *c, const uint32_t *a)
{
    switch (a[0]) {
    case GL_BLEND:
        return c->blend;
    case GL_INDEX_LOGIC_OP:
        return glIsEnabled(GL_COLOR_LOGIC_OP);
    case GL_COLOR_LOGIC_OP: case GL_COLOR_MATERIAL:
        return 0;
    default:
        return glIsEnabled(a[0]);
    }
}

static void fog_index(struct ci *c, float f)
{
    c->fog_index = f;
    update(c);
}

static void fog_mode(struct ci *c, GLenum pname, GLenum mode)
{
    if (pname == GL_FOG_MODE) {
        c->fog_mode = mode;
        update(c);
    }
}

static uint64_t h_fogf(struct ci *c, const uint32_t *a)
{
    if (a[0] == GL_FOG_INDEX)
        fog_index(c, F(a + 1));
    else if (a[0] != GL_FOG_COLOR) {
        glFogf(a[0], F(a + 1));
        fog_mode(c, a[0], (GLenum)F(a + 1));
    }
    return 0;
}

static uint64_t h_fogi(struct ci *c, const uint32_t *a)
{
    if (a[0] == GL_FOG_INDEX)
        fog_index(c, (float)(int32_t)a[1]);
    else if (a[0] != GL_FOG_COLOR) {
        glFogi(a[0], (GLint)a[1]);
        fog_mode(c, a[0], a[1]);
    }
    return 0;
}

static uint64_t h_fogfv(struct ci *c, const uint32_t *a)
{
    if (a[0] == GL_FOG_INDEX)
        fog_index(c, *(const GLfloat *)P(a[1]));
    else if (a[0] != GL_FOG_COLOR) {
        glFogfv(a[0], P(a[1]));
        fog_mode(c, a[0], (GLenum)*(const GLfloat *)P(a[1]));
    }
    return 0;
}

static uint64_t h_fogiv(struct ci *c, const uint32_t *a)
{
    if (a[0] == GL_FOG_INDEX)
        fog_index(c, (float)*(const GLint *)P(a[1]));
    else if (a[0] != GL_FOG_COLOR) {
        glFogiv(a[0], P(a[1]));
        fog_mode(c, a[0], *(const GLint *)P(a[1]));
    }
    return 0;
}

static void material(struct ci *c, GLenum face, GLenum pname, const float *v, int n)
{
    switch (pname) {
    case GL_COLOR_INDEXES: {
        if (face != GL_BACK) {
            c->top = v[2];
            update(c);
        }
        GLfloat e[4] = {v[0] / 255.0f, 0, 0, 1}, z[4] = {0, 0, 0, 1};
        GLfloat d[4] = {(v[1] - v[0]) / 255.0f, 0, 0, 1}, s[4] = {(v[2] - v[0]) / 255.0f, 0, 0, 1};
        glMaterialfv(face, GL_EMISSION, e);
        glMaterialfv(face, GL_AMBIENT, z);
        glMaterialfv(face, GL_DIFFUSE, d);
        glMaterialfv(face, GL_SPECULAR, s);
        break;
    }
    case GL_AMBIENT: case GL_DIFFUSE: case GL_SPECULAR: case GL_EMISSION: case GL_AMBIENT_AND_DIFFUSE:
        break;
    default:
        if (n == 1)
            glMaterialf(face, pname, v[0]);
        else
            glMaterialfv(face, pname, v);
    }
}

static uint64_t h_materialf(struct ci *c, const uint32_t *a)
{
    float v = F(a + 2);
    material(c, a[0], a[1], &v, 1);
    return 0;
}

static uint64_t h_materiali(struct ci *c, const uint32_t *a)
{
    float v = (float)(int32_t)a[2];
    material(c, a[0], a[1], &v, 1);
    return 0;
}

static uint64_t h_materialfv(struct ci *c, const uint32_t *a)
{
    const float *p = P(a[2]);
    float v[4] = {p[0], 0, 0, 0};
    int n = a[1] == GL_COLOR_INDEXES ? 3 : a[1] == GL_SHININESS ? 1 : 4;
    for (int i = 1; i < n; i++)
        v[i] = p[i];
    material(c, a[0], a[1], v, n);
    return 0;
}

static uint64_t h_materialiv(struct ci *c, const uint32_t *a)
{
    const int32_t *p = P(a[2]);
    int n = a[1] == GL_COLOR_INDEXES ? 3 : a[1] == GL_SHININESS ? 1 : 4;
    float v[4] = {0};
    for (int i = 0; i < n; i++)
        v[i] = (float)p[i];
    material(c, a[0], a[1], v, n);
    return 0;
}

/* Index mode's answers to glGet*, as doubles; 0 if pname is not one. */
static int get(struct ci *c, GLenum pname, double *v)
{
    switch (pname) {
    case GL_INDEX_MODE: *v = 1; return 1;
    case GL_RGBA_MODE: *v = 0; return 1;
    case GL_INDEX_BITS: *v = 8; return 1;
    case GL_RED_BITS: case GL_GREEN_BITS: case GL_BLUE_BITS: case GL_ALPHA_BITS: *v = 0; return 1;
    case GL_CURRENT_INDEX: *v = c->index; return 1;
    case GL_INDEX_CLEAR_VALUE: *v = c->clear; return 1;
    case GL_INDEX_WRITEMASK: *v = c->mask; return 1;
    case GL_FOG_INDEX: *v = c->fog_index; return 1;
    case GL_BLEND: *v = c->blend; return 1;
    case GL_INDEX_LOGIC_OP: *v = glIsEnabled(GL_COLOR_LOGIC_OP); return 1;
    case GL_CURRENT_RASTER_INDEX: {
        GLfloat rc[4];
        glGetFloatv(GL_CURRENT_RASTER_COLOR, rc);
        *v = floor(rc[0] * 255.0 + 0.5);
        return 1;
    }
    default:
        return 0;
    }
}

static uint64_t h_get_integerv(struct ci *c, const uint32_t *a)
{
    double v;
    if (get(c, a[0], &v))
        *(GLint *)P(a[1]) = (GLint)v;
    else
        glGetIntegerv(a[0], P(a[1]));
    return 0;
}

static uint64_t h_get_floatv(struct ci *c, const uint32_t *a)
{
    double v;
    if (get(c, a[0], &v))
        *(GLfloat *)P(a[1]) = (GLfloat)v;
    else
        glGetFloatv(a[0], P(a[1]));
    return 0;
}

static uint64_t h_get_doublev(struct ci *c, const uint32_t *a)
{
    double v;
    if (get(c, a[0], &v))
        memcpy(P(a[1]), &v, 8);
    else
        glGetDoublev(a[0], P(a[1]));
    return 0;
}

static uint64_t h_get_booleanv(struct ci *c, const uint32_t *a)
{
    double v;
    if (get(c, a[0], &v))
        *(GLboolean *)P(a[1]) = v != 0;
    else
        glGetBooleanv(a[0], P(a[1]));
    return 0;
}

static uint64_t h_pixel_mapfv(struct ci *c, const uint32_t *a)
{
    (void)c;
    if (a[0] < GL_PIXEL_MAP_I_TO_R || a[0] > GL_PIXEL_MAP_I_TO_A)
        glPixelMapfv(a[0], (GLsizei)a[1], P(a[2]));
    return 0;
}

static uint64_t h_pixel_mapuiv(struct ci *c, const uint32_t *a)
{
    (void)c;
    if (a[0] < GL_PIXEL_MAP_I_TO_R || a[0] > GL_PIXEL_MAP_I_TO_A)
        glPixelMapuiv(a[0], (GLsizei)a[1], P(a[2]));
    return 0;
}

static uint64_t h_pixel_mapusv(struct ci *c, const uint32_t *a)
{
    (void)c;
    if (a[0] < GL_PIXEL_MAP_I_TO_R || a[0] > GL_PIXEL_MAP_I_TO_A)
        glPixelMapusv(a[0], (GLsizei)a[1], P(a[2]));
    return 0;
}

static uint64_t h_read_pixels(struct ci *c, const uint32_t *a)
{
    (void)c;
    GLenum format = a[4], type = a[5];
    if (format != GL_COLOR_INDEX) {
        glReadPixels((GLint)a[0], (GLint)a[1], (GLsizei)a[2], (GLsizei)a[3], format, type, P(a[6]));
        return 0;
    }
    if (type == GL_FLOAT) {
        GLfloat scale;
        glGetFloatv(GL_RED_SCALE, &scale);
        glPixelTransferf(GL_RED_SCALE, scale * 255.0f);
        glReadPixels((GLint)a[0], (GLint)a[1], (GLsizei)a[2], (GLsizei)a[3], GL_RED, GL_FLOAT, P(a[6]));
        glPixelTransferf(GL_RED_SCALE, scale);
    } else {
        if (type != GL_UNSIGNED_BYTE)
            ogl_log("glReadPixels: color index as %#x is read as bytes", type);
        glReadPixels((GLint)a[0], (GLint)a[1], (GLsizei)a[2], (GLsizei)a[3], GL_RED, GL_UNSIGNED_BYTE, P(a[6]));
    }
    return 0;
}

static uint64_t h_accum(struct ci *c, const uint32_t *a)
{
    (void)c;
    (void)a;
    return 0;
}

__attribute__((constructor)) static void make_hooks(void)
{
    hooks[OGL_glIndexd] = h_indexd;
    hooks[OGL_glIndexf] = h_indexf;
    hooks[OGL_glIndexi] = h_indexi;
    hooks[OGL_glIndexs] = h_indexs;
    hooks[OGL_glIndexub] = h_indexub;
    hooks[OGL_glIndexdv] = h_indexdv;
    hooks[OGL_glIndexfv] = h_indexfv;
    hooks[OGL_glIndexiv] = h_indexiv;
    hooks[OGL_glIndexsv] = h_indexsv;
    hooks[OGL_glIndexubv] = h_indexubv;
    static const int colors[] = {
        OGL_glColor3b, OGL_glColor3bv, OGL_glColor3d, OGL_glColor3dv, OGL_glColor3f, OGL_glColor3fv,
        OGL_glColor3i, OGL_glColor3iv, OGL_glColor3s, OGL_glColor3sv, OGL_glColor3ub, OGL_glColor3ubv,
        OGL_glColor3ui, OGL_glColor3uiv, OGL_glColor3us, OGL_glColor3usv, OGL_glColor4b, OGL_glColor4bv,
        OGL_glColor4d, OGL_glColor4dv, OGL_glColor4f, OGL_glColor4fv, OGL_glColor4i, OGL_glColor4iv,
        OGL_glColor4s, OGL_glColor4sv, OGL_glColor4ub, OGL_glColor4ubv, OGL_glColor4ui, OGL_glColor4uiv,
        OGL_glColor4us, OGL_glColor4usv, OGL_glClearColor, OGL_glColorMask, OGL_glColorMaterial,
        OGL_glBlendFunc,
    };
    for (unsigned i = 0; i < sizeof colors / sizeof colors[0]; i++)
        hooks[colors[i]] = h_nothing;
    hooks[OGL_glClearIndex] = h_clear_index;
    hooks[OGL_glIndexMask] = h_index_mask;
    hooks[OGL_glBegin] = h_begin;
    hooks[OGL_glEnd] = h_end;
    hooks[OGL_glDrawArrays] = h_draw_arrays;
    hooks[OGL_glDrawElements] = h_draw_elements;
    hooks[OGL_glClear] = h_clear;
    hooks[OGL_glEnable] = h_enable;
    hooks[OGL_glDisable] = h_disable;
    hooks[OGL_glIsEnabled] = h_is_enabled;
    hooks[OGL_glFogf] = h_fogf;
    hooks[OGL_glFogi] = h_fogi;
    hooks[OGL_glFogfv] = h_fogfv;
    hooks[OGL_glFogiv] = h_fogiv;
    hooks[OGL_glMaterialf] = h_materialf;
    hooks[OGL_glMateriali] = h_materiali;
    hooks[OGL_glMaterialfv] = h_materialfv;
    hooks[OGL_glMaterialiv] = h_materialiv;
    hooks[OGL_glGetIntegerv] = h_get_integerv;
    hooks[OGL_glGetFloatv] = h_get_floatv;
    hooks[OGL_glGetDoublev] = h_get_doublev;
    hooks[OGL_glGetBooleanv] = h_get_booleanv;
    hooks[OGL_glPixelMapfv] = h_pixel_mapfv;
    hooks[OGL_glPixelMapuiv] = h_pixel_mapuiv;
    hooks[OGL_glPixelMapusv] = h_pixel_mapusv;
    hooks[OGL_glReadPixels] = h_read_pixels;
    hooks[OGL_glAccum] = h_accum;
}

/* Entry `ordinal` in a color index context: 1 and its result in *r if
 * index mode does it here. */
int ogl_ci_call(uint32_t ordinal, const uint32_t *args, uint64_t *r)
{
    if (ordinal >= sizeof hooks / sizeof hooks[0] || !hooks[ordinal])
        return 0;
    struct ci *c = find(eglGetCurrentContext());
    if (!c)
        return 0;
    if (!c->ready)
        setup(c);
    *r = hooks[ordinal](c, args);
    return 1;
}

int ogl_ci_call64(uint32_t ordinal, const uint32_t *args, uint32_t h, uint64_t *r)
{
    if (ordinal >= sizeof hooks / sizeof hooks[0] || !hooks[ordinal])
        return 0;
    high = h;
    int done = ogl_ci_call(ordinal, args, r);
    high = 0;
    return done;
}
