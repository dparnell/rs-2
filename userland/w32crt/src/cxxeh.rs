//! Visual C++'s C++ exceptions on i386 (`/GX`, `/EHsc`): `_CxxThrowException`
//! raises them, `__CxxFrameHandler` is the handler of every function with
//! `try` blocks or objects to destroy, and `exception`/`type_info`'s
//! members programs import from MSVCRT.
//!
//! A throw is the SEH exception 0xE06D7363 ("msc") with three parameters:
//! the magic 0x19930520, the thrown object and its `_ThrowInfo` (the
//! object's destructor and the types it can be caught as: a
//! `_CatchableType` each, with its `TypeDescriptor`, how to get to that
//! base in the object, its size and copy constructor).
//!
//! A function's frame: EBP-0x10 the stack pointer its catch blocks go on
//! with, EBP-0x0C its registration (next, handler, state at EBP-4). Its
//! handler is `mov eax, FuncInfo; jmp __CxxFrameHandler`. The `FuncInfo`:
//! the unwind map (for each state the state outside it and the funclet
//! that destroys what it constructed) and the try blocks (their state
//! range, the states of their catch blocks, and the catch handlers: the
//! type caught, null for `catch (...)`, reference or not, where in the
//! frame the caught object goes, and the catch funclet, which returns
//! where the function goes on).
//!
//! Visual C++ 6's `catch (...)` also catches other SEH exceptions (an
//! access violation), as here.

use crate::k;

const CXX_CODE: u32 = 0xE06D_7363;
const CXX_MAGIC: u32 = 0x1993_0520;
const EXCEPTION_NONCONTINUABLE: u32 = 1;
const UNWINDING: u32 = 0x6;
const CONTINUE_SEARCH: u32 = 1;

unsafe extern "stdcall" {
    #[link_name = "W32NTDLL.RtlUnwind"]
    fn RtlUnwind(target: u32, ip: u32, rec: u32, ret: u32) -> u32;
    #[link_name = "W32KERN.RaiseException"]
    fn RaiseException(code: u32, flags: u32, n: u32, args: *const u32);
}

unsafe extern "C" {
    fn rs2_crt_call_ebp(code: u32, ebp: u32) -> i32;
    fn rs2_crt_call_this(f: u32, this: u32, arg: u32, nargs: u32);
    fn rs2_crt_jump_cont(addr: u32, ebp: u32) -> !;
}

core::arch::global_asm!(
    // __CxxFrameHandler: EAX the FuncInfo, then a handler's arguments.
    ".globl rs2_cxx_frame_handler_entry",
    "rs2_cxx_frame_handler_entry:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 12",
    "push eax",
    "push dword ptr [ebp+20]",
    "push dword ptr [ebp+16]",
    "push dword ptr [ebp+12]",
    "push dword ptr [ebp+8]",
    "call rs2_cxx_frame_handler",
    "mov esp, ebp",
    "pop ebp",
    "ret",
    // rs2_crt_call_this(f, this, arg, nargs): a thiscall with 0-2 of
    // (arg, 1) as arguments (a copy constructor of a class with virtual
    // bases takes a second, 1).
    ".globl rs2_crt_call_this",
    "rs2_crt_call_this:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "mov eax, [ebp+20]",
    "cmp eax, 2",
    "jb 4f",
    "push 1",
    "4:",
    "cmp eax, 1",
    "jb 5f",
    "push dword ptr [ebp+16]",
    "5:",
    "mov ecx, [ebp+12]",
    "call dword ptr [ebp+8]",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
    // rs2_crt_jump_cont(addr, ebp): on in the function after a catch.
    ".globl rs2_crt_jump_cont",
    "rs2_crt_jump_cont:",
    "mov eax, [esp+4]",
    "mov ebp, [esp+8]",
    "mov esp, [ebp-0x10]",
    "jmp eax",
);

/// The exception being handled by each thread (the object, its
/// _ThrowInfo), for `throw;`.
static mut CURRENT: [[u32; 2]; 1024] = [[0; 2]; 1024];

fn current() -> *mut [u32; 2] {
    let t = (unsafe { k::GetCurrentThreadId() } as usize).min(1023);
    unsafe { &raw mut CURRENT[t] }
}

unsafe fn rd(a: u32) -> u32 {
    unsafe { (a as *const u32).read_unaligned() }
}

/// _CxxThrowException(object, throwInfo): `throw`; both null: `throw;`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _CxxThrowException(obj: u32, info: u32) {
    let (obj, info) = if obj == 0 && info == 0 { unsafe { ((*current())[0], (*current())[1]) } } else { (obj, info) };
    let args = [CXX_MAGIC, obj, info];
    unsafe { RaiseException(CXX_CODE, EXCEPTION_NONCONTINUABLE, 3, args.as_ptr()) };
}

/// The state of a frame (registration `rn`) back out to `to`: the
/// funclets of the unwind map destroy what each state constructed.
unsafe fn unwind_to(rn: u32, fi: u32, to: i32) {
    unsafe {
        let max = rd(fi + 4) as i32;
        let map = rd(fi + 8);
        let ebp = rn + 0xc;
        let mut n = 0;
        loop {
            let cur = rd(rn + 8) as i32;
            if cur == to || cur < 0 || cur >= max || n > 4096 {
                break;
            }
            n += 1;
            let e = map + cur as u32 * 8;
            let (next, action) = (rd(e), rd(e + 4));
            ((rn + 8) as *mut u32).write(next);
            if action != 0 {
                rs2_crt_call_ebp(action, ebp);
            }
        }
    }
}

/// A TypeDescriptor's name (".?AVfoo@@").
unsafe fn type_name(td: u32) -> &'static [u8] {
    unsafe { crate::cstr((td + 8) as *const u8) }
}

/// The object `obj` as the base a catchable type names (its PMD).
unsafe fn adjust(obj: u32, mdisp: i32, pdisp: i32, vdisp: i32) -> u32 {
    unsafe {
        let mut p = obj;
        if pdisp >= 0 {
            let vbtable = rd(obj.wrapping_add(pdisp as u32));
            p = obj.wrapping_add(pdisp as u32).wrapping_add(rd(vbtable.wrapping_add(vdisp as u32)));
        }
        p.wrapping_add(mdisp as u32)
    }
}

/// The catchable type of the thrown object a catch handler takes, or
/// None. `info` 0: not a C++ exception (only `catch (...)` takes it).
unsafe fn matches(handler: u32, info: u32) -> Option<Option<u32>> {
    unsafe {
        let td = rd(handler + 4);
        if td == 0 || type_name(td).is_empty() {
            return Some(None);
        }
        if info == 0 {
            return None;
        }
        let adjectives = rd(handler);
        let arr = rd(info + 12);
        let n = rd(arr);
        for i in 0..n.min(64) {
            let ct = rd(arr + 4 + 4 * i);
            let ctd = rd(ct + 4);
            if ctd != td && type_name(ctd) != type_name(td) {
                continue;
            }
            // Only by reference (the type is a base reachable so).
            if rd(ct) & 2 != 0 && adjectives & 8 == 0 {
                continue;
            }
            // A const thrown object is not caught as non-const.
            if rd(info) & 1 != 0 && adjectives & 1 == 0 {
                continue;
            }
            return Some(Some(ct));
        }
        None
    }
}

/// Put the thrown object where catch handler `handler` takes it.
unsafe fn copy_catch_object(handler: u32, ct: u32, obj: u32, ebp: u32) {
    unsafe {
        let disp = rd(handler + 8) as i32;
        if disp == 0 || rd(handler + 4) == 0 {
            return;
        }
        let dest = ebp.wrapping_add(disp as u32);
        let (props, mdisp, pdisp, vdisp, size, copy) =
            (rd(ct), rd(ct + 8) as i32, rd(ct + 12) as i32, rd(ct + 16) as i32, rd(ct + 20), rd(ct + 24));
        if rd(handler) & 8 != 0 {
            (dest as *mut u32).write(adjust(obj, mdisp, pdisp, vdisp));
        } else if props & 1 != 0 {
            core::ptr::copy_nonoverlapping(obj as *const u8, dest as *mut u8, size as usize);
            if size == 4 && rd(dest) != 0 {
                (dest as *mut u32).write(adjust(rd(dest), mdisp, pdisp, vdisp));
            }
        } else if copy != 0 {
            rs2_crt_call_this(copy, dest, adjust(obj, mdisp, pdisp, vdisp), if props & 4 != 0 { 2 } else { 1 });
        } else {
            core::ptr::copy_nonoverlapping(adjust(obj, mdisp, pdisp, vdisp) as *const u8, dest as *mut u8, size as usize);
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn rs2_cxx_frame_handler(rec: u32, rn: u32, _ctx: u32, _dc: u32, fi: u32) -> u32 {
    unsafe {
        let magic = rd(fi);
        if !(CXX_MAGIC..=CXX_MAGIC + 2).contains(&magic) {
            return CONTINUE_SEARCH;
        }
        if rd(rec + 4) & UNWINDING != 0 {
            unwind_to(rn, fi, -1);
            return CONTINUE_SEARCH;
        }
        let cxx = rd(rec) == CXX_CODE && rd(rec + 16) == 3 && rd(rec + 20) == CXX_MAGIC;
        let (obj, info) = if cxx { (rd(rec + 24), rd(rec + 28)) } else { (0, 0) };
        let state = rd(rn + 8) as i32;
        let (ntry, tmap) = (rd(fi + 12), rd(fi + 16));
        for t in 0..ntry.min(1024) {
            let tb = tmap + t * 20;
            let (low, high, ncatch, handlers) = (rd(tb) as i32, rd(tb + 4) as i32, rd(tb + 12), rd(tb + 16));
            if state < low || state > high {
                continue;
            }
            for h in 0..ncatch.min(256) {
                let handler = handlers + h * 16;
                let Some(ct) = matches(handler, info) else { continue };
                // Caught: the frames above go, then this one's states
                // inside the try; the catch block runs, then the object
                // goes and the function goes on.
                let ebp = rn + 0xc;
                RtlUnwind(rn, 0, rec, 0);
                if let Some(ct) = ct {
                    copy_catch_object(handler, ct, obj, ebp);
                }
                unwind_to(rn, fi, low);
                ((rn + 8) as *mut u32).write((high + 1) as u32);
                let saved = *current();
                *current() = [obj, info];
                // The catch block keeps its own stack pointer in the
                // frame's (EBP-0x10, for try blocks inside it); the
                // function goes on with its own, as Visual C++'s runtime
                // keeps it (else the function's epilogue popped the
                // registers it saved from the catch block's stack, and
                // Firebird's server looped for ever after an error).
                let esp_slot = (ebp - 0x10) as *mut u32;
                let saved_esp = esp_slot.read();
                let cont = rs2_crt_call_ebp(rd(handler + 12), ebp) as u32;
                esp_slot.write(saved_esp);
                *current() = saved;
                if obj != 0 && info != 0 && rd(info + 4) != 0 {
                    rs2_crt_call_this(rd(info + 4), obj, 0, 0);
                }
                rs2_crt_jump_cont(cont, ebp);
            }
        }
        CONTINUE_SEARCH
    }
}

// ---- exception, type_info, terminate (MSVCRT's C++ members) ----
//
// An exception: its vtable, the message (what()), whether it owns it.

core::arch::global_asm!(
    // exception::exception()
    ".globl rs2_cxx_exception_new",
    "rs2_cxx_exception_new:",
    "mov dword ptr [ecx], offset rs2_cxx_exception_vtable",
    "mov dword ptr [ecx+4], 0",
    "mov dword ptr [ecx+8], 0",
    "mov eax, ecx",
    "ret",
    // exception::exception(const exception &)
    ".globl rs2_cxx_exception_copy",
    "rs2_cxx_exception_copy:",
    "mov eax, [esp+4]",
    "mov eax, [eax+4]",
    "mov dword ptr [ecx], offset rs2_cxx_exception_vtable",
    "mov [ecx+4], eax",
    "mov dword ptr [ecx+8], 0",
    "mov eax, ecx",
    "ret 4",
    // exception::~exception(), type_info::~type_info()
    ".globl rs2_cxx_exception_del",
    "rs2_cxx_exception_del:",
    ".globl rs2_cxx_type_info_del",
    "rs2_cxx_type_info_del:",
    "ret",
    "rs2_cxx_exception_sdd:",
    "test byte ptr [esp+4], 1",
    "jz 6f",
    "push ecx",
    "push ecx",
    "call __w32t_free",
    "add esp, 4",
    "pop ecx",
    "6:",
    "mov eax, ecx",
    "ret 4",
    ".globl rs2_cxx_exception_what",
    "rs2_cxx_exception_what:",
    "mov eax, [ecx+4]",
    "test eax, eax",
    "jnz 7f",
    "mov eax, offset rs2_cxx_exception_msg",
    "7:",
    "ret",
    // terminate()
    ".globl rs2_cxx_terminate",
    "rs2_cxx_terminate:",
    "call __w32t_abort",
    ".section .rodata",
    ".p2align 2",
    ".globl rs2_cxx_exception_vtable",
    "rs2_cxx_exception_vtable:",
    ".long rs2_cxx_exception_sdd",
    ".long rs2_cxx_exception_what",
    "rs2_cxx_exception_msg:",
    ".asciz \"Unknown exception\"",
    ".text",
);

/// _swab(src, dst, n): swap the bytes of each pair.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _swab(src: *const u8, dst: *mut u8, n: i32) {
    let mut i = 0;
    while i + 1 < n {
        unsafe {
            let (a, b) = (*src.add(i as usize), *src.add(i as usize + 1));
            *dst.add(i as usize) = b;
            *dst.add(i as usize + 1) = a;
        }
        i += 2;
    }
}

/// _popen(command, mode): pipes to other programs are not here yet (NULL,
/// errno ENOSYS); programs that offer a shell command (ISQL) go on.
#[unsafe(no_mangle)]
pub extern "C" fn _popen(_cmd: *const u8, _mode: *const u8) -> *mut u8 {
    crate::set_errno(40);
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn _pclose(_f: *mut u8) -> i32 {
    -1
}
