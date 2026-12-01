/* OGL64.DLL's way in and out of 32-bit code (docs/GPU.md, "PGL").
 *
 * OPENGL.DLL's stubs put their ordinal in EAX and call far through a
 * pointer to ogl_entry32 (CS 0x6B): the CPU switches to long mode with the
 * caller's stack, where [ESP] is the far return (EIP, CS), then the
 * program's return address, then the arguments. ogl_entry32 keeps the
 * registers _System callers expect kept (EBX ESI EDI EBP), moves to this
 * thread's own 64-bit stack (Mesa and LLVM want more than a 32-bit
 * program's stack has; not when already on it: a GLU callback calling
 * GL again), calls ogl_dispatch(ordinal, arguments) and returns with a
 * 32-bit RETF to compatibility mode, the result in EAX.
 *
 * W32GL.DLL's stubs (stdcall) call a function that calls far through a
 * pointer to ogl_entry_w32: as ogl_entry32, with one more return address
 * before the arguments. Results are 64-bit, in EDX:EAX.
 *
 * ogl_call32 goes the other way, for GLU's callbacks into the program: as
 * the 64-bit PMWIN's rs2_call32, on the current stack (below 4 GB). */

#include "ogl64.h"

#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>

__asm__(
    ".intel_syntax noprefix\n"
    ".globl ogl_entry32\n"
    "ogl_entry32:\n"
    "    mov esp, esp\n"
    "    push rbx\n"
    "    push rbp\n"
    "    push rsi\n"
    "    push rdi\n"
    "    push r12\n"
    "    mov rbp, rsp\n"
    "    mov ebx, eax\n"
    "    lea r12, [rbp + 40 + 12]\n"
    "    jmp 5f\n"
    ".globl ogl_entry_w32\n"
    "ogl_entry_w32:\n"
    "    mov esp, esp\n"
    "    push rbx\n"
    "    push rbp\n"
    "    push rsi\n"
    "    push rdi\n"
    "    push r12\n"
    "    mov rbp, rsp\n"
    "    mov ebx, eax\n"
    "    lea r12, [rbp + 40 + 16]\n"
    "5:  and rsp, -16\n"
    "    mov rdi, rbp\n"
    "    call ogl_stack\n"
    "    test rax, rax\n"
    "    jz 1f\n"
    "    mov rsp, rax\n"
    "1:  and rsp, -16\n"
    "    mov edi, ebx\n"
    "    mov rsi, r12\n"
    "    cld\n"
    "    call ogl_dispatch\n"
    "    mov rdx, rax\n"
    "    shr rdx, 32\n"
    "    mov rsp, rbp\n"
    "    pop r12\n"
    "    pop rdi\n"
    "    pop rsi\n"
    "    pop rbp\n"
    "    pop rbx\n"
    /* RETF with a 32-bit operand: EIP and CS as the far call pushed them. */
    "    .byte 0xcb\n"
    "\n"
    ".globl ogl_call32\n"
    "ogl_call32:\n"
    "    push rbp\n"
    "    push rbx\n"
    "    push r12\n"
    "    push r13\n"
    "    push r14\n"
    "    push r15\n"
    "    mov rbp, rsp\n"
    "    lea rax, [rip + 3f]\n"
    "    mov [rbp - 8], eax\n"
    "    mov word ptr [rbp - 4], 0x6b\n"
    "    lea rbx, [rbp - 8]\n"
    "    lea rax, [rdx * 4]\n"
    "    mov rcx, rbp\n"
    "    sub rcx, rax\n"
    "    sub rcx, 32\n"
    "    and rcx, -16\n"
    "    xor eax, eax\n"
    "1:  cmp rax, rdx\n"
    "    jae 2f\n"
    "    mov r8d, [rsi + rax * 4]\n"
    "    mov [rcx + rax * 4], r8d\n"
    "    inc rax\n"
    "    jmp 1b\n"
    "2:  lea rax, [rip + 4f]\n"
    "    mov [rcx - 4], eax\n"
    "    mov qword ptr [rcx - 12], 0x5b\n"
    "    mov eax, edi\n"
    "    mov [rcx - 20], rax\n"
    "    lea rsp, [rcx - 20]\n"
    "    retfq\n"
    /* 32-bit code: jmp far dword ptr [ebx], back to long mode at 3. */
    "4:  .byte 0xff, 0x2b\n"
    "3:  mov ebp, ebp\n"
    "    mov rsp, rbp\n"
    "    mov eax, eax\n"
    "    pop r15\n"
    "    pop r14\n"
    "    pop r13\n"
    "    pop r12\n"
    "    pop rbx\n"
    "    pop rbp\n"
    "    ret\n"
    ".att_syntax prefix\n");

extern uint64_t (*const ogl_entries[])(const uint32_t *);
extern const unsigned ogl_nentries;

uint64_t ogl_dispatch(uint32_t ordinal, const uint32_t *args)
{
    if (ordinal >= ogl_nentries || !ogl_entries[ordinal])
        return 0;
    /* GL and GLU (not PGL or WGL): the process's PGL context on this
     * thread. */
    if (ordinal >= 20 && (ordinal < 370 || ordinal >= 1000)) {
        ogl_bind();
        uint64_t r;
        if (ogl_ci_count && ogl_ci_call(ordinal, args, &r))
            return r;
    }
    return ogl_entries[ordinal](args);
}

/* Each thread's 64-bit stack: 8 MB reserved, growing through its guard
 * page from the top. */
#define STACK64 (8u << 20)
static pthread_key_t stack_key;
static pthread_once_t stack_once = PTHREAD_ONCE_INIT;

static void make_key(void) { pthread_key_create(&stack_key, 0); }

uint64_t ogl_stack(uint64_t rsp)
{
    pthread_once(&stack_once, make_key);
    char *lo = pthread_getspecific(stack_key);
    if (!lo) {
        PVOID m = 0;
        if (DosAllocMem(&m, STACK64, PAG_READ | PAG_WRITE))
            return 0;
        lo = m;
        DosSetMem(lo + STACK64 - 0x1000, 0x1000, PAG_COMMIT | PAG_READ | PAG_WRITE);
        DosSetMem(lo + STACK64 - 0x2000, 0x1000, PAG_COMMIT | PAG_GUARD | PAG_READ | PAG_WRITE);
        pthread_setspecific(stack_key, lo);
    }
    if (rsp >= (uint64_t)(uintptr_t)lo && rsp < (uint64_t)(uintptr_t)lo + STACK64)
        return 0;
    return (uint64_t)(uintptr_t)lo + STACK64 - 64;
}

int ogl_tracing;

__attribute__((constructor)) static void trace_init(void)
{
    ogl_tracing = getenv("OPENGL_TRACE") != 0;
    /* Contexts move between threads (pgl.c); a window has a surface for
     * each thread drawing in it (wgl.c). */
    setenv("RS2_EGL_MIGRATE_CONTEXTS", "1", 1);
    setenv("RS2_EGL_SHARED_WINDOWS", "1", 1);
}

void ogl_log(const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    PTIB tib;
    PPIB pib;
    DosGetInfoBlocks(&tib, &pib);
    fprintf(stderr, "OPENGL[%lu]: ", (unsigned long)tib->tib_ptib2->tib2_ultid);
    vfprintf(stderr, fmt, ap);
    fputc('\n', stderr);
    va_end(ap);
}

uint32_t ogl_ptr32(const void *p, const char *what)
{
    uintptr_t v = (uintptr_t)p;
    if (v > 0xffffffffu) {
        ogl_log("%s: a pointer above 4 GB (%p)", what, p);
        return 0;
    }
    return (uint32_t)v;
}

void *ogl_proc(const char *name)
{
    return (void *)eglGetProcAddress(name);
}

void **ogl_ptrs(uint32_t p, uint32_t n)
{
    if (!p)
        return 0;
    void **t = malloc((n ? n : 1) * sizeof *t);
    const uint32_t *s = P(p);
    for (uint32_t i = 0; t && i < n; i++)
        t[i] = P(s[i]);
    return t;
}

intptr_t *ogl_iptrs(uint32_t p, uint32_t n)
{
    if (!p)
        return 0;
    intptr_t *t = malloc((n ? n : 1) * sizeof *t);
    const int32_t *s = P(p);
    for (uint32_t i = 0; t && i < n; i++)
        t[i] = s[i];
    return t;
}
