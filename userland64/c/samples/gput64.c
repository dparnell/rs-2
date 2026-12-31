/* GPUT64.EXE: OpenGL ES (EGL.DLL) and Vulkan (VULKAN.DLL) without a
 * window, on whatever driver Mesa picks: iris and anv on the Intel Gen9
 * GPU (docs/GPU.md, stage 5), llvmpipe and lavapipe elsewhere.
 *
 * OpenGL ES on a pbuffer: the renderer named, a clear read back, a
 * triangle drawn by shaders, a texture sampled, 1000 draws timed.
 * Vulkan: the physical device named, a buffer filled on the GPU, an image
 * cleared and copied into a buffer, 100 submissions each waited for, and
 * a timeline semaphore signalled from the CPU that a submission waits for
 * and then advances.
 *
 * With the Intel driver running (Rs2GpuOpen gives an i915 handle) the
 * renderer must be Intel's and the Vulkan device vendor 0x8086; with
 * NVIDIA's (a nouveau handle) the vendor must be 0x10de. "/WAIT", the first
 * argument, waits up to a minute for a GPU driver to be there. Prints
 * PASS/FAIL lines and "gput64 selftest done: N failure(s)". */
#include <os2.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>

#include <EGL/egl.h>
#include <GLES2/gl2.h>
#include <vulkan/vulkan.h>

ULONG APIENTRY Rs2GpuOpen(ULONG *phgpu) __asm__("RS2API.710");
ULONG APIENTRY Rs2GpuClose(ULONG hgpu) __asm__("RS2API.711");
ULONG APIENTRY Rs2GpuIoctl(ULONG hgpu, ULONG request, void *arg) __asm__("RS2API.712");

static int failures, intel, nvidia;

static void check(const char *what, int ok) {
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
    fflush(stdout);
    if (!ok)
        failures++;
}

static ULONG ms(void) {
    ULONG t = 0;
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &t, sizeof t);
    return t;
}

/* ---- OpenGL ES ---- */

static GLuint shader(GLenum type, const char *src) {
    GLuint s = glCreateShader(type);
    glShaderSource(s, 1, &src, NULL);
    glCompileShader(s);
    GLint ok = 0;
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[512] = "";
        glGetShaderInfoLog(s, sizeof log, NULL, log);
        printf("shader: %s\n", log);
    }
    return s;
}

static GLuint program(const char *vs, const char *fs) {
    GLuint p = glCreateProgram();
    glAttachShader(p, shader(GL_VERTEX_SHADER, vs));
    glAttachShader(p, shader(GL_FRAGMENT_SHADER, fs));
    glBindAttribLocation(p, 0, "pos");
    glLinkProgram(p);
    GLint ok = 0;
    glGetProgramiv(p, GL_LINK_STATUS, &ok);
    return ok ? p : 0;
}

static void pixel(int x, int y, unsigned char *px) {
    memset(px, 0, 4);
    glReadPixels(x, y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px);
}

static int near(int a, int b) {
    return a - b < 3 && b - a < 3;
}

static void gl_tests(void) {
    char what[256];
    EGLDisplay dpy = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    EGLint major = 0, minor = 0;
    int ok = dpy != EGL_NO_DISPLAY && eglInitialize(dpy, &major, &minor);
    check("eglInitialize", ok);
    if (!ok)
        return;
    static const EGLint cfg_attr[] = {EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
                                      EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_NONE};
    EGLConfig cfg;
    EGLint n = 0;
    ok = eglChooseConfig(dpy, cfg_attr, &cfg, 1, &n) && n == 1;
    static const EGLint pb_attr[] = {EGL_WIDTH, 64, EGL_HEIGHT, 64, EGL_NONE};
    EGLSurface pb = ok ? eglCreatePbufferSurface(dpy, cfg, pb_attr) : EGL_NO_SURFACE;
    static const EGLint ctx_attr[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    eglBindAPI(EGL_OPENGL_ES_API);
    EGLContext ctx = ok ? eglCreateContext(dpy, cfg, EGL_NO_CONTEXT, ctx_attr) : EGL_NO_CONTEXT;
    ok = pb != EGL_NO_SURFACE && ctx != EGL_NO_CONTEXT && eglMakeCurrent(dpy, pb, pb, ctx);
    check("a pbuffer and an OpenGL ES 2 context", ok);
    if (!ok)
        return;
    const char *renderer = (const char *)glGetString(GL_RENDERER);
    const char *version = (const char *)glGetString(GL_VERSION);
    snprintf(what, sizeof what, "GL_RENDERER \"%s\", GL_VERSION \"%s\"", renderer ? renderer : "?", version ? version : "?");
    check(what, renderer && (!intel || strstr(renderer, "Intel")));

    unsigned char px[4], corner[4];
    glViewport(0, 0, 64, 64);
    glClearColor(0.25f, 0.5f, 0.75f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    pixel(10, 10, px);
    snprintf(what, sizeof what, "glClear read back: %d %d %d %d", px[0], px[1], px[2], px[3]);
    check(what, near(px[0], 64) && near(px[1], 128) && near(px[2], 191) && px[3] == 255);

    GLuint p = program("attribute vec2 pos; void main() { gl_Position = vec4(pos, 0.0, 1.0); }",
                       "precision mediump float; void main() { gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }");
    check("shaders compile and link", p != 0);
    static const GLfloat tri[] = {-0.5f, -0.5f, 0.5f, -0.5f, 0.0f, 0.5f};
    glUseProgram(p);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, tri);
    glEnableVertexAttribArray(0);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    pixel(32, 30, px);
    pixel(2, 60, corner);
    snprintf(what, sizeof what, "a triangle drawn: centre %d %d %d, corner %d %d %d", px[0], px[1], px[2], corner[0], corner[1],
             corner[2]);
    check(what, px[0] == 255 && px[1] == 0 && px[2] == 0 && near(corner[0], 64) && near(corner[2], 191));

    /* A 2x2 texture sampled over the whole surface. */
    static const unsigned char texels[] = {255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255};
    GLuint tex;
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_2D, tex);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 2, 2, 0, GL_RGBA, GL_UNSIGNED_BYTE, texels);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    GLuint pt = program("attribute vec2 pos; varying vec2 uv; void main() { uv = pos * 0.5 + 0.5; gl_Position = vec4(pos, 0.0, 1.0); }",
                        "precision mediump float; varying vec2 uv; uniform sampler2D t; void main() { gl_FragColor = texture2D(t, uv); }");
    static const GLfloat quad[] = {-1, -1, 1, -1, -1, 1, 1, 1};
    glUseProgram(pt);
    glUniform1i(glGetUniformLocation(pt, "t"), 0);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, quad);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
    unsigned char q[4][4];
    pixel(8, 8, q[0]);
    pixel(56, 8, q[1]);
    pixel(8, 56, q[2]);
    pixel(56, 56, q[3]);
    snprintf(what, sizeof what, "a texture sampled: %d %d %d / %d %d %d / %d %d %d / %d %d %d", q[0][0], q[0][1], q[0][2], q[1][0],
             q[1][1], q[1][2], q[2][0], q[2][1], q[2][2], q[3][0], q[3][1], q[3][2]);
    check(what, q[0][0] == 255 && q[0][1] == 0 && q[1][1] == 255 && q[1][0] == 0 && q[2][2] == 255 && q[2][0] == 0 &&
                    q[3][0] == 255 && q[3][1] == 255 && q[3][2] == 255);

    /* Many draws. */
    glUseProgram(p);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, tri);
    {
        unsigned char a[4], b[4];
        glClearColor(0.0f, 1.0f, 0.0f, 1.0f);
        glClear(GL_COLOR_BUFFER_BIT);
        pixel(2, 2, a);
        pixel(32, 30, b);
        printf("gput64: green clear: corner %d %d %d, centre %d %d %d\n", a[0], a[1], a[2], b[0], b[1], b[2]);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        pixel(2, 2, a);
        pixel(32, 30, b);
        printf("gput64: then a triangle: corner %d %d %d, centre %d %d %d\n", a[0], a[1], a[2], b[0], b[1], b[2]);
        glClearColor(0.0f, 0.0f, 1.0f, 1.0f);
        glClear(GL_COLOR_BUFFER_BIT);
        glFinish();
        pixel(2, 2, a);
        printf("gput64: blue clear and glFinish: corner %d %d %d\n", a[0], a[1], a[2]);
        glClearColor(1.0f, 1.0f, 0.0f, 1.0f);
        glClear(GL_COLOR_BUFFER_BIT);
        glFlush();
        pixel(2, 2, a);
        printf("gput64: yellow clear and glFlush: corner %d %d %d\n", a[0], a[1], a[2]);
        glClearColor(0.25f, 0.5f, 0.75f, 1.0f);
        fflush(stdout);
    }
    ULONG t0 = ms();
    int done = 0;
    unsigned char cx[4];
    for (int stage = 1; stage <= 1000; stage *= 10) {
        for (; done < stage; done++) {
            glClear(GL_COLOR_BUFFER_BIT);
            glDrawArrays(GL_TRIANGLES, 0, 3);
        }
        glFinish();
        pixel(32, 30, px);
        pixel(2, 2, cx);
        printf("gput64: after %d draw(s), %u ms: centre %d %d %d, corner %d %d %d\n", done, (unsigned)(ms() - t0), px[0], px[1],
               px[2], cx[0], cx[1], cx[2]);
        fflush(stdout);
    }
    ULONG took = ms() - t0;
    GLenum ge = glGetError();
    snprintf(what, sizeof what, "1000 clears and draws in %u ms: centre %d %d %d, GL error %#x", (unsigned)took, px[0], px[1],
             px[2], ge);
    check(what, px[0] == 255 && ge == GL_NO_ERROR);

    eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext(dpy, ctx);
    eglDestroySurface(dpy, pb);
    eglTerminate(dpy);
    check("EGL torn down", 1);
}

/* ---- Vulkan ---- */

static VkDevice dev;
static VkPhysicalDevice phys;
static VkQueue queue;
static VkCommandPool pool;

static int memory_type(uint32_t bits, VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(phys, &mp);
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++)
        if (bits & 1u << i && (mp.memoryTypes[i].propertyFlags & want) == want)
            return (int)i;
    return -1;
}

static int host_buffer(VkDeviceSize size, VkBuffer *buf, VkDeviceMemory *mem, void **map) {
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
    bi.size = size;
    bi.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
    if (vkCreateBuffer(dev, &bi, NULL, buf))
        return 0;
    VkMemoryRequirements mr;
    vkGetBufferMemoryRequirements(dev, *buf, &mr);
    int t = memory_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    ai.allocationSize = mr.size;
    ai.memoryTypeIndex = (uint32_t)t;
    return t >= 0 && !vkAllocateMemory(dev, &ai, NULL, mem) && !vkBindBufferMemory(dev, *buf, *mem, 0) &&
           !vkMapMemory(dev, *mem, 0, VK_WHOLE_SIZE, 0, map);
}

static VkCommandBuffer begin(void) {
    VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    ai.commandPool = pool;
    ai.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    ai.commandBufferCount = 1;
    VkCommandBuffer cb = VK_NULL_HANDLE;
    vkAllocateCommandBuffers(dev, &ai, &cb);
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    bi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    vkBeginCommandBuffer(cb, &bi);
    return cb;
}

static VkResult run(VkCommandBuffer cb, const VkSemaphoreSubmitInfo *wait, const VkSemaphoreSubmitInfo *signal) {
    vkEndCommandBuffer(cb);
    VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VkFence f;
    VkResult r = vkCreateFence(dev, &fi, NULL, &f);
    if (r)
        return r;
    VkCommandBufferSubmitInfo cbi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO};
    cbi.commandBuffer = cb;
    VkSubmitInfo2 si = {VK_STRUCTURE_TYPE_SUBMIT_INFO_2};
    si.commandBufferInfoCount = 1;
    si.pCommandBufferInfos = &cbi;
    si.waitSemaphoreInfoCount = wait ? 1 : 0;
    si.pWaitSemaphoreInfos = wait;
    si.signalSemaphoreInfoCount = signal ? 1 : 0;
    si.pSignalSemaphoreInfos = signal;
    r = vkQueueSubmit2(queue, 1, &si, f);
    if (!r)
        r = vkWaitForFences(dev, 1, &f, VK_TRUE, 10000000000ull);
    vkDestroyFence(dev, f, NULL);
    vkFreeCommandBuffers(dev, pool, 1, &cb);
    return r;
}

static void vk_tests(void) {
    char what[256];
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO};
    app.pApplicationName = "gput64";
    app.apiVersion = VK_API_VERSION_1_3;
    VkInstanceCreateInfo ii = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    ii.pApplicationInfo = &app;
    VkInstance inst;
    VkResult r = vkCreateInstance(&ii, NULL, &inst);
    snprintf(what, sizeof what, "vkCreateInstance (%d)", r);
    check(what, r == VK_SUCCESS);
    if (r)
        return;
    uint32_t count = 1;
    r = vkEnumeratePhysicalDevices(inst, &count, &phys);
    snprintf(what, sizeof what, "vkEnumeratePhysicalDevices (%d): %u device(s)", r, count);
    check(what, (r == VK_SUCCESS || r == VK_INCOMPLETE) && count >= 1);
    if (count < 1)
        return;
    VkPhysicalDeviceProperties props;
    vkGetPhysicalDeviceProperties(phys, &props);
    snprintf(what, sizeof what, "the device: \"%s\", vendor %#x, device %#x, Vulkan %u.%u", props.deviceName, props.vendorID,
             props.deviceID, VK_API_VERSION_MAJOR(props.apiVersion), VK_API_VERSION_MINOR(props.apiVersion));
    check(what, (!intel || props.vendorID == 0x8086) && (!nvidia || props.vendorID == 0x10de));

    uint32_t nq = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &nq, NULL);
    VkQueueFamilyProperties qf[8];
    nq = nq > 8 ? 8 : nq;
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &nq, qf);
    uint32_t family = 0;
    while (family < nq && !(qf[family].queueFlags & VK_QUEUE_GRAPHICS_BIT))
        family++;
    float prio = 1.0f;
    VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
    qi.queueFamilyIndex = family;
    qi.queueCount = 1;
    qi.pQueuePriorities = &prio;
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
    f13.synchronization2 = VK_TRUE;
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES};
    f12.timelineSemaphore = VK_TRUE;
    f12.pNext = &f13;
    VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
    di.pNext = &f12;
    di.queueCreateInfoCount = 1;
    di.pQueueCreateInfos = &qi;
    r = family < nq ? vkCreateDevice(phys, &di, NULL, &dev) : VK_ERROR_INITIALIZATION_FAILED;
    snprintf(what, sizeof what, "vkCreateDevice, queue family %u (%d)", family, r);
    check(what, r == VK_SUCCESS);
    if (r) {
        vkDestroyInstance(inst, NULL);
        return;
    }
    vkGetDeviceQueue(dev, family, 0, &queue);
    VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    pi.queueFamilyIndex = family;
    vkCreateCommandPool(dev, &pi, NULL, &pool);

    /* A buffer filled on the GPU. */
    VkBuffer buf;
    VkDeviceMemory mem;
    uint32_t *map = NULL;
    int ok = host_buffer(65536, &buf, &mem, (void **)&map);
    check("a host-visible buffer, mapped", ok);
    if (!ok)
        goto done;
    memset(map, 0, 65536);
    VkCommandBuffer cb = begin();
    vkCmdFillBuffer(cb, buf, 0, 65536, 0xc0ffee11);
    r = run(cb, NULL, NULL);
    snprintf(what, sizeof what, "vkCmdFillBuffer: %d, words %#x %#x", r, map[0], map[16383]);
    check(what, r == VK_SUCCESS && map[0] == 0xc0ffee11 && map[16383] == 0xc0ffee11);

    /* An image cleared and copied into the buffer. */
    VkImageCreateInfo ic = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
    ic.imageType = VK_IMAGE_TYPE_2D;
    ic.format = VK_FORMAT_R8G8B8A8_UNORM;
    ic.extent = (VkExtent3D){64, 64, 1};
    ic.mipLevels = 1;
    ic.arrayLayers = 1;
    ic.samples = VK_SAMPLE_COUNT_1_BIT;
    ic.tiling = VK_IMAGE_TILING_OPTIMAL;
    ic.usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    VkImage img;
    VkDeviceMemory imem;
    ok = !vkCreateImage(dev, &ic, NULL, &img);
    if (ok) {
        VkMemoryRequirements mr;
        vkGetImageMemoryRequirements(dev, img, &mr);
        VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
        ai.allocationSize = mr.size;
        int t = memory_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
        ai.memoryTypeIndex = (uint32_t)t;
        ok = t >= 0 && !vkAllocateMemory(dev, &ai, NULL, &imem) && !vkBindImageMemory(dev, img, imem, 0);
    }
    if (ok) {
        VkImageSubresourceRange range = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        cb = begin();
        VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
        b.dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        b.oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
        b.newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        b.srcQueueFamilyIndex = b.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        b.image = img;
        b.subresourceRange = range;
        vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &b);
        VkClearColorValue cc = {.float32 = {0.25f, 0.5f, 0.75f, 1.0f}};
        vkCmdClearColorImage(cb, img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &cc, 1, &range);
        b.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        b.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
        b.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        b.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
        vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &b);
        VkBufferImageCopy copy = {0};
        copy.imageSubresource = (VkImageSubresourceLayers){VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        copy.imageExtent = (VkExtent3D){64, 64, 1};
        vkCmdCopyImageToBuffer(cb, img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, buf, 1, &copy);
        r = run(cb, NULL, NULL);
        unsigned char *px = (unsigned char *)map;
        unsigned char *last = px + (64 * 64 - 1) * 4;
        snprintf(what, sizeof what, "an image cleared and copied out: %d, first %d %d %d %d, last %d %d %d %d", r, px[0], px[1], px[2],
                 px[3], last[0], last[1], last[2], last[3]);
        check(what, r == VK_SUCCESS && near(px[0], 64) && near(px[1], 128) && near(px[2], 191) && px[3] == 255 &&
                        near(last[0], 64) && near(last[2], 191));
        vkDestroyImage(dev, img, NULL);
        vkFreeMemory(dev, imem, NULL);
    } else {
        check("an optimal-tiling image", 0);
    }

    /* Many small submissions. */
    ULONG t0 = ms();
    int n = 0;
    for (; n < 100; n++) {
        cb = begin();
        vkCmdFillBuffer(cb, buf, 0, 4, 0xd0000000u | (uint32_t)n);
        if (run(cb, NULL, NULL))
            break;
    }
    snprintf(what, sizeof what, "100 submissions, each waited for: %d in %u ms, last %#x", n, (unsigned)(ms() - t0), map[0]);
    check(what, n == 100 && map[0] == (0xd0000000u | 99));

    /* A timeline semaphore: the CPU signals 1, a submission waits for it
       and signals 2. */
    VkSemaphoreTypeCreateInfo st = {VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO};
    st.semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE;
    VkSemaphoreCreateInfo sci = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    sci.pNext = &st;
    VkSemaphore sem;
    r = vkCreateSemaphore(dev, &sci, NULL, &sem);
    if (!r) {
        VkSemaphoreSignalInfo sig = {VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO};
        sig.semaphore = sem;
        sig.value = 1;
        r = vkSignalSemaphore(dev, &sig);
    }
    if (!r) {
        VkSemaphoreSubmitInfo w = {VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO};
        w.semaphore = sem;
        w.value = 1;
        w.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
        VkSemaphoreSubmitInfo s = w;
        s.value = 2;
        cb = begin();
        vkCmdFillBuffer(cb, buf, 0, 4, 0xfeedf00du);
        r = run(cb, &w, &s);
    }
    uint64_t value = 0;
    if (!r) {
        VkSemaphoreWaitInfo wi = {VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO};
        uint64_t two = 2;
        wi.semaphoreCount = 1;
        wi.pSemaphores = &sem;
        wi.pValues = &two;
        r = vkWaitSemaphores(dev, &wi, 5000000000ull);
        vkGetSemaphoreCounterValue(dev, sem, &value);
    }
    snprintf(what, sizeof what, "a timeline semaphore: %d, value %llu, word %#x", r, (unsigned long long)value, map[0]);
    check(what, r == VK_SUCCESS && value == 2 && map[0] == 0xfeedf00du);
    vkDestroySemaphore(dev, sem, NULL);

    vkUnmapMemory(dev, mem);
    vkDestroyBuffer(dev, buf, NULL);
    vkFreeMemory(dev, mem, NULL);
done:
    vkDestroyCommandPool(dev, pool, NULL);
    vkDestroyDevice(dev, NULL);
    vkDestroyInstance(inst, NULL);
    check("Vulkan torn down", 1);
}

int main(int argc, char **argv) {
    setenv("RS2DRM_TRACE", "1", 0);
    ULONG h = 0;
    if (argc > 1 && !strcmp(argv[1], "/WAIT")) {
        for (int i = 0; i < 600 && Rs2GpuOpen(&h); i++)
            DosSleep(100);
        if (h)
            Rs2GpuClose(h);
        argc--, argv[1] = argv[0], argv++;
    }
    if (!Rs2GpuOpen(&h)) {
        intel = h >= 0x40000000 && h < 0x60000000;
        nvidia = h >= 0x60000000;
        Rs2GpuClose(h);
    }
    printf("gput64: %s\n", intel    ? "the Intel GPU driver runs: iris and anv expected"
                           : nvidia ? "the NVIDIA GPU driver runs: NVK expected"
                                    : "no Intel or NVIDIA GPU: Mesa's own choice");
    fflush(stdout);
    int only_gl = argc > 1 && !strcmp(argv[1], "/GL"), only_vk = argc > 1 && !strcmp(argv[1], "/VK");
    if (!only_vk)
        gl_tests();
    if (intel && !only_gl && !only_vk) {
        static const char *const modes[] = {"sync"};
        for (unsigned i = 0; i < sizeof modes / sizeof modes[0]; i++) {
            printf("gput64: the OpenGL ES tests again with INTEL_DEBUG=%s\n", modes[i]);
            fflush(stdout);
            setenv("INTEL_DEBUG", modes[i], 1);
            char *args[] = {argv[0], "/GL", NULL};
            pid_t pid;
            int st = 0;
            if (posix_spawn(&pid, argv[0], NULL, NULL, args, environ) == 0 && waitpid(pid, &st, 0) == pid)
                printf("gput64: INTEL_DEBUG=%s: exit code %d\n", modes[i], WEXITSTATUS(st));
            else
                printf("gput64: INTEL_DEBUG=%s: could not run %s\n", modes[i], argv[0]);
            fflush(stdout);
        }
        unsetenv("INTEL_DEBUG");
        /* The same tests with the GPU clock held at its highest, to
         * compare with the kernel's frequency governor above. */
        ULONG hp = 0;
        uint32_t pin = 1;
        if (!Rs2GpuOpen(&hp) && !Rs2GpuIoctl(hp, 0x83, &pin)) {
            printf("gput64: the OpenGL ES tests again with the GPU clock held at RP0\n");
            fflush(stdout);
            char *args[] = {argv[0], "/GL", NULL};
            pid_t pid;
            int st = 0;
            if (posix_spawn(&pid, argv[0], NULL, NULL, args, environ) == 0 && waitpid(pid, &st, 0) == pid)
                printf("gput64: clock held at RP0: exit code %d\n", WEXITSTATUS(st));
            Rs2GpuClose(hp);
        }
    }
    if (!only_gl) {
        if (intel && !getenv("INTEL_DEBUG"))
            setenv("INTEL_DEBUG", "perf", 0);
        vk_tests();
    }
    if (intel && !only_gl && !only_vk) {
        /* Idle for a while, then a handle opened and closed: the kernel
         * logs the clock its governor settled on. */
        DosSleep(500);
        ULONG h2 = 0;
        if (!Rs2GpuOpen(&h2))
            Rs2GpuClose(h2);
    }
    printf("gput64%s selftest done: %d failure(s)\n", only_gl ? " /GL" : only_vk ? " /VK" : "", failures);
    return failures != 0;
}
