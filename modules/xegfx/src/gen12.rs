//! Gen12 (Xe-LP) registers, context layout, tables and workarounds, where
//! they differ from Gen9's (`regs`). From Linux's i915: intel_gt_regs.h,
//! intel_engine_regs.h, intel_lrc.c, intel_mocs.c, intel_workarounds.c
//! (the lists for Alder Lake-P, which Raptor Lake-P shares).

use alloc::vec::Vec;

use crate::regs::*;
use crate::Mmio;

/// The stolen memory's base, 64 bits wide since Gen11.
pub const BDSM_GEN11: u8 = 0xc0;

pub const FW: [(&str, u32, u32); 2] = [("render", 0xa278, 0x0d84), ("gt", 0xa188, 0x13_0044)];

pub const SLICE_ENABLE: u32 = 0x9138;
pub const DSS_ENABLE: u32 = 0x913c;
pub const EU_DISABLE: u32 = 0x9134;
pub const GUC_STATUS: u32 = 0xc000;
pub const FAULT: u32 = 0xcec4;

// Interrupts (Gen11's scheme): a master register, two banks of one bit per
// source, and for each bank a selector that makes the source's identity
// (class, instance, what happened) readable.
pub const MASTER: u32 = 0x19_0010;
pub const MASTER_ENABLE: u32 = 1 << 31;
pub const fn bank(n: u32) -> u32 {
    0x19_0018 + n * 4
}
pub const fn identity(n: u32) -> u32 {
    0x19_0060 + n * 4
}
pub const fn selector(n: u32) -> u32 {
    0x19_0070 + n * 4
}
pub const IDENTITY_VALID: u32 = 1 << 31;
/// The render engine in an identity: class 0 (bits 18:16), instance 0
/// (bits 25:20).
pub fn is_render(identity: u32) -> bool {
    identity & (7 << 16 | 0x3f << 20) == 0
}
/// The render engine's half is the upper one.
pub const RENDER_COPY_ENABLE: u32 = 0x19_0030;
pub const RENDER_MASK: u32 = 0x19_0090;
/// Everyone else's enables (written 0) and masks (written ~0): video and
/// enhancement engines, GuC, power management, crypto; the copy engine.
pub const OTHER_ENABLES: [u32; 4] = [0x19_0034, 0x19_0038, 0x19_003c, 0x19_0040];
pub const OTHER_MASKS: [u32; 7] = [0x19_00a0, 0x19_00a8, 0x19_00ac, 0x19_00d0, 0x19_00e8, 0x19_00ec, 0x19_00f0];
/// The display's interrupts as a whole, and the IMR of the "GU misc" and
/// PCU groups (IIR and IER follow it).
pub const DISPLAY_INT: u32 = 0x4_4200;
pub const MISC_IMR: [u32; 2] = [0x4_44f4, 0x4_44e4];
/// Which errors the engine reports (a set bit hides one); bit 0 is an
/// invalid instruction.
pub const RING_EMR: u32 = 0xb4;
pub const ERROR_INSTRUCTION: u32 = 1;

/// The command streamer timestamp's frequency (gen11_read_clock_frequency).
pub fn timestamp_hz(m: &Mmio) -> u64 {
    if m.r(0xa26c) & 1 != 0 {
        return 0; // from the "divide logic": not seen on these chips
    }
    let c = m.r(0xd00);
    let crystal = match c >> 3 & 7 {
        0 => 24_000_000,
        1 => 19_200_000,
        2 => 38_400_000,
        3 => 25_000_000,
        _ => 0,
    };
    crystal >> (3 - (c >> 1 & 3))
}

// The render engine.
pub const MODE_NO_LEGACY: u32 = 1 << 3;
pub const SQ_CONTENTS: u32 = 0x510;
pub const EXECLIST_CONTROL: u32 = 0x550;
pub const NONPRIV: u32 = 0x4d0;
const NOPID: u32 = 0x2094;

// The context status buffer is in the status page: 12 entries of two
// dwords from dword 0x10, the index last written in dword 0x2f.
pub const CSB_DW: usize = 0x10;
pub const CSB_WRITE_DW: usize = 0x2f;
pub const CSB_SIZE: u32 = 12;

/// The context switched to (lower dword) or away from (upper): none is ID
/// 0x7ff.
pub fn csb_idle(dw: u32) -> bool {
    dw >> 15 & 0x7ff == 0x7ff
}

// Commands.
pub const CS_MMIO: u32 = 1 << 19;
pub const PC0_HDC_FLUSH: u32 = 1 << 9;
pub const PC_TILE_CACHE_FLUSH: u32 = 1 << 28;
pub const PC_COMMAND_CACHE_INVALIDATE: u32 = 1 << 29;
pub const PC_DEPTH_STALL: u32 = 1 << 13;
const LOAD_REGISTER_REG: u32 = mi(0x2a, 1) | 1 << 18 | CS_MMIO;
const AUX_INV: u32 = 0x4208;

/// A PIPE_CONTROL with Gen12's second group of flags (in the command).
pub fn pipe(group0: u32, flags: u32, addr: u32, value: u32) -> [u32; 6] {
    [PIPE_CONTROL | group0, flags, addr, 0, value, 0]
}

/// The command pre-parser on or off around invalidations.
pub fn preparser(off: bool) -> u32 {
    MI_ARB_CHECK | 1 << 8 | off as u32
}

/// Throw away the cached compression table entries, and wait for it.
pub fn aux_invalidate() -> [u32; 8] {
    [mi_lri(1) | 1 << 17, AUX_INV, 1, mi(0x1c, 3) | 1 << 16 | 1 << 15 | 4 << 12, 0, AUX_INV, 0, 0]
}

// The logical ring context: the status page, 13 pages of state, and the
// page for the batch run before each restore.
pub const CTX_PAGES: usize = 15;
pub const CTX_BATCH_PAGE: usize = 14;
pub const CTX_TIMESTAMP: usize = 0x23;
pub const CTX_INDIRECT_PTR: usize = 0x15;
pub const CTX_INDIRECT_OFFSET: usize = 0x17;
pub const CTX_MI_MODE: usize = 0x61;
const CTX_GPR0: usize = 0x75;
const CTX_CMD_BUF_CCTL: usize = 0xb7;
pub const INDIRECT_OFFSET_DEFAULT: u32 = 0xd;

const BIG: [u32; 51] = {
    let mut a = [0u32; 51];
    let head = [0x588, 0x588, 0x588, 0x588, 0x588, 0x588, 0x28, 0x9c, 0xc0, 0x178, 0x17c, 0x358, 0x170, 0x150, 0x154, 0x158, 0x41c];
    let mut i = 0;
    while i < head.len() {
        a[i] = head[i];
        i += 1;
    }
    let mut r = 0x600;
    while r <= 0x67c {
        a[i] = r;
        i += 1;
        r += 4;
    }
    a[i] = 0x68;
    a[i + 1] = 0x84;
    a
};

/// i915's gen12_rcs_offsets.
pub const LAYOUT: [Group; 10] = [
    Group::Skip(1),
    Group::Lri(true, &[0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x1c0, 0x1c4, 0x1c8, 0x180, 0x2b4]),
    Group::Skip(5),
    Group::Lri(true, &[0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270]),
    Group::Lri(true, &[0x1b0, 0x5a8, 0x5ac]),
    Group::Skip(6),
    Group::Lri(false, &[0xc8]),
    Group::Skip(13),
    Group::Lri(true, &BIG),
    Group::Skip(1),
];

/// The batch before each context restore (gen12_emit_indirect_ctx_rcs):
/// restores the timestamp, the command buffer's cache setting and GPR 0
/// from the image `state` (the GTT address of the register state), and
/// invalidates the compression table and the state cache.
pub fn indirect_batch(state: u32) -> Vec<u32> {
    let load = |dw: usize| [MI_LOAD_REGISTER_MEM | CS_MMIO, 0x600, state + dw as u32 * 4, 0];
    let mut b = Vec::new();
    b.extend_from_slice(&load(CTX_TIMESTAMP));
    b.extend_from_slice(&[LOAD_REGISTER_REG, 0x600, 0x3a8, LOAD_REGISTER_REG, 0x600, 0x3a8]);
    b.extend_from_slice(&load(CTX_CMD_BUF_CCTL));
    b.extend_from_slice(&[LOAD_REGISTER_REG, 0x600, 0x84]);
    b.extend_from_slice(&load(CTX_GPR0));
    b.extend_from_slice(&aux_invalidate());
    b.extend_from_slice(&[mi_lri(1), 0x20d8, masked_on(1 << 6)]);
    while b.len() % 16 != 0 {
        b.push(MI_NOOP);
    }
    b
}

/// A register to change: bits to clear and set; a masked register takes
/// `clear << 16 | set`.
#[derive(Clone, Copy)]
pub struct Wa {
    pub reg: u32,
    pub clear: u32,
    pub set: u32,
    pub masked: bool,
}

const fn or(reg: u32, set: u32) -> Wa {
    Wa { reg, clear: 0, set, masked: false }
}
const fn on(reg: u32, bits: u32) -> Wa {
    Wa { reg, clear: bits, set: bits, masked: true }
}

impl Wa {
    pub fn apply(&self, m: &Mmio) {
        if self.masked {
            m.w(self.reg, self.clear << 16 | self.set);
        } else {
            m.w(self.reg, m.r(self.reg) & !self.clear | self.set);
        }
    }
    pub fn is(&self, v: u32) -> bool {
        v & (self.clear | self.set) == self.set
    }
    pub fn holds(&self, m: &Mmio) -> bool {
        self.is(m.r(self.reg))
    }
}

/// The firmware may have locked it: not taking its workaround is no error.
pub const MISCCPCTL: u32 = 0x9424;

/// For the whole GT. Reads of registers each subslice has go to
/// `subslice`, one that is there. (Wa_14011060649 is for the video
/// decoders, which this driver does not use.)
pub fn gt(subslice: u32) -> Vec<Wa> {
    alloc::vec![
        Wa { reg: 0xfdc, clear: 0x7f << 24, set: (subslice & 7) << 24, masked: false },
        // Wa_14011059788
        or(0x9550, 1 << 9),
        // Wa_14015795083
        Wa { reg: MISCCPCTL, clear: 1 << 1, set: 0, masked: false },
    ]
}

/// Border colours relative to the dynamic state; Wa_1406941453. RC6 loses
/// it, alone of all the driver sets.
pub const SAMPLER_MODE: Wa = on(0xe18c, 1 << 0 | 1 << 15);

/// Lost when the render engine is reset.
pub fn engine() -> Vec<Wa> {
    alloc::vec![
        // Commands without a cache setting of their own: uncached (MOCS 3)
        Wa { reg: RCS + 0xc4, clear: 0x3fff, set: (3 << 1) << 7 | 3 << 1, masked: true },
        SAMPLER_MODE,
        // Wa_22010271021
        on(0x20ec, 1 << 1),
        // Wa_1606931601, Wa_1409804808
        on(0xe4f4, 1 << 14 | 1 << 8),
        // Wa_14010919138
        or(0x20a0, 1 << 19),
        // Wa_14010229206
        on(0xe48c, 1 << 9),
        // Wa_1607297627
        on(RCS + 0x50, 1 << 7 | 1 << 12),
        // Preemption is each context's choice
        on(0x20e0, 1 << 14),
    ]
}

/// Registers programs' batches may use (tgl_whitelist_build).
pub fn open_registers() -> [u32; 12] {
    let mut v = [NOPID; 12];
    v[0] = 0x2348 | 1 << 28 | 1;
    v[1] = 0x7010;
    v[2] = 0x7018;
    v[3] = 0x7304;
    v
}

/// Written in each new context (gen12_ctx_workarounds_init).
pub fn context() -> [Wa; 5] {
    [
        on(0x7304, 1 << 9),
        // Preempt compute between thread groups
        Wa { reg: 0x2580, clear: 3 << 1, set: 1 << 1, masked: true },
        // Wa_16011163337, Wa_1608008084: the timers
        Wa { reg: FF_MODE2, clear: !0, set: 224 << 24 | 4 << 16, masked: false },
        // Wa_1806527549
        on(0x7018, 1 << 13),
        // Wa_1606376872
        on(0x7300, 1 << 6),
    ]
}

/// Reads back wrong (Wa_1608008084).
pub const FF_MODE2: u32 = 0x6604;

/// The context's list as commands.
pub fn context_lri() -> Vec<u32> {
    let list = context();
    let mut v = alloc::vec![mi_lri(list.len() as u32)];
    for w in list {
        v.extend_from_slice(&[w.reg, if w.masked { w.clear << 16 | w.set } else { w.set }]);
    }
    v.push(MI_NOOP);
    v
}

/// Wait until the dword at `va` of the context's address space is `v`.
pub fn semaphore(va: u64, v: u32) -> [u32; 5] {
    [mi(0x1c, 3) | 1 << 15 | 4 << 12, v, va as u32, (va >> 32) as u32, 0]
}

/// The cache types page table entries select: write-back but for 1
/// (write-combining), 2 (write-through) and 3 (uncached).
pub fn program_pat(m: &Mmio) {
    for (i, v) in [3, 1, 2, 0, 3, 3, 3, 3].into_iter().enumerate() {
        m.w(0x4800 + i as u32 * 4, v);
    }
}

/// The MOCS entry `i` of gen12_mocs_table: the LLC's and the L3's control
/// values. Entries not in the table are as entry 2.
pub fn mocs(i: u32) -> (u32, u32) {
    const UC: u32 = 1 | 1 << 2;
    const fn wb(lru: u32) -> u32 {
        3 | 1 << 2 | lru << 4
    }
    const AOM: u32 = 1 << 6;
    const L3_UC: u32 = 1 << 4;
    const L3_WB: u32 = 3 << 4;
    match i {
        3 | 51 => (UC, L3_UC),
        4 | 49 | 61 => (UC, L3_WB),
        5 | 50 | 60 | 62 | 63 => (wb(3), L3_UC),
        6 => (wb(1), L3_UC),
        7 => (wb(1), L3_WB),
        8 => (wb(2), L3_UC),
        9 => (wb(2), L3_WB),
        10 => (wb(3) | AOM, L3_UC),
        11 => (wb(3) | AOM, L3_WB),
        12 => (wb(1) | AOM, L3_UC),
        13 => (wb(1) | AOM, L3_WB),
        14 => (wb(2) | AOM, L3_UC),
        15 => (wb(2) | AOM, L3_WB),
        16 => (UC | 1 << 14, L3_UC),
        17 => (UC | 1 << 14, L3_WB),
        18 => (wb(3) | 3 << 17, L3_WB),
        19 => (wb(3) | 7 << 8, L3_WB),
        20 => (wb(3) | 3 << 8, L3_WB),
        21 => (wb(3) | 1 << 8, L3_WB),
        22 => (wb(3) | 1 << 7 | 3 << 8, L3_WB),
        23 => (wb(3) | 1 << 7 | 7 << 8, L3_WB),
        _ => (wb(3), L3_WB),
    }
}

pub fn program_mocs(m: &Mmio) {
    for i in 0..64 {
        m.w(0x4000 + i * 4, mocs(i).0);
    }
    program_l3_mocs(m);
}

/// (Lost when the render engine is reset.)
pub fn program_l3_mocs(m: &Mmio) {
    for i in 0..32 {
        m.w(LNCFCMOCS + i * 4, mocs(2 * i).1 | mocs(2 * i + 1).1 << 16);
    }
}
