//! Gen9 register numbers and command encodings, as in Linux's i915
//! (intel_gt_regs.h, intel_engine_regs.h, intel_gpu_commands.h).

// PCI configuration space.
pub const GMCH_CTRL: u8 = 0x50;
pub const BDSM: u8 = 0x5c;

// Forcewake (Gen9): name, request register, acknowledge register.
pub const FW_DOMAINS: [(&str, u32, u32); 3] = [
    ("render", 0xa278, 0x0d84),
    ("gt", 0xa188, 0x13_0044),
    ("media", 0xa270, 0x0d88),
];
pub const FORCEWAKE_KERNEL: u32 = 1;

pub const GDRST: u32 = 0x941c;
pub const GRDOM_RENDER: u32 = 1 << 1;
pub const RC_CONTROL: u32 = 0xa090;
pub const RC_STATE: u32 = 0xa094;
pub const RPSTAT1: u32 = 0xa01c;
pub const RP_STATE_CAP: u32 = 0x14_5998;
pub const FUSE2: u32 = 0x9120;
pub const EU_DISABLE0: u32 = 0x9134;
pub const FAULT_REG: u32 = 0x4094;
pub const PRIVATE_PAT_LO: u32 = 0x40e0;
pub const PRIVATE_PAT_HI: u32 = 0x40e4;
pub const GFX_FLSH_CNTL: u32 = 0x10_1008;
pub const PWR_WELL_CTL2: u32 = 0x4_5404;
/// Render engine MOCS table (64 entries) and the L3 MOCS table (two
/// 16-bit entries per register).
pub const GFX_MOCS: u32 = 0xc800;
pub const LNCFCMOCS: u32 = 0xb020;

// Display, pipe A, plane 1.
pub const PIPESRC_A: u32 = 0x6_001c;
pub const PLANE_CTL_1_A: u32 = 0x7_0180;
pub const PLANE_STRIDE_1_A: u32 = 0x7_0188;
pub const PLANE_SIZE_1_A: u32 = 0x7_0190;
pub const PLANE_SURF_1_A: u32 = 0x7_019c;

// Interrupts.
pub const MASTER_IRQ: u32 = 0x4_4200;
pub const MASTER_IRQ_CONTROL: u32 = 1 << 31;
pub const MASTER_GT_RCS: u32 = 1 << 0;
pub const fn gt_imr(n: u32) -> u32 {
    0x4_4304 + 0x10 * n
}
pub const fn gt_iir(n: u32) -> u32 {
    0x4_4308 + 0x10 * n
}
pub const fn gt_ier(n: u32) -> u32 {
    0x4_430c + 0x10 * n
}
/// Display and PCU interrupt enables (IER) and identities (IIR): pipes
/// A-C, port, misc, PCU; and the south display (SDE).
pub const DE_IER: [u32; 6] = [0x4_440c, 0x4_441c, 0x4_442c, 0x4_444c, 0x4_446c, 0x4_44ec];
pub const SDEIER: u32 = 0xc_400c;
pub const USER_INTERRUPT: u32 = 1 << 0;
pub const CS_MASTER_ERROR_INTERRUPT: u32 = 1 << 3;
pub const CONTEXT_SWITCH_INTERRUPT: u32 = 1 << 8;
pub const ENGINE_IRQS: u32 = USER_INTERRUPT | CS_MASTER_ERROR_INTERRUPT | CONTEXT_SWITCH_INTERRUPT;

// Render engine.
pub const RCS: u32 = 0x2000;
pub const RING_TAIL: u32 = 0x30;
pub const RING_HEAD: u32 = 0x34;
pub const RING_START: u32 = 0x38;
pub const RING_CTL: u32 = 0x3c;
pub const RING_IPEIR: u32 = 0x64;
pub const RING_IPEHR: u32 = 0x68;
pub const RING_INSTDONE: u32 = 0x6c;
pub const RING_ACTHD: u32 = 0x74;
pub const RING_HWS_PGA: u32 = 0x80;
pub const RING_HWSTAM: u32 = 0x98;
pub const RING_MI_MODE: u32 = 0x9c;
pub const RING_IMR: u32 = 0xa8;
pub const RING_EIR: u32 = 0xb0;
pub const RING_ESR: u32 = 0xb8;
pub const RING_RESET_CTL: u32 = 0xd0;
pub const RESET_CTL_REQUEST_RESET: u32 = 1 << 0;
pub const RESET_CTL_READY_TO_RESET: u32 = 1 << 1;
pub const RESET_CTL_CAT_ERROR: u32 = 1 << 2;
pub const RING_BBADDR: u32 = 0x140;
pub const RING_ELSP: u32 = 0x230;
pub const RING_EXECLIST_STATUS: u32 = 0x234;
pub const RING_CONTEXT_CONTROL: u32 = 0x244;
pub const RING_MODE: u32 = 0x29c;
pub const RING_TIMESTAMP: u32 = 0x358;
pub const RING_CSB: u32 = 0x370;
pub const RING_CSB_PTR: u32 = 0x3a0;
pub const CSB_ENTRIES: u32 = 6;
pub const CSB_ACTIVE_IDLE: u32 = 1 << 3;

pub const STOP_RING: u32 = 1 << 8;
pub const GFX_RUN_LIST_ENABLE: u32 = 1 << 15;

/// Command streamer timestamp frequency on Skylake (12 MHz).
pub const TIMESTAMP_HZ: u64 = 12_000_000;

// Commands.
pub const fn mi(op: u32, flags: u32) -> u32 {
    op << 23 | flags
}
pub const MI_NOOP: u32 = 0;
pub const MI_USER_INTERRUPT: u32 = mi(0x02, 0);
pub const MI_ARB_CHECK: u32 = mi(0x05, 0);
pub const MI_ARB_ON_OFF: u32 = mi(0x08, 0);
pub const MI_ARB_ENABLE: u32 = 1;
pub const MI_BATCH_BUFFER_END: u32 = mi(0x0a, 0);
pub const MI_STORE_DWORD_IMM: u32 = mi(0x20, 2);
pub const MI_USE_GGTT: u32 = 1 << 22;
pub const fn mi_lri(n: u32) -> u32 {
    mi(0x22, 2 * n - 1)
}
pub const MI_LRI_FORCE_POSTED: u32 = 1 << 12;
pub const MI_STORE_REGISTER_MEM: u32 = mi(0x24, 2) | MI_USE_GGTT;
pub const MI_LOAD_REGISTER_MEM: u32 = mi(0x29, 2) | MI_USE_GGTT;
/// Without bit 8 (PPGTT) the batch is fetched through the global GTT and
/// runs privileged.
pub const MI_BATCH_BUFFER_START: u32 = mi(0x31, 1);
/// Fetched through the context's PPGTT, and run unprivileged.
pub const MI_BB_PPGTT: u32 = 1 << 8;
pub const PIPE_CONTROL: u32 = 3 << 29 | 3 << 27 | 2 << 24 | (6 - 2);
pub const PC_FLUSH_L3: u32 = 1 << 27;
pub const PC_GLOBAL_GTT: u32 = 1 << 24;
pub const PC_STORE_DATA_INDEX: u32 = 1 << 21;
pub const PC_CS_STALL: u32 = 1 << 20;
pub const PC_TLB_INVALIDATE: u32 = 1 << 18;
pub const PC_QW_WRITE: u32 = 1 << 14;
pub const PC_RENDER_TARGET_CACHE_FLUSH: u32 = 1 << 12;
pub const PC_INSTRUCTION_CACHE_INVALIDATE: u32 = 1 << 11;
pub const PC_TEXTURE_CACHE_INVALIDATE: u32 = 1 << 10;
pub const PC_FLUSH_ENABLE: u32 = 1 << 7;
pub const PC_DC_FLUSH_ENABLE: u32 = 1 << 5;
pub const PC_VF_CACHE_INVALIDATE: u32 = 1 << 4;
pub const PC_CONST_CACHE_INVALIDATE: u32 = 1 << 3;
pub const PC_STATE_CACHE_INVALIDATE: u32 = 1 << 2;
pub const PC_DEPTH_CACHE_FLUSH: u32 = 1 << 0;

pub const fn pipe_control(flags: u32, addr: u32) -> [u32; 6] {
    [PIPE_CONTROL, flags, addr, 0, 0, 0]
}

// Logical ring context (Gen9 render): 22 pages, the per-process status
// page first, the register state from page 1.
pub const CTX_PAGES: usize = 22;
pub const CTX_CONTEXT_CONTROL: usize = 0x03;
pub const CTX_RING_HEAD: usize = 0x05;
pub const CTX_RING_TAIL: usize = 0x07;
pub const CTX_RING_START: usize = 0x09;
pub const CTX_RING_CTL: usize = 0x0b;
pub const CTX_INDIRECT_PTR: usize = 0x1b;
pub const CTX_INDIRECT_OFFSET: usize = 0x1d;
pub const CTX_PDP0_UDW: usize = 0x31;
pub const CTX_PDP0_LDW: usize = 0x33;
pub const CTX_MI_MODE: usize = 0x54;
pub const CTX_CTRL_RESTORE_INHIBIT: u32 = 1 << 0;
pub const CTX_CTRL_RS_CTX_ENABLE: u32 = 1 << 1;
pub const CTX_CTRL_SAVE_INHIBIT: u32 = 1 << 2;
pub const CTX_CTRL_INHIBIT_SYN_CTX_SWITCH: u32 = 1 << 3;
pub const INDIRECT_CTX_OFFSET_DEFAULT: u32 = 0x26;
/// Scratch dword in the per-process status page (i915's
/// LRC_PPHWSP_SCRATCH_ADDR), for writes with STORE_DATA_INDEX.
pub const PPHWSP_SCRATCH_ADDR: u32 = 0x34 * 4;

// Context descriptor.
pub const CTX_VALID: u32 = 1 << 0;
pub const CTX_FORCE_RESTORE: u32 = 1 << 2;
pub const CTX_LEGACY_64B: u32 = 3 << 3;
pub const CTX_PRIVILEGE: u32 = 1 << 8;

pub const fn masked_on(bits: u32) -> u32 {
    bits << 16 | bits
}
pub const fn masked_off(bits: u32) -> u32 {
    bits << 16
}
pub const fn masked_field(mask: u32, value: u32) -> u32 {
    mask << 16 | value
}

pub enum Group {
    Skip(usize),
    Lri(bool, &'static [u32]),
}

const BIG_LRI: [u32; 44] = {
    let mut a = [0u32; 44];
    let head = [0x28, 0x9c, 0xc0, 0x178, 0x17c, 0x358, 0x170, 0x150, 0x154, 0x158, 0x41c];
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
    a
};

/// Register layout of the Gen9 render context image (i915's
/// gen9_rcs_offsets): dwords skipped, then MI_LOAD_REGISTER_IMM groups
/// (forced posted or not) with each register's offset from the engine base.
pub const RCS_LAYOUT: [Group; 8] = [
    Group::Skip(1),
    Group::Lri(true, &[0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118, 0x1c0, 0x1c4, 0x1c8]),
    Group::Skip(3),
    Group::Lri(true, &[0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270]),
    Group::Skip(13),
    Group::Lri(false, &[0xc8]),
    Group::Skip(13),
    Group::Lri(true, &BIG_LRI),
];
