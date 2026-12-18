//! `cargo xtask bmdisk [-o IMG] [--size MB]`: a test disk for the Boot
//! Manager (docs/UTILITIES.md, "Boot Manager"), an MBR disk with OS/2 LVM
//! tables laid out by `crates/lvm` as rs2's LVM does it:
//!
//! - the Boot Manager (cylinder 0, active), from the build's BIOSBOOT.BIN,
//! - `rs2 A` (primary, FAT32, C:) and `rs2 B` (logical, FAT32): each a copy
//!   of the boot tree (`RS2\KERNEL`, `RS2\MODULES\C.IMG`...) with
//!   `RS2\WHICH` saying which it is,
//! - `Test system` (primary): tests/bootmgr's boot sector, which reports
//!   how the Boot Manager started it,
//!
//! all three on the menu, with no default (the menu waits). Boot it with
//! `cargo xtask run --bios --boot-hdd --hdd IMG`.

use std::path::Path;

use lvm::bootmgr;
use lvm::Layout;

use crate::image::{self, MemDisk};

impl lvm::Disk for MemDisk {
    fn sectors(&self) -> u64 {
        self.0.borrow().len() as u64 / 512
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), u32> {
        let o = lba as usize * 512;
        buf.copy_from_slice(self.0.borrow().get(o..o + buf.len()).ok_or(27u32)?);
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), u32> {
        let o = lba as usize * 512;
        self.0.borrow_mut().get_mut(o..o + buf.len()).ok_or(27u32)?.copy_from_slice(buf);
        Ok(())
    }
}

pub fn make(esp: &Path, bios: &Path, testvbr: &Path, size_mb: u64, out: &Path) -> Result<(), String> {
    let bios = std::fs::read(bios).map_err(|e| format!("{}: {e}", bios.display()))?;
    let vbr = std::fs::read(testvbr).map_err(|e| format!("{}: {e}", testvbr.display()))?;
    let mut files = Vec::new();
    crate::walk(esp, "", &mut files);
    let total: u64 = files.iter().map(|(s, _)| std::fs::metadata(s).map(|m| m.len()).unwrap_or(0)).sum();
    let part_mb = (total * 11 / 10 >> 20) + 64;
    let size_mb = size_mb.max(2 * part_mb + 64);
    let d = MemDisk(std::cell::RefCell::new(vec![0u8; (size_mb << 20) as usize]));
    let mut seed = 0x2026_1218u32;
    let mut l = Layout::read(&d).map_err(|e| format!("{e:?}"))?;
    let e = |e: lvm::Error| format!("{e:?}");
    let bm = l.install_boot_manager(&mut seed).map_err(e)?;
    let bm_start = l.parts[bm].start;
    let f = l.free(false)[0];
    let a = l.create(f, part_mb, false, false, 0x0c, "RS2A", &mut seed).map_err(e)?;
    l.set_volume(a, "rs2 A", b'C', &mut seed).map_err(e)?;
    l.set_on_menu(a, true).map_err(e)?;
    let f = l.free(false)[0];
    let t = l.create(f, 8, false, false, 0x7f, "TESTOS", &mut seed).map_err(e)?;
    l.set_volume(t, "Test system", 0, &mut seed).map_err(e)?;
    l.set_on_menu(t, true).map_err(e)?;
    let f = l.free(true)[0];
    let b = l.create(f, part_mb, true, false, 0x0c, "RS2B", &mut seed).map_err(e)?;
    l.set_volume(b, "rs2 B", 0, &mut seed).map_err(e)?;
    l.set_on_menu(b, true).map_err(e)?;
    l.write(&d, &mut seed).map_err(e)?;
    let l = Layout::read(&d).map_err(e)?;
    let bm = l.boot_manager().ok_or("no Boot Manager")?;
    assert_eq!(l.parts[bm].start, bm_start);
    bootmgr::write_boot_manager(&d, &l.parts[bm], 0x80, &bios, None).map_err(e)?;
    for (name, label) in [("rs2 A", "RS2A"), ("rs2 B", "RS2B")] {
        let p = &l.parts[l.volume_index(name).unwrap()];
        let which = std::env::temp_dir().join(format!("rs2-which-{label}"));
        std::fs::write(&which, format!("{name}\r\n")).unwrap();
        let mut fl = files.clone();
        fl.push((which, "RS2\\WHICH".into()));
        let (vol, _) = image::fat_volume(&fl, label, (p.count * 512) as usize, p.start as u32, Some(fat::FatType::Fat32));
        d.0.borrow_mut()[(p.start * 512) as usize..][..vol.len()].copy_from_slice(&vol);
        println!("{name}: sector {} ({} MB)", p.start, p.count / 2048);
    }
    let p = &l.parts[l.volume_index("Test system").unwrap()];
    d.0.borrow_mut()[(p.start * 512) as usize..][..512].copy_from_slice(&vbr[..512]);
    println!("Test system: sector {}; Boot Manager: sector {}", p.start, bm_start);
    std::fs::write(out, d.0.into_inner()).map_err(|e| format!("{}: {e}", out.display()))
}
