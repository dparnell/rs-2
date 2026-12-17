//! Fibers: stacks a thread switches between itself. A fiber's handle is
//! its [`Fiber`], which the TEB's FiberData (+0x10) points to while it
//! runs; its first word is the parameter (GetFiberData reads it there).

use alloc::boxed::Box;

use crate::{err, fail, teb_get, teb_set, FALSE, TRUE};

const TEB_EXCEPTIONS: usize = 0x00;
const TEB_STACK_BASE: usize = 0x04;
const TEB_STACK_LIMIT: usize = 0x08;
const TEB_FIBER: usize = 0x10;

#[repr(C)]
struct Fiber {
    param: u32,
    esp: u32,
    exceptions: u32,
    base: u32,
    limit: u32,
    /// Its stack's allocation (0: the thread's own).
    stack: u32,
    func: u32,
}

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

unsafe extern "C" {
    fn rs2_switch_stack(old: *mut u32, new: u32);
    fn rs2_fiber_start();
}

#[unsafe(no_mangle)]
extern "C" fn rs2_fiber_main() -> ! {
    let f = teb_get(TEB_FIBER) as *const Fiber;
    unsafe { crate::call((*f).func, (*f).param, 0, 0, 0) };
    // A fiber's function that returns ends the thread.
    crate::sync::ExitThread(0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertThreadToFiber(param: u32) -> u32 {
    let f = Box::new(Fiber { param, esp: 0, exceptions: 0, base: 0, limit: 0, stack: 0, func: 0 });
    let p = Box::into_raw(f) as u32;
    teb_set(TEB_FIBER, p);
    p
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertThreadToFiberEx(param: u32, _flags: u32) -> u32 {
    ConvertThreadToFiber(param)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertFiberToThread() -> i32 {
    let p = teb_get(TEB_FIBER);
    if p < 0x10000 {
        // ERROR_ALREADY_THREAD
        return fail(1281, FALSE);
    }
    teb_set(TEB_FIBER, 0);
    drop(unsafe { Box::from_raw(p as *mut Fiber) });
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateFiber(stack: u32, func: u32, param: u32) -> u32 {
    let size = stack.max(0x10_0000).next_multiple_of(0x1000);
    let s = crate::mem::VirtualAlloc(0, size, crate::mem::MEM_RESERVE | crate::mem::MEM_COMMIT, crate::mem::PAGE_READWRITE);
    if s == 0 {
        return fail(err::NOT_ENOUGH_MEMORY, 0);
    }
    let top = s + size;
    // What rs2_switch_stack pops: four registers and where to go.
    let esp = top - 0x40;
    unsafe { ((esp + 16) as *mut u32).write(rs2_fiber_start as *const () as u32) };
    Box::into_raw(Box::new(Fiber { param, esp, exceptions: 0xffff_ffff, base: top, limit: s, stack: s, func })) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateFiberEx(_commit: u32, reserve: u32, _flags: u32, func: u32, param: u32) -> u32 {
    CreateFiber(reserve, func, param)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SwitchToFiber(to: u32) {
    let from = teb_get(TEB_FIBER) as *mut Fiber;
    if (from as u32) < 0x10000 || from as u32 == to {
        return;
    }
    let to = to as *mut Fiber;
    unsafe {
        (*from).exceptions = teb_get(TEB_EXCEPTIONS);
        (*from).base = teb_get(TEB_STACK_BASE);
        (*from).limit = teb_get(TEB_STACK_LIMIT);
        teb_set(TEB_EXCEPTIONS, (*to).exceptions);
        teb_set(TEB_STACK_BASE, (*to).base);
        teb_set(TEB_STACK_LIMIT, (*to).limit);
        teb_set(TEB_FIBER, to as u32);
        rs2_switch_stack(&mut (*from).esp, (*to).esp);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteFiber(f: u32) {
    if f == teb_get(TEB_FIBER) {
        crate::sync::ExitThread(0);
    }
    let f = unsafe { Box::from_raw(f as *mut Fiber) };
    if f.stack != 0 {
        crate::mem::VirtualFree(f.stack, 0, crate::mem::MEM_RELEASE);
    }
}
