# WEBGPU.DLL: webgpu.h on rs2

See docs/GPU.md. `C:\RS2\DLL64\WEBGPU.DLL` is wgpu-native (MIT OR
Apache-2.0, https://github.com/gfx-rs/wgpu-native) built as a 64-bit rs2
DLL: the standard `webgpu.h` C API (and wgpu-native's `wgpu.h`) on wgpu,
drawing through its Vulkan backend on VULKAN.DLL.

- `build.sh`: clones wgpu-native (tag and commit in the script, with the
  webgpu-headers submodule) into `work/webgpu/wgpu-native`, applies
  `rs2.patch`, fetches the wgpu-hal it uses from crates.io into
  `work/webgpu/wgpu-hal` and applies rs2's change
  (userland-std/vendor/wgpu-hal-rs2.py), and builds it from userland-std
  (its `.cargo/config.toml` links rs2 modules; rs2libc is its C library,
  docs/STD64.md). bindgen reads webgpu.h with the host's libclang and
  userland64/include. Results: `target/webgpu64` (WEBGPU.DLL,
  `include/webgpu/{webgpu.h,wgpu.h}`). `cargo xtask build` puts WEBGPU.DLL
  and WGPUC64.EXE on the boot volume when it is there.
- `rs2.patch`: the library is `webgpu` (module WEBGPU), a cdylib with the
  Vulkan backend and WGSL, SPIR-V and GLSL; rs2libc is linked in; raw-
  window-handle and wgpu-hal come from the patched copies; and
  `WGPUSurfaceSourceOS2PMWindowRS2` (sType
  `WGPUSType_SurfaceSourceOS2PMWindowRS2`, 0x00030100 in wgpu-native's
  range), chained in `WGPUSurfaceDescriptor`, makes a surface on a PM
  window (`hwnd`).

Working on wgpu-native: edit `work/webgpu/wgpu-native` (a git checkout),
run `build.sh`, and `build.sh --save` before committing.

Programs: `cc64 -o PROG.EXE --pm -I target/webgpu64/include prog.c
target/webgpu64/WEBGPU.DLL` (userland64/c/samples/wgpuc64.c).
