# Hardware-accelerated 3D: OpenGL, Vulkan and WebGPU

Status: phase 1 under way; phase 2 (virtio-gpu 3D): the kernel half, and EGL.DLL draws on virgl. OpenGL, OpenGL ES (EGL), Vulkan and WebGPU
(wgpu for Rust programs, WEBGPU.DLL's webgpu.h for C) run in PM windows on Mesa's llvmpipe and
lavapipe (see "Phase 1 so far"); the rest is plan. This
records what rs2 needs for 3D graphics, which pieces come from existing
projects, and the order to build them in.

## Where rs2 is today

Both display drivers show 2D only:

- virtio-gpu (the module `VIOGPU.KMD`, `modules/viogpu`; built into the
  kernel until December 2026) makes one 2D resource
  backed by guest RAM and copies the damaged rectangles to the host with
  TRANSFER_TO_HOST_2D and RESOURCE_FLUSH on the timer tick.
  It also has virgl 3D for programs (contexts, 3D resources, fenced
  submissions; "Phase 2 so far"), which EGL.DLL's virgl driver uses.
- VMware SVGA II (the module `SVGA.KMD`, `modules/svga`) sends UPDATE
  commands through its FIFO.

PM draws everything with the CPU into a back buffer in RAM
(`kernel/src/display.rs`), which is copied to the framebuffer when PMWIN
lets go of its lock. There is no OpenGL, no DIVE of rs2's own and no
DirectX (README, Win32 status).

## The layers

```
 OS/2 programs        Win32 programs       64-bit programs, WebRS2
 PGL + OPENGL.DLL     OPENGL32 + WGL       EGL, Vulkan, WEBGPU.DLL (wgpu)
          \                 |                  /
           ----- Mesa: GL and Vulkan drivers, WSI for PM windows -----
                            |
           GPU services in the kernel: buffers, submission, fences
                            |
      virtio-gpu 3D (QEMU)       |     native GPUs (Intel Gen9 first)
```

### 1. GPU services in the kernel

A small counterpart to Linux's DRM, as a set of RS2API calls (or a
`\DEV\GPU$` device with DosDevIOCtl), shaped after what Mesa's back ends
("winsys") call:

- create, free and map buffer objects (into the calling process, 64-bit
  arena included; [API64.md](API64.md))
- create a GPU context and submit a command stream to it
- fences: a sequence number per context, signalled from the device's
  interrupt (MSI-X, as the virtio queues already use), waited on with a
  timeout; exported as an event semaphore so PM programs can wait on
  them in their message loops
- present: hand a finished buffer to whoever shows it (see "Getting frames
  into PM windows")
- resources freed when the process ends, like the display mapping is
  today

The driver-specific part sits under this: virtio-gpu 3D first, native
GPUs later.

### 2. Mesa

Writing GL and Vulkan drivers ourselves is not realistic; Mesa has them
all. It is C and C++ and needs pthreads, `mmap`, futexes, `dlopen`-like
loading and a few POSIX file calls, which the 64-bit C library and libc++
already provide ([LIBC64.md](LIBC64.md), [CXX64.md](CXX64.md)). It ships
as 64-bit DLLs built with cc64. Pieces used:

| Mesa driver | Gives | Runs on |
|---|---|---|
| llvmpipe | OpenGL 4.5, GLES 3.2 | the CPU (needs LLVM) |
| softpipe | OpenGL 3.3 | the CPU, no LLVM |
| lavapipe | Vulkan 1.3 | the CPU (needs LLVM) |
| virgl | OpenGL 4.x | virtio-gpu 3D (virglrenderer on the host) |
| venus | Vulkan 1.3 | virtio-gpu 3D (host Vulkan) |
| iris / anv | OpenGL 4.6 / Vulkan 1.3 | Intel Gen8 and later |
| radeonsi / radv | OpenGL / Vulkan | AMD GCN and later |

New in Mesa for rs2: a winsys per driver over the kernel services above,
and a window-system layer for PM windows (an EGL platform and a Vulkan
WSI surface extension, `VK_RS2_pm_surface`, beside Mesa's X11, Wayland and
headless ones).

LLVM is needed for llvmpipe and lavapipe. It is the same LLVM
[SELF-HOSTING.md](SELF-HOSTING.md) cross-builds for clang and rustc.

### 3. The APIs programs call

- **OS/2.** Warp 4 shipped OpenGL 1.1 with PGL, the PM binding
  (`pglChooseConfig`, `pglCreateContext`, `pglMakeCurrent`,
  `pglSwapBuffers` and friends). rs2 provides `OPENGL.DLL` with GL, GLU
  and PGL at IBM's ordinals. These programs are 32-bit and Mesa is
  64-bit: OPENGL.DLL thunks into OGL64.DLL in long mode, in the same
  process (see "PGL" under phase 1), so there is one Mesa.
- **Win32.** `OPENGL32.DLL` with WGL (`wglCreateContext`,
  `wglMakeCurrent`, `SwapBuffers`, `ChoosePixelFormat`, `wglGetProcAddress`
  for extensions) for Delphi programs and games
  ([WIN32.md](WIN32.md)). As for OS/2, a 32-bit DLL (W32GL) calls
  the 64-bit Mesa in the same process ("OPENGL32" under phase 1).
- **64-bit programs.** EGL, OpenGL and Vulkan directly, with C headers in
  `userland64/include` and Rust bindings.
- **WebGPU.** wgpu, the Rust implementation used by Firefox, on its
  Vulkan back end (lavapipe, venus, anv) or its GLES back end (Mesa GL).
  wgpu-native gives the standard `webgpu.h` C API, shipped as
  `WEBGPU.DLL`; Rust programs use the `wgpu` crate with std
  ([STD64.md](STD64.md)). New: a `raw-window-handle` kind for PM windows
  (HWND), mapped to `VK_RS2_pm_surface`. WebRS2 can offer `navigator.gpu`
  through Boa later; it needs WebRS2 as a 64-bit program
  ([BROWSER.md](BROWSER.md)).

### 4. Getting frames into PM windows

PM composes everything in its back buffer in RAM, so the first version
copies: on swap, the rendered image is read back and drawn into the
window's area of the back buffer, clipped by the window's visible region
like any other drawing, and reported as damage. This works with
overlapping windows, pop-up menus over a GL view and window moves from
the start. It costs one readback per frame (on virtio-gpu a
TRANSFER_FROM_HOST_3D; on native GPUs a copy from a linear buffer).

Later, without the copy:

- a GL window that is fully visible scans out or overlays directly
  (virtio-gpu: SET_SCANOUT on a blob resource for full-screen; native
  GPUs: overlay planes)
- PM's composition moves onto the GPU, the back buffer becoming a texture

IBM's DIVE is the OS/2 precedent for programs drawing straight to the
screen; an rs2 DIVE.DLL would use the same path.

## Phases

### Phase 1: everything above the kernel, rendered by the CPU

#### Phase 1 so far

- **EGL.DLL** (`C:\RS2\DLL64`): Mesa 26.3.1 cross-built for rs2
  (userland64/mesa: `build.sh`, `rs2.patch`, README), rendering with
  **llvmpipe**: LLVM 21's MCJIT compiles shaders to x86-64 inside rs2
  (softpipe is there too: `GALLIUM_DRIVER=softpipe`). One DLL holds EGL
  1.4 and the GL 4.6 / GLES 3.2 entry points (extensions through
  eglGetProcAddress). Contexts: OpenGL ES 2 to 3.1, desktop OpenGL 4.6
  compatibility (and core when asked for). A texture of one context can be
  another's through an EGLImage (EGL_KHR_image_base,
  EGL_KHR_gl_texture_2D_image): WEB64's WebGL.
- **Shader cache**: EGL.DLL keeps compiled shaders in
  `OS2\SYSTEM\GLCACHE` on the boot drive (Mesa's database format, 8.3
  names; `MESA_SHADER_CACHE_DIR` names another folder,
  `MESA_SHADER_CACHE_DISABLE=1` turns it off). It takes at most a quarter of
  the drive's free space. The browser's second start paints in 6 s in QEMU
  instead of 14.
- **VULKAN.DLL**: lavapipe, **Vulkan 1.4** on llvmpipe. There is no
  loader: the DLL exports every `vk*` command itself (trampolines
  generated from vk.xml that look each one up once through lavapipe's
  vkGetInstanceProcAddr). Programs link against it.
- **VK_RS2_pm_surface**, a Vulkan instance extension of rs2's own (number
  999 in Mesa's copy of vk.xml, `<vulkan/vulkan_rs2.h>`, platform macro
  `VK_USE_PLATFORM_RS2`): `vkCreatePMSurfaceRS2` makes a surface from a PM
  window (`VkPMSurfaceCreateInfoRS2.hwnd`). Mesa's WSI gets an rs2
  backend (after the headless one): swapchains of CPU images, B8G8R8A8
  formats, FIFO and mailbox, the window's size as the current extent;
  vkQueuePresentKHR draws the image into the window.
- **WebGPU** through **wgpu** 30 for Rust programs (64-bit std programs,
  [STD64.md](STD64.md)): wgpu's Vulkan backend on VULKAN.DLL, unchanged
  except for window surfaces. ash asks for `libvulkan.so.1`; rs2libc's
  dlopen retries such Unix names as the DLL (`VULKAN`). VULKAN.DLL answers
  the layer queries a loader would (no layers). Window surfaces:
  userland-std/vendor has raw-window-handle with an OS/2 PM handle
  (`RawWindowHandle::Os2Pm { hwnd }`) and wgpu-hal making surfaces on it
  with VK_RS2_pm_surface; `Instance::create_surface_unsafe` with those
  handles gives a normal `wgpu::Surface`.
- **WEBGPU.DLL**: `webgpu.h` for C and C++ programs: wgpu-native (on
  wgpu 29) built as a Rust cdylib with rs2libc (userland64/webgpu:
  `build.sh`, `rs2.patch`, README). A PM window surface is
  `WGPUSurfaceSourceOS2PMWindowRS2 { chain, hwnd }` in the surface
  descriptor's chain; the same wgpu-hal change as for wgpu 30
  (userland-std/vendor/wgpu-hal-rs2.py) does the rest.
- The **rs2 EGL platform** (`-Dplatforms=rs2`): an EGL driver after
  Haiku's, on the same "hgl" Gallium frontend; `EGLNativeWindowType` is
  the HWND. Window surfaces follow the window's size; pbuffers work.
- **Getting frames into PM windows**: GL's software winsys and the Vulkan
  WSI copy the finished frame into the window with GpiDrawBits (the first
  version of "copy on swap" above; PM clips it like any drawing).
- **Hoop Flyer** (OS2\APPS\HOOPFLY.EXE, userland64/c/samples/hoopfly.c),
  in the Games folder (desktop version 20): a small original 3D game with
  GLES 2. Steer a dart down a corridor through hoops with the arrow keys or
  the mouse; a missed hoop or a block hit costs one of three lives, and the
  corridor speeds up with the score. The title bar shows the score; P
  pauses, Space starts again. `/SELFTEST` flies on autopilot with a fixed
  time step and checks the drawing and the rules (208 frames: 0.5 s on
  virgl, 25 s on llvmpipe at 640x480 under QEMU's emulation):

  ```text
  cargo xtask run --headless --timeout 300 --init "OS2\APPS\HOOPFLY.EXE /SELFTEST"
  ```

- **GLDEMO64.EXE** (userland64/c/samples/gldemo64.c): a spinning, lit
  cube with GLES 2 shaders. **VKDEMO64.EXE**
  (userland64/c/samples/vkdemo64): a spinning triangle with a Vulkan
  graphics pipeline (SPIR-V from GLSL, compiled on the host with
  glslangValidator). **WGPUTEST.EXE** (userland-std/wgputest): wgpu, a
  WGSL compute shader and an offscreen render read back, then a spinning
  triangle in a PM window. **WGPUC64.EXE**
  (userland64/c/samples/wgpuc64.c): the same in C through WEBGPU.DLL.
  Frames per second in the title bars: about 15, 31, 31 and 31 under
  QEMU's x86 emulation on Apple Silicon. Their selftests
  check EGL and both kinds of GL context, the Vulkan instance, surface,
  device, swapchain and pipeline, or wgpu's adapter, device, compute,
  rendering and surface, and read rendered pixels back:

  ```text
  userland64/mesa/build.sh
  cargo xtask run --headless --timeout 240 --init "RS2\GLDEMO64.EXE /SELFTEST"
  cargo xtask run --headless --timeout 240 --init "RS2\VKDEMO64.EXE /SELFTEST"
  cargo xtask run --headless --timeout 300 --init "RS2\WGPUTEST.EXE /SELFTEST"
  userland64/webgpu/build.sh
  cargo xtask run --headless --timeout 300 --init "RS2\WGPUC64.EXE /SELFTEST"
  ```

  (`WGPUTEST /V` prints everything wgpu logs.)

- **PGL: OS/2's OpenGL for 32-bit programs.** `OPENGL.DLL`
  (`C:\OS2\DLL`, userland/opengl) has OS/2 Warp 4's 369 entry points at
  IBM's ordinals (userland/opengl/ordinals.txt): PGL 1-19, GL 1.1 20-325,
  GLU 326-369. Each is a stub that puts the ordinal in EAX for a far
  call through a pointer to `ogl_entry32` in **OGL64.DLL**
  (`C:\RS2\DLL64`, userland64/opengl), which the first call loads into
  the program with `Rs2LoadModule64` (RS2API 700). ogl_entry32 runs in
  long mode on the program's stack, moves to a 64-bit stack of the
  thread's own (8 MB, growing; Mesa and LLVM need more than 32-bit
  programs' stacks have), reads the `_System` arguments and calls:
  - GL: Mesa's entry points in EGL.DLL. The 369 argument conversions are
    generated (tools/scripts/gen_opengl.py, from Mesa's gl.xml and
    glu.h): doubles are two dwords, pointers are zero-extended (64-bit
    code in a 32-bit program gets memory below 4 GB, so what GL returns
    fits too).
  - GLU: Mesa's GLU 9.0.3, built into OGL64 (build.sh fetches it).
    Callbacks (tessellator, quadric and NURBS errors) are the program's
    32-bit functions: GLU gets 64-bit trampolines that call them in
    compatibility mode, and they may call GL again.
  - PGL, on EGL (pgl.c). Visuals are EGL's configs, single- and
    double-buffered, saying they have depth and stencil, depth alone or
    neither (IBM's LIBTK looks for exactly what it asked for). A
    single-buffered window keeps its buffer between presents
    (`EGL_SWAP_BEHAVIOR` = preserved, added to rs2's EGL driver) and is
    shown at glFlush and glFinish. The current context is the process's,
    as IBM's LIBTK expects (it makes it current on one thread and draws
    on another): each GL call makes it current on the calling thread
    first, taking it from the thread that had it (EGL.DLL allows that
    when `RS2_EGL_MIGRATE_CONTEXTS` is set; OGL64 sets it).
  Color index visuals (8 bits of index, single- and double-buffered,
  after the RGBA ones) are OGL64's own, since Mesa draws only RGBA
  (userland64/opengl/ci.c). A color index context is an RGB one whose
  red channel holds the index, and its window has a palette in EGL.DLL
  (`eglRs2SetWindowPaletteRS2`, added to rs2's present), which maps red
  to the palette's color when the window is shown. The calls that differ
  in index mode go to ci.c first, in OGL64's dispatcher, and only while
  a color index context exists:
  - glIndex* set the color to (i/255, 0, 0); glColor* do nothing.
  - glClearIndex is the clear color, and glIndexMask masks red.
  - Antialiased primitives write index | 15, blended by their coverage
    over what is there, so the low 4 bits ramp up from the first entry.
  - GL_COLOR_INDEXES lighting is emission a, diffuse d − a and
    specular s − a.
  - A fragment program limits the lit index to s and does index fog:
    index + (1 − f) × fog index. Mesa gives it the signed eye z as the
    fog coordinate.
  - GL_INDEX_LOGIC_OP is the color logic op on red.
  - Color index pixels go through an I_TO_R map of i/255.
  - glReadPixels(GL_COLOR_INDEX) reads red.
  - glGet* answers index mode's state.

  The palette comes from `pglSelectColorIndexPalette`: IBM's LIBTK
  selects a GPI palette and changes it with GpiSetPaletteEntries, so it
  is read again at each present. Without a selected palette, a default
  one is used: black, red, green, yellow, blue, magenta, cyan, white,
  then a grey ramp.
  Not there: stereo, overlays, auxiliary buffers; accumulation buffers
  are accepted but not there (Gallium has none), so glAccum does
  nothing; `pglCopyContext` returns FALSE. OPENGL.DLL does four PGL
  calls itself, with GPI (userland/opengl/src/font.rs): `pglUseFont`
  makes the FATTRS's font in a memory PS, draws each glyph white on
  black into a 24-bit bitmap and makes its lit pixels a `glBitmap`
  display list (the glyph's width wide, the font's height high, the
  baseline at the raster position, advancing by the width), keeping the
  font under its id for `pglUsePMBitmapFont` (0 or an unknown id: the
  default font); `pglGrabFrontBitmap` reads the current window's front
  buffer into a bitmap in a memory PS (IBM's LIBTK puts it on the
  clipboard), and `pglReleaseFrontBitmap` ends that PS, not the bitmap.
  **PGLTEST.EXE** (userland/pgltest) checks PGL, GL, GLU and their
  callbacks, another thread drawing, single-buffered windows, fonts and
  the front bitmap, and a color index window: its palette, fog and
  lighting ramps, and what it shows (46 checks). IBM's OS/2 Toolkit
  samples (os2tk45/samples/opengl, 71 programs, with IBM's LIBAUX, LIBTK
  and GLUT DLLs as local test files) all start and draw, including the
  four in color index mode (ANTIINDX, ANTIPIDX, FOGINDEX, MAPLIGHT).
  GLUT's TEST7 stops at "FAIL: time1 expected 1" as it would on
  OS/2: IBM's GLUT.DLL calls timer callbacks with the value in EAX only
  (`mov eax,[t+0xc]; call [t+8]`, _Optlink) while glut.h declares them
  APIENTRY and TEST7 reads its argument from the stack, where it finds
  GLUT's event flags:

  ```text
  userland64/opengl/build.sh
  cargo xtask run --headless --timeout 150 --init "RS2\PGLTEST.EXE /SELFTEST"
  ```

- **OPENGL32 for 64-bit Win32 programs** ([WIN64.md](WIN64.md)). The
  64-bit W32GL.DLL (userland-win64/w32gl, `C:\RS2\DLL64`) has the same
  entry points as the 32-bit one below, each a jump through a table in
  OGL64.DLL (`ogl_w64_start` gives it; loaded at the first call):
  - dispatch64.c, written by gen_opengl.py too, has every entry in
    Windows' x64 convention with GL's own C types, so nothing is widened,
    narrowed or left out for its size, and pointers may be above 4 GB.
  - An entry runs on a stack of 8 MB of the thread's own (`ogl_w64_run`):
    Mesa and LLVM want more than a program's usual 1 MB. Callbacks (GLU's,
    `glDebugMessageCallback`'s) go back to the program's stack
    (`ogl_callback`), may call GL again, and may leave with longjmp.
  - WGL, GLU's callbacks and the color index emulation are shared; WGLSWAP
    has a 64-bit HDC.
  - `GL64.EXE` is GL32 for x64.

- **OPENGL32: OpenGL for Win32 programs.** The loader gives `OPENGL32`
  and `GLU32` imports **W32GL.DLL** (`C:\OS2\DLL`, userland/w32gl), and
  W32KERN's LoadLibrary does the same. Its entry points are stubs into
  OGL64.DLL as OPENGL.DLL's are, stdcall: each puts its OGL64 entry
  number in EAX and calls a function that calls `ogl_entry_w32` far
  (as `ogl_entry32`, one return address further from the arguments);
  the stub then pops its arguments (`ret n`), and results come in
  EDX:EAX (GLuint64). gen_opengl.py writes them all:
  - GL: every command of desktop GL's versions and extensions in gl.xml
    (3000; OGL64 entries from 1000), GL 1.1's exported as on Windows,
    the rest found through `wglGetProcAddress` (which gives W32GL's
    export when Mesa has the command). Beyond OPENGL.DLL's conversions:
    `GLint64`s are two dwords, `GLintptr`/`GLsizeiptr` are sign-extended,
    arrays of pointers (`glShaderSource`, `glMultiDrawElements`) and of
    `GLintptr`s are widened, pointers GL stores (`glGetPointerv`,
    `glGetBufferPointerv`) narrowed, and `glDebugMessageCallback` calls
    the program's (stdcall) callback. 24 commands are left out (NV vdpau,
    a few that return floats or take pointer lists whose length GL works
    out).
  - GLU: OPENGL.DLL's and GLU 1.2/1.3's (the tessellator's polygons,
    `gluCheckExtension`, ...; OGL64 entries 430-444). CALLBACK functions
    are stdcall, which `ogl_call32` calls as it calls `_System` ones.
  - WGL, on EGL (wgl.c, entries 370-402): pixel formats are PGL's
    visuals (12: RGBA, single- and double-buffered, with depth and
    stencil, depth alone or neither), and GDI32's `ChoosePixelFormat`,
    `DescribePixelFormat`, `GetPixelFormat`, `SetPixelFormat` and
    `SwapBuffers` (W32USER opengl.rs) hand them to W32GL's `wgl*` as
    Windows' GDI32 does to OPENGL32. A window's format is kept by its
    PM window, which W32USER's `Rs2W32DcWindow` gives for a DC (OGL64
    calls it in compatibility mode). The current context is the
    thread's, as on Windows. EGL makes a surface current on one thread
    only and gives a window one surface; Windows lets threads draw in
    one window with their own contexts, so wgl.c makes a surface for
    each thread drawing in a window at once (rs2's EGL allows a second
    surface on a window when `RS2_EGL_SHARED_WINDOWS` is set; OGL64
    sets it), and a surface no thread has is taken by the next.
    WGL_ARB_create_context (+ profiles), WGL_ARB_pixel_format,
    WGL_ARB_extensions_string, WGL_EXT_swap_control and
    WGL_ARB_make_current_read are there; `wglShareLists` works for a
    context not yet made current (EGL shares when a context is made, so
    it is made again). Single-buffered windows show at glFlush, as PGL's.
  `wglUseFontBitmapsA/W` is W32GL's own (userland/w32gl/src/font.rs),
  as pglUseFont with GDI: each glyph of the DC's font drawn by
  W32USER's TextOut into a 24-bit memory bitmap, read with GetDIBits.
  `wglUseFontOutlinesA/W` is W32GL's too (outline.rs): each glyph's
  outline comes from W32USER's GetGlyphOutline (GGO_NATIVE, through a
  MAT2 that makes the em about 1024 pels so the whole-pel advance is
  precise), scaled so the em is 1.0 (TEXTMETRIC's height less its
  internal leading), curves flattened
  to within `deviation`. WGL_FONT_POLYGONS lists hold the face
  tessellated by GLU (non-zero winding) at z 0 with normal +z and, with
  `extrusion`, the back at z -extrusion and the sides with their outward
  normals; WGL_FONT_LINES lists hold each contour as a line loop. Each
  list ends with a glTranslatef by the advance, and GLYPHMETRICSFLOAT
  gets the box, origin and advance.
  Color index pixel formats (`PFD_TYPE_COLORINDEX`,
  `WGL_TYPE_COLORINDEX_ARB`) are PGL's color index visuals. Their colors
  come from the logical palette selected into the DC given to
  `SwapBuffers` (read at each swap, so `SetPaletteEntries` and
  `AnimatePalette` show at the next one). Indices past the palette's end,
  and every index while the DC has the stock palette, use a default
  palette: black, red, green, yellow, blue, magenta, cyan, white, then a
  grey ramp. W32GL gives OGL64 W32USER's `GetCurrentObject` and
  `GetPaletteEntries` for this.
  Not there: `wglCopyContext`, layer planes, drawing into
  memory DCs (`PFD_DRAW_TO_BITMAP`), pbuffers. **GL32.EXE**
  (userland/win32test/gl32.c, MinGW) checks pixel formats, contexts, GL
  1.1 and GLSL drawing read back, buffer mapping, GLU's tessellator, a
  core debug context with its callback, sharing, another thread's
  context, a single-buffered window, bitmap and outline font display
  lists and a color index window in the default palette and a logical
  one (150 checks, with GDI's GetGlyphOutline, GetOutlineTextMetrics, GetKerningPairs, GetFontLanguageInfo, GetFontData, GetFontResourceInfo, AddFontResource, AddFontMemResourceEx, GetGlyphIndices, GetCharacterPlacement, GetFontUnicodeRanges and the glyph width functions); `GL32 WAIT` then spins a triangle under a caption:

  ```text
  userland64/opengl/build.sh
  cargo xtask run --headless --timeout 180 --init "RS2\GL32.EXE"
  ```

- Fixed on the way: rs2's EGL present drew llvmpipe's whole display
  target, whose size is rounded up to 64-pixel tiles, from the bottom:
  a window whose height is not a multiple of 64 showed its picture
  moved up, with black below (now cut to the window's size; presents
  from several threads take turns with the conversion buffer). The ELF64
  loader added a negative relocation delta with overflow checks (a
  64-bit DLL placed below its link address in a Win32 program).

- LIBC64 gained what Mesa and LLVM use (barriers, timed locks, memory
  streams, mkstemps, F_DUPFD, flock, syslog, `_SC_PHYS_PAGES`;
  `dlopen(NULL)`/`RTLD_DEFAULT` search the program and its DLLs; shm_open
  fails with ENOSYS; CLIBTEST checks them); cc64 passes `-Wl,` options
  and exports archive symbols (`--export-libs`); rs2cc keeps Meson's
  whole-archive links whole.
- Fixed for rs2: weak references do not pull members out of archives, so
  Mesa's weak `pthread_mutexattr_*` declarations called 0, and Vulkan's
  common entry points (only weakly referenced from dispatch tables) were
  missing until whole archives were linked whole; softpipe's texture tile
  caches are made when a texture is first bound instead of 768 × 256 KB
  per context; a NULL check after MCJIT creation.

- Memory (kernel): a 64-bit DLL's read-only segment is built straight in
  its shared pages, its tables are read from the file, and the file is
  not kept once loaded (resources are read from the loaded pages); files
  are read into one buffer, not copied after; and kernel heap blocks of
  1 MB or more get pages of their own that go back when freed (the heap
  region never shrinks, so a load's transient copies of a 54 MB DLL used
  to stay allocated for good). With 512 MB, 225 MB is free when GLDEMO64
  starts (37 MB before), and all four demos pass at the default 512 MB.

Open in phase 1:

- WebRS2's `navigator.gpu` on WEBGPU.DLL or wgpu (WebRS2 is 32-bit
  today; WebGPU needs the 64-bit build).
- memory: EGL.DLL and VULKAN.DLL each carry their own LLVM (~50 MB of
  read-only pages each, shared by the processes that use them). Sharing one
  Gallium/LLVM DLL between them would save ~45 MB when both are loaded;
  loading the read-only pages from the file on first touch would save more.
- llvmpipe sees 128-bit vectors only: no AVX (rs2 probably does not set
  CR4.OSXSAVE/XCR0), so it uses SSE.
- a faster present path than GpiDrawBits (it converts to 24 bits per pel
  and goes through PM's general bitmap code)
- the kernel: touching committed memory when RAM runs out ends in an
  access violation instead of DosAllocMem failing.

#### The plan

Mesa with llvmpipe and lavapipe (softpipe until LLVM builds), the EGL
platform and Vulkan WSI for PM, PGL/OPENGL.DLL, OPENGL32/WGL, wgpu and
WEBGPU.DLL, the copy-on-swap path in PM. No kernel work: the drivers
render into ordinary memory.

Done when: a 64-bit PM program draws a spinning cube with OpenGL, one
with Vulkan, and one with wgpu, in overlapping windows; a wgpu compute
shader returns the right result; an OS/2 or Win32 GL sample runs.

This gives working OpenGL and WebGPU on every machine and stays as the
fallback when there is no GPU driver.

### Phase 2: virtio-gpu 3D

#### Phase 2 so far

- **Host.** Homebrew's QEMU (11.1) has no virglrenderer, no
  `virtio-gpu-gl-pci` and no GL-capable display. UTM.app ships QEMU
  (10.0.2) as a framework built with virglrenderer on ANGLE (Metal):
  `tools/qemu-utm/qemu-utm.sh` builds a small launcher that loads it and
  calls its `qemu_init`/`qemu_main_loop`, with UTM's firmware directory
  and `ANGLE_DEFAULT_PLATFORM=metal`. The GL display that works headless
  is a spice server, `-display none -spice unix=on,addr=SOCK,gl=on`
  (`egl-headless` finds no desktop-GL config in ANGLE). `cargo xtask run
  --virtio-gpu-gl` adds `virtio-gpu-gl-pci` and that spice server
  (work/qemu-spice.sock) and uses UTM's QEMU on macOS; `RS2_QEMU` names
  another binary (on Linux the distribution's QEMU with `-display
  sdl,gl=on` would do). UTM's device has `venus=off`, `blob=off` by default.
- **Driver** (`modules/viogpu`, `VIOGPU.KMD` since 10 December 2026,
  on the DDK's display class and its 3D class, docs/MODULES.md "3D
  acceleration"; before that `kernel/src/drivers/virtio/gpu.rs`): takes
  VIRTIO_GPU_F_VIRGL and F_CONTEXT_INIT when offered, reads the capability
  sets (GET_CAPSET_INFO at attach, GET_CAPSET on demand), and has
  CTX_CREATE (with a capability set when context types are there),
  CTX_DESTROY, CTX_ATTACH/DETACH_RESOURCE, RESOURCE_CREATE_3D with
  ATTACH_BACKING (a scatter list of guest pages, adjacent pages merged),
  RESOURCE_UNREF, TRANSFER_TO/FROM_HOST_3D and SUBMIT_3D. Transfers and
  submissions are fenced (VIRTIO_GPU_FLAG_FENCE) and queued without
  waiting; the device returns a fenced command when the host GPU has
  finished it. The driver keeps the fences still out and the highest
  one returned with every older one: a fence counts as done when it and
  all before it are, which holds with venus's rings too. The control queue
  keeps a table of what is in flight by descriptor head (tick flushes,
  fenced commands and their buffers), so the 2D path (damage flushes, mode
  changes, the cursor) runs beside 3D unchanged.
- **Waiting sleeps.** The control queue has its own MSI-X vector. Its
  interrupt collects what came back, unless a thread is in the driver
  (`try_lock`; that thread collects instead). Every fence collected, and
  every syncobj signalled from the CPU, wakes the GPU waiters
  (`ddk::gpu3d::wake_waiters`; the module calls `ddk_gpu3d_signal`). WAIT, GEM_CLOSE's wait, SCANOUT's wait and
  syncobj waits (SYNCOBJ_WAIT, an EXECBUFFER's in-syncobjs) sleep until
  then, re-checking every 20 ms in case an interrupt is lost. A fence
  wait polls the device 200 times first, because a frame's copy often
  comes back that soon. Without MSI-X, or where a thread may not sleep,
  the waits poll as before.

  GLDEMO64 `/BENCH` on virgl, fps: windowed 355 polling, 320 sleeping at
  once, **339** polling briefly then sleeping. Full-screen cube about 430
  either way; the 400-cube scene 152 → **207** (the waits no longer take
  the CPU from the emulated guest).
- **The interface** (`kernel/src/api/gpu.rs`, RS2API 710-712, which
  since DDK 2.0 also hands out Intel's and VMware's handles,
  `api/gpu3d.rs`; this file's are the virgl ones, through `ddk::virgl`):
  `Rs2GpuOpen(&hgpu)`, `Rs2GpuClose(hgpu)` and `Rs2GpuIoctl(hgpu,
  request, arg)`, callable from 64-bit and 32-bit code. A handle is what
  an open DRM file is on Linux: one host context (made on first use, or
  by CONTEXT_INIT with a capability set) and its buffer objects. The
  requests are Linux's DRM_VIRTGPU_* numbers with Linux's structures
  (`virtgpu_drm.h`), so Mesa's winsys code calls them as it calls
  `drmIoctl`: GETPARAM, GET_CAPS, CONTEXT_INIT, RESOURCE_CREATE (a 3D
  resource and its backing pages, attached to the context), RESOURCE_INFO,
  MAP (maps the BO into the caller; `offset` is the address), EXECBUFFER
  (SUBMIT_3D; the BOs listed are busy until its fence), TRANSFER_TO_HOST,
  TRANSFER_FROM_HOST, WAIT (NOWAIT gives ERROR_BUSY), and rs2's GEM_CLOSE
  (0x80). Everything a process has goes when it ends.
- **VIRGL64.EXE** (userland64/c/samples/virgl64.c) checks it without
  Mesa: GETPARAM, the VIRGL2 capability set (GLSL level, renderer
  string), a 64x64 B8G8R8A8 render target, a virgl command stream that
  makes a surface, sets the framebuffer and clears it, a fenced readback,
  WAIT, and the pixels through the mapping:

  ```text
  cargo xtask run --headless --timeout 150 --virtio-gpu-gl --init "RS2\VIRGL64.EXE"
  ```

  On UTM's QEMU on an Apple M4 Pro all 15 checks pass: the host offers
  capability sets 1 (VIRGL, version 1, 308 bytes) and 2 (VIRGL2, version 2,
  1376 bytes), GLSL level 130, 2D textures up to 16384, renderer "ANGLE
  (Apple, ANGLE Metal Renderer: Apple M4 Pro, ...)"; the clear comes back
  as 0xff4080bf in every pixel. That QEMU does not offer F_CONTEXT_INIT.

Open in the kernel:

- fences as event semaphores for PM programs
- BOs are mapped through shared-memory objects in the shared arena (a
  64 KB-aligned address each, taken when the BO is made); 64-bit programs
  should get them in their own 64-bit arena
- blob resources: F_RESOURCE_BLOB, the host-visible shared memory region
  (`VIRTIO_PCI_CAP_SHARED_MEMORY_CFG`), RESOURCE_CREATE_BLOB, MAP_BLOB /
  UNMAP_BLOB; needed for venus (Vulkan) and for zero-copy uploads
- rings (F_CONTEXT_INIT's per-context fence rings) and fence file
  descriptors (EXECBUFFER's FENCE_FD flags are refused, so Mesa sees no
  explicit fences), sharing BOs between processes (GEM_FLINK/OPEN, PRIME)
- SET_SCANOUT of a 3D resource for full-screen programs

#### Mesa on it

EGL.DLL (OpenGL ES and desktop OpenGL through EGL) draws with Mesa's virgl
driver when the virtio-gpu has 3D, and with llvmpipe otherwise
(`LIBGL_ALWAYS_SOFTWARE=1` forces llvmpipe). In rs2.patch:

- **`src/gallium/winsys/virgl/rs2`**, a third `virgl_winsys` next to
  Mesa's `drm` (Linux) and `vtest` (socket) ones. It is the DRM winsys cut
  down to what rs2 has: the same requests through `Rs2GpuIoctl` instead of
  `drmIoctl`, MAP's address used as is instead of an `mmap` offset, no blob
  resources, no sharing (GEM_FLINK/OPEN, PRIME: `resource_create_from_handle`
  and `resource_get_handle` fail), no fence fds. Fences are Mesa's
  "legacy" ones: an 8-byte BO made after each submission, busy until the
  work before it is done. For that the kernel gives a new BO the last fence
  handed out (RESOURCE_CREATE is fenced on Linux, so a new BO is busy
  there too). The resource cache (`winsys/virgl/common`) is shared.
- **Presenting** (`flush_frontbuffer`, called by `eglSwapBuffers`): a
  TRANSFER_FROM_HOST_3D of the back buffer into its BO, WAIT, then the
  pixels go to the PM window through the software winsys's
  `rs2_pm_present` (GpiDrawBits), the same path as llvmpipe. The rows come
  back top-down, so nothing is flipped. virgl gives textures that it can
  read back with copy transfers a 1-byte BO (`use_staging`); the rs2
  winsys gives display targets (`VIRGL_BIND_DISPLAY_TARGET`/`SCANOUT`) a
  full-size BO so they can be read back.
- **Choosing the driver**: `rs2_initialize_impl` (`egl_rs2.c`) calls
  `virgl_rs2_screen_create`, which opens the GPU, checks
  `VIRTGPU_PARAM_3D_FEATURES` and makes the screen with virgl's driconf
  defaults (BGRA emulation on GLES hosts such as ANGLE). If that fails,
  llvmpipe as before.
- **Depth formats**: the hgl frontend's visual asked for Z24_UNORM_S8_UINT
  without checking; virgl on ANGLE does not have it (the host's context
  then rejects the depth surface and drops everything after). The rs2 EGL
  driver now picks the first depth/stencil format the screen supports
  (on ANGLE: S8_UINT_Z24_UNORM).
- Build: `-Dgallium-drivers=llvmpipe,softpipe,virgl`; virgl's libsync use
  and the `virpipe` vtest path in `inline_sw_helper.h` are left out on rs2.

OGL64.DLL (PGL and OPENGL.DLL for 32-bit OS/2 programs) and W32GL.DLL
(OPENGL32 for Win32 programs, through OGL64) are built on EGL.DLL, so they
get virgl too. The selftests pass on both drivers (with
`--virtio-gpu-gl`, which uses UTM's QEMU, for virgl; without it for
llvmpipe):

```text
cargo xtask run --headless --timeout 150 --virtio-gpu-gl --init "RS2\GLDEMO64.EXE /SELFTEST"
cargo xtask run --headless --timeout 150 --virtio-gpu-gl --init "RS2\PGLTEST.EXE /SELFTEST"
cargo xtask run --headless --timeout 180 --virtio-gpu-gl --init "RS2\GL32.EXE"
```

GLDEMO64: all checks; PGLTEST: 0 failures (GL 2.1 on virgl, 4.6 on
llvmpipe); GL32: 101 checks on virgl, 104 on llvmpipe. The 3.3 core
context and its 2 checks are skipped when virgl refuses it.

On virgl, GL_RENDERER is "virgl (ANGLE (Apple, ANGLE Metal Renderer: Apple
M4 Pro, ...))", OpenGL ES 3.0, and desktop OpenGL 2.1: the host's virgl
caps say GLSL 1.30, so GLDEMO64 accepts 2 on virgl and GL32 gets no
3.3 core context there. A new check reads
the window back with GpiQueryPel after a swap (red bottom-left quarter,
blue elsewhere), so presentation is checked the right way up on both.
QEMU's `screendump` does not see the GL console (it is black), but
**`tools/spice-shot`** does. It is a small SPICE client on UTM.app's own
spice-client-glib. UTM's QEMU draws the GL scanout into a global IOSurface
and passes the client its ID through a pipe. spice-shot reads that
IOSurface and writes a PPM or PNG; `COUNT INTERVAL` takes several pictures
in one connection:

```text
tools/spice-shot/spice-shot.sh work/run/qemu-spice.sock shot.png 3
tools/spice-shot/spice-shot.sh SOCK shots.ppm 0 20 0.3
```

Two things to know about it:
- QEMU hands the ID to the first client only until the scanout changes,
  so on the 2D framebuffer a second connection gets nothing; take several
  pictures in one connection instead.
- UTM blits 3D scanouts with Metal without waiting, so spice-shot reads 30
  ms after each draw (`SPICE_SHOT_DELAY_MS`). Reading at once caught
  half-blitted frames.

`VREND_DEBUG=err` in QEMU's environment makes virglrenderer report
context errors on stderr.

**Frame rates.** `GLDEMO64 /BENCH` draws without the timer (swap
interval 0) in an 800x600 window (792x570 inside). It times three scenes for
4 seconds each: "cube" (the demo's frame), "cubes" (400 cubes, one draw call
each) and "fill" (16 layers over the whole window). For each it prints the
frame rate and the time spent in `eglSwapBuffers`:

```text
cargo xtask run --headless --timeout 150 --virtio-gpu-gl --init "RS2\GLDEMO64.EXE /BENCH"
cargo xtask run --headless --timeout 200 --init "RS2\GLDEMO64.EXE /BENCH"
```

On UTM's QEMU (x86 guest emulated by TCG) on an Apple M4 Pro, 2 December
2026, frames per second (and ms per swap), 792x570:

| scene | virgl: first | 24-bit fast path | 32-bit path | direct | llvmpipe: first | 24-bit | 32-bit |
|---|---|---|---|---|---|---|---|
| cube  | 13.2 (75) | 84.2 (11.6) | 237.2 (4.1) | **354.8 (2.8)** | 8.6 (95)  | 27.6 (30)  | **43.0 (19.3)** |
| cubes | 13.0 (74) | 70.5 (11.8) | 153.1 (4.7) | **211.9 (3.1)** | 2.9 (322) | 3.4 (277)  | **3.8 (243)** |
| fill  | 13.5 (74) | 85.0 (11.5) | 235.7 (4.2) | **345.9 (2.8)** | 1.1 (848) | 1.1 (830)  | **1.2 (764)** |

**First measurement.** Timing the swap's parts (temporary prints) showed
where each 75 ms swap went:
- the transfer from the host and its WAIT: under 1 ms;
- the BGRX to 24-bit conversion in `rs2_pm_present`: about 2 ms;
- **GpiDrawBits: about 70 ms**. PMWIN (`userland/pmwin/src/gpiobj.rs`) ran
  its general path for every frame: a `Bitmap`, `set_bits`, `sample` into
  a `Vec<Option<u32>>`, `mirror`, then `Ps::blit`'s ROP closure per pel.

**Fast path.** GpiDrawBits now writes rows straight into the surface,
clipped (`Ps::copy_bgr`, `Surface::write_bgr` in `crates/gpi`), when all
of these hold:
- the image is uncompressed, 24- or 32-bit;
- it is copied 1:1 with ROP_SRCCOPY, from any part of the image;
- it may be upside down (source or world Y flip), but not mirrored left
  to right;
- the target is a raster PS: no mono target, no metafile recording.

Every other case takes the general path as before.

**32-bit path.** `rs2_pm_present` gives windows without a palette their
BGRX rows as they are: a 32-bit DIB `stride / 4` pels wide, its source
rectangle given top to bottom. So nothing is converted and no buffer is
needed. Palette windows (PGL colour index) still convert to 24 bits.

**The copy loop.** The first 32-bit version was slower than the 24-bit
one: GpiDrawBits took 17 ms, and virgl ran at 48 fps. The cost was
`Surface::encode` per pel, which checks for a palette and red-low order
each time. On the emulated CPU that dominated. `write_bgr` now decides
once per call. In true colour (BGRX), a 32-bit pel is one load and a
mask, and a 24-bit pel is three bytes. GpiDrawBits then takes about 1 ms
either way. The 32-bit path wins (225 against 164 fps in one A/B pair of
runs) because the conversion and its buffer are gone.

GPITEST (118 checks, both GpiDrawBits checks among them), GLDEMO64 and
PGLTEST on both drivers, and the `gpi` crate's tests (with one for 24-bit,
32-bit and upside-down rows) pass.

**Direct to the back buffer (virgl).** At 237 fps a 4.1 ms swap was, by
TSC timing:
- Mesa's flush: ~0.85 ms;
- TRANSFER_FROM_HOST into the BO, and its WAIT: ~1.1 ms;
- `rs2_pm_present`: ~1.85 ms. GpiDrawBits copied the BO into the back
  buffer, then WinReleasePS let PMWIN present.

Now the host copies the frame straight into the window's part of PM's
back buffer:
- **Kernel** (`api/gpu.rs`, `display::back_buffer`): Rs2GpuIoctl request
  0x81 SCREEN_BO is a BO whose backing is the back buffer (contiguous
  frames). It is a virgl staging buffer resource (PIPE_BUFFER, R8_UNORM,
  `VIRGL_BIND_STAGING`) as long as the back buffer. It cannot be mapped,
  and GEM_CLOSE lets go of the host resource only. NOT_SUPPORTED when PM
  draws straight on the screen.
- **PMWIN** (`display.rs`): `Rs2WinDirectBegin(hwnd, pInfo)` (9036) says
  where the window is (x, y from the top, size, bytes per row, byte
  offset). It returns TRUE only when it can be done right:
  - PM draws on the screen, not into its shadow buffer;
  - true colour, blue in the low byte, no 256-colour palette;
  - one visible rectangle that is the whole window, on the screen.

  It then keeps the PM lock and hides the pointer until
  `Rs2WinDirectEnd(hwnd, fDrew)` (9037). End adds the window's rectangle
  to PM's damage, and PM's usual flush shows it. These two are the only
  exports that hold the lock while the caller runs, for one GPU copy. The
  64-bit thunks and `userland64/include/pmwin.h` have them.
- **Mesa** (`winsys/virgl/rs2`, `flush_frontbuffer`): for B8G8R8A8/X8
  back buffers of windows without a PGL palette, it gets the screen BO
  once (SCREEN_BO, RESOURCE_INFO). Then Rs2WinDirectBegin, one EXECBUFFER
  with VIRGL_CCMD_COPY_TRANSFER3D (READ_FROM_HOST, the window's offset and
  the screen's row stride), WAIT on the screen BO, Rs2WinDirectEnd.
  Whenever it cannot, the old path: the BO, then GpiDrawBits.

That saves about 1.3 ms a swap: GpiDrawBits, WinGetPS and WinReleasePS,
and the BO in between. GLDEMO64's selftest has a new check: a small
window over a corner of the GL window. After a swap, that window still
shows under it, and the frame shows beside it, on both drivers (virgl
falls back while the window is covered).

What is left of a virgl swap is Mesa's flush, the host's readback (ANGLE
reading the render target) and PM's display update. llvmpipe's scenes
beyond one cube are rendering on the emulated CPU.

**Full-screen frames on the display (SET_SCANOUT).** A window that is the
whole screen needs no copy at all. The host shows the frame's 3D resource
itself:
- **Kernel:** Rs2GpuIoctl 0x82 SCANOUT (`{bo, width, height, pad}`) waits
  for the work submitted before it, as Linux's page flips wait for fences.
  It then calls the driver's `scanout_3d`: SET_SCANOUT of the resource (when
  it changes, which is every frame with double buffering) and
  RESOURCE_FLUSH. It is refused unless PM is on the screen and the size is
  the mode's.
- **Back to the framebuffer:** `end_scanout_3d` (SET_SCANOUT of the
  framebuffer's resource) runs as soon as anything else wants the screen:
  - PM presents damage (`display::present`: a menu or window over the
    full-screen one, the window closing);
  - the tick finds other damage (a text session);
  - a mode switch;
  - the shown BO is freed, or the program ends.

  Each time PM is asked to repaint (`post_repaint`: the whole back buffer is
  copied and windows get WM_PAINT), because the back buffer under a
  full-screen window is stale.
- **PMWIN:** Rs2WinDirectBegin's info has 8 ULONGs now; the last two are
  the screen's size.
- **Mesa:** when the window starts at (0, 0), is the screen's size and the
  frame matches it, the winsys calls SCANOUT and Rs2WinDirectEnd(FALSE)
  (nothing drawn by PM). Otherwise it copies into the back buffer as before.

`GLDEMO64 /FULL` draws the cube on the whole screen without a frame. From
20 to 35 seconds a small window sits over it, to see the display go back
to PM's picture and return. spice-shot pictures show all three phases the
right way up and in the right colours. The 3D resource is shown with
`y0top 0`, which QEMU flips; the framebuffer with `y0top 1`. After a
full-screen program ends, the text console shows (the tick put the
framebuffer back).

Tearing check: `GLDEMO64 /FLASH` clears the window red and blue on
alternate frames, so a picture with both colours is torn. With spice-shot
reading at once:

| path | torn pictures |
|---|---|
| windowed (copy into the back buffer) | 0 of 21 |
| full-screen scanout | 4 of 25 |
| full-screen scanout, read 30 ms after the draw | 0 of 25 |

So the tears were the capture reading the IOSurface before UTM's Metal blit
finished, not the display.

`/BENCH /FULL`, 1280x800, fps (ms a swap):

| scene | copy into the back buffer | scanout |
|---|---|---|
| cube  | 244.0 (4.0) | **427.6 (2.3)** |
| cubes | 152.0 (4.7) | 151.7 (4.0) |
| fill  | 230.2 (4.3) | **416.2 (2.4)** |

The 400-cube scene is bound by the draw calls (Mesa's flush and the host),
not by presenting.

**Venus: Vulkan on the host's GPU (written, not yet run).** Mesa's venus
driver forwards Vulkan to the host's Vulkan through virtio-gpu (virglrenderer's
venus context, MoltenVK on macOS). rs2 has the guest side:
- **Kernel** (`drivers/virtio`, `api/gpu.rs`):
  - VIRTIO_GPU_F_RESOURCE_BLOB and the host-visible shared memory region
    (`VIRTIO_PCI_CAP_SHARED_MEMORY_CFG`, id 1).
  - RESOURCE_CREATE_BLOB: guest memory, the host's memory, or both; a
    command stream may come first, as venus creates host objects that way.
  - MAP_BLOB/UNMAP_BLOB into that region at 64 KB-aligned offsets, which is
    Mesa's `VIRTGPU_PARAM_BLOB_ALIGNMENT` for hosts with 16 KB pages, and
    MAP of such a BO into the program.
  - Fences on a context's rings (FLAG_INFO_RING_IDX). A fence counts as
    done when it and every older one are.
  - GETPARAM RESOURCE_BLOB, HOST_VISIBLE and BLOB_ALIGNMENT; EXECBUFFER
    with RING_IDX and in/out syncobjs.
  - Timeline syncobjs: Rs2GpuIoctl 0x90-0x95 (create, destroy, signal,
    wait, query, reset), DRM's model.
- **Mesa:** `src/virtio/vulkan/vn_renderer_rs2.c` is the virtgpu renderer
  on Rs2GpuIoctl and those syncobjs. It has no dma-buf, sync files or
  placed mappings (`EXT_map_memory_placed` and `EXT_physical_device_drm`
  are off on rs2). It is built as **VNVK.DLL**.
- **Choosing the driver:** VULKAN.DLL (lavapipe) uses VNVK.DLL when the
  host offers venus: 3D, blobs, host-visible memory, context types and
  capset 4 (VENUS). It loads it with `dlopen` and goes through its
  `vk_icdGetInstanceProcAddr`. `RS2_VULKAN=lavapipe` or `venus` decides
  instead. Otherwise everything stays on lavapipe.
- **WSI:** rs2's WSI now always uses CPU images. Venus renders into an
  optimal image, the host GPU copies it into a host-visible buffer (WSI's
  buffer blit), and PM shows that. lavapipe is unchanged.

What runs here: VIRGL64 checks the syncobjs on virgl (a submission
signalling one, CPU signals, queries, a timed-out wait, reset) and that
blob creation is refused without blobs. VKDEMO64's selftest loads
VNVK.DLL, whose renderer finds no venus and gives no device, and still
draws its triangle on lavapipe.

What does not run here: no QEMU on this Mac offers blob resources. UTM's
says "old virglrenderer, blob resources unsupported" (and the same for
venus), and Homebrew's needs rutabaga or udmabuf. `xtask run
--virtio-gpu-blob` adds `blob=on,hostmem=256M` for a QEMU that has them.
The macOS venus hosts found (Homebrew taps on milesbuckton's QEMU fork and
miles.buckton's virglrenderer, with MoltenVK) are built for arm64 guests;
an x86_64 build of the same forks, with `venus=on,blob=on,hostmem=...`
and F_CONTEXT_INIT, is what would test this. A Linux host with QEMU 9.2+
and virglrenderer 1.x would do too.

Open:

- windows that are not full-screen still copy host → PM back buffer →
  screen. A covered window, or a palette or 256-colour screen, still takes
  the BO and GpiDrawBits.
- scanout is all or nothing: a menu over a full-screen game puts the
  framebuffer back and repaints everything. Several scanouts, or a 3D
  resource composed with PM's picture on the host, would avoid that.
- desktop GL 3.x+ needs a host with more than GLSL 1.30: a desktop-GL
  virglrenderer, or ANGLE with a newer GLES.
- venus: run it on a host that has blobs and venus (above); then
  VKDEMO64 on it, and frame rates against lavapipe.
- virgl's coherent buffers through host blobs.
- resources are whole pages in the shared arena: Mesa's many small
  buffers (each legacy fence is one) cost a page and a 64 KB-aligned
  address each.

Before the kernel half was there, the same driver could have been brought
up on the vtest winsys over rs2's sockets to a `virgl_test_server` on the
host; with the kernel interface in, that is no longer needed.

#### VMware SVGA3D

VMware Fusion on Apple Silicon runs only Arm guests, but rs2 is tested on
VMware Workstation Pro (an x86 Windows or Linux host) too. Since
2026-12-02 the kernel logs at boot what the SVGA II device offers for 3D
(`svga.rs`, `log_3d`: the capability bits by name, the guest-backed
memory, every non-zero SVGA3D device capability). On Workstation Pro
(VM hardware 20+, "Accelerate 3D graphics" on) it reports:

- capabilities: 3D, GBOBJECTS, DX, COMMAND_BUFFERS, CMD_BUFFERS_2,
  HP_CMD_QUEUE, GMR/GMR2, SCREEN_OBJECT_2, IRQMASK, CAP2_REGISTER;
  CAP2: DX2, DX3, GROW_OTABLE, OTABLE_PTDEPTH_2, GB_MEMSIZE_2,
  CB_MAX_SIZE_4MB, CURSOR_MOB, SCREENDMA_REG, MSHINT, INTRA_SURFACE_COPY,
  LO_STAGING, VIDEO_BLT, ...
- 2048 MB of guest-backed memory, objects up to 1024 MB, 128 MB VRAM,
  screen targets up to 8192x8192;
- device capabilities: DXCONTEXT, SM41, SM5, **GL43**; textures up to
  32768x32768, 3D up to 16384, 8 render targets, 16x anisotropy, 2x/4x/8x
  multisampling, logic ops, 16 vertex buffers, 15 constant buffers.

That is the device Linux's vmwgfx drives on its DX path, and with it
Mesa's `svga` driver offers OpenGL 4.3 (Mesa's docs: Workstation 17 /
Fusion 13, hardware version 20, vmwgfx 2.20). QEMU's `vmware-svga` is 2D
only, so this is tested on Workstation only (the serial port to a file
gives the log).

**Brought up (2026-12-02, build 1776).** `kernel/src/drivers/svga3d.rs`
(since 2026-12-10 `modules/svga/src/svga3d.rs` in `SVGA.KMD`, behind DDK
1.7's SVGA3D class: docs/MODULES.md, "VMware SVGA II")
checks the DX path once, when the driver takes the adapter over for PM,
and logs `svga3d selftest:` lines. On Workstation Pro all of it passed:
- command-buffer context 0 started through the device context;
- the six object tables set (SET_OTABLE_BASE64; one-page tables PT64_0,
  bigger ones one level of 64-bit page-table entries, as vmwgfx);
- three MOBs (DEFINE_GB_MOB64);
- a DX context bound to its 8 KB MOB, with a render-target-view COTable;
- a guest-backed 64x64 B8G8R8A8 surface bound to a MOB;
- in the DX context, a render-target view defined and cleared to (0.25,
  0.5, 0.75, 1);
- READBACK_GB_SURFACE: every pixel 0xff407fbf (within 1 of 0xff4080bf);
- everything destroyed again.

Lessons:
- a command buffer that is not a DX context's must have dxContext 0 in
  its header (vmwgfx writes 0), else the device answers
  SVGA_CB_STATUS_CB_HEADER_ERROR;
- with the object tables (a screen-target table among them) left set and
  command-buffer context 0 left running, VMware stopped showing the legacy
  framebuffer rs2's 2D driver uses: PM came up to a black screen and a
  pointer that did not move. The selftest now sets no screen-target table
  and takes the tables down and stops context 0 after (build 1779: all
  passes and the desktop works). Which of those was the trigger is not
  known yet. For 3D while PM shows, the display has to coexist with the
  guest-backed state, most likely by moving it onto screen targets as
  vmwgfx does with guest-backed objects (DEFINE_GB_SCREENTARGET over a
  surface, UPDATE_GB_SCREENTARGET for damage).

Later the same day (build 1783) the tables (still no screen-target table)
and context 0 were left on after the selftest, and the desktop kept
working: so the screen-target table alone made the screen go dark, and
the guest-backed state can stay set while PM draws on the legacy
framebuffer.

**Program interface (build 1793; SVGA64 passes on Workstation Pro, 0 failures).**
`kernel/src/drivers/svga3d.rs` now keeps the DX path up for programs and
`kernel/src/api/svga.rs` exposes it as RS2API 713-715 (Rs2SvgaOpen,
Rs2SvgaClose, Rs2SvgaIoctl; since DDK 2.0 the same calls as
Rs2GpuOpen/Close/Ioctl, 710-712, which open whichever GPU there is), with vmwgfx's request numbers and
structures, so that Mesa's `winsys/svga/drm` can sit on it:
- GET_PARAM, GET_3D_CAP (the device capabilities, guest-backed form),
  ALLOC_DMABUF/UNREF_DMABUF (guest pages and a MOB over them; the handle
  is the MOB id, which is what Mesa writes into commands), rs2's MAP
  (0x80, in place of mmap), CREATE_EXTENDED_CONTEXT (DX only),
  UNREF_CONTEXT, GB_SURFACE_CREATE(_EXT) (bound to a buffer the caller
  gives: the rs2 side sizes it with Mesa's
  `vmw_surf_get_serialized_size_extended`), UNREF_SURFACE, EXECBUF
  (version 2), FENCE_WAIT/SIGNALED/UNREF, SYNCCPU;
- command buffers are numbered and the number is the fence; up to 8 in
  flight (one at a time until build 1815), polled; a refused one is logged ("svga3d: command
  buffer N refused: status S, at byte B (command C)") and context 0
  restarted;
- MOBs take one or two levels of 64-bit page tables (up to 1 GB);
  surfaces are defined with DEFINE_GB_SURFACE_V4 (SM5), V3 (SM4.1) or V2;
  DX contexts get fixed size COTables (vmwgfx grows them);
- not yet: checking the ids in a command stream against the caller's
  objects, command-buffer interrupts, sharing surfaces between processes.

On Workstation the clear reads back 0xff407fbf, the upload/copy/readback
matches, and the buffer the device refuses (a readback of a surface that
does not exist: status 3, COMMAND_ERROR) is logged and the next buffer
runs after the context restart.

`RS2\SVGA64.EXE` checks it without Mesa (two render targets on mapped
buffers: a clear read back, an upload, a GPU copy and a readback, fences,
SYNCCPU, a buffer the device refuses and one after it) and logs
"svga64:" lines to the serial port; elsewhere it skips.

**Mesa's svga driver on it (Workstation, build 1802: GLDEMO64 renders on
"SVGA3D", OpenGL ES 3.1 and desktop GL 4.3 Compatibility; /BENCH 763 /
557 / 723 fps for cube / cubes / fill, but every read was one step
behind: the fence replies carried EXEC in `mask`, which Mesa's
vmw_fence_finish counts as already signalled, so nothing waited; mask 0
since build 1806). Build 1806: GLDEMO64 /SELFTEST 0 failures on
Workstation (reads, the window present, a window over it, desktop GL
4.3), /BENCH 574 / 422 / 544 fps (cube / cubes / fill; virgl on the Mac:
337 / 195 / 312, llvmpipe there: 38 / 3.4 / 1.1).** Mesa is built with
`-Dgallium-drivers=...,svga`; its vmwgfx winsys (`winsys/svga/drm`)
runs almost unchanged on rs2:
- `winsys/svga/rs2/xf86drm.h` turns `drmCommand*` into Rs2SvgaIoctl
  (libdrm version 2.20, so SM4.1, SM5 and GL 4.3 are used), errors into
  -errno; `libsync.h` stubs fence fds (never used);
- `__RS2__` spots in the winsys: the handle is the "fd" (no fstat or
  dup, Rs2SvgaClose for close), mapping through rs2's MAP request, and
  a GB surface's backing buffer allocated by the winsys at the size
  Mesa's `vmw_surf_get_serialized_size_extended` gives;
- `svga_rs2_screen_create()` opens the device and gives the screen a
  `flush_frontbuffer` that maps the back buffer for reading (svga reads
  it back) and hands it to `rs2_pm_present`, as llvmpipe's frames go;
- EGL.DLL tries svga first, then virgl, then llvmpipe
  (`LIBGL_ALWAYS_SOFTWARE=1` skips both, `RS2_NO_SVGA=1` skips svga).

On QEMU nothing changes (no SVGA3D: virgl or llvmpipe as before; all
GL selftests and benchmarks unchanged).

**Frames copied on the GPU (build 1812: GLDEMO64 /SELFTEST 0 failures on
Workstation; /BENCH 535 / 415 / 503 fps, no faster than the readback
path's 574 / 422 / 544 at 792x570: each frame still waits for its copy,
one command buffer at a time).** Build 1816 (Workstation: GLDEMO64 and SVGA64 0 failures; /BENCH 596 /
439 / 580 fps, swap 1.6 ms a frame: each swap still waits for its frame,
so the device's turnaround for one command buffer is the limit):
the kernel keeps up to 8 command buffers in flight (retired in order; a
refused one preempts the rest, the context restarts and they go again,
as vmwgfx does), and the copy and the partial readback go into the
context's own command stream, so a swap is one command buffer and one
fence wait. As
virgl's direct copy: the kernel's SCREEN_SURFACE (0x81) gives a process a
surface over PM's back buffer (a MOB over its pages, the frame's format,
`stride / 4` pixels wide). `flush_frontbuffer` takes PMWIN's lock
(Rs2WinDirectBegin), flushes the context, and in one fenced command
buffer for the context's DX context copies the frame into the window's
rectangle (DX_PRED_COPY_REGION) and reads only that rectangle back into
the back buffer (READBACK_GB_IMAGE_PARTIAL); Rs2WinDirectEnd then shows
it. Rows need no flip (a frame's row 0 is its top, as the back buffer's).
A covered window, another format or `RS2_SVGA_NO_DIRECT=1` takes the
readback path (map, rs2_pm_present).

**Where it stands (2026-12-02, build 1816).** The plan's four steps are
done: the kernel's DX path and RS2API 713-715, Mesa's svga driver on
them, the display left on the legacy framebuffer (only the screen-target
table blanked it), and presenting by readback and by a GPU copy into
PM's back buffer. On Workstation Pro, OpenGL ES 3.1 and desktop GL 4.3
run on "SVGA3D" at about 600 fps for GLDEMO64's cube, against virgl's
337 and llvmpipe's 38 on the Mac. That is fast enough for now.

**What is left**, roughly by value:

1. **Try the other GL programs on VMware.** Only GLDEMO64 and SVGA64
   have run there. Not yet: Hoop Flyer, PGLTEST (32-bit OS/2 GL through
   PGL), GL32 (Win32 GL through W32GL), WGPUTEST/WGPUC64 (wgpu uses
   Vulkan: lavapipe, as Mesa has no VMware Vulkan driver), `/FULL`
   windows, a mode change while a GL program runs (SCREEN_SURFACE is made
   again for the new stride and height), and a GL program killed in the
   middle of a frame (process_ended frees its objects).
2. **Command-buffer interrupts.** Waits poll (spin, then yield), which
   keeps a CPU busy while the GPU works. The device has IRQMASK: set
   SVGA_REG_IRQMASK for command-buffer completion, clear
   SVGA_CB_FLAG_NO_IRQ, acknowledge at the IRQ status port (I/O base + 8)
   and wake the waiters, as virtio-gpu's sleeping waits do. SVGA II has
   no MSI, so this needs its legacy interrupt line; on Workstation the
   kernel found no ACPI PCI routing tables ("0 table(s)"), so the line has
   to come from the PCI interrupt-line register or _PRT.
3. **Check the command streams.** EXECBUF only checks that the commands
   are whole SVGA3D commands and that the DX context is the caller's. Ids
   in them (surfaces, MOBs, queries, the DX context in DX_BIND_*) are the
   device's and not checked, so one process could name another's
   objects. As vmwgfx's execbuf validation does: a table of the commands
   and where their ids sit, each id checked against the caller's objects,
   unknown commands refused.
4. **Growing context object tables.** Each DX context gets fixed COTables
   (1024 render-target views, 4096 shader-resource views, 4096 shaders,
   256 blend/rasterizer/depth states, 1024 samplers, ... about 0.8 MB a
   context). A program that defines more gets a refused command buffer.
   As vmwgfx: watch the DX_DEFINE_* ids, and when one is past the end,
   read the table back (DX_READBACK_COTABLE), move it to a bigger MOB and
   set it again (DX_SET_COTABLE with validSizeInBytes).
5. **Full-screen frames without a copy.** virgl shows a full-screen
   window's frame by scanning it out (SET_SCANOUT). VMware's equivalent is
   a screen target over the frame's surface, but setting the
   screen-target object table blanked the legacy framebuffer PM uses. It
   needs PM's own screen moved onto a screen target (DEFINE_GB_SCREENTARGET
   over a surface backed by PM's back buffer, UPDATE_GB_SCREENTARGET for
   damage, as vmwgfx's screen-target display unit does); then a
   full-screen GL window can be bound in its place.
6. **Not waiting for each frame.** A swap waits for its frame (1.6 ms a
   frame at 792x570), because the copy writes into PM's back buffer under
   PMWIN's lock, which must be held until it lands. Letting the swap
   return at once needs the frame kept on the GPU until the next swap or
   paint (a per-window surface PM presents from), or PM composing windows
   on the GPU.
7. **Smaller gaps.**
   - error recovery with other buffers queued behind a refused one
     (preempt, restart, resubmit) has not run: SVGA64's refused buffer is
     alone in the queue;
   - sharing surfaces between processes (GB_SURFACE_REF) and fence file
     descriptors are refused, as rs2 has no use for them yet;
   - MOB pages are pinned guest memory with no eviction; buffers are
     refused only when free memory runs short;
   - legacy (non-DX) contexts are refused: older VM hardware without DX
     stays on llvmpipe.

### Phase 3: native GPUs

Each family needs memory management (GTT and per-process page tables),
command submission, firmware loading, power management and modesetting.
Linux's i915 alone is several hundred thousand lines. Two routes:

- **a compatibility layer**: compile Linux's DRM driver against a
  `linux/*.h` shim over rs2's kernel (PCI, interrupts, DMA, workqueues,
  locks, `kmalloc`), as FreeBSD's drm-kmod (linuxkpi) and Haiku do. The
  driver stays Linux's (GPL-2.0; it would be a separate module, kept apart
  from rs2's own code). This is the realistic one.
- **our own driver** in Rust for one generation, following i915's
  structure. Far more work; only worth it for a single target.

First target: Intel Gen9 (Skylake HD 520), the Surface Pro 4's GPU
([SURFACE-PRO-4.md](SURFACE-PRO-4.md)). Gen9 submits work through
execlists without GuC firmware, and Mesa's iris and anv support it.
NVIDIA (RTX 40 and 50, with Mesa's NVK, and Zink for OpenGL): both run on an
RTX 5070, with page flips, since December 2026, on request:
[NVIDIA.md](NVIDIA.md). Intel Gen12 (Iris Xe):
[below](#intel-gen12-iris-xe-plan-and-status). AMD (amdgpu) is not started.

Modesetting comes with it: the native driver also replaces the firmware
framebuffer (GOP) for the screens and PM, with mode switching and
multiple monitors.

### Intel Gen9 (Surface Pro 4): plan and status

Route: our own Rust driver for Gen9 only (Skylake, Kaby Lake, Coffee
Lake), in the shape of the VMware path. The kernel implements the
subset of i915's interface that Mesa's iris (GL 4.6/ES 3.2) and anv
(Vulkan) use, and Mesa is built with an `xf86drm.h` shim as for svga. No
emulator has an Intel GPU, so every step is tested on the Surface.

Since December 2026 the driver is a loadable kernel module, `IGFX.KMD`
(`modules/igfx/`, docs/MODULES.md), not part of the kernel. The file
names below are now under `modules/igfx/src/` (`igfx/mod.rs` is its
`lib.rs`). The kernel reaches the render engine through the DDK's GPU
class (DDK 1.5, `kernel/src/ddk/gpu.rs`): the i915 interface
(`api/gpu_i915.rs`) keeps its buffer objects and address-space
bookkeeping, and hands the driver only physical pages to map. The
display goes through the display class (mode changes, the hardware
cursor, the panel's size as the preferred mode) and page flips through
the GPU class. `rs2nomod=IGFX.KMD` leaves the GPU to the firmware, as
`noigfx` does. The module cannot be unloaded. `igfxmemtest` runs when the
module loads, so it also works under QEMU.

Stages:

1. **Probe and one command** (`kernel/src/drivers/igfx.rs`, works on the
   Surface Pro 4, HD 520, build 1837, 2026-12-03): log the GTT, stolen memory, the firmware's plane and power
   state; take forcewake (render, GT, media); dump the render engine.
   With `igfxtest` on the command line, build a Gen9 logical ring context
   as i915's `__lrc_init_regs` does (restore inhibited, 48-bit
   addressing with an empty PML4), map it at the top of the global GTT,
   enable execlists and submit it through the ELSP. Its ring stores a
   value into the status page; the log says PASS or FAIL and dumps the
   context status buffer and error registers.

   What the Surface showed: the firmware's plane is 2736x1824 linear
   XRGB8888 at GTT offset 0, 8192 GTT pages mapping the 32 MB of stolen
   memory (0x8d800000), seen by the CPU through the aperture at
   0x90000000 (the GOP framebuffer). The rest of the GTT is not cleared:
   random values with the present bit set, so the driver treats only
   entries into stolen memory as taken. Forcewake acknowledges at once;
   the engine is idle in legacy mode at boot. The command ran in under a
   millisecond; the context status buffer read idle-to-active, then
   complete + active-to-idle for context 1, with no errors or faults.
2. **Engine bring-up** (`kernel/src/drivers/igfx/`, done; self-test
   7/7 PASS on the Surface, build 1845): forcewake is held while the driver runs; i915's
   Gen9/Skylake GT and render engine workarounds are applied at start
   and after each reset, the context workarounds are the kernel
   context's first request, and the Gen9 indirect context batch (L3
   flush, SLM clear, provoking vertex fixes) runs on each context
   restore. Interrupts come by MSI (user interrupt, context switch, CS
   error; display and PCU interrupts are switched off). Each request is
   a cache invalidation, the commands, a flush and a PIPE_CONTROL
   breadcrumb (sequence number into the status page) plus a user
   interrupt. Requests go to the engine one at a time: the next once the
   context status buffer reports active-to-idle. A request that does not
   finish in time resets the render engine (RESET_CTL handshake, GDRST
   render domain), reapplies the workarounds and rebuilds the context
   past it. `igfxtest` runs a self-test once interrupts are up:
   workarounds read back (MMIO and MI_STORE_REGISTER_MEM from the
   context), 200 requests, a GGTT batch of 64 stores timed by the CS
   timestamp, and a spinning batch caught and reset, then a request
   after the reset. `noigfx` leaves the GPU alone.
   On the Surface: all 10 GT/engine and 9 context workarounds held; 200
   requests took 166 ms (200 user and 399 context switch interrupts by
   MSI, 0 errors); the 64-store batch took 509 timestamp ticks (42 us);
   the spinning batch was caught after 505 ms (IPEHR showed the
   MI_BATCH_BUFFER_START it looped on), the reset left the engine idle
   with no errors, and the next request and the engine workarounds were
   fine. The firmware maps only GTT pages 0-0x2000 (its framebuffer);
   the rest of the GTT is garbage, some of it with the present bit set
   and by chance pointing into stolen memory, so the driver checks only
   the firmware's run of entries from the plane surface.
   Left for later: pipelining (both ELSP ports, lite restore with
   WaIdleLiteRestore's tail padding), a watchdog for requests nobody
   waits on, MOCS and private PAT tables (stage 3, with user memory),
   the register whitelist (RING_FORCE_TO_NONPRIV) for user batches, the
   copy engine (frequency control: a software governor since build
   1904; RC6 since build 1905, see stage 5); the render "golden"
   state is not needed by iris, which programs its own.
3. **Memory** (`kernel/src/drivers/igfx/mem.rs`, done; `igfxtest`
   16/16 and `igfxmemtest` 4/4 PASS on the Surface, build 1853): buffer objects are pages of system memory (Skylake's LLC
   keeps cached CPU maps coherent with the GPU). Each address space is a
   4-level, 48-bit PPGTT with buffers bound where the caller says
   (softpin); unused entries at every level point at shared scratch
   tables and a scratch page, so stray GPU accesses land there instead of
   faulting. i915's private PAT and Skylake MOCS tables (uncached, PTE,
   cached and the L3 eviction entry) are programmed, the MOCS again after
   each engine reset. The driver's global GTT window hands ranges out
   and takes them back. Contexts other than the kernel's each have an
   address space; their batches run unprivileged from it
   (MI_BATCH_BUFFER_START with the PPGTT bit), each new context's first
   request loads the context workarounds, and a context that hangs the
   GPU is banned while the others go on. `igfxtest` adds: PAT and MOCS
   read back, a batch in a program's address space (and a stray write
   landing in the scratch page), the same address in two address spaces,
   a buffer across the 1 GB boundary, unbinding, a program's hanging
   batch, and everything given back. `igfxmemtest` checks the page table
   code on the CPU alone (any machine).
   On the Surface: the PAT and all 64 MOCS/L3 entries read back; a
   program's batch wrote through its PPGTT and its stray write landed in
   the scratch page; two address spaces kept the same address apart; 32
   pages across the 1 GB boundary all written; nothing reached after
   unbinding; the hanging program batch was reset and banned while
   another context and the kernel's went on; no frames or GTT pages
   leaked. The boot also had one stray GTT entry in the driver's window,
   which the stage 2 check now ignores.
4. **Interface** (`kernel/src/api/gpu_i915.rs`, done: I915T64 11/11 on
   the Surface, build 1864): RS2API 710-712, the calls virgl's interface uses,
   with Linux's DRM_I915_* request numbers and structures. Rs2GpuOpen
   gives an i915 handle (from 0x40000000) when there is no virgl GPU and
   the Intel driver runs; a handle is an open DRM file with its BOs,
   address spaces (a default one and VM_CREATE's), contexts (context 0
   on the default address space, made on first use) and sync objects.
   GETPARAM (device, revision, topology counts and masks, timestamp
   frequency, softpin, full PPGTT, fence arrays, timeline fences), QUERY
   (topology, engines: render only), GEM_CREATE/_EXT, GEM_MMAP_OFFSET
   (maps the BO into the caller, write-back; `offset` is the address),
   GEM_BUSY, GEM_WAIT, SET_DOMAIN, SW_FINISH, SET/GET_TILING,
   GET_APERTURE, MADVISE, EXECBUFFER2 (softpinned objects, or placed by
   the kernel from 4 GB and written back; BATCH_FIRST; fence arrays and
   timeline fences on rs2's sync objects, 0x90-0x95 as virgl's),
   CONTEXT_CREATE with SETPARAM extensions, CONTEXT_DESTROY,
   CONTEXT_GET/SETPARAM (VM, GTT size; an ENGINES map of render engines,
   each entry past the first with its own driver context on the same
   address space, as i915 gives each entry its own logical context),
   GET_RESET_STATS (a context that hung reports batch_active), REG_READ
   (the render timestamp only), VM_CREATE/DESTROY, and GEM_CLOSE (0x80).
   A request running more than 2 s is a hang: the engine is reset and its
   context refused from then on (ERROR_INVALID_ACCESS). Not yet:
   relocations (Mesa softpins on Gen9), userptr, sync file descriptors,
   other engines, BOs shared between processes; requests run one at a
   time, and BOs take room in the 32-bit shared arena (as virgl's do).
   I915T64.EXE (`userland64/c/samples/i915t64.c`) checks it all without
   Mesa. On the Surface: 24 EUs in 3 subslices from both GETPARAM and
   the topology query, a 12 MHz timestamp, softpinned and kernel-placed
   batches, timeline fences, 200 waited-for batches in 162 ms, a second
   context on its own address space kept apart, and a hanging batch reset
   after about 2.2 s with its context refused while the default one went
   on. The first run (build 1863) failed three checks: the kernel read
   `i915_user_extension` as 24 bytes instead of 32.
5. **Mesa** (done: GPUT64 0 failures on the Surface, build 1892): iris in EGL.DLL and
   anv as ANVVK.DLL (`userland64/mesa/build.sh`, README there). Mesa's
   libdrm calls go to `src/rs2drm`, a small libdrm over Rs2GpuIoctl (DRM
   request numbers decoded, i915's passed on, sync objects to rs2's);
   buffer maps are the kernel's MMAP_OFFSET mappings; EGL tries iris
   first and VULKAN.DLL loads ANVVK.DLL when Rs2GpuOpen gives an Intel
   handle. Frames reached windows through the CPU (iris mapped the
   frame; anv uses the common WSI's CPU images) until stage 6.
   The kernel side: a binary sync object signalled by a batch gets that
   batch as its new payload (as Linux replaces a syncobj's fence), and
   buffers take their addresses in the high shared arena. The OpenCL
   kernels iris and anv carry are compiled on the build machine by
   `mesa_clc` and `vtn_bindgen2` (Homebrew's LLVM 23). GPUT64.EXE checks
   both APIs without a window: on a pbuffer a clear, a triangle, a
   texture and 1000 draws; in Vulkan a buffer fill, an image clear copied
   out, 100 submissions and a timeline semaphore. wgpu's Vulkan backend
   should then run as is. On the Surface the renderer is "Mesa Intel(R)
   HD Graphics 520 (SKL GT2)" (OpenGL ES 3.1) and the Vulkan device
   "Intel(R) HD Graphics 520 (SKL GT2)" (Vulkan 1.4); 100 waited-for
   Vulkan submissions take about 240 ms. Getting there (builds
   1875-1892): anv found no ELF build-id note on rs2 (it now hashes the
   Mesa version), stat()ed the missing DRM primary node (anv skips it;
   the C library's stat returns EFAULT for a null path), and iris's
   reads came back stale and some batches hung because its render and
   compute batches, entries 0 and 1 of one context's engine map, shared
   a driver context and so each other's GPU state. `RS2DRM_TRACE=1`
   logs failing and slow (5 ms or more) i915 requests, `=2` every
   execbuffer, wait, sync object and BO; 64-bit trap reports now name
   the module and offset and list stack values pointing into modules.
   1000 clears and draws took about 1.8 s until build 1899: the GPU ran
   at 100 MHz, as the firmware left it, since nothing asked the power
   controller for more. The engine start now requests RP0 (1000 MHz on
   the HD 520; it runs at 950) as i915's gen6_set_rps does, and the same
   loop takes 60 ms (148 ms with the readbacks; llvmpipe in QEMU: 60 ms).
   Since build 1904 a software governor (`igfx` RPS, in place of i915's
   interrupt-driven one) picks the clock: every 10 ms window in which the
   render engine was busy 40% of the time or more goes to RP0, one under
   15% steps down 50 MHz, and a thread that sleeps waiting for a request
   boosts to RP0 at once (i915's waitboost). On the Surface the GL loop
   takes 78 ms under the governor against 73 ms with the clock held at
   RP0 (rs2's private request 0x83 RPS_PIN, which GPUT64 uses for that
   comparison), and the clock settles at RPn (300 MHz) when idle.
   RC6 since build 1905: forcewake is counted (a guard around register
   access, and the engine's own reference from a submission until the
   context status buffer reports idle) and let go two ticks after the
   last reference. RC6 is programmed as i915's `gen9_rc6_enable` does and,
   per Gen9's context-corruption workaround, entered by software when the
   GT parks (RC_CONTROL RC6 enable, target state RC6) and turned off while
   awake. On the Surface the GT is in RC6 for 536 of GPUT64's final
   500 ms idle (residency counter, 1.28 us units, includes the time before
   the sleep), and the GL loop is unchanged (75 ms; 63 ms pinned at RP0).
   `igfxnorc6` on the command line leaves RC6 off. Each client's engine
   line now ends with the RC6 time, wakes and parks.
   Measuring it: each i915 client logs, when it goes, its calls and time
   per request number, the execbuffer breakdown (binding, in-fences,
   submitting) and the engine's timing and clock; `profile=NAME` on the
   command line samples processes named NAME on every timer tick and logs
   their addresses by module and offset at exit (an ELF DLL's address is
   its first LOAD segment's plus the offset; time inside an API call
   shows up as one sample at its return address, as calls run with
   interrupts off). The `INTEL_DEBUG=perf` run of GPUT64 spent most of its
   time in console writes of the perf messages, not in iris.
6. **Present** (done: GLDEMO64 /SELFTEST 0 failures on the Surface,
   build 1894; VKDEMO64 /SELFTEST 0 failures, build 1896): frames are
   copied on the GPU into PM's back buffer, as the SVGA path does, rather
   than into the firmware framebuffer, so PM keeps owning the screen and
   its damage. The kernel's SCREEN_BO (0x81) wraps the back buffer's
   pages (stride and row count from the caller) as a GEM object with a
   name, and GEM_OPEN (0x82) imports that name as a handle; a screen BO
   cannot be mapped by the CPU (MMAP_OFFSET refuses it). Both drivers
   call Rs2WinDirectBegin, which gives the window's place in the back
   buffer when the window is visible as one rectangle, copy on the GPU,
   wait for it, and Rs2WinDirectEnd reports the damage.
   iris (`src/gallium/winsys/iris/rs2/iris_rs2_winsys.c`): in
   flush_frontbuffer it imports the screen BO once (`resource_from_handle`,
   linear, cached per screen) and copies with `resource_copy_region`.
   Covered windows, palettes, multisampled frames, other formats and
   `RS2_IRIS_NO_DIRECT=1` take the CPU path.
   anv (`src/vulkan/wsi/wsi_common_rs2.c`): the WSI allocates memory with
   a private `wsi_memory_rs2_screen_info` struct (only drivers that set
   `wsi_device.rs2_screen_import`, i.e. anv, which imports it with
   SCREEN_BO and GEM_OPEN), binds a buffer to it, and copies the
   presented image with `vkCmdCopyImageToBuffer` (offset and row length
   from Rs2WinDirectBegin) on the presenting queue. Since build 1908
   such a driver's swapchain images are tiled device-local images with no
   WSI buffer blit: the direct copy is the only one, and a window the
   direct present cannot reach (or `RS2_VK_NO_DIRECT=1`) gets a host copy
   made then, into a host-visible buffer the WSI keeps, for PM to show.
   `RS2_VK_CPU_IMAGES=1` brings back the host-visible images with their
   per-frame blit; other drivers (lavapipe, venus) keep those.
   On the Surface (2736x1824): screen BO stride 10944, 1824 rows; the
   picture lands the right way up, a window over the GL or Vulkan window
   is left alone; 10 frames in 340 ms (GL) and 378 ms (Vulkan).
   VKDEMO64's selftest now checks the picture in the window and a window
   over it, as GLDEMO64's does, then times 100 presents in a row and runs
   itself again with `RS2_VK_CPU_IMAGES=1` and with `RS2_VK_NO_DIRECT=1`.
   On the Surface (build 1908, 420x360 window) 100 presents take 113 ms
   with device images, 139 ms through the host copy and 1705 ms with the
   old images and blit (that run also stayed near RPn: its waits rarely
   slept, so the governor saw little busy time).
7. Modesetting (`kernel/src/drivers/igfx/kms.rs`, build 1910): the
   driver takes over pipe A and plane 1 the firmware left running (the
   eDP transcoder, so the pipe's enable bit is TRANSCONF_EDP 0x7f008)
   when the loader's framebuffer is plane 1's surface. The panel keeps its
   native timings and the firmware's link; other modes go through the
   pipe scaler (as i915 does for a fixed eDP panel), centred with the
   source's aspect ratio, into the firmware's stolen framebuffer (19
   modes up to 2736x1824 fit). A switch writes the plane and scaler
   between vblanks, arms them with PLANE_SURF and checks the pipe's FIFO
   underrun bit a few frames later. The hardware cursor (64, 128 or 256
   square ARGB) takes 32 DDB blocks from the end of plane 1's share when
   the firmware gave it none, with watermarks derived from plane 1's.
   `display.rs` routes mode changes, `VIDEO=` and the pointer to it.
   `igfxnokms` leaves the display to the firmware, `igfxnocursor` keeps
   the software pointer, `igfxmodetest` cycles six modes 3 s after the
   probe. On the Surface all six switched with 0 underruns. Not yet:
   other outputs (DP over the dock), changing the panel's own timings.
8. **Page flipping** (done: VKDEMO64 /SELFTEST /FULL 0 failures on the
   Surface, build 1916): a GL or Vulkan window that covers the whole
   screen is shown by pointing plane 1 at the program's frame instead of
   copying it into PM's back buffer, from which the CPU would copy it to
   the framebuffer. The kernel's SCANOUT (0x84, `{handle, width, height,
   stride}`) takes a linear BO the size of the mode, waits for its last
   request, maps it into a scanout window of the global GTT (from 1 GB
   up, 256 KB aligned) and has `kms::flip` write PLANE_STRIDE and
   PLANE_SURF, which latch at the next vblank; the next flip first waits
   (up to 50 ms) for PLANE_SURFLIVE to show the previous one, so there is
   one flip per refresh and no tearing. The display engine does not snoop
   the CPU caches, so such BOs are made uncached with GEM_SET_CACHING
   (0x2f, NONE; GEM_GET_CACHING 0x30), which rebinds them with PAT 3 and
   flushes them; iris and anv give external BOs MOCS "PTE", so the GPU's
   writes reach memory too. PM gets its framebuffer back (and repaints)
   when it presents anything, when the tick finds PM not shown (a text
   session), when the mode changes, and when the BO is closed or its
   process ends (`kms::release` waits until the plane no longer reads it).
   Both drivers keep three linear screen-sized scanout buffers and, for a
   window at 0,0 the size of the screen, copy the frame into the next one
   on the GPU and flip to it: iris in `iris_rs2_winsys.c`
   (`iris_rs2_present_flip`; `RS2_IRIS_NO_FLIP=1` turns it off), anv
   through the WSI's private `wsi_memory_rs2_scanout_info`, which makes
   anv allocate scanout memory, set it uncached and hand back the GEM
   handle and `rs2drmScanout` (`RS2_VK_NO_FLIP=1` turns it off).
   VKDEMO64 `/FULL` opens a frameless window the size of the screen; its
   selftest then also runs itself with `RS2_VK_NO_FLIP=1`. On the Surface
   (2736x1824) 100 full-screen presents take 1667 ms flipping (60 Hz,
   110 flips), 1710 ms with `RS2_VK_CPU_IMAGES=1` (still flipping),
   9155 ms through the back buffer and 18081 ms with `RS2_VK_NO_DIRECT=1`.
   i915 clients' engine lines end with the number of page flips so far.
   GLDEMO64 `/SELFTEST /FULL` (build 1919) times 100 swaps and runs
   itself again with `RS2_IRIS_NO_FLIP=1` and `RS2_IRIS_NO_DIRECT=1`: on
   the Surface 1661 ms flipping (110 flips), 8994 ms through the back
   buffer and 18258 ms through the CPU path, 0 failures.

Test recipe: build the live stick with
`cargo xtask iso --dist --release -o work/rs2-live.iso --cmdline 'bootlog bootdiag igfxtest'`
(add `conlog init=RS2\I915T64.EXE` to run the interface test in place
of the desktop, its PASS/FAIL lines going into the log too, or
`conlog init=RS2\GPUT64.EXE` for Mesa's drivers, or
`conlog init=RS2\GLDEMO64.EXE -- /SELFTEST` for a GL window,
`conlog init=RS2\VKDEMO64.EXE -- /SELFTEST` for a Vulkan one,
`conlog init=RS2\VKDEMO64.EXE -- /SELFTEST /FULL` or
`conlog init=RS2\GLDEMO64.EXE -- /SELFTEST /FULL` for page flipping,
or `igfxmodetest` to cycle display modes),
boot the Surface from it, and read the `igfx:` lines of `\RS2\BOOT.LOG`
on the stick (or `LIVEBOOT.LOG`, see SURFACE-PRO-4.md).

### Intel Gen12 (Iris Xe): plan and status

For laptops with Alder Lake and Raptor Lake processors; the test machine
is a Zenbook UX8402VU (`8086:a7a0` rev 4: 96 EUs in 6 dual subslices, 100
to 1500 MHz), whose RTX 4050 is NVIDIA.md's business. The driver is a
module of its own, `XEGFX.KMD` (`modules/xegfx`), not a part of
`IGFX.KMD`: unlike that one it can be unloaded, so a new build is tried
over ssh without a restart, and the Surface's driver stays as it is. It
shares IGFX's page tables (`mem.rs`), its DDK helpers and the register
numbers that did not change. The reference is i915 of Linux 6.12.

**GuC or not.** i915 lets the GuC's firmware schedule on these chips. The
engine still takes contexts directly (execlists), which needs no
firmware, so that is what the driver does.

Stages:

1. **Engine and contexts** (done, 2027-01-01). `KMOD LOAD XEGFX.KMD`
   looks at the chip and changes nothing lasting. With `/START` it takes
   forcewake (render, GT), programs PAT, MOCS and the workarounds of
   Alder Lake-P, starts the render engine with execlists and runs a
   self-test. `KMOD UNLOAD` resets
   the engine and puts the global GTT's entries back.
   On the Zenbook all of it passes: an empty request, a store through the
   global GTT, a batch in an address space of its own, 1000 requests in
   two contexts in turn, and a batch that never ends, reset, with work
   after it. Six loads in a row did.

   What the chip showed:
   - The firmware's framebuffer is GTT pages 0-0x4000 (64 MB of stolen
     memory at 0x64800000), one run. Half of all the GTT's entries have
     the present bit set, left over. The driver uses 16 MB at 3 GB.
   - The first entry of the context status buffer does not always reach
     the status page (i915: HSDES 22011327657). The driver then reads the
     registers' copy; without that, the first request never seemed to
     end. It happened once per load, in over 2000 requests.
   - The firmware leaves the GPU at its lowest clock. 1000 requests, one
     at a time, take 285 ms at 100 MHz and 94 ms with 1500 MHz asked for
     (1150 MHz was the most seen).
   - MISCCPCTL (0x9424) reads 0xfffffffe and does not take
     Wa_14015795083. i915 expects that where the firmware locked it.
2. **Interrupts and requests** (done, 2027-01-01). Gen11's interrupt
   banks (master register, bank, selector, identity) by MSI, for the
   render engine only: user interrupt, context switch, and the engine's
   report of an invalid instruction. Everyone else's interrupts, the
   display's included, are off. A thread that waits sleeps until the
   interrupt. Requests go to the engine one at a time, from any number of
   threads. A request that does not end in time, or has a command the
   engine refuses, ends in a reset; its context is banned unless it is the
   kernel's. Contexts can be made and destroyed, and their part of the
   global GTT is used again.
   The self-test has 16 checks: workarounds read back (also after each
   reset), requests against the GPU's own clock, sleeping waits, hangs, a
   refused command, Gen9's list for memory (PAT and MOCS, address spaces
   apart, stray writes in the scratch page, the 1 GB boundary,
   unbinding), four threads at once while a fifth context hangs the GPU,
   and 50 contexts that leave nothing behind. On the Zenbook all pass, 21
   loads in a row. 1000 requests take about 80 ms; a sleeping thread runs
   again about 30 us after the GPU is done; a refused command is caught
   within a millisecond.

   What went wrong on the way, for whoever writes the next driver:
   - An interrupt handler must not read status entries "until there are no
     more": with others submitting there are always more.
   - A thread that waits for the engine to be free must not look twice.
     Another thread's request had started by the second look, and was
     reset as if it hung (seen once in eight loads).
   - `KMOD LOAD` is a system call, and those run with interrupts off until
     they sleep. Reading the whole GTT there (half a second) put the clock
     behind, and it caught up at five times its speed. The driver now
     reads only the firmware's range, and tests in a thread.
3. **3D for programs** (done, 2027-01-01). The driver registers with the
   DDK's Intel 3D class, and Mesa's iris and anv draw with it: OpenGL ES
   3.2 and Vulkan 1.4, in windows. GPUT64, GLDEMO64 and VKDEMO64
   `/SELFTEST` have no failures, in any order.

   - A context's image must not always end with `MI_BATCH_BUFFER_END`. It
     stops the restore there, so a new context kept the 3D registers of
     the one before: after an OpenGL program, every Vulkan command buffer
     lost all draws but its first (iris sets GT_MODE's binding table
     format). New contexts now start from a state saved at the first
     request, and the self-test checks it.
   - Gen12 has more units than the interface had room for (6 dual
     subslices of 16 EUs; it took 4 of 8). DDK 2.6 lays `GpuInfo` out as
     the driver says. Until then Mesa was told of 32 EUs of the 96.
4. **Clock and power** (done, 2027-01-01). A governor asks for the clock
   by how busy the engine is. The GPU sleeps (RC6) two ticks after the
   last work, 480 of 500 idle ms. Of 131 registers checked only 0xe18c
   (SAMPLER_MODE) does not survive that; it is written again at each wake.
5. **Display** (done, 2027-01-02; the user has seen the desktop go on
   on the Zenbook's lower screen). `kms.rs` and
   `lower.rs`, for the DDK's display class:
   - Page flips for full-screen programs, at the next vertical blank.
   - A hardware cursor, which takes 32 blocks of plane 1's share of the
     display buffer.
   - Smaller resolutions through the pipe's scaler.
   - The Zenbook's **lower screen** (port B, which the firmware leaves
     dark). Both panels are 2880 wide, so a desktop can go on there:
     2880x2664 is one framebuffer whose first 1800 rows pipe A shows and
     the other 864 pipe B. Resolutions of the panel's shape have such a
     taller one too. The user picks it like any resolution (System Setup,
     System, Screen). PM maximizes a window on the screen it is on, and
     puts dialogs and new windows on the main one. Each touch screen
     works on its own part.

   The port runs at the upper panel's link rate and shares its PLL, which
   nothing changes. The lower panel's power and backlight are the embedded
   controller's: the second power sequencer is blank and its pins are not
   routed to the graphics chip, so the driver leaves them alone. The
   kernel's ACPI thread asks the firmware for the light, by ASUS's WMI
   method (devices 0x50031 and 0x50032, as Linux's asus-wmi does).

   A cursor must not be enabled on a pipe it does not touch. One that
   was, above or below the lower panel, made that pipe run out of data
   (`PIPE_STATUS` bit 31) within moments; the panel showed lines, then
   dropped its hot plug line and stayed dark. The firmware still says it is
   on, so the driver turns its power off and on when it finds one like
   that. `KMOD LOAD C:\XEGFX.KMD /STRESS` moves cursors on, over and
   between the screens for 45 seconds and logs the first lack of data;
   the cursor that killed the panel in 0.2 s now does nothing to it in 15.

   Run on the laptop: the start at boot, the 96 EUs, the light, the
   desktop on both screens with the pointer on either. Not yet: maximizing and touch on the lower
   one (`mainrows=N` on the kernel's command line splits any screen, to
   try PM's side in an emulator).

   The driver's part is checked without eyes. The pipe has a checksum of what it
   sends (`PIPE_CRC_CTL`): a flip to a copy of the picture gives the same
   one, a changed pixel another, and the cursor the same as its pixels
   drawn in the picture. The lower panel also counts checksums of what it
   receives (DPCD 0x240), and its link reports all lanes locked with no
   errors. The self-test has 27 checks.

   The pipe's checksums differ for half-bright cursor pixels: it widens a
   cursor's 8 bits a little differently from a plane's. The test uses
   channels that are off or full.

`XEGFX.KMD` starts by itself on `8086:a7a0`, where it was tried. On the
other chips it knows it only looks, unless loaded with `/START`. `/LOOK`, or
`noxegfx` on the kernel's command line, leaves the firmware's picture.
`/TEST` runs the self-test, `/PANELS` logs the panels' EDID, DPCD and the
firmware's table (VBT), and `/PEEK=60000+40,...` logs registers.

Several GPUs at once in one machine come next.

## Open questions

- 32-bit OS/2 and Win32 GL programs: 32-bit Mesa or 32-to-64 thunks
- the kernel interface's shape: RS2API calls or a `GPU$` device
- whether PM itself moves to GPU composition, and when
- licensing for phase 3's Linux driver code
- DirectX for Win32 programs: WineD3D or DXVK on top of the GL and Vulkan
  here (not planned yet)
