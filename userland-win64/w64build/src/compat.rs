// Calls of 32-bit OS/2 DLLs from the 64-bit Win32 DLLs, in compatibility
// mode (as userland64/pmwin does for 64-bit OS/2 programs; w64build puts
// this into the DLLs that need it). The 32-bit code runs on the same
// stack, which is below 4 GB. FS is the OS/2 TIB's in 64-bit Windows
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
