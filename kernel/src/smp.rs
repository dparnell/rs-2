//! Multiprocessor support: per-CPU data, starting the application
//! processors (APs), inter-processor interrupts and TLB shootdowns.
//!
//! Each CPU finds its [`PerCpu`] through the GS base register. User code
//! uses GS as an ordinary selector (16-bit OS/2 code especially), so the
//! trap path executes `swapgs` on every transition between user and kernel
//! mode: in the kernel GS base is the per-CPU block, in user mode it is
//! whatever the user's GS selector says.
//!
//! Kernel code runs on all CPUs at once under per-subsystem and per-object
//! locks (docs/ARCHITECTURE.md, "Locking"); there is no big kernel lock.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::arch;
use crate::task::thread::Thread;

pub const MAX_CPUS: usize = 32;

/// Vectors of the inter-processor interrupts.
pub const IPI_RESCHEDULE: u8 = 0xf0;
pub const IPI_TLB_FLUSH: u8 = 0xf1;
pub const IPI_HALT: u8 = 0xf2;
/// Print where this CPU is (debug.rs thread dumps).
pub const IPI_DUMP: u8 = 0xf3;

const MSR_GS_BASE: u32 = 0xc000_0101;
const MSR_KERNEL_GS_BASE: u32 = 0xc000_0102;
const MSR_PAT: u32 = 0x277;

/// Priority class index of the thread a CPU runs (`IDLE_CLASS` = idle).
pub const IDLE_CLASS: u8 = 0xff;

#[repr(C)]
pub struct PerCpu {
    /// Address of this block (read through `gs:[0]`).
    self_ptr: UnsafeCell<*const PerCpu>,
    /// For the `syscall` entry, which gets no stack from the CPU: the
    /// running thread's kernel stack (as TSS.RSP0) and room for the
    /// user's RSP.
    pub syscall_stack: AtomicU64,
    pub syscall_scratch: AtomicU64,
    pub apic_id: AtomicU32,
    pub online: AtomicBool,
    /// Spin locks held on this CPU.
    pub held_locks: AtomicU32,
    /// Interrupt handlers running on this CPU (nesting depth): code that
    /// must not sleep, although kernel code under the API gate also runs
    /// with interrupts disabled and may.
    pub irq_depth: AtomicU32,
    pub need_resched: AtomicBool,
    pub slice_end: AtomicU64,
    /// Time-stamp count up to which this CPU's time was charged to the
    /// threads it ran (api/procinfo.rs).
    pub charged: AtomicU64,
    /// Run queue index (class * 32 + level) of the running thread, for
    /// preemption decisions made on other CPUs.
    pub cur_class: AtomicU8,
    /// The other CPUs of this one's core (hyper-threading), as [`PerCpu::bit`]s.
    pub siblings: AtomicU64,
    /// A small core of a processor that also has big ones.
    pub small: AtomicBool,
    /// The number of its core ([`note_core`]).
    core: AtomicU32,
    /// The thread whose FPU state is in the registers (its id; see
    /// `task::sched::schedule`).
    pub fpu_owner: AtomicU32,
    /// Page-table root of the address space this CPU runs (the process's
    /// own root even while CR3 holds this CPU's thread-local memory
    /// copies), 0 for the kernel's.
    pub space_root: AtomicU64,
    /// Debug registers hold a process's watchpoints (api/debug.rs).
    pub dr7_loaded: AtomicBool,
    /// TLB flushes asked of this CPU (a generation count) and the last one
    /// it did: see [`tlb_shootdown`].
    pub tlb_req: AtomicU64,
    pub tlb_done: AtomicU64,
    /// Spin locks this CPU holds, for lock-order checks (lockdep.rs).
    pub spins: UnsafeCell<crate::lockdep::Held>,
    pub lockdep_busy: AtomicBool,
    /// Only touched by this CPU with interrupts disabled.
    current: UnsafeCell<Option<Arc<Thread>>>,
    idle: UnsafeCell<Option<Arc<Thread>>>,
    /// The thread this CPU just switched away from, released once the
    /// switch is complete (see `task::sched::finish_switch`).
    switched_from: UnsafeCell<Option<Arc<Thread>>>,
    /// The idle thread left this process's address space loaded (its root
    /// and CPU mask): the next thread is often the same process's, and then
    /// neither CR3 nor the TLB has to change. The CPU's bit stays in the
    /// mask, for which the address space's end waits: so the mask is there.
    lazy: UnsafeCell<Option<(u64, *const AtomicU64)>>,
    /// The same for other CPUs to see: 0 no, 1 yes, 2 yes and its TLB has
    /// to be flushed before a thread of the process runs here again.
    lazy_state: AtomicU8,
    /// This CPU's GDT and TSS.
    pub gdt: UnsafeCell<*mut u64>,
    pub tss: UnsafeCell<*mut arch::gdt::Tss>,
}

unsafe impl Sync for PerCpu {}

/// Offsets for the assembly in arch::idt.
pub const SYSCALL_STACK: usize = core::mem::offset_of!(PerCpu, syscall_stack);
pub const SYSCALL_SCRATCH: usize = core::mem::offset_of!(PerCpu, syscall_scratch);

impl PerCpu {
    const fn new() -> PerCpu {
        PerCpu {
            self_ptr: UnsafeCell::new(core::ptr::null()),
            syscall_stack: AtomicU64::new(0),
            syscall_scratch: AtomicU64::new(0),
            apic_id: AtomicU32::new(0),
            online: AtomicBool::new(false),
            held_locks: AtomicU32::new(0),
            fpu_owner: AtomicU32::new(0),
            irq_depth: AtomicU32::new(0),
            need_resched: AtomicBool::new(false),
            slice_end: AtomicU64::new(0),
            charged: AtomicU64::new(0),
            cur_class: AtomicU8::new(IDLE_CLASS),
            siblings: AtomicU64::new(0),
            small: AtomicBool::new(false),
            core: AtomicU32::new(u32::MAX),
            space_root: AtomicU64::new(0),
            dr7_loaded: AtomicBool::new(false),
            tlb_req: AtomicU64::new(0),
            tlb_done: AtomicU64::new(0),
            spins: UnsafeCell::new(crate::lockdep::Held::new()),
            lockdep_busy: AtomicBool::new(false),
            current: UnsafeCell::new(None),
            idle: UnsafeCell::new(None),
            lazy: UnsafeCell::new(None),
            lazy_state: AtomicU8::new(0),
            switched_from: UnsafeCell::new(None),
            gdt: UnsafeCell::new(core::ptr::null_mut()),
            tss: UnsafeCell::new(core::ptr::null_mut()),
        }
    }

    /// The running thread. Callers on this CPU only.
    pub fn current(&self) -> &mut Option<Arc<Thread>> {
        unsafe { &mut *self.current.get() }
    }

    pub fn idle(&self) -> &mut Option<Arc<Thread>> {
        unsafe { &mut *self.idle.get() }
    }

    /// The address space idle runs on. Only for this CPU, interrupts off.
    pub fn lazy(&self) -> Option<(u64, *const AtomicU64)> {
        unsafe { *self.lazy.get() }
    }

    /// Idle begins on this address space.
    pub fn enter_lazy(&self, root: u64, cpus: *const AtomicU64) {
        unsafe { *self.lazy.get() = Some((root, cpus)) };
        self.lazy_state.store(1, Ordering::SeqCst);
    }

    /// Idle's address space, if it was on one, for the next thread to stay
    /// on or leave; its TLB is as good as if it had never been idle.
    pub fn take_lazy(&self) -> Option<(u64, *const AtomicU64)> {
        let l = unsafe { (*self.lazy.get()).take() }?;
        if self.lazy_state.swap(0, Ordering::SeqCst) == 2 {
            unsafe { arch::write_cr3(arch::read_cr3()) };
        }
        Some(l)
    }

    /// A change to user memory needs no TLB flush here now: the CPU is idle
    /// and does it before it runs the process again. Its page tables must
    /// stay (the CPU may still walk them).
    pub fn flush_later(&self) -> bool {
        self.lazy_state.load(Ordering::SeqCst) != 0
            && self.lazy_state.compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst).unwrap_or_else(|v| v) != 0
    }

    pub fn switched_from(&self) -> &mut Option<Arc<Thread>> {
        unsafe { &mut *self.switched_from.get() }
    }

    /// Position in the CPU table (0 = boot processor).
    pub fn index(&self) -> usize {
        (self as *const PerCpu as usize - CPUS.as_ptr() as usize) / core::mem::size_of::<PerCpu>()
    }

    pub fn bit(&self) -> u64 {
        1 << self.index()
    }
}

static CPUS: [PerCpu; MAX_CPUS] = [const { PerCpu::new() }; MAX_CPUS];

/// GS points at the per-CPU block (false only very early on the BSP).
static GS_READY: AtomicBool = AtomicBool::new(false);
static ONLINE: AtomicU32 = AtomicU32::new(1);

/// This CPU's block.
#[inline]
pub fn this() -> &'static PerCpu {
    if !GS_READY.load(Ordering::Relaxed) {
        return &CPUS[0];
    }
    let p: *const PerCpu;
    unsafe { core::arch::asm!("mov {}, gs:[0]", out(reg) p, options(nostack, readonly, preserves_flags)) };
    unsafe { &*p }
}

pub fn cpu(i: usize) -> &'static PerCpu {
    &CPUS[i]
}

pub fn online_count() -> u32 {
    ONLINE.load(Ordering::Relaxed)
}

/// Online CPUs.
pub fn online() -> impl Iterator<Item = &'static PerCpu> {
    CPUS.iter().filter(|c| c.online.load(Ordering::Acquire))
}

fn set_gs(c: &'static PerCpu) {
    unsafe {
        *c.self_ptr.get() = c as *const PerCpu;
        arch::wrmsr(MSR_GS_BASE, c as *const PerCpu as u64);
        arch::wrmsr(MSR_KERNEL_GS_BASE, 0);
    }
}

/// Set up CPU 0 (the boot processor); called right after the GDT.
pub fn init_bsp() {
    let c = &CPUS[0];
    unsafe {
        *c.gdt.get() = arch::gdt::boot_gdt();
        *c.tss.get() = arch::gdt::boot_tss();
    }
    set_gs(c);
    c.online.store(true, Ordering::Release);
    GS_READY.store(true, Ordering::Release);
}

// ---- Inter-processor interrupts ----

/// Send `vector` to the CPU with LAPIC id `apic`.
pub fn send_ipi(c: &PerCpu, vector: u8) {
    crate::apic::send_ipi(c.apic_id.load(Ordering::Relaxed), vector);
}

/// Make another CPU look at its run queue (it may be halted).
pub fn kick(c: &PerCpu) {
    if !core::ptr::eq(c, this()) {
        send_ipi(c, IPI_RESCHEDULE);
    }
}

/// Flush the TLBs of the CPUs in `mask` (other than this one) and wait
/// until they have.
///
/// Each CPU has a request counter and a done counter. The caller bumps
/// the target's request count and sends an IPI; the target flushes and
/// records the count it saw. A CPU that spins for a lock with interrupts
/// disabled (API code runs with IF=0) cannot take the IPI, and the lock's
/// holder may be the one waiting here: so every spin loop in the kernel
/// (`SpinLock::lock`, this wait itself) calls [`service_tlb`], which does
/// the flush the IPI would have done. Several CPUs may shoot down at once.
/// Shootdowns that sent IPIs, and the TSC cycles spent waiting for them
/// (Ctrl+Alt+F12 dumps).
pub static SHOOTDOWNS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static SHOOTDOWN_CYCLES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn tlb_shootdown(mask: u64) {
    let me = this().bit();
    let mut targets: [(u8, u64); MAX_CPUS] = [(0, 0); MAX_CPUS];
    let mut n = 0;
    for c in online() {
        if mask & c.bit() != 0 && c.bit() != me {
            let g = c.tlb_req.fetch_add(1, Ordering::SeqCst) + 1;
            targets[n] = (c.index() as u8, g);
            n += 1;
        }
    }
    for &(i, _) in &targets[..n] {
        send_ipi(cpu(i as usize), IPI_TLB_FLUSH);
    }
    let start = arch::rdtsc();
    let mut warned = false;
    for &(i, g) in &targets[..n] {
        let c = cpu(i as usize);
        while c.tlb_done.load(Ordering::Acquire) < g {
            core::hint::spin_loop();
            service_tlb();
            if !warned && arch::rdtsc().wrapping_sub(start) > 20_000_000_000 {
                warned = true;
                crate::log::print_unlocked(format_args!("[smp: TLB shootdown of cpu {i} not acknowledged yet]\n"));
            }
        }
    }
    if n > 0 {
        SHOOTDOWNS.fetch_add(1, Ordering::Relaxed);
        SHOOTDOWN_CYCLES.fetch_add(arch::rdtsc().wrapping_sub(start), Ordering::Relaxed);
    }
}

/// This CPU, idle, lets go of the address space of the process it ran last.
/// Interrupts are off.
pub fn leave_lazy() {
    let c = this();
    if let Some((_, cpus)) = c.take_lazy() {
        c.space_root.store(0, Ordering::Relaxed);
        unsafe {
            arch::write_cr3(crate::mm::paging::kernel_root());
            // The mask may be gone right after.
            (*cpus).fetch_and(!c.bit(), Ordering::SeqCst);
        }
    }
}

/// Do a TLB flush other CPUs asked of this one (see [`tlb_shootdown`]).
#[inline]
pub fn service_tlb() {
    if !GS_READY.load(Ordering::Relaxed) {
        return;
    }
    let c = this();
    let r = c.tlb_req.load(Ordering::Acquire);
    if c.tlb_done.load(Ordering::Relaxed) < r {
        // Idle needs nothing of what changed: nor will it be asked again.
        if c.lazy().is_some() {
            leave_lazy();
        } else {
            unsafe { arch::write_cr3(arch::read_cr3()) };
        }
        // (Not a store: the IPI may come in between and answer a later
        // request, which this must not take back.)
        c.tlb_done.fetch_max(r, Ordering::AcqRel);
    }
}

/// IPI handlers (called from the trap dispatcher).
pub fn ipi(vector: u8, f: &crate::arch::idt::TrapFrame) {
    match vector {
        IPI_DUMP => crate::debug::dump_cpu(f),
        IPI_TLB_FLUSH => service_tlb(),
        IPI_HALT => {
            arch::disable_interrupts();
            arch::halt_forever();
        }
        _ => {}
    }
    crate::apic::eoi();
}

/// Ask every CPU (this one too) to print where it is.
pub fn dump_all() {
    for c in online() {
        send_ipi(c, IPI_DUMP);
    }
}

/// Stop the other CPUs (panic).
pub fn halt_others() {
    let me = this().bit();
    for c in online() {
        if c.bit() != me {
            send_ipi(c, IPI_HALT);
        }
    }
}

// ---- Starting the application processors ----

core::arch::global_asm!(
    r#"
.section .text
.global ap_tramp_start
.global ap_tramp_end
.global tr_gdtr
.global tr_pm
.global tr_lm
.global tr_gdt
.global tr_pm32
.global tr_lm64
.global tr_cr3
.global tr_stack
.global tr_arg
.global tr_entry
.code16
ap_tramp_start:
    cli
    cld
    movw %cs, %ax
    movw %ax, %ds
    xorl %ebx, %ebx
    movw %ax, %bx
    shll $4, %ebx
    lgdtl (tr_gdtr - ap_tramp_start)
    movl %cr0, %eax
    orl $1, %eax
    movl %eax, %cr0
    ljmpl *(tr_pm - ap_tramp_start)
.code32
tr_pm32:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movl %cr4, %eax
    orl $0x20, %eax
    movl %eax, %cr4
    movl (tr_cr3 - ap_tramp_start)(%ebx), %eax
    movl %eax, %cr3
    movl $0xC0000080, %ecx
    rdmsr
    orl $0x900, %eax
    wrmsr
    movl %cr0, %eax
    orl $0x80000000, %eax
    movl %eax, %cr0
    ljmpl *(tr_lm - ap_tramp_start)(%ebx)
.code64
tr_lm64:
    movl %ebx, %ebx
    movq (tr_stack - ap_tramp_start)(%rbx), %rsp
    movq (tr_arg - ap_tramp_start)(%rbx), %rdi
    movq (tr_entry - ap_tramp_start)(%rbx), %rax
    jmpq *%rax
.balign 8
tr_gdt:
    .quad 0
    .quad 0x00cf9a000000ffff
    .quad 0x00cf92000000ffff
    .quad 0x00af9a000000ffff
tr_gdtr:
    .word 31
    .long 0
tr_pm:
    .long 0
    .word 0x08
tr_lm:
    .long 0
    .word 0x18
.balign 8
tr_cr3:
    .quad 0
tr_stack:
    .quad 0
tr_arg:
    .quad 0
tr_entry:
    .quad 0
ap_tramp_end:
"#,
    options(att_syntax)
);

unsafe extern "C" {
    static ap_tramp_start: u8;
    static ap_tramp_end: u8;
    static tr_gdtr: u8;
    static tr_pm: u8;
    static tr_lm: u8;
    static tr_gdt: u8;
    static tr_pm32: u8;
    static tr_lm64: u8;
    static tr_cr3: u8;
    static tr_stack: u8;
    static tr_arg: u8;
    static tr_entry: u8;
}

fn off(sym: *const u8) -> u64 {
    sym as u64 - core::ptr::addr_of!(ap_tramp_start) as u64
}

/// Kernel stack for an AP's idle context.
const AP_STACK: usize = 64 * 1024;

static PAT: AtomicU64 = AtomicU64::new(0);
/// The BSP's CR0 and CR4, which each AP copies: an AP comes out of INIT
/// with caching off (CD/NW) and write protection (WP) clear, and without
/// the CR4 bits (DE, MCE, ...) the firmware gave the BSP.
static CR0: AtomicU64 = AtomicU64::new(0);
static CR4: AtomicU64 = AtomicU64::new(0);

/// Page tables the trampoline enters long mode with (below 4 GB): the
/// kernel half of the kernel's tables, plus an identity mapping of the low
/// 2 MB where the trampoline runs.
fn trampoline_tables() -> Option<u64> {
    use crate::mm::paging::{kernel_root, ADDR_MASK};
    use crate::mm::phys::{alloc_contig, phys_to_virt};
    const PRESENT: u64 = 1;
    const WRITABLE: u64 = 2;
    const HUGE: u64 = 0x80;
    let pml4 = alloc_contig(1, 1 << 32)?;
    let pdpt = alloc_contig(1, 1 << 32)?;
    let pd = alloc_contig(1, 1 << 32)?;
    unsafe {
        let k = phys_to_virt(kernel_root()) as *const u64;
        let t = phys_to_virt(pml4) as *mut u64;
        for i in 256..512 {
            *t.add(i) = *k.add(i);
        }
        *t = (pdpt & ADDR_MASK) | PRESENT | WRITABLE;
        *(phys_to_virt(pdpt) as *mut u64) = (pd & ADDR_MASK) | PRESENT | WRITABLE;
        *(phys_to_virt(pd) as *mut u64) = PRESENT | WRITABLE | HUGE;
    }
    Some(pml4)
}

fn delay_ms(ms: u64) {
    let end = crate::irq::ticks() + ms * crate::irq::HZ / 1000 + 1;
    while crate::irq::ticks() < end {
        core::hint::spin_loop();
    }
}

/// Start every processor the MADT lists. Called on the BSP with interrupts
/// enabled and the LAPIC timer running.
pub fn start_aps() {
    let Some(info) = crate::acpi::info() else { return };
    if !crate::apic::active() {
        return;
    }
    let bsp_id = crate::apic::id() as u32;
    CPUS[0].apic_id.store(bsp_id, Ordering::Relaxed);
    let ids: alloc::vec::Vec<u32> = info.cpus.iter().map(|&a| a as u32).filter(|&a| a != bsp_id).collect();
    if ids.is_empty() {
        return;
    }
    if cmdline_has("nosmp") {
        crate::println!("smp: disabled (nosmp), {} processor(s) not started", ids.len());
        return;
    }
    // The trampoline page: below 1 MB, as a SIPI vector names it.
    let Some(page) = crate::mm::phys::low_page() else {
        crate::println!("smp: no low memory for the trampoline");
        return;
    };
    let Some(pml4) = trampoline_tables() else { return };
    PAT.store(unsafe { arch::rdmsr(MSR_PAT) }, Ordering::Relaxed);
    unsafe {
        let (cr0, cr4): (u64, u64);
        core::arch::asm!("mov {}, cr0", out(reg) cr0);
        core::arch::asm!("mov {}, cr4", out(reg) cr4);
        CR0.store(cr0, Ordering::Relaxed);
        CR4.store(cr4, Ordering::Relaxed);
    }
    let len = off(core::ptr::addr_of!(ap_tramp_end)) as usize;
    let dst = crate::mm::phys::phys_to_virt(page);
    unsafe {
        core::ptr::copy_nonoverlapping(core::ptr::addr_of!(ap_tramp_start), dst, len);
        let w32 = |o: u64, v: u32| (dst.add(o as usize) as *mut u32).write_unaligned(v);
        w32(off(core::ptr::addr_of!(tr_gdtr)) + 2, (page + off(core::ptr::addr_of!(tr_gdt))) as u32);
        w32(off(core::ptr::addr_of!(tr_pm)), (page + off(core::ptr::addr_of!(tr_pm32))) as u32);
        w32(off(core::ptr::addr_of!(tr_lm)), (page + off(core::ptr::addr_of!(tr_lm64))) as u32);
        (dst.add(off(core::ptr::addr_of!(tr_cr3)) as usize) as *mut u64).write_unaligned(pml4);
        (dst.add(off(core::ptr::addr_of!(tr_entry)) as usize) as *mut u64).write_unaligned(ap_main as *const () as u64);
    }
    if has_tsc_adjust() {
        TSC_ADJUST.store(arch::rdmsr_safe(MSR_TSC_ADJUST).unwrap_or(0), Ordering::Relaxed);
    }
    AP_ADJUST.store(TSC_ADJUST.load(Ordering::Relaxed), Ordering::Relaxed);
    // Processors whose offset differed, by how much at most, and those
    // whose counter still reads a time outside their start.
    let (mut offset, mut most, mut apart) = (0, 0i64, 0);
    let mut started = 0;
    for (n, &apic) in ids.iter().enumerate() {
        let index = n + 1;
        if index >= MAX_CPUS {
            break;
        }
        let c = &CPUS[index];
        c.apic_id.store(apic, Ordering::Relaxed);
        let stack = Box::leak(alloc::vec![0u8; AP_STACK].into_boxed_slice());
        let top = (stack.as_ptr() as u64 + AP_STACK as u64) & !15;
        unsafe {
            (dst.add(off(core::ptr::addr_of!(tr_stack)) as usize) as *mut u64).write_unaligned(top);
            (dst.add(off(core::ptr::addr_of!(tr_arg)) as usize) as *mut u64).write_unaligned(c as *const PerCpu as u64);
        }
        // INIT, then two STARTUPs (the vector is the page number).
        let t0 = arch::rdtsc();
        crate::apic::send_init(apic);
        delay_ms(10);
        for _ in 0..2 {
            crate::apic::send_startup(apic, (page >> 12) as u8);
            delay_ms(1);
            if c.online.load(Ordering::Acquire) {
                break;
            }
        }
        // Wait for it to come up before reusing the trampoline.
        let end = crate::irq::ticks() + 200;
        while !c.online.load(Ordering::Acquire) && crate::irq::ticks() < end {
            core::hint::spin_loop();
        }
        if c.online.load(Ordering::Acquire) {
            started += 1;
            let d = AP_ADJUST.load(Ordering::Relaxed).wrapping_sub(TSC_ADJUST.load(Ordering::Relaxed)) as i64;
            if d != 0 {
                offset += 1;
                if d.unsigned_abs() > most.unsigned_abs() {
                    most = d;
                }
            }
            if !(t0..=arch::rdtsc()).contains(&AP_TSC.load(Ordering::Relaxed)) {
                apart += 1;
            }
        } else {
            crate::println!("smp: processor {apic} did not start");
        }
    }
    crate::println!("smp: {} processor(s) online", started + 1);
    note_core(this());
    link_cores();
    if offset != 0 {
        crate::println!("smp: {offset} time-stamp counter(s) had an offset of their own (up to {most}); now the first processor's");
    }
    if apart != 0 {
        crate::println!("smp: {apart} time-stamp counter(s) do not agree with the first processor's");
    }
}

/// Which core this CPU is a part of, and its kind, as CPUID says.
fn note_core(c: &PerCpu) {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let top = __cpuid(0).eax;
    for leaf in [0x1f, 0xb] {
        if top < leaf {
            continue;
        }
        let r = __cpuid_count(leaf, 0);
        // The first level: threads of a core, and how far to shift the APIC
        // ID to have the same number for all of them.
        if r.ebx & 0xffff != 0 && r.ecx >> 8 & 0xff == 1 {
            c.core.store(r.edx >> (r.eax & 0x1f), Ordering::Relaxed);
            break;
        }
    }
    let hybrid = top >= 0x1a && __cpuid_count(7, 0).edx & 1 << 15 != 0;
    c.small.store(hybrid && __cpuid_count(0x1a, 0).eax >> 24 == 0x20, Ordering::Relaxed);
}

/// Tell each CPU its siblings, once all have started.
fn link_cores() {
    let core = |c: &PerCpu| c.core.load(Ordering::Relaxed);
    for c in online() {
        let all = online().filter(|o| core(o) != u32::MAX && core(o) == core(c)).fold(0, |m, o| m | o.bit());
        c.siblings.store(all & !c.bit(), Ordering::Relaxed);
    }
    let first = |c: &&PerCpu| c.siblings.load(Ordering::Relaxed) & (c.bit() - 1) == 0;
    let (cores, small) = (online().filter(first).count(), online().filter(|c| c.small.load(Ordering::Relaxed)).count());
    crate::println!("smp: {cores} core(s), {small} of them small");
}

fn cmdline_has(w: &str) -> bool {
    crate::boot_info().cmdline().split_whitespace().any(|x| x.eq_ignore_ascii_case(w))
}

/// The offset a processor adds to its time-stamp counter.
const MSR_TSC_ADJUST: u32 = 0x3b;
/// The BSP's offset.
static TSC_ADJUST: AtomicU64 = AtomicU64::new(0);
/// What the AP that started last found in its own, and its counter after
/// taking the BSP's.
static AP_ADJUST: AtomicU64 = AtomicU64::new(0);
static AP_TSC: AtomicU64 = AtomicU64::new(0);

fn has_tsc_adjust() -> bool {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ebx & 1 << 1 != 0
}

/// Every processor's time-stamp counter has to read the same: time is
/// taken from whichever one a thread runs on. Some firmware leaves them
/// with offsets of their own (0.3 s apart on a Zenbook with a Raptor Lake
/// processor), so each AP takes the BSP's.
fn tsc_like_bsp() {
    if has_tsc_adjust() {
        let bsp = TSC_ADJUST.load(Ordering::Relaxed);
        let own = arch::rdmsr_safe(MSR_TSC_ADJUST).unwrap_or(bsp);
        AP_ADJUST.store(own, Ordering::Relaxed);
        if own != bsp {
            arch::wrmsr_safe(MSR_TSC_ADJUST, bsp);
        }
    }
    AP_TSC.store(arch::rdtsc(), Ordering::Relaxed);
}

/// First Rust code on an AP (from the trampoline, on its own stack).
extern "C" fn ap_main(c: &'static PerCpu) -> ! {
    unsafe { arch::write_cr3(crate::mm::paging::kernel_root()) };
    set_gs(c);
    arch::gdt::init_ap(c);
    arch::idt::load();
    arch::idt::init_syscall();
    unsafe {
        // Caches on and WP set, as on the BSP; flush whatever the
        // no-fill mode left behind before turning them on.
        core::arch::asm!("wbinvd");
        core::arch::asm!("mov cr0, {}", in(reg) CR0.load(Ordering::Relaxed));
        core::arch::asm!("mov cr4, {}", in(reg) CR4.load(Ordering::Relaxed));
    }
    arch::init_fpu();
    unsafe { arch::wrmsr(MSR_PAT, PAT.load(Ordering::Relaxed)) };
    tsc_like_bsp();
    crate::apic::init_ap();
    note_core(c);
    let idle = Thread::new_idle();
    *c.idle() = Some(idle.clone());
    *c.current() = Some(idle);
    ONLINE.fetch_add(1, Ordering::SeqCst);
    c.online.store(true, Ordering::Release);
    arch::enable_interrupts();
    crate::task::sched::idle_loop();
}
