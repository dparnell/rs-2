//! virtio devices (OASIS virtio 1.x) on PCI: the paravirtual hardware of
//! KVM/QEMU, Proxmox, UTM and most cloud hypervisors.
//!
//! `pci` is the transport (modern devices through their vendor
//! capabilities, legacy 0.9.5 devices through I/O BAR 0), `queue` the
//! split virtqueue; the device drivers sit on top: block (`blk`), SCSI
//! host (`scsi`), display (`gpu`, 2D and virgl) and host folders (`p9`
//! for virtio-9p, `vfs` for virtio-fs; built in like the disks, as the
//! DDK has no file system class). Network adapters,
//! input devices (keyboards, mice and tablets), entropy sources and
//! consoles (virtio-serial) are modules, `VIONET.KMD`, `VIOINPUT.KMD`,
//! `VIORNG.KMD` and `VIOCON.KMD` (`modules/vionet`, `modules/vioinput`,
//! `modules/viorng`, `modules/viocon`, with the DDK's module-side virtio
//! transport).
//!
//! Interrupts come through MSI-X (PCI INTx cannot be routed without ACPI
//! _PRT and stays masked): queues set up with `queue_irq` get a vector
//! whose handler signals the queue's [`Event`](crate::msi::Event). Block
//! and SCSI requests sleep on it. Without MSI-X (or with `nomsi`) used rings
//! are polled: requests by the requesting thread, yielding the CPU.
//! The display (`gpu`) is always polled: it flushes from the timer tick.

pub mod blk;
pub mod p9;
pub mod pci;
pub mod queue;
pub mod scsi;
pub mod vfs;

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::pci as bus;
use crate::fs::block::BlockDev;

/// PCI vendor of virtio devices.
pub const VENDOR: u16 = 0x1af4;

// Device status bits.
pub const ACKNOWLEDGE: u8 = 1;
pub const DRIVER: u8 = 2;
pub const DRIVER_OK: u8 = 4;
pub const FEATURES_OK: u8 = 8;
pub const NEEDS_RESET: u8 = 0x40;
pub const FAILED: u8 = 0x80;

/// Feature bits common to all devices.
pub const F_VERSION_1: u64 = 1 << 32;

// Device types.
pub const TYPE_NET: u32 = 1;
pub const TYPE_BLOCK: u32 = 2;
pub const TYPE_CONSOLE: u32 = 3;
pub const TYPE_RNG: u32 = 4;
pub const TYPE_SCSI: u32 = 8;
pub const TYPE_GPU: u32 = 16;
pub const TYPE_INPUT: u32 = 18;
pub const TYPE_9P: u32 = 9;
pub const TYPE_FS: u32 = 26;

/// The device type of a virtio PCI function, if it is one: modern IDs are
/// 0x1040 + type, transitional ones (0x1000-0x103f) carry the type in the
/// subsystem ID.
fn device_type(d: &bus::Device) -> Option<u32> {
    if d.vendor != VENDOR {
        return None;
    }
    match d.device {
        0x1040..=0x107f => Some((d.device - 0x1040) as u32),
        0x1000..=0x103f => Some(d.read(0x2c) >> 16),
        _ => None,
    }
}

fn type_name(t: u32) -> &'static str {
    match t {
        TYPE_NET => "network",
        TYPE_BLOCK => "block",
        TYPE_CONSOLE => "console",
        TYPE_RNG => "entropy",
        TYPE_SCSI => "SCSI host",
        TYPE_GPU => "GPU",
        TYPE_INPUT => "input",
        5 => "memory balloon",
        TYPE_9P => "9P transport",
        TYPE_FS => "file system",
        _ => "unknown",
    }
}

/// Storage found by [`probe`]: hard disks and optical drives.
#[derive(Default)]
pub struct Found {
    pub disks: Vec<Arc<dyn BlockDev>>,
    pub optical: Vec<Arc<dyn BlockDev>>,
    /// Host folders (virtio-9p, virtio-fs) and their mount tags.
    pub shares: Vec<(Arc<dyn crate::fs::FileSystem>, alloc::string::String)>,
}

/// Whether this driver runs `d`: the other types are for modules, also for
/// ones loaded later.
pub fn drives(d: &bus::Device) -> bool {
    matches!(device_type(d), Some(TYPE_BLOCK | TYPE_SCSI | TYPE_9P | TYPE_FS))
}

/// Set up every virtio function among `devs`. Disks and optical drives are
/// returned for the drive letter assignment. Network adapters, input
/// devices, entropy sources and consoles are left to VIONET.KMD,
/// VIOINPUT.KMD, VIORNG.KMD and VIOCON.KMD.
pub fn probe(devs: &[bus::Device]) -> Found {
    let mut found = Found::default();
    for d in devs {
        let Some(t) = device_type(d) else { continue };
        let Some(dev) = pci::Device::new(d) else {
            crate::println!("virtio: {:02x}:{:02x}.{}: {} device without a usable transport", d.bus, d.dev, d.func, type_name(t));
            continue;
        };
        crate::println!("virtio: {}: {} device ({})", dev.name(), type_name(t), if dev.is_legacy() { "legacy" } else { "virtio 1.x" });
        match t {
            TYPE_BLOCK => found.disks.extend(blk::attach(dev)),
            TYPE_SCSI => {
                for (unit, optical) in scsi::attach(dev) {
                    if optical { found.optical.push(unit) } else { found.disks.push(unit) }
                }
            }
            TYPE_9P => found.shares.extend(p9::attach(dev)),
            TYPE_FS => found.shares.extend(vfs::attach(dev)),
            TYPE_INPUT => crate::println!("virtio: {}: input devices are VIOINPUT.KMD's, which is not loaded", dev.name()),
            TYPE_RNG => crate::println!("virtio: {}: entropy sources are VIORNG.KMD's, which is not loaded", dev.name()),
            TYPE_CONSOLE => crate::println!("virtio: {}: consoles are VIOCON.KMD's, which is not loaded", dev.name()),
            TYPE_GPU => crate::println!("virtio: {}: GPUs are VIOGPU.KMD's, which is not loaded", dev.name()),
            TYPE_NET => crate::println!("virtio: {}: network adapters are VIONET.KMD's, which is not loaded", dev.name()),
            _ => crate::println!("virtio: {}: no driver", dev.name()),
        }
    }
    found
}

/// Poll `cond` for up to `ms` milliseconds, yielding the CPU. Before the
/// timer runs (during boot) time is estimated from the polls, each of
/// which includes `pace`, an uncached device register read.
pub fn wait(ms: u64, pace: impl FnMut(), cond: impl FnMut() -> bool) -> bool {
    crate::msi::poll(ms, pace, cond)
}
