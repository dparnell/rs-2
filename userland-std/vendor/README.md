# crates.io crates with rs2 changes

`[patch.crates-io]` in userland-std/Cargo.toml uses these instead of the
published crates. Each is the crate as published (licences in their
directories), with rs2's changes marked `rs2`: `grep -rn rs2 vendor`.

- `raw-window-handle` 0.6.2 (MIT OR Apache-2.0 OR Zlib): OS/2
  Presentation Manager handles, `RawWindowHandle::Os2Pm(Os2PmWindowHandle
  { hwnd })` and `RawDisplayHandle::Os2Pm` (src/os2.rs). Both enums are
  `#[non_exhaustive]`, so crates that match on them build unchanged.
- `wgpu-hal` 30.0.2 (MIT OR Apache-2.0), without its examples: the Vulkan
  backend asks for VK_RS2_pm_surface (rs2's Vulkan extension, VULKAN.DLL,
  docs/GPU.md) when the driver has it and makes surfaces on `Os2Pm`
  window handles with vkCreatePMSurfaceRS2 (src/vulkan/instance.rs).

`wgpu-hal-rs2.py WGPU_HAL_DIR` makes the wgpu-hal change in any copy (it
handles wgpu-hal 29 and 30): userland64/webgpu/build.sh uses it for the
wgpu-hal of WEBGPU.DLL's wgpu-native. When wgpu is updated, copy the new
wgpu-hal from the cargo registry and run it there.
