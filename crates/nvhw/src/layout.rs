//! The top of video memory as GSP-RM's boot divides it (Turing to Ada):
//! the VGA workspace at the end, below it the 1 MB region FWSEC fills
//! (FRTS), the first part of the write-protected region WPR2.

use crate::{is_error, Error, Result};

/// `NV_USABLE_FB_SIZE_IN_MB` (Ampere and later).
pub const USABLE_FB_MB: u32 = 0x11_83a4;
/// `NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE` (Turing).
pub const LOCAL_MEMORY_RANGE: u32 = 0x10_0ce0;
/// `NV_PDISP_VGA_WORKSPACE_BASE`.
pub const VGA_WORKSPACE: u32 = 0x62_5f04;
/// `NV_FUSE_STATUS_OPT_DISPLAY` (Ampere and later): bit 0 set, no display.
pub const FUSE_DISPLAY: u32 = 0x82_0c04;
/// `NV_PFB_PRI_MMU_WPR2_ADDR_LO/HI`.
pub const WPR2_LO: u32 = 0x1f_a824;
pub const WPR2_HI: u32 = 0x1f_a828;
/// The GPU's own start-up (GFW): bit 0 of the first makes the second
/// readable, whose low byte is 0xff once it has finished.
pub const GFW_BOOT_MASK: u32 = 0x11_8128;
pub const GFW_BOOT: u32 = 0x11_8234;
/// `NV_THERM_I2CS_SCRATCH_FSP_BOOT_COMPLETE` (Blackwell): 0xff when the
/// FSP is up.
pub const FSP_BOOT: u32 = 0xad_00bc;

const MB: u64 = 1 << 20;

/// Turing's memory size register in megabytes.
pub fn local_memory_mb(v: u32) -> Option<u32> {
    if is_error(v) {
        return None;
    }
    let bytes = u64::from(v >> 4 & 0x3f) << ((v & 0xf) + 20);
    let bytes = if v & 1 << 30 != 0 { bytes / 16 * 15 } else { bytes };
    Some((bytes >> 20) as u32)
}

/// WPR2 as the memory controller has it: `None` when it is not set up,
/// which it must not be before GSP-RM is started.
pub fn wpr2(lo: u32, hi: u32) -> Option<(u64, u64)> {
    if is_error(lo) || is_error(hi) || hi >> 4 == 0 {
        return None;
    }
    Some((u64::from(lo >> 4) << 12, u64::from(hi >> 4) << 12))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub fb: u64,
    pub vga: u64,
    pub frts: u64,
    pub frts_size: u64,
}

/// `vga_workspace` is the register's value, `None` on a card without a
/// display engine.
pub fn layout(fb_mb: u32, vga_workspace: Option<u32>) -> Result<Layout> {
    if is_error(fb_mb) || !(256..1 << 20).contains(&fb_mb) {
        return Err(Error::BadLayout);
    }
    let fb = u64::from(fb_mb) * MB;
    let last = fb - MB;
    let vga = match vga_workspace {
        Some(v) if v & 8 != 0 => {
            let a = u64::from(v & 0xffff_ff00) << 8;
            if a < last {
                fb - 0x2_0000
            } else if a < fb {
                a
            } else {
                return Err(Error::BadLayout);
            }
        }
        _ => last,
    };
    Ok(Layout { fb, vga, frts: (vga & !0x1_ffff) - MB, frts_size: MB })
}

/// All of the top of video memory with GSP-RM in it, from low to high: a
/// heap outside WPR2, then in it the description of all this, GSP-RM's
/// heap, its image, its boot loader and FRTS; the VGA workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Places {
    pub outside: u64,
    pub outside_size: u64,
    pub start: u64,
    pub heap: u64,
    pub heap_size: u64,
    pub gsp: u64,
    pub bootloader: u64,
    pub frts: u64,
    pub frts_size: u64,
    pub end: u64,
    pub vga: u64,
    pub fb: u64,
}

/// For images and a heap of these sizes.
pub fn places(l: &Layout, gsp: u64, bootloader: u64, heap: u64) -> Result<Places> {
    let below = |top: u64, size: u64, align: u64| top.checked_sub(size).map(|a| a & !(align - 1)).ok_or(Error::BadLayout);
    let boot = below(l.frts, bootloader, 0x1000)?;
    let image = below(boot, gsp, 0x1_0000)?;
    let heap = below(image, heap, MB)?;
    let start = below(heap, 256, MB)?;
    Ok(Places {
        outside: below(start, MB, MB)?,
        outside_size: MB,
        start,
        heap,
        heap_size: (image - heap) & !(MB - 1),
        gsp: image,
        bootloader: boot,
        frts: l.frts,
        frts_size: l.frts_size,
        end: l.vga & !0x1_ffff,
        vga: l.vga,
        fb: l.fb,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_top() {
        let l = layout(12282, None).unwrap();
        let p = places(&l, 0x3c9_9000, 0x8000, 128 * MB).unwrap();
        // In order, on their boundaries, nothing overlapping.
        assert_eq!((p.end, p.frts + p.frts_size, p.fb - p.vga), (l.vga, p.end, MB));
        assert!(p.bootloader + 0x8000 <= p.frts && p.gsp + 0x3c9_9000 <= p.bootloader);
        assert!(p.heap_size >= 128 * MB && p.heap + p.heap_size <= p.gsp);
        assert!(p.start + 256 <= p.heap && p.outside + p.outside_size == p.start);
        assert_eq!((p.gsp % 0x1_0000, (p.start | p.heap | p.outside) % MB), (0, 0));
        // Too little memory for all of it.
        assert_eq!(places(&layout(256, None).unwrap(), 1 << 28, 0x8000, MB), Err(Error::BadLayout));
    }

    #[test]
    fn regions() {
        // 12 GB, the workspace the firmware set up in the last megabyte.
        let l = layout(12288, Some(((0x3_0000_0000u64 - 0x4_0000) >> 8) as u32 | 8)).unwrap();
        assert_eq!((l.vga, l.frts), (0x2_fffc_0000, 0x2_ffec_0000));
        let l = layout(12288, None).unwrap();
        assert_eq!((l.vga, l.frts), (0x2_fff0_0000, 0x2_ffe0_0000));
        // A workspace lower down: the last 128 KB are used.
        assert_eq!(layout(8192, Some(8 | 0x100)).unwrap().vga, 0x2_0000_0000 - 0x2_0000);
        for bad in [0, 255, u32::MAX, 0xbadf_5040] {
            assert_eq!(layout(bad, None), Err(Error::BadLayout));
        }
    }

    #[test]
    fn registers() {
        assert_eq!(local_memory_mb(0x18a), Some(24 << 10));
        assert_eq!(local_memory_mb(0xbadf_1100), None);
        assert_eq!(wpr2(0x1f_ffe0, 0), None);
        assert_eq!(wpr2(0x2ff_e000, 0x2ff_ff00), Some((0x2_ffe0_0000, 0x2_ffff_0000)));
    }
}
