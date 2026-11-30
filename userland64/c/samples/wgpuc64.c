/* WGPUC64.EXE: WebGPU from C on rs2 through WEBGPU.DLL (webgpu.h,
 * wgpu-native; docs/GPU.md). It asks for an adapter and a device, runs a
 * WGSL compute shader and renders a triangle into a texture, reading both
 * back, then opens a PM window with a surface on it
 * (WGPUSurfaceSourceOS2PMWindowRS2) and draws a spinning triangle there;
 * the title bar counts frames per second.
 *
 * It prints PASS/FAIL lines and "wgpuc64 selftest done: N failure(s)";
 * /SELFTEST also reads the first frame in the window back and closes the
 * window after a few frames. */

#include <os2.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <webgpu/webgpu.h>
#include <webgpu/wgpu.h>

static int selftest, failures, frames, closing;
static HWND frame_hwnd, client_hwnd;
static ULONG t0, fps_t, fps_frames;

static WGPUInstance instance;
static WGPUAdapter adapter;
static WGPUDevice device;
static WGPUQueue queue;
static WGPUSurface surface;
static WGPUSurfaceConfiguration config;
static WGPURenderPipeline spin_pipeline;
static WGPUBuffer uniform;
static WGPUBindGroup spin_bind;

static void check(const char *what, int ok) {
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
    if (!ok)
        failures++;
}

static ULONG ms(void) {
    ULONG v = 0;
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &v, sizeof v);
    return v;
}

static WGPUStringView sv(const char *s) {
    return (WGPUStringView){s, WGPU_STRLEN};
}

static const char *compute_wgsl =
    "@group(0) @binding(0) var<storage, read_write> data: array<u32>;\n"
    "@compute @workgroup_size(64)\n"
    "fn main(@builtin(global_invocation_id) id: vec3<u32>) {\n"
    "    if (id.x < arrayLength(&data)) { data[id.x] = data[id.x] * 3u + 7u; }\n"
    "}\n";

static const char *draw_wgsl =
    "struct Out { @builtin(position) pos: vec4<f32>, @location(0) color: vec3<f32> };\n"
    "@group(0) @binding(0) var<uniform> u: vec4<f32>;\n"
    "@vertex fn vs(@builtin(vertex_index) i: u32) -> Out {\n"
    "    var p = array<vec2<f32>, 3>(vec2(0.0, 0.7), vec2(0.6, -0.45), vec2(-0.6, -0.45));\n"
    "    var c = array<vec3<f32>, 3>(vec3(1.0, 0.8, 0.1), vec3(0.1, 0.8, 1.0), vec3(0.9, 0.2, 0.8));\n"
    "    let s = sin(u.x); let k = cos(u.x);\n"
    "    var o: Out;\n"
    "    o.pos = vec4((k * p[i].x - s * p[i].y) / u.y, s * p[i].x + k * p[i].y, 0.0, 1.0);\n"
    "    o.color = c[i];\n"
    "    return o;\n"
    "}\n"
    "@fragment fn fs(o: Out) -> @location(0) vec4<f32> { return vec4(o.color, 1.0); }\n";

/* ---- Callbacks: wgpu-native calls them while the program waits ---- */

static void on_adapter(WGPURequestAdapterStatus status, WGPUAdapter a, WGPUStringView msg, void *u1, void *u2) {
    (void)msg, (void)u2;
    if (status == WGPURequestAdapterStatus_Success)
        *(WGPUAdapter *)u1 = a;
}

static void on_device(WGPURequestDeviceStatus status, WGPUDevice d, WGPUStringView msg, void *u1, void *u2) {
    (void)msg, (void)u2;
    if (status == WGPURequestDeviceStatus_Success)
        *(WGPUDevice *)u1 = d;
}

static void on_mapped(WGPUMapAsyncStatus status, WGPUStringView msg, void *u1, void *u2) {
    (void)msg, (void)u2;
    *(int *)u1 = status == WGPUMapAsyncStatus_Success ? 1 : -1;
}

/* Maps a buffer and returns its bytes (unmap after use). */
static const unsigned char *map_read(WGPUBuffer b, size_t size) {
    int done = 0;
    WGPUBufferMapCallbackInfo cb = WGPU_BUFFER_MAP_CALLBACK_INFO_INIT;
    cb.mode = WGPUCallbackMode_AllowSpontaneous;
    cb.callback = on_mapped;
    cb.userdata1 = &done;
    wgpuBufferMapAsync(b, WGPUMapMode_Read, 0, size, cb);
    while (!done)
        wgpuDevicePoll(device, 1, NULL);
    return done > 0 ? wgpuBufferGetConstMappedRange(b, 0, size) : NULL;
}

static WGPUShaderModule shader(const char *code) {
    WGPUShaderSourceWGSL wgsl = WGPU_SHADER_SOURCE_WGSL_INIT;
    wgsl.code = sv(code);
    WGPUShaderModuleDescriptor d = WGPU_SHADER_MODULE_DESCRIPTOR_INIT;
    d.nextInChain = &wgsl.chain;
    return wgpuDeviceCreateShaderModule(device, &d);
}

static WGPUBuffer buffer(uint64_t size, WGPUBufferUsage usage) {
    WGPUBufferDescriptor d = WGPU_BUFFER_DESCRIPTOR_INIT;
    d.size = size;
    d.usage = usage;
    return wgpuDeviceCreateBuffer(device, &d);
}

static void submit(WGPUCommandEncoder enc) {
    WGPUCommandBuffer cmd = wgpuCommandEncoderFinish(enc, NULL);
    wgpuQueueSubmit(queue, 1, &cmd);
    wgpuCommandBufferRelease(cmd);
    wgpuCommandEncoderRelease(enc);
}

static void test_compute(void) {
    enum { N = 256 };
    uint32_t data[N];
    for (int i = 0; i < N; i++)
        data[i] = i;
    WGPUBuffer storage = buffer(sizeof data, WGPUBufferUsage_Storage | WGPUBufferUsage_CopySrc | WGPUBufferUsage_CopyDst);
    WGPUBuffer readback = buffer(sizeof data, WGPUBufferUsage_MapRead | WGPUBufferUsage_CopyDst);
    wgpuQueueWriteBuffer(queue, storage, 0, data, sizeof data);
    WGPUShaderModule m = shader(compute_wgsl);
    WGPUComputePipelineDescriptor pd = WGPU_COMPUTE_PIPELINE_DESCRIPTOR_INIT;
    pd.compute.module = m;
    pd.compute.entryPoint = sv("main");
    WGPUComputePipeline p = wgpuDeviceCreateComputePipeline(device, &pd);
    WGPUBindGroupEntry e = WGPU_BIND_GROUP_ENTRY_INIT;
    e.binding = 0;
    e.buffer = storage;
    e.size = sizeof data;
    WGPUBindGroupDescriptor bd = WGPU_BIND_GROUP_DESCRIPTOR_INIT;
    bd.layout = wgpuComputePipelineGetBindGroupLayout(p, 0);
    bd.entryCount = 1;
    bd.entries = &e;
    WGPUBindGroup bg = wgpuDeviceCreateBindGroup(device, &bd);
    WGPUCommandEncoder enc = wgpuDeviceCreateCommandEncoder(device, NULL);
    WGPUComputePassEncoder pass = wgpuCommandEncoderBeginComputePass(enc, NULL);
    wgpuComputePassEncoderSetPipeline(pass, p);
    wgpuComputePassEncoderSetBindGroup(pass, 0, bg, 0, NULL);
    wgpuComputePassEncoderDispatchWorkgroups(pass, N / 64, 1, 1);
    wgpuComputePassEncoderEnd(pass);
    wgpuComputePassEncoderRelease(pass);
    wgpuCommandEncoderCopyBufferToBuffer(enc, storage, 0, readback, 0, sizeof data);
    submit(enc);
    const uint32_t *out = map_read(readback, sizeof data);
    int ok = out != NULL;
    for (int i = 0; ok && i < N; i++)
        ok = out[i] == (uint32_t)i * 3 + 7;
    check("WGSL compute shader: data[i] = i*3 + 7 for 256 values", ok);
    if (out)
        wgpuBufferUnmap(readback);
    wgpuBindGroupRelease(bg);
    wgpuBindGroupLayoutRelease(bd.layout);
    wgpuComputePipelineRelease(p);
    wgpuShaderModuleRelease(m);
    wgpuBufferRelease(readback);
    wgpuBufferRelease(storage);
}

static WGPURenderPipeline make_pipeline(WGPUShaderModule m, WGPUTextureFormat format) {
    WGPUColorTargetState target = WGPU_COLOR_TARGET_STATE_INIT;
    target.format = format;
    WGPUFragmentState fs = WGPU_FRAGMENT_STATE_INIT;
    fs.module = m;
    fs.entryPoint = sv("fs");
    fs.targetCount = 1;
    fs.targets = &target;
    WGPURenderPipelineDescriptor d = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    d.vertex.module = m;
    d.vertex.entryPoint = sv("vs");
    d.fragment = &fs;
    return wgpuDeviceCreateRenderPipeline(device, &d);
}

static WGPUBindGroup uniform_bind(WGPURenderPipeline p, WGPUBuffer u) {
    WGPUBindGroupEntry e = WGPU_BIND_GROUP_ENTRY_INIT;
    e.binding = 0;
    e.buffer = u;
    e.size = 16;
    WGPUBindGroupDescriptor bd = WGPU_BIND_GROUP_DESCRIPTOR_INIT;
    bd.layout = wgpuRenderPipelineGetBindGroupLayout(p, 0);
    bd.entryCount = 1;
    bd.entries = &e;
    WGPUBindGroup bg = wgpuDeviceCreateBindGroup(device, &bd);
    wgpuBindGroupLayoutRelease(bd.layout);
    return bg;
}

/* One frame: clear, the triangle at `angle`, optionally copied into
 * `readback` (rows of `row` bytes). */
static void draw(WGPUTexture tex, uint32_t w, uint32_t h, WGPURenderPipeline p, WGPUBindGroup bg, WGPUBuffer u,
                 float angle, WGPUBuffer readback, uint32_t row) {
    float uv[4] = {angle, (float)w / h, 0, 0};
    wgpuQueueWriteBuffer(queue, u, 0, uv, sizeof uv);
    WGPUTextureView view = wgpuTextureCreateView(tex, NULL);
    WGPURenderPassColorAttachment ca = WGPU_RENDER_PASS_COLOR_ATTACHMENT_INIT;
    ca.view = view;
    ca.loadOp = WGPULoadOp_Clear;
    ca.storeOp = WGPUStoreOp_Store;
    ca.clearValue = (WGPUColor){0.0, 0.0, 0.25, 1.0};
    WGPURenderPassDescriptor rp = WGPU_RENDER_PASS_DESCRIPTOR_INIT;
    rp.colorAttachmentCount = 1;
    rp.colorAttachments = &ca;
    WGPUCommandEncoder enc = wgpuDeviceCreateCommandEncoder(device, NULL);
    WGPURenderPassEncoder pass = wgpuCommandEncoderBeginRenderPass(enc, &rp);
    wgpuRenderPassEncoderSetPipeline(pass, p);
    wgpuRenderPassEncoderSetBindGroup(pass, 0, bg, 0, NULL);
    wgpuRenderPassEncoderDraw(pass, 3, 1, 0, 0);
    wgpuRenderPassEncoderEnd(pass);
    wgpuRenderPassEncoderRelease(pass);
    if (readback) {
        WGPUTexelCopyTextureInfo src = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT;
        src.texture = tex;
        WGPUTexelCopyBufferInfo dst = WGPU_TEXEL_COPY_BUFFER_INFO_INIT;
        dst.buffer = readback;
        dst.layout.bytesPerRow = row;
        dst.layout.rowsPerImage = h;
        WGPUExtent3D size = {w, h, 1};
        wgpuCommandEncoderCopyTextureToBuffer(enc, &src, &dst, &size);
    }
    submit(enc);
    wgpuTextureViewRelease(view);
}

/* Checks a frame read back: the middle is the triangle, the top left
 * corner the clear colour (0, 0, 0.25 stored as `blue`, in either byte
 * order). */
static void check_pixels(const char *what, WGPUBuffer readback, uint32_t w, uint32_t h, uint32_t row, int blue) {
    const unsigned char *px = map_read(readback, (size_t)row * h);
    if (!px) {
        check(what, 0);
        return;
    }
    const unsigned char *mid = px + (size_t)(h / 2) * row + (w / 2) * 4, *c = px;
    printf("%s: middle %u %u %u, corner %u %u %u\n", what, mid[0], mid[1], mid[2], c[0], c[1], c[2]);
    int corner_ok = c[1] == 0 && ((c[0] == 0 && abs(c[2] - blue) <= 2) || (c[2] == 0 && abs(c[0] - blue) <= 2));
    check(what, mid[0] + mid[1] + mid[2] > 200 && corner_ok);
    wgpuBufferUnmap(readback);
}

static void test_render(void) {
    enum { W = 64, H = 64, ROW = W * 4 };
    WGPUTextureDescriptor td = WGPU_TEXTURE_DESCRIPTOR_INIT;
    td.size = (WGPUExtent3D){W, H, 1};
    td.format = WGPUTextureFormat_RGBA8Unorm;
    td.usage = WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_CopySrc;
    WGPUTexture tex = wgpuDeviceCreateTexture(device, &td);
    WGPUShaderModule m = shader(draw_wgsl);
    WGPURenderPipeline p = make_pipeline(m, td.format);
    WGPUBuffer u = buffer(16, WGPUBufferUsage_Uniform | WGPUBufferUsage_CopyDst);
    WGPUBindGroup bg = uniform_bind(p, u);
    WGPUBuffer readback = buffer(ROW * H, WGPUBufferUsage_MapRead | WGPUBufferUsage_CopyDst);
    draw(tex, W, H, p, bg, u, 0, readback, ROW);
    check_pixels("a triangle rendered into a texture", readback, W, H, ROW, 64);
    wgpuBufferRelease(readback);
    wgpuBindGroupRelease(bg);
    wgpuBufferRelease(u);
    wgpuRenderPipelineRelease(p);
    wgpuShaderModuleRelease(m);
    wgpuTextureRelease(tex);
}

/* ---- The window ---- */

static void window_frame(void) {
    if (closing || !surface)
        return;
    RECTL r;
    WinQueryWindowRect(client_hwnd, &r);
    uint32_t w = r.xRight > 1 ? r.xRight : 1, h = r.yTop > 1 ? r.yTop : 1;
    if (w != config.width || h != config.height) {
        config.width = w;
        config.height = h;
        wgpuSurfaceConfigure(surface, &config);
    }
    WGPUSurfaceTexture st = WGPU_SURFACE_TEXTURE_INIT;
    wgpuSurfaceGetCurrentTexture(surface, &st);
    int ok = st.status == WGPUSurfaceGetCurrentTextureStatus_SuccessOptimal ||
             st.status == WGPUSurfaceGetCurrentTextureStatus_SuccessSuboptimal;
    if (frames == 0 && selftest)
        check("wgpuSurfaceGetCurrentTexture", ok);
    if (!ok) {
        wgpuSurfaceConfigure(surface, &config);
        return;
    }
    int verify = selftest && frames == 0;
    uint32_t row = (w * 4 + 255) / 256 * 256;
    WGPUBuffer readback = verify ? buffer((uint64_t)row * h, WGPUBufferUsage_MapRead | WGPUBufferUsage_CopyDst) : NULL;
    draw(st.texture, w, h, spin_pipeline, spin_bind, uniform, verify ? 0.0f : (ms() - t0) / 1000.0f, readback, row);
    if (verify) {
        /* sRGB formats store 0.25 as 137. */
        int srgb = config.format == WGPUTextureFormat_BGRA8UnormSrgb || config.format == WGPUTextureFormat_RGBA8UnormSrgb;
        check_pixels("the first frame in the window", readback, w, h, row, srgb ? 137 : 64);
        wgpuBufferRelease(readback);
    }
    WGPUStatus ps = wgpuSurfacePresent(surface);
    if (verify)
        check("wgpuSurfacePresent", ps == WGPUStatus_Success);
    wgpuTextureRelease(st.texture);
    frames++;
    fps_frames++;
    ULONG now = ms();
    if (now - fps_t >= 1000) {
        char title[64];
        snprintf(title, sizeof title, "WebGPU from C on rs2 - %lu fps", (unsigned long)(fps_frames * 1000 / (now - fps_t)));
        WinSetWindowText(frame_hwnd, title);
        fps_t = now;
        fps_frames = 0;
    }
    if (selftest && frames >= 10 && !closing) {
        printf("10 frames in %lu ms\n", (unsigned long)(ms() - t0));
        closing = 1;
        WinPostMsg(client_hwnd, WM_CLOSE, MPVOID, MPVOID);
    }
}

static MRESULT EXPENTRY client_proc(HWND hwnd, ULONG msg, MPARAM mp1, MPARAM mp2) {
    switch (msg) {
    case WM_PAINT:
        WinEndPaint(WinBeginPaint(hwnd, NULLHANDLE, NULL));
        window_frame();
        return 0;
    case WM_TIMER:
        window_frame();
        return 0;
    case WM_ERASEBACKGROUND:
        return (MRESULT)FALSE;
    }
    return WinDefWindowProc(hwnd, msg, mp1, mp2);
}

static int open_window(HAB hab) {
    WinRegisterClass(hab, "WgpuC64", client_proc, CS_SIZEREDRAW, 0);
    ULONG fl = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST;
    frame_hwnd = WinCreateStdWindow(HWND_DESKTOP, 0, &fl, "WgpuC64", "WebGPU from C on rs2", 0, NULLHANDLE, 1, &client_hwnd);
    check("a PM window", frame_hwnd && client_hwnd);
    WinSetWindowPos(frame_hwnd, HWND_TOP, 560, 300, 420, 360, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ACTIVATE);

    WGPUSurfaceSourceOS2PMWindowRS2 pm = {{NULL, (WGPUSType)WGPUSType_SurfaceSourceOS2PMWindowRS2}, client_hwnd};
    WGPUSurfaceDescriptor sd = WGPU_SURFACE_DESCRIPTOR_INIT;
    sd.nextInChain = &pm.chain;
    surface = wgpuInstanceCreateSurface(instance, &sd);
    check("wgpuInstanceCreateSurface (WGPUSurfaceSourceOS2PMWindowRS2)", surface != NULL);
    if (!surface)
        return 0;
    WGPUSurfaceCapabilities caps = WGPU_SURFACE_CAPABILITIES_INIT;
    int ok = wgpuSurfaceGetCapabilities(surface, adapter, &caps) == WGPUStatus_Success && caps.formatCount > 0;
    check("wgpuSurfaceGetCapabilities", ok);
    if (!ok)
        return 0;
    RECTL r;
    WinQueryWindowRect(client_hwnd, &r);
    config = (WGPUSurfaceConfiguration)WGPU_SURFACE_CONFIGURATION_INIT;
    config.device = device;
    config.format = caps.formats[0];
    config.usage = WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_CopySrc;
    config.width = r.xRight;
    config.height = r.yTop;
    config.alphaMode = caps.alphaModes[0];
    config.presentMode = WGPUPresentMode_Fifo;
    wgpuSurfaceConfigure(surface, &config);
    wgpuSurfaceCapabilitiesFreeMembers(caps);

    WGPUShaderModule m = shader(draw_wgsl);
    spin_pipeline = make_pipeline(m, config.format);
    wgpuShaderModuleRelease(m);
    uniform = buffer(16, WGPUBufferUsage_Uniform | WGPUBufferUsage_CopyDst);
    spin_bind = uniform_bind(spin_pipeline, uniform);
    return spin_pipeline != NULL;
}

int main(int argc, char **argv) {
    for (int i = 1; i < argc; i++)
        selftest |= argv[i][0] == '/' && (argv[i][1] == 's' || argv[i][1] == 'S');
    HAB hab = WinInitialize(0);
    HMQ hmq = WinCreateMsgQueue(hab, 0);

    instance = wgpuCreateInstance(NULL);
    check("wgpuCreateInstance", instance != NULL);
    WGPURequestAdapterCallbackInfo acb = WGPU_REQUEST_ADAPTER_CALLBACK_INFO_INIT;
    acb.mode = WGPUCallbackMode_AllowSpontaneous;
    acb.callback = on_adapter;
    acb.userdata1 = &adapter;
    wgpuInstanceRequestAdapter(instance, NULL, acb);
    check("wgpuInstanceRequestAdapter", adapter != NULL);
    if (adapter) {
        WGPUAdapterInfo info = WGPU_ADAPTER_INFO_INIT;
        wgpuAdapterGetInfo(adapter, &info);
        printf("adapter: %.*s (%.*s)\n", (int)info.device.length, info.device.data, (int)info.description.length,
               info.description.data);
        wgpuAdapterInfoFreeMembers(info);
        WGPURequestDeviceCallbackInfo dcb = WGPU_REQUEST_DEVICE_CALLBACK_INFO_INIT;
        dcb.mode = WGPUCallbackMode_AllowSpontaneous;
        dcb.callback = on_device;
        dcb.userdata1 = &device;
        wgpuAdapterRequestDevice(adapter, NULL, dcb);
        check("wgpuAdapterRequestDevice", device != NULL);
    }
    if (device) {
        queue = wgpuDeviceGetQueue(device);
        test_compute();
        test_render();
        t0 = fps_t = ms();
        if (open_window(hab))
            WinStartTimer(hab, client_hwnd, 1, 15);
        else
            WinPostMsg(client_hwnd, WM_CLOSE, MPVOID, MPVOID);
        QMSG q;
        while (WinGetMsg(hab, &q, NULLHANDLE, 0, 0))
            WinDispatchMsg(hab, &q);
        if (selftest)
            check("frames drawn in the window", frames >= 10);
        if (spin_bind)
            wgpuBindGroupRelease(spin_bind);
        if (uniform)
            wgpuBufferRelease(uniform);
        if (spin_pipeline)
            wgpuRenderPipelineRelease(spin_pipeline);
        if (surface)
            wgpuSurfaceRelease(surface);
        wgpuQueueRelease(queue);
        wgpuDeviceRelease(device);
        WinDestroyWindow(frame_hwnd);
    }
    if (adapter)
        wgpuAdapterRelease(adapter);
    if (instance)
        wgpuInstanceRelease(instance);
    WinDestroyMsgQueue(hmq);
    WinTerminate(hab);
    printf("wgpuc64 selftest done: %d failure(s)\n", failures);
    return failures != 0;
}
