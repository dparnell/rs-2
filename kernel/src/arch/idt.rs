//! Interrupt descriptor table and the common trap path.
//!
//! Every vector has a 16-byte stub that pushes a dummy error code (when the
//! CPU does not push one) and the vector number, then jumps to
//! `trap_common`, which saves all registers into a [`TrapFrame`] and calls
//! [`crate::trap::dispatch`]. The same path serves exceptions, hardware
//! interrupts and the OS/2 API gate.

use core::arch::{asm, global_asm};

use super::gdt::{self, KERNEL_CS};

/// Saved user or kernel state. Layout matches `trap_common`.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct TrapFrame {
    pub gs: u64,
    pub fs: u64,
    pub es: u64,
    pub ds: u64,
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl TrapFrame {
    pub fn from_user(&self) -> bool {
        self.cs & 3 != 0
    }
}

global_asm!(
    r#"
.section .text
.global trap_stubs
.align 16
trap_stubs:
.set i, 0
.rept 256
    .align 16
    .if (i == 8) || (i == 10) || (i == 11) || (i == 12) || (i == 13) || (i == 14) || (i == 17) || (i == 21) || (i == 29) || (i == 30)
    .else
        push 0
    .endif
    push i
    jmp trap_common
    .set i, i + 1
.endr

trap_common:
    // From user mode: GS base becomes the per-CPU block (smp.rs).
    test qword ptr [rsp + 24], 3
    jz 4f
    swapgs
3:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    xor eax, eax
    mov ax, ds
    push rax
    mov ax, es
    push rax
    mov ax, fs
    push rax
    mov ax, gs
    push rax
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov rdi, rsp
    cld
    call {dispatch}
    jmp trap_return

    // From the kernel. A fault in trap_return's last steps (a selector
    // another CPU freed after the check, a RIP that is not canonical)
    // comes with the user's GS base already in place.
4:
    push rax
    push rbx
    mov rax, [rsp + 32]
    lea rbx, [rip + trap_return_segs]
    cmp rax, rbx
    jb 5f
    lea rbx, [rip + trap_return_segs_end]
    cmp rax, rbx
    jb 6f
    lea rbx, [rip + trap_return_iret1]
    cmp rax, rbx
    je 6f
    lea rbx, [rip + trap_return_iret2]
    cmp rax, rbx
    jne 5f
6:
    swapgs
5:
    pop rbx
    pop rax
    jmp 3b

.global trap_return
trap_return:
    test qword ptr [rsp + 22*8], 3
    jz 1f
    // Returning to user mode: selectors were validated by the dispatcher.
    // Hand GS base back to user mode; loading the GS selector below then
    // sets it from the user's descriptor. No interrupt may arrive in
    // between (iretq restores the user's IF).
    cli
    swapgs
.global trap_return_segs
trap_return_segs:
    mov rax, [rsp + 3*8]
    // A Linux program (linux::return_work): no selectors, but the 64-bit
    // bases of FS and GS in their slots.
    bt rax, 32
    jc 7f
    mov ds, ax
    mov rax, [rsp + 2*8]
    mov es, ax
    mov rax, [rsp + 1*8]
    mov fs, ax
    mov rax, [rsp + 0*8]
    mov gs, ax
    jmp trap_return_segs_end
7:
    xor eax, eax
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ecx, 0xc0000100
    mov eax, [rsp + 1*8]
    mov edx, [rsp + 1*8 + 4]
    wrmsr
    mov ecx, 0xc0000101
    mov eax, [rsp + 0*8]
    mov edx, [rsp + 0*8 + 4]
    wrmsr
.global trap_return_segs_end
trap_return_segs_end:
1:
    add rsp, 32
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    // To a 16-bit stack segment: the frame is in this CPU's espfix window
    // (mm::espfix), whose address is in the error slot.
    test qword ptr [rsp + 4*8], 3
    jz 2f
    cmp qword ptr [rsp + 2*8], 0
    jnz 3f
2:
    pop rax
    add rsp, 16
.global trap_return_iret1
trap_return_iret1:
    iretq
3:
    mov rsp, [rsp + 2*8]
    pop rax
.global trap_return_iret2
trap_return_iret2:
    iretq
"#,
    dispatch = sym crate::trap::dispatch,
);

// `syscall` (docs/LINUX.md): the same frame as an interrupt's, vector
// SYSCALL_VECTOR. SFMASK has turned interrupts off. From compatibility mode
// (which only AMD's CPUs allow) it is never a Linux program: the 32-bit
// entry differs in the CS it notes.
global_asm!(
    r#"
.section .text
.global syscall_entry
.global syscall_entry32
syscall_entry32:
    swapgs
    mov gs:[{scratch}], rsp
    mov rsp, gs:[{stack}]
    push {ds}
    push qword ptr gs:[{scratch}]
    push r11
    push {cs32}
    jmp 1f
syscall_entry:
    swapgs
    mov gs:[{scratch}], rsp
    mov rsp, gs:[{stack}]
    push {ds}
    push qword ptr gs:[{scratch}]
    push r11
    push {cs}
1:
    push rcx
    push 0
    push {vector}
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    xor eax, eax
    mov ax, ds
    push rax
    mov ax, es
    push rax
    mov ax, fs
    push rax
    mov ax, gs
    push rax
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov rdi, rsp
    cld
    call {dispatch}
    jmp trap_return
"#,
    scratch = const crate::smp::SYSCALL_SCRATCH,
    stack = const crate::smp::SYSCALL_STACK,
    ds = const gdt::USER_DS,
    cs = const gdt::USER_CS64,
    cs32 = const gdt::USER_CS,
    vector = const SYSCALL_VECTOR,
    dispatch = sym crate::trap::dispatch,
);

/// The vector `syscall` shows up with (no interrupt has it).
pub const SYSCALL_VECTOR: u64 = 0x100;

/// Turn the `syscall` instruction on, on this CPU.
pub fn init_syscall() {
    unsafe extern "C" {
        fn syscall_entry();
        fn syscall_entry32();
    }
    use super::{rdmsr, wrmsr};
    unsafe {
        // Kernel CS and SS (SS is CS + 8). `sysret` is not used.
        wrmsr(0xc000_0081, (KERNEL_CS as u64) << 32);
        wrmsr(0xc000_0082, syscall_entry as *const () as u64);
        wrmsr(0xc000_0083, syscall_entry32 as *const () as u64);
        // Off on entry: TF, IF, DF, IOPL, NT, RF, AC.
        wrmsr(0xc000_0084, 0x57700);
        wrmsr(0xc000_0080, rdmsr(0xc000_0080) | 1);
    }
}

unsafe extern "C" {
    static trap_stubs: u8;
    pub fn trap_return();
    static trap_return_segs: u8;
    static trap_return_segs_end: u8;
    static trap_return_iret1: u8;
    static trap_return_iret2: u8;
}

/// A fault while trap_return loads what the program is to go on with: the
/// check before it (task::before_user_return) was right, but another CPU
/// has freed the selector since. A data selector becomes 0 and the return
/// starts again; without CS, SS or a possible RIP the process ends.
pub fn return_fault(f: &mut TrapFrame) -> bool {
    let at = f.rip;
    let a = |p: *const u8| p as u64;
    if at >= a(&raw const trap_return_segs) && at < a(&raw const trap_return_segs_end) {
        // RSP is still at the whole frame.
        let old = unsafe { &mut *(f.rsp as *mut TrapFrame) };
        for seg in [&mut old.ds, &mut old.es, &mut old.fs, &mut old.gs] {
            if *seg & 0xfffc == f.error & 0xfffc {
                *seg = 0;
            }
        }
        f.rip = trap_return as *const () as u64;
        return true;
    }
    if at != a(&raw const trap_return_iret1) && at != a(&raw const trap_return_iret2) {
        return false;
    }
    // Perhaps on the espfix window's page: go on at the top of the thread's
    // own stack, of which nothing is needed any more.
    let top = crate::task::sched::current().kstack_top() & !15;
    unsafe {
        core::arch::asm!(
            "mov rsp, {top}",
            "call {end}",
            "ud2",
            top = in(reg) top,
            end = sym return_failed,
            options(noreturn)
        )
    }
}

extern "C" fn return_failed() -> ! {
    if let Some(p) = crate::task::sched::current().process() {
        crate::println!("process {}: CS, SS or RIP not valid any more at return, terminating", p.pid);
        p.exit(2, 0xffff);
    }
    crate::task::sched::exit_current();
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Gate {
    off_lo: u16,
    sel: u16,
    ist: u8,
    attr: u8,
    off_mid: u16,
    off_hi: u32,
    _r: u32,
}

static mut IDT: [Gate; 256] =
    [Gate { off_lo: 0, sel: 0, ist: 0, attr: 0, off_mid: 0, off_hi: 0, _r: 0 }; 256];

/// Vector of the OS/2 API gate used by the loader-generated thunks.
pub const API_VECTOR: u8 = 0x99;

fn set_gate(v: u8, dpl: u8, ist: u8) {
    let addr = core::ptr::addr_of!(trap_stubs) as u64 + v as u64 * 16;
    unsafe {
        (*core::ptr::addr_of_mut!(IDT))[v as usize] = Gate {
            off_lo: addr as u16,
            sel: KERNEL_CS,
            ist,
            attr: 0x8e | (dpl << 5), // present, 64-bit interrupt gate
            off_mid: (addr >> 16) as u16,
            off_hi: (addr >> 32) as u32,
            _r: 0,
        };
    }
}

pub fn init() {
    for v in 0..=255u8 {
        set_gate(v, 0, 0);
    }
    set_gate(2, 0, gdt::IST_NMI);
    set_gate(8, 0, gdt::IST_DOUBLE_FAULT);
    // Reachable from ring 3: breakpoint, overflow (INTO) and the API gate.
    set_gate(3, 3, 0);
    set_gate(4, 3, 0);
    set_gate(API_VECTOR, 3, 0);
    load();
    init_syscall();
}

pub fn load() {
    #[repr(C, packed)]
    struct Ptr {
        limit: u16,
        base: u64,
    }
    let ptr = Ptr { limit: 256 * 16 - 1, base: core::ptr::addr_of!(IDT) as u64 };
    unsafe { asm!("lidt [{}]", in(reg) &ptr, options(nostack)) };
}
