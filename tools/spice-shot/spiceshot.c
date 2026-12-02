/* spice-shot: a screenshot of what a QEMU from UTM.app shows on its SPICE
 * display when the GL console is on (`-spice unix=on,addr=SOCK,gl=on`, as
 * `cargo xtask run --virtio-gpu-gl` starts it). QEMU's screendump only sees
 * black there, and no other SPICE viewer is at hand on macOS.
 *
 * UTM's QEMU draws the guest's scanout into a global IOSurface (BGRA) and
 * gives the SPICE client a pipe with the IOSurface's ID in it (UTM's qemu,
 * ui/spice-display.c: spice_iosurface_create_fd); each frame is a gl-draw,
 * which the client answers with gl_draw_done. This client connects with UTM's
 * own spice-client-glib, looks the IOSurface up and, after WAIT seconds,
 * writes its pixels as a PPM (top row first, as the host shows them).
 *
 *   spice-shot SOCK OUT.ppm [WAIT [COUNT [INTERVAL]]]
 *
 * prints "spice-shot: WxH fourcc F y0top N, D frame(s) drawn" for each
 * picture and exits 0 once they are written (1: no GL scanout within
 * WAIT + 10 s). With COUNT > 1 it takes COUNT pictures INTERVAL seconds
 * apart (OUT-1.ppm, OUT-2.ppm ...) in one connection: UTM's QEMU passes
 * the IOSurface's ID to the first client only, until the scanout changes.
 * A picture is read 30 ms after its draw (SPICE_SHOT_DELAY_MS).
 *
 * UTM ships no SPICE or GLib headers: the few calls are declared here (GLib
 * 2.x, spice-gtk 0.4x's SpiceGlScanout). */
#include <CoreFoundation/CoreFoundation.h>
#include <IOSurface/IOSurface.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

typedef void *gpointer;
typedef int gboolean;
typedef struct {
    int fd;
    uint32_t width, height, stride, format;
    gboolean y0top;
} SpiceGlScanout;

void *spice_session_new(void);
gboolean spice_session_connect(void *session);
gboolean spice_channel_connect(void *channel);
const SpiceGlScanout *spice_display_channel_get_gl_scanout(void *channel);
void spice_display_channel_gl_draw_done(void *channel);
void g_object_set(void *object, const char *first, ...);
void g_object_get(void *object, const char *first, ...);
unsigned long g_signal_connect_data(void *instance, const char *signal, void (*handler)(void), gpointer data,
                                    void *destroy, int flags);
void *g_main_loop_new(void *context, gboolean running);
void g_main_loop_run(void *loop);
void g_main_loop_quit(void *loop);
unsigned g_timeout_add(unsigned ms, gboolean (*f)(gpointer), gpointer data);

#define SPICE_CHANNEL_DISPLAY 2

static void *loop;
static const char *out;
static double wait_s, start, interval_s;
static int count = 1, taken;
static IOSurfaceRef surface;
static SpiceGlScanout info;
static unsigned frames;
static int done;

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

static int save(void) {
    if (!surface)
        return 0;
    char name[1024];
    if (count > 1) {
        const char *dot = strrchr(out, '.');
        int stem = dot ? (int)(dot - out) : (int)strlen(out);
        snprintf(name, sizeof name, "%.*s-%d%s", stem, out, taken + 1, dot ? dot : "");
    } else {
        snprintf(name, sizeof name, "%s", out);
    }
    IOSurfaceLock(surface, kIOSurfaceLockReadOnly, NULL);
    const uint8_t *base = IOSurfaceGetBaseAddress(surface);
    size_t bpr = IOSurfaceGetBytesPerRow(surface), w = IOSurfaceGetWidth(surface), h = IOSurfaceGetHeight(surface);
    OSType fmt = IOSurfaceGetPixelFormat(surface);
    FILE *f = fopen(name, "wb");
    if (!f) {
        IOSurfaceUnlock(surface, kIOSurfaceLockReadOnly, NULL);
        perror(name);
        return 0;
    }
    fprintf(f, "P6\n%zu %zu\n255\n", w, h);
    for (size_t y = 0; y < h; y++) {
        const uint8_t *p = base + y * bpr;
        for (size_t x = 0; x < w; x++, p += 4) {
            uint8_t rgb[3] = {p[2], p[1], p[0]};
            if (fmt == 'RGBA') {
                rgb[0] = p[0];
                rgb[2] = p[2];
            }
            fwrite(rgb, 1, 3, f);
        }
    }
    fclose(f);
    IOSurfaceUnlock(surface, kIOSurfaceLockReadOnly, NULL);
    printf("spice-shot: %zux%zu fourcc %.4s y0top %d, %u frame(s) drawn\n", w, h, (const char *)&(uint32_t){__builtin_bswap32(fmt)},
           info.y0top, frames);
    return 1;
}

static int due(void) {
    return now() - start >= wait_s + taken * interval_s;
}

static void finish(void) {
    if (!done && save() && ++taken >= count) {
        done = 1;
        g_main_loop_quit(loop);
    }
}

static void on_scanout(void *channel, void *pspec, gpointer data) {
    const SpiceGlScanout *s = spice_display_channel_get_gl_scanout(channel);
    if (!s || s->fd < 0)
        return;
    info = *s;
    struct pollfd p = {s->fd, POLLIN, 0};
    if (poll(&p, 1, 1000) != 1 || (p.revents & (POLLHUP | POLLIN)) != POLLIN)
        return;
    IOSurfaceID id = 0;
    if (read(s->fd, &id, sizeof id) != sizeof id)
        return;
    IOSurfaceRef n = IOSurfaceLookup(id);
    if (!n)
        return;
    if (surface)
        CFRelease(surface);
    surface = n;
}

static void on_draw(void *channel, unsigned x, unsigned y, unsigned w, unsigned h, gpointer data) {
    frames++;
    if (due()) {
        /* Let the host's blit into the IOSurface finish before reading
         * it: UTM's QEMU blits 3D scanouts with Metal without waiting,
         * and reading at once caught half-blitted frames (4 of 25 torn
         * pictures; none after 30 ms). The draw is not acknowledged yet,
         * so no newer frame is blitted meanwhile. SPICE_SHOT_DELAY_MS
         * changes the wait. */
        const char *d = getenv("SPICE_SHOT_DELAY_MS");
        usleep((d ? atoi(d) : 30) * 1000);
        finish();
    }
    spice_display_channel_gl_draw_done(channel);
}

static void on_channel(void *session, void *channel, gpointer data) {
    int type = 0;
    g_object_get(channel, "channel-type", &type, NULL);
    if (type == SPICE_CHANNEL_DISPLAY) {
        g_signal_connect_data(channel, "notify::gl-scanout", (void (*)(void))on_scanout, NULL, NULL, 0);
        g_signal_connect_data(channel, "gl-draw", (void (*)(void))on_draw, NULL, NULL, 0);
    }
    spice_channel_connect(channel);
}

/* A screen that does not change sends no gl-draw: take what is there. */
static gboolean on_timer(gpointer data) {
    if (due())
        finish();
    if (!done && !taken && now() - start >= wait_s + 10) {
        fprintf(stderr, "spice-shot: no GL scanout from the display\n");
        exit(1);
    }
    return 1;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: spice-shot SOCK OUT.ppm [WAIT [COUNT [INTERVAL]]]\n");
        return 2;
    }
    out = argv[2];
    wait_s = argc > 3 ? atof(argv[3]) : 2;
    count = argc > 4 ? atoi(argv[4]) : 1;
    interval_s = argc > 5 ? atof(argv[5]) : 1;
    if (count < 1)
        count = 1;
    start = now();
    void *session = spice_session_new();
    g_object_set(session, "unix-path", argv[1], "gl-scanout", 1, NULL);
    g_signal_connect_data(session, "channel-new", (void (*)(void))on_channel, NULL, NULL, 0);
    if (!spice_session_connect(session)) {
        fprintf(stderr, "spice-shot: cannot connect to %s\n", argv[1]);
        return 1;
    }
    loop = g_main_loop_new(NULL, 0);
    g_timeout_add(250, on_timer, NULL);
    g_main_loop_run(loop);
    return 0;
}
