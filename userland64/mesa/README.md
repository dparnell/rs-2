# Mesa for rs2

See docs/GPU.md. OpenGL and OpenGL ES through EGL (`C:\RS2\DLL64\EGL.DLL`)
and Vulkan (`C:\RS2\DLL64\VULKAN.DLL`, lavapipe), rendered by llvmpipe
(shaders compiled to x86-64 by LLVM's MCJIT; softpipe is in EGL.DLL too,
`GALLIUM_DRIVER=softpipe`).

- `build.sh`: fetches Mesa (https://archive.mesa3d.org, release 26.3.1,
  SHA-256 in the script) into `work/mesa`, applies `rs2.patch`,
  cross-builds it with Meson, and leaves `EGL.DLL`, `VULKAN.DLL` and the
  Khronos headers in `target/mesa64`. `cargo xtask build` puts them and
  GLDEMO64.EXE and VKDEMO64.EXE on the boot volume when they are there.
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

LLVM: build.sh has userland64/llvm/build.sh build the libraries it needs
into `work/mesa/llvm` (MESA_LLVM_DIR) and hands them to Meson as the `llvm`
subproject Mesa falls back to without llvm-config. Host tools besides
bison: `glslangValidator` (`brew install glslang`).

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
