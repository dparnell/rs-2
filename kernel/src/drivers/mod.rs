//! Device drivers.

pub mod ahci;
pub mod floppy;
pub mod hid;
pub use ::hidreport;
pub mod hotplug;
pub mod hub;
pub mod ide;
pub mod mpt;
pub mod nvme;
pub mod part;
pub mod pci;
pub mod pcilist;
pub mod pvscsi;
pub mod registry;
pub mod scsi;
pub mod storage;
pub mod usb;
pub mod virtio;
pub mod vmd;
pub mod xhci;

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::fs::block::BlockDev;
use crate::sync::SpinLock;

/// Physical disks (for DosPhysicalDisk and the installer).
pub static DISKS: SpinLock<Vec<Arc<dyn BlockDev>>> = SpinLock::new(Vec::new());

/// Commit the write caches of all disks (DosResetBuffer, DosShutdown).
pub fn flush_disks() {
    crate::fs::cache::sync_all();
    let disks = DISKS.lock().clone();
    for d in disks {
        let t = crate::fs::iostat::begin();
        let _ = d.flush();
        crate::fs::iostat::flush(t);
    }
}

/// MBR partition types holding FAT file systems.
fn is_fat_type(t: u8) -> bool {
    matches!(t, 0x01 | 0x04 | 0x06 | 0x0b | 0x0c | 0x0e | 0x14 | 0x16 | 0x1b | 0x1c | 0x1e | 0xef)
}

/// The letter the volume being mounted asks for (OS/2 LVM), and the
/// letters any volume asks for: others are given the remaining ones.
static WANT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static RESERVED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// A free drive letter. Callers hold `fs::MOUNTING` from here until they
/// have mounted it.
/// The drive of the partition the firmware booted from (the one holding
/// \RS2\KERNEL the loader ran), 0 if not known: where bootlog writes.
/// On a live boot (C: is the RAM disk) and with root= that is not C:, and
/// another disk's EFI partition can hold an rs2 kernel too.
pub static BOOT_DRIVE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

fn mounted_mask() -> u32 {
    (0..26u8).filter(|&d| crate::fs::drive(d).is_some()).fold(0, |m, d| m | 1 << d)
}

pub(crate) fn next_letter() -> Option<u8> {
    use core::sync::atomic::Ordering;
    let free = |d: u8| crate::fs::drive(d).is_none();
    let w = WANT.swap(0, Ordering::Relaxed);
    if (2..26).contains(&w) && free(w) {
        return Some(w);
    }
    let r = RESERVED.load(Ordering::Relaxed);
    (2..26u8).find(|&d| free(d) && r & (1 << d) == 0).or_else(|| (2..26u8).find(|&d| free(d)))
}

fn try_mount_fat(dev: Arc<dyn BlockDev>, what: &str) -> bool {
    let dev = crate::api::harderr::wrap(dev);
    match crate::fs::fatfs::FatFs::mount(dev) {
        Ok(fs) => {
            if let Some(d) = next_letter() {
                crate::println!("{what}");
                crate::fs::mount(d, fs);
            }
            true
        }
        Err(_) => false,
    }
}

/// Mount `dev` with the HPFS driver if it holds an HPFS volume.
fn try_mount_hpfs(dev: Arc<dyn BlockDev>, what: &str) -> bool {
    if !crate::fs::hpfsfs::probe(&dev) {
        return false;
    }
    let dev = crate::api::harderr::wrap(dev);
    match crate::fs::hpfsfs::HpfsFs::mount(dev) {
        Ok(fs) => {
            if let Some(d) = next_letter() {
                crate::println!("{what}");
                crate::fs::mount(d, fs);
            }
        }
        Err(e) => crate::println!("{what}: cannot mount ({e})"),
    }
    true
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Whether partition `p` carries the boot device's signature: the MBR
/// disk signature or the GPT unique partition GUID.
fn has_boot_signature(p: &part::Partition, boot: &bootinfo::BootDevice) -> bool {
    let ss = p.dev.sector_size();
    let mut s = alloc::vec![0u8; ss];
    match boot.sig_type {
        1 => p.dev.read(0, &mut s).is_ok() && s[440..444] == boot.signature[..4],
        2 => {
            if p.dev.read(1, &mut s).is_err() || &s[0..8] != b"EFI PART" {
                return false;
            }
            let lba = le32(&s, 72) as u64 | (le32(&s, 76) as u64) << 32;
            let (count, size) = (le32(&s, 80).min(256) as usize, le32(&s, 84) as usize);
            if !(128..=ss).contains(&size) {
                return false;
            }
            let mut e = alloc::vec![0u8; ss];
            (0..count).any(|n| {
                let off = n * size;
                p.dev.read(lba + (off / ss) as u64, &mut e).is_ok() && {
                    let x = &e[off % ss..off % ss + size];
                    le32(x, 32) as u64 | (le32(x, 36) as u64) << 32 == p.start && x[16..32] == boot.signature
                }
            })
        }
        _ => false,
    }
}

/// Whether `p` is a FAT partition with \RS2\KERNEL on it.
fn holds_kernel(p: &part::Partition) -> bool {
    if !is_fat_type(p.mbr_type) && p.gpt_type != part::GPT_BASIC_DATA && p.gpt_type != part::GPT_EFI_SYSTEM {
        return false;
    }
    let w = part::Partition { dev: p.dev.clone(), ..*p };
    crate::fs::fatfs::FatFs::mount(Arc::new(w)).is_ok_and(|fs| bootinfo::KERNEL_NAMES.iter().any(|n| fs.stat(&n[1..]).is_ok()))
}

/// Find storage, scan partitions and assign drive letters: hard disk
/// volumes first (primary partitions, then logical drives), then optical
/// drives — the order OS/2 uses.
/// After CONFIG.SYS loaded modules (the files `new`): offer them the PCI
/// functions no driver took (docs/MODULES.md, "Loading").
pub fn offer_to_modules(new: &[alloc::string::String]) {
    let mods: Vec<_> = crate::kmod::pci_drivers().into_iter().filter(|m| new.contains(&m.file)).collect();
    registry::offer_free(&mods);
}

/// Offer the PCI functions without a driver to a driver process.
pub fn offer_to_process(m: crate::kmod::PciModule) {
    registry::offer_free(core::slice::from_ref(&m));
}

/// Take `devs` (a module's disks) out of the disk list; returns them, for
/// [`restore_disks`].
pub fn forget_disks(devs: &[Arc<dyn BlockDev>]) -> Vec<Arc<dyn BlockDev>> {
    let same = |a: &Arc<dyn BlockDev>, b: &Arc<dyn BlockDev>| Arc::as_ptr(a) as *const u8 == Arc::as_ptr(b) as *const u8;
    let mut l = DISKS.lock();
    let gone: Vec<_> = l.iter().filter(|d| devs.iter().any(|x| same(d, x))).cloned().collect();
    l.retain(|d| !devs.iter().any(|x| same(d, x)));
    gone
}

/// Put back what [`forget_disks`] took.
pub fn restore_disks(devs: Vec<Arc<dyn BlockDev>>) {
    DISKS.lock().extend(devs);
}

/// Mount the volumes of disks modules registered after boot (CONFIG.SYS
/// modules), as a USB stick's.
pub fn mount_module_disks() {
    let units = crate::ddk::take_disks();
    if !units.is_empty() {
        hotplug::mount_units("module disk", units);
    }
}

pub fn init() {
    let devs = pci::enumerate();
    crate::println!("pci: {} functions", devs.len());
    pcilist::log(&devs);
    crate::resmgr::scan_pci(&devs);
    // Each function goes to one driver: a module's first, then a built-in
    // one (registry.rs).
    let mods = crate::kmod::pci_drivers();
    let mut found = registry::Storage::default();
    for d in &devs {
        crate::bootdiag::note(format_args!("pci {:02x}:{:02x}.{} class {:02x}{:02x}{:02x} {:04x}:{:04x}", d.bus, d.dev, d.func, d.class, d.subclass, d.progif, d.vendor, d.device));
        // USB disks are shown under their USB device (xhci::probe).
        let seen = (found.disks.len(), found.optical.len());
        registry::offer(d, &mods, &mut found);
        crate::resmgr::note_storage(d, &found.disks[seen.0..], &found.optical[seen.1..]);
    }
    // Disks boot modules registered (in init or probe) come after the
    // built-in drives.
    for (dev, is_optical) in crate::ddk::take_disks() {
        if is_optical { found.optical.push(dev) } else { found.disks.push(dev) }
    }
    let registry::Storage { mut disks, mut optical, mut usb_disks, mut usb_optical } = found;
    // Paravirtual (virtio) storage counts as built in. The virtio driver
    // sets up every virtio function no module took.
    let free: Vec<pci::Device> = devs.iter().filter(|d| d.vendor == 0x1af4 && registry::claim_of(d).is_none() && registry::held(d).is_none()).copied().collect();
    registry::claim_virtio(&free);
    let mut vio = virtio::probe(&free);
    // The resource manager shows virtio disks on the first virtio block
    // function, CD drives on the first virtio SCSI one.
    if let Some(d) = free.iter().find(|d| matches!(d.device, 0x1001 | 0x1042)) {
        crate::resmgr::note_storage(d, &vio.disks, &[]);
    }
    if let Some(d) = free.iter().find(|d| matches!(d.device, 0x1004 | 0x1048)) {
        crate::resmgr::note_storage(d, &[], &vio.optical);
    }
    disks.append(&mut vio.disks);
    optical.append(&mut vio.optical);
    let shares = core::mem::take(&mut vio.shares);
    disks.append(&mut usb_disks);
    optical.append(&mut usb_optical);
    let mut parts: Vec<part::Partition> = Vec::new();
    let mut hybrids = Vec::new();
    for disk in &disks {
        let found = part::scan(disk);
        if let Some(e) = found.iter().map(|p| p.start + p.count).max() {
            hybrids.extend(crate::fs::iso9660::mount_hybrid(disk, e));
        }
        if found.is_empty() {
            // Unpartitioned ("superfloppy") volume.
            if !try_mount_fat(disk.clone(), "disk: unpartitioned FAT volume")
                && !try_mount_hpfs(disk.clone(), "disk: unpartitioned HPFS volume")
            {
                // JFS, ext2/3/4, exFAT, NTFS (probe_mount looks at the
                // superblocks; an empty disk has none).
                if let Some((fs, name)) = crate::fs::probe_mount(disk.clone()) {
                    if let Some(d) = next_letter() {
                        crate::println!("disk: unpartitioned {name} volume");
                        crate::fs::mount(d, fs);
                    }
                }
            }
        }
        parts.extend(found);
    }
    // The boot partition is C: unless the loader brought a C.IMG: the one
    // the firmware booted from, by position, signature and, to tell apart
    // disks with the same layout, \RS2\KERNEL on it; failing that, the
    // first FAT partition holding \RS2\KERNEL.
    let boot = crate::boot_info().boot_device;
    // root=GUID (the installer writes it into the EFI system partition's
    // \RS2\CMDLINE when the system is on its own partition, HPFS or
    // JFS): that GPT partition is C:, whatever its file system.
    let root = crate::boot_info().cmdline().split_whitespace().find_map(|w| w.strip_prefix("root=")).map(|g| g.to_ascii_lowercase());
    let mut have_c = false;
    if let Some(g) = root.filter(|_| !crate::fs::has_boot_image(crate::boot_info())) {
        match parts.iter().position(|p| part::guid_text(&p.guid) == g) {
            Some(i) => {
                let p = parts.remove(i);
                match crate::fs::probe_mount(Arc::new(p)) {
                    Some((fs, name)) => {
                        crate::println!("boot partition {g}: {name}");
                        crate::fs::mount(2, fs);
                        have_c = true;
                    }
                    None => crate::println!("boot partition {g}: no file system rs2 can mount"),
                }
            }
            None => crate::println!("boot partition {g} not found"),
        }
    }
    if !have_c && !crate::fs::has_boot_image(crate::boot_info()) {
        let same = |p: &part::Partition| boot.kind == 1 && p.start == boot.start && p.count == boot.size;
        let signed = |p: &part::Partition| same(p) && has_boot_signature(p, &boot);
        let find = |f: &dyn Fn(&part::Partition) -> bool| parts.iter().position(f);
        let found = find(&|p| signed(p) && holds_kernel(p))
            .or_else(|| find(&|p| same(p) && holds_kernel(p)))
            .or_else(|| find(&signed))
            .or_else(|| find(&same))
            .or_else(|| find(&holds_kernel));
        match found {
            Some(i) => match crate::fs::fatfs::FatFs::mount(crate::api::harderr::wrap(Arc::new(parts.remove(i)))) {
                Ok(fs) => {
                    crate::fs::mount(2, fs);
                    BOOT_DRIVE.store(2, core::sync::atomic::Ordering::Relaxed);
                }
                Err(e) => crate::println!("boot partition: cannot mount ({e})"),
            },
            None => crate::println!("boot partition not found (start {})", boot.start),
        }
    }
    // Otherwise (a live boot, root=) the boot partition gets a letter
    // below like any other; it is told by position and signature, not by
    // \RS2\KERNEL alone: the internal disk's EFI partition has one too.
    let boot_part = if crate::fs::drive(2).is_some() && BOOT_DRIVE.load(core::sync::atomic::Ordering::Relaxed) == 2 {
        None
    } else {
        let same = |p: &part::Partition| boot.kind == 1 && p.start == boot.start && p.count == boot.size;
        let signed = |p: &part::Partition| same(p) && has_boot_signature(p, &boot);
        let find = |f: &dyn Fn(&part::Partition) -> bool| parts.iter().position(f);
        find(&|p| signed(p) && holds_kernel(p))
            .or_else(|| find(&|p| same(p) && holds_kernel(p)))
            .or_else(|| find(&signed))
            .map(|i| (Arc::as_ptr(&parts[i].dev) as *const u8 as usize, parts[i].start))
    };
    // Primary partitions, then logical drives; volumes OS/2 LVM gave a
    // drive letter get that letter, the others the rest in order.
    parts.sort_by_key(|p| !p.primary);
    let reserved = parts.iter().filter(|p| p.letter != 0).fold(0u32, |m, p| m | 1 << (p.letter - b'A'));
    RESERVED.store(reserved, core::sync::atomic::Ordering::Relaxed);
    for p in parts {
        let is_boot = boot_part == Some((Arc::as_ptr(&p.dev) as *const u8 as usize, p.start));
        let before = mounted_mask();
        (|| {
            WANT.store(if p.letter != 0 { p.letter - b'A' } else { 0 }, core::sync::atomic::Ordering::Relaxed);
            // An LVM volume with a letter is a drive whatever it holds, also
            // before FORMAT has written a file system on it.
            if p.letter != 0 && crate::fs::drive(p.letter - b'A').is_none() {
                let (d, t) = (p.letter - b'A', p.mbr_type);
                let fs = crate::fs::probe_volume(Arc::new(p));
                crate::println!("disk: LVM volume {}: ({}, partition type {t:#x})", (b'A' + d) as char, fs.name());
                crate::fs::mount(d, fs);
                return;
            }
            // GPT data partitions hold any file system: probe them.
            if p.mbr_type == 0 && (p.gpt_type == part::GPT_BASIC_DATA || p.gpt_type == part::GPT_LINUX_DATA) {
                match crate::fs::probe_mount(Arc::new(p)) {
                    Some((fs, name)) => {
                        if let Some(d) = next_letter() {
                            crate::println!("disk: {name} partition (GPT)");
                            crate::fs::mount(d, fs);
                        }
                    }
                    None => crate::println!("disk: GPT data partition with no file system rs2 can mount"),
                }
                return;
            }
            let fat = if p.mbr_type != 0 { is_fat_type(p.mbr_type) } else { p.gpt_type == part::GPT_EFI_SYSTEM };
            if !fat {
                match p.mbr_type {
                    // 0x07 is shared by HPFS, NTFS and exFAT: check the superblock.
                    0x07 => {
                        let p = Arc::new(p);
                        if !try_mount_hpfs(p.clone(), "disk: HPFS partition type 0x7") {
                            match crate::fs::probe_mount(p) {
                                Some((fs, name)) => {
                                    if let Some(d) = next_letter() {
                                        crate::println!("disk: {name} partition type 0x7");
                                        crate::fs::mount(d, fs);
                                    }
                                }
                                None => crate::println!("disk: partition type 0x7 holds no file system rs2 can mount"),
                            }
                        }
                    }
                    // OS/2 LVM: JFS volumes (others need LVM, not supported).
                    0x35 => match crate::fs::probe_mount(Arc::new(p)) {
                        Some((fs, name)) => {
                            if let Some(d) = next_letter() {
                                crate::println!("disk: {name} partition type 0x35");
                                crate::fs::mount(d, fs);
                            }
                        }
                        None => crate::println!("disk: partition type 0x35 is not a JFS volume rs2 can mount"),
                    },
                    // Linux: ext2/3/4 are read (read-only); others are not.
                    0x83 => match crate::fs::probe_mount(Arc::new(p)) {
                        Some((fs, name)) => {
                            if let Some(d) = next_letter() {
                                crate::println!("disk: {name} partition type 0x83 (read-only)");
                                crate::fs::mount(d, fs);
                            }
                        }
                        None => crate::println!("disk: partition type 0x83 holds no file system rs2 can mount"),
                    },
                    _ => {}
                }
                return;
            }
            let what = match p.mbr_type {
                0 => alloc::string::String::from("disk: FAT EFI system partition (GPT)"),
                t => alloc::format!("disk: FAT partition type {t:#x}"),
            };
            let p = Arc::new(p);
            if !try_mount_fat(p.clone(), &what) {
                // FAT partition types also carry exFAT (and FORMAT may
                // have put another file system there).
                if let Some((fs, name)) = crate::fs::probe_mount(p) {
                    if let Some(d) = next_letter() {
                        crate::println!("{what}: {name} volume");
                        crate::fs::mount(d, fs);
                    }
                }
            }
        })();
        if is_boot {
            let new = mounted_mask() & !before;
            if new != 0 {
                BOOT_DRIVE.store(new.trailing_zeros() as u8, core::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    WANT.store(0, core::sync::atomic::Ordering::Relaxed);
    // rs2's live ISO on a stick: the disc's own volume, after the boot one.
    for fs in hybrids {
        if let Some(d) = next_letter() {
            crate::println!("disk: ISO 9660 volume beside the partitions");
            crate::fs::mount(d, fs);
        }
    }
    // Every CD drive gets a letter, with or without a disc: the disc is
    // mounted when it is used (fs/cdrom.rs). Hard errors (medium removed)
    // go through the pop-up.
    for cd in optical {
        let has_disc = cd.sector_count() != 0;
        if let Some(d) = next_letter() {
            crate::fs::mount(d, crate::fs::cdrom::CdDrive::new(cd.clone(), has_disc));
        }
    }
    // Host folders (virtio-9p, virtio-fs) come after the CD drives.
    for (fs, tag) in shares {
        if let Some(d) = next_letter() {
            crate::println!("{}: host folder \"{tag}\" ({})", (b'A' + d) as char, fs.name());
            crate::fs::mount(d, fs);
        }
    }
    *DISKS.lock() = disks;
    // Diskette drives are A: and B:.
    for d in floppy::probe() {
        crate::fs::mount(d.unit, crate::fs::removable::Removable::new(d));
    }
}
