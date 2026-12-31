//! What GSP-RM 570.144 is given to start with. The offsets are those a C
//! compiler gives NVIDIA's structures of that release.

use alloc::vec::Vec;

use crate::chip::BootPath;
use crate::fw::PAGE;
use crate::layout::Places;
use crate::msgq::RING;

/// GSP registers (`NV_PGSP`, `NV_PFALCON_FALCON_*`, `NV_PRISCV_RISCV_*`).
pub const MAILBOX0: u32 = 0x11_0040;
pub const MAILBOX1: u32 = 0x11_0044;
pub const FALCON_OS: u32 = 0x11_0080;
pub const HWCFG2: u32 = 0x11_00f4;
/// In `HWCFG2`: the GSP is closed to the CPU while it starts.
pub const LOCKDOWN: u32 = 1 << 13;
/// Written after each message: GSP-RM's bell.
pub const DOORBELL: u32 = 0x11_0c00;
pub const CPUCTL: u32 = 0x11_1388;
pub const HALTED: u32 = 1 << 4;
pub const ACTIVE: u32 = 1 << 7;

const MB: u64 = 1 << 20;
/// What the PMU keeps for itself below the end of memory: 8 MB, 16 MB and
/// 4 KB, on 128 KB.
const PMU: u32 = 0x182_0000;
pub const FRTS_SIZE: u32 = 0x10_0000;

/// How far below the end of video memory FRTS starts.
pub fn frts_offset() -> u64 {
    (0x22_0000 + 0x1000 + u64::from(PMU)).next_multiple_of(2 * MB)
}

/// GSP-RM's heap for a card with `fb_mb` megabytes.
pub fn heap(fb_mb: u32, path: BootPath) -> u64 {
    let gb = u64::from(fb_mb).div_ceil(1024);
    let own = if path == BootPath::Fsp { 14 } else { 8 };
    (22 + own + 96) * MB + (gb * (96 << 10)).next_multiple_of(MB)
}

struct Block(Vec<u8>);

impl Block {
    fn new(len: usize) -> Block {
        Block(alloc::vec![0; len])
    }
    fn b(&mut self, at: usize, v: u8) {
        self.0[at] = v;
    }
    fn d(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn q(&mut self, at: usize, v: u64) {
        self.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
}

/// Where the pieces are in system memory.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pieces {
    /// The first page of the page lists, and the image's size.
    pub gsp: u64,
    pub gsp_size: u64,
    pub bootloader: u64,
    pub bootloader_size: u64,
    pub code: u32,
    pub data: u32,
    pub manifest: u32,
    pub signature: u64,
    pub signature_size: u64,
}

/// `GspFwWprMeta`. The places in video memory are filled in by the FMC.
pub fn wpr_meta(p: &Pieces, fb_mb: u32) -> Vec<u8> {
    let mut m = pieces(p);
    m.q(104, 0x22_0000);
    m.q(128, heap(fb_mb, BootPath::Fsp));
    m.q(160, FRTS_SIZE.into());
    m.q(192, 0x2_0000);
    m.d(244, PMU);
    m.0
}

/// The same for the Booter, which is told the places.
pub fn wpr_meta_at(p: &Pieces, l: &Places) -> Vec<u8> {
    let mut m = pieces(p);
    let all = [
        l.outside,
        l.outside,
        l.outside_size,
        l.start,
        l.heap,
        l.heap_size,
        l.gsp,
        l.bootloader,
        l.frts,
        l.frts_size,
        l.end,
        l.fb,
        l.vga,
        l.fb - l.vga,
    ];
    all.into_iter().enumerate().for_each(|(i, v)| m.q(88 + i * 8, v));
    m.0
}

fn pieces(p: &Pieces) -> Block {
    let mut m = Block::new(256);
    m.q(0, 0xdc3a_ae21_371a_60b3);
    m.q(8, 1);
    m.q(16, p.gsp);
    m.q(24, p.gsp_size);
    m.q(32, p.bootloader);
    m.q(40, p.bootloader_size);
    m.q(48, p.code.into());
    m.q(56, p.data.into());
    m.q(64, p.manifest.into());
    m.q(72, p.signature);
    m.q(80, p.signature_size);
    m
}

/// `GSP_FMC_BOOT_PARAMS`: where the FMC finds the above and GSP-RM's
/// kernel its list of memory areas.
pub fn fmc_params(wpr_meta: u64, areas: u64) -> Vec<u8> {
    /// `GSP_DMA_TARGET_COHERENT_SYSTEM`.
    const COHERENT: u32 = 1;
    let mut m = Block::new(80);
    m.d(8, COHERENT);
    m.d(12, 256);
    m.q(16, wpr_meta);
    m.b(36, 1);
    m.d(40, COHERENT);
    m.q(48, areas);
    m.0
}

/// The logs GSP-RM's tasks write, 64 KB each: dword pairs after a counter
/// and the list of their own pages.
pub const LOGS: [&str; 5] = ["LOGINIT", "LOGINTR", "LOGRM", "LOGMNOC", "LOGKRNL"];
pub const LOG_SIZE: usize = 0x1_0000;

/// The start of a log at `addr`: no entries, then its pages.
pub fn log_header(addr: u64) -> Vec<u8> {
    let mut m = Block::new(8 + LOG_SIZE / PAGE * 8);
    (0..LOG_SIZE / PAGE).for_each(|i| m.q(8 + i * 8, addr + (i * PAGE) as u64));
    m.0
}

/// The memory areas GSP-RM's kernel gets: the logs, then the arguments.
pub fn areas(logs: &[u64; LOGS.len()], arguments: u64) -> Vec<u8> {
    let mut m = Block::new(32 * (LOGS.len() + 1));
    let all = LOGS.iter().zip(logs).map(|(&n, &a)| (n, a, LOG_SIZE)).chain([("RMARGS", arguments, PAGE)]);
    for (i, (name, addr, size)) in all.enumerate() {
        let at = i * 32;
        m.q(at, name.bytes().fold(0, |id, c| id << 8 | u64::from(c)));
        m.q(at + 8, addr);
        m.q(at + 16, size as u64);
        // Contiguous, in system memory.
        m.b(at + 24, 1);
        m.b(at + 25, 1);
    }
    m.0
}

/// `GSP_ARGUMENTS_CACHED`: the message rings.
pub fn arguments(rings: u64) -> Vec<u8> {
    let mut m = Block::new(72);
    m.q(0, rings);
    m.d(8, crate::msgq::LISTED as u32);
    m.q(16, PAGE as u64);
    m.q(24, (PAGE + RING) as u64);
    // Its stack in the GSP's own memory, the default.
    m.b(48, 1);
    m.0
}

/// The card on the PCI bus.
#[derive(Clone, Copy, Debug, Default)]
pub struct Card {
    pub bar0: u64,
    pub bar1: u64,
    pub bar3: u64,
    pub bdf: u16,
    /// Configuration dwords 0 and 0x2c, and the revision.
    pub id: u32,
    pub subsystem: u32,
    pub revision: u8,
    /// PCI Express link capabilities.
    pub link: u32,
}

/// `GspSystemInfo`. The ACPI part stays empty: no laptop power switching.
pub fn system_info(c: &Card, path: BootPath) -> Vec<u8> {
    let mut m = Block::new(928);
    m.q(0, c.bar0);
    m.q(8, c.bar1);
    m.q(16, c.bar3);
    m.q(32, c.bdf.into());
    m.q(72, 0x7fff_ffff_f000);
    // Where the registers mirror the PCI configuration space.
    m.d(80, if path == BootPath::Fsp { 0x9_2000 } else { 0x8_8000 });
    m.d(84, 0x1000);
    m.d(88, c.id);
    m.d(92, c.subsystem);
    m.d(96, c.revision.into());
    m.d(900, c.link);
    m.q(920, PAGE as u64);
    m.0
}

/// The registry table: names and dwords. These are the ones nouveau sets.
pub fn registry() -> Vec<u8> {
    const KEYS: [(&str, u32); 3] = [("RMSecBusResetEnable", 1), ("RMForcePcieConfigSave", 1), ("RMDevidCheckIgnore", 1)];
    let mut m = Block::new(8 + 16 * KEYS.len());
    m.d(4, KEYS.len() as u32);
    for (i, (name, v)) in KEYS.into_iter().enumerate() {
        let at = 8 + i * 16;
        m.d(at, m.0.len() as u32);
        m.b(at + 4, 1);
        m.d(at + 8, v);
        m.d(at + 12, 4);
        m.0.extend(name.bytes().chain([0]));
    }
    m.d(0, m.0.len() as u32);
    m.0
}

/// `rpc_unloading_guest_driver`: for good, not to sleep.
pub fn unloading() -> Vec<u8> {
    alloc::vec![0; 8]
}

/// `GspStaticConfigInfo`: what GSP-RM says about the card.
pub const STATIC_INFO: usize = 1656;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticInfo {
    pub name: alloc::string::String,
    pub memory: u64,
    pub client: u32,
    pub device: u32,
    pub subdevice: u32,
    /// The largest part of video memory that is free to use.
    pub free: (u64, u64),
}

pub fn static_info(b: &[u8]) -> crate::Result<StaticInfo> {
    let d = |at| crate::rd32(b, at);
    let name = b.get(1260..1324).ok_or(crate::Error::Truncated)?;
    let name = name.split(|&c| c == 0).next().unwrap_or_default();
    let q = |at| Ok(u64::from(d(at)?) | u64::from(d(at + 4)?) << 32);
    let mut free = (0, 0);
    for i in 0..d(344)?.min(16) as usize {
        let at = 352 + i * 48;
        // First and last byte; how much of it is taken; protected.
        let (base, last, taken) = (q(at)?, q(at + 8)?, q(at + 16)?);
        let len = last.checked_sub(base).ok_or(crate::Error::BadLayout)?.saturating_add(1);
        if taken == 0 && b.get(at + 30) == Some(&0) && len > free.1 {
            free = (base, len);
        }
    }
    Ok(StaticInfo {
        free,
        name: name.iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { '?' }).collect(),
        memory: q(1224)?,
        client: d(1600)?,
        device: d(1604)?,
        subdevice: d(1608)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rd32;

    #[test]
    fn blocks() {
        assert_eq!(frts_offset(), 0x1c0_0000);
        assert_eq!((heap(8151, BootPath::Fsp), heap(32 << 10, BootPath::Fsp)), (133 * MB, 135 * MB));
        assert_eq!((heap(12282, BootPath::Booter), heap(24564, BootPath::Booter)), (128 * MB, 129 * MB));
        let m = wpr_meta(&Pieces { gsp: 0x1000, signature: 0x2000, ..Pieces::default() }, 8151);
        assert_eq!((m.len(), rd32(&m, 0), rd32(&m, 16), rd32(&m, 72)), (256, Ok(0x371a_60b3), Ok(0x1000), Ok(0x2000)));
        let a = areas(&[0x10000, 0x20000, 0x30000, 0x40000, 0x50000], 0x60000);
        // "LOGINIT" as a number, its last letter lowest.
        assert_eq!((&a[..8], a.len()), (&b"TINIGOL\0"[..], 192));
        assert_eq!((rd32(&a, 160 + 8), a[160 + 24]), (Ok(0x60000), 1));
        let l = log_header(0x10000);
        assert_eq!((rd32(&l, 0), rd32(&l, 8), rd32(&l, 8 + 15 * 8)), (Ok(0), Ok(0x10000), Ok(0x1f000)));
        assert_eq!((system_info(&Card::default(), BootPath::Fsp).len(), arguments(0).len(), fmc_params(0, 0).len()), (928, 72, 80));
    }

    #[test]
    fn keys() {
        let r = registry();
        assert_eq!((rd32(&r, 0), rd32(&r, 4), rd32(&r, 8)), (Ok(r.len() as u32), Ok(3), Ok(56)));
        assert_eq!(&r[56..76], b"RMSecBusResetEnable\0");
        let third = rd32(&r, 8 + 32).unwrap() as usize;
        assert_eq!(&r[third..], b"RMDevidCheckIgnore\0");
    }

    #[test]
    fn info() {
        let mut b = alloc::vec![0u8; STATIC_INFO];
        b[1260..1268].copy_from_slice(b"RTX\x015070");
        b[1229] = 2;
        // Three parts of video memory, the largest one taken.
        b[344] = 3;
        for (i, (base, last, taken)) in [(0u64, 0x0fffu64, 0u64), (0x1000, 0x2fff, 0), (0x3000, 0xffff, 1)].into_iter().enumerate() {
            for (n, v) in [base, last, taken].into_iter().enumerate() {
                b[352 + i * 48 + n * 8..][..8].copy_from_slice(&v.to_le_bytes());
            }
        }
        let i = static_info(&b).unwrap();
        assert_eq!(i.free, (0x1000, 0x2000));
        assert_eq!((i.name.as_str(), i.memory), ("RTX?5070", 0x200_0000_0000));
        assert!(static_info(&b[..1600]).is_err());
    }
}
