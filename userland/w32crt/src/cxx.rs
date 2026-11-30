//! The little of Visual C++ 6's C++ library (MSVCP60.DLL) that programs
//! built with it import when they use only C++'s `new`: `std::bad_alloc`'s
//! constructors and destructor and the "length/range error" throws of the
//! string and vector templates (`std::_Xlen`, `std::_Xran`), which end the
//! program here. The loader maps MSVCP60 to W32CRT.
//!
//! A `bad_alloc` is laid out as Visual C++'s `exception`: its vtable (the
//! scalar deleting destructor, `what`), the message, and whether the
//! message is owned. Members are `thiscall` (the object in ECX, the callee
//! pops its arguments). ELF reads '@' in a symbol as a version, so the
//! exports name these under C++'s names (exports.extra).

core::arch::global_asm!(
    // bad_alloc::bad_alloc(const char *)
    ".globl rs2_msvcp_bad_alloc_new",
    "rs2_msvcp_bad_alloc_new:",
    "mov eax, [esp+4]",
    "mov dword ptr [ecx], offset rs2_crt_bad_alloc_vtable",
    "mov [ecx+4], eax",
    "mov dword ptr [ecx+8], 0",
    "mov eax, ecx",
    "ret 4",
    // bad_alloc::bad_alloc(const bad_alloc &)
    ".globl rs2_msvcp_bad_alloc_copy",
    "rs2_msvcp_bad_alloc_copy:",
    "mov eax, [esp+4]",
    "mov eax, [eax+4]",
    "mov dword ptr [ecx], offset rs2_crt_bad_alloc_vtable",
    "mov [ecx+4], eax",
    "mov dword ptr [ecx+8], 0",
    "mov eax, ecx",
    "ret 4",
    // bad_alloc::~bad_alloc()
    ".globl rs2_msvcp_bad_alloc_del",
    "rs2_msvcp_bad_alloc_del:",
    "ret",
    // The scalar deleting destructor (flags): the object is freed by its
    // owner's delete, which W32CRT's operator delete does for flag 1.
    "rs2_crt_bad_alloc_sdd:",
    "test byte ptr [esp+4], 1",
    "jz 2f",
    "push ecx",
    "push ecx",
    "call __w32t_free",
    "add esp, 4",
    "pop ecx",
    "2:",
    "mov eax, ecx",
    "ret 4",
    // const char *what() const
    "rs2_crt_bad_alloc_what:",
    "mov eax, [ecx+4]",
    "test eax, eax",
    "jnz 3f",
    "mov eax, offset rs2_crt_bad_alloc_msg",
    "3:",
    "ret",
    // std::_Xlen(), std::_Xran(): a string or vector grew too long, or an
    // index was out of range.
    ".globl rs2_msvcp_xlen",
    "rs2_msvcp_xlen:",
    ".globl rs2_msvcp_xran",
    "rs2_msvcp_xran:",
    "call __w32t_abort",
    ".section .rodata",
    ".p2align 2",
    "rs2_crt_bad_alloc_vtable:",
    ".long rs2_crt_bad_alloc_sdd",
    ".long rs2_crt_bad_alloc_what",
    "rs2_crt_bad_alloc_msg:",
    ".asciz \"bad allocation\"",
    ".text",
);
