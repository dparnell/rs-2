//! Microsoft C's structured exception handling (`__try`/`__except`/
//! `__finally` as Visual C++ 6 compiles them) and other runtime pieces
//! programs built with it import: `_except_handler3`, `_XcptFilter`,
//! `_seh_longjmp_unwind`, `_ftol`.
//!
//! A function with `__try` blocks keeps an extended registration on its
//! stack below its frame pointer (EBP):
//!
//! | EBP- | |
//! |---|---|
//! | 0x18 | the stack pointer the `__except` blocks start with |
//! | 0x14 | the EXCEPTION_POINTERS (GetExceptionInformation) |
//! | 0x10 | the next registration (the SEH chain) |
//! | 0x0c | the handler, `_except_handler3` |
//! | 0x08 | the scope table |
//! | 0x04 | the try level: the innermost `__try` the code is in, -1 none |
//!
//! A scope table entry (12 bytes) per `__try`: the enclosing try level,
//! the filter (null for a `__finally`) and the `__except` block or the
//! `__finally` block. Filters and `__finally` blocks are code of the
//! function that runs with its EBP and returns (a filter's value in EAX);
//! an `__except` block is jumped to, with EBP and its stack pointer, and
//! goes on in the function.

const EXCEPTION_UNWIND: u32 = 0x6; // EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND
const CONTINUE_EXECUTION: u32 = 0;
const CONTINUE_SEARCH: u32 = 1;

core::arch::global_asm!(
    // rs2_crt_call_ebp(code, ebp) -> eax: run a filter or a __finally
    // block with its function's EBP.
    ".globl rs2_crt_call_ebp",
    "rs2_crt_call_ebp:",
    "push ebp",
    "push ebx",
    "push esi",
    "push edi",
    "mov eax, [esp+20]",
    "mov ebp, [esp+24]",
    "call eax",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
    // rs2_crt_jump_except(code, ebp): into an __except block.
    ".globl rs2_crt_jump_except",
    "rs2_crt_jump_except:",
    "mov eax, [esp+4]",
    "mov ebp, [esp+8]",
    "mov esp, [ebp-0x18]",
    "jmp eax",
    // _ftol: ST(0) to a 64-bit integer (EDX:EAX), truncated.
    ".globl _ftol",
    "_ftol:",
    "push ebp",
    "mov ebp, esp",
    "sub esp, 12",
    "fnstcw [ebp-2]",
    "mov ax, [ebp-2]",
    "or ah, 0x0c",
    "mov [ebp-4], ax",
    "fldcw [ebp-4]",
    "fistp qword ptr [ebp-12]",
    "fldcw [ebp-2]",
    "mov eax, [ebp-12]",
    "mov edx, [ebp-8]",
    "leave",
    "ret",
);

unsafe extern "C" {
    fn rs2_crt_call_ebp(code: u32, ebp: u32) -> i32;
    fn rs2_crt_jump_except(code: u32, ebp: u32) -> !;
}

unsafe extern "stdcall" {
    #[link_name = "W32NTDLL.RtlUnwind"]
    fn RtlUnwind(target: usize, ip: usize, rec: usize, ret: usize) -> u32;
}

/// Run the `__finally` blocks of registration `frame` from its try
/// level out to (not including) `stop`.
pub unsafe fn local_unwind(frame: *mut u32, stop: i32) {
    unsafe {
        let scope = frame.add(2).read() as *const u32;
        let ebp = frame as u32 + 0x10;
        let mut n = 0;
        loop {
            let level = frame.add(3).read() as i32;
            if level == -1 || level == stop || n > 64 {
                break;
            }
            n += 1;
            let e = scope.add(level as usize * 3);
            frame.add(3).write(e.read());
            if e.add(1).read() == 0 {
                rs2_crt_call_ebp(e.add(2).read(), ebp);
            }
        }
    }
}

/// The handler of Visual C++ functions with `__try` blocks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _except_handler3(rec: *mut u32, frame: *mut u32, ctx: u32, _dc: u32) -> u32 {
    unsafe {
        if rec.add(1).read() & EXCEPTION_UNWIND != 0 {
            local_unwind(frame, -1);
            return CONTINUE_SEARCH;
        }
        let pointers = [rec as u32, ctx];
        frame.sub(1).write(pointers.as_ptr() as u32);
        let scope = frame.add(2).read() as *const u32;
        let ebp = frame as u32 + 0x10;
        let mut level = frame.add(3).read() as i32;
        let mut n = 0;
        while level != -1 && n < 64 {
            n += 1;
            let e = scope.add(level as usize * 3);
            let filter = e.add(1).read();
            if filter != 0 {
                let r = rs2_crt_call_ebp(filter, ebp);
                if r < 0 {
                    return CONTINUE_EXECUTION;
                }
                if r > 0 {
                    // The frames above go (their __finally blocks run),
                    // then this one's inner levels; then its __except.
                    RtlUnwind((frame as u32) as usize, 0, (rec as u32) as usize, 0);
                    local_unwind(frame, level);
                    frame.add(3).write(e.read());
                    rs2_crt_jump_except(e.add(2).read(), ebp);
                }
            }
            level = e.read() as i32;
        }
        CONTINUE_SEARCH
    }
}

/// longjmp's unwinding of the function that called setjmp: its
/// `__finally` blocks inside the try level setjmp saw (`_JUMP_BUFFER`:
/// Registration at +24, TryLevel at +28).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _seh_longjmp_unwind(buf: *const u32) {
    unsafe {
        let frame = buf.add(6).read() as *mut u32;
        if !frame.is_null() {
            local_unwind(frame, buf.add(7).read() as i32);
        }
    }
}
