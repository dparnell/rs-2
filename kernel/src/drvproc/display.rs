//! A display adapter driven by a module in a process (`ddk::display` asks
//! these). The kernel draws into the framebuffer itself, and gives PM
//! programs its memory: so what the driver says lies where must be its
//! adapter's memory.

use super::*;

use rs2_ddk::Framebuffer;

/// For any of it: a mode change may wait for a panel or a clock.
const DISPLAY_MS: u64 = 10_000;

/// The most modes `ddk::display::modes` takes.
const MODES: usize = 64;

impl Driver {
    fn is_its_memory(&self, at: u64, size: u64) -> bool {
        let inside = size != 0
            && at.checked_add(size).is_some_and(|end| self.functions.lock().iter().any(|f| f.bars.iter().any(|&(b, n)| at >= b && end <= b + n)));
        if !inside {
            crate::println!("drvproc: {}: video memory at {at:#x} ({size:#x} bytes) is not its adapter's; refused", self.file);
        }
        inside
    }

    pub fn display_modes(&self, object: u64) -> Vec<(u32, u32)> {
        let Some(a) = self.call(proto::OP_DISPLAY_MODES, object, [0; 4], &[], MODES * 8, Some(DISPLAY_MS)) else { return Vec::new() };
        let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        a.data.chunks_exact(8).map(|m| (word(&m[..4]), word(&m[4..]))).collect()
    }

    pub fn display_set_mode(&self, object: u64, w: u32, h: u32) -> Option<Framebuffer> {
        let a = self.call(proto::OP_DISPLAY_SET_MODE, object, [w as u64, h as u64, 0, 0], &[], size_of::<Framebuffer>(), Some(DISPLAY_MS))?;
        let fb: Framebuffer = proto::take(&mut &a.data[..]).filter(|_| a.status != 0)?;
        // (The rest of it `ddk::display` checks.)
        let sound = (fb.width, fb.height) == (w, h) && fb.stride <= 0x1_0000;
        (sound && self.is_its_memory(fb.base, fb.size)).then_some(fb)
    }

    pub fn display_pm_area(&self, object: u64) -> Option<(u64, u64)> {
        let a = self.call(proto::OP_DISPLAY_PM_AREA, object, [0; 4], &[], 0, Some(DISPLAY_MS))?;
        (a.status != 0 && a.vals[0] % PAGE == 0 && self.is_its_memory(a.vals[0], a.vals[1])).then_some((a.vals[0], a.vals[1]))
    }

    pub fn display_preferred(&self, object: u64) -> Option<(u32, u32)> {
        let a = self.call(proto::OP_DISPLAY_PREFERRED, object, [0; 4], &[], 0, Some(DISPLAY_MS))?;
        (a.status != 0).then_some((a.vals[0] as u32, a.vals[1] as u32))
    }
}
