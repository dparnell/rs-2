//! rs2 driver development kit: the interface between the kernel and
//! loadable kernel modules (`.KMD` files). See docs/MODULES.md.
//!
//! Everything that crosses the boundary is C ABI: `#[repr(C)]` structures
//! and `extern "C"` functions, so a module keeps working with kernels built
//! by other compiler versions as long as the interface's major version
//! matches.
//!
//! - The shared part (always built, used by the kernel too): version
//!   numbers, the structures ([`PciDevice`], [`NicOps`], [`AudioOutOps`],
//!   [`ModuleInfo`],
//!   ...) and, in [`sig`], the type of every function the kernel exports.
//!   The kernel checks its exports against [`sig`] at compile time.
//! - The module part (feature `module`, on the kernel's target only): the
//!   exports as imports ([`sys`]), `#[global_allocator]` and
//!   `#[panic_handler]` forwarding to the kernel, and safe wrappers
//!   ([`log!`], [`pci`], [`dma`], [`irq`], [`sync`], [`net`], ...).
//!
//! **Versioning.** [`DDK_MAJOR`] changes when anything already offered
//! changes or goes away; [`DDK_MINOR`] when something is added (an export,
//! or a field at the end of a structure that starts with its own size).
//! The kernel loads a module whose major version equals its own and whose
//! minor version is not newer.

#![cfg_attr(not(test), no_std)]
#![allow(clippy::missing_safety_doc)]

use core::ffi::c_void;

#[cfg(all(feature = "module", target_os = "none"))]
extern crate alloc;

/// Interface version: incompatible changes.
pub const DDK_MAJOR: u16 = 2;
/// Interface version: additions.
pub const DDK_MINOR: u16 = 7;

/// Both version numbers in one word, as [`sig::ddk_version`] returns them.
pub const fn version_word(major: u16, minor: u16) -> u32 {
    (major as u32) << 16 | minor as u32
}

/// Whether a kernel offering `kernel` can load a module built for
/// `module` (both as `(major, minor)`).
pub const fn compatible(kernel: (u16, u16), module: (u16, u16)) -> bool {
    kernel.0 == module.0 && module.1 <= kernel.1
}

// ---------------------------------------------------------------------
// Shared structures.

/// A PCI function, as the kernel hands it to a module's probe entry.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciDevice {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    /// The interrupt line from configuration space (legacy; INTx routing
    /// goes through [`sig::ddk_irq_setup`]).
    pub irq: u8,
    pub vendor: u16,
    pub device: u16,
    pub class: u8,
    pub subclass: u8,
    pub progif: u8,
    pub _reserved: u8,
}

/// Which PCI functions a module drives: by vendor and device ID, by class,
/// or both.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciMatch {
    /// [`PciMatch::ANY`] for any.
    pub vendor: u16,
    /// [`PciMatch::ANY`] for any.
    pub device: u16,
    pub class: u8,
    pub subclass: u8,
    pub progif: u8,
    /// Which of class (1), subclass (2), programming interface (4) must
    /// match.
    pub class_mask: u8,
}

impl PciMatch {
    pub const ANY: u16 = 0xffff;

    /// One vendor and device ID.
    pub const fn id(vendor: u16, device: u16) -> Self {
        Self { vendor, device, class: 0, subclass: 0, progif: 0, class_mask: 0 }
    }

    /// A class and subclass, any programming interface.
    pub const fn class(class: u8, subclass: u8) -> Self {
        Self { vendor: Self::ANY, device: Self::ANY, class, subclass, progif: 0, class_mask: 3 }
    }

    /// A class, subclass and programming interface.
    pub const fn class_progif(class: u8, subclass: u8, progif: u8) -> Self {
        Self { vendor: Self::ANY, device: Self::ANY, class, subclass, progif, class_mask: 7 }
    }

    pub fn matches(&self, d: &PciDevice) -> bool {
        (self.vendor == Self::ANY || self.vendor == d.vendor)
            && (self.device == Self::ANY || self.device == d.device)
            && (self.class_mask & 1 == 0 || self.class == d.class)
            && (self.class_mask & 2 == 0 || self.subclass == d.subclass)
            && (self.class_mask & 4 == 0 || self.progif == d.progif)
    }
}

/// `ModuleInfo::magic`: "RS2M".
pub const MODULE_MAGIC: u32 = u32::from_le_bytes(*b"RS2M");

/// What a module tells the kernel about itself: a static named
/// `rs2_module` (the [`module!`] macro writes it).
#[repr(C)]
#[derive(Debug)]
pub struct ModuleInfo {
    /// [`MODULE_MAGIC`].
    pub magic: u32,
    /// The DDK version the module was built against.
    pub major: u16,
    pub minor: u16,
    /// `size_of::<ModuleInfo>()` of that version.
    pub size: u32,
    pub _reserved: u32,
    /// The module's name (UTF-8, not terminated).
    pub name: *const u8,
    pub name_len: usize,
    /// Called once after loading, with the rest of its CONFIG.SYS line.
    /// 0 is success; anything else and the module is not used.
    pub init: Option<unsafe extern "C" fn(args: *const u8, args_len: usize) -> i32>,
    /// The PCI functions [`ModuleInfo::probe`] is offered.
    pub pci_ids: *const PciMatch,
    pub pci_count: usize,
    /// Set up one matching PCI function: [`PROBE_TAKEN`] if the module now
    /// drives it, [`PROBE_DECLINED`] to leave it to another driver.
    pub probe: Option<unsafe extern "C" fn(dev: *const PciDevice) -> i32>,
    /// DDK 1.2. Unloading, first part: stop the hardware (no more
    /// interrupts or DMA) and tell the module's threads to end. The
    /// kernel calls nothing in the module any more from now on but its
    /// interrupt handlers (until the device is quiet) and
    /// [`ModuleInfo::cleanup`]. None: the module cannot be unloaded.
    pub exit: Option<unsafe extern "C" fn()>,
    /// DDK 1.2. Unloading, last part, once its threads have returned and
    /// its interrupt handlers are gone: free what is left (the objects it
    /// registered with the kernel, DMA memory). Then the image goes.
    pub cleanup: Option<unsafe extern "C" fn()>,
}

/// `ModuleInfo::size` of DDK 1.0 and 1.1 modules (no `exit`).
pub const MODULE_INFO_SIZE_1_0: u32 = 64;

// The descriptor is a static in a module: its pointers are to the module's
// own read-only data.
unsafe impl Sync for ModuleInfo {}

/// `ModuleInfo::probe`: the module drives the device.
pub const PROBE_TAKEN: i32 = 0;
/// `ModuleInfo::probe`: the device is not the module's after all.
pub const PROBE_DECLINED: i32 = 1;

/// An interrupt handler; `ctx` is what was given to
/// [`sig::ddk_irq_setup`]. Runs in interrupt context.
pub type IrqHandler = unsafe extern "C" fn(ctx: usize);

/// [`sig::ddk_irq_setup`]: kinds of interrupt to try, in this order.
/// `IRQ_WANT_MSIX` takes MSI when the device has no MSI-X.
pub const IRQ_WANT_MSIX: u32 = 1;
pub const IRQ_WANT_MSI: u32 = 2;
pub const IRQ_WANT_INTX: u32 = 4;

/// `IrqInfo::kind`.
pub const IRQ_NONE: u32 = 0;
pub const IRQ_MSI: u32 = 1;
pub const IRQ_MSIX: u32 = 2;
pub const IRQ_INTX: u32 = 3;

/// What [`sig::ddk_irq_setup`] set up.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrqInfo {
    /// `IRQ_MSI`, `IRQ_MSIX`, `IRQ_INTX` or `IRQ_NONE`.
    pub kind: u32,
    /// The vector (MSI, MSI-X) or the GSI (INTx).
    pub number: u32,
}

/// [`NicOps::receive`] hands each received frame (without FCS) to this.
pub type RxSink = unsafe extern "C" fn(sink_ctx: *mut c_void, frame: *const u8, len: usize);

/// A network adapter's operations, registered with
/// [`sig::ddk_net_register`]. `ctx` is the module's own pointer. The rules
/// of the kernel's `net::Nic` trait apply: [`NicOps::rx_pending`] is called
/// from the timer interrupt and must not block or spin on a lock.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NicOps {
    /// `size_of::<NicOps>()` of the module's DDK version.
    pub size: usize,
    /// Write the adapter's name ("pcnet Am79C973 00:03.0") into `buf`;
    /// returns its length (at most `cap`).
    pub name: unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize,
    /// Write the 6-byte MAC address to `out`.
    pub mac: unsafe extern "C" fn(ctx: *mut c_void, out: *mut u8),
    pub link_up: unsafe extern "C" fn(ctx: *mut c_void) -> bool,
    pub mtu: unsafe extern "C" fn(ctx: *mut c_void) -> usize,
    /// Queue a frame (without FCS); false if the transmit ring is full.
    pub send: unsafe extern "C" fn(ctx: *mut c_void, frame: *const u8, len: usize) -> bool,
    /// Hand every received frame to `sink`; returns how many there were.
    pub receive: unsafe extern "C" fn(ctx: *mut c_void, sink: RxSink, sink_ctx: *mut c_void) -> usize,
    pub rx_pending: unsafe extern "C" fn(ctx: *mut c_void) -> bool,
    /// The adapter interrupts on receive (and calls
    /// [`sig::ddk_net_kick`]): the timer need not poll it.
    pub interrupt_driven: unsafe extern "C" fn(ctx: *mut c_void) -> bool,
    /// The adapter was removed.
    pub gone: unsafe extern "C" fn(ctx: *mut c_void) -> bool,
}

/// Frames in a sound driver's rings (16-bit stereo: 4 bytes each). The
/// mixer fills the output ring this far around, and reads the input ring
/// the same way.
pub const AUDIO_RING_FRAMES: usize = 16384;
/// Recording sources ([`AudioInOps::sources`], `set_source`).
pub const AUDIO_SOURCE_LINE: u32 = 1;
pub const AUDIO_SOURCE_MIC: u32 = 2;

/// A sound output, registered with [`sig::ddk_audio_register`]: a ring of
/// [`AUDIO_RING_FRAMES`] interleaved 16-bit stereo frames the hardware
/// plays in a loop. The kernel's mixer calls these from the timer
/// interrupt, with its lock held: none may block.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AudioOutOps {
    /// `size_of::<AudioOutOps>()` of the module's DDK version.
    pub size: usize,
    /// The ring (stays at this address for good).
    pub ring: unsafe extern "C" fn(ctx: *mut c_void) -> *mut i16,
    /// The frame the hardware plays next.
    pub position: unsafe extern "C" fn(ctx: *mut c_void) -> usize,
    pub running: unsafe extern "C" fn(ctx: *mut c_void) -> bool,
    /// Frames per second.
    pub rate: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    /// Play the ring from frame 0 (the mixer has filled it).
    pub start: unsafe extern "C" fn(ctx: *mut c_void),
    pub stop: unsafe extern "C" fn(ctx: *mut c_void),
    /// The driver's registers as text, for the log; returns the length.
    pub diag: unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize,
}

/// A sound input: a ring of [`AUDIO_RING_FRAMES`] 16-bit stereo frames
/// the hardware records into in a loop. Rules as for [`AudioOutOps`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AudioInOps {
    /// `size_of::<AudioInOps>()` of the module's DDK version.
    pub size: usize,
    pub ring: unsafe extern "C" fn(ctx: *mut c_void) -> *const i16,
    /// The frame the hardware records next.
    pub position: unsafe extern "C" fn(ctx: *mut c_void) -> usize,
    pub running: unsafe extern "C" fn(ctx: *mut c_void) -> bool,
    pub rate: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    /// Record into the ring from frame 0.
    pub start: unsafe extern "C" fn(ctx: *mut c_void),
    pub stop: unsafe extern "C" fn(ctx: *mut c_void),
    /// The [`AUDIO_SOURCE_LINE`] and [`AUDIO_SOURCE_MIC`] bits it has.
    pub sources: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    /// Record from `source` (0: the current one again, or the closest it
    /// has); returns the source taken.
    pub set_source: unsafe extern "C" fn(ctx: *mut c_void, source: u32) -> u32,
    pub diag: unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize,
}

/// A disk or CD drive, registered with [`sig::ddk_block_register`]: the
/// kernel's `fs::block::BlockDev`. Called from threads (the file systems
/// and the block cache), possibly several at once: a driver serialises
/// its own hardware. Errors are OS/2 error codes (`BLOCK_ERROR_*`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BlockOps {
    /// `size_of::<BlockOps>()` of the module's DDK version.
    pub size: usize,
    /// Bytes per sector (512, 2048, 4096).
    pub sector_size: unsafe extern "C" fn(ctx: *mut c_void) -> usize,
    pub sector_count: unsafe extern "C" fn(ctx: *mut c_void) -> u64,
    /// Read `len` bytes (whole sectors) from sector `lba`; 0 or an error.
    pub read: unsafe extern "C" fn(ctx: *mut c_void, lba: u64, buf: *mut u8, len: usize) -> u32,
    pub write: unsafe extern "C" fn(ctx: *mut c_void, lba: u64, buf: *const u8, len: usize) -> u32,
    /// Commit the device's volatile write cache.
    pub flush: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
}

/// OS/2 error codes: ERROR_READ_FAULT, ERROR_WRITE_FAULT, ERROR_NOT_READY.
pub const BLOCK_ERROR_READ: u32 = 30;
pub const BLOCK_ERROR_WRITE: u32 = 29;
pub const BLOCK_ERROR_NOT_READY: u32 = 21;
/// ERROR_SECTOR_NOT_FOUND: outside the medium.
pub const BLOCK_ERROR_NOT_FOUND: u32 = 27;

/// A framebuffer: linear, 32 bits per pixel (the layout of the boot
/// loader's).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Framebuffer {
    /// Physical address of the first pixel.
    pub base: u64,
    /// Bytes from `base` that belong to it.
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels per scan line.
    pub stride: u32,
    /// [`FB_RGBX`] or [`FB_BGRX`].
    pub format: u32,
}

/// Red in the low byte of a pixel.
pub const FB_RGBX: u32 = 0;
/// Blue in the low byte of a pixel.
pub const FB_BGRX: u32 = 1;

/// A display adapter (DDK 1.3), for mode changes (`VIDEO=`, the display
/// settings) and Presentation Manager. The kernel keeps drawing into the
/// framebuffer [`set_mode`](DisplayOps::set_mode) returns. `update`,
/// `define_cursor` and `move_cursor` are optional (null): `update` for
/// adapters that do not show the framebuffer by themselves, the cursor for
/// a hardware pointer. `update` and `move_cursor` are called from the
/// timer interrupt: they must not wait.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DisplayOps {
    /// `size_of::<DisplayOps>()` of the module's DDK version.
    pub size: usize,
    /// Fill `out` with up to `max` modes (width, height) the adapter can
    /// show; returns how many.
    pub modes: unsafe extern "C" fn(ctx: *mut c_void, out: *mut [u32; 2], max: usize) -> usize,
    /// Switch to `width` x `height`, 32 bits per pixel, and describe the
    /// new framebuffer in `fb`. False if it cannot.
    pub set_mode: unsafe extern "C" fn(ctx: *mut c_void, width: u32, height: u32, fb: *mut Framebuffer) -> bool,
    /// The memory PM may map (`phys`, `size`): the video memory from the
    /// framebuffer's start, enough for the largest mode. False: none (PM
    /// draws into a back buffer the kernel copies to the framebuffer).
    pub pm_area: unsafe extern "C" fn(ctx: *mut c_void, phys: *mut u64, size: *mut u64) -> bool,
    /// Show the rectangle (`x`, `y`, `w`, `h`) of the framebuffer; false:
    /// try again later.
    pub update: Option<unsafe extern "C" fn(ctx: *mut c_void, x: u32, y: u32, w: u32, h: u32) -> bool>,
    /// Make `pixels` (0xAARRGGBB, `w` x `h`, hot spot `hx`, `hy`) the
    /// hardware pointer; false if it cannot.
    pub define_cursor: Option<unsafe extern "C" fn(ctx: *mut c_void, w: u32, h: u32, hx: u32, hy: u32, pixels: *const u32) -> bool>,
    /// Put the hardware pointer at (`x`, `y`) (from the top left), or hide it.
    pub move_cursor: Option<unsafe extern "C" fn(ctx: *mut c_void, x: u32, y: u32, visible: bool)>,
    /// DDK 1.5 (optional): the display's own resolution (a panel's), for
    /// a mode change to (0, 0). The kernel reads it only when `size`
    /// covers it.
    pub preferred: Option<unsafe extern "C" fn(ctx: *mut c_void, width: *mut u32, height: *mut u32) -> bool>,
    /// DDK 2.6 (optional): in the current mode, how many of the desktop's
    /// rows, from the top, are on the main screen; the others are on a second
    /// one below it. 0: there is one screen. Asked after each mode change.
    pub main_rows: Option<unsafe extern "C" fn(ctx: *mut c_void) -> u32>,
}

/// `DisplayOps::size` of DDK 1.3 and 1.4 (no `preferred`).
pub const DISPLAY_OPS_SIZE_1_3: usize = 7 * 8;
/// `DisplayOps::size` of DDK 1.5 to 2.5 (no `main_rows`).
pub const DISPLAY_OPS_SIZE_1_5: usize = 8 * 8;

/// What a GPU is ([`GPU3D_Q_INTEL_INFO`]), for programs' 3D drivers (Mesa's
/// device info). Intel's terms: slices, subslices, execution units.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuInfo {
    /// PCI device ID and revision.
    pub device: u16,
    pub rev: u8,
    pub slice_mask: u8,
    /// Enabled subslices (the same in each slice).
    pub subslice_mask: u8,
    /// DDK 2.6: how `eu_mask` is laid out: subslices per slice and EUs per
    /// subslice it has room for. 0: 4 and 8, in 3 slices, as before.
    pub max_subslices: u8,
    pub max_eus: u8,
    pub _reserved: u8,
    /// Enabled EUs: for each slice, for each of its subslices, one bit an
    /// EU in whole bytes ([`GpuInfo::layout`]).
    pub eu_mask: [[u8; 4]; 3],
    pub subslices: u32,
    pub eus: u32,
    /// `GPU_FLIP`.
    pub flags: u32,
    /// Bytes of global GTT.
    pub ggtt_size: u64,
    /// The render engine's timestamp counter, ticks per second.
    pub timestamp_hz: u64,
}

impl GpuInfo {
    /// What `eu_mask` has room for: slices, subslices in each, EUs in each
    /// of those.
    pub const fn layout(&self) -> (u16, u16, u16) {
        if self.max_subslices == 0 || self.max_eus == 0 {
            return (3, 4, 8);
        }
        let bytes = self.max_subslices as u16 * (self.max_eus as u16).div_ceil(8);
        (if bytes > 12 { 0 } else { 12 / bytes }, self.max_subslices as u16, self.max_eus as u16)
    }

    /// `eu_mask` in order.
    pub fn eu_bytes(&self) -> [u8; 12] {
        let mut v = [0; 12];
        for (i, b) in v.iter_mut().enumerate() {
            *b = self.eu_mask[i / 4][i % 4];
        }
        v
    }
}

/// [`GpuInfo::flags`]: the driver runs the display and can page flip
/// ([`Gpu3dOps::flip`]).
pub const GPU_FLIP: u32 = 1;

/// [`Gpu3dOps`] errors (0 is success).
pub const GPU_E_NO_GPU: i32 = 1;
/// The engine did not go idle to take the request.
pub const GPU_E_STUCK: i32 = 2;
/// The request did not finish in time; the engine was reset.
pub const GPU_E_HANG: i32 = 3;
/// The context hung the GPU before and takes no more requests.
pub const GPU_E_BANNED: i32 = 4;
pub const GPU_E_NO_CONTEXT: i32 = 5;
pub const GPU_E_NO_MEMORY: i32 = 6;
/// More commands than one request takes.
pub const GPU_E_TOO_BIG: i32 = 7;
/// [`GPU3D_C_VM_BIND`]: not page aligned, or past the address space.
pub const GPU_E_BAD_ADDRESS: i32 = 8;
/// [`GPU3D_C_VM_BIND`]: overlaps something bound.
pub const GPU_E_BUSY: i32 = 9;

/// [`GPU3D_C_VM_BIND`] cache types.
pub const GPU_CACHE_CACHED: u32 = 0;
pub const GPU_CACHE_UNCACHED: u32 = 1;
/// For scanout.
pub const GPU_CACHE_DISPLAY: u32 = 2;

/// [`GPU_E_NO_GPU`]..: also the errors of [`Gpu3dOps`] (0 is success).
/// The device refused the request.
pub const GPU_E_REFUSED: i32 = 10;
/// The device did not take or finish the request in time.
pub const GPU_E_TIMEOUT: i32 = 11;
/// The device or its driver has no such request or object.
pub const GPU_E_NOT_SUPPORTED: i32 = 12;

/// [`Gpu3dOps::kind`]: Intel's render engine (Gen9: Mesa's iris and anv
/// through `api::gpu_i915`).
pub const GPU3D_INTEL: u32 = 1;
/// VMware's SVGA3D, the DX path of SVGA II (Mesa's svga, `api::svga`).
pub const GPU3D_VMWARE: u32 = 2;
/// virtio-gpu's 3D (virgl and venus contexts, `api::gpu`).
pub const GPU3D_VIRGL: u32 = 3;
/// NVIDIA's GPUs with a GSP (Mesa's NVK through `api::gpu_nouveau`;
/// DDK 2.4).
pub const GPU3D_NVIDIA: u32 = 4;

/// [`Gpu3dOps::flags`]: frames can be shown in place of the framebuffer
/// ([`Gpu3dOps::flip`]).
pub const GPU3D_F_FLIP: u32 = 1;
/// The driver calls [`sig::ddk_gpu3d_signal`] whenever fences signal (from
/// its interrupt), so that waiters may sleep instead of polling.
pub const GPU3D_F_FENCE_IRQ: u32 = 2;

/// [`Gpu3dOps::query`]: [`GpuInfo`] (Intel).
pub const GPU3D_Q_INTEL_INFO: u32 = 1;
/// Engine resets so far, a u32.
pub const GPU3D_Q_RESETS: u32 = 2;
/// The render engine's timestamp counter, a u64.
pub const GPU3D_Q_TIMESTAMP: u32 = 3;
/// [`Svga3dInfo`] (VMware).
pub const GPU3D_Q_SVGA_INFO: u32 = 16;
/// The device capabilities, one u32 each (VMware).
pub const GPU3D_Q_SVGA_DEVCAPS: u32 = 17;
/// [`VirglInfo`].
pub const GPU3D_Q_VIRGL_INFO: u32 = 32;
/// The capability sets the host offers, [`VirglCapset`] each.
pub const GPU3D_Q_VIRGL_CAPSETS: u32 = 33;
/// Capability set `arg & 0xffffffff` at version `arg >> 32`.
pub const GPU3D_Q_VIRGL_CAPSET: u32 = 34;
/// What [`Gpu3dOps::flip`] shows now, a u64 (0: the framebuffer).
pub const GPU3D_Q_FLIPPED: u32 = 48;
/// [`NvidiaInfo`] (DDK 2.4).
pub const GPU3D_Q_NVIDIA_INFO: u32 = 64;
/// Bytes of video memory in use, a u64 (NVIDIA).
pub const GPU3D_Q_NVIDIA_USED: u32 = 65;

/// [`Gpu3dOps::create`] and `destroy`: a context. Intel: on the address
/// space a u64 descriptor names; VMware: a DX context (no descriptor);
/// virgl: [`VirglContext`]; NVIDIA (a channel): [`NvidiaContext`].
pub const GPU3D_O_CONTEXT: u32 = 1;
/// An address space (Intel, NVIDIA; no descriptor).
pub const GPU3D_O_VM: u32 = 2;
/// A memory object over the pages (VMware; the descriptor: u32 bytes).
pub const GPU3D_O_MOB: u32 = 3;
/// A surface bound to a MOB (VMware): [`Svga3dSurfaceCreate`].
pub const GPU3D_O_SURFACE: u32 = 4;
/// A 3D resource backed by the pages (virgl): [`VirglResource`].
pub const GPU3D_O_RESOURCE: u32 = 5;
/// A blob resource (virgl): [`VirglBlob`]; destroyed as a resource.
pub const GPU3D_O_BLOB: u32 = 6;
/// Video memory (NVIDIA; the descriptor: u64 bytes).
pub const GPU3D_O_VIDEO: u32 = 7;

/// [`Gpu3dOps::control`]: pin the clocks up (`id` 1) or not (0) (Intel).
pub const GPU3D_C_RPS_PIN: u32 = 1;
/// Bind pages into address space `id`: [`Gpu3dBind`] (Intel).
pub const GPU3D_C_VM_BIND: u32 = 2;
/// Unbind what is at the u64 address in `arg` from address space `id`.
pub const GPU3D_C_VM_UNBIND: u32 = 3;
/// Whether context `id` was banned for hanging the GPU: a u32 0 or 1
/// (GPU_E_NO_CONTEXT if there is no such context).
pub const GPU3D_C_CONTEXT_BANNED: u32 = 4;
/// Unbind surface `id` from its MOB (VMware).
pub const GPU3D_C_SURFACE_UNBIND: u32 = 5;
/// Attach resource `id` to the context in `arg` (a u32) (virgl).
pub const GPU3D_C_ATTACH: u32 = 6;
pub const GPU3D_C_DETACH: u32 = 7;
/// Map blob resource `id` into the host-visible memory: [`VirglMap`].
pub const GPU3D_C_MAP_BLOB: u32 = 8;
/// Unmap it ([`VirglMap`] as `MAP_BLOB` filled it in).
pub const GPU3D_C_UNMAP_BLOB: u32 = 9;
/// A fenced transfer of resource `id`: [`VirglTransfer`].
pub const GPU3D_C_TRANSFER: u32 = 10;
/// Change what a range of address space `id` shows: [`NvidiaBind`].
pub const GPU3D_C_NVIDIA_BIND: u32 = 11;

/// [`GPU3D_Q_NVIDIA_INFO`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NvidiaInfo {
    pub vendor: u16,
    pub device: u16,
    pub subvendor: u16,
    pub subsystem: u16,
    pub revision: u32,
    /// Bus << 8 | device << 3 | function.
    pub bdf: u32,
    /// As `NV_PMC_BOOT_42` has it: 0x1b6.
    pub chipset: u32,
    /// Graphics clusters, texture clusters in all.
    pub gpcs: u32,
    pub tpcs: u32,
    /// The classes of a graphics channel (3D, compute, inline, 2D, copy)
    /// and of a copy channel (copy); 0: no more.
    pub graphics: [u32; 6],
    pub copy: [u32; 2],
    /// Entries [`Gpu3dOps::submit`] takes at once.
    pub most_pushes: u32,
    pub _reserved: u32,
    /// Bytes of video memory, and of those what programs can have.
    pub memory: u64,
    pub usable: u64,
    /// "GB206", and what NVIDIA sells it as; zero-terminated.
    pub chip: [u8; 16],
    pub name: [u8; 64],
}

/// [`GPU3D_O_CONTEXT`]'s descriptor on NVIDIA.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NvidiaContext {
    /// Its address space.
    pub vm: u64,
    /// `NVIDIA_CONTEXT_*`.
    pub engine: u32,
    pub _reserved: u32,
}

pub const NVIDIA_CONTEXT_GRAPHICS: u32 = 0;
pub const NVIDIA_CONTEXT_COPY: u32 = 1;

/// [`GPU3D_C_NVIDIA_BIND`]'s argument: at `va`, `len` bytes of (the
/// first that is not zero) system memory `pages`, or video memory object
/// `video` from `offset`; else nothing. What was there goes.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NvidiaBind {
    pub va: u64,
    pub len: u64,
    pub pages: *const u64,
    pub n: usize,
    pub video: u64,
    pub offset: u64,
    /// The PTE kind.
    pub kind: u32,
    /// Nothing there: reads give 0, and are no error.
    pub sparse: u32,
}

/// Programs' addresses in an address space are below this (NVIDIA).
pub const NVIDIA_USER_END: u64 = 1 << 39;

/// One entry of [`Gpu3dOps::submit`]'s commands on NVIDIA: `len` bytes of
/// commands at `va` in the channel's address space.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NvidiaPush {
    pub va: u64,
    pub len: u32,
    /// `NVIDIA_PUSH_*`.
    pub flags: u32,
}

/// Read them only when what came before is done.
pub const NVIDIA_PUSH_NO_PREFETCH: u32 = 1;

/// [`GPU3D_C_VM_BIND`]'s argument.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Gpu3dBind {
    pub va: u64,
    pub pages: *const u64,
    pub n: usize,
    /// `GPU_CACHE_*`.
    pub cache: u32,
    pub _reserved: u32,
}

/// [`GPU3D_O_SURFACE`]'s descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Svga3dSurfaceCreate {
    pub surface: Svga3dSurface,
    pub mob: u32,
    pub _reserved: u32,
}

/// [`GPU3D_Q_VIRGL_INFO`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VirglInfo {
    /// `VIRGL_3D`, `VIRGL_CONTEXT_INIT`, `VIRGL_BLOB`.
    pub flags: u32,
    pub capsets: u32,
    /// The host-visible memory blob resources are mapped into (bytes; 0:
    /// none), and the alignment of what is mapped there.
    pub hostmem: u64,
    pub hostmem_align: u64,
}

/// [`VirglInfo::flags`]: 3D (VIRTIO_GPU_F_VIRGL).
pub const VIRGL_3D: u32 = 1;
/// Contexts take a capability set (F_CONTEXT_INIT) and have rings.
pub const VIRGL_CONTEXT_INIT: u32 = 2;
/// Blob resources (F_RESOURCE_BLOB).
pub const VIRGL_BLOB: u32 = 4;

/// One of [`GPU3D_Q_VIRGL_CAPSETS`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VirglCapset {
    pub id: u32,
    pub max_version: u32,
    pub max_size: u32,
    pub _reserved: u32,
}

/// [`GPU3D_O_CONTEXT`] on virgl: capability set (0: the host's default)
/// and a name for the host's logs.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VirglContext {
    pub capset: u32,
    pub name_len: u32,
    pub name: [u8; 64],
}

/// [`GPU3D_O_RESOURCE`]: RESOURCE_CREATE_3D's parameters (Gallium's).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VirglResource {
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub last_level: u32,
    pub nr_samples: u32,
    pub flags: u32,
}

/// [`GPU3D_O_BLOB`]: context (0: guest memory only), where the memory is
/// (1 guest, 2 host, 3 both), VIRTGPU_BLOB_FLAG_*, the context's object
/// and the size.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VirglBlob {
    pub ctx: u32,
    pub blob_mem: u32,
    pub flags: u32,
    pub _reserved: u32,
    pub blob_id: u64,
    pub size: u64,
}

/// [`GPU3D_C_MAP_BLOB`] and [`GPU3D_C_UNMAP_BLOB`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VirglMap {
    pub ctx: u32,
    /// Out: the host's map_info (VIRTIO_GPU_MAP_CACHE_*).
    pub cache: u32,
    pub size: u64,
    /// Out: the physical address, and the offset in the host-visible
    /// memory (UNMAP_BLOB takes it back).
    pub phys: u64,
    pub offset: u64,
}

/// [`GPU3D_C_TRANSFER`]: to the host or from it, the box (x, y, z, w, h,
/// d) of mip `level` and where it is in the backing.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VirglTransfer {
    pub ctx: u32,
    pub to_host: u32,
    pub boxx: [u32; 6],
    pub offset: u64,
    pub level: u32,
    pub stride: u32,
    pub layer_stride: u32,
    pub _reserved: u32,
    /// Out: its fence.
    pub fence: u64,
}

/// A GPU's 3D acceleration (DDK 2.0): the one table every 3D driver
/// registers ([`sig::ddk_gpu3d_register`]), whatever the vendor
/// ([`GPU3D_INTEL`], [`GPU3D_VMWARE`], [`GPU3D_VIRGL`]). The kernel keeps
/// the program interface (RS2API 710-712: handles, the programs' memory,
/// sync objects) and hands the driver physical pages. What every GPU has
/// is here: contexts, command submission, fences on one rising timeline,
/// showing a frame in place of the framebuffer. What a vendor has of its
/// own are objects (`GPU3D_O_*`: address spaces, MOBs, surfaces,
/// resources) made from a descriptor and pages, operations on them
/// (`GPU3D_C_*`) and facts (`GPU3D_Q_*`). Calls come from threads and may
/// wait, except `tick`, `fence_done` and `end_flip` with `from_tick` (the
/// timer interrupt: no waiting, no blocking locks). Errors are `GPU_E_*`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Gpu3dOps {
    /// `size_of::<Gpu3dOps>()` of the module's DDK version.
    pub size: usize,
    /// `GPU3D_INTEL`, `GPU3D_VMWARE` or `GPU3D_VIRGL`.
    pub kind: u32,
    /// `GPU3D_F_*`.
    pub flags: u32,
    /// Copy fact `what` (`GPU3D_Q_*`, with `arg`) into `buf`: its whole
    /// length (which may be more than `cap`), or -1 if there is none.
    pub query: unsafe extern "C" fn(ctx: *mut c_void, what: u32, arg: u64, buf: *mut u8, cap: usize) -> isize,
    /// Timing and clocks since the last call, as text.
    pub stats: unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize,
    /// Every timer tick (the boot processor), if given.
    pub tick: Option<unsafe extern "C" fn(ctx: *mut c_void)>,
    /// Make an object of `kind` from `desc` (`len` bytes) and `n` pages:
    /// its id in `id`.
    pub create: unsafe extern "C" fn(ctx: *mut c_void, kind: u32, desc: *const u8, len: usize, pages: *const u64, n: usize, id: *mut u64) -> i32,
    /// Destroy object `id` of `kind` once the requests before it are done
    /// (memory objects: their pages may be freed when this returns).
    pub destroy: unsafe extern "C" fn(ctx: *mut c_void, kind: u32, id: u64) -> i32,
    /// Operation `op` on object `id`, `arg` (`len` bytes) in and out.
    pub control: unsafe extern "C" fn(ctx: *mut c_void, op: u32, id: u64, arg: *mut u8, len: usize) -> i32,
    /// Queue `len` bytes of commands in `context` (`u64::MAX`: none) on
    /// `ring` (`u32::MAX`: the default): its fence in `fence`.
    pub submit: unsafe extern "C" fn(ctx: *mut c_void, context: u64, ring: u32, cmds: *const u8, len: usize, fence: *mut u64) -> i32,
    /// Whether `fence` and every one before it are done (0 always is).
    pub fence_done: unsafe extern "C" fn(ctx: *mut c_void, fence: u64) -> bool,
    /// Wait up to `ms` (`u64::MAX`: forever) for `fence`: `done` says
    /// whether it is.
    pub fence_wait: unsafe extern "C" fn(ctx: *mut c_void, fence: u64, ms: u64, done: *mut bool) -> i32,
    /// The last fence handed out (`submitted`), or the last one done.
    pub last_fence: unsafe extern "C" fn(ctx: *mut c_void, submitted: bool) -> u64,
    /// Map pages for the display engine to read: their handle (0: none).
    pub scanout_map: unsafe extern "C" fn(ctx: *mut c_void, pages: *const u64, n: usize) -> u64,
    pub scanout_unmap: unsafe extern "C" fn(ctx: *mut c_void, handle: u64, n: usize),
    /// Show the frame `handle` names (a scanout mapping, or a virgl
    /// resource), `w` x `h`, in place of the framebuffer.
    pub flip: unsafe extern "C" fn(ctx: *mut c_void, handle: u64, stride: u32, w: u32, h: u32) -> bool,
    /// The framebuffer back; true if a frame was shown.
    pub end_flip: unsafe extern "C" fn(ctx: *mut c_void, from_tick: bool) -> bool,
    /// Wait until the display no longer shows `bytes` from `handle`; true
    /// if a frame of it was shown (PM repaints).
    pub flip_release: unsafe extern "C" fn(ctx: *mut c_void, handle: u64, bytes: u64) -> bool,
    /// Frames shown so far.
    pub flips: unsafe extern "C" fn(ctx: *mut c_void) -> u64,
}

/// An input device (DDK 1.3): a keyboard, a pointing device or both
/// ([`INPUT_KEYBOARD`], [`INPUT_POINTER`] in `kinds`). Its events go to
/// [`sig::ddk_input_key`], [`sig::ddk_input_pointer`] and
/// [`sig::ddk_input_pointer_abs`] with the handle
/// [`sig::ddk_input_register`] returned.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InputOps {
    /// `size_of::<InputOps>()` of the module's DDK version.
    pub size: usize,
    pub kinds: u32,
    /// The lock keys changed (a keyboard): bit 0 Num Lock, 1 Caps Lock,
    /// 2 Scroll Lock. Called from the timer interrupt: must not wait.
    pub set_leds: unsafe extern "C" fn(ctx: *mut c_void, leds: u8),
    /// DDK 2.2. A pointer that signals through the PS/2 mouse port
    /// (VMware's absolute pointer, whose host raises IRQ 12 with dummy
    /// PS/2 packets): the port is set up and taking interrupts. Called
    /// once, from a thread: when the kernel's PS/2 mouse starts, or at
    /// registration if it already has. None: not such a device. Only the
    /// first device with one is used.
    pub aux_ready: Option<unsafe extern "C" fn(ctx: *mut c_void)>,
    /// DDK 2.2. A PS/2 mouse interrupt, before the kernel reads the byte
    /// (in the interrupt: must not wait). The device hands its events to
    /// the `ddk_input_*` calls and answers its buttons held (bits 0-2)
    /// plus [`AUX_TAKEN`] when it had events, which makes the kernel drop
    /// the PS/2 packet under way; 0 while it is not active.
    pub aux_interrupt: Option<unsafe extern "C" fn(ctx: *mut c_void) -> u32>,
}

/// The size of a DDK 1.3 [`InputOps`], which ends before `aux_ready`.
pub const INPUT_OPS_SIZE_1_3: usize = 3 * 8;

/// [`InputOps::aux_interrupt`]: the device had events for this interrupt.
pub const AUX_TAKEN: u32 = 0x100;

pub const INPUT_KEYBOARD: u32 = 1;
pub const INPUT_POINTER: u32 = 2;
/// DDK 2.3. A touch screen: its contacts go to [`sig::ddk_input_touch`]
/// (registered with [`INPUT_POINTER`] too, so that there is a pointer).
pub const INPUT_TOUCH: u32 = 4;

/// [`sig::ddk_input_touch`]'s pressure for devices that report none: a
/// contact is pressed as hard as can be.
pub const TOUCH_FULL_PRESSURE: u32 = 255;

/// Pointer buttons ([`sig::ddk_input_pointer`]).
pub const BUTTON_LEFT: u8 = 1;
pub const BUTTON_RIGHT: u8 = 2;
pub const BUTTON_MIDDLE: u8 = 4;

/// A wireless network (DDK 1.6): the fixed fields of a beacon or probe
/// response and its elements as received. Found by a scan, and handed back
/// to join it; each side parses the elements itself.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WlanBss {
    pub bssid: [u8; 6],
    /// Used when the elements do not name the channel.
    pub channel: u8,
    /// Signal strength in dBm.
    pub rssi: i8,
    pub capability: u16,
    pub beacon_interval: u16,
    pub _reserved: u32,
    pub ies: *const u8,
    pub ies_len: usize,
}

/// A key for a full-MAC chip to install (DDK 1.6).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WlanKey {
    /// The access point (pairwise) or ff:ff:ff:ff:ff:ff (group).
    pub peer: [u8; 6],
    pub pairwise: bool,
    /// The first group key since association.
    pub first: bool,
    pub index: u8,
    pub _reserved: [u8; 7],
    /// The receive sequence counter to start from (group keys).
    pub rsc: u64,
    /// 16 bytes CCMP, 32 bytes TKIP.
    pub key: *const u8,
    pub key_len: usize,
}

/// The outcome of a WLAN operation (DDK 1.6): [`WLAN_OK`] or a
/// `WLAN_E_*` code, with text (a firmware path, what timed out or was
/// refused, a description) and, for [`WLAN_E_REFUSED`], the chip's result
/// code in `detail`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WlanResult {
    pub code: u32,
    pub detail: u32,
    pub len: u32,
    pub text: [u8; 116],
}

impl WlanResult {
    pub const OK: WlanResult = WlanResult { code: WLAN_OK, detail: 0, len: 0, text: [0; 116] };

    /// `code` with `text` (cut at a character boundary).
    pub fn new(code: u32, detail: u32, text: &str) -> WlanResult {
        let mut r = WlanResult { code, detail, ..WlanResult::OK };
        let mut n = text.len().min(r.text.len());
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        r.text[..n].copy_from_slice(&text.as_bytes()[..n]);
        r.len = n as u32;
        r
    }

    pub fn text(&self) -> &str {
        let b = &self.text[..(self.len as usize).min(self.text.len())];
        match core::str::from_utf8(b) {
            Ok(s) => s,
            Err(e) => core::str::from_utf8(&b[..e.valid_up_to()]).unwrap_or(""),
        }
    }
}

pub const WLAN_OK: u32 = 0;
/// The adapter is not up (yet, or it failed to start).
pub const WLAN_E_NOT_READY: u32 = 1;
/// A firmware file is missing (text: its path).
pub const WLAN_E_NO_FIRMWARE: u32 = 2;
/// The chip did not answer in time (text: what).
pub const WLAN_E_TIMEOUT: u32 = 3;
/// The chip refused a command (text: which; detail: its result code).
pub const WLAN_E_REFUSED: u32 = 4;
/// Anything else (text: what).
pub const WLAN_E_FAILED: u32 = 5;
pub const WLAN_E_UNSUPPORTED: u32 = 6;

/// [`WlanOps::caps`] bits.
pub const WLAN_CAP_2GHZ: u32 = 1;
pub const WLAN_CAP_5GHZ: u32 = 2;
/// The firmware does the 802.11 MAC work: scan, association, encryption.
pub const WLAN_CAP_FULL_MAC: u32 = 4;

/// [`WlanEventSink`] kinds: a received Ethernet II frame (EAPOL
/// included) in `data`; the association ended (`detail` the 802.11
/// reason, `data` why, as text); another firmware event (`detail` its
/// code, logged).
pub const WLAN_EVENT_FRAME: u32 = 1;
pub const WLAN_EVENT_DISCONNECTED: u32 = 2;
pub const WLAN_EVENT_OTHER: u32 = 3;

/// Takes one network a scan found.
pub type WlanBssSink = unsafe extern "C" fn(sink_ctx: *mut c_void, bss: *const WlanBss);
/// Takes one event ([`WLAN_EVENT_FRAME`], ...).
pub type WlanEventSink = unsafe extern "C" fn(sink_ctx: *mut c_void, kind: u32, detail: u32, data: *const u8, len: usize);

/// A WiFi chip (DDK 1.6), as the kernel's WiFi layer drives it: the layer
/// brings it up on its own thread once the boot volume is there (the
/// firmware is a file), scans, runs the connection manager and the WPA2
/// supplicant, and makes it a network interface. The calls that may take
/// a while (`start`, `scan`, `connect`, `set_key`, `set_power_save`) run
/// on that thread or a program's, one at a time; they may sleep.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanOps {
    /// `size_of::<WlanOps>()` of the module's DDK version.
    pub size: usize,
    /// "88W8897 02:00.0".
    pub name: unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize,
    /// `WLAN_CAP_*` bits.
    pub caps: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    /// The station address (known once started).
    pub mac: unsafe extern "C" fn(ctx: *mut c_void, out: *mut u8),
    /// Bring the chip up (firmware, initialisation); on success a line
    /// describing it in `info` (its whole length in `info_len`).
    pub start: unsafe extern "C" fn(ctx: *mut c_void, info: *mut u8, cap: usize, info_len: *mut usize, res: *mut WlanResult),
    /// Scan (for `ssid`, or all if it is empty) and hand each network
    /// found to `sink`. Blocks a few seconds.
    pub scan: unsafe extern "C" fn(ctx: *mut c_void, ssid: *const u8, ssid_len: usize, sink: WlanBssSink, sink_ctx: *mut c_void, res: *mut WlanResult),
    /// `key=value` lines for WIFI STATUS; returns their whole length.
    pub diagnostics: unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, cap: usize) -> usize,
    /// Associate with `bss` (found by the last scan), offering `rsn_ie`
    /// (null: an open network); the association ID in `aid`.
    pub connect: unsafe extern "C" fn(ctx: *mut c_void, bss: *const WlanBss, rsn_ie: *const u8, rsn_len: usize, aid: *mut u16, res: *mut WlanResult),
    /// Leave the network.
    pub disconnect: unsafe extern "C" fn(ctx: *mut c_void),
    pub set_power_save: unsafe extern "C" fn(ctx: *mut c_void, on: bool, res: *mut WlanResult),
    pub set_key: unsafe extern "C" fn(ctx: *mut c_void, key: *const WlanKey, res: *mut WlanResult),
    /// Queue an Ethernet II frame; false if there is no room.
    pub send: unsafe extern "C" fn(ctx: *mut c_void, frame: *const u8, len: usize) -> bool,
    /// Wait (up to `ms`) until the frames queued so far are sent.
    pub flush_tx: unsafe extern "C" fn(ctx: *mut c_void, ms: u64),
    /// Hand over events and received frames. On the WiFi thread only.
    pub poll: unsafe extern "C" fn(ctx: *mut c_void, sink: WlanEventSink, sink_ctx: *mut c_void),
}

/// What an SVGA3D device offers ([`GPU3D_Q_SVGA_INFO`]), for the kernel's
/// program interface (RS2API 713-715, shaped after Linux's vmwgfx).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Svga3dInfo {
    /// SVGA_REG_CAPABILITIES and SVGA_REG_CAP2.
    pub caps: u32,
    pub cap2: u32,
    /// Guest-backed object memory, in bytes.
    pub gb_memory: u64,
    /// The largest command buffer, in bytes.
    pub cb_max: u64,
    /// The largest MOB, in bytes.
    pub mob_max: u32,
    /// `SVGA3D_DX`, `SVGA3D_SM41`, `SVGA3D_SM5`, `SVGA3D_GL43`.
    pub flags: u32,
    /// How many device capabilities (SVGA3D_DEVCAP_*) there are.
    pub devcaps: u32,
    pub _reserved: u32,
}

/// [`Svga3dInfo::flags`]: DX contexts.
pub const SVGA3D_DX: u32 = 1;
/// Shader model 4.1.
pub const SVGA3D_SM41: u32 = 2;
/// Shader model 5.
pub const SVGA3D_SM5: u32 = 4;
/// What OpenGL 4.3 needs (SVGA_CAP2_DX3).
pub const SVGA3D_GL43: u32 = 8;

/// The errors of `rs2_ddk::svga3d::Svga3d` (0 is success); the 3D
/// class takes them as `GPU_E_*`.
pub const SVGA3D_E_NO_DEVICE: u32 = 1;
/// The commands are bigger than a command buffer.
pub const SVGA3D_E_TOO_BIG: u32 = 2;
pub const SVGA3D_E_NO_MEMORY: u32 = 3;
/// The device did not take or finish the buffer in time.
pub const SVGA3D_E_TIMEOUT: u32 = 4;
/// The device refused it.
pub const SVGA3D_E_REFUSED: u32 = 5;

/// A guest-backed surface (DRM_VMW_GB_SURFACE_CREATE_EXT's fields).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Svga3dSurface {
    pub flags: u64,
    pub format: u32,
    pub mip_levels: u32,
    pub multisample_count: u32,
    pub multisample_pattern: u32,
    pub quality_level: u32,
    pub autogen_filter: u32,
    pub size: [u32; 3],
    pub array_size: u32,
    pub buffer_byte_stride: u32,
    pub _reserved: u32,
}

/// An entropy source a module offers (DDK 1.10): a hardware or host
/// random number generator ([`sig::ddk_entropy_register`]). The kernel
/// takes its random bytes (`\DEV\RANDOM$`, key generation, WPA nonces)
/// from the module sources first, then from the CPU's RDRAND.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EntropyOps {
    /// `size_of::<EntropyOps>()` of the module's DDK version.
    pub size: usize,
    /// Fill up to `len` bytes of `buf` (the kernel's) with random bytes;
    /// returns how many (0: none now). Thread context: may wait for the
    /// device, but not for long (seconds at most).
    pub fill: unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, len: usize) -> usize,
}

// ---------------------------------------------------------------------
// USB function drivers (DDK 2.1).

/// A USB device offered to a module's USB driver ([`UsbDriverOps`]): the
/// fields of its device descriptor and which configuration is offered.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsbDeviceInfo {
    pub vendor: u16,
    pub product: u16,
    /// bcdUSB.
    pub usb: u16,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    /// [`USB_SPEED_FULL`], [`USB_SPEED_LOW`], [`USB_SPEED_HIGH`] or
    /// [`USB_SPEED_SUPER`].
    pub speed: u8,
    /// The configuration offered (0-based index, not its value) and how
    /// many the device has.
    pub config_index: u8,
    pub configs: u8,
}

pub const USB_SPEED_FULL: u8 = 1;
pub const USB_SPEED_LOW: u8 = 2;
pub const USB_SPEED_HIGH: u8 = 3;
pub const USB_SPEED_SUPER: u8 = 4;

/// What a USB driver takes of a configuration: up to one bulk-IN, one
/// bulk-OUT and one interrupt-IN endpoint, by address (0: none). They may
/// belong to any interface or alternate setting of the configuration; the
/// driver selects alternate settings itself (SET_INTERFACE) before
/// [`sig::ddk_usb_start`]. A driver that only needs control requests and a
/// stream ([`UsbStream`]) claims none.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsbClaim {
    pub bulk_in: u8,
    pub bulk_out: u8,
    pub interrupt_in: u8,
    pub _reserved: u8,
}

/// [`UsbDriverOps::event`] kinds: received transfers wait for
/// [`sig::ddk_usb_recv`]; the interrupt-IN endpoint delivered `data`; the
/// device was removed or failed (no more calls for it succeed).
pub const USB_EVENT_RECEIVED: u32 = 1;
pub const USB_EVENT_INTERRUPT: u32 = 2;
pub const USB_EVENT_GONE: u32 = 3;
/// DDK 2.7. Packets of the stream wait for [`sig::ddk_usb_stream_recv`];
/// told again only once that has returned 0.
pub const USB_EVENT_STREAM: u32 = 4;

/// [`sig::ddk_usb_control`] errors (anything not negative is the bytes
/// moved).
pub const USB_STALL: i32 = -1;
pub const USB_GONE: i32 = -2;
pub const USB_TIMEOUT: i32 = -3;
pub const USB_FAILED: i32 = -4;
/// DDK 2.7. [`sig::ddk_usb_stream_start`]: the bus has no bandwidth left
/// for this alternate setting.
pub const USB_NO_BANDWIDTH: i32 = -5;

/// The longest control transfer of a module's (4096 before DDK 2.7).
pub const USB_CONTROL_MAX: usize = 32768;

/// A device's stream (DDK 2.7, [`sig::ddk_usb_stream_start`]): an
/// isochronous-IN or bulk-IN endpoint that is only there, and only takes
/// bandwidth, while it runs (a camera's pictures). The fields are those of
/// its descriptors.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsbStream {
    pub interface: u8,
    /// The alternate setting with the endpoint; the kernel selects it, and
    /// setting 0 when the stream stops.
    pub alternate: u8,
    /// bEndpointAddress, bmAttributes, bInterval.
    pub endpoint: u8,
    pub attributes: u8,
    pub interval: u8,
    /// SuperSpeed companion: bMaxBurst, bmAttributes.
    pub burst: u8,
    pub companion: u8,
    pub _reserved: u8,
    /// wMaxPacketSize, with the additional transactions of a high-speed
    /// isochronous endpoint (bits 11 and 12).
    pub max_packet: u16,
    /// SuperSpeed companion: wBytesPerInterval.
    pub bytes_per_interval: u16,
    /// Bulk: bytes per transfer (rounded up to pages, at most 64 KB).
    pub transfer: u32,
}

/// [`sig::ddk_usb_stream_recv`]: in a packet's length, it was lost or
/// damaged.
pub const USB_PACKET_ERROR: u32 = 1 << 31;

/// A module's USB driver (DDK 2.1, [`sig::ddk_usb_register`]). The
/// kernel's xHCI driver enumerates devices and runs their transfer rings;
/// every configuration that no built-in driver (hub, mass storage, HID)
/// takes is offered to the module drivers. A device is named by a 64-bit
/// handle that stops working once it is removed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UsbDriverOps {
    /// `size_of::<UsbDriverOps>()` of the module's DDK version.
    pub size: usize,
    /// Whether to drive configuration `info.config_index` (`config` is its
    /// whole configuration descriptor); fills `claim`. Called with the
    /// controller's lock held, perhaps from an interrupt: must not wait,
    /// allocate or call the USB exports.
    pub probe: unsafe extern "C" fn(ctx: *mut c_void, info: *const UsbDeviceInfo, config: *const u8, len: usize, claim: *mut UsbClaim) -> bool,
    /// The configuration is set and the claimed endpoints are ready: set
    /// the device up (control requests), then [`sig::ddk_usb_start`].
    /// Thread context. False gives the device up.
    pub attach: unsafe extern "C" fn(ctx: *mut c_void, dev: u64, info: *const UsbDeviceInfo, config: *const u8, len: usize) -> bool,
    /// Something happened on an attached device ([`USB_EVENT_RECEIVED`],
    /// ...). Called with the controller's lock held, perhaps from an
    /// interrupt: note it and wake whoever reads, nothing more.
    pub event: unsafe extern "C" fn(ctx: *mut c_void, dev: u64, kind: u32, data: *const u8, len: usize),
}

// ---------------------------------------------------------------------
// Parallel ports (DDK 2.1).

/// A parallel port behind LPT1-LPT3 ([`ParportOps::info`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParportInfo {
    /// The data register's I/O port.
    pub base: u16,
    /// The extended control register's (0: not an ECP port).
    pub ecr: u16,
    /// ISA interrupt level ([`PARPORT_NO_IRQ`]: none).
    pub irq: u8,
    /// [`PARPORT_CAP_BYTE`] | [`PARPORT_CAP_EPP`] | [`PARPORT_CAP_ECP`].
    pub caps: u8,
    /// A PCI card (1) rather than a port of the chipset.
    pub pci: u8,
    pub _reserved: u8,
    /// Where it was found: "ACPI", "PCI", "probe" (NUL padded).
    pub source: [u8; 8],
}

pub const PARPORT_NO_IRQ: u8 = 0xff;
pub const PARPORT_CAP_BYTE: u8 = 1;
pub const PARPORT_CAP_EPP: u8 = 2;
pub const PARPORT_CAP_ECP: u8 = 4;

/// How [`ParportOps::write`] sends: the IOCtl settings of the port.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParportWrite {
    /// PRT_SETCOMMMODE: 0 compatibility, 1 nibble, 2 byte, 3 EPP, 4 ECP.
    pub comm: u8,
    /// PRT_SETDATAXFERMODE: 0 programmed I/O, 1 the ECP chip's FIFO.
    pub xfer: u8,
    /// PRT_SETINFINITERETRY: wait as long as the printer takes.
    pub infinite: u8,
    pub _reserved: u8,
    /// How long the printer may make no progress (PRT_SETIRQTIMEOUT).
    pub timeout_ms: u32,
}

/// The parallel ports' hardware (DDK 2.1, [`sig::ddk_parport_register`]):
/// the kernel keeps the LPT devices, their IOCtl settings, the spooler
/// and the hard-error pop-up, and calls these for the port itself. Port
/// numbers are 0-2 (LPT1-LPT3). Errors are OS/2 error codes (device
/// errors 19 + the driver's code; 0 is success). Calls other than `info`,
/// `status` and `counters` come one at a time per port, from threads that
/// may sleep.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParportOps {
    /// `size_of::<ParportOps>()` of the module's DDK version.
    pub size: usize,
    /// The port behind LPTn, or false.
    pub info: unsafe extern "C" fn(ctx: *mut c_void, n: u32, out: *mut ParportInfo) -> bool,
    /// Send `len` bytes; `done` gets how many went out.
    pub write: unsafe extern "C" fn(ctx: *mut c_void, n: u32, data: *const u8, len: usize, how: *const ParportWrite, done: *mut usize) -> u32,
    /// Pulse INIT and wait for the printer (PRT_INITPRINTER).
    pub init_printer: unsafe extern "C" fn(ctx: *mut c_void, n: u32),
    /// The IEEE 1284 device ID with its length word (PRT_QUERDEVICEID):
    /// up to `cap` bytes into `buf`, the length in `len`.
    pub device_id: unsafe extern "C" fn(ctx: *mut c_void, n: u32, buf: *mut u8, cap: usize, len: *mut usize) -> u32,
    /// The status register.
    pub status: unsafe extern "C" fn(ctx: *mut c_void, n: u32) -> u8,
    /// The communication mode was set or the printer initialised: try the
    /// modes a printer refused before again.
    pub reset_modes: unsafe extern "C" fn(ctx: *mut c_void, n: u32),
    /// Bytes sent and acknowledge interrupts taken.
    pub counters: unsafe extern "C" fn(ctx: *mut c_void, n: u32, sent: *mut u64, acked: *mut u64),
}

/// A device in the ACPI namespace ([`sig::ddk_acpi_device`]): the I/O
/// ranges and the first interrupt of its current resources (`_CRS`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AcpiDevice {
    pub io_base: [u16; 4],
    pub io_len: [u16; 4],
    pub io_count: u8,
    /// [`PARPORT_NO_IRQ`] (0xff): none.
    pub irq: u8,
    pub _reserved: [u8; 2],
}

/// A HID device on an I2C bus ([`sig::ddk_acpi_i2c_hid`], DDK 2.5), as ACPI
/// describes it and its controller.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct I2cHidInfo {
    /// The controller's registers; 0: it is the PCI function below.
    pub mmio: u64,
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub _reserved: u8,
    /// Bits a second.
    pub speed: u32,
    /// The device's address on the bus.
    pub addr: u16,
    /// The register of its HID descriptor.
    pub desc_reg: u16,
    /// The pin of its interrupt; 0xffff: not a GPIO.
    pub gpio: u16,
    /// The bus's timing for `speed`, in the controller's clock cycles, where
    /// the firmware gives it (else 0).
    pub high: u16,
    pub low: u16,
    pub _reserved2: u16,
    pub sda_hold: u32,
    /// _HID of the device and of its controller, ended by a zero byte.
    pub hid: [u8; 16],
    pub controller: [u8; 16],
}

/// A character device a module serves (DDK 1.8): `\DEV\NAME`, which
/// programs open with DosOpen and drive with DosDevIOCtl
/// ([`sig::ddk_chardev_register`]). Calls come from the program's thread
/// and may wait (not from interrupts); errors are OS/2 error codes (0 is
/// success).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CharOps {
    /// `size_of::<CharOps>()` of the module's DDK version.
    pub size: usize,
    /// A program opens the device: 0, or the error DosOpen returns.
    pub open: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    /// DosDevIOCtl `category`/`function`. The parameter and data buffers
    /// are the kernel's copies of the program's (`params_len` and
    /// `data_len` bytes, holding what the program passed); the module
    /// changes them in place and sets how many bytes of each go back to
    /// the program in `params_out` and `data_out` (they start at 0).
    pub ioctl: unsafe extern "C" fn(
        ctx: *mut c_void,
        category: u32,
        function: u32,
        params: *mut u8,
        params_len: usize,
        params_out: *mut usize,
        data: *mut u8,
        data_len: usize,
        data_out: *mut usize,
    ) -> u32,
    /// The module is being unloaded: calls that wait return now, and new
    /// ones are refused. Comes before `exit`, while calls may still run.
    pub cancel: unsafe extern "C" fn(ctx: *mut c_void),
    /// DDK 1.9. DosRead: up to `len` bytes into `buf` (the kernel's
    /// buffer), how many in `done` (0: nothing to read, or the end).
    /// None: reads give 0 bytes.
    pub read: Option<unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, len: usize, done: *mut usize) -> u32>,
    /// DDK 1.9. DosWrite: `len` bytes from `data` (the kernel's copy),
    /// how many it took in `done` (fewer is a short write; `done` counts
    /// with an error too). None: writes are taken and dropped, as by NUL.
    pub write: Option<unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize, done: *mut usize) -> u32>,
}

/// The size of a DDK 1.8 [`CharOps`], which ends before `read`.
pub const CHAR_OPS_SIZE_1_8: usize = 4 * 8;

/// [`CharOps`] buffers are at most this long (the kernel refuses longer
/// IOCtl buffers with ERROR_INVALID_PARAMETER, and reads and writes
/// longer ones in part).
pub const CHAR_BUFFER_MAX: usize = 1024 * 1024;

/// A kernel thread's entry point.
pub type ThreadEntry = unsafe extern "C" fn(ctx: usize);

/// [`sig::ddk_event_wait`]: no time limit.
pub const WAIT_FOREVER: u64 = u64::MAX;

// ---------------------------------------------------------------------
// The kernel's exports.

/// Declares the exported functions once: their types in [`sig`], their
/// names in [`EXPORT_NAMES`] and, for modules, their imports in `sys`.
macro_rules! api {
    ($( $(#[$m:meta])* fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $(-> $ret:ty)?; )*) => {
        /// The type of each kernel export. The kernel builds its export
        /// table from these, so a mismatch does not compile.
        #[allow(non_camel_case_types)]
        pub mod sig {
            use super::*;
            $( $(#[$m])* pub type $name = unsafe extern "C" fn($($ty),*) $(-> $ret)?; )*
        }

        /// The names of all exports of this DDK version.
        pub const EXPORT_NAMES: &[&str] = &[$(stringify!($name)),*];

        /// The kernel's exports, resolved when the module is loaded.
        #[cfg(all(feature = "module", target_os = "none"))]
        pub mod sys {
            use super::*;
            unsafe extern "C" {
                $( $(#[$m])* pub fn $name($($arg: $ty),*) $(-> $ret)?; )*
            }
        }
    };
}

api! {
    /// [`version_word`] of the kernel's DDK.
    fn ddk_version() -> u32;

    /// Write UTF-8 text to the kernel log (no newline added).
    fn ddk_log(text: *const u8, len: usize);
    /// Stop the system with a message (a kernel panic).
    fn ddk_panic(text: *const u8, len: usize) -> !;

    /// Kernel heap. Null when out of memory.
    fn ddk_alloc(size: usize, align: usize) -> *mut u8;
    fn ddk_alloc_zeroed(size: usize, align: usize) -> *mut u8;
    fn ddk_free(ptr: *mut u8, size: usize, align: usize);
    fn ddk_realloc(ptr: *mut u8, size: usize, align: usize, new_size: usize) -> *mut u8;

    /// Zeroed, physically contiguous memory below `limit`, in whole pages;
    /// returns its physical address, 0 when there is none.
    fn ddk_dma_alloc(bytes: usize, limit: u64) -> u64;
    /// Free what [`sig::ddk_dma_alloc`] gave, with the same size.
    fn ddk_dma_free(phys: u64, bytes: usize);
    /// The kernel's mapping of physical memory (RAM, not device memory).
    fn ddk_phys_to_virt(phys: u64) -> *mut u8;
    fn ddk_virt_to_phys(virt: *const u8) -> u64;
    /// Map device memory uncached; returns the address of `phys`.
    fn ddk_mmio_map(phys: u64, size: u64) -> *mut u8;

    /// PCI configuration space (dword-aligned offsets).
    fn ddk_pci_read32(bus: u8, dev: u8, func: u8, off: u8) -> u32;
    fn ddk_pci_write32(bus: u8, dev: u8, func: u8, off: u8, value: u32);

    /// Deliver the device's interrupt to `handler(ctx)`, trying the kinds
    /// in `want` (`IRQ_WANT_*`) in the order MSI-X, MSI, INTx. Returns
    /// false, with `out.kind` `IRQ_NONE`, if none could be set up (the
    /// driver polls then).
    fn ddk_irq_setup(dev: *const PciDevice, want: u32, handler: IrqHandler, ctx: usize, out: *mut IrqInfo) -> bool;

    /// Enter a spin-locked section: interrupts off, and the CPU counted as
    /// holding a spin lock (it must not block). Returns whether interrupts
    /// were on, for [`sig::ddk_spin_exit`].
    fn ddk_spin_enter() -> bool;
    fn ddk_spin_exit(interrupts_were_on: bool);
    /// Called while waiting for a spin lock: answers the kernel's
    /// cross-CPU requests (TLB shootdowns).
    fn ddk_spin_relax();

    /// Milliseconds since boot.
    fn ddk_uptime_ms() -> u64;
    /// Block the calling thread. During boot (a boot module's init and
    /// probe run with interrupts off, before threads may switch) it waits
    /// like [`sig::ddk_delay_ms`].
    fn ddk_sleep_ms(ms: u64);
    /// Wait without blocking (usable before the scheduler runs, and while
    /// probing).
    fn ddk_delay_ms(ms: u64);
    /// Let other threads run (nothing during boot).
    fn ddk_yield();

    /// Start a kernel thread; false if it could not be created. Threads
    /// asked for during boot start once the system is up (after the other
    /// processors and interrupt routing), as the kernel's own do.
    fn ddk_thread_spawn(name: *const u8, name_len: usize, entry: ThreadEntry, ctx: usize) -> bool;

    /// An auto-reset event: [`sig::ddk_event_signal`] (also from
    /// interrupt context) lets one wait return. Null when out of memory.
    fn ddk_event_new() -> *mut c_void;
    /// Free an event no one waits on or signals any more.
    fn ddk_event_free(event: *mut c_void);
    fn ddk_event_signal(event: *mut c_void);
    /// Wait for the event (and reset it); false on timeout or when the
    /// thread is asked to end. `WAIT_FOREVER` for no limit. During boot it
    /// polls, for at most 10 seconds.
    fn ddk_event_wait(event: *mut c_void, timeout_ms: u64) -> bool;

    /// Hand a network adapter to the network layer. `ops` is copied;
    /// `ctx` must stay valid for good.
    fn ddk_net_register(ops: *const NicOps, ctx: *mut c_void) -> bool;
    /// Frames arrived: wake the network thread (also from interrupt
    /// context).
    fn ddk_net_kick();

    /// DDK 1.1. Whether a sound device is in use already (the first one
    /// that comes up is used: a sound driver declines then).
    fn ddk_audio_present() -> bool;
    /// DDK 1.1. Hand a sound output, and an input or none (`inp` null), to
    /// the mixer. The tables are copied; the contexts must stay valid for
    /// good. False when another sound device is in use.
    fn ddk_audio_register(out: *const AudioOutOps, out_ctx: *mut c_void, inp: *const AudioInOps, in_ctx: *mut c_void) -> bool;

    /// DDK 1.2. The calling thread (one the module started) is asked to
    /// end: the module is being unloaded. Its waits return early then.
    fn ddk_thread_stopping() -> bool;

    /// DDK 1.1. Hand a disk (or a CD drive: `optical`) to the kernel.
    /// From a boot module, it is a drive like the built-in ones (its
    /// partitions get letters with theirs); from a module CONFIG.SYS
    /// loaded, its volumes are mounted on the next free letters, as a USB
    /// stick's. `ops` is copied; `ctx` must stay valid for good.
    fn ddk_block_register(ops: *const BlockOps, ctx: *mut c_void, optical: bool) -> bool;

    /// DDK 1.3. Hand a display adapter to the kernel: the one display
    /// driver from now on. False when the kernel has one already (a
    /// built-in one, or another module's). `ops` is copied; `ctx` must stay
    /// valid for good.
    fn ddk_display_register(ops: *const DisplayOps, ctx: *mut c_void) -> bool;
    /// DDK 1.3. Add an input device; returns its handle for the events
    /// (0: refused). `ops` is copied; `ctx` must stay valid for good.
    fn ddk_input_register(ops: *const InputOps, ctx: *mut c_void) -> u32;
    /// DDK 1.3. A key went down or up: a scan code of set 1 (bit 7 set
    /// for a release), `ext` for the keys with an E0 prefix. Also from
    /// interrupt context.
    fn ddk_input_key(handle: u32, scancode: u8, ext: bool);
    /// DDK 1.3. Pointer motion: buttons ([`BUTTON_LEFT`], ...) and
    /// movement in mickeys, y growing downwards. Also from interrupt
    /// context.
    fn ddk_input_pointer(handle: u32, buttons: u8, dx: i32, dy: i32);
    /// DDK 1.3. An absolute pointer position (a tablet): `x` in
    /// 0..=`max_x` across, `y` in 0..=`max_y` down the screen.
    fn ddk_input_pointer_abs(handle: u32, buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32);
    /// DDK 1.4. The wheel turned: `v` notches up (away from the user;
    /// negative down), `h` notches right (a tilt or horizontal wheel;
    /// negative left). Also from interrupt context.
    fn ddk_input_wheel(handle: u32, v: i32, h: i32);

    /// DDK 1.5. Copy the kernel command line into `buf` (UTF-8, at most
    /// `cap` bytes); returns its whole length.
    fn ddk_cmdline(buf: *mut u8, cap: usize) -> usize;
    /// DDK 1.5. The framebuffer the screens draw into now; false if there
    /// is none.
    fn ddk_framebuffer(out: *mut Framebuffer) -> bool;
    /// DDK 1.5. Time-stamp counter ticks per millisecond (0 if not
    /// measured).
    fn ddk_tsc_per_ms() -> u64;
    /// DDK 1.5. Free pages of physical memory.
    fn ddk_free_pages() -> u64;
    /// DDK 1.5. Change the screen resolution as the display settings do
    /// (through the registered display driver; PM lays out its desktop
    /// again). Not from a display driver's own calls.
    fn ddk_display_set_mode(width: u32, height: u32) -> bool;

    /// DDK 1.6. Read a whole file (`C:\RS2\FIRMWARE\...`) into memory
    /// from the module heap: the module frees it with
    /// [`sig::ddk_free`]`(data, len, 1)` (nothing to free when `len` is 0).
    /// False if it cannot be read (no such file, no file system yet).
    fn ddk_file_read(path: *const u8, path_len: usize, data: *mut *mut u8, len: *mut usize) -> bool;
    /// DDK 1.6. Hand a WiFi chip to the WiFi layer. `ops` is copied; `ctx`
    /// must stay valid for good.
    fn ddk_wlan_register(ops: *const WlanOps, ctx: *mut c_void) -> bool;
    /// DDK 1.6. Wake the WiFi thread (the chip's interrupt; also from
    /// interrupt context).
    fn ddk_wlan_kick();
    /// DDK 1.6. A line for the kernel log and for WIFI STATUS's recent
    /// lines (no newline).
    fn ddk_wlan_log(text: *const u8, len: usize);
    /// DDK 1.7. From a display driver's `exit` (it is no longer the
    /// display driver then): the adapter shows `fb` now (it went back to
    /// the mode the firmware set), and the screens are to draw there.
    /// False if no display driver may be replaced so (another one runs)
    /// or `fb` is not usable.
    fn ddk_display_framebuffer(fb: *const Framebuffer) -> bool;
    /// DDK 1.8. Serve character device `\DEV\name` (up to eight
    /// characters: letters, digits and `$#@_-`, matched in any case) until
    /// the module is unloaded. `ops` is copied; `ctx` must stay valid for
    /// good. False if the name is taken (by the kernel or a module) or
    /// not valid.
    fn ddk_chardev_register(name: *const u8, name_len: usize, ops: *const CharOps, ctx: *mut c_void) -> bool;
    /// DDK 1.10. Offer an entropy source until the module is unloaded.
    /// `ops` is copied; `ctx` must stay valid for good.
    fn ddk_entropy_register(ops: *const EntropyOps, ctx: *mut c_void) -> bool;
    /// DDK 2.0 (in place of 1.5's `ddk_gpu_register` and 1.7's
    /// `ddk_svga3d_register`). Hand a GPU's 3D acceleration to the kernel
    /// (RS2API 710-712): one at a time, False when one is registered
    /// already. `ops` is copied; `ctx` must stay valid for good.
    fn ddk_gpu3d_register(ops: *const Gpu3dOps, ctx: *mut c_void) -> bool;
    /// DDK 2.0. Fences signalled ([`GPU3D_F_FENCE_IRQ`]): wake the
    /// threads that wait for them (also from interrupt context).
    fn ddk_gpu3d_signal();
    /// DDK 2.0. The host changed the display's preferred size (its window
    /// was resized): PM is told and switches to it (also from interrupt
    /// context).
    fn ddk_display_host_size_changed();
    /// DDK 2.1. Offer USB devices to a module's USB driver until the
    /// module is unloaded; devices nothing drives yet are offered at once.
    /// `ops` is copied; `ctx` must stay valid for good.
    fn ddk_usb_register(ops: *const UsbDriverOps, ctx: *mut c_void) -> bool;
    /// DDK 2.1. A control transfer on the device's endpoint 0 (thread
    /// context): `setup` the 8-byte setup packet, `data` its wLength
    /// bytes (at most [`USB_CONTROL_MAX`]). The bytes moved, or [`USB_STALL`] (endpoint
    /// 0 is recovered already), [`USB_GONE`], ...
    fn ddk_usb_control(dev: u64, setup: *const u8, data: *mut u8, timeout_ms: u64) -> i32;
    /// DDK 2.1. Start the claimed endpoints: receive transfers of up to
    /// `rx_size` bytes (at most 16 KB) stay queued on the bulk-IN
    /// endpoint, the interrupt-IN endpoint is read continuously.
    fn ddk_usb_start(dev: u64, rx_size: usize) -> bool;
    /// DDK 2.1. Queue one transfer of `len` bytes (at most 4096) on the
    /// bulk-OUT endpoint; false if all transmit buffers are in flight or
    /// the device is gone.
    fn ddk_usb_send(dev: u64, data: *const u8, len: usize) -> bool;
    /// DDK 2.1. The oldest received transfer, copied into `buf` (cut to
    /// `cap`); its length, or -1 when none waits.
    fn ddk_usb_recv(dev: u64, buf: *mut u8, cap: usize) -> isize;
    /// DDK 2.1. Drive the parallel ports: one module at a time. `ops` is
    /// copied; `ctx` must stay valid for good.
    fn ddk_parport_register(ops: *const ParportOps, ctx: *mut c_void) -> bool;
    /// DDK 2.1. The `index`-th present device in the ACPI namespace whose
    /// _HID is `hid` ("PNP0400"), with its resources.
    fn ddk_acpi_device(hid: *const u8, hid_len: usize, index: u32, out: *mut AcpiDevice) -> bool;
    /// DDK 2.5. The `index`-th HID device on an I2C bus: 1, and `out` is
    /// filled in; 0, there is none; -1, ACPI is not that far yet (ask again).
    fn ddk_acpi_i2c_hid(index: u32, out: *mut I2cHidInfo) -> i32;
    /// DDK 2.1. Take ISA interrupt level `level` (1-15, not 2): false if
    /// the kernel uses it. Modules may share a level.
    fn ddk_isa_irq_setup(level: u8, handler: IrqHandler, ctx: usize) -> bool;
    /// DDK 2.1. Whether the calling code may sleep (a thread, no spin
    /// lock held, not an interrupt).
    fn ddk_may_sleep() -> bool;
    /// DDK 2.1. Whether the calling thread was asked to end (its process
    /// is ending, or Ctrl+Break): long waits stop.
    fn ddk_thread_interrupted() -> bool;
    /// DDK 2.3. A touch screen's report (a device registered with
    /// [`INPUT_TOUCH`]): whether a finger is on the screen, where (`x` in
    /// 0..=`max_x` across, `y` in 0..=`max_y` down the raw panel, before
    /// calibration) and how hard (`z` 0..=255; [`TOUCH_FULL_PRESSURE`]
    /// when the device does not measure it). The kernel's touch layer
    /// (calibration, thresholds, click locking; `\DEV\TOUCH$`) turns it
    /// into pointer motion and button 1. Also from interrupt context.
    fn ddk_input_touch(handle: u32, contact: u32, x: u32, y: u32, max_x: u32, max_y: u32, z: u32);
    /// DDK 2.6. For a probe during boot, when no thread runs, nothing can
    /// sleep and the clock stands still: true, and the probe returns false
    /// and is called again when they do, before PM and the network start.
    /// False: they run already, go ahead.
    fn ddk_probe_later() -> bool;
    /// DDK 2.6. For writing a driver: have the ACPI thread call a method,
    /// `PATH[,argument...]` (a number, or a buffer of 32-bit numbers,
    /// `[1;2;3]`; `NAME*` lists the objects with NAME in their path), and
    /// log what it returns. Does not wait.
    fn ddk_acpi_try(line: *const u8, len: usize);
    /// DDK 2.6. Have the power of the card on PCI bus `bus` cut, where the
    /// firmware can (a laptop's second GPU), or given back. Off: done within
    /// a second, by the ACPI thread, unless one of the card's functions is a
    /// bus master; the card is then gone from the bus. Does not wait, always
    /// true. On: with its configuration space as it was; waits, threads
    /// only; false if it does not come back.
    fn ddk_card_power(bus: u8, on: bool) -> bool;
    /// DDK 2.6. Ask the firmware to turn the light of a laptop's second
    /// built-in screen on or off, where that is its business (ASUS); done
    /// within a second, by the ACPI thread. Does not wait.
    fn ddk_acpi_second_screen(on: bool);
    /// DDK 2.6. As [`sig::ddk_input_pointer_abs`], from a touch screen in
    /// front of one of the machine's own screens: 0 the main one, 1 the one
    /// below it (ignored while the desktop does not go on there).
    fn ddk_input_pointer_screen(handle: u32, screen: u32, buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32);
    /// DDK 2.7. Start a stream on a device the module drives (one at a
    /// time): its endpoint is set up, the alternate setting selected and
    /// transfers stay queued. Waits; not at the same time as another call
    /// for the device but [`sig::ddk_usb_stream_recv`]. 0 or a `USB_*`
    /// error.
    fn ddk_usb_stream_start(dev: u64, stream: *const UsbStream) -> i32;
    /// DDK 2.7. The packets that came, oldest first: their bytes one after
    /// another in `buf`, their lengths in `lens` (with
    /// [`USB_PACKET_ERROR`]; a packet longer than `cap` is cut). How many,
    /// at most `max`; 0 when none waits, or [`USB_GONE`]. A bulk stream's
    /// packets are whole transfers. Does not wait.
    fn ddk_usb_stream_recv(dev: u64, buf: *mut u8, cap: usize, lens: *mut u32, max: usize) -> i32;
    /// DDK 2.7. End the stream, if there is one. Waits.
    fn ddk_usb_stream_stop(dev: u64);
}

/// A module in a process of its own: the kernel's and DRVHOST's side.
pub mod process;

#[cfg(all(feature = "module", target_os = "none"))]
mod module;
#[cfg(all(feature = "module", target_os = "none"))]
pub use module::*;
/// A virtio 1.x PCI transport for modules (library code, no exports).
#[cfg(all(feature = "module", target_os = "none"))]
pub mod virtio;

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{align_of, size_of};

    #[test]
    fn eu_layouts() {
        // A driver from before DDK 2.6 leaves the sizes 0: Gen9's 3 x 4 x 8.
        assert_eq!(GpuInfo::default().layout(), (3, 4, 8));
        // An Iris Xe: one slice, six dual subslices of 16 EUs, 96 in all.
        let xe = GpuInfo { max_subslices: 6, max_eus: 16, eu_mask: [[0xff; 4]; 3], ..Default::default() };
        let (slices, subslices, eus) = xe.layout();
        assert_eq!((slices, subslices, eus), (1, 6, 16));
        assert_eq!(xe.eu_bytes().iter().map(|b| b.count_ones()).sum::<u32>(), 96);
        assert!((slices * subslices * eus.div_ceil(8)) as usize <= xe.eu_bytes().len());
        // More than the mask has room for: no slices, not too many bytes.
        assert_eq!(GpuInfo { max_subslices: 16, max_eus: 16, ..Default::default() }.layout().0, 0);
    }

    #[test]
    fn layouts() {
        assert_eq!(size_of::<PciDevice>(), 12);
        assert_eq!(size_of::<PciMatch>(), 8);
        assert_eq!(size_of::<IrqInfo>(), 8);
        assert_eq!(size_of::<NicOps>(), 10 * 8);
        assert_eq!(size_of::<AudioOutOps>(), 8 * 8);
        assert_eq!(size_of::<AudioInOps>(), 10 * 8);
        assert_eq!(size_of::<BlockOps>(), 6 * 8);
        assert_eq!(size_of::<ModuleInfo>(), 80);
        assert_eq!(size_of::<DisplayOps>(), DISPLAY_OPS_SIZE_1_5 + 8);
        assert_eq!(size_of::<GpuInfo>(), 48);
        assert_eq!(size_of::<Gpu3dOps>(), 18 * 8);
        assert_eq!(size_of::<Gpu3dBind>(), 32);
        assert_eq!(size_of::<NvidiaInfo>(), 168);
        assert_eq!(size_of::<NvidiaContext>(), 16);
        assert_eq!(size_of::<NvidiaBind>(), 56);
        assert_eq!(size_of::<NvidiaPush>(), 16);
        assert_eq!(size_of::<Svga3dSurfaceCreate>(), 64);
        assert_eq!(size_of::<VirglInfo>(), 24);
        assert_eq!(size_of::<VirglContext>(), 72);
        assert_eq!(size_of::<VirglResource>(), 40);
        assert_eq!(size_of::<VirglBlob>(), 32);
        assert_eq!(size_of::<VirglMap>(), 32);
        assert_eq!(size_of::<VirglTransfer>(), 64);
        assert_eq!(align_of::<ModuleInfo>(), 8);
        assert_eq!(size_of::<WlanBss>(), 32);
        assert_eq!(size_of::<WlanKey>(), 40);
        assert_eq!(size_of::<WlanResult>(), 128);
        assert_eq!(size_of::<WlanOps>(), 14 * 8);
        assert_eq!(size_of::<Svga3dInfo>(), 40);
        assert_eq!(size_of::<Svga3dSurface>(), 56);
        assert_eq!(size_of::<CharOps>(), CHAR_OPS_SIZE_1_8 + 2 * 8);
        assert_eq!(size_of::<InputOps>(), INPUT_OPS_SIZE_1_3 + 2 * 8);
        assert_eq!(size_of::<EntropyOps>(), 2 * 8);
        assert_eq!(size_of::<UsbDeviceInfo>(), 12);
        assert_eq!(size_of::<UsbClaim>(), 4);
        assert_eq!(size_of::<UsbStream>(), 16);
        assert_eq!(size_of::<UsbDriverOps>(), 4 * 8);
        assert_eq!(size_of::<ParportInfo>(), 16);
        assert_eq!(size_of::<ParportWrite>(), 8);
        assert_eq!(size_of::<ParportOps>(), 8 * 8);
        assert_eq!(size_of::<AcpiDevice>(), 20);
        assert_eq!(size_of::<I2cHidInfo>(), 64);
    }

    #[test]
    fn versions() {
        assert!(compatible((1, 2), (1, 0)));
        assert!(compatible((1, 2), (1, 2)));
        assert!(!compatible((1, 2), (1, 3)));
        assert!(!compatible((2, 0), (1, 0)));
        assert_eq!(version_word(1, 2), 0x0001_0002);
    }

    #[test]
    fn pci_match() {
        let d = PciDevice { bus: 0, dev: 3, func: 0, irq: 11, vendor: 0x1022, device: 0x2000, class: 2, subclass: 0, progif: 0, _reserved: 0 };
        assert!(PciMatch::id(0x1022, 0x2000).matches(&d));
        assert!(!PciMatch::id(0x1022, 0x2001).matches(&d));
        assert!(PciMatch::class(2, 0).matches(&d));
        assert!(!PciMatch::class_progif(2, 0, 1).matches(&d));
    }

    #[test]
    fn names() {
        assert!(EXPORT_NAMES.iter().all(|n| n.starts_with("ddk_")));
        let mut v: [&str; 128] = [""; 128];
        v[..EXPORT_NAMES.len()].copy_from_slice(EXPORT_NAMES);
        let v = &mut v[..EXPORT_NAMES.len()];
        v.sort();
        assert!(v.windows(2).all(|w| w[0] != w[1]), "duplicate export");
    }
}

/// Signed modules (docs/MODULES.md, "Signing"): `cargo xtask` appends a
/// trailer of [`signing::TRAILER_SIZE`] bytes to each `.KMD` it builds,
/// holding an Ed25519 signature of everything before it. The kernel checks
/// it against the public key it was built with, by the policy the command
/// line's `rs2modsig=` sets.
pub mod signing {
    /// The trailer's last eight bytes.
    pub const MAGIC: [u8; 8] = *b"RS2KSIG\x01";
    /// Signature (64), key fingerprint (16), signed length (8, little
    /// endian), reserved (32, zero), magic (8).
    pub const TRAILER_SIZE: usize = 128;

    /// A signed file's parts.
    pub struct Signed<'a> {
        /// What was signed: the file without its trailer.
        pub body: &'a [u8],
        pub signature: [u8; 64],
        /// The first 16 bytes of the SHA-512 of the signing public key.
        pub fingerprint: [u8; 16],
    }

    /// The signature trailer of `file`, if it has one (and its signed
    /// length is right).
    pub fn split(file: &[u8]) -> Option<Signed<'_>> {
        let at = file.len().checked_sub(TRAILER_SIZE)?;
        let t = &file[at..];
        if t[120..] != MAGIC || u64::from_le_bytes(t[80..88].try_into().unwrap()) != at as u64 {
            return None;
        }
        Some(Signed { body: &file[..at], signature: t[..64].try_into().unwrap(), fingerprint: t[64..80].try_into().unwrap() })
    }

    /// The trailer for `body` with `signature` by the key `fingerprint`.
    pub fn trailer(body_len: usize, signature: &[u8; 64], fingerprint: &[u8; 16]) -> [u8; TRAILER_SIZE] {
        let mut t = [0u8; TRAILER_SIZE];
        t[..64].copy_from_slice(signature);
        t[64..80].copy_from_slice(fingerprint);
        t[80..88].copy_from_slice(&(body_len as u64).to_le_bytes());
        t[120..].copy_from_slice(&MAGIC);
        t
    }
}
