//! RS2API 710-712: one program interface for every GPU's 3D acceleration,
//! as the kernel has one driver class for them (`ddk::gpu3d`):
//!
//! | Ord | Call |
//! |---|---|
//! | 710 | Rs2GpuOpen(PULONG phgpu): a handle on the GPU there is |
//! | 711 | Rs2GpuClose(ULONG hgpu) |
//! | 712 | Rs2GpuIoctl(ULONG hgpu, ULONG request, PVOID arg) |
//!
//! The requests are the GPU vendor's Linux DRM requests, so that Mesa's
//! winsys for it sits on them as on `drmIoctl`: virtio-gpu's
//! (`DRM_VIRTGPU_*`, `api::gpu`), Intel's (`DRM_I915_*`, `api::gpu_i915`)
//! VMware's (`DRM_VMW_*`, `api::svga`) or nouveau's (`DRM_NOUVEAU_*`,
//! `api::gpu_nouveau`). One request is the same on
//! every handle:
//!
//! | Request | Structure | Does |
//! |---|---|---|
//! | 0xF0 GET_DRIVER | ULONG out | 1 Intel (i915), 2 VMware (vmwgfx), 3 virtio-gpu (virtgpu), 4 NVIDIA (nouveau) |
//!
//! 713-715 (Rs2SvgaOpen, Rs2SvgaClose, Rs2SvgaIoctl, the VMware calls
//! before there was one interface) are the same calls; 713 opens only a
//! VMware GPU.
//!
//! Handles say whose they are: virtio-gpu's are below
//! [`super::svga::HANDLE_BASE`], VMware's from there, Intel's from
//! [`super::gpu_i915::HANDLE_BASE`] and NVIDIA's from
//! [`super::gpu_nouveau::HANDLE_BASE`].

use super::{err, Ctx};
use crate::ddk::gpu3d;

/// The request every handle takes.
const GET_DRIVER: u32 = 0xF0;

/// Rs2GpuOpen(PULONG phgpu).
pub fn open(c: &mut Ctx) -> u32 {
    match gpu3d::kind() {
        Some(rs2_ddk::GPU3D_VIRGL) => super::gpu::open(c),
        Some(rs2_ddk::GPU3D_INTEL) => super::gpu_i915::open(c),
        Some(rs2_ddk::GPU3D_VMWARE) => super::svga::open(c),
        Some(rs2_ddk::GPU3D_NVIDIA) => super::gpu_nouveau::open(c),
        _ => err::NOT_SUPPORTED,
    }
}

/// Rs2SvgaOpen(PULONG phsvga): a VMware GPU's handle only.
pub fn open_svga(c: &mut Ctx) -> u32 {
    if gpu3d::kind() == Some(rs2_ddk::GPU3D_VMWARE) { super::svga::open(c) } else { err::NOT_SUPPORTED }
}

/// Whose a handle is: the `GPU3D_*` kind of the interface it belongs to.
fn owner(h: u32) -> u32 {
    if super::gpu_nouveau::is_handle(h) {
        rs2_ddk::GPU3D_NVIDIA
    } else if super::gpu_i915::is_handle(h) {
        rs2_ddk::GPU3D_INTEL
    } else if super::svga::is_handle(h) {
        rs2_ddk::GPU3D_VMWARE
    } else {
        rs2_ddk::GPU3D_VIRGL
    }
}

/// Rs2GpuClose(ULONG hgpu).
pub fn close(c: &mut Ctx) -> u32 {
    match owner(c.arg(0)) {
        rs2_ddk::GPU3D_INTEL => super::gpu_i915::close(c),
        rs2_ddk::GPU3D_VMWARE => super::svga::close(c),
        rs2_ddk::GPU3D_NVIDIA => super::gpu_nouveau::close(c),
        _ => super::gpu::close(c),
    }
}

/// Rs2GpuIoctl(ULONG hgpu, ULONG request, PVOID arg).
pub fn ioctl(c: &mut Ctx) -> u32 {
    let (h, req) = (c.arg(0), c.arg(1));
    let kind = owner(h);
    if req == GET_DRIVER {
        let mine = match kind {
            rs2_ddk::GPU3D_INTEL => super::gpu_i915::owns(h, c.process.pid),
            rs2_ddk::GPU3D_VMWARE => super::svga::owns(h, c.process.pid),
            rs2_ddk::GPU3D_NVIDIA => super::gpu_nouveau::owns(h, c.process.pid),
            _ => super::gpu::owns(h, c.process.pid),
        };
        if !mine {
            return err::INVALID_HANDLE;
        }
        return if c.uwrite_u32(c.uptr(2), kind) { 0 } else { err::INVALID_PARAMETER };
    }
    match kind {
        rs2_ddk::GPU3D_INTEL => super::gpu_i915::ioctl(c),
        rs2_ddk::GPU3D_VMWARE => super::svga::ioctl(c),
        rs2_ddk::GPU3D_NVIDIA => super::gpu_nouveau::ioctl(c),
        _ => super::gpu::ioctl(c),
    }
}

/// A process ended: its handles go, whatever GPU they are on.
pub fn process_ended(pid: u32) {
    super::gpu::process_ended(pid);
    super::svga::process_ended(pid);
    super::gpu_i915::process_ended(pid);
    super::gpu_nouveau::process_ended(pid);
}
