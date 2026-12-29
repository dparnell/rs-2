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
    "\n"
    /* ogl_switch(top, f, a, &sp): f(a) on the stack from `top`; the
     * program's stack is in use down to *sp. */
    "ogl_switch:\n"
    "    push rbp\n"
    "    mov rbp, rsp\n"
    "    mov [rcx], rsp\n"
    "    mov rsp, rdi\n"
    "    mov rdi, rdx\n"
    "    call rsi\n"
    "    mov rsp, rbp\n"
    "    pop rbp\n"
    "    ret\n"
    "\n"
    /* ogl_call64(sp, f, args, n): f(args...) in Windows' x64 convention,
     * its frame below sp (0: here). n is at least 4. */
    "ogl_call64:\n"
    "    push rbp\n"
    "    mov rbp, rsp\n"
    "    test rdi, rdi\n"
    "    cmovz rdi, rsp\n"
    "    lea rax, [rcx * 8]\n"
    "    sub rdi, rax\n"
    "    and rdi, -16\n"
    "    mov rsp, rdi\n"
    "    mov rax, rsi\n"
    "    mov rsi, rdx\n"
    "    mov r10, rdx\n"
    "    cld\n"
    "    rep movsq\n"
    "    mov rcx, [r10]\n"
    "    mov rdx, [r10 + 8]\n"
    "    mov r8, [r10 + 16]\n"
    "    mov r9, [r10 + 24]\n"
    "    call rax\n"
    "    mov rsp, rbp\n"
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

/* 64-bit Win32 programs (the 64-bit W32GL.DLL): each entry of
 * dispatch64.c has its arguments passed on with ogl_w64_run, on a stack
 * of 8 MB of the thread's own (a Win32 program's has 1 MB, usually).
 * ogl_callback goes back to the program's stack, below what it uses: a
 * function of the program's runs where Windows' exception handling
 * expects its frames. It may call GL again, which goes on below what the
 * thread's own stack has in use. If it leaves with longjmp or an
 * exception instead of returning, its callback record is behind the
 * program's stack at the next call and is dropped then. */
int ogl_w64;

struct callback {
    /* The program's stack pointer and this one's at the callback. */
    uint64_t program, own;
    struct callback *next;
};
struct w64_stack {
    uint64_t lo, hi;
    /* The program's stack pointer at the call being done. */
    uint64_t program;
    struct callback *in;
};
static __thread struct w64_stack w64_stack;

void ogl_switch(uint64_t top, void (*f)(void *), void *a, uint64_t *sp) __asm__("ogl_switch");
uint64_t ogl_call64(uint64_t sp, uintptr_t f, const uint64_t *args, uint64_t n) __asm__("ogl_call64");

void ogl_w64_run(void (*f)(void *), void *a)
{
    struct w64_stack *s = &w64_stack;
    uint64_t sp = (uint64_t)(uintptr_t)__builtin_frame_address(0);
    if (!s->lo) {
        PVOID m = 0;
        if (DosAllocMem(&m, STACK64, PAG_COMMIT | PAG_READ | PAG_WRITE)) {
            f(a);
            return;
        }
        s->lo = (uint64_t)(uintptr_t)m;
        s->hi = s->lo + STACK64;
    }
    if (sp >= s->lo && sp < s->hi) {
        f(a);
        return;
    }
    while (s->in && s->in->program <= sp)
        s->in = s->in->next;
    ogl_switch(s->in ? s->in->own : s->hi - 64, f, a, &s->program);
}

uint64_t ogl_callback(uintptr_t f, const uint64_t *args, uint32_t n)
{
    if (!ogl_w64) {
        uint32_t d[8];
        for (uint32_t i = 0; i < n && i < 8; i++)
            d[i] = (uint32_t)args[i];
        return ogl_call32((uint32_t)f, d, n);
    }
    uint64_t v[8] = {0};
    for (uint32_t i = 0; i < n && i < 8; i++)
        v[i] = args[i];
    struct w64_stack *s = &w64_stack;
    uint64_t sp = (uint64_t)(uintptr_t)__builtin_frame_address(0);
    if (sp < s->lo || sp >= s->hi)
        return ogl_call64(0, f, v, 8);
    /* (512: this function's frame and ogl_call64's.) */
    struct callback c = {s->program, (sp - 512) & -16ull, s->in};
    s->in = &c;
    uint64_t r = ogl_call64(c.program, f, v, 8);
    s->in = c.next;
    s->program = c.program;
    return r;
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
