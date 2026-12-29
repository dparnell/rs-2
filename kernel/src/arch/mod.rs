//! x86-64 specifics.

pub mod gdt;
pub mod idt;

use core::arch::asm;

#[inline]
pub unsafe fn outb(port: u16, v: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack, preserves_flags)) };
}

#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    unsafe { asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack, preserves_flags)) };
    v
}

#[inline]
pub unsafe fn outw(port: u16, v: u16) {
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") v, options(nomem, nostack, preserves_flags)) };
}

#[inline]
pub unsafe fn inw(port: u16) -> u16 {
    let v: u16;
    unsafe { asm!("in ax, dx", out("ax") v, in("dx") port, options(nomem, nostack, preserves_flags)) };
    v
}

#[inline]
pub unsafe fn outl(port: u16, v: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") v, options(nomem, nostack, preserves_flags)) };
}

#[inline]
pub unsafe fn inl(port: u16) -> u32 {
    let v: u32;
    unsafe { asm!("in eax, dx", out("eax") v, in("dx") port, options(nomem, nostack, preserves_flags)) };
    v
}

pub fn halt() {
    unsafe { asm!("hlt", options(nomem, nostack)) };
}

pub fn halt_forever() -> ! {
    loop {
        unsafe { asm!("cli; hlt", options(nomem, nostack)) };
    }
}

#[inline]
pub fn interrupts_enabled() -> bool {
    let f: u64;
    unsafe { asm!("pushfq; pop {}", out(reg) f, options(nomem, preserves_flags)) };
    f & (1 << 9) != 0
}

#[inline]
pub fn disable_interrupts() {
    unsafe { asm!("cli", options(nomem, nostack)) };
}

#[inline]
pub fn enable_interrupts() {
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Run `f` with interrupts disabled, restoring the previous state after.
pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
    let was = interrupts_enabled();
    disable_interrupts();
    let r = f();
    if was {
        enable_interrupts();
    }
    r
}

pub fn read_cr2() -> u64 {
    let v;
    unsafe { asm!("mov {}, cr2", out(reg) v, options(nomem, nostack)) };
    v
}

pub fn read_cr3() -> u64 {
    let v;
    unsafe { asm!("mov {}, cr3", out(reg) v, options(nomem, nostack)) };
    v
}

pub unsafe fn write_cr3(v: u64) {
    unsafe { asm!("mov cr3, {}", in(reg) v, options(nostack)) };
}

pub fn invlpg(va: u64) {
    unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack)) };
}

pub unsafe fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    (hi as u64) << 32 | lo as u64
}

pub unsafe fn wrmsr(msr: u32, v: u64) {
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") v as u32, in("edx") (v >> 32) as u32, options(nomem, nostack))
    };
}

// MSR access that survives a #GP: the trap handler sees the fault on
// one of the two marked instructions ([`msr_fixup`]), skips it and sets
// R8. For registers a CPU may lack (model-specific power and energy
// registers, which emulators refuse).
core::arch::global_asm!(
    ".global rs2_rdmsr_safe",
    "rs2_rdmsr_safe:",
    "    mov ecx, edi",
    "    xor r8d, r8d",
    "    xor eax, eax",
    "    xor edx, edx",
    ".global rs2_rdmsr_insn",
    "rs2_rdmsr_insn:",
    "    rdmsr",
    "    mov [rsi], eax",
    "    mov [rsi + 4], edx",
    "    mov eax, r8d",
    "    ret",
    ".global rs2_wrmsr_safe",
    "rs2_wrmsr_safe:",
    "    mov ecx, edi",
    "    mov eax, esi",
    "    mov rdx, rsi",
    "    shr rdx, 32",
    "    xor r8d, r8d",
    ".global rs2_wrmsr_insn",
    "rs2_wrmsr_insn:",
    "    wrmsr",
    "    mov eax, r8d",
    "    ret",
);

unsafe extern "C" {
    fn rs2_rdmsr_safe(msr: u32, out: *mut u64) -> u32;
    fn rs2_wrmsr_safe(msr: u32, v: u64) -> u32;
    static rs2_rdmsr_insn: u8;
    static rs2_wrmsr_insn: u8;
}

/// Read an MSR the CPU may not have: None if reading it faults.
pub fn rdmsr_safe(msr: u32) -> Option<u64> {
    let mut v = 0u64;
    (unsafe { rs2_rdmsr_safe(msr, &mut v) } == 0).then_some(v)
}

/// Write an MSR that may not exist or may refuse the value: false if the
/// write faulted.
pub fn wrmsr_safe(msr: u32, v: u64) -> bool {
    unsafe { rs2_wrmsr_safe(msr, v) == 0 }
}

/// A kernel #GP on [`rdmsr_safe`]'s or [`wrmsr_safe`]'s instruction:
/// skip it (both are two bytes) and report the fault in R8.
pub fn msr_fixup(f: &mut idt::TrapFrame) -> bool {
    let rip = f.rip as usize;
    let (r, w) = (&raw const rs2_rdmsr_insn as usize, &raw const rs2_wrmsr_insn as usize);
    if f.vector != 13 || (rip != r && rip != w) {
        return false;
    }
    f.rip += 2;
    f.r8 = 1;
    true
}

pub fn cpuid(leaf: u32, sub: u32) -> (u32, u32, u32, u32) {
    let r = core::arch::x86_64::__cpuid_count(leaf, sub);
    (r.eax, r.ebx, r.ecx, r.edx)
}

pub fn rdtsc() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// The threads' registers are saved with XSAVE, the YMM registers' upper
/// halves with them (the CPU has XSAVE and AVX, and programs see it).
static AVX: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// `noavx` on the command line (set before init_fpu).
pub static NO_AVX: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn has_avx() -> bool {
    AVX.load(core::sync::atomic::Ordering::Relaxed)
}

/// XCR0's x87, SSE and AVX state.
const XSTATE: u32 = 7;

/// Save the running thread's FPU, SSE and AVX registers.
#[inline]
pub fn fpu_save(s: &mut crate::task::thread::ThreadFpu) {
    let p = s as *mut _ as *mut u8;
    unsafe {
        if has_avx() {
            asm!("xsave64 [{}]", in(reg) p, in("eax") XSTATE, in("edx") 0, options(nostack));
        } else {
            asm!("fxsave64 [{}]", in(reg) p, options(nostack));
        }
    }
}

/// Load them.
#[inline]
pub fn fpu_restore(s: &crate::task::thread::ThreadFpu) {
    let p = s as *const _ as *const u8;
    unsafe {
        if has_avx() {
            asm!("xrstor64 [{}]", in(reg) p, in("eax") XSTATE, in("edx") 0, options(nostack));
        } else {
            asm!("fxrstor64 [{}]", in(reg) p, options(nostack));
        }
    }
}

/// Enable the FPU and SSE for user code: CR0.MP=1, EM=0, TS=0, NE=1;
/// CR4.OSFXSR and OSXMMEXCPT; and AVX, if this CPU has it (XSAVE, AVX and
/// the 256-byte state where the layout has it): CR4.OSXSAVE and XCR0.
/// AVX-512 stays off: its registers are not saved. `noavx` on the kernel's
/// command line leaves AVX off too.
pub fn init_fpu() {
    unsafe {
        let mut cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0);
        cr0 = (cr0 | (1 << 1) | (1 << 5)) & !((1 << 2) | (1 << 3));
        asm!("mov cr0, {}", in(reg) cr0);
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4);
        cr4 |= (1 << 9) | (1 << 10);
        let features = cpuid(1, 0).2;
        let avx = features & (1 << 26 | 1 << 28) == (1 << 26 | 1 << 28) && !NO_AVX.load(core::sync::atomic::Ordering::Relaxed);
        let avx = avx && cpuid(0xd, 0).0 & XSTATE == XSTATE && cpuid(0xd, 2).1 == 576;
        cr4 = if avx { cr4 | 1 << 18 } else { cr4 & !(1 << 18) };
        asm!("mov cr4, {}", in(reg) cr4);
        asm!("fninit");
        if avx {
            asm!("xsetbv", in("ecx") 0, in("eax") XSTATE, in("edx") 0, options(nomem, nostack));
        }
        AVX.store(avx, core::sync::atomic::Ordering::Relaxed);
    }
}
