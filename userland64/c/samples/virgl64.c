/* VIRGL64.EXE: checks the kernel's virtio-gpu 3D interface (RS2API
 * 710-712, kernel/src/api/gpu.rs) without Mesa: it opens the GPU, reads
 * the parameters and the virgl capability set, makes a 64x64 render
 * target, clears it on the host GPU with a virgl command stream
 * (SUBMIT_3D, fenced), reads it back (TRANSFER_FROM_HOST_3D), waits for
 * the fence and checks the pixels through a mapping of the buffer. Then
 * rs2's timeline sync objects (venus's syncs): an EXECBUFFER that signals
 * one, CPU signals, queries, waits with a timeout, reset; and blob
 * resources as far as the host offers them.
 *
 * Needs a virtio-gpu with 3D: cargo xtask run --virtio-gpu-gl
 * (docs/GPU.md, "Phase 2"). Prints PASS/FAIL lines and
 * "virgl64 selftest done: N failure(s)". */
#include <os2.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

ULONG APIENTRY Rs2GpuOpen(ULONG *phgpu) __asm__("RS2API.710");
ULONG APIENTRY Rs2GpuClose(ULONG hgpu) __asm__("RS2API.711");
ULONG APIENTRY Rs2GpuIoctl(ULONG hgpu, ULONG request, void *arg) __asm__("RS2API.712");

/* Linux's virtgpu_drm.h. */
#define VIRTGPU_MAP 0x01
#define VIRTGPU_EXECBUFFER 0x02
#define VIRTGPU_GETPARAM 0x03
#define VIRTGPU_RESOURCE_CREATE 0x04
#define VIRTGPU_TRANSFER_FROM_HOST 0x06
#define VIRTGPU_WAIT 0x08
#define VIRTGPU_GET_CAPS 0x09
#define VIRTGPU_RESOURCE_CREATE_BLOB 0x0a
#define VIRTGPU_GEM_CLOSE 0x80
#define RS2_SYNCOBJ_CREATE 0x90
#define RS2_SYNCOBJ_DESTROY 0x91
#define RS2_SYNCOBJ_SIGNAL 0x92
#define RS2_SYNCOBJ_WAIT 0x93
#define RS2_SYNCOBJ_QUERY 0x94
#define RS2_SYNCOBJ_RESET 0x95
#define ERROR_TIMEOUT 640
#define ERROR_NOT_SUPPORTED 50

struct drm_virtgpu_map {
    uint64_t offset;
    uint32_t handle, pad;
};
struct drm_virtgpu_execbuffer {
    uint32_t flags, size;
    uint64_t command, bo_handles;
    uint32_t num_bo_handles;
    int32_t fence_fd;
    uint32_t ring_idx, syncobj_stride, num_in_syncobjs, num_out_syncobjs;
    uint64_t in_syncobjs, out_syncobjs;
};
struct drm_virtgpu_execbuffer_syncobj {
    uint32_t handle, flags;
    uint64_t point;
};
struct drm_virtgpu_resource_create_blob {
    uint32_t blob_mem, blob_flags, bo_handle, res_handle;
    uint64_t size;
    uint32_t pad, cmd_size;
    uint64_t cmd, blob_id;
    uint32_t blob_hints, pad2;
};
struct rs2_syncobj_create {
    uint32_t handle, flags;
};
struct rs2_syncobj_list {
    uint64_t handles, points;
    uint32_t count, flags, timeout_ms, first;
};
struct drm_virtgpu_getparam {
    uint64_t param, value;
};
struct drm_virtgpu_resource_create {
    uint32_t target, format, bind, width, height, depth, array_size, last_level, nr_samples, flags, bo_handle, res_handle,
        size, stride;
};
struct drm_virtgpu_3d_transfer {
    uint32_t bo_handle, x, y, z, w, h, d, level, offset, stride, layer_stride;
};
struct drm_virtgpu_3d_wait {
    uint32_t handle, flags;
};
struct drm_virtgpu_get_caps {
    uint32_t cap_set_id, cap_set_ver;
    uint64_t addr;
    uint32_t size, pad;
};

/* virgl_protocol.h / virgl_hw.h / p_defines.h. */
#define VIRGL_CMD0(cmd, obj, len) ((cmd) | ((obj) << 8) | ((len) << 16))
#define VIRGL_CCMD_CREATE_OBJECT 1
#define VIRGL_CCMD_SET_FRAMEBUFFER_STATE 5
#define VIRGL_CCMD_CLEAR 7
#define VIRGL_OBJECT_SURFACE 8
#define VIRGL_FORMAT_B8G8R8A8_UNORM 1
#define VIRGL_BIND_RENDER_TARGET (1u << 1)
#define VIRGL_BIND_SAMPLER_VIEW (1u << 3)
#define PIPE_TEXTURE_2D 2
#define PIPE_CLEAR_COLOR0 (1 << 2)
/* struct virgl_caps_v2 offsets. */
#define CAPS_GLSL_LEVEL 264
#define CAPS_MAX_TEXTURE_2D 484
#define CAPS_RENDERER 696

#define DIM 64

static int failures;

static void check(int ok, const char *what) {
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
    if (!ok)
        failures++;
}

static uint32_t fbits(float f) {
    uint32_t u;
    memcpy(&u, &f, 4);
    return u;
}

int main(void) {
    ULONG h = 0, rc;
    rc = Rs2GpuOpen(&h);
    printf("virgl64: Rs2GpuOpen rc=%lu handle=%lu\n", (unsigned long)rc, (unsigned long)h);
    check(rc == 0, "Rs2GpuOpen");
    if (rc) {
        printf("virgl64 selftest done: %d failure(s)\n", failures);
        return 1;
    }

    int v = -1;
    struct drm_virtgpu_getparam gp = {1, (uint64_t)(uintptr_t)&v};
    rc = Rs2GpuIoctl(h, VIRTGPU_GETPARAM, &gp);
    check(rc == 0 && v == 1, "GETPARAM 3D_FEATURES = 1");
    int ids = 0;
    gp.param = 7;
    gp.value = (uint64_t)(uintptr_t)&ids;
    rc = Rs2GpuIoctl(h, VIRTGPU_GETPARAM, &gp);
    printf("virgl64: capset ids %#x\n", ids);
    check(rc == 0 && (ids & (1 << 2)), "GETPARAM SUPPORTED_CAPSET_IDs has VIRGL2");

    static unsigned char caps[4096];
    struct drm_virtgpu_get_caps gc = {2, 2, (uint64_t)(uintptr_t)caps, sizeof caps, 0};
    rc = Rs2GpuIoctl(h, VIRTGPU_GET_CAPS, &gc);
    uint32_t maxver, glsl, tex2d;
    memcpy(&maxver, caps, 4);
    memcpy(&glsl, caps + CAPS_GLSL_LEVEL, 4);
    memcpy(&tex2d, caps + CAPS_MAX_TEXTURE_2D, 4);
    caps[CAPS_RENDERER + 63] = 0;
    printf("virgl64: GET_CAPS rc=%lu: version %u, GLSL %u, 2D textures up to %u, renderer \"%s\"\n", (unsigned long)rc,
           maxver, glsl, tex2d, (char *)caps + CAPS_RENDERER);
    check(rc == 0 && maxver >= 1 && glsl >= 130, "GET_CAPS VIRGL2");

    struct drm_virtgpu_resource_create rcr = {0};
    rcr.target = PIPE_TEXTURE_2D;
    rcr.format = VIRGL_FORMAT_B8G8R8A8_UNORM;
    rcr.bind = VIRGL_BIND_RENDER_TARGET | VIRGL_BIND_SAMPLER_VIEW;
    rcr.width = DIM;
    rcr.height = DIM;
    rcr.depth = 1;
    rcr.array_size = 1;
    rcr.size = DIM * DIM * 4;
    rcr.stride = DIM * 4;
    rc = Rs2GpuIoctl(h, VIRTGPU_RESOURCE_CREATE, &rcr);
    printf("virgl64: RESOURCE_CREATE rc=%lu bo %u resource %u\n", (unsigned long)rc, rcr.bo_handle, rcr.res_handle);
    check(rc == 0 && rcr.bo_handle && rcr.res_handle, "RESOURCE_CREATE 64x64 render target");

    struct drm_virtgpu_map mp = {0, rcr.bo_handle, 0};
    rc = Rs2GpuIoctl(h, VIRTGPU_MAP, &mp);
    uint32_t *px = (uint32_t *)(uintptr_t)mp.offset;
    printf("virgl64: MAP rc=%lu at %p\n", (unsigned long)rc, (void *)px);
    check(rc == 0 && px, "MAP");
    if (px)
        for (int i = 0; i < DIM * DIM; i++)
            px[i] = 0x12345678;

    uint32_t cmd[32], n = 0;
    cmd[n++] = VIRGL_CMD0(VIRGL_CCMD_CREATE_OBJECT, VIRGL_OBJECT_SURFACE, 5);
    cmd[n++] = 1; /* surface handle */
    cmd[n++] = rcr.res_handle;
    cmd[n++] = VIRGL_FORMAT_B8G8R8A8_UNORM;
    cmd[n++] = 0; /* level */
    cmd[n++] = 0; /* layers */
    cmd[n++] = VIRGL_CMD0(VIRGL_CCMD_SET_FRAMEBUFFER_STATE, 0, 3);
    cmd[n++] = 1; /* nr_cbufs */
    cmd[n++] = 0; /* no depth surface */
    cmd[n++] = 1; /* cbuf 0 */
    cmd[n++] = VIRGL_CMD0(VIRGL_CCMD_CLEAR, 0, 8);
    cmd[n++] = PIPE_CLEAR_COLOR0;
    cmd[n++] = fbits(0.25f);
    cmd[n++] = fbits(0.5f);
    cmd[n++] = fbits(0.75f);
    cmd[n++] = fbits(1.0f);
    cmd[n++] = 0; /* depth (double) */
    cmd[n++] = 0;
    cmd[n++] = 0; /* stencil */
    uint32_t bos[1] = {rcr.bo_handle};
    struct drm_virtgpu_execbuffer eb = {0};
    eb.size = n * 4;
    eb.command = (uint64_t)(uintptr_t)cmd;
    eb.bo_handles = (uint64_t)(uintptr_t)bos;
    eb.num_bo_handles = 1;
    rc = Rs2GpuIoctl(h, VIRTGPU_EXECBUFFER, &eb);
    check(rc == 0, "EXECBUFFER: surface, framebuffer, clear");

    struct drm_virtgpu_3d_transfer tf = {rcr.bo_handle, 0, 0, 0, DIM, DIM, 1, 0, 0, DIM * 4, 0};
    rc = Rs2GpuIoctl(h, VIRTGPU_TRANSFER_FROM_HOST, &tf);
    check(rc == 0, "TRANSFER_FROM_HOST");

    ULONG t0 = 0, t1 = 0;
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &t0, sizeof t0);
    struct drm_virtgpu_3d_wait wt = {rcr.bo_handle, 0};
    rc = Rs2GpuIoctl(h, VIRTGPU_WAIT, &wt);
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &t1, sizeof t1);
    printf("virgl64: WAIT rc=%lu after %lu ms\n", (unsigned long)rc, (unsigned long)(t1 - t0));
    check(rc == 0, "WAIT (fence signalled)");
    wt.flags = 1;
    rc = Rs2GpuIoctl(h, VIRTGPU_WAIT, &wt);
    check(rc == 0, "WAIT NOWAIT after the fence");

    if (px) {
        uint32_t want = 0xff4080bf, bad = 0;
        for (int i = 0; i < DIM * DIM; i++) {
            uint32_t p = px[i];
            int ok = 1;
            for (int s = 0; s < 32; s += 8) {
                int a = (p >> s) & 255, b = (want >> s) & 255;
                if (a - b > 1 || b - a > 1)
                    ok = 0;
            }
            if (!ok)
                bad++;
        }
        printf("virgl64: pixel 0 = %08x, %u of %u wrong (want %08x)\n", px[0], bad, DIM * DIM, want);
        check(bad == 0, "cleared pixels read back through the mapping");
    }

    /* Sync objects. */
    struct rs2_syncobj_create sc = {0, 0};
    rc = Rs2GpuIoctl(h, RS2_SYNCOBJ_CREATE, &sc);
    check(rc == 0 && sc.handle != 0, "SYNCOBJ_CREATE");
    uint32_t sh = sc.handle;
    uint64_t pt = 0;
    struct rs2_syncobj_list q = {(uint64_t)(uintptr_t)&sh, (uint64_t)(uintptr_t)&pt, 1, 0, 0, 0};
    rc = Rs2GpuIoctl(h, RS2_SYNCOBJ_QUERY, &q);
    check(rc == 0 && pt == 0, "SYNCOBJ_QUERY: a new one is at 0");
    struct drm_virtgpu_execbuffer_syncobj out = {sh, 0, 5};
    struct drm_virtgpu_execbuffer eb2 = {0};
    eb2.size = n * 4;
    eb2.command = (uint64_t)(uintptr_t)cmd;
    eb2.syncobj_stride = sizeof out;
    eb2.num_out_syncobjs = 1;
    eb2.out_syncobjs = (uint64_t)(uintptr_t)&out;
    rc = Rs2GpuIoctl(h, VIRTGPU_EXECBUFFER, &eb2);
    check(rc == 0, "EXECBUFFER signalling a syncobj at point 5");
    uint64_t want = 5;
    struct rs2_syncobj_list wl = {(uint64_t)(uintptr_t)&sh, (uint64_t)(uintptr_t)&want, 1, 1, 5000, 0};
    rc = Rs2GpuIoctl(h, RS2_SYNCOBJ_WAIT, &wl);
    pt = 0;
    Rs2GpuIoctl(h, RS2_SYNCOBJ_QUERY, &q);
    printf("virgl64: syncobj wait rc=%lu, value %llu\n", (unsigned long)rc, (unsigned long long)pt);
    check(rc == 0 && pt == 5, "SYNCOBJ_WAIT for the submission, then QUERY = 5");
    uint64_t seven = 7;
    struct rs2_syncobj_list sg = {(uint64_t)(uintptr_t)&sh, (uint64_t)(uintptr_t)&seven, 1, 0, 0, 0};
    rc = Rs2GpuIoctl(h, RS2_SYNCOBJ_SIGNAL, &sg);
    pt = 0;
    Rs2GpuIoctl(h, RS2_SYNCOBJ_QUERY, &q);
    check(rc == 0 && pt == 7, "SYNCOBJ_SIGNAL 7 from the CPU");
    uint64_t nine = 9;
    struct rs2_syncobj_list wt9 = {(uint64_t)(uintptr_t)&sh, (uint64_t)(uintptr_t)&nine, 1, 1, 50, 0};
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &t0, sizeof t0);
    rc = Rs2GpuIoctl(h, RS2_SYNCOBJ_WAIT, &wt9);
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &t1, sizeof t1);
    printf("virgl64: wait for 9: rc=%lu after %lu ms\n", (unsigned long)rc, (unsigned long)(t1 - t0));
    check(rc == ERROR_TIMEOUT && t1 - t0 >= 40, "SYNCOBJ_WAIT for a point not reached times out");
    struct rs2_syncobj_list rs = {(uint64_t)(uintptr_t)&sh, 0, 1, 0, 0, 0};
    rc = Rs2GpuIoctl(h, RS2_SYNCOBJ_RESET, &rs);
    pt = 1;
    Rs2GpuIoctl(h, RS2_SYNCOBJ_QUERY, &q);
    check(rc == 0 && pt == 0, "SYNCOBJ_RESET");
    struct rs2_syncobj_create sd = {sh, 0};
    rc = Rs2GpuIoctl(h, RS2_SYNCOBJ_DESTROY, &sd);
    check(rc == 0 && Rs2GpuIoctl(h, RS2_SYNCOBJ_QUERY, &q) != 0, "SYNCOBJ_DESTROY");

    /* Blob resources, if the host has them. */
    int blob = -1, hostvis = -1;
    gp.param = 3;
    gp.value = (uint64_t)(uintptr_t)&blob;
    Rs2GpuIoctl(h, VIRTGPU_GETPARAM, &gp);
    gp.param = 4;
    gp.value = (uint64_t)(uintptr_t)&hostvis;
    Rs2GpuIoctl(h, VIRTGPU_GETPARAM, &gp);
    printf("virgl64: RESOURCE_BLOB %d, HOST_VISIBLE %d\n", blob, hostvis);
    struct drm_virtgpu_resource_create_blob cb = {0};
    cb.blob_mem = 1;
    cb.size = 65536;
    rc = Rs2GpuIoctl(h, VIRTGPU_RESOURCE_CREATE_BLOB, &cb);
    if (blob == 1) {
        check(rc == 0 && cb.bo_handle, "RESOURCE_CREATE_BLOB (guest memory)");
        struct drm_virtgpu_map bm = {0, cb.bo_handle, 0};
        rc = Rs2GpuIoctl(h, VIRTGPU_MAP, &bm);
        check(rc == 0 && bm.offset, "MAP of a guest blob");
        if (bm.offset)
            memset((void *)(uintptr_t)bm.offset, 0x5a, 65536);
        struct {
            uint32_t handle, pad;
        } bc = {cb.bo_handle, 0};
        check(Rs2GpuIoctl(h, VIRTGPU_GEM_CLOSE, &bc) == 0, "GEM_CLOSE of the blob");
    } else {
        check(blob == 0 && rc == ERROR_NOT_SUPPORTED, "no blob resources on this host: RESOURCE_CREATE_BLOB refused");
    }

    struct {
        uint32_t handle, pad;
    } gcl = {rcr.bo_handle, 0};
    rc = Rs2GpuIoctl(h, VIRTGPU_GEM_CLOSE, &gcl);
    check(rc == 0, "GEM_CLOSE");
    rc = Rs2GpuClose(h);
    check(rc == 0, "Rs2GpuClose");
    printf("virgl64 selftest done: %d failure(s)\n", failures);
    return failures != 0;
}
