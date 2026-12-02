/* SVGA64.EXE: checks the kernel's VMware SVGA3D interface (RS2API
 * 713-715, kernel/src/api/svga.rs) without Mesa, the way Mesa's svga
 * winsys will use it: it opens the device, reads the parameters and the
 * device capabilities, makes a DX context and two 64x64 render targets
 * bound to buffers of its own (mapped), then in fenced command buffers:
 * - a render-target view cleared to (0.25, 0.5, 0.75, 1) and read back
 *   into the buffer;
 * - a pattern written into the other buffer, uploaded to its surface
 *   (UPDATE_GB_SURFACE), copied on the GPU into the first surface
 *   (DX_PRED_COPY_REGION) and read back;
 * - a command buffer the device refuses (a readback of a surface that does
 *   not exist), then a good one, which must still run;
 * checking the pixels through the mappings each time. Then fences,
 * SYNCCPU and everything freed.
 *
 * Needs VMware with "Accelerate 3D graphics" (docs/GPU.md, "VMware
 * SVGA3D"); elsewhere it says so and passes. Prints PASS/FAIL lines and
 * "svga64 selftest done: N failure(s)", on the screen and as "svga64:"
 * lines in the serial log. */
#include <os2.h>
#include <stdint.h>
#include <stdio.h>
#include <stdarg.h>
#include <string.h>

ULONG APIENTRY Rs2DebugTrace(const char *psz) __asm__("RS2API.4");
ULONG APIENTRY Rs2SvgaOpen(ULONG *phsvga) __asm__("RS2API.713");
ULONG APIENTRY Rs2SvgaClose(ULONG hsvga) __asm__("RS2API.714");
ULONG APIENTRY Rs2SvgaIoctl(ULONG hsvga, ULONG request, void *arg) __asm__("RS2API.715");

/* Linux's vmwgfx_drm.h. */
#define DRM_VMW_GET_PARAM 0
#define DRM_VMW_ALLOC_DMABUF 1
#define DRM_VMW_UNREF_DMABUF 2
#define DRM_VMW_UNREF_CONTEXT 8
#define DRM_VMW_UNREF_SURFACE 10
#define DRM_VMW_EXECBUF 12
#define DRM_VMW_GET_3D_CAP 13
#define DRM_VMW_FENCE_WAIT 14
#define DRM_VMW_FENCE_SIGNALED 15
#define DRM_VMW_SYNCCPU 25
#define DRM_VMW_CREATE_EXTENDED_CONTEXT 26
#define DRM_VMW_GB_SURFACE_CREATE_EXT 27
#define RS2_VMW_MAP 0x80

#define DRM_VMW_PARAM_3D 2
#define DRM_VMW_PARAM_HW_CAPS 3
#define DRM_VMW_PARAM_MAX_MOB_MEMORY 9
#define DRM_VMW_PARAM_MAX_MOB_SIZE 10
#define DRM_VMW_PARAM_DX 12
#define DRM_VMW_PARAM_HW_CAPS2 13
#define DRM_VMW_PARAM_SM4_1 14
#define DRM_VMW_PARAM_SM5 15
#define DRM_VMW_PARAM_GL43 16
#define DRM_VMW_PARAM_3D_CAPS_SIZE 8

#define ERROR_NOT_SUPPORTED 50
#define ERROR_INVALID_PARAMETER 87

struct drm_vmw_getparam_arg {
    uint64_t value;
    uint32_t param, pad64;
};
struct drm_vmw_get_3d_cap_arg {
    uint64_t buffer;
    uint32_t max_size, pad64;
};
union drm_vmw_alloc_dmabuf_arg {
    struct {
        uint32_t size, pad64;
    } req;
    struct {
        uint64_t map_handle;
        uint32_t handle, cur_gmr_id, cur_gmr_offset, pad64;
    } rep;
};
struct drm_vmw_handle_close_arg {
    uint32_t handle, pad64;
};
struct rs2_vmw_map {
    uint64_t address;
    uint32_t handle, pad;
};
struct drm_vmw_context_arg {
    int32_t cid;
    uint32_t pad64;
};
struct drm_vmw_surface_arg {
    int32_t sid;
    uint32_t handle_type;
};
struct drm_vmw_gb_surface_create_ext_req {
    uint32_t svga3d_flags, format, mip_levels, drm_surface_flags, multisample_count, autogen_filter, buffer_handle,
        array_size;
    uint32_t width, height, depth, pad64;
    uint32_t version, svga3d_flags_upper_32_bits, multisample_pattern, quality_level, buffer_byte_stride,
        must_be_zero;
};
struct drm_vmw_gb_surface_create_rep {
    uint32_t handle, backup_size, buffer_handle, buffer_size;
    uint64_t buffer_map_handle;
};
struct drm_vmw_execbuf_arg {
    uint64_t commands;
    uint32_t command_size, throttle_us;
    uint64_t fence_rep;
    uint32_t version, flags, context_handle;
    int32_t imported_fence_fd;
};
struct drm_vmw_fence_rep {
    uint32_t handle, mask, seqno, passed_seqno;
    int32_t fd, error;
};
struct drm_vmw_fence_wait_arg {
    uint32_t handle;
    int32_t cookie_valid;
    uint64_t kernel_cookie, timeout_us;
    int32_t lazy, flags, wait_options, pad64;
};
struct drm_vmw_fence_signaled_arg {
    uint32_t handle, flags;
    int32_t signaled;
    uint32_t passed_seqno, signaled_flags, pad64;
};
struct drm_vmw_synccpu_arg {
    uint32_t op, flags, handle, pad64;
};

/* svga3d_cmd.h, svga3d_dx.h. */
#define SVGA_3D_CMD_UPDATE_GB_SURFACE 1102
#define SVGA_3D_CMD_READBACK_GB_SURFACE 1104
#define SVGA_3D_CMD_DX_CLEAR_RENDERTARGET_VIEW 1176
#define SVGA_3D_CMD_DX_PRED_COPY_REGION 1178
#define SVGA_3D_CMD_DX_DEFINE_RENDERTARGET_VIEW 1187
#define SVGA_3D_CMD_DX_DESTROY_RENDERTARGET_VIEW 1188
#define SVGA3D_B8G8R8A8_UNORM 141
#define SVGA3D_SURFACE_HINT_RENDERTARGET (1u << 6)
#define SVGA3D_SURFACE_BIND_RENDER_TARGET (1u << 24)
#define SVGA3D_RESOURCE_TEXTURE2D 3
#define SVGA3D_INVALID_ID 0xffffffffu
#define DEVCAP_DXCONTEXT 95
#define DEVCAP_SM41 244
#define DEVCAP_SM5 258
#define DEVCAP_GL43 261

#define DIM 64

static ULONG hs;
static int failures;
static uint32_t cid;

/* A line on the screen and in the serial log. */
static void say(const char *fmt, ...) {
    static char line[512];
    va_list ap;
    va_start(ap, fmt);
    int skip = strncmp(fmt, "svga64", 6) == 0 ? 8 : 0;
    memcpy(line, "svga64: ", 8);
    vsnprintf(line + 8 - skip, sizeof line - 8, fmt, ap);
    va_end(ap);
    fputs(line + 8 - skip, stdout);
    char *nl = strchr(line, '\n');
    if (nl)
        *nl = 0;
    Rs2DebugTrace(line);
}
#define printf say

static void check(const char *what, int ok) {
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
    if (!ok)
        failures++;
}

static ULONG ioctl_(ULONG req, void *arg) {
    return Rs2SvgaIoctl(hs, req, arg);
}

static uint64_t param(uint32_t p) {
    struct drm_vmw_getparam_arg a = {0};
    a.param = p;
    return ioctl_(DRM_VMW_GET_PARAM, &a) ? ~0ull : a.value;
}

struct buf {
    uint32_t handle, sid;
    uint32_t *px;
};

static int make_target(struct buf *b) {
    union drm_vmw_alloc_dmabuf_arg a = {0};
    a.req.size = DIM * DIM * 4;
    if (ioctl_(DRM_VMW_ALLOC_DMABUF, &a))
        return 0;
    b->handle = a.rep.handle;
    struct rs2_vmw_map m = {0};
    m.handle = b->handle;
    if (ioctl_(RS2_VMW_MAP, &m))
        return 0;
    b->px = (uint32_t *)(uintptr_t)m.address;
    union {
        struct drm_vmw_gb_surface_create_ext_req req;
        struct drm_vmw_gb_surface_create_rep rep;
    } s;
    memset(&s, 0, sizeof s);
    s.req.svga3d_flags = SVGA3D_SURFACE_HINT_RENDERTARGET | SVGA3D_SURFACE_BIND_RENDER_TARGET;
    s.req.format = SVGA3D_B8G8R8A8_UNORM;
    s.req.mip_levels = 1;
    s.req.buffer_handle = b->handle;
    s.req.array_size = 1;
    s.req.width = DIM;
    s.req.height = DIM;
    s.req.depth = 1;
    s.req.version = 1;
    if (ioctl_(DRM_VMW_GB_SURFACE_CREATE_EXT, &s))
        return 0;
    b->sid = s.rep.handle;
    printf("surface %u on buffer %u (%u bytes), mapped at %p\n", b->sid, b->handle, s.rep.backup_size, (void *)b->px);
    return s.rep.buffer_handle == b->handle && s.rep.backup_size == DIM * DIM * 4;
}

/* A command stream. */
static uint32_t cmds[256];
static unsigned ncmds;

static void cmd(uint32_t id, const uint32_t *body, unsigned n) {
    cmds[ncmds++] = id;
    cmds[ncmds++] = n * 4;
    memcpy(cmds + ncmds, body, n * 4);
    ncmds += n;
}

/* Submit the stream (for the DX context if dx): 0 or the error; the
 * fence in *fence. */
static ULONG exec(int dx, struct drm_vmw_fence_rep *fence) {
    struct drm_vmw_execbuf_arg a = {0};
    a.commands = (uintptr_t)cmds;
    a.command_size = ncmds * 4;
    a.fence_rep = (uintptr_t)fence;
    a.version = 2;
    a.context_handle = dx ? cid : SVGA3D_INVALID_ID;
    a.imported_fence_fd = -1;
    ULONG rc = ioctl_(DRM_VMW_EXECBUF, &a);
    ncmds = 0;
    return rc;
}

static int fence_wait(uint32_t handle) {
    struct drm_vmw_fence_wait_arg w = {0};
    w.handle = handle;
    w.timeout_us = 5000000;
    return ioctl_(DRM_VMW_FENCE_WAIT, &w) == 0;
}

static int all(const uint32_t *px, uint32_t want, int tol) {
    for (int i = 0; i < DIM * DIM; i++)
        for (int k = 0; k < 32; k += 8) {
            int a = (px[i] >> k) & 0xff, b = (want >> k) & 0xff;
            if (a - b > tol || b - a > tol)
                return 0;
        }
    return 1;
}

static uint32_t f2u(float f) {
    uint32_t u;
    memcpy(&u, &f, 4);
    return u;
}

/* Clear surface `t`'s view to colour (r, g, b) and read it back. */
static ULONG clear_and_read(struct buf *t, float r, float g, float b, struct drm_vmw_fence_rep *fence) {
    uint32_t def[] = {0, t->sid, SVGA3D_B8G8R8A8_UNORM, SVGA3D_RESOURCE_TEXTURE2D, 0, 0, 1};
    uint32_t clr[] = {0, f2u(r), f2u(g), f2u(b), f2u(1.0f)};
    uint32_t rb[] = {t->sid};
    uint32_t del[] = {0};
    cmd(SVGA_3D_CMD_DX_DEFINE_RENDERTARGET_VIEW, def, 7);
    cmd(SVGA_3D_CMD_DX_CLEAR_RENDERTARGET_VIEW, clr, 5);
    cmd(SVGA_3D_CMD_DX_DESTROY_RENDERTARGET_VIEW, del, 1);
    cmd(SVGA_3D_CMD_READBACK_GB_SURFACE, rb, 1);
    return exec(1, fence);
}

int main(void) {
    ULONG rc = Rs2SvgaOpen(&hs);
    if (rc == ERROR_NOT_SUPPORTED) {
        printf("svga64: no SVGA3D here (VMware with 3D acceleration on is needed): skipped\n");
        printf("svga64 selftest done: 0 failure(s)\n");
        return 0;
    }
    check("Rs2SvgaOpen", rc == 0);
    if (rc)
        goto done;

    printf("3D %llu, HW_CAPS %#llx, HW_CAPS2 %#llx, DX %llu, SM4.1 %llu, SM5 %llu, GL4.3 %llu\n",
           (unsigned long long)param(DRM_VMW_PARAM_3D), (unsigned long long)param(DRM_VMW_PARAM_HW_CAPS),
           (unsigned long long)param(DRM_VMW_PARAM_HW_CAPS2), (unsigned long long)param(DRM_VMW_PARAM_DX),
           (unsigned long long)param(DRM_VMW_PARAM_SM4_1), (unsigned long long)param(DRM_VMW_PARAM_SM5),
           (unsigned long long)param(DRM_VMW_PARAM_GL43));
    printf("MOB memory %llu MB, largest %llu MB\n", (unsigned long long)param(DRM_VMW_PARAM_MAX_MOB_MEMORY) >> 20,
           (unsigned long long)param(DRM_VMW_PARAM_MAX_MOB_SIZE) >> 20);
    check("GET_PARAM: 3D and DX", param(DRM_VMW_PARAM_3D) == 1 && param(DRM_VMW_PARAM_DX) == 1);
    uint64_t capsize = param(DRM_VMW_PARAM_3D_CAPS_SIZE);
    static uint32_t caps[1024];
    struct drm_vmw_get_3d_cap_arg ca = {0};
    ca.buffer = (uintptr_t)caps;
    ca.max_size = capsize < sizeof caps ? (uint32_t)capsize : sizeof caps;
    rc = ioctl_(DRM_VMW_GET_3D_CAP, &ca);
    printf("device capabilities: %llu bytes; DXCONTEXT %u, SM41 %u, SM5 %u, GL43 %u\n", (unsigned long long)capsize,
           caps[DEVCAP_DXCONTEXT], caps[DEVCAP_SM41], caps[DEVCAP_SM5], caps[DEVCAP_GL43]);
    check("GET_3D_CAP", rc == 0 && capsize >= 262 * 4 && caps[DEVCAP_DXCONTEXT] != 0);

    struct drm_vmw_context_arg cx = {0};
    *(uint32_t *)&cx = 1; /* drm_vmw_context_dx */
    rc = ioctl_(DRM_VMW_CREATE_EXTENDED_CONTEXT, &cx);
    cid = cx.cid;
    check("CREATE_EXTENDED_CONTEXT (DX)", rc == 0);
    *(uint32_t *)&cx = 0;
    check("a legacy context is refused", ioctl_(DRM_VMW_CREATE_EXTENDED_CONTEXT, &cx) == ERROR_NOT_SUPPORTED);
    if (rc)
        goto done;

    struct buf a = {0}, b = {0};
    int ok = make_target(&a) && make_target(&b);
    check("two 64x64 render targets on buffers of their own, mapped", ok);
    if (!ok)
        goto done;

    /* A clear, read back. */
    for (int i = 0; i < DIM * DIM; i++)
        a.px[i] = 0x12345678;
    struct drm_vmw_fence_rep fence = {0};
    rc = clear_and_read(&a, 0.25f, 0.5f, 0.75f, &fence);
    printf("EXECBUF: rc %lu, fence handle %u seqno %u (passed %u), error %d\n", (unsigned long)rc, fence.handle,
           fence.seqno, fence.passed_seqno, fence.error);
    check("EXECBUF (DX): a view cleared and read back, with a fence", rc == 0 && fence.error == 0);
    check("FENCE_WAIT", fence_wait(fence.handle));
    struct drm_vmw_fence_signaled_arg sig = {0};
    sig.handle = fence.handle;
    sig.flags = 1;
    rc = ioctl_(DRM_VMW_FENCE_SIGNALED, &sig);
    check("FENCE_SIGNALED after the wait", rc == 0 && sig.signaled == 1);
    printf("pixel 0 = %#010x (want 0xff4080bf)\n", a.px[0]);
    check("the cleared pixels in the mapped buffer", all(a.px, 0xff4080bf, 1));

    /* Upload, copy on the GPU, read back. */
    for (int y = 0; y < DIM; y++)
        for (int x = 0; x < DIM; x++)
            b.px[y * DIM + x] = 0xff000000u | (x * 4) << 16 | (y * 4) << 8 | 0x40;
    uint32_t up[] = {b.sid};
    uint32_t copy[] = {a.sid, 0, b.sid, 0, 0, 0, 0, DIM, DIM, 1, 0, 0, 0};
    uint32_t rb[] = {a.sid};
    cmd(SVGA_3D_CMD_UPDATE_GB_SURFACE, up, 1);
    cmd(SVGA_3D_CMD_DX_PRED_COPY_REGION, copy, 13);
    cmd(SVGA_3D_CMD_READBACK_GB_SURFACE, rb, 1);
    rc = exec(1, &fence);
    ok = rc == 0 && fence_wait(fence.handle);
    int same = ok && memcmp(a.px, b.px, DIM * DIM * 4) == 0;
    printf("after the copy: pixel (63, 63) = %#010x (want %#010x)\n", a.px[DIM * DIM - 1], b.px[DIM * DIM - 1]);
    check("upload (UPDATE_GB_SURFACE), GPU copy, readback", same);

    /* SYNCCPU on a buffer. */
    struct drm_vmw_synccpu_arg sc = {0};
    sc.op = 0;
    sc.flags = 3;
    sc.handle = a.handle;
    rc = ioctl_(DRM_VMW_SYNCCPU, &sc);
    sc.op = 1;
    check("SYNCCPU grab and release", rc == 0 && ioctl_(DRM_VMW_SYNCCPU, &sc) == 0);

    /* Bad streams: one the kernel refuses, one the device refuses. */
    uint32_t junk[] = {1};
    cmd(5, junk, 1);
    check("EXECBUF of a 2D FIFO command is refused", exec(0, &fence) == ERROR_INVALID_PARAMETER);
    uint32_t nosuch[] = {0x7ffffff0};
    cmd(SVGA_3D_CMD_READBACK_GB_SURFACE, nosuch, 1);
    rc = exec(0, &fence);
    ok = rc == 0 && fence_wait(fence.handle);
    check("a buffer the device refuses still completes (the kernel logs it)", ok);
    rc = clear_and_read(&a, 1.0f, 0.0f, 0.0f, &fence);
    ok = rc == 0 && fence_wait(fence.handle);
    printf("after the refused buffer: pixel 0 = %#010x (want 0xffff0000)\n", a.px[0]);
    check("the next buffer runs (the command buffer context restarted)", ok && all(a.px, 0xffff0000, 1));

    /* Freeing. */
    struct drm_vmw_surface_arg sa = {0};
    sa.sid = a.sid;
    rc = ioctl_(DRM_VMW_UNREF_SURFACE, &sa);
    sa.sid = b.sid;
    rc |= ioctl_(DRM_VMW_UNREF_SURFACE, &sa);
    struct drm_vmw_handle_close_arg hc = {0};
    hc.handle = a.handle;
    rc |= ioctl_(DRM_VMW_UNREF_DMABUF, &hc);
    hc.handle = b.handle;
    rc |= ioctl_(DRM_VMW_UNREF_DMABUF, &hc);
    struct drm_vmw_context_arg uc = {0};
    uc.cid = cid;
    rc |= ioctl_(DRM_VMW_UNREF_CONTEXT, &uc);
    check("surfaces, buffers and the context freed", rc == 0);
    check("a freed buffer's handle is gone", ioctl_(DRM_VMW_UNREF_DMABUF, &hc) != 0);
    check("Rs2SvgaClose", Rs2SvgaClose(hs) == 0);
done:
    printf("svga64 selftest done: %d failure(s)\n", failures);
    return failures != 0;
}
