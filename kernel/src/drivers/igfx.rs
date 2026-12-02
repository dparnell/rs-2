//! Intel integrated graphics, Gen9 (Skylake, Kaby Lake, Coffee Lake):
//! the Surface Pro 4's HD 515/520/Iris 540. First stage of the native GPU
//! driver (docs/GPU.md, "Phase 3"): find the GPU, wake it and log how the
//! firmware left it.
//!
//! With `igfxtest` on the kernel command line the driver also runs one
//! command on the render engine the way i915 does on Gen9: a logical ring
//! context (execlists) whose ring stores a value into the status page
//! through the global GTT. The display engine is not touched: the screen
//! keeps the firmware's (GOP) framebuffer.
//!
//! Layout and register numbers follow Linux's i915 (intel_lrc.c,
//! intel_execlists_submission.c, intel_uncore.c, intel_ggtt.c).

use alloc::vec::Vec;

use super::pci;
use crate::drivers::virtio::queue::Dma;
use crate::mm::mmio;

const PAGE: usize = 4096;

// PCI configuration space.
const GMCH_CTRL: u8 = 0x50;
const BDSM: u8 = 0x5c;

// Forcewake (Gen9): request register, acknowledge register.
const FW_DOMAINS: [(&str, u32, u32); 3] = [
    ("render", 0xa278, 0x0d84),
    ("gt", 0xa188, 0x13_0044),
    ("media", 0xa270, 0x0d88),
];
const FORCEWAKE_KERNEL: u32 = 1;

const GDRST: u32 = 0x941c;
const RC_CONTROL: u32 = 0xa090;
const RC_STATE: u32 = 0xa094;
const RPSTAT1: u32 = 0xa01c;
const RP_STATE_CAP: u32 = 0x14_5998;
const FUSE2: u32 = 0x9120;
const FAULT_REG: u32 = 0x4094;
const PRIVATE_PAT_LO: u32 = 0x40e0;
const PRIVATE_PAT_HI: u32 = 0x40e4;
const GFX_FLSH_CNTL: u32 = 0x10_1008;
const PWR_WELL_CTL2: u32 = 0x4_5404;

// Display, pipe A, plane 1 (Gen9).
const PIPESRC_A: u32 = 0x6_001c;
const PLANE_CTL_1_A: u32 = 0x7_0180;
const PLANE_STRIDE_1_A: u32 = 0x7_0188;
const PLANE_SIZE_1_A: u32 = 0x7_0190;
const PLANE_SURF_1_A: u32 = 0x7_019c;

// Render engine.
const RCS: u32 = 0x2000;
const RING_TAIL: u32 = 0x30;
const RING_HEAD: u32 = 0x34;
const RING_START: u32 = 0x38;
const RING_CTL: u32 = 0x3c;
const RING_IPEIR: u32 = 0x64;
const RING_IPEHR: u32 = 0x68;
const RING_INSTDONE: u32 = 0x6c;
const RING_ACTHD: u32 = 0x74;
const RING_HWS_PGA: u32 = 0x80;
const RING_HWSTAM: u32 = 0x98;
const RING_MI_MODE: u32 = 0x9c;
const RING_EIR: u32 = 0xb0;
const RING_ESR: u32 = 0xb8;
const RING_ELSP: u32 = 0x230;
const RING_EXECLIST_STATUS: u32 = 0x234;
const RING_CONTEXT_CONTROL: u32 = 0x244;
const RING_MODE: u32 = 0x29c;
const RING_CSB: u32 = 0x370;
const RING_CSB_PTR: u32 = 0x3a0;
const CSB_ENTRIES: u32 = 6;

const STOP_RING: u32 = 1 << 8;
const GFX_RUN_LIST_ENABLE: u32 = 1 << 15;

// Commands.
const fn mi(op: u32, flags: u32) -> u32 {
    op << 23 | flags
}
const MI_NOOP: u32 = 0;
const MI_BATCH_BUFFER_END: u32 = mi(0x0a, 0);
const MI_STORE_DWORD_IMM: u32 = mi(0x20, 2);
const MI_USE_GGTT: u32 = 1 << 22;
const fn mi_lri(n: u32) -> u32 {
    mi(0x22, 2 * n - 1)
}
const MI_LRI_FORCE_POSTED: u32 = 1 << 12;

// Logical ring context (Gen9 render): 22 pages, the per-process status
// page first, the register state from page 1.
const CTX_PAGES: usize = 22;
const CTX_CONTEXT_CONTROL: usize = 0x03;
const CTX_RING_HEAD: usize = 0x05;
const CTX_RING_TAIL: usize = 0x07;
const CTX_RING_START: usize = 0x09;
const CTX_RING_CTL: usize = 0x0b;
const CTX_PDP0_UDW: usize = 0x31;
const CTX_PDP0_LDW: usize = 0x33;
const CTX_MI_MODE: usize = 0x54;
const CTX_CTRL_RESTORE_INHIBIT: u32 = 1 << 0;
const CTX_CTRL_RS_CTX_ENABLE: u32 = 1 << 1;
const CTX_CTRL_SAVE_INHIBIT: u32 = 1 << 2;
const CTX_CTRL_INHIBIT_SYN_CTX_SWITCH: u32 = 1 << 3;

// Context descriptor.
const CTX_VALID: u32 = 1 << 0;
const CTX_FORCE_RESTORE: u32 = 1 << 2;
const CTX_LEGACY_64B: u32 = 3 << 3;
const CTX_PRIVILEGE: u32 = 1 << 8;

/// Register layout of the Gen9 render context image (i915's
/// gen9_rcs_offsets): dwords skipped, then MI_LOAD_REGISTER_IMM groups
/// (forced posted or not) with each register's offset from the engine base.
fn rcs_layout() -> Vec<Group> {
    let mut g = Vec::new();
    g.push(Group::Skip(1));
    g.push(Group::Lri(true, alloc::vec![0x244, 0x34, 0x30, 0x38, 0x3c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118, 0x1c0, 0x1c4, 0x1c8]));
    g.push(Group::Skip(3));
    g.push(Group::Lri(true, alloc::vec![0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270]));
    g.push(Group::Skip(13));
    g.push(Group::Lri(false, alloc::vec![0xc8]));
    g.push(Group::Skip(13));
    let mut big = alloc::vec![0x28, 0x9c, 0xc0, 0x178, 0x17c, 0x358, 0x170, 0x150, 0x154, 0x158, 0x41c];
    big.extend((0x600..=0x67c).step_by(4));
    big.push(0x68);
    g.push(Group::Lri(true, big));
    g
}

enum Group {
    Skip(usize),
    Lri(bool, Vec<u32>),
}

struct Mmio(*mut u8);

impl Mmio {
    fn r(&self, reg: u32) -> u32 {
        unsafe { (self.0.add(reg as usize) as *const u32).read_volatile() }
    }
    fn w(&self, reg: u32, v: u32) {
        unsafe { (self.0.add(reg as usize) as *mut u32).write_volatile(v) }
    }
}

const fn masked_on(bits: u32) -> u32 {
    bits << 16 | bits
}
const fn masked_off(bits: u32) -> u32 {
    bits << 16
}

/// Skylake, Kaby Lake, Amber Lake, Coffee Lake and Comet Lake GT: the
/// big-core Gen9 parts (not Broxton/Gemini Lake).
fn is_gen9(device: u16) -> bool {
    matches!(device >> 8, 0x19 | 0x59 | 0x87 | 0x3e | 0x9b) && device & 0xfff0 != 0x5a40 && device & 0xfff0 != 0x5a50
}

pub fn is_igfx(d: &pci::Device) -> bool {
    d.vendor == 0x8086 && d.class == 3 && d.bus == 0
}

fn wait(mut f: impl FnMut() -> bool, ms: u64) -> bool {
    let start = crate::irq::uptime_ms();
    let mut spins = 0u64;
    loop {
        if f() {
            return true;
        }
        spins += 1;
        // Bounded by spins too, in case the timer is not running yet.
        if crate::irq::uptime_ms().saturating_sub(start) > ms || spins > ms * 200_000 {
            return false;
        }
        core::hint::spin_loop();
    }
}

fn forcewake(m: &Mmio, on: bool) -> bool {
    let mut ok = true;
    for (name, req, ack) in FW_DOMAINS {
        if on {
            if !wait(|| m.r(ack) & FORCEWAKE_KERNEL == 0, 50) {
                crate::println!("igfx: forcewake {name}: ack {:#x} did not clear", m.r(ack));
            }
            m.w(req, masked_on(FORCEWAKE_KERNEL));
        } else {
            m.w(req, masked_off(FORCEWAKE_KERNEL));
        }
    }
    if on {
        for (name, _, ack) in FW_DOMAINS {
            if !wait(|| m.r(ack) & FORCEWAKE_KERNEL != 0, 50) {
                crate::println!("igfx: forcewake {name}: no ack ({:#x})", m.r(ack));
                ok = false;
            }
        }
    }
    ok
}

pub fn probe(d: &pci::Device) {
    let rev = d.read(0x08) & 0xff;
    let ssid = d.read(0x2c);
    crate::println!(
        "igfx: Intel graphics {:04x} rev {:#x} (subsystem {:04x}:{:04x}) at {}",
        d.device,
        rev,
        ssid & 0xffff,
        ssid >> 16,
        d.bdf()
    );
    if !is_gen9(d.device) {
        crate::println!("igfx: not a Gen9 GPU; left to the firmware framebuffer");
        return;
    }
    d.enable();
    let gmch = d.read16(GMCH_CTRL);
    let ggms = (gmch >> 6) & 3;
    let gsm_size: u64 = if ggms == 0 { 0 } else { (1u64 << ggms) << 20 };
    let gms = (gmch >> 8) as u64;
    let stolen = if gms < 0xf0 { gms * (32 << 20) } else { (gms - 0xf0 + 1) * (4 << 20) };
    let bdsm = d.read(BDSM) & 0xfff0_0000;
    let (bar0, bar2) = (d.bar(0), d.bar(2));
    let ggtt_size = gsm_size / 8 * PAGE as u64;
    crate::println!(
        "igfx: registers {:#x}, aperture {:#x}, GTT {} KB ({} MB of addresses), stolen {} MB at {:#x}",
        bar0,
        bar2,
        gsm_size >> 10,
        ggtt_size >> 20,
        stolen >> 20,
        bdsm
    );
    if bar0 == 0 || gsm_size == 0 {
        crate::println!("igfx: no register BAR or GTT");
        return;
    }
    let m = Mmio(mmio::map(bar0, 2 << 20));
    let fb = &crate::boot_info().framebuffer;
    crate::println!(
        "igfx: GOP framebuffer {:#x} ({}x{}, stride {}); plane A: ctl {:#x} stride {:#x} size {:#x} surface {:#x}; pipe A {:#x}; power wells {:#x}",
        fb.base,
        fb.width,
        fb.height,
        fb.stride,
        m.r(PLANE_CTL_1_A),
        m.r(PLANE_STRIDE_1_A),
        m.r(PLANE_SIZE_1_A),
        m.r(PLANE_SURF_1_A),
        m.r(PIPESRC_A),
        m.r(PWR_WELL_CTL2)
    );
    let gsm = mmio::map(bar0 + (8 << 20), gsm_size) as *mut u64;
    let pte = |i: u64| unsafe { gsm.add(i as usize).read_volatile() };
    let surf = (m.r(PLANE_SURF_1_A) & !0xfff) as u64;
    // The firmware fills only the entries it uses (its framebuffer, in
    // stolen memory); the rest of the GTT holds whatever the memory held.
    let in_stolen = |p: u64| p & 1 != 0 && (p & 0x7f_ffff_f000) >= bdsm as u64 && (p & 0x7f_ffff_f000) < bdsm as u64 + stolen;
    let fw_pages = (0..ggtt_size / PAGE as u64).take_while(|&i| in_stolen(pte(i))).count() as u64;
    crate::println!(
        "igfx: GTT entry for the plane surface ({:#x}): {:#x}; the firmware maps {} pages of stolen memory from 0",
        surf,
        pte(surf / PAGE as u64),
        fw_pages
    );
    crate::println!(
        "igfx: before forcewake: RC control {:#x} state {:#x}, reset {:#x}",
        m.r(RC_CONTROL),
        m.r(RC_STATE),
        m.r(GDRST)
    );
    if !forcewake(&m, true) {
        crate::println!("igfx: the GPU did not wake; stopping here");
        forcewake(&m, false);
        return;
    }
    let cap = m.r(RP_STATE_CAP);
    crate::println!(
        "igfx: awake. fuse2 {:#x}, frequencies RP0 {} RP1 {} RPn {} MHz, rpstat {:#x}, PAT {:#x}:{:#x}, fault {:#x}",
        m.r(FUSE2),
        (cap & 0xff) * 50,
        (cap >> 8 & 0xff) * 50,
        (cap >> 16 & 0xff) * 50,
        m.r(RPSTAT1),
        m.r(PRIVATE_PAT_HI),
        m.r(PRIVATE_PAT_LO),
        m.r(FAULT_REG)
    );
    dump_rcs(&m, "render engine at boot");
    let ok = if crate::boot_info().cmdline().split_whitespace().any(|w| w.eq_ignore_ascii_case("igfxtest")) {
        execlist_test(&m, gsm, ggtt_size, &in_stolen)
    } else {
        crate::println!("igfx: add igfxtest to the command line to run a command on the render engine");
        true
    };
    forcewake(&m, false);
    crate::println!("igfx: done ({})", if ok { "ok" } else { "FAILED" });
}

fn dump_rcs(m: &Mmio, what: &str) {
    let r = |o: u32| m.r(RCS + o);
    crate::println!(
        "igfx: {what}: head {:#x} tail {:#x} start {:#x} ctl {:#x} acthd {:#x} hws {:#x} mi_mode {:#x} mode {:#x} ctx_ctl {:#x}",
        r(RING_HEAD),
        r(RING_TAIL),
        r(RING_START),
        r(RING_CTL),
        r(RING_ACTHD),
        r(RING_HWS_PGA),
        r(RING_MI_MODE),
        r(RING_MODE),
        r(RING_CONTEXT_CONTROL)
    );
    crate::println!(
        "igfx: {what}: execlist status {:#x}:{:#x} csb ptr {:#x} eir {:#x} esr {:#x} ipeir {:#x} ipehr {:#x} instdone {:#x} fault {:#x}",
        r(RING_EXECLIST_STATUS + 4),
        r(RING_EXECLIST_STATUS),
        r(RING_CSB_PTR),
        r(RING_EIR),
        r(RING_ESR),
        r(RING_IPEIR),
        r(RING_IPEHR),
        r(RING_INSTDONE),
        m.r(FAULT_REG)
    );
}

fn clflush(mem: &Dma, bytes: usize) {
    for off in (0..bytes).step_by(64) {
        unsafe { core::arch::x86_64::_mm_clflush(mem.ptr(off)) };
    }
    unsafe { core::arch::x86_64::_mm_mfence() };
}

/// One command through an execlist: a context whose ring stores
/// `MAGIC` into the engine's status page.
fn execlist_test(m: &Mmio, gsm: *mut u64, ggtt_size: u64, in_stolen: &dyn Fn(u64) -> bool) -> bool {
    const MAGIC: u32 = 0xc0ff_ee01;
    const RING_PAGE: usize = CTX_PAGES;
    const HWS_PAGE: usize = CTX_PAGES + 1;
    const PML4_PAGE: usize = CTX_PAGES + 2;
    const PAGES: usize = CTX_PAGES + 3;
    const MAGIC_SLOT: usize = 0x100;
    let Some(mem) = Dma::new(PAGES * PAGE) else {
        crate::println!("igfx: no memory for the test context");
        return false;
    };
    // Top of the GTT, away from the firmware's framebuffer.
    let base = (ggtt_size - (64 << 20)) & !0xffff;
    let first = base / PAGE as u64;
    let old: Vec<u64> = (0..PAGES as u64).map(|i| unsafe { gsm.add((first + i) as usize).read_volatile() }).collect();
    if old.iter().any(|&p| in_stolen(p)) {
        crate::println!("igfx: GTT entries at {:#x} already in use ({:#x}); not testing", base, old[0]);
        return false;
    }
    for i in 0..PAGES {
        unsafe { gsm.add(first as usize + i).write_volatile(mem.addr(i * PAGE) | 1) };
    }
    m.w(GFX_FLSH_CNTL, 1);
    let _ = m.r(GFX_FLSH_CNTL);
    let ggtt = |page: usize| (base + (page * PAGE) as u64) as u32;

    // Register state (page 1), as i915's __lrc_init_regs for a first,
    // restore-inhibited submission.
    let regs = mem.ptr(PAGE) as *mut u32;
    let set = |i: usize, v: u32| unsafe { regs.add(i).write_volatile(v) };
    let get = |i: usize| unsafe { regs.add(i).read_volatile() };
    let mut i = 0;
    for g in rcs_layout() {
        match g {
            Group::Skip(n) => i += n,
            Group::Lri(posted, list) => {
                set(i, mi_lri(list.len() as u32) | if posted { MI_LRI_FORCE_POSTED } else { 0 });
                i += 1;
                for r in list {
                    set(i, RCS + r);
                    i += 2;
                }
            }
        }
    }
    set(i, MI_BATCH_BUFFER_END);
    set(
        CTX_CONTEXT_CONTROL,
        masked_on(CTX_CTRL_INHIBIT_SYN_CTX_SWITCH)
            | masked_off(CTX_CTRL_RESTORE_INHIBIT)
            | CTX_CTRL_RESTORE_INHIBIT
            | masked_off(CTX_CTRL_SAVE_INHIBIT | CTX_CTRL_RS_CTX_ENABLE),
    );
    let pml4 = mem.addr(PML4_PAGE * PAGE);
    set(CTX_PDP0_UDW, (pml4 >> 32) as u32);
    set(CTX_PDP0_LDW, pml4 as u32);
    set(CTX_MI_MODE + 1, (get(CTX_MI_MODE + 1) & !STOP_RING) | STOP_RING << 16);

    // The ring: store MAGIC into the status page.
    let ring = mem.ptr(RING_PAGE * PAGE) as *mut u32;
    let cmds = [MI_STORE_DWORD_IMM | MI_USE_GGTT, ggtt(HWS_PAGE) + (MAGIC_SLOT * 4) as u32, 0, MAGIC, MI_NOOP, MI_NOOP];
    for (k, c) in cmds.iter().enumerate() {
        unsafe { ring.add(k).write_volatile(*c) };
    }
    set(CTX_RING_START, ggtt(RING_PAGE));
    set(CTX_RING_HEAD, 0);
    set(CTX_RING_TAIL, (cmds.len() * 4) as u32);
    set(CTX_RING_CTL, 1); // 4 KB ring (size - 4 KB), valid
    clflush(&mem, PAGES * PAGE);

    // Engine set-up, as i915's enable_execlists.
    m.w(RCS + RING_HWSTAM, !0);
    m.w(RCS + RING_MODE, masked_on(GFX_RUN_LIST_ENABLE));
    m.w(RCS + RING_MI_MODE, masked_off(STOP_RING));
    m.w(RCS + RING_HWS_PGA, ggtt(HWS_PAGE));
    let _ = m.r(RCS + RING_HWS_PGA);
    dump_rcs(m, "execlists enabled");

    let desc_lo = ggtt(0) | CTX_LEGACY_64B | CTX_VALID | CTX_PRIVILEGE | CTX_FORCE_RESTORE;
    let desc_hi = 1u32; // context ID
    crate::println!("igfx: submitting context {:#x}:{:#x} at GTT {:#x}", desc_hi, desc_lo, base);
    // Port 1 (empty), then port 0; upper dword first.
    m.w(RCS + RING_ELSP, 0);
    m.w(RCS + RING_ELSP, 0);
    m.w(RCS + RING_ELSP, desc_hi);
    m.w(RCS + RING_ELSP, desc_lo);

    let hws = mem.ptr(HWS_PAGE * PAGE) as *const u32;
    let seen = || unsafe { hws.add(MAGIC_SLOT).read_volatile() } == MAGIC;
    let t0 = crate::irq::uptime_ms();
    let ok = wait(seen, 1000);
    let took = crate::irq::uptime_ms() - t0;
    if ok {
        crate::println!("igfx: PASS: the render engine wrote {MAGIC:#x} into memory ({took} ms)");
    } else {
        crate::println!(
            "igfx: FAIL: no write after {took} ms (status page slot {:#x})",
            unsafe { hws.add(MAGIC_SLOT).read_volatile() }
        );
    }
    // Give the context switch time to land in the status buffer.
    wait(|| false, 20);
    dump_rcs(m, "after the test");
    let mut csb = alloc::string::String::new();
    for e in 0..CSB_ENTRIES {
        use core::fmt::Write;
        let _ = write!(csb, " {:#x}:{:#x}", m.r(RCS + RING_CSB + e * 8 + 4), m.r(RCS + RING_CSB + e * 8));
    }
    crate::println!("igfx: context status buffer:{csb}");
    let pphws = mem.ptr(0) as *const u32;
    crate::println!(
        "igfx: context image after: ring head {:#x} tail {:#x}, control {:#x}; context status page dword 0 {:#x}",
        get(CTX_RING_HEAD),
        get(CTX_RING_TAIL),
        get(CTX_CONTEXT_CONTROL),
        unsafe { pphws.read_volatile() }
    );
    // The memory stays the GPU's: it may still write to it.
    core::mem::forget(mem);
    ok
}
