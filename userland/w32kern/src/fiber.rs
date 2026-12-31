//! Fibers: stacks a thread switches between itself. A fiber's handle is
//! its [`Fiber`], which the TEB's FiberData (+0x10) points to while it
//! runs; its first word is the parameter (GetFiberData reads it there).

use alloc::boxed::Box;

use crate::{err, fail, teb_ptr, teb_set_ptr, FALSE, TRUE};

#[cfg(target_arch = "x86")]
mod at {
    pub const EXCEPTIONS: usize = 0x00;
    pub const STACK_BASE: usize = 0x04;
    pub const STACK_LIMIT: usize = 0x08;
    pub const FIBER: usize = 0x10;
}
#[cfg(target_arch = "x86_64")]
mod at {
    /// (Not used by x64 code.)
    pub const EXCEPTIONS: usize = 0x00;
    pub const STACK_BASE: usize = 0x08;
    pub const STACK_LIMIT: usize = 0x10;
    pub const FIBER: usize = 0x20;
}
use at::{EXCEPTIONS as TEB_EXCEPTIONS, FIBER as TEB_FIBER, STACK_BASE as TEB_STACK_BASE, STACK_LIMIT as TEB_STACK_LIMIT};

#[repr(C)]
struct Fiber {
    param: usize,
    esp: usize,
    exceptions: usize,
    base: usize,
    limit: usize,
    /// Its stack's allocation (0: the thread's own).
    stack: usize,
    func: usize,
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    // rs2_switch_stack(&old.esp, new_esp): the callee-saved registers on
    // the old stack, then from the new one.
    ".globl rs2_switch_stack",
    "rs2_switch_stack:",
    "mov eax, [esp+4]",
    "mov ecx, [esp+8]",
    "push ebp",
    "push ebx",
    "push esi",
    "push edi",
    "mov [eax], esp",
    "mov esp, ecx",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
    ".globl rs2_fiber_start",
    "rs2_fiber_start:",
    "and esp, -16",
    "call rs2_fiber_main",
    "ud2",
);

// The registers x64 code keeps: XMM6 to XMM15 too.
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".globl rs2_switch_stack",
    "rs2_switch_stack:",
    "push rbp",
    "push rbx",
    "push rsi",
    "push rdi",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "sub rsp, 168",
    "movaps [rsp], xmm6",
    "movaps [rsp + 16], xmm7",
    "movaps [rsp + 32], xmm8",
    "movaps [rsp + 48], xmm9",
    "movaps [rsp + 64], xmm10",
    "movaps [rsp + 80], xmm11",
    "movaps [rsp + 96], xmm12",
    "movaps [rsp + 112], xmm13",
    "movaps [rsp + 128], xmm14",
    "movaps [rsp + 144], xmm15",
    "mov [rcx], rsp",
    "mov rsp, rdx",
    "movaps xmm6, [rsp]",
    "movaps xmm7, [rsp + 16]",
    "movaps xmm8, [rsp + 32]",
    "movaps xmm9, [rsp + 48]",
    "movaps xmm10, [rsp + 64]",
    "movaps xmm11, [rsp + 80]",
    "movaps xmm12, [rsp + 96]",
    "movaps xmm13, [rsp + 112]",
    "movaps xmm14, [rsp + 128]",
    "movaps xmm15, [rsp + 144]",
    "add rsp, 168",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rdi",
    "pop rsi",
    "pop rbx",
    "pop rbp",
    "ret",
    ".globl rs2_fiber_start",
    ".def rs2_fiber_start; .scl 2; .type 32; .endef",
    ".seh_proc rs2_fiber_start",
    "rs2_fiber_start:",
    "sub rsp, 48",
    ".seh_stackalloc 48",
    ".seh_endprologue",
    "call rs2_fiber_main",
    "ud2",
    ".seh_endproc",
);
/// What rs2_switch_stack pops before the address it returns to.
const FRAME: usize = if cfg!(target_arch = "x86") { 16 } else { 168 + 64 };

unsafe extern "C" {
    fn rs2_switch_stack(old: *mut usize, new: usize);
    fn rs2_fiber_start();
}

#[unsafe(no_mangle)]
extern "C" fn rs2_fiber_main() -> ! {
    let f = teb_ptr(TEB_FIBER) as *const Fiber;
    unsafe { crate::call((*f).func, (*f).param, 0, 0, 0) };
    // A fiber's function that returns ends the thread.
    crate::sync::ExitThread(0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertThreadToFiber(param: usize) -> usize {
    let f = Box::new(Fiber { param, esp: 0, exceptions: 0, base: 0, limit: 0, stack: 0, func: 0 });
    let p = Box::into_raw(f) as usize;
    teb_set_ptr(TEB_FIBER, p);
    p
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertThreadToFiberEx(param: usize, _flags: u32) -> usize {
    ConvertThreadToFiber(param)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsThreadAFiber() -> i32 {
    (teb_ptr(TEB_FIBER) >= 0x10000) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertFiberToThread() -> i32 {
    let p = teb_ptr(TEB_FIBER);
    if p < 0x10000 {
        // ERROR_ALREADY_THREAD
        return fail(1281, FALSE);
    }
    teb_set_ptr(TEB_FIBER, 0);
    drop(unsafe { Box::from_raw(p as *mut Fiber) });
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateFiber(stack: usize, func: usize, param: usize) -> usize {
    let size = stack.max(0x10_0000).next_multiple_of(0x1000);
    let s = crate::mem::VirtualAlloc(0, size, crate::mem::MEM_RESERVE | crate::mem::MEM_COMMIT, crate::mem::PAGE_READWRITE);
    if s == 0 {
        return fail(err::NOT_ENOUGH_MEMORY, 0);
    }
    let top = s + size;
    // What rs2_switch_stack pops, and where to go (entered as a function
    // is, with the stack at 8 modulo 16).
    let esp = top - 0x40 - FRAME.next_multiple_of(16);
    unsafe { ((esp + FRAME) as *mut usize).write(rs2_fiber_start as *const () as usize) };
    Box::into_raw(Box::new(Fiber { param, esp, exceptions: u32::MAX as usize, base: top, limit: s, stack: s, func })) as usize
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateFiberEx(_commit: usize, reserve: usize, _flags: u32, func: usize, param: usize) -> usize {
    CreateFiber(reserve, func, param)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SwitchToFiber(to: usize) {
    let from = teb_ptr(TEB_FIBER) as *mut Fiber;
    if (from as usize) < 0x10000 || from as usize == to {
        return;
    }
    let to = to as *mut Fiber;
    unsafe {
        (*from).exceptions = teb_ptr(TEB_EXCEPTIONS);
        (*from).base = teb_ptr(TEB_STACK_BASE);
        (*from).limit = teb_ptr(TEB_STACK_LIMIT);
        teb_set_ptr(TEB_EXCEPTIONS, (*to).exceptions);
        teb_set_ptr(TEB_STACK_BASE, (*to).base);
        teb_set_ptr(TEB_STACK_LIMIT, (*to).limit);
        teb_set_ptr(TEB_FIBER, to as usize);
        rs2_switch_stack(&mut (*from).esp, (*to).esp);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteFiber(f: usize) {
    if f == teb_ptr(TEB_FIBER) {
        crate::sync::ExitThread(0);
    }
    let f = unsafe { Box::from_raw(f as *mut Fiber) };
    if f.stack != 0 {
        crate::mem::VirtualFree(f.stack, 0, crate::mem::MEM_RELEASE);
    }
}
