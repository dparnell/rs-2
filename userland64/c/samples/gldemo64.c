/* GLDEMO64.EXE: OpenGL ES 2 in a Presentation Manager window through
 * EGL.DLL (Mesa, docs/GPU.md): a spinning, lit cube drawn by shaders,
 * shown with eglSwapBuffers. The title bar counts frames per second.
 *
 * /SELFTEST checks EGL and GL (configs, contexts, a cleared colour read
 * back, the cube's pixels, a desktop OpenGL context too), closes after a
 * few frames and prints PASS/FAIL lines and "gldemo64 selftest done: N
 * failure(s)". */

#include <os2.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

#include <EGL/egl.h>
#include <GLES2/gl2.h>

#define ID_MAIN 1

static int selftest, failures, frames, closing;
static HWND frame_hwnd;
static EGLDisplay dpy = EGL_NO_DISPLAY;
static EGLSurface surf = EGL_NO_SURFACE;
static EGLContext ctx = EGL_NO_CONTEXT;
static GLuint prog;
static GLint u_mvp, u_model, a_pos, a_normal;
static ULONG t0, fps_t, fps_frames;

static void check(const char *what, int ok) {
    if (!selftest)
        return;
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
    if (!ok)
        failures++;
}

/* Free memory in MB (the selftest shows what contexts cost). */
static unsigned long free_mb(void) {
    ULONG v = 0;
    DosQuerySysInfo(QSV_TOTAVAILMEM, QSV_TOTAVAILMEM, &v, sizeof v);
    return v >> 20;
}

static ULONG ms(void) {
    ULONG v = 0;
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &v, sizeof v);
    return v;
}

static const char *vs_src =
    "uniform mat4 mvp;\n"
    "uniform mat4 model;\n"
    "attribute vec3 pos;\n"
    "attribute vec3 normal;\n"
    "varying vec3 color;\n"
    "void main() {\n"
    "  vec3 n = normalize((model * vec4(normal, 0.0)).xyz);\n"
    "  float l = max(dot(n, normalize(vec3(0.4, 0.6, 1.0))), 0.0);\n"
    "  color = (abs(normal) * 0.7 + 0.3) * (0.25 + 0.75 * l);\n"
    "  gl_Position = mvp * vec4(pos, 1.0);\n"
    "}\n";

static const char *fs_src =
    "precision mediump float;\n"
    "varying vec3 color;\n"
    "void main() { gl_FragColor = vec4(color, 1.0); }\n";

static GLuint shader(GLenum type, const char *src) {
    GLuint s = glCreateShader(type);
    GLint ok = 0;
    glShaderSource(s, 1, &src, NULL);
    glCompileShader(s);
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetShaderInfoLog(s, sizeof log, NULL, log);
        printf("gldemo64: shader: %s\n", log);
    }
    return s;
}

/* The cube: 6 faces of 2 triangles, position then normal. */
static GLfloat cube[36 * 6];

static void make_cube(void) {
    static const float n[6][3] = {{1, 0, 0}, {-1, 0, 0}, {0, 1, 0}, {0, -1, 0}, {0, 0, 1}, {0, 0, -1}};
    static const int quad[6][2] = {{-1, -1}, {1, -1}, {1, 1}, {-1, -1}, {1, 1}, {-1, 1}};
    GLfloat *p = cube;
    for (int f = 0; f < 6; f++) {
        /* Two axes across the face: u, and v = normal x u. */
        float u[3] = {n[f][0] != 0 ? 0.0f : 1.0f, n[f][0] != 0 ? 1.0f : 0.0f, 0};
        float v[3] = {n[f][1] * u[2] - n[f][2] * u[1], n[f][2] * u[0] - n[f][0] * u[2], n[f][0] * u[1] - n[f][1] * u[0]};
        for (int i = 0; i < 6; i++) {
            for (int k = 0; k < 3; k++)
                *p++ = 0.5f * (n[f][k] + quad[i][0] * u[k] + quad[i][1] * v[k]);
            for (int k = 0; k < 3; k++)
                *p++ = n[f][k];
        }
    }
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

static int gl_init(HWND client) {
    if (selftest)
        printf("free memory: %lu MB; eglGetDisplay at %p\n", free_mb(), (void *)eglGetDisplay);
    dpy = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    check("eglGetDisplay", dpy != EGL_NO_DISPLAY);
    EGLint major = 0, minor = 0;
    int ok = eglInitialize(dpy, &major, &minor);
    check("eglInitialize", ok && major == 1 && minor >= 4);
    if (!ok)
        return 0;
    if (selftest)
        printf("EGL %d.%d, %s, %s\n", major, minor, eglQueryString(dpy, EGL_VENDOR), eglQueryString(dpy, EGL_CLIENT_APIS));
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
    check("eglCreateWindowSurface", surf != EGL_NO_SURFACE);
    static const EGLint cattrs[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    ctx = eglCreateContext(dpy, cfg, EGL_NO_CONTEXT, cattrs);
    check("eglCreateContext (OpenGL ES 2)", ctx != EGL_NO_CONTEXT);
    if (surf == EGL_NO_SURFACE || ctx == EGL_NO_CONTEXT)
        return 0;
    ok = eglMakeCurrent(dpy, surf, surf, ctx);
    check("eglMakeCurrent", ok);
    if (!ok)
        return 0;
    const char *ver = (const char *)glGetString(GL_VERSION);
    const char *ren = (const char *)glGetString(GL_RENDERER);
    check("GL_VERSION is OpenGL ES", ver && !strncmp(ver, "OpenGL ES", 9));
    if (selftest)
        printf("GL_VERSION: %s\nGL_RENDERER: %s\nfree memory with an ES context: %lu MB\n", ver ? ver : "?", ren ? ren : "?", free_mb());

    /* A cleared colour reads back. */
    glClearColor(0.0f, 1.0f, 0.0f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    unsigned char px[4] = {0};
    glReadPixels(1, 1, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px);
    if (selftest)
        printf("cleared pixel: %d %d %d %d\n", px[0], px[1], px[2], px[3]);
    check("glClear, glReadPixels", px[0] == 0 && px[1] == 255 && px[2] == 0);

    GLuint vs = shader(GL_VERTEX_SHADER, vs_src), fs = shader(GL_FRAGMENT_SHADER, fs_src);
    prog = glCreateProgram();
    glAttachShader(prog, vs);
    glAttachShader(prog, fs);
    glLinkProgram(prog);
    GLint linked = 0;
    glGetProgramiv(prog, GL_LINK_STATUS, &linked);
    check("shaders compile and link", linked);
    u_mvp = glGetUniformLocation(prog, "mvp");
    u_model = glGetUniformLocation(prog, "model");
    a_pos = glGetAttribLocation(prog, "pos");
    a_normal = glGetAttribLocation(prog, "normal");
    make_cube();
    glEnable(GL_DEPTH_TEST);
    return linked;
}

static void draw(HWND client) {
    if (ctx == EGL_NO_CONTEXT || closing)
        return;
    RECTL r;
    WinQueryWindowRect(client, &r);
    int w = r.xRight > 1 ? r.xRight : 1, h = r.yTop > 1 ? r.yTop : 1;
    glViewport(0, 0, w, h);
    glClearColor(0.05f, 0.08f, 0.2f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);

    float t = (ms() - t0) / 1000.0f;
    float a = t * 0.9f, b = t * 0.6f;
    float ca = cosf(a), sa = sinf(a), cb = cosf(b), sb = sinf(b);
    float ry[16] = {ca, 0, -sa, 0, 0, 1, 0, 0, sa, 0, ca, 0, 0, 0, 0, 1};
    float rx[16] = {1, 0, 0, 0, 0, cb, sb, 0, 0, -sb, cb, 0, 0, 0, 0, 1};
    float model[16], mvp[16];
    mat_mul(model, rx, ry);
    float aspect = (float)w / h, f = 1.0f / tanf(0.5f * 0.9f), zn = 0.5f, zf = 10.0f;
    float proj[16] = {f / aspect, 0, 0, 0, 0, f, 0, 0, 0, 0, (zf + zn) / (zn - zf), -1, 0, 0, 2 * zf * zn / (zn - zf), 0};
    float view[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, -2.6f, 1};
    mat_mul(mvp, view, model);
    mat_mul(mvp, proj, mvp);

    glUseProgram(prog);
    glUniformMatrix4fv(u_mvp, 1, GL_FALSE, mvp);
    glUniformMatrix4fv(u_model, 1, GL_FALSE, model);
    glVertexAttribPointer(a_pos, 3, GL_FLOAT, GL_FALSE, 6 * sizeof(GLfloat), cube);
    glVertexAttribPointer(a_normal, 3, GL_FLOAT, GL_FALSE, 6 * sizeof(GLfloat), cube + 3);
    glEnableVertexAttribArray(a_pos);
    glEnableVertexAttribArray(a_normal);
    glDrawArrays(GL_TRIANGLES, 0, 36);

    if (selftest && frames == 0) {
        /* The middle is the cube (lit, not the background), a corner the
         * background. */
        unsigned char mid[4] = {0}, corner[4] = {0};
        glReadPixels(w / 2, h / 2, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, mid);
        glReadPixels(1, 1, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, corner);
        printf("middle %d %d %d, corner %d %d %d\n", mid[0], mid[1], mid[2], corner[0], corner[1], corner[2]);
        check("glDrawArrays draws the cube", mid[0] + mid[1] + mid[2] > 60 && !(mid[0] == 13 && mid[1] == 20 && mid[2] == 51));
        check("the background is around it", corner[0] < 30 && corner[1] < 40 && corner[2] > 30 && corner[2] < 80);
        check("no GL error", glGetError() == GL_NO_ERROR);
    }
    int swapped = eglSwapBuffers(dpy, surf);
    if (selftest && frames == 0)
        check("eglSwapBuffers", swapped);
    frames++;
    fps_frames++;
    ULONG now = ms();
    if (now - fps_t >= 1000) {
        char title[64];
        snprintf(title, sizeof title, "OpenGL ES on rs2 - %lu fps", (unsigned long)(fps_frames * 1000 / (now - fps_t)));
        WinSetWindowText(frame_hwnd, title);
        fps_t = now;
        fps_frames = 0;
    }
}

/* A desktop OpenGL context on a pbuffer: the compatibility profile. */
static void check_desktop_gl(void) {
    static const EGLint attrs[] = {EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT, EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_NONE};
    static const EGLint pattrs[] = {EGL_WIDTH, 16, EGL_HEIGHT, 16, EGL_NONE};
    EGLConfig cfg;
    EGLint n = 0;
    int ok = eglBindAPI(EGL_OPENGL_API) && eglChooseConfig(dpy, attrs, &cfg, 1, &n) && n == 1;
    check("eglBindAPI(EGL_OPENGL_API), a desktop GL config", ok);
    if (!ok)
        return;
    EGLSurface pb = eglCreatePbufferSurface(dpy, cfg, pattrs);
    EGLContext gl = eglCreateContext(dpy, cfg, EGL_NO_CONTEXT, NULL);
    ok = pb != EGL_NO_SURFACE && gl != EGL_NO_CONTEXT && eglMakeCurrent(dpy, pb, pb, gl);
    check("desktop GL context on a pbuffer", ok);
    if (ok) {
        const char *ver = (const char *)glGetString(GL_VERSION);
        printf("desktop GL_VERSION: %s\nfree memory with a GL context too: %lu MB\n", ver ? ver : "?", free_mb());
        /* virgl gives 2.1 when the host has GLSL 1.30 (ANGLE on macOS). */
        const char *ren = (const char *)glGetString(GL_RENDERER);
        char least = ren && strncmp(ren, "virgl", 5) == 0 ? '2' : '3';
        check("desktop GL version is 3 or later (2 on virgl)", ver && ver[0] >= least && ver[0] <= '9');
        glClearColor(1.0f, 0.0f, 0.0f, 1.0f);
        glClear(GL_COLOR_BUFFER_BIT);
        unsigned char px[4] = {0};
        glReadPixels(0, 0, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px);
        check("desktop GL clear reads back", px[0] == 255 && px[1] == 0 && px[2] == 0);
    }
    eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    if (gl != EGL_NO_CONTEXT)
        eglDestroyContext(dpy, gl);
    if (pb != EGL_NO_SURFACE)
        eglDestroySurface(dpy, pb);
    eglBindAPI(EGL_OPENGL_ES_API);
}

/* eglSwapBuffers shows the picture in the window the right way up: the
 * bottom left quarter red, the rest blue, read back from the window. */
static void check_present(HWND client) {
    RECTL r;
    WinQueryWindowRect(client, &r);
    int w = r.xRight, h = r.yTop;
    glViewport(0, 0, w, h);
    glClearColor(0.0f, 0.0f, 1.0f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    glEnable(GL_SCISSOR_TEST);
    glScissor(0, 0, w / 2, h / 2);
    glClearColor(1.0f, 0.0f, 0.0f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    glDisable(GL_SCISSOR_TEST);
    eglSwapBuffers(dpy, surf);
    HPS hps = WinGetPS(client);
    GpiCreateLogColorTable(hps, 0, LCOLF_RGB, 0, 0, NULL);
    POINTL low = {w / 4, h / 4}, high = {w * 3 / 4, h * 3 / 4};
    LONG a = GpiQueryPel(hps, &low), b = GpiQueryPel(hps, &high);
    WinReleasePS(hps);
    printf("window pels: bottom left %06lx, top right %06lx\n", (unsigned long)a, (unsigned long)b);
    check("the swapped picture is in the window the right way up", a == 0xff0000 && b == 0x0000ff);
}

static MRESULT EXPENTRY client_proc(HWND hwnd, ULONG msg, MPARAM mp1, MPARAM mp2) {
    switch (msg) {
    case WM_PAINT: {
        HPS hps = WinBeginPaint(hwnd, NULLHANDLE, NULL);
        WinEndPaint(hps);
        draw(hwnd);
        return 0;
    }
    case WM_TIMER:
        draw(hwnd);
        if (selftest && frames >= 10 && !closing) {
            ULONG took = ms() - t0;
            printf("%d frames in %lu ms\n", frames, (unsigned long)took);
            check_present(hwnd);
            check_desktop_gl();
            eglMakeCurrent(dpy, surf, surf, ctx);
            closing = 1;
            WinPostMsg(hwnd, WM_CLOSE, MPVOID, MPVOID);
        }
        return 0;
    case WM_ERASEBACKGROUND:
        return (MRESULT)FALSE;
    }
    return WinDefWindowProc(hwnd, msg, mp1, mp2);
}

int main(int argc, char **argv) {
    for (int i = 1; i < argc; i++) {
        const char *a = argv[i];
        selftest |= a[0] == '/' && (a[1] == 's' || a[1] == 'S');
    }
    HAB hab = WinInitialize(0);
    HMQ hmq = WinCreateMsgQueue(hab, 0);
    check("WinInitialize, WinCreateMsgQueue", hab && hmq);
    WinRegisterClass(hab, "GLDemo64", client_proc, CS_SIZEREDRAW, 0);
    ULONG fl = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST;
    HWND client = NULLHANDLE;
    frame_hwnd = WinCreateStdWindow(HWND_DESKTOP, 0, &fl, "GLDemo64", "OpenGL ES on rs2", 0, NULLHANDLE, ID_MAIN, &client);
    check("WinCreateStdWindow", frame_hwnd && client);
    WinSetWindowPos(frame_hwnd, HWND_TOP, 60, 60, 420, 360, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ACTIVATE);
    t0 = fps_t = ms();
    if (gl_init(client))
        WinStartTimer(hab, client, 1, 15);
    else if (selftest)
        WinPostMsg(client, WM_CLOSE, MPVOID, MPVOID);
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
        printf("gldemo64 selftest done: %d failure(s)\n", failures);
    return failures != 0;
}
