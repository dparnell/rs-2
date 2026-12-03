/* I915T64.EXE: checks the kernel's Intel GPU interface (RS2API 710-712
 * with i915's requests, kernel/src/api/gpu_i915.rs) without Mesa, the
 * way iris and anv will use it: parameters, topology and engine queries,
 * the timestamp, buffer objects mapped into the program, softpinned and
 * kernel-placed batches, fence arrays and timeline fences on sync
 * objects, contexts with their own address spaces, and a hanging batch
 * (its context reported and refused, the others going on).
 *
 * Needs the Intel Gen9 driver (the Surface Pro 4): elsewhere Rs2GpuOpen
 * fails or gives a virgl handle, and it says so. Prints PASS/FAIL lines
 * and "i915t64 selftest done: N failure(s)". */
#include <os2.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

ULONG APIENTRY Rs2GpuOpen(ULONG *phgpu) __asm__("RS2API.710");
ULONG APIENTRY Rs2GpuClose(ULONG hgpu) __asm__("RS2API.711");
ULONG APIENTRY Rs2GpuIoctl(ULONG hgpu, ULONG request, void *arg) __asm__("RS2API.712");

/* Linux's i915_drm.h. */
#define I915_GETPARAM 0x06
#define I915_GEM_BUSY 0x17
#define I915_GEM_CREATE 0x1b
#define I915_GEM_MMAP_OFFSET 0x24
#define I915_GEM_EXECBUFFER2 0x29
#define I915_GEM_WAIT 0x2c
#define I915_CONTEXT_CREATE 0x2d
#define I915_CONTEXT_DESTROY 0x2e
#define I915_REG_READ 0x31
#define I915_GET_RESET_STATS 0x32
#define I915_CONTEXT_GETPARAM 0x34
#define I915_QUERY 0x39
#define I915_VM_CREATE 0x3a
#define I915_VM_DESTROY 0x3b
#define RS2_GEM_CLOSE 0x80
#define RS2_SYNCOBJ_CREATE 0x90
#define RS2_SYNCOBJ_DESTROY 0x91
#define RS2_SYNCOBJ_SIGNAL 0x92
#define RS2_SYNCOBJ_WAIT 0x93
#define RS2_SYNCOBJ_QUERY 0x94
#define ERROR_INVALID_ACCESS 12
#define ERROR_INVALID_PARAMETER 87
#define ERROR_TIMEOUT 640

struct drm_i915_getparam {
    int32_t param;
    uint32_t pad;
    uint64_t value;
};
struct drm_i915_gem_create {
    uint64_t size;
    uint32_t handle, pad;
};
struct drm_i915_gem_mmap_offset {
    uint32_t handle, pad;
    uint64_t offset, flags, extensions;
};
struct drm_i915_gem_exec_object2 {
    uint32_t handle, relocation_count;
    uint64_t relocs_ptr, alignment, offset, flags, rsvd1, rsvd2;
};
struct drm_i915_gem_execbuffer2 {
    uint64_t buffers_ptr;
    uint32_t buffer_count, batch_start_offset, batch_len, DR1, DR4, num_cliprects;
    uint64_t cliprects_ptr, flags, rsvd1, rsvd2;
};
struct drm_i915_gem_exec_fence {
    uint32_t handle, flags;
};
struct i915_user_extension {
    uint64_t next_extension;
    uint32_t name, flags, rsvd[4];
};
struct drm_i915_gem_execbuffer_ext_timeline_fences {
    struct i915_user_extension base;
    uint64_t fence_count, handles_ptr, values_ptr;
};
struct drm_i915_gem_wait {
    uint32_t bo_handle, flags;
    int64_t timeout_ns;
};
struct drm_i915_gem_busy {
    uint32_t handle, busy;
};
struct drm_i915_gem_context_param {
    uint32_t ctx_id, size;
    uint64_t param, value;
};
struct drm_i915_gem_context_create_ext_setparam {
    struct i915_user_extension base;
    struct drm_i915_gem_context_param param;
};
struct drm_i915_gem_context_create_ext {
    uint32_t ctx_id, flags;
    uint64_t extensions;
};
struct drm_i915_gem_vm_control {
    uint64_t extensions;
    uint32_t flags, vm_id;
};
struct drm_i915_reg_read {
    uint64_t offset, val;
};
struct drm_i915_reset_stats {
    uint32_t ctx_id, flags, reset_count, batch_active, batch_pending, pad;
};
struct drm_i915_query_item {
    uint64_t query_id;
    int32_t length;
    uint32_t flags;
    uint64_t data_ptr;
};
struct drm_i915_query {
    uint32_t num_items, flags;
    uint64_t items_ptr;
};
struct rs2_syncobj_create {
    uint32_t handle, flags;
};
struct rs2_syncobj_list {
    uint64_t handles, points;
    uint32_t count, flags, timeout_ms, first;
};

#define EXEC_RENDER 1
#define EXEC_FENCE_ARRAY (1 << 19)
#define EXEC_USE_EXTENSIONS (1 << 21)
#define OBJ_PINNED (1 << 4)
#define OBJ_48B (1 << 3)
#define FENCE_WAIT 1
#define FENCE_SIGNAL 2

#define MI_STORE_DWORD_IMM 0x10000002u
#define MI_BATCH_BUFFER_END 0x05000000u
#define MI_BATCH_BUFFER_START_PPGTT 0x18800101u
#define MI_ARB_CHECK 0x02800000u

#define VA_TARGET 0x10000000ull
#define VA_BATCH 0x20000000ull
#define VA_HIGH 0x7f0000000000ull

static int failures;
static ULONG h;

static void check(int ok, const char *what) {
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
    if (!ok)
        failures++;
}

static ULONG ms(void) {
    ULONG t = 0;
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &t, sizeof t);
    return t;
}

static int param(int p, int *v) {
    struct drm_i915_getparam gp = {p, 0, (uint64_t)(uintptr_t)v};
    return (int)Rs2GpuIoctl(h, I915_GETPARAM, &gp);
}

static uint32_t bo_new(uint64_t size, volatile uint32_t **map) {
    struct drm_i915_gem_create cr = {size, 0, 0};
    if (Rs2GpuIoctl(h, I915_GEM_CREATE, &cr))
        return 0;
    struct drm_i915_gem_mmap_offset mo = {cr.handle, 0, 0, 2, 0};
    if (map) {
        *map = Rs2GpuIoctl(h, I915_GEM_MMAP_OFFSET, &mo) ? NULL : (volatile uint32_t *)(uintptr_t)mo.offset;
    }
    return cr.handle;
}

static void bo_close(uint32_t bo) {
    uint32_t a[2] = {bo, 0};
    Rs2GpuIoctl(h, RS2_GEM_CLOSE, a);
}

static ULONG bo_wait(uint32_t bo, int64_t ns) {
    struct drm_i915_gem_wait w = {bo, 0, ns};
    return Rs2GpuIoctl(h, I915_GEM_WAIT, &w);
}

/* A batch of stores (address, value pairs) and the end. */
static void batch(volatile uint32_t *b, const uint64_t *va, const uint32_t *v, int n) {
    int k = 0;
    for (int i = 0; i < n; i++) {
        b[k++] = MI_STORE_DWORD_IMM;
        b[k++] = (uint32_t)va[i];
        b[k++] = (uint32_t)(va[i] >> 32);
        b[k++] = v[i];
    }
    b[k++] = MI_BATCH_BUFFER_END;
    b[k++] = 0;
}

static ULONG exec2(uint32_t ctx, struct drm_i915_gem_exec_object2 *o, int n, uint64_t flags, void *fences, uint32_t nfences) {
    struct drm_i915_gem_execbuffer2 eb;
    memset(&eb, 0, sizeof eb);
    eb.buffers_ptr = (uint64_t)(uintptr_t)o;
    eb.buffer_count = n;
    eb.flags = EXEC_RENDER | flags;
    eb.rsvd1 = ctx;
    eb.cliprects_ptr = (uint64_t)(uintptr_t)fences;
    eb.num_cliprects = nfences;
    return Rs2GpuIoctl(h, I915_GEM_EXECBUFFER2, &eb);
}

static void pin(struct drm_i915_gem_exec_object2 *o, uint32_t bo, uint64_t va) {
    memset(o, 0, sizeof *o);
    o->handle = bo;
    o->offset = va;
    o->flags = OBJ_PINNED | OBJ_48B;
}

static uint32_t syncobj(void) {
    struct rs2_syncobj_create c = {0, 0};
    Rs2GpuIoctl(h, RS2_SYNCOBJ_CREATE, &c);
    return c.handle;
}

static uint64_t syncobj_value(uint32_t s) {
    uint64_t v = 0;
    struct rs2_syncobj_list l = {(uint64_t)(uintptr_t)&s, (uint64_t)(uintptr_t)&v, 1, 0, 0, 0};
    Rs2GpuIoctl(h, RS2_SYNCOBJ_QUERY, &l);
    return v;
}

int main(void) {
    char what[200];
    ULONG rc = Rs2GpuOpen(&h);
    printf("i915t64: Rs2GpuOpen rc=%lu handle=%#lx\n", (unsigned long)rc, (unsigned long)h);
    if (rc || h < 0x40000000) {
        printf("i915t64: no Intel GPU here%s\n", rc ? "" : " (a virgl handle)");
        if (!rc)
            Rs2GpuClose(h);
        printf("i915t64 selftest done: %d failure(s)\n", failures);
        return 0;
    }

    /* Parameters. */
    int dev = 0, rev = -1, eus = 0, sss = 0, freq = 0, softpin = 0, ppgtt = 0, bogus = 0;
    int ok = !param(4, &dev) && !param(32, &rev) && !param(34, &eus) && !param(33, &sss) && !param(51, &freq) &&
             !param(37, &softpin) && !param(18, &ppgtt);
    snprintf(what, sizeof what, "GETPARAM: device %04x rev %d, %d subslices, %d EUs, timestamp %d Hz, softpin %d, PPGTT %d", dev, rev,
             sss, eus, freq, softpin, ppgtt);
    check(ok && dev && eus > 0 && freq > 0 && softpin == 1 && ppgtt == 3, what);
    check(param(9999, &bogus) == ERROR_INVALID_PARAMETER, "GETPARAM of an unknown parameter refused");

    /* Topology and engines. */
    struct drm_i915_query_item it[2] = {{1, 0, 0, 0}, {2, 0, 0, 0}};
    struct drm_i915_query q = {2, 0, (uint64_t)(uintptr_t)it};
    rc = Rs2GpuIoctl(h, I915_QUERY, &q);
    uint8_t topo[256], eng[256];
    int sizes_ok = rc == 0 && it[0].length > 16 && it[0].length <= 256 && it[1].length == 72;
    it[0].data_ptr = (uint64_t)(uintptr_t)topo;
    it[1].data_ptr = (uint64_t)(uintptr_t)eng;
    rc = Rs2GpuIoctl(h, I915_QUERY, &q);
    int counted = 0;
    if (rc == 0 && sizes_ok) {
        uint16_t *t = (uint16_t *)topo;
        int nslices = t[1], nss = t[2], neu = t[3], ss_off = t[4], ss_stride = t[5], eu_off = t[6], eu_stride = t[7];
        uint8_t *d = topo + 16;
        for (int s = 0; s < nslices; s++)
            for (int ss = 0; ss < nss; ss++)
                if (d[0] >> s & 1 && d[ss_off + s * ss_stride + ss / 8] >> (ss % 8) & 1)
                    for (int e = 0; e < neu; e++)
                        counted += d[eu_off + (s * nss + ss) * eu_stride + e / 8] >> (e % 8) & 1;
    }
    snprintf(what, sizeof what, "QUERY: topology %d bytes, %d EUs counted (GETPARAM %d); %u engine(s)", it[0].length, counted, eus,
             *(uint32_t *)eng);
    check(rc == 0 && sizes_ok && counted == eus && *(uint32_t *)eng == 1, what);

    /* The timestamp. */
    struct drm_i915_reg_read rr = {0x2358 | 1, 0};
    rc = Rs2GpuIoctl(h, I915_REG_READ, &rr);
    uint64_t ts0 = rr.val;
    DosSleep(10);
    rc |= Rs2GpuIoctl(h, I915_REG_READ, &rr);
    uint64_t dts = rr.val - ts0;
    snprintf(what, sizeof what, "REG_READ timestamp: %llu ticks in 10 ms", (unsigned long long)dts);
    check(rc == 0 && dts > (uint64_t)freq / 200 && dts < (uint64_t)freq / 20, what);
    struct drm_i915_reg_read bad = {0x2000, 0};
    check(Rs2GpuIoctl(h, I915_REG_READ, &bad) != 0, "REG_READ of another register refused");

    /* Buffers and a softpinned batch, fenced on a sync object. */
    volatile uint32_t *tgt, *bb, *tgt2, *bb2;
    uint32_t t = bo_new(4096, &tgt), b = bo_new(4096, &bb);
    check(t && b && tgt && bb, "GEM_CREATE and GEM_MMAP_OFFSET");
    if (!(t && b && tgt && bb)) {
        printf("i915t64 selftest done: %d failure(s)\n", failures);
        return 1;
    }
    tgt[4] = 0x11111111;
    uint64_t va[2] = {VA_TARGET + 16, VA_TARGET + 20};
    uint32_t val[2] = {0xc0de0001, 0xc0de0002};
    batch(bb, va, val, 2);
    struct drm_i915_gem_exec_object2 o[3];
    pin(&o[0], t, VA_TARGET);
    pin(&o[1], b, VA_BATCH);
    uint32_t s1 = syncobj();
    struct drm_i915_gem_exec_fence f1 = {s1, FENCE_SIGNAL};
    ULONG t0 = ms();
    rc = exec2(0, o, 2, EXEC_FENCE_ARRAY, &f1, 1);
    ULONG wrc = bo_wait(t, 1000000000);
    struct drm_i915_gem_busy busy = {t, 99};
    Rs2GpuIoctl(h, I915_GEM_BUSY, &busy);
    snprintf(what, sizeof what, "EXECBUFFER2 (softpinned): rc %lu, wait %lu after %lu ms, values %#x %#x, busy %u, syncobj %llu",
             (unsigned long)rc, (unsigned long)wrc, (unsigned long)(ms() - t0), tgt[4], tgt[5], busy.busy,
             (unsigned long long)syncobj_value(s1));
    check(rc == 0 && wrc == 0 && tgt[4] == 0xc0de0001 && tgt[5] == 0xc0de0002 && busy.busy == 0 && syncobj_value(s1) == 1, what);

    /* A new batch placed by the kernel (the target stays pinned). */
    volatile uint32_t *bb3;
    uint32_t b3 = bo_new(4096, &bb3);
    val[0] = 0xc0de0003;
    batch(bb3, va, val, 1);
    pin(&o[0], t, VA_TARGET);
    memset(&o[1], 0, sizeof o[1]);
    o[1].handle = b3;
    rc = exec2(0, o, 2, 0, NULL, 0);
    wrc = bo_wait(b3, 1000000000);
    snprintf(what, sizeof what, "EXECBUFFER2 (batch placed by the kernel at %#llx): rc %lu, value %#x", (unsigned long long)o[1].offset,
             (unsigned long)rc, tgt[4]);
    check(rc == 0 && wrc == 0 && o[1].offset >= 0x100000000ull && tgt[4] == 0xc0de0003, what);

    /* Timeline fences: wait for a point signalled from the CPU, reach
       another. */
    uint32_t tl = syncobj(), tl_in = syncobj();
    uint64_t p7 = 7;
    struct rs2_syncobj_list sig = {(uint64_t)(uintptr_t)&tl_in, (uint64_t)(uintptr_t)&p7, 1, 0, 0, 0};
    Rs2GpuIoctl(h, RS2_SYNCOBJ_SIGNAL, &sig);
    struct drm_i915_gem_exec_fence tf[2] = {{tl_in, FENCE_WAIT}, {tl, FENCE_SIGNAL}};
    uint64_t points[2] = {7, 5};
    struct drm_i915_gem_execbuffer_ext_timeline_fences ext;
    memset(&ext, 0, sizeof ext);
    ext.fence_count = 2;
    ext.handles_ptr = (uint64_t)(uintptr_t)tf;
    ext.values_ptr = (uint64_t)(uintptr_t)points;
    val[0] = 0xc0de0004;
    batch(bb, va, val, 1);
    pin(&o[1], b, VA_BATCH);
    rc = exec2(0, o, 2, EXEC_USE_EXTENSIONS, &ext, 0);
    uint64_t p5 = 5;
    struct rs2_syncobj_list wl = {(uint64_t)(uintptr_t)&tl, (uint64_t)(uintptr_t)&p5, 1, 1, 2000, 0};
    wrc = Rs2GpuIoctl(h, RS2_SYNCOBJ_WAIT, &wl);
    snprintf(what, sizeof what, "timeline fences: rc %lu, wait %lu, point %llu, value %#x", (unsigned long)rc, (unsigned long)wrc,
             (unsigned long long)syncobj_value(tl), tgt[4]);
    check(rc == 0 && wrc == 0 && syncobj_value(tl) == 5 && tgt[4] == 0xc0de0004, what);

    /* Many small requests. */
    t0 = ms();
    int n = 0;
    for (; n < 200; n++) {
        val[0] = 0xd0000000 | n;
        batch(bb, va, val, 1);
        if (exec2(0, o, 2, 0, NULL, 0) || bo_wait(t, 1000000000))
            break;
    }
    snprintf(what, sizeof what, "200 batches, each waited for: %d ran in %lu ms, last value %#x", n, (unsigned long)(ms() - t0), tgt[4]);
    check(n == 200 && tgt[4] == (0xd0000000 | 199), what);

    /* A context with its own address space: the same address reaches
       another buffer. */
    struct drm_i915_gem_vm_control vc = {0, 0, 0};
    ULONG vrc = Rs2GpuIoctl(h, I915_VM_CREATE, &vc);
    struct drm_i915_gem_context_create_ext_setparam sp;
    memset(&sp, 0, sizeof sp);
    sp.param.param = 9; /* VM */
    sp.param.value = vc.vm_id;
    struct drm_i915_gem_context_create_ext cc = {0, 1, (uint64_t)(uintptr_t)&sp};
    ULONG crc = Rs2GpuIoctl(h, I915_CONTEXT_CREATE, &cc);
    struct drm_i915_gem_context_param gp = {cc.ctx_id, 0, 9, 0};
    Rs2GpuIoctl(h, I915_CONTEXT_GETPARAM, &gp);
    struct drm_i915_gem_context_param gs = {cc.ctx_id, 0, 3, 0};
    Rs2GpuIoctl(h, I915_CONTEXT_GETPARAM, &gs);
    uint32_t t2 = bo_new(4096, &tgt2), b2 = bo_new(4096, &bb2);
    val[0] = 0xbeef0001;
    batch(bb2, va, val, 1);
    tgt[4] = 0x22222222;
    struct drm_i915_gem_exec_object2 o2[2];
    pin(&o2[0], t2, VA_TARGET);
    pin(&o2[1], b2, VA_HIGH);
    rc = exec2(cc.ctx_id, o2, 2, 0, NULL, 0);
    wrc = bo_wait(t2, 1000000000);
    snprintf(what, sizeof what, "context %u on VM %u (GETPARAM VM %llu, GTT %#llx): rc %lu, its buffer %#x, the first %#x", cc.ctx_id,
             vc.vm_id, (unsigned long long)gp.value, (unsigned long long)gs.value, (unsigned long)rc, tgt2 ? tgt2[4] : 0, tgt[4]);
    check(vrc == 0 && crc == 0 && gp.value == vc.vm_id && gs.value == 1ull << 48 && rc == 0 && wrc == 0 && tgt2 && tgt2[4] == 0xbeef0001 &&
              tgt[4] == 0x22222222,
          what);

    /* A hanging batch in its own context. */
    struct drm_i915_gem_context_create_ext hc = {0, 0, 0};
    crc = Rs2GpuIoctl(h, I915_CONTEXT_CREATE, &hc);
    uint32_t sb = bo_new(4096, &bb2);
    bb2[0] = MI_ARB_CHECK;
    bb2[1] = MI_BATCH_BUFFER_START_PPGTT;
    bb2[2] = (uint32_t)(VA_BATCH + 0x100000);
    bb2[3] = (uint32_t)((VA_BATCH + 0x100000) >> 32);
    struct drm_i915_gem_exec_object2 os;
    pin(&os, sb, VA_BATCH + 0x100000);
    t0 = ms();
    rc = exec2(hc.ctx_id, &os, 1, 0, NULL, 0);
    ULONG w0 = bo_wait(sb, 0);
    wrc = bo_wait(sb, 10000000000ll);
    ULONG took = ms() - t0;
    struct drm_i915_reset_stats rs = {hc.ctx_id, 0, 0, 0, 0, 0};
    ULONG src = Rs2GpuIoctl(h, I915_GET_RESET_STATS, &rs);
    ULONG again = exec2(hc.ctx_id, &os, 1, 0, NULL, 0);
    val[0] = 0xc0de0005;
    batch(bb, va, val, 1);
    ULONG other = exec2(0, o, 2, 0, NULL, 0);
    bo_wait(t, 1000000000);
    snprintf(what, sizeof what,
             "hanging batch: rc %lu, busy at first (%lu), done after a reset in %lu ms (%lu); reset stats %lu: %u resets, active %u; "
             "then %lu; the default context %lu (%#x)",
             (unsigned long)rc, (unsigned long)w0, (unsigned long)took, (unsigned long)wrc, (unsigned long)src, rs.reset_count,
             rs.batch_active, (unsigned long)again, (unsigned long)other, tgt[4]);
    check(crc == 0 && rc == 0 && w0 == ERROR_TIMEOUT && wrc == 0 && src == 0 && rs.batch_active == 1 && again == ERROR_INVALID_ACCESS &&
              other == 0 && tgt[4] == 0xc0de0005,
          what);

    /* Teardown. */
    uint32_t c1[2] = {cc.ctx_id, 0}, c2[2] = {hc.ctx_id, 0};
    ULONG d = Rs2GpuIoctl(h, I915_CONTEXT_DESTROY, c1) | Rs2GpuIoctl(h, I915_CONTEXT_DESTROY, c2);
    d |= Rs2GpuIoctl(h, I915_VM_DESTROY, &vc);
    bo_close(t);
    bo_close(b);
    bo_close(t2);
    bo_close(b2);
    bo_close(sb);
    bo_close(b3);
    uint32_t so[2] = {s1, 0};
    Rs2GpuIoctl(h, RS2_SYNCOBJ_DESTROY, so);
    d |= Rs2GpuClose(h);
    check(d == 0, "CONTEXT_DESTROY, VM_DESTROY, GEM_CLOSE and Rs2GpuClose");
    printf("i915t64 selftest done: %d failure(s)\n", failures);
    return failures != 0;
}
