// Calls of 32-bit OS/2 DLLs from the 64-bit Win32 DLLs, in compatibility
// mode (as userland64/pmwin does for 64-bit OS/2 programs; w64build puts
// this into the DLLs that need it). The 32-bit code runs on the same
// stack, which has to be below 4 GB: see rs2_w64_low. FS is the OS/2 TIB's in 64-bit Windows
// programs too, as 32-bit code expects.

/// Call `name` or its number (its module's name comes first) with the 32-bit halves of
/// the arguments; `cache` is its address when known. Sixteen are copied
/// whatever it takes: the most any has (what is above them on the stack
/// does no harm). A function that is not there gives ERROR_CALL_NOT_
/// IMPLEMENTED.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_w64_compat(name: *const u8, cache: &core::sync::atomic::AtomicU32, args: *const u64) -> u32 {
    use core::sync::atomic::Ordering;
    unsafe extern "C" {
        #[link_name = "DOSCALLS.2040"]
        fn Dos64LoadModule32(fail: *mut u8, cbfail: u32, name: *const u8, phmod: *mut u32) -> u32;
        #[link_name = "DOSCALLS.321"]
        fn QueryProcAddr(h: u32, ordinal: u32, name: *const u8, pfn: *mut usize) -> u32;
    }
    let mut f = cache.load(Ordering::Relaxed);
    if f == 0 {
        let (mut h, mut at, mut fail) = (0, 0usize, [0u8; 16]);
        unsafe {
            let mut n = 0;
            while *name.add(n) != 0 {
                n += 1;
            }
            let entry = name.add(n + 1);
            let (mut ordinal, mut p) = (0, entry);
            while (*p).is_ascii_digit() {
                ordinal = ordinal * 10 + (*p - b'0') as u32;
                p = p.add(1);
            }
            if Dos64LoadModule32(fail.as_mut_ptr(), 16, name, &mut h) != 0 || QueryProcAddr(h, ordinal, entry, &mut at) != 0 {
                return 120;
            }
        }
        f = at as u32;
        cache.store(f, Ordering::Relaxed);
    }
    let mut a = [0u32; 16];
    for (i, v) in a.iter_mut().enumerate() {
        *v = unsafe { *args.add(i) } as u32;
    }
    unsafe { rs2_w64_call32(f, a.as_ptr()) }
}

unsafe extern "C" {
    fn rs2_w64_call32(f: u32, args: *const u32) -> u32;
}

// rs2_w64_call32(f, args): the arguments go to a 16-byte aligned A, the
// return address (the 32-bit stub `4`) below it, and RETFQ enters `f` with
// CS 0x5B. The TEB's UserReserved (GS:[0x150]) has this frame meanwhile:
// where the unwinder goes on from a procedure that the 32-bit code calls
// back (callback.rs). The function returns to the stub, which jumps far through [EBX]
// back to long mode at `3`, where EBP gives this frame again. What 32-bit
// code leaves in the registers' upper halves is not to be trusted.
core::arch::global_asm!(
    ".globl rs2_w64_call32",
    ".def rs2_w64_call32; .scl 2; .type 32; .endef",
    ".seh_proc rs2_w64_call32",
    "rs2_w64_call32:",
    "push rbp",
    ".seh_pushreg rbp",
    "push rbx",
    ".seh_pushreg rbx",
    "push rsi",
    ".seh_pushreg rsi",
    "push rdi",
    ".seh_pushreg rdi",
    "push r12",
    ".seh_pushreg r12",
    "push r13",
    ".seh_pushreg r13",
    "push r14",
    ".seh_pushreg r14",
    "push r15",
    ".seh_pushreg r15",
    "sub rsp, 56",
    ".seh_stackalloc 56",
    "movaps [rsp + 16], xmm6",
    ".seh_savexmm xmm6, 16",
    "movaps [rsp + 32], xmm7",
    ".seh_savexmm xmm7, 32",
    "mov rbp, rsp",
    ".seh_setframe rbp, 0",
    ".seh_endprologue",
    "lea rax, [rip + 3f]",
    "mov [rbp], eax",
    "mov word ptr [rbp + 4], 0x6b",
    "mov rbx, rbp",
    "mov rax, gs:[0x150]",
    "mov [rbp + 8], rax",
    "mov gs:[0x150], rbp",
    "sub rsp, 64",
    "xor eax, eax",
    "1:",
    "mov r8d, [rdx + rax * 4]",
    "mov [rsp + rax * 4], r8d",
    "inc eax",
    "cmp eax, 16",
    "jb 1b",
    "lea rax, [rip + 4f]",
    "mov [rsp - 4], eax",
    "mov qword ptr [rsp - 12], 0x5b",
    "mov eax, ecx",
    "mov [rsp - 20], rax",
    "sub rsp, 20",
    "cld",
    "retfq",
    // 32-bit code: jmp far dword ptr [ebx]
    "4:",
    ".byte 0xff, 0x2b",
    ".globl rs2_w64_from32",
    "rs2_w64_from32:",
    "3:",
    "mov ebp, ebp",
    "mov rcx, [rbp + 8]",
    "mov gs:[0x150], rcx",
    "mov rsp, rbp",
    "mov eax, eax",
    "movaps xmm6, [rsp + 16]",
    "movaps xmm7, [rsp + 32]",
    "add rsp, 56",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rdi",
    "pop rsi",
    "pop rbx",
    "pop rbp",
    "ret",
    ".seh_endproc",
);

/// A thread's low stack, and the part of it one call from a high stack has.
const LOW: usize = 0x20_0000;
const LEVEL: usize = 0x10_0000;

macro_rules! teb {
    ($o:literal) => {{
        let v: usize;
        unsafe { core::arch::asm!(concat!("mov {}, gs:[", $o, "]"), out(reg) v, options(nostack)) };
        v
    }};
    ($o:literal = $v:expr) => {{
        let v: usize = $v;
        unsafe { core::arch::asm!(concat!("mov gs:[", $o, "], {}"), in(reg) v, options(nostack)) };
    }};
}

/// A call from a stack above 4 GB begins: the top of the stack it goes on
/// with (0: there is none). The TEB's UserReserved has where the next one
/// begins (0x158), the low stack's top (0x160) and the limit of the stack
/// the thread came from (0x168). The TEB's StackLimit is the low stack's
/// meanwhile (Visual C++'s __chkstk touches the pages down from there).
/// StackBase stays: Cygwin has its data of each thread by it, and the
/// unwinder then takes frames on both stacks.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_w64_enter_low(frame: *mut usize) -> usize {
    unsafe extern "C" {
        #[link_name = "DOSCALLS.299"]
        fn AllocMem(ppb: *mut *mut u8, cb: u32, flags: u32) -> u32;
    }
    let mut top = teb!("0x160");
    if top == 0 {
        let mut p = core::ptr::null_mut();
        // PAG_READ | PAG_WRITE | PAG_COMMIT
        if unsafe { AllocMem(&mut p, LOW as u32, 0x13) } != 0 {
            return 0;
        }
        top = p as usize + LOW;
        teb!("0x160" = top);
        teb!("0x158" = top);
    }
    let mut next = teb!("0x158");
    let mut limit = teb!("0x10");
    if limit >= top - LOW && limit < top {
        // The TEB has the low stack but the thread is not on it: an
        // exception or a longjmp went past the last call.
        limit = teb!("0x168");
        next = top;
    }
    if next < top - LOW + LEVEL {
        next = top;
    }
    unsafe { *frame.add(11) = limit };
    teb!("0x168" = limit);
    teb!("0x10" = next - LEVEL);
    teb!("0x158" = next - LEVEL);
    next
}

/// The thread ends.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_w64_free_low() {
    unsafe extern "C" {
        #[link_name = "DOSCALLS.304"]
        fn FreeMem(p: *mut u8) -> u32;
    }
    let here = 0u8;
    let top = teb!("0x160");
    // (Not when it ends on it.)
    if top != 0 && &raw const here as usize >> 32 != 0 {
        teb!("0x160" = 0);
        teb!("0x158" = 0);
        unsafe { FreeMem((top - LOW) as *mut u8) };
    }
}

// rs2_w64_low: go on at R10, on a stack below 4 GB. The stubs of the
// exported functions come here (w64build's `slots`), for what they call
// gives 32-bit code pointers to its own variables. Nearly every thread is
// on such a stack anyway; MSYS2 and Cygwin move a program's first thread
// to one of their own at 0x7_0000_0000, and make their threads' there.
// Twenty 8-byte words go along (the first four registers' places, then the
// arguments on the stack), whatever the function takes.
core::arch::global_asm!(
    ".globl rs2_w64_low",
    ".def rs2_w64_low; .scl 2; .type 32; .endef",
    "rs2_w64_low:",
    "mov rax, rsp",
    "shr rax, 32",
    "jnz rs2_w64_high",
    "jmp r10",
    ".def rs2_w64_high; .scl 3; .type 32; .endef",
    ".seh_proc rs2_w64_high",
    "rs2_w64_high:",
    "push rbp",
    ".seh_pushreg rbp",
    "push rbx",
    ".seh_pushreg rbx",
    "push rsi",
    ".seh_pushreg rsi",
    "sub rsp, 160",
    ".seh_stackalloc 160",
    "mov rbp, rsp",
    ".seh_setframe rbp, 0",
    ".seh_endprologue",
    "mov [rbp + 32], rcx",
    "mov [rbp + 40], rdx",
    "mov [rbp + 48], r8",
    "mov [rbp + 56], r9",
    "mov [rbp + 64], r10",
    "movups [rbp + 96], xmm0",
    "movups [rbp + 112], xmm1",
    "movups [rbp + 128], xmm2",
    "movups [rbp + 144], xmm3",
    "mov rcx, rbp",
    "call rs2_w64_enter_low",
    "mov rbx, rax",
    "test rax, rax",
    "jz 2f",
    "mov rsp, rax",
    "2:",
    "sub rsp, 160",
    "xor eax, eax",
    "1:",
    "mov rsi, [rbp + rax * 8 + 192]",
    "mov [rsp + rax * 8], rsi",
    "inc eax",
    "cmp eax, 20",
    "jb 1b",
    "mov rcx, [rbp + 32]",
    "mov rdx, [rbp + 40]",
    "mov r8, [rbp + 48]",
    "mov r9, [rbp + 56]",
    "movups xmm0, [rbp + 96]",
    "movups xmm1, [rbp + 112]",
    "movups xmm2, [rbp + 128]",
    "movups xmm3, [rbp + 144]",
    "call [rbp + 64]",
    "test rbx, rbx",
    "jz 3f",
    "mov gs:[0x158], rbx",
    "mov rcx, [rbp + 88]",
    "mov gs:[0x10], rcx",
    "3:",
    "lea rsp, [rbp + 160]",
    "pop rsi",
    "pop rbx",
    "pop rbp",
    "ret",
    ".seh_endproc",
);
