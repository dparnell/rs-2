/* VKDEMO64.EXE: Vulkan in a Presentation Manager window through
 * VULKAN.DLL (Mesa's lavapipe, docs/GPU.md): a spinning triangle drawn by
 * a graphics pipeline into a swapchain on a VK_RS2_pm_surface surface.
 * The title bar counts frames per second.
 *
 * /SELFTEST checks the instance, surface, device, swapchain and pipeline,
 * copies the first frame back to check its pixels (the triangle and the
 * clear colour), closes after a few frames and prints PASS/FAIL lines and
 * "vkdemo64 selftest done: N failure(s)". It then times 100 presents in
 * a row and, unless RS2_VK_CPU_IMAGES or RS2_VK_NO_DIRECT is already set,
 * runs itself again with each: the swapchain on host-visible images with
 * a copy each frame (the WSI before the GPU present), and a GPU swapchain
 * presented through a host copy (the path for windows the direct present
 * cannot reach).
 *
 * /FULL makes the window the whole screen, without a frame: on the Intel
 * GPU its frames are then page flipped onto the display (the kernel's
 * SCANOUT 0x84, docs/GPU.md), at most one a refresh; the selftest also
 * runs itself with RS2_VK_NO_FLIP (copied into PM's back buffer, which
 * the kernel copies to the screen) to compare. PM's back buffer
 * does not get them, so the selftest skips the checks of the presented
 * picture.
 *
 * /SCENE draws a ray-marched scene in a large window in place of the
 * triangle, says so once 100 frames are drawn, and goes on: work for a
 * GPU, and something to look at. With /SELFTEST it closes 12 seconds
 * later.
 *
 * Shaders: tri.vert and tri.frag, scene.vert and scene.frag, compiled with
 *   glslangValidator -V --vn tri_vert -o tri_vert.h tri.vert
 *   glslangValidator -V --vn tri_frag -o tri_frag.h tri.frag */

#include <os2.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <dlfcn.h>
#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>

#define VK_USE_PLATFORM_RS2
#include <vulkan/vulkan.h>

#include "scene_frag.h"
#include "scene_vert.h"
#include "tri_frag.h"
#include "tri_vert.h"

#define MAX_IMAGES 4

static int scene_closes;
static ULONG scene_end;
static int selftest, full, scene, failures, frames, closing, still;
static HWND frame_hwnd, client_hwnd;
static ULONG t0, fps_t, fps_frames;

static VkInstance inst;
static VkPhysicalDevice pdev;
static VkDevice dev;
static VkQueue queue;
static uint32_t qfamily;
static VkSurfaceKHR surface;
static VkSwapchainKHR swapchain;
static VkFormat format;
static VkExtent2D extent;
static uint32_t nimages;
static VkImage images[MAX_IMAGES];
static VkImageView views[MAX_IMAGES];
static VkFramebuffer fbs[MAX_IMAGES];
static VkRenderPass pass;
static VkPipelineLayout layout;
static VkPipeline pipeline;
static VkCommandPool pool;
static VkCommandBuffer cmd;
static VkSemaphore acquired, rendered;
static VkFence done;
static VkBuffer readback;
static VkDeviceMemory readback_mem;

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

static int memory_type(uint32_t bits, VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(pdev, &mp);
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++)
        if ((bits & (1u << i)) && (mp.memoryTypes[i].propertyFlags & want) == want)
            return (int)i;
    return -1;
}

static VkShaderModule shader(const uint32_t *code, size_t size) {
    VkShaderModuleCreateInfo ci = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule m = VK_NULL_HANDLE;
    vkCreateShaderModule(dev, &ci, 0, &m);
    return m;
}

/* VNVK.DLL, venus (Vulkan on the host's GPU through virtio-gpu): VULKAN.DLL
 * uses it when the host offers venus. It loads, and without venus its
 * instance fails cleanly (the GPU lacks blobs, host-visible memory or the
 * venus capability set). */
static void check_venus_dll(void) {
    void *m = dlopen("VNVK", RTLD_NOW);
    PFN_vkGetInstanceProcAddr gipa = m ? (PFN_vkGetInstanceProcAddr)dlsym(m, "vk_icdGetInstanceProcAddr") : 0;
    check("VNVK.DLL loads (venus)", gipa != 0);
    if (!gipa)
        return;
    PFN_vkCreateInstance ci = (PFN_vkCreateInstance)gipa(0, "vkCreateInstance");
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, 0, "vkdemo64", 1, "none", 0, VK_API_VERSION_1_3};
    VkInstanceCreateInfo ici = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, 0, 0, &app, 0, 0, 0, 0};
    VkInstance vi = 0;
    VkResult r = ci ? ci(&ici, 0, &vi) : VK_ERROR_INITIALIZATION_FAILED;
    uint32_t ndev = 0;
    VkResult re = VK_ERROR_INITIALIZATION_FAILED;
    if (r == VK_SUCCESS) {
        PFN_vkEnumeratePhysicalDevices epd = (PFN_vkEnumeratePhysicalDevices)gipa(vi, "vkEnumeratePhysicalDevices");
        re = epd ? epd(vi, &ndev, 0) : VK_ERROR_INITIALIZATION_FAILED;
        PFN_vkDestroyInstance di = (PFN_vkDestroyInstance)gipa(vi, "vkDestroyInstance");
        if (di)
            di(vi, 0);
    }
    printf("venus: vkCreateInstance %d, vkEnumeratePhysicalDevices %d, %u device(s)\n", (int)r, (int)re, ndev);
    check("venus without a venus host fails cleanly (no device)",
          (r == VK_ERROR_INCOMPATIBLE_DRIVER || r == VK_ERROR_INITIALIZATION_FAILED) ||
              (r == VK_SUCCESS && (re == VK_SUCCESS || re == VK_ERROR_INITIALIZATION_FAILED)));
}

/* Instance, PM surface, device and queue. */
static int vk_init(void) {
    if (selftest)
        check_venus_dll();
    uint32_t n = 0;
    vkEnumerateInstanceExtensionProperties(0, &n, 0);
    VkExtensionProperties *ext = calloc(n ? n : 1, sizeof *ext);
    vkEnumerateInstanceExtensionProperties(0, &n, ext);
    int has_surface = 0, has_pm = 0;
    for (uint32_t i = 0; i < n; i++) {
        has_surface |= !strcmp(ext[i].extensionName, VK_KHR_SURFACE_EXTENSION_NAME);
        has_pm |= !strcmp(ext[i].extensionName, VK_RS2_PM_SURFACE_EXTENSION_NAME);
    }
    free(ext);
    check("instance extensions VK_KHR_surface, VK_RS2_pm_surface", has_surface && has_pm);
    uint32_t api = 0;
    vkEnumerateInstanceVersion(&api);
    if (selftest)
        printf("Vulkan instance version %u.%u.%u\n", VK_API_VERSION_MAJOR(api), VK_API_VERSION_MINOR(api), VK_API_VERSION_PATCH(api));

    const char *exts[] = {VK_KHR_SURFACE_EXTENSION_NAME, VK_RS2_PM_SURFACE_EXTENSION_NAME};
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, 0, "vkdemo64", 1, "none", 0, VK_API_VERSION_1_3};
    VkInstanceCreateInfo ici = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, 0, 0, &app, 0, 0, 2, exts};
    VkResult r = vkCreateInstance(&ici, 0, &inst);
    check("vkCreateInstance", r == VK_SUCCESS);
    if (r)
        return 0;

    VkPMSurfaceCreateInfoRS2 sci = {VK_STRUCTURE_TYPE_PM_SURFACE_CREATE_INFO_RS2, 0, 0, client_hwnd};
    r = vkCreatePMSurfaceRS2(inst, &sci, 0, &surface);
    check("vkCreatePMSurfaceRS2", r == VK_SUCCESS);
    if (r)
        return 0;

    PFN_vkVoidFunction epd = vkGetInstanceProcAddr(inst, "vkEnumeratePhysicalDevices");
    check("vkGetInstanceProcAddr(vkEnumeratePhysicalDevices)", epd != 0);
    if (!epd)
        return 0;
    n = 1;
    r = vkEnumeratePhysicalDevices(inst, &n, &pdev);
    check("vkEnumeratePhysicalDevices", (r == VK_SUCCESS || r == VK_INCOMPLETE) && n >= 1);
    if (n < 1)
        return 0;
    VkPhysicalDeviceProperties props;
    vkGetPhysicalDeviceProperties(pdev, &props);
    if (selftest)
        printf("device: %s, Vulkan %u.%u.%u\n", props.deviceName, VK_API_VERSION_MAJOR(props.apiVersion),
               VK_API_VERSION_MINOR(props.apiVersion), VK_API_VERSION_PATCH(props.apiVersion));

    uint32_t nq = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(pdev, &nq, 0);
    VkQueueFamilyProperties qf[8];
    if (nq > 8)
        nq = 8;
    vkGetPhysicalDeviceQueueFamilyProperties(pdev, &nq, qf);
    qfamily = UINT32_MAX;
    for (uint32_t i = 0; i < nq && qfamily == UINT32_MAX; i++) {
        VkBool32 present = VK_FALSE;
        vkGetPhysicalDeviceSurfaceSupportKHR(pdev, i, surface, &present);
        if ((qf[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) && present)
            qfamily = i;
    }
    check("a graphics queue that presents to the window", qfamily != UINT32_MAX);
    if (qfamily == UINT32_MAX)
        return 0;

    float prio = 1.0f;
    VkDeviceQueueCreateInfo qci = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, qfamily, 1, &prio};
    const char *dexts[] = {VK_KHR_SWAPCHAIN_EXTENSION_NAME};
    VkDeviceCreateInfo dci = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, 0, 0, 1, &qci, 0, 0, 1, dexts, 0};
    r = vkCreateDevice(pdev, &dci, 0, &dev);
    check("vkCreateDevice with VK_KHR_swapchain", r == VK_SUCCESS);
    if (r)
        return 0;
    vkGetDeviceQueue(dev, qfamily, 0, &queue);
    return 1;
}

/* Swapchain, render pass, pipeline, framebuffers: again when the window's
 * size changes. */
static void destroy_swapchain(void) {
    vkDeviceWaitIdle(dev);
    for (uint32_t i = 0; i < nimages; i++) {
        vkDestroyFramebuffer(dev, fbs[i], 0);
        vkDestroyImageView(dev, views[i], 0);
    }
    vkDestroySwapchainKHR(dev, swapchain, 0);
    swapchain = VK_NULL_HANDLE;
    nimages = 0;
}

static int make_swapchain(void) {
    VkSurfaceCapabilitiesKHR caps;
    vkGetPhysicalDeviceSurfaceCapabilitiesKHR(pdev, surface, &caps);
    extent = caps.currentExtent;
    uint32_t nf = 0;
    vkGetPhysicalDeviceSurfaceFormatsKHR(pdev, surface, &nf, 0);
    VkSurfaceFormatKHR fmts[8];
    if (nf > 8)
        nf = 8;
    vkGetPhysicalDeviceSurfaceFormatsKHR(pdev, surface, &nf, fmts);
    if (!nf)
        return 0;
    format = fmts[0].format;
    for (uint32_t i = 0; i < nf; i++)
        if (fmts[i].format == VK_FORMAT_B8G8R8A8_UNORM)
            format = fmts[i].format;
    uint32_t count = caps.minImageCount < 2 ? 2 : caps.minImageCount;
    if (count > MAX_IMAGES)
        count = MAX_IMAGES;
    VkSwapchainCreateInfoKHR sci = {VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR};
    sci.surface = surface;
    sci.minImageCount = count;
    sci.imageFormat = format;
    sci.imageColorSpace = VK_COLOR_SPACE_SRGB_NONLINEAR_KHR;
    sci.imageExtent = extent;
    sci.imageArrayLayers = 1;
    sci.imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    sci.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE;
    sci.preTransform = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
    sci.compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR;
    sci.presentMode = VK_PRESENT_MODE_FIFO_KHR;
    sci.clipped = VK_TRUE;
    VkResult r = vkCreateSwapchainKHR(dev, &sci, 0, &swapchain);
    if (frames == 0)
        check("vkCreateSwapchainKHR", r == VK_SUCCESS);
    if (r)
        return 0;
    nimages = MAX_IMAGES;
    vkGetSwapchainImagesKHR(dev, swapchain, &nimages, images);

    if (!pass) {
        VkAttachmentDescription att = {0, format, VK_SAMPLE_COUNT_1_BIT, VK_ATTACHMENT_LOAD_OP_CLEAR, VK_ATTACHMENT_STORE_OP_STORE,
                                       VK_ATTACHMENT_LOAD_OP_DONT_CARE, VK_ATTACHMENT_STORE_OP_DONT_CARE,
                                       VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR};
        VkAttachmentReference ref = {0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
        VkSubpassDescription sub = {0, VK_PIPELINE_BIND_POINT_GRAPHICS, 0, 0, 1, &ref};
        VkRenderPassCreateInfo rci = {VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO, 0, 0, 1, &att, 1, &sub};
        vkCreateRenderPass(dev, &rci, 0, &pass);

        VkPushConstantRange push = {VK_SHADER_STAGE_VERTEX_BIT, 0, 2 * sizeof(float)};
        VkPipelineLayoutCreateInfo lci = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, 0, 0, 0, 0, 1, &push};
        vkCreatePipelineLayout(dev, &lci, 0, &layout);

        VkShaderModule vs = scene ? shader(scene_vert, sizeof scene_vert) : shader(tri_vert, sizeof tri_vert);
        VkShaderModule fs = scene ? shader(scene_frag, sizeof scene_frag) : shader(tri_frag, sizeof tri_frag);
        VkPipelineShaderStageCreateInfo stages[2] = {
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_VERTEX_BIT, vs, "main"},
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_FRAGMENT_BIT, fs, "main"},
        };
        VkPipelineVertexInputStateCreateInfo vi = {VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
        VkPipelineInputAssemblyStateCreateInfo ia = {VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, 0, 0,
                                                     VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
        VkPipelineViewportStateCreateInfo vp = {VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, 0, 1, 0};
        VkPipelineRasterizationStateCreateInfo rs = {VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO};
        rs.polygonMode = VK_POLYGON_MODE_FILL;
        rs.cullMode = VK_CULL_MODE_NONE;
        rs.lineWidth = 1.0f;
        VkPipelineMultisampleStateCreateInfo ms_ = {VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO};
        ms_.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
        VkPipelineColorBlendAttachmentState cba = {0};
        cba.colorWriteMask = 0xf;
        VkPipelineColorBlendStateCreateInfo cb = {VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO};
        cb.attachmentCount = 1;
        cb.pAttachments = &cba;
        VkDynamicState dyn[2] = {VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR};
        VkPipelineDynamicStateCreateInfo ds = {VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO, 0, 0, 2, dyn};
        VkGraphicsPipelineCreateInfo pci = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO};
        pci.stageCount = 2;
        pci.pStages = stages;
        pci.pVertexInputState = &vi;
        pci.pInputAssemblyState = &ia;
        pci.pViewportState = &vp;
        pci.pRasterizationState = &rs;
        pci.pMultisampleState = &ms_;
        pci.pColorBlendState = &cb;
        pci.pDynamicState = &ds;
        pci.layout = layout;
        pci.renderPass = pass;
        r = vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &pci, 0, &pipeline);
        check("shader modules and a graphics pipeline", r == VK_SUCCESS && vs && fs);
        vkDestroyShaderModule(dev, vs, 0);
        vkDestroyShaderModule(dev, fs, 0);
    }
    for (uint32_t i = 0; i < nimages; i++) {
        VkImageViewCreateInfo vci = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, 0, 0, images[i], VK_IMAGE_VIEW_TYPE_2D, format};
        vci.subresourceRange = (VkImageSubresourceRange){VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        vkCreateImageView(dev, &vci, 0, &views[i]);
        VkFramebufferCreateInfo fci = {VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, 0, 0, pass, 1, &views[i], extent.width, extent.height, 1};
        vkCreateFramebuffer(dev, &fci, 0, &fbs[i]);
    }
    return 1;
}

static int make_sync(void) {
    VkCommandPoolCreateInfo pci = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0, VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, qfamily};
    vkCreateCommandPool(dev, &pci, 0, &pool);
    VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    vkAllocateCommandBuffers(dev, &ai, &cmd);
    VkSemaphoreCreateInfo sci = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    vkCreateSemaphore(dev, &sci, 0, &acquired);
    vkCreateSemaphore(dev, &sci, 0, &rendered);
    VkFenceCreateInfo fci = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, 0, VK_FENCE_CREATE_SIGNALED_BIT};
    return vkCreateFence(dev, &fci, 0, &done) == VK_SUCCESS;
}

/* A host-visible buffer the selftest copies the first frame into. */
static void make_readback(void) {
    VkBufferCreateInfo bci = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, 0, 0, (VkDeviceSize)extent.width * extent.height * 4,
                              VK_BUFFER_USAGE_TRANSFER_DST_BIT, VK_SHARING_MODE_EXCLUSIVE};
    vkCreateBuffer(dev, &bci, 0, &readback);
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(dev, readback, &req);
    int type = memory_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VkMemoryAllocateInfo mai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, req.size, (uint32_t)type};
    vkAllocateMemory(dev, &mai, 0, &readback_mem);
    vkBindBufferMemory(dev, readback, readback_mem, 0);
}

static void draw(void) {
    if (!swapchain || closing)
        return;
    unsigned w = 0, h = 0;
    RECTL rc;
    WinQueryWindowRect(client_hwnd, &rc);
    w = rc.xRight;
    h = rc.yTop;
    if (w && h && (w != extent.width || h != extent.height)) {
        destroy_swapchain();
        if (!make_swapchain())
            return;
    }
    vkWaitForFences(dev, 1, &done, VK_TRUE, UINT64_MAX);
    uint32_t idx = 0;
    VkResult r = vkAcquireNextImageKHR(dev, swapchain, UINT64_MAX, acquired, VK_NULL_HANDLE, &idx);
    if (frames == 0)
        check("vkAcquireNextImageKHR", r == VK_SUCCESS);
    if (r != VK_SUCCESS && r != VK_SUBOPTIMAL_KHR)
        return;
    vkResetFences(dev, 1, &done);

    int verify = selftest && frames == 0;
    if (verify)
        make_readback();
    vkResetCommandBuffer(cmd, 0);
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    vkBeginCommandBuffer(cmd, &bi);
    VkClearValue clear = {{{0.05f, 0.08f, 0.2f, 1.0f}}};
    VkRenderPassBeginInfo rbi = {VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, 0, pass, fbs[idx], {{0, 0}, extent}, 1, &clear};
    vkCmdBeginRenderPass(cmd, &rbi, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
    VkViewport vp = {0, 0, (float)extent.width, (float)extent.height, 0, 1};
    VkRect2D sc = {{0, 0}, extent};
    vkCmdSetViewport(cmd, 0, 1, &vp);
    vkCmdSetScissor(cmd, 0, 1, &sc);
    float push[2] = {verify || still ? 0.0f : (ms() - t0) / 1000.0f, (float)extent.width / extent.height};
    vkCmdPushConstants(cmd, layout, VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof push, push);
    vkCmdDraw(cmd, 3, 1, 0, 0);
    vkCmdEndRenderPass(cmd);
    if (verify) {
        VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT,
                                  VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                                  VK_QUEUE_FAMILY_IGNORED, VK_QUEUE_FAMILY_IGNORED, images[idx], {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, 0, 0, 0, 1, &b);
        VkBufferImageCopy copy = {0, 0, 0, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, 0, 0}, {extent.width, extent.height, 1}};
        vkCmdCopyImageToBuffer(cmd, images[idx], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, readback, 1, &copy);
        b.srcAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
        b.dstAccessMask = 0;
        b.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
        b.newLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, 0, 0, 0, 0, 0, 1, &b);
    }
    vkEndCommandBuffer(cmd);
    VkPipelineStageFlags wait = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
    VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, 0, 1, &acquired, &wait, 1, &cmd, 1, &rendered};
    r = vkQueueSubmit(queue, 1, &si, done);
    if (verify) {
        check("vkQueueSubmit", r == VK_SUCCESS);
        vkWaitForFences(dev, 1, &done, VK_TRUE, UINT64_MAX);
        unsigned char *px = 0;
        vkMapMemory(dev, readback_mem, 0, VK_WHOLE_SIZE, 0, (void **)&px);
        if (px) {
            /* B8G8R8A8: the middle is the triangle (its colours mix there),
             * the top left corner the clear colour. */
            unsigned char *mid = px + ((size_t)(extent.height / 2) * extent.width + extent.width / 2) * 4;
            unsigned char *corner = px;
            printf("middle pixel BGRA %u %u %u, corner %u %u %u\n", mid[0], mid[1], mid[2], corner[0], corner[1], corner[2]);
            check("the triangle is drawn", mid[0] + mid[1] + mid[2] > 200);
            check("the clear colour is around it", corner[2] < 30 && corner[1] < 40 && corner[0] > 30 && corner[0] < 80);
            vkUnmapMemory(dev, readback_mem);
        } else {
            check("vkMapMemory", 0);
        }
    }
    VkPresentInfoKHR pi = {VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, 0, 1, &rendered, 1, &swapchain, &idx};
    r = vkQueuePresentKHR(queue, &pi);
    if (verify)
        check("vkQueuePresentKHR", r == VK_SUCCESS || r == VK_SUBOPTIMAL_KHR);
    frames++;
    fps_frames++;
    ULONG now = ms();
    if (now - fps_t >= 1000) {
        char title[64];
        snprintf(title, sizeof title, "Vulkan on rs2 - %lu fps", (unsigned long)(fps_frames * 1000 / (now - fps_t)));
        WinSetWindowText(frame_hwnd, title);
        fps_t = now;
        fps_frames = 0;
    }
}

/* The presented picture as PM sees it: the triangle in the middle of the
 * window, the clear colour in its top left corner, and a window over that
 * corner left alone by later presents. */
static int pel_is_clear(LONG p) {
    int r = (p >> 16) & 255, g = (p >> 8) & 255, b = p & 255;
    return r < 30 && g < 40 && b > 30 && b < 80;
}

static void check_present(void) {
    still = 1;
    draw();
    vkQueueWaitIdle(queue);
    RECTL r;
    WinQueryWindowRect(client_hwnd, &r);
    POINTL mid = {r.xRight / 2, r.yTop / 2}, corner = {1, r.yTop - 2};
    HPS hps = WinGetPS(client_hwnd);
    GpiCreateLogColorTable(hps, 0, LCOLF_RGB, 0, 0, NULL);
    LONG m = GpiQueryPel(hps, &mid), c = GpiQueryPel(hps, &corner);
    WinReleasePS(hps);
    printf("window pels: middle %06lx, top left %06lx\n", (unsigned long)m, (unsigned long)c);
    check("the presented triangle is in the window", ((m >> 16) & 255) + ((m >> 8) & 255) + (m & 255) > 200 && !pel_is_clear(m));
    check("the clear colour is around it in the window", pel_is_clear(c));

    POINTL org = {0, r.yTop};
    WinMapWindowPoints(client_hwnd, HWND_DESKTOP, &org, 1);
    ULONG fl = FCF_BORDER;
    HWND over_client = NULLHANDLE;
    HWND over = WinCreateStdWindow(HWND_DESKTOP, 0, &fl, NULL, "", 0, NULLHANDLE, 0, &over_client);
    WinSetWindowPos(over, HWND_TOP, org.x + 4, org.y - 44, 40, 40, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ZORDER);
    WinUpdateWindow(over);
    POINTL under = {20, r.yTop - 20}, beside = {80, r.yTop - 4};
    hps = WinGetPS(client_hwnd);
    GpiCreateLogColorTable(hps, 0, LCOLF_RGB, 0, 0, NULL);
    LONG before = GpiQueryPel(hps, &under);
    WinReleasePS(hps);
    draw();
    vkQueueWaitIdle(queue);
    hps = WinGetPS(client_hwnd);
    GpiCreateLogColorTable(hps, 0, LCOLF_RGB, 0, 0, NULL);
    LONG covered = GpiQueryPel(hps, &under), next = GpiQueryPel(hps, &beside);
    WinReleasePS(hps);
    WinDestroyWindow(over);
    printf("window pels with a window over a corner: under it %06lx (was %06lx), beside it %06lx\n",
           (unsigned long)covered, (unsigned long)before, (unsigned long)next);
    check("a present leaves a window over the Vulkan window alone", over && covered == before && !pel_is_clear(covered) && pel_is_clear(next));
}

static MRESULT EXPENTRY client_proc(HWND hwnd, ULONG msg, MPARAM mp1, MPARAM mp2) {
    switch (msg) {
    case WM_PAINT: {
        HPS hps = WinBeginPaint(hwnd, NULLHANDLE, NULL);
        WinEndPaint(hps);
        draw();
        return 0;
    }
    case WM_TIMER:
        draw();
        if (scene && frames == 100) {
            ULONG b0 = ms();
            for (int i = 0; i < 100; i++)
                draw();
            vkQueueWaitIdle(queue);
            printf("vkdemo64: 100 frames of the scene, %u x %u, in %lu ms\n", extent.width, extent.height, (unsigned long)(ms() - b0));
            fflush(stdout);
            scene_end = ms() + 12000;
        }
        if (scene_end && scene_closes && ms() > scene_end && !closing) {
            closing = 1;
            WinPostMsg(hwnd, WM_CLOSE, MPVOID, MPVOID);
        }
        if (selftest && frames >= 10 && !closing) {
            printf("%d frames in %lu ms\n", frames, (unsigned long)(ms() - t0));
            if (!full)
                check_present();
            ULONG b0 = ms();
            for (int i = 0; i < 100; i++)
                draw();
            vkQueueWaitIdle(queue);
            printf("100 presents in %lu ms\n", (unsigned long)(ms() - b0));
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
    for (int i = 1; i < argc; i++)
        selftest |= argv[i][0] == '/' && (argv[i][1] == 's' || argv[i][1] == 'S'),
        full |= argv[i][0] == '/' && (argv[i][1] == 'f' || argv[i][1] == 'F'),
        scene |= !strcmp(argv[i], "/SCENE");
    scene_closes = scene && selftest;
    selftest &= !scene;
    HAB hab = WinInitialize(0);
    HMQ hmq = WinCreateMsgQueue(hab, 0);
    check("WinInitialize, WinCreateMsgQueue", hab && hmq);
    WinRegisterClass(hab, "VkDemo64", client_proc, CS_SIZEREDRAW, 0);
    ULONG fl = full ? FCF_TASKLIST : FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST;
    frame_hwnd = WinCreateStdWindow(HWND_DESKTOP, 0, &fl, "VkDemo64", "Vulkan on rs2", 0, NULLHANDLE, 1, &client_hwnd);
    check("WinCreateStdWindow", frame_hwnd && client_hwnd);
    if (full)
        WinSetWindowPos(frame_hwnd, HWND_TOP, 0, 0, WinQuerySysValue(HWND_DESKTOP, SV_CXSCREEN),
                        WinQuerySysValue(HWND_DESKTOP, SV_CYSCREEN), SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ACTIVATE);
    else if (scene) {
        LONG cx = WinQuerySysValue(HWND_DESKTOP, SV_CXSCREEN), cy = WinQuerySysValue(HWND_DESKTOP, SV_CYSCREEN);
        WinSetWindowPos(frame_hwnd, HWND_TOP, cx / 20, cy / 20, cx * 9 / 10, cy * 9 / 10, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ACTIVATE);
    } else
        WinSetWindowPos(frame_hwnd, HWND_TOP, 520, 60, 420, 360, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ACTIVATE);
    t0 = fps_t = ms();
    int ok = vk_init() && make_swapchain() && make_sync();
    if (ok)
        WinStartTimer(hab, client_hwnd, 1, 15);
    else if (selftest)
        WinPostMsg(client_hwnd, WM_CLOSE, MPVOID, MPVOID);
    QMSG q;
    while (WinGetMsg(hab, &q, NULLHANDLE, 0, 0))
        WinDispatchMsg(hab, &q);
    if (dev) {
        vkDeviceWaitIdle(dev);
        if (readback)
            vkDestroyBuffer(dev, readback, 0), vkFreeMemory(dev, readback_mem, 0);
        if (swapchain)
            destroy_swapchain();
        vkDestroyFence(dev, done, 0);
        vkDestroySemaphore(dev, acquired, 0);
        vkDestroySemaphore(dev, rendered, 0);
        vkDestroyCommandPool(dev, pool, 0);
        vkDestroyPipeline(dev, pipeline, 0);
        vkDestroyPipelineLayout(dev, layout, 0);
        vkDestroyRenderPass(dev, pass, 0);
        vkDestroyDevice(dev, 0);
    }
    if (inst) {
        if (surface)
            vkDestroySurfaceKHR(inst, surface, 0);
        vkDestroyInstance(inst, 0);
    }
    WinDestroyWindow(frame_hwnd);
    WinDestroyMsgQueue(hmq);
    WinTerminate(hab);
    if (selftest)
        printf("vkdemo64 selftest done: %d failure(s)\n", failures);
    if (selftest && !getenv("RS2_VK_CPU_IMAGES") && !getenv("RS2_VK_NO_DIRECT") && !getenv("RS2_VK_NO_FLIP")) {
        static const char *vars[] = {"RS2_VK_CPU_IMAGES", "RS2_VK_NO_DIRECT", "RS2_VK_NO_FLIP"};
        for (int i = 0; i < 2 + full; i++) {
            printf("vkdemo64: again with %s=1\n", vars[i]);
            setenv(vars[i], "1", 1);
            char *args[] = {argv[0], "/SELFTEST", full ? "/FULL" : NULL, NULL};
            pid_t pid;
            int st = 0;
            if (posix_spawn(&pid, argv[0], NULL, NULL, args, environ) == 0 && waitpid(pid, &st, 0) == pid)
                printf("vkdemo64: %s=1: exit code %d\n", vars[i], WEXITSTATUS(st));
            else
                printf("vkdemo64: %s=1: could not run %s\n", vars[i], argv[0]);
            unsetenv(vars[i]);
            failures += WEXITSTATUS(st) != 0;
        }
        printf("vkdemo64 selftest with the other paths: %d failure(s)\n", failures);
    }
    return failures != 0;
}
