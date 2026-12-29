/* HELLO64W's structured exceptions (hello64w.cpp): built with clang, for
   __try. No headers: only what is needed is declared. */
typedef unsigned long DWORD;
typedef unsigned long long ULONG64;
void __stdcall RaiseException(DWORD, DWORD, DWORD, const ULONG64 *);
struct record { DWORD code, flags; struct record *next; void *address; DWORD n; ULONG64 info[15]; };
struct pointers { struct record *record; char *context; };
unsigned long __cdecl _exception_code(void);
void *__cdecl _exception_info(void);

__attribute__((noinline)) static int load(volatile int *p) { return *p; }

int seh_read(int *p)
{
    __try {
        return load(p);
    } __except (_exception_code() == 0xC0000005) {
        return -1;
    }
}

__attribute__((noinline)) static int divide(volatile int a, volatile int b) { return a / b; }

int seh_divide(int a, int b)
{
    __try {
        return divide(a, b);
    } __except (_exception_code() == 0xC0000094) {
        return -2;
    }
}

int seh_finally(int *steps)
{
    __try {
        __try {
            *steps = 1;
            load(0);
        } __finally {
            *steps = *steps * 10 + 2;
        }
    } __except (1) {
        return -3;
    }
    return 0;
}

int seh_raise(DWORD code)
{
    __try {
        RaiseException(code, 0, 0, 0);
    } __except (1) {
        return (int)_exception_code();
    }
    return 0;
}

static int good = 99;

/* The faulting load is `mov (%rcx), %eax`: the filter points RCX (at 0x80
   in the CONTEXT) somewhere good. */
static int repair(struct pointers *p)
{
    if (p->record->code != 0xC0000005)
        return 0;
    *(int **)(p->context + 0x80) = &good;
    return -1;
}

__attribute__((noinline)) static int load_rcx(int *p)
{
    int v;
    __asm__ volatile("movl (%%rcx), %0" : "=a"(v) : "c"(p));
    return v;
}

int seh_continue(void)
{
    int v = 0;
    __try {
        v = load_rcx(0);
    } __except (repair(_exception_info())) {
        return -4;
    }
    return v;
}

int seh_crash(void)
{
    __try {
        return load((int *)16);
    } __except (0) {
        return -5;
    }
}
