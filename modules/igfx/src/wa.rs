//! Gen9 hardware workarounds, from Linux's i915 (intel_workarounds.c:
//! gen9/skl GT, render engine and context lists; intel_lrc.c: the
//! indirect context batch).

use alloc::vec::Vec;

use super::regs::*;
use super::Mmio;

/// A workaround on one register: bits to clear, bits to set, and for
/// masked registers (upper 16 bits write-enable) the write is
/// `mask << 16 | set`.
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
const fn clr(reg: u32, clear: u32) -> Wa {
    Wa { reg, clear, set: 0, masked: false }
}
const fn clr_set(reg: u32, clear: u32, set: u32) -> Wa {
    Wa { reg, clear, set, masked: false }
}
const fn m_en(reg: u32, bits: u32) -> Wa {
    Wa { reg, clear: bits, set: bits, masked: true }
}
const fn m_dis(reg: u32, bits: u32) -> Wa {
    Wa { reg, clear: bits, set: 0, masked: true }
}
const fn m_field(reg: u32, mask: u32, value: u32) -> Wa {
    Wa { reg, clear: mask, set: value, masked: true }
}

impl Wa {
    /// The value an MI_LOAD_REGISTER_IMM or MMIO write of a masked
    /// register takes.
    pub fn masked_value(&self) -> u32 {
        self.clear << 16 | self.set
    }

    pub fn apply(&self, m: &Mmio) {
        if self.masked {
            m.w(self.reg, self.masked_value());
        } else {
            let v = m.r(self.reg);
            m.w(self.reg, (v & !self.clear) | self.set);
        }
    }

    /// Whether `v` (read back) shows the workaround.
    pub fn holds(&self, v: u32) -> bool {
        let mask = self.clear | self.set;
        v & mask == self.set
    }
}

/// What kind of Gen9 part this is.
#[derive(Clone, Copy)]
pub struct Part {
    pub device: u16,
    pub rev: u8,
    /// Slice and subslice to steer multicast register reads to (MCR).
    pub slice: u32,
    pub subslice: u32,
    /// IZ hashing for GT_MODE: per slice, 0 or 3 - the one subslice with
    /// 7 EUs.
    pub iz_hash: [u32; 3],
}

impl Part {
    pub fn skylake(&self) -> bool {
        self.device >> 8 == 0x19
    }
    pub fn coffee_lake(&self) -> bool {
        matches!(self.device >> 8, 0x3e | 0x9b)
    }
}

/// GT workarounds (gen9_gt_workarounds_init, skl_gt_workarounds_init).
pub fn gt(p: &Part) -> Vec<Wa> {
    let mut v = Vec::new();
    // WaProgramMgsrForCorrectSliceSpecificMmioReads
    v.push(clr_set(0xfdc, 3 << 26 | 3 << 24, (p.slice & 3) << 26 | (p.subslice & 3) << 24));
    // WaDisableKillLogic (not CFL/CML), WaDisableHDCInvalidation
    let mut ecochk = 1 << 25;
    if !p.coffee_lake() {
        ecochk |= 1 << 8;
    }
    v.push(or(0x4090, ecochk));
    // WaCompressedResourceSamplerPbeMediaNewHashMode (LLC): MMCD_PCLA, HOTSPOT_EN
    v.push(or(0x4ddc, 1 << 31 | 1 << 27));
    if p.skylake() {
        // WaDisableGafsUnitClkGating
        v.push(or(0x940c, 1 << 14));
        // WaInPlaceDecompressionHang (before stepping H0)
        if p.rev < 7 {
            v.push(or(0x4ab0, 1 << 18));
        }
    }
    v
}

/// Render engine workarounds (rcs_engine_wa_init, Gen9 parts).
pub fn engine() -> Vec<Wa> {
    alloc::vec![
        // FF_SLICE_CS_CHICKEN1: per-context preemption control
        m_en(0x20e0, 1 << 14),
        // WaEnableGapsTsvCreditFix
        or(0xb004, 1 << 7),
        // WaContextSwitchWithConcurrentTLBInvalidate
        m_en(0x20d4, 1 << 2),
        // WaEnableLbsSlaRetryTimerDecrement; no eviction perf fix
        clr_set(0xb11c, 1 << 8, 1 << 2),
        // WaOCLCoherentLineFlush; no non-IA coherent atomics in L3
        clr_set(0xb118, 1 << 22, 1 << 21),
        clr(0xb008, 1 << 0),
    ]
}

/// Context workarounds (gen9_ctx_workarounds_init, skl_tune_iz_hashing):
/// masked registers saved with each context, written by
/// MI_LOAD_REGISTER_IMM in the context.
pub fn context(p: &Part) -> Vec<Wa> {
    let mut v = alloc::vec![
        // WaCompressedResourceSamplerPbeMediaNewHashMode
        m_en(0x7014, 1 << 13),
        // ...the sampler side, WaEnableYV12BugFixInHalfSliceChicken7,
        // WaEnableSamplerGPGPUPreemptionSupport
        m_en(0xe194, 1 << 8 | 1 << 4 | 1 << 2),
        // WaClearFlowControlGpgpuContextSave, WaDisablePartialInstShootdown
        m_en(0xe4f0, 1 << 15 | 1 << 8),
        // Wa4x4STCOptimizationDisable, WaDisablePartialResolveInVc
        m_en(0x7004, 1 << 6 | 1 << 1),
        // WaCcsTlbPrefetchDisable
        m_dis(0xe188, 1 << 3),
        // WaForceContextSaveRestoreNonCoherent, WaForceEnableNonCoherent
        m_en(0x7300, 1 << 5 | 1 << 15 | 1 << 4),
        // WaDisableSTUnitPowerOptimization
        m_en(0xe180, 1 << 13),
        // WaDisable3DMidCmdPreemption, WaDisableGPGPUMidCmdPreemption
        m_field(0x2580, 1 << 0 | 3 << 1, 1 << 2),
    ];
    if p.skylake() || p.coffee_lake() || p.device >> 8 == 0x59 {
        // WaDisableSamplerPowerBypassForSOPingPong
        v.push(m_en(0xe184, 1 << 1));
    }
    if p.iz_hash != [0; 3] {
        let mask = 3 | 3 << 2 | 3 << 4;
        let val = p.iz_hash[0] | p.iz_hash[1] << 2 | p.iz_hash[2] << 4;
        v.push(m_field(0x7008, mask, val));
    }
    v
}

/// Commands that load the context workarounds.
pub fn context_lri(p: &Part) -> Vec<u32> {
    let list = context(p);
    let mut c = Vec::new();
    c.push(mi_lri(list.len() as u32));
    for w in &list {
        c.push(w.reg);
        c.push(w.masked_value());
    }
    c.push(MI_NOOP);
    c
}

/// The indirect context batch (gen9_init_indirectctx_bb), run on each
/// context restore: flush coherent L3 lines, clear SLM, three chicken
/// bits. `scratch` is a GTT address for the L3 register's saved value.
/// Padded to a cache line.
pub fn indirect_ctx_batch(scratch: u32) -> Vec<u32> {
    const L3SQCREG4: u32 = 0xb118;
    let mut b = Vec::new();
    b.push(MI_ARB_ON_OFF);
    // WaFlushCoherentL3CacheLinesAtContextSwitch
    b.extend_from_slice(&[MI_STORE_REGISTER_MEM, L3SQCREG4, scratch, 0]);
    b.extend_from_slice(&[mi_lri(1), L3SQCREG4, 0x4040_0000 | 1 << 21]);
    b.extend_from_slice(&pipe_control(PC_CS_STALL | PC_DC_FLUSH_ENABLE, 0));
    b.extend_from_slice(&[MI_LOAD_REGISTER_MEM, L3SQCREG4, scratch, 0]);
    // WaClearSlmSpaceAtContextSwitch
    b.extend_from_slice(&pipe_control(PC_FLUSH_L3 | PC_STORE_DATA_INDEX | PC_CS_STALL | PC_QW_WRITE, PPHWSP_SCRATCH_ADDR));
    // WaDisableGatherAtSetShaderCommonSlice; provoking vertex fixes
    b.extend_from_slice(&[
        mi_lri(3),
        0x7014,
        masked_field(1 << 12, 0),
        0x2088,
        masked_on(1 << 1),
        0x2090,
        masked_on(1 << 12),
    ]);
    b.push(MI_ARB_ON_OFF | MI_ARB_ENABLE);
    while b.len() % 16 != 0 {
        b.push(MI_NOOP);
    }
    b
}
