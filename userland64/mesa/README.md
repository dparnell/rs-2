# Mesa for rs2

See docs/GPU.md. OpenGL and OpenGL ES through EGL, rendered by Mesa's
Gallium drivers, in one 64-bit DLL: `C:\RS2\DLL64\EGL.DLL`.

- `build.sh`: fetches Mesa (https://archive.mesa3d.org, release 26.3.1,
  SHA-256 in the script) into `work/mesa`, applies `rs2.patch`,
  cross-builds it with Meson, and leaves `EGL.DLL` and the Khronos headers
  in `target/mesa64`. `cargo xtask build` puts EGL.DLL and GLDEMO64.EXE
  on the boot volume when that is there.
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
  - small fixes: system memory (`os_misc.c`)

Working on Mesa: edit the tree in `work/mesa/mesa-26.3.1` (a git
repository: its first commit is the release), run `build.sh` to build,
and `build.sh --save` to write the changes back to `rs2.patch` before
committing. build.sh refuses to unpack over edits not saved.

Programs: `cc64 -o PROG.EXE --pm -I target/mesa64/include prog.c
target/mesa64/EGL.DLL` (userland64/c/samples/gldemo64.c).
