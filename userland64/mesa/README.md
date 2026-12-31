# Mesa for rs2

See docs/GPU.md. OpenGL and OpenGL ES through EGL (`C:\RS2\DLL64\EGL.DLL`)
and Vulkan (`C:\RS2\DLL64\VULKAN.DLL`, lavapipe), rendered by llvmpipe
(shaders compiled to x86-64 by LLVM's MCJIT; softpipe is in EGL.DLL too,
`GALLIUM_DRIVER=softpipe`).

- `build.sh`: fetches Mesa (https://archive.mesa3d.org, release 26.3.1,
  SHA-256 in the script) into `work/mesa`, applies `rs2.patch`,
  cross-builds it with Meson, and leaves `EGL.DLL`, `VULKAN.DLL`,
  `VNVK.DLL`, `ANVVK.DLL`, `NVKVK.DLL` and the Khronos headers in `target/mesa64`.
  `cargo xtask build` puts them and GLDEMO64.EXE, VKDEMO64.EXE and
  GPUT64.EXE (both APIs without a window) on the boot volume when they
  are there.
- `rs2cc`: Meson's C and C++ compiler: clang with cc64's flags for
  compiling, cc64 for linking (GNU-style options turned into cc64's).
- `rs2.patch`: rs2's changes to Mesa (MIT licence, as Mesa's own files):
  - the `rs2` platform in Meson (`-Dplatforms=rs2`), `DETECT_OS_RS2`
  - `src/egl/drivers/rs2/egl_rs2.c`: the EGL driver, a C version of
    Haiku's on the same "hgl" frontend; window surfaces are PM windows
    (EGLNativeWindowType is the HWND); contexts get the API and version
    asked for (OpenGL compatibility or core, OpenGL ES 2/3)
  - `src/gallium/winsys/sw/rs2`: the software winsys: frames are memory,
    shown in the window with GpiDrawBits on eglSwapBuffers
  - `src/egl/drivers/rs2/rs2_gl_public.c`: EGL.DLL exports the GL 4.6 and
    GLES 3.2 entry points itself (rs2 has no libGL or libGLESv2);
    extensions through eglGetProcAddress
  - `src/gallium/targets/lavapipe/vk_rs2_trampolines_gen.py`: VULKAN.DLL
    exports every vk* command (no loader on rs2)
  - `VK_RS2_pm_surface`: in `src/vulkan/registry/vk.xml`,
    `include/vulkan/vulkan_rs2.h`, `vk_icd.h` (VkIcdSurfaceRs2) and
    `src/vulkan/wsi/wsi_common_rs2.c` (+ `_pm.c`): Vulkan surfaces on PM
    windows; lavapipe offers it
  - small fixes: system memory (`os_misc.c`), drm.h's `<sys/ioctl.h>`,
    NO_REGEX, softpipe's lazy texture caches, weak pthread declarations
  - the Intel Gen9 GPU (docs/GPU.md, stage 5): iris in EGL.DLL and anv as
    ANVVK.DLL, on the kernel's i915-shaped interface (RS2API 710-712):
    - `src/rs2drm`: the part of libdrm they use (`xf86drm.h`), built as
      `dep_libdrm` when iris or anv is on: `drmIoctl` decodes Linux's DRM
      request numbers, passes i915's to Rs2GpuIoctl and turns sync
      object requests into rs2's (0x90-0x95; absolute timeouts made
      relative, transfers waited for on the CPU); one PCI device,
      `/dev/dri/renderD128`, when Rs2GpuOpen gives an Intel handle;
      `rs2drmOpen`/`rs2drmDup`/`rs2drmClose` count references to a handle
      (it cannot be dup'd like a file); PRIME and sync files fail
    - `intel_ioctl` calls `drmIoctl`; buffer maps are the address
      MMAP_OFFSET returns (the kernel maps each buffer once and unmaps it
      on GEM_CLOSE), never munmap'd
    - `src/gallium/winsys/iris/rs2`: the screen on its own handle, frames
      shown by mapping them and drawing them in the window (as svga's
      fallback); EGL tries iris first (`RS2_NO_IRIS=1` skips it)
    - anv: its state table is one 1 GB mapping (pages are only taken when
      touched) instead of a memfd mapped again as it grows; placed maps
      (VK_EXT_map_memory_placed) are off; the dma-buf sync file check is
      skipped; `VK_RS2_pm_surface` through the common WSI's CPU images;
      VULKAN.DLL loads ANVVK.DLL when Rs2GpuOpen gives an Intel handle
      (`RS2_VULKAN=intel`, `venus` or `lavapipe` to choose)
    - `futex_wait`/`futex_wake` for rs2 (anv's pools use them): waiters
      sleep on hashed condition variables; `vk_image.drm_format_mod` on
      rs2
  - NVIDIA GPUs (docs/NVIDIA.md): NVK as NVKVK.DLL, on the kernel's
    nouveau-shaped interface behind the same `src/rs2drm` (handles from
    0x60000000 are nouveau's; VULKAN.DLL loads NVKVK.DLL for them,
    `RS2_VULKAN=nvidia` to insist). Its compiler (NAK) and image layouts
    (NIL) are Rust: `rs2rustc` is Meson's rustc (rustup's std for x86-64
    Linux, static libraries only, linked by cc64), `src/rs2rust` the few C
    library functions that std wants and LIBC64.DLL lacks, and build.sh
    installs bindgen and cbindgen into `work/mesa/tools`. Presents import
    PM's back buffer as anv's do, and flip to scan-out memory. OpenGL on
    them is Zink in EGL.DLL, through VULKAN.DLL or NVKVK.DLL
    (`RS2_ZINK=1`: on any Vulkan driver; `RS2_NO_ZINK=1`: never)

LLVM: build.sh has userland64/llvm/build.sh build the libraries it needs
into `work/mesa/llvm` (MESA_LLVM_DIR) and hands them to Meson as the `llvm`
subproject Mesa falls back to without llvm-config. Host tools besides
bison: `glslangValidator` (`brew install glslang`), and for iris and anv's
OpenCL kernels `mesa_clc` and `vtn_bindgen2`, which build.sh builds for the
build machine into `work/mesa/host-build` from Homebrew's LLVM (`brew
install llvm spirv-llvm-translator libclc pkgconf`; HOST_LLVM_DIR for
another LLVM with clang, such as Ubuntu 24.04's `/usr/lib/llvm-19`:
`.github/workflows/build-iso.yml` has the packages).

Mesa's AGENTS.md asks AI agents not to write code comments in Mesa and to
label AI-written commits; rs2.patch has no comments beyond licence headers
(this README and docs/GPU.md explain it), and commits that change it carry
`Generated-by: LLM`. Nothing here is offered to Mesa upstream.

Working on Mesa: edit the tree in `work/mesa/mesa-26.3.1` (a git
repository: its first commit is the release), run `build.sh` to build,
and `build.sh --save` to write the changes back to `rs2.patch` before
committing. build.sh refuses to unpack over edits not saved.

Programs: `cc64 -o PROG.EXE --pm -I target/mesa64/include prog.c
target/mesa64/EGL.DLL` (userland64/c/samples/gldemo64.c), or
`target/mesa64/VULKAN.DLL` with `#define VK_USE_PLATFORM_RS2` before
`<vulkan/vulkan.h>` (userland64/c/samples/vkdemo64).
