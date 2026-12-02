/* HOOPFLY.EXE: Hoop Flyer, a small 3D game in a Presentation Manager
 * window, drawn with OpenGL ES 2 through EGL.DLL (docs/GPU.md).
 *
 * Steer a dart down a corridor through the hoops that come at it: the
 * arrow keys (or the mouse in the window) move it, a hoop flown through
 * scores, a hoop missed or a block hit costs one of three lives. The
 * corridor speeds up as the score climbs. The title bar shows the score,
 * the lives and the best score; P pauses, Space or Enter starts again
 * after the game ends, Esc closes. It waits for an arrow key or a click
 * before the first hoops come.
 *
 * /SELFTEST flies on autopilot with a fixed time step, checks the
 * drawing and the game rules, closes and prints PASS/FAIL lines and
 * "hoopfly selftest done: N failure(s)". */

#include <os2.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

#include <EGL/egl.h>
#include <GLES2/gl2.h>

#define ID_MAIN 1

#define HALF_W 3.0f
#define HALF_H 2.0f
#define HOOP_R 0.95f
#define HOOP_TUBE 0.11f
#define SHIP_R 0.22f
#define SPACING 14.0f
#define NHOOPS 7
#define NTILES 24
#define TILE_LEN 4.0f

static int selftest, failures, frames, closing;
static HWND frame_hwnd;
static EGLDisplay dpy = EGL_NO_DISPLAY;
static EGLSurface surf = EGL_NO_SURFACE;
static EGLContext ctx = EGL_NO_CONTEXT;
static GLuint prog, vbo;
static GLint u_vp, u_model, u_tint, u_fog, a_pos, a_normal;
static ULONG last_ms, title_ms;

static void check(const char *what, int ok) {
    if (!selftest)
        return;
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
    if (!ok)
        failures++;
}

static ULONG ms(void) {
    ULONG v = 0;
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &v, sizeof v);
    return v;
}

static unsigned rng = 12345;
static float rnd(void) {
    rng = rng * 1103515245u + 12345u;
    return ((rng >> 8) & 0xffff) / 65535.0f;
}

/* The game. The dart stays at z = 0; hoops and blocks come from far away
 * (negative z) towards it. */
struct hoop {
    float x, y, z;
    int state; /* 0 ahead, 1 flown through, 2 missed */
    float glow;
};
struct block {
    float x, y, z, spin;
    int live;
};

static struct {
    float x, y, vx, vy, bank, pitch;
    float speed, travel, hurt, over_t;
    int score, best, lives, over, paused, waiting;
    struct hoop hoops[NHOOPS];
    struct block blocks[NHOOPS];
    int keys[4]; /* left, right, up, down */
    int mouse;
    float mx, my;
    ULONG mouse_ms;
} g;

static void place_hoop(struct hoop *h, float z) {
    h->x = (rnd() * 2 - 1) * (HALF_W - 1.2f);
    h->y = (rnd() * 2 - 1) * (HALF_H - 1.1f);
    h->z = z;
    h->state = 0;
    h->glow = 0;
}

/* A block halfway before hoop i, from the fifth hoop on, more often as
 * the score climbs; never where the path to the hoop runs. */
static void place_block(int i) {
    struct block *b = &g.blocks[i];
    struct hoop *h = &g.hoops[i];
    b->live = g.score >= 4 && rnd() < 0.25f + g.score * 0.02f;
    b->z = h->z + SPACING * 0.5f;
    b->spin = rnd() * 6.28f;
    for (int tries = 0; tries < 8; tries++) {
        b->x = (rnd() * 2 - 1) * (HALF_W - 0.5f);
        b->y = (rnd() * 2 - 1) * (HALF_H - 0.5f);
        if (fabsf(b->x - h->x) > 1.3f || fabsf(b->y - h->y) > 1.1f)
            return;
    }
    b->live = 0;
}

static void new_game(void) {
    g.x = g.y = g.vx = g.vy = g.bank = g.pitch = 0;
    g.speed = 9;
    g.hurt = 0;
    g.score = 0;
    g.lives = 3;
    g.over = 0;
    for (int i = 0; i < NHOOPS; i++) {
        place_hoop(&g.hoops[i], -24.0f - i * SPACING);
        place_block(i);
    }
}

static void lose_life(void) {
    if (g.hurt > 0)
        return;
    g.lives--;
    g.hurt = 1.5f;
    if (g.lives <= 0) {
        g.lives = 0;
        g.over = 1;
        g.over_t = 0;
        if (g.score > g.best)
            g.best = g.score;
    }
}

static int next_hoop(void) {
    int best = -1;
    for (int i = 0; i < NHOOPS; i++)
        if (g.hoops[i].state == 0 && g.hoops[i].z < 0 && (best < 0 || g.hoops[i].z > g.hoops[best].z))
            best = i;
    return best;
}

static void step(float dt) {
    if (g.paused)
        return;
    if (g.waiting) {
        g.travel += 4 * dt;
        return;
    }
    if (g.over) {
        g.over_t += dt;
        g.speed += (3 - g.speed) * dt;
    }
    float tx = 0, ty = 0;
    if (!g.over) {
        int hx = g.keys[1] - g.keys[0], hy = g.keys[2] - g.keys[3];
        if (selftest) {
            int n = next_hoop();
            if (n >= 0) {
                tx = (g.hoops[n].x - g.x) * 3;
                ty = (g.hoops[n].y - g.y) * 3;
            }
        } else if (hx || hy) {
            tx = hx * 7.0f;
            ty = hy * 7.0f;
            g.mouse = 0;
        } else if (g.mouse) {
            tx = (g.mx - g.x) * 4;
            ty = (g.my - g.y) * 4;
        }
    }
    if (tx > 7) tx = 7;
    if (tx < -7) tx = -7;
    if (ty > 7) ty = 7;
    if (ty < -7) ty = -7;
    float k = 1 - expf(-dt * 10);
    g.vx += (tx - g.vx) * k;
    g.vy += (ty - g.vy) * k;
    g.x += g.vx * dt;
    g.y += g.vy * dt;
    float lx = HALF_W - SHIP_R - 0.1f, ly = HALF_H - SHIP_R - 0.1f;
    if (g.x > lx) g.x = lx, g.vx = 0;
    if (g.x < -lx) g.x = -lx, g.vx = 0;
    if (g.y > ly) g.y = ly, g.vy = 0;
    if (g.y < -ly) g.y = -ly, g.vy = 0;
    g.bank = -g.vx * 0.09f;
    g.pitch = g.vy * 0.06f;
    if (g.hurt > 0)
        g.hurt -= dt;

    if (!g.over) {
        float want = 9 + g.score * 0.45f;
        g.speed = want > 26 ? 26 : want;
    }
    float dz = g.speed * dt;
    g.travel += dz;
    float far = 0;
    for (int i = 0; i < NHOOPS; i++)
        if (g.hoops[i].z < far)
            far = g.hoops[i].z;
    for (int i = 0; i < NHOOPS; i++) {
        struct hoop *h = &g.hoops[i];
        struct block *b = &g.blocks[i];
        float before = h->z;
        h->z += dz;
        if (h->glow > 0)
            h->glow -= dt;
        if (before < 0 && h->z >= 0 && h->state == 0 && !g.over) {
            float d = hypotf(g.x - h->x, g.y - h->y);
            if (d < HOOP_R - HOOP_TUBE - SHIP_R * 0.5f) {
                h->state = 1;
                h->glow = 0.6f;
                g.score++;
            } else {
                h->state = 2;
                lose_life();
            }
        }
        if (b->live) {
            float bb = b->z;
            b->z += dz;
            b->spin += dt * 1.7f;
            if (bb < 0.4f && b->z >= -0.4f && !g.over && fabsf(g.x - b->x) < 0.5f + SHIP_R &&
                fabsf(g.y - b->y) < 0.5f + SHIP_R) {
                b->live = 0;
                lose_life();
            }
        }
        if (h->z > 6) {
            place_hoop(h, far - SPACING);
            far = h->z;
            place_block(i);
        }
    }
}

static void show_title(void) {
    char t[128];
    static const char *hearts[] = {"", "*", "* *", "* * *"};
    if (g.waiting)
        snprintf(t, sizeof t, "Hoop Flyer - arrow keys or the mouse to steer through the hoops; press an arrow key to start");
    else if (g.over)
        snprintf(t, sizeof t, "Hoop Flyer - game over, score %d (best %d) - Space to fly again", g.score, g.best);
    else if (g.paused)
        snprintf(t, sizeof t, "Hoop Flyer - paused (P) - score %d", g.score);
    else
        snprintf(t, sizeof t, "Hoop Flyer - score %d   lives %s   best %d", g.score, hearts[g.lives], g.best);
    WinSetWindowText(frame_hwnd, t);
}

/* Meshes: position then normal, in one buffer object. */
#define TORUS_SEG 28
#define TORUS_SIDES 10
#define TORUS_VERTS (TORUS_SEG * TORUS_SIDES * 6)
#define CUBE_VERTS 36
#define DART_VERTS 24
static GLfloat mesh[(CUBE_VERTS + TORUS_VERTS + DART_VERTS) * 6];
static const int cube_first = 0, torus_first = CUBE_VERTS, dart_first = CUBE_VERTS + TORUS_VERTS;

static GLfloat *put(GLfloat *p, float x, float y, float z, float nx, float ny, float nz) {
    *p++ = x, *p++ = y, *p++ = z, *p++ = nx, *p++ = ny, *p++ = nz;
    return p;
}

static GLfloat *tri(GLfloat *p, const float *a, const float *b, const float *c) {
    float u[3] = {b[0] - a[0], b[1] - a[1], b[2] - a[2]}, v[3] = {c[0] - a[0], c[1] - a[1], c[2] - a[2]};
    float n[3] = {u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]};
    float l = sqrtf(n[0] * n[0] + n[1] * n[1] + n[2] * n[2]);
    if (l > 0)
        n[0] /= l, n[1] /= l, n[2] /= l;
    float mid[3] = {(a[0] + b[0] + c[0]) / 3, (a[1] + b[1] + c[1]) / 3 - 0.03f, (a[2] + b[2] + c[2]) / 3};
    if (n[0] * mid[0] + n[1] * mid[1] + n[2] * mid[2] < 0) {
        const float *t = b;
        b = c, c = t;
        n[0] = -n[0], n[1] = -n[1], n[2] = -n[2];
    }
    p = put(p, a[0], a[1], a[2], n[0], n[1], n[2]);
    p = put(p, b[0], b[1], b[2], n[0], n[1], n[2]);
    return put(p, c[0], c[1], c[2], n[0], n[1], n[2]);
}

static void make_meshes(void) {
    GLfloat *p = mesh;
    static const float n[6][3] = {{1, 0, 0}, {-1, 0, 0}, {0, 1, 0}, {0, -1, 0}, {0, 0, 1}, {0, 0, -1}};
    static const int quad[6][2] = {{-1, -1}, {1, -1}, {1, 1}, {-1, -1}, {1, 1}, {-1, 1}};
    for (int f = 0; f < 6; f++) {
        float u[3] = {n[f][0] != 0 ? 0.0f : 1.0f, n[f][0] != 0 ? 1.0f : 0.0f, 0};
        float v[3] = {n[f][1] * u[2] - n[f][2] * u[1], n[f][2] * u[0] - n[f][0] * u[2], n[f][0] * u[1] - n[f][1] * u[0]};
        for (int i = 0; i < 6; i++) {
            float q[3];
            for (int k = 0; k < 3; k++)
                q[k] = 0.5f * (n[f][k] + quad[i][0] * u[k] + quad[i][1] * v[k]);
            p = put(p, q[0], q[1], q[2], n[f][0], n[f][1], n[f][2]);
        }
    }
    /* The hoop: a torus round the z axis. */
    for (int i = 0; i < TORUS_SEG; i++)
        for (int j = 0; j < TORUS_SIDES; j++) {
            static const int corner[6][2] = {{0, 0}, {1, 0}, {1, 1}, {0, 0}, {1, 1}, {0, 1}};
            for (int c = 0; c < 6; c++) {
                float a = (i + corner[c][0]) * 6.2831853f / TORUS_SEG, b = (j + corner[c][1]) * 6.2831853f / TORUS_SIDES;
                float nx = cosf(b) * cosf(a), ny = cosf(b) * sinf(a), nz = sinf(b);
                p = put(p, HOOP_R * cosf(a) + HOOP_TUBE * nx, HOOP_R * sinf(a) + HOOP_TUBE * ny, HOOP_TUBE * nz, nx, ny, nz);
            }
        }
    /* The dart: a nose, two wing tips, a tail fin and the back. */
    float nose[3] = {0, 0, -0.75f}, lw[3] = {-0.6f, -0.05f, 0.3f}, rw[3] = {0.6f, -0.05f, 0.3f};
    float top[3] = {0, 0.28f, 0.25f}, bot[3] = {0, -0.12f, 0.2f}, back[3] = {0, 0.02f, 0.35f};
    p = tri(p, nose, top, lw);
    p = tri(p, nose, rw, top);
    p = tri(p, nose, lw, bot);
    p = tri(p, nose, bot, rw);
    p = tri(p, top, back, lw);
    p = tri(p, top, rw, back);
    p = tri(p, bot, lw, back);
    p = tri(p, bot, back, rw);
}

static const char *vs_src =
    "uniform mat4 vp;\n"
    "uniform mat4 model;\n"
    "uniform vec3 tint;\n"
    "attribute vec3 pos;\n"
    "attribute vec3 normal;\n"
    "varying vec3 color;\n"
    "varying float depth;\n"
    "void main() {\n"
    "  vec3 n = normalize((model * vec4(normal, 0.0)).xyz);\n"
    "  float l = max(dot(n, normalize(vec3(0.3, 0.8, 0.6))), 0.0);\n"
    "  float rim = pow(1.0 - abs(n.z), 2.0) * 0.25;\n"
    "  color = tint * (0.3 + 0.7 * l) + rim;\n"
    "  gl_Position = vp * model * vec4(pos, 1.0);\n"
    "  depth = gl_Position.w;\n"
    "}\n";

static const char *fs_src =
    "precision mediump float;\n"
    "uniform vec3 fog;\n"
    "varying vec3 color;\n"
    "varying float depth;\n"
    "void main() {\n"
    "  float f = clamp((depth - 25.0) / 70.0, 0.0, 1.0);\n"
    "  gl_FragColor = vec4(mix(color, fog, f), 1.0);\n"
    "}\n";

static GLuint shader(GLenum type, const char *src) {
    GLuint s = glCreateShader(type);
    GLint ok = 0;
    glShaderSource(s, 1, &src, NULL);
    glCompileShader(s);
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetShaderInfoLog(s, sizeof log, NULL, log);
        printf("hoopfly: shader: %s\n", log);
    }
    return s;
}

static void mat_mul(float *r, const float *a, const float *b) {
    float t[16];
    for (int i = 0; i < 4; i++)
        for (int j = 0; j < 4; j++) {
            float s = 0;
            for (int k = 0; k < 4; k++)
                s += a[k * 4 + j] * b[i * 4 + k];
            t[i * 4 + j] = s;
        }
    memcpy(r, t, sizeof t);
}

/* model = translate(x, y, z) * rotate z (roll) * rotate x (pitch) *
 * rotate y (yaw) * scale(sx, sy, sz). */
static void model_of(float *m, float x, float y, float z, float roll, float pitch, float yaw, float sx, float sy, float sz) {
    float cr = cosf(roll), sr = sinf(roll), cp = cosf(pitch), sp = sinf(pitch), cy = cosf(yaw), sy_ = sinf(yaw);
    float rz[16] = {cr, sr, 0, 0, -sr, cr, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    float rx[16] = {1, 0, 0, 0, 0, cp, sp, 0, 0, -sp, cp, 0, 0, 0, 0, 1};
    float ry[16] = {cy, 0, -sy_, 0, 0, 1, 0, 0, sy_, 0, cy, 0, 0, 0, 0, 1};
    float s[16] = {sx, 0, 0, 0, 0, sy, 0, 0, 0, 0, sz, 0, 0, 0, 0, 1};
    float t[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1};
    mat_mul(m, ry, s);
    mat_mul(m, rx, m);
    mat_mul(m, rz, m);
    mat_mul(m, t, m);
}

static void draw_mesh(int first, int count, const float *model, float r, float gg, float b) {
    glUniformMatrix4fv(u_model, 1, GL_FALSE, model);
    glUniform3f(u_tint, r, gg, b);
    glDrawArrays(GL_TRIANGLES, first, count);
}

static int gl_init(HWND client) {
    dpy = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    EGLint major = 0, minor = 0;
    int ok = dpy != EGL_NO_DISPLAY && eglInitialize(dpy, &major, &minor);
    check("eglInitialize", ok);
    if (!ok)
        return 0;
    static const EGLint attrs[] = {EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_DEPTH_SIZE, 24,
                                   EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_SURFACE_TYPE, EGL_WINDOW_BIT, EGL_NONE};
    EGLConfig cfg;
    EGLint n = 0;
    ok = eglChooseConfig(dpy, attrs, &cfg, 1, &n) && n == 1;
    check("eglChooseConfig", ok);
    if (!ok)
        return 0;
    eglBindAPI(EGL_OPENGL_ES_API);
    surf = eglCreateWindowSurface(dpy, cfg, (EGLNativeWindowType)client, NULL);
    static const EGLint cattrs[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    ctx = eglCreateContext(dpy, cfg, EGL_NO_CONTEXT, cattrs);
    ok = surf != EGL_NO_SURFACE && ctx != EGL_NO_CONTEXT && eglMakeCurrent(dpy, surf, surf, ctx);
    check("window surface and OpenGL ES 2 context", ok);
    if (!ok)
        return 0;
    if (selftest)
        printf("GL_RENDERER: %s\n", (const char *)glGetString(GL_RENDERER));
    GLuint vs = shader(GL_VERTEX_SHADER, vs_src), fs = shader(GL_FRAGMENT_SHADER, fs_src);
    prog = glCreateProgram();
    glAttachShader(prog, vs);
    glAttachShader(prog, fs);
    glLinkProgram(prog);
    GLint linked = 0;
    glGetProgramiv(prog, GL_LINK_STATUS, &linked);
    check("shaders compile and link", linked);
    if (!linked)
        return 0;
    u_vp = glGetUniformLocation(prog, "vp");
    u_model = glGetUniformLocation(prog, "model");
    u_tint = glGetUniformLocation(prog, "tint");
    u_fog = glGetUniformLocation(prog, "fog");
    a_pos = glGetAttribLocation(prog, "pos");
    a_normal = glGetAttribLocation(prog, "normal");
    make_meshes();
    glGenBuffers(1, &vbo);
    glBindBuffer(GL_ARRAY_BUFFER, vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof mesh, mesh, GL_STATIC_DRAW);
    glUseProgram(prog);
    glVertexAttribPointer(a_pos, 3, GL_FLOAT, GL_FALSE, 6 * sizeof(GLfloat), (void *)0);
    glVertexAttribPointer(a_normal, 3, GL_FLOAT, GL_FALSE, 6 * sizeof(GLfloat), (void *)(3 * sizeof(GLfloat)));
    glEnableVertexAttribArray(a_pos);
    glEnableVertexAttribArray(a_normal);
    glEnable(GL_DEPTH_TEST);
    eglSwapInterval(dpy, 1);
    return 1;
}

static const float fog_rgb[3] = {0.04f, 0.03f, 0.10f};

static void render(int w, int h) {
    glViewport(0, 0, w, h);
    glClearColor(fog_rgb[0], fog_rgb[1], fog_rgb[2], 1);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    glUniform3f(u_fog, fog_rgb[0], fog_rgb[1], fog_rgb[2]);

    /* The camera follows the dart a little, behind and above it. */
    float cx = g.x * 0.55f, cy = g.y * 0.55f + 0.55f, cz = 4.2f;
    float aspect = (float)w / h, f = 1.0f / tanf(0.5f * 1.05f), zn = 0.3f, zf = 120.0f;
    float proj[16] = {f / aspect, 0, 0, 0, 0, f, 0, 0, 0, 0, (zf + zn) / (zn - zf), -1, 0, 0, 2 * zf * zn / (zn - zf), 0};
    float tilt = -0.08f, ct = cosf(tilt), st = sinf(tilt);
    float rot[16] = {1, 0, 0, 0, 0, ct, st, 0, 0, -st, ct, 0, 0, 0, 0, 1};
    float view[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, -cx, -cy, -cz, 1};
    float vp[16], m[16];
    mat_mul(vp, rot, view);
    mat_mul(vp, proj, vp);
    glUniformMatrix4fv(u_vp, 1, GL_FALSE, vp);

    /* Hoops: the next one gold, those after it cyan, one flown through
     * green, one missed red. */
    int nxt = next_hoop();
    for (int i = 0; i < NHOOPS; i++) {
        struct hoop *hp = &g.hoops[i];
        float r = 0.2f, gg = 0.8f, b = 1.0f;
        if (hp->state == 1)
            r = 0.3f, gg = 1.0f, b = 0.35f;
        else if (hp->state == 2)
            r = 1.0f, gg = 0.25f, b = 0.2f;
        else if (i == nxt)
            r = 1.0f, gg = 0.8f, b = 0.15f;
        float grow = 1 + (hp->glow > 0 ? hp->glow * 0.5f : 0);
        float wob = i == nxt ? sinf(g.travel * 0.8f) * 0.05f : 0;
        model_of(m, hp->x, hp->y, hp->z, g.travel * 0.05f + i, wob, 0, grow, grow, 1);
        draw_mesh(torus_first, TORUS_VERTS, m, r, gg, b);
        struct block *bl = &g.blocks[i];
        if (bl->live) {
            model_of(m, bl->x, bl->y, bl->z, bl->spin * 0.6f, bl->spin, bl->spin * 0.8f, 1, 1, 1);
            draw_mesh(cube_first, CUBE_VERTS, m, 1.0f, 0.45f, 0.15f);
        }
    }

    /* The dart; it blinks while hurt and tumbles once the game is over. */
    int show = g.hurt <= 0 || ((int)(g.hurt * 10) & 1) == 0 || g.over;
    if (show) {
        float spin = g.over ? g.over_t * 3 : 0;
        model_of(m, g.x, g.y - (g.over ? g.over_t * 0.4f : 0), 0, g.bank + spin, g.pitch, 0, 1, 1, 1);
        draw_mesh(dart_first, DART_VERTS, m, 0.95f, 0.95f, 1.0f);
    }

    /* The corridor (after what is in it: llvmpipe then skips hidden
     * pixels): floor and ceiling tiles and wall posts, scrolling. */
    float off = fmodf(g.travel, TILE_LEN * 2);
    for (int i = 0; i < NTILES; i++) {
        float z = 6 - i * TILE_LEN + off - TILE_LEN * 2;
        int odd = ((int)floorf((g.travel - off) / TILE_LEN) + i) & 1;
        float shade = odd ? 0.22f : 0.14f;
        model_of(m, 0, -HALF_H - 0.1f, z, 0, 0, 0, HALF_W * 2, 0.2f, TILE_LEN * 0.96f);
        draw_mesh(cube_first, CUBE_VERTS, m, shade * 0.8f, shade * 0.6f, shade * 1.6f);
        model_of(m, 0, HALF_H + 0.1f, z, 0, 0, 0, HALF_W * 2, 0.2f, TILE_LEN * 0.96f);
        draw_mesh(cube_first, CUBE_VERTS, m, shade * 0.3f, shade * 0.25f, shade * 0.7f);
        if (i & 1)
            continue;
        for (int s = -1; s <= 1; s += 2) {
            model_of(m, s * (HALF_W + 0.1f), 0, z, 0, 0, 0, 0.2f, HALF_H * 2 + 0.4f, 0.3f);
            draw_mesh(cube_first, CUBE_VERTS, m, 0.9f, 0.35f, 0.75f);
        }
    }

    /* Lives: small darts in the top left corner, over everything. */
    float hh = 3.0f * tanf(0.5f * 1.05f), hw = hh * aspect;
    glUniformMatrix4fv(u_vp, 1, GL_FALSE, proj);
    glClear(GL_DEPTH_BUFFER_BIT);
    for (int i = 0; i < g.lives; i++) {
        model_of(m, -hw + 0.4f + i * 0.5f, hh - 0.35f, -3.0f, 0, 0.9f, 0, 0.35f, 0.35f, 0.35f);
        draw_mesh(dart_first, DART_VERTS, m, 1.0f, 0.45f, 0.55f);
    }
}

static void frame(HWND client) {
    if (ctx == EGL_NO_CONTEXT || closing)
        return;
    RECTL r;
    WinQueryWindowRect(client, &r);
    int w = r.xRight > 1 ? r.xRight : 1, h = r.yTop > 1 ? r.yTop : 1;
    ULONG now = ms();
    float dt = selftest ? 1.0f / 30 : (now - last_ms) / 1000.0f;
    last_ms = now;
    if (dt > 0.05f)
        dt = 0.05f;
    step(dt);
    render(w, h);
    eglSwapBuffers(dpy, surf);
    frames++;
    if (now - title_ms >= 250 || g.over) {
        static int shown_score = -1, shown_lives = -1, shown_over = -1, shown_paused = -1, shown_waiting = -1;
        if (g.score != shown_score || g.lives != shown_lives || g.over != shown_over || g.paused != shown_paused ||
            g.waiting != shown_waiting) {
            shown_waiting = g.waiting;
            show_title();
            shown_score = g.score, shown_lives = g.lives, shown_over = g.over, shown_paused = g.paused;
        }
        title_ms = now;
    }
}

/* The selftest: a frame shows the dart in front of the corridor, the
 * autopilot flies through hoops, a missed hoop costs a life, the game
 * ends with no lives and starts again. */
static void run_selftest(HAB hab, HWND client) {
    RECTL r;
    WinQueryWindowRect(client, &r);
    int w = r.xRight, h = r.yTop;
    new_game();
    frame(client);
    static unsigned char strip[40 * 1200 * 4];
    int sh = h > 1200 ? 1200 : h, light = 0;
    render(w, h);
    glReadPixels(w / 2 - 20, 0, 40, sh, GL_RGBA, GL_UNSIGNED_BYTE, strip);
    for (int i = 0; i < 40 * sh; i++)
        light += strip[i * 4] > 150 && strip[i * 4 + 1] > 150 && strip[i * 4 + 2] > 150;
    printf("light pixels down the middle: %d\n", light);
    check("the dart is drawn (light pixels down the middle)", light > 20);
    check("no GL error", glGetError() == GL_NO_ERROR);
    ULONG start = ms();
    while (frames < 400 && g.score < 4 && !g.over) {
        QMSG q;
        while (WinPeekMsg(hab, &q, NULLHANDLE, 0, 0, PM_REMOVE))
            WinDispatchMsg(hab, &q);
        frame(client);
    }
    printf("%d frames in %lu ms; score %d, lives %d\n", frames, (unsigned long)(ms() - start), g.score, g.lives);
    check("the autopilot flies through 4 hoops without losing a life", g.score >= 4 && g.lives == 3);
    int n = next_hoop();
    g.hoops[n].z = -0.01f;
    g.x = g.hoops[n].x + HOOP_R * 2 > HALF_W - 0.5f ? g.hoops[n].x - HOOP_R * 2 : g.hoops[n].x + HOOP_R * 2;
    g.y = g.hoops[n].y;
    selftest = 0;
    g.mouse = 0;
    step(0.01f);
    selftest = 1;
    check("missing a hoop costs a life", g.lives == 2 && g.hoops[n].state == 2);
    g.hurt = 0;
    lose_life();
    g.hurt = 0;
    lose_life();
    check("the game ends with no lives", g.over && g.lives == 0 && g.best >= 4);
    for (int i = 0; i < 10; i++)
        frame(client);
    new_game();
    check("Space starts again", !g.over && g.lives == 3 && g.score == 0);
    check("no GL error after flying", glGetError() == GL_NO_ERROR);
}

static MRESULT EXPENTRY client_proc(HWND hwnd, ULONG msg, MPARAM mp1, MPARAM mp2) {
    switch (msg) {
    case WM_PAINT: {
        HPS hps = WinBeginPaint(hwnd, NULLHANDLE, NULL);
        WinEndPaint(hps);
        frame(hwnd);
        return 0;
    }
    case WM_TIMER:
        frame(hwnd);
        return 0;
    case WM_CHAR: {
        USHORT fl = SHORT1FROMMP(mp1), vk = SHORT2FROMMP(mp2);
        UCHAR ch = CHAR1FROMMP(mp2);
        int down = !(fl & KC_KEYUP);
        if (down && g.waiting && (fl & KC_VIRTUALKEY) && vk >= VK_LEFT && vk <= VK_DOWN) {
            g.waiting = 0;
            last_ms = ms();
            show_title();
        }
        if (fl & KC_VIRTUALKEY) {
            switch (vk) {
            case VK_LEFT: g.keys[0] = down; return (MRESULT)TRUE;
            case VK_RIGHT: g.keys[1] = down; return (MRESULT)TRUE;
            case VK_UP: g.keys[2] = down; return (MRESULT)TRUE;
            case VK_DOWN: g.keys[3] = down; return (MRESULT)TRUE;
            case VK_ESC:
                if (down)
                    WinPostMsg(hwnd, WM_CLOSE, MPVOID, MPVOID);
                return (MRESULT)TRUE;
            case VK_SPACE:
            case VK_NEWLINE:
            case VK_ENTER:
                if (down && g.over && g.over_t > 0.8f)
                    new_game();
                return (MRESULT)TRUE;
            }
        }
        if (down && (fl & KC_CHAR) && (ch == 'p' || ch == 'P')) {
            g.paused = !g.paused;
            last_ms = ms();
            show_title();
            return (MRESULT)TRUE;
        }
        if (down && (fl & KC_CHAR) && ch == ' ' && g.over && g.over_t > 0.8f) {
            new_game();
            return (MRESULT)TRUE;
        }
        break;
    }
    case WM_MOUSEMOVE: {
        SHORT px = (SHORT)SHORT1FROMMP(mp1), py = (SHORT)SHORT2FROMMP(mp1);
        RECTL r;
        WinQueryWindowRect(hwnd, &r);
        if (r.xRight > 0 && r.yTop > 0) {
            float mx = ((float)px / r.xRight * 2 - 1) * HALF_W * 1.1f;
            float my = ((float)py / r.yTop * 2 - 1) * HALF_H * 1.2f;
            if (g.mouse_ms && (fabsf(mx - g.mx) > 0.02f || fabsf(my - g.my) > 0.02f))
                g.mouse = 1;
            g.mx = mx, g.my = my;
            g.mouse_ms = ms();
        }
        break;
    }
    case WM_BUTTON1DOWN:
        WinSetFocus(HWND_DESKTOP, hwnd);
        if (g.waiting) {
            g.waiting = 0;
            g.mouse = 1;
            show_title();
        }
        if (g.over && g.over_t > 0.8f)
            new_game();
        break;
    case WM_ERASEBACKGROUND:
        return (MRESULT)FALSE;
    }
    return WinDefWindowProc(hwnd, msg, mp1, mp2);
}

int main(int argc, char **argv) {
    for (int i = 1; i < argc; i++)
        selftest |= argv[i][0] == '/' && (argv[i][1] == 's' || argv[i][1] == 'S');
    HAB hab = WinInitialize(0);
    HMQ hmq = WinCreateMsgQueue(hab, 0);
    check("WinInitialize, WinCreateMsgQueue", hab && hmq);
    WinRegisterClass(hab, "HoopFlyer", client_proc, CS_SIZEREDRAW, 0);
    ULONG fl = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST | FCF_ICON;
    HWND client = NULLHANDLE;
    frame_hwnd = WinCreateStdWindow(HWND_DESKTOP, 0, &fl, "HoopFlyer", "Hoop Flyer", 0, NULLHANDLE, ID_MAIN, &client);
    check("WinCreateStdWindow", frame_hwnd && client);
    LONG sw = WinQuerySysValue(HWND_DESKTOP, SV_CXSCREEN), sh = WinQuerySysValue(HWND_DESKTOP, SV_CYSCREEN);
    LONG ww = sw * 2 / 3, wh = ww * 3 / 4;
    if (wh > sh * 4 / 5)
        wh = sh * 4 / 5, ww = wh * 4 / 3;
    if (ww > 1024)
        ww = 1024, wh = 768;
    if (selftest)
        ww = 640, wh = 480;
    WinSetWindowPos(frame_hwnd, HWND_TOP, (sw - ww) / 2, (sh - wh) / 2, ww, wh, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ACTIVATE);
    WinSetFocus(HWND_DESKTOP, client);
    rng = selftest ? 4242 : ms() | 1;
    new_game();
    last_ms = title_ms = ms();
    int ok = gl_init(client);
    if (ok && selftest) {
        run_selftest(hab, client);
        closing = 1;
        WinPostMsg(client, WM_CLOSE, MPVOID, MPVOID);
    } else if (ok) {
        g.waiting = 1;
        show_title();
        WinStartTimer(hab, client, 1, 15);
    } else {
        if (!selftest)
            WinMessageBox(HWND_DESKTOP, frame_hwnd, "Hoop Flyer needs OpenGL ES 2 (EGL.DLL), which did not start.",
                          "Hoop Flyer", 0, MB_OK | MB_ERROR);
        WinPostMsg(client, WM_CLOSE, MPVOID, MPVOID);
    }
    QMSG q;
    while (WinGetMsg(hab, &q, NULLHANDLE, 0, 0))
        WinDispatchMsg(hab, &q);
    if (dpy != EGL_NO_DISPLAY) {
        eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
        if (ctx != EGL_NO_CONTEXT)
            eglDestroyContext(dpy, ctx);
        if (surf != EGL_NO_SURFACE)
            eglDestroySurface(dpy, surf);
        eglTerminate(dpy);
    }
    WinDestroyWindow(frame_hwnd);
    WinDestroyMsgQueue(hmq);
    WinTerminate(hab);
    if (selftest)
        printf("hoopfly selftest done: %d failure(s)\n", failures);
    return failures != 0;
}
