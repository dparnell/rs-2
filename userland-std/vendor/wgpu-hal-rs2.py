#!/usr/bin/env python3
"""Applies rs2's change to a wgpu-hal source tree (README.md): the Vulkan
backend asks for VK_RS2_pm_surface and makes surfaces on OS/2 PM window
handles. Used for vendor/wgpu-hal (wgpu 30) and for the wgpu-hal that
WEBGPU.DLL's wgpu-native uses (userland64/webgpu/build.sh).

    wgpu-hal-rs2.py WGPU_HAL_DIR
"""
import sys

path = sys.argv[1] + '/src/vulkan/instance.rs'
s = open(path).read()
if 'RS2_PM_SURFACE_NAME' in s:
    sys.exit(0)


def ed(a, b):
    global s
    if a not in s:
        sys.exit(f'wgpu-hal-rs2.py: {path}: cannot find {a[:60]!r}')
    s = s.replace(a, b, 1)


ed('''        if cfg!(target_os = "android") {
            // VK_KHR_android_surface''', '''        // rs2: VK_RS2_pm_surface, OS/2 PM windows (rs2's VULKAN.DLL)
        extensions.push(RS2_PM_SURFACE_NAME);
        if cfg!(target_os = "android") {
            // VK_KHR_android_surface''')
ed('''    pub(super) fn create_surface_from_vk_surface_khr(''', '''    /// rs2: a surface on an OS/2 Presentation Manager window
    /// (VK_RS2_pm_surface, userland-std/vendor/README.md).
    fn create_surface_from_pm_window(&self, hwnd: u32) -> Result<super::Surface, crate::InstanceError> {
        if !self.shared.extensions.contains(&RS2_PM_SURFACE_NAME) {
            return Err(crate::InstanceError::new(String::from(
                "Vulkan driver does not support VK_RS2_pm_surface",
            )));
        }
        let instance = self.shared.raw.handle();
        let Some(f) = (unsafe { self.shared.entry.get_instance_proc_addr(instance, c"vkCreatePMSurfaceRS2".as_ptr()) }) else {
            return Err(crate::InstanceError::new(String::from("vkCreatePMSurfaceRS2 not found")));
        };
        let create: PfnCreatePmSurfaceRs2 = unsafe { core::mem::transmute(f) };
        let info = PmSurfaceCreateInfoRs2 {
            s_type: vk::StructureType::from_raw(1_000_998_000),
            p_next: core::ptr::null(),
            flags: 0,
            hwnd,
        };
        let mut surface = vk::SurfaceKHR::null();
        let r = unsafe { create(instance, &info, core::ptr::null(), &mut surface) };
        if r != vk::Result::SUCCESS {
            return Err(crate::InstanceError::new(format!("vkCreatePMSurfaceRS2 failed: {r:?}")));
        }
        Ok(self.create_surface_from_vk_surface_khr(surface, None))
    }

    pub(super) fn create_surface_from_vk_surface_khr(''')
# wgpu-hal 29's create_surface_from_vk_surface_khr takes no window handle.
if 'hwnd: Option<crate::vulkan::swapchain::WindowHandle>' not in s:
    ed("""        Ok(self.create_surface_from_vk_surface_khr(surface, None))
    }

    pub(super) fn create_surface_from_vk_surface_khr(""", """        Ok(self.create_surface_from_vk_surface_khr(surface))
    }

    pub(super) fn create_surface_from_vk_surface_khr(""")
ed('''            (Rwh::AndroidNdk(handle), _) => {
                self.create_surface_android(handle.a_native_window.as_ptr())
            }''', '''            (Rwh::AndroidNdk(handle), _) => {
                self.create_surface_android(handle.a_native_window.as_ptr())
            }
            // rs2
            (Rwh::Os2Pm(handle), _) => self.create_surface_from_pm_window(handle.hwnd.get()),''')
s += '''
// rs2: VK_RS2_pm_surface, which ash does not know (vulkan_rs2.h in rs2's
// Mesa).
const RS2_PM_SURFACE_NAME: &CStr = c"VK_RS2_pm_surface";

#[repr(C)]
struct PmSurfaceCreateInfoRs2 {
    s_type: vk::StructureType,
    p_next: *const c_void,
    flags: u32,
    hwnd: u32,
}

type PfnCreatePmSurfaceRs2 = unsafe extern "system" fn(
    vk::Instance,
    *const PmSurfaceCreateInfoRs2,
    *const vk::AllocationCallbacks<'static>,
    *mut vk::SurfaceKHR,
) -> vk::Result;
'''
open(path, 'w').write(s)
