//! Trap dispatch: exceptions, IRQs and the API gate.

use crate::arch::idt::{TrapFrame, API_VECTOR, SYSCALL_VECTOR};
use crate::arch::read_cr2;

pub const EXCEPTION_NAMES: [&str; 32] = [
    "divide error", "debug", "NMI", "breakpoint", "overflow", "bound range",
    "invalid opcode", "device not available", "double fault", "coprocessor overrun",
    "invalid TSS", "segment not present", "stack fault", "general protection",
    "page fault", "reserved", "x87 error", "alignment check", "machine check",
    "SIMD error", "virtualization", "control protection", "reserved", "reserved",
    "reserved", "reserved", "reserved", "reserved", "hypervisor injection",
    "VMM communication", "security", "reserved",
];

pub const IRQ_BASE: u64 = 0x20;

#[unsafe(no_mangle)]
pub extern "C" fn dispatch(f: &mut TrapFrame) {
    use crate::smp;
    let user = f.from_user();
    let vector = f.vector;
    match vector {
        // A Linux program's own ways into the kernel (docs/LINUX.md): it
        // has no others.
        v if user && (v < 32 || v == API_VECTOR as u64 || v == SYSCALL_VECTOR) && crate::linux::enter(f) => {}
        // `syscall` in any other program.
        SYSCALL_VECTOR => {
            f.vector = 6;
            f.rip = f.rip.wrapping_sub(2);
            crate::task::user_exception(f);
        }
        v if v < 32 => {
            if user {
                let t = crate::fs::iostat::begin();
                crate::task::user_exception(f);
                crate::fs::iostat::fault(t);
            } else if !crate::arch::msr_fixup(f) && !crate::arch::idt::return_fault(f) && !crate::mm::fault::kernel_fault(f) && !crate::api::debug::kernel_trap(f) {
                kernel_exception(f);
            }
        }
        v if v == API_VECTOR as u64 => {
            crate::api::dispatch(f);
        }
        // Interrupt handlers only use spin locks and never sleep.
        v => {
            let depth = &smp::this().irq_depth;
            depth.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            if smp::this().index() == 0 {
                crate::task::wakes::interrupt(v);
            }
            match v {
                v if (IRQ_BASE..IRQ_BASE + 16).contains(&v) => crate::irq::handle((v - IRQ_BASE) as u8, f),
                // Device interrupts (MSI/MSI-X).
                v if (crate::msi::FIRST as u64..=crate::msi::LAST as u64).contains(&v) => crate::msi::dispatch(v as u8),
                v if (smp::IPI_RESCHEDULE as u64..=smp::IPI_DUMP as u64).contains(&v) => smp::ipi(v as u8, f),
                v if v == crate::apic::SPURIOUS as u64 => {}
                v => crate::println!("spurious interrupt {v:#x}"),
            }
            depth.fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
        }
    }
    if user && crate::task::before_user_return(f) {
        // No references are held in this frame.
        crate::task::sched::exit_current();
    }
}

pub fn dump(f: &TrapFrame) {
    use crate::log::print_unlocked as p;
    p(format_args!(
        "rip {:#018x} cs {:#06x} rflags {:#x} rsp {:#018x} ss {:#06x} err {:#x} cr2 {:#x}\n",
        f.rip, f.cs, f.rflags, f.rsp, f.ss, f.error, read_cr2()
    ));
    p(format_args!(
        "rax {:#018x} rbx {:#018x} rcx {:#018x} rdx {:#018x}\n",
        f.rax, f.rbx, f.rcx, f.rdx
    ));
    p(format_args!(
        "rsi {:#018x} rdi {:#018x} rbp {:#018x} r8  {:#018x}\n",
        f.rsi, f.rdi, f.rbp, f.r8
    ));
    p(format_args!(
        "ds {:#06x} es {:#06x} fs {:#06x} gs {:#06x}\n",
        f.ds, f.es, f.fs, f.gs
    ));
}

fn kernel_exception(f: &TrapFrame) -> ! {
    // A copy first, then the other CPUs stopped: what is printed is the
    // frame as it was (another CPU on a corrupted stack cannot change it
    // under us), and one report comes out, not several interleaved.
    let f = *f;
    let cr2 = read_cr2();
    crate::arch::disable_interrupts();
    crate::smp::halt_others();
    let name = EXCEPTION_NAMES.get(f.vector as usize).copied().unwrap_or("?");
    let Some(mark) = crate::crash::begin() else { crate::arch::halt_forever() };
    crate::log::print_unlocked(format_args!("\nKERNEL TRAP {:#x}: {name} (cr2 {cr2:#x})\n", f.vector));
    let c = crate::smp::this();
    match c.current().as_ref() {
        Some(t) => crate::log::print_unlocked(format_args!(
            "cpu {} thread {} (pid {} tid {}){}\n",
            c.index(),
            t.id,
            t.process().map_or(0, |p| p.pid),
            t.tid,
            if t.is_idle() { " idle" } else { "" }
        )),
        None => crate::log::print_unlocked(format_args!("cpu {} (no thread)\n", c.index())),
    }
    dump(&f);
    // The words on the stack (return addresses when the frame pointers are
    // gone), when the stack pointer is in the thread's own kernel stack.
    if let Some(t) = c.current().as_ref() {
        let top = t.kstack_top();
        let bottom = top - crate::task::thread::KSTACK_SIZE as u64;
        if f.rsp >= bottom && f.rsp + 8 <= top {
            let n = ((top - f.rsp) / 8).min(16);
            crate::log::print_unlocked(format_args!("stack:"));
            for i in 0..n {
                let v = unsafe { ((f.rsp + i * 8) as *const u64).read_volatile() };
                crate::log::print_unlocked(format_args!(" {v:x}"));
            }
            crate::log::print_unlocked(format_args!("\n"));
        }
    }
    crate::backtrace(f.rbp);
    let mut head = [0u8; 64];
    let n = {
        use core::fmt::Write;
        struct B<'a>(&'a mut [u8], usize);
        impl Write for B<'_> {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                for &c in s.as_bytes() {
                    if self.1 < self.0.len() {
                        self.0[self.1] = c;
                        self.1 += 1;
                    }
                }
                Ok(())
            }
        }
        let mut b = B(&mut head, 0);
        let _ = write!(b, "kernel trap {:#x}: {name}", f.vector);
        b.1
    };
    crate::crash::show(mark, core::str::from_utf8(&head[..n]).unwrap_or("kernel trap"));
    crate::arch::halt_forever();
}
