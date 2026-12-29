// HELLO64W.EXE: the first 64-bit Windows program (docs/WIN64.md, stage 0).
// MinGW-w64 (x86_64), its C runtime the UCRT, libstdc++ linked in. Prints
// its arguments, then checks what stage 0 is about: the TEB behind GS,
// thread-local storage, C++ exceptions and structured ones (hello64s.c,
// built with clang, as GCC has no __try). Ends with exit code 3.
// `HELLO64W crash`: an access violation that nobody handles.
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <stdexcept>

extern "C" int seh_read(int *p);
extern "C" int seh_divide(int a, int b);
extern "C" int seh_finally(int *steps);
extern "C" int seh_raise(DWORD code);
extern "C" int seh_continue(void);
extern "C" int seh_crash(void);

static int failures;

static void check(int ok, const char *what)
{
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
    if (!ok)
        failures++;
}

struct Counter {
    static int live;
    Counter() { live++; }
    ~Counter() { live--; }
};
int Counter::live;

__attribute__((noinline)) static int thrower(int depth)
{
    Counter c;
    volatile double d = depth * 1.5; // keeps the frames different
    if (depth == 0)
        throw std::runtime_error("thrown five frames down");
    return thrower(depth - 1) + (int)d;
}

/* 300 KB of stack, more than is committed at first. */
__attribute__((noinline)) static int deep(int seed)
{
    volatile char big[300 * 1024];
    for (size_t i = 0; i < sizeof big; i += 4096)
        big[i] = (char)seed;
    if (&big[0] < *(char **)((char *)NtCurrentTeb() + 0x10))
        return -1;
    return big[0] + big[sizeof big - 4096];
}

static __thread int tls_value = 1234;

int main(int argc, char **argv)
{
    printf("Hello from 64-bit Windows code: %d-bit pointers\n", (int)sizeof(void *) * 8);
    for (int i = 0; i < argc; i++)
        printf("  argv[%d] = %s\n", i, argv[i]);

    char *teb = (char *)NtCurrentTeb();
    check(*(char **)(teb + 0x30) == teb, "GS is the TEB");
    char here;
    check(&here < *(char **)(teb + 8) && &here >= *(char **)(teb + 0x10), "the stack is within the TEB's limits");
    check(*(HMODULE *)(*(char **)(teb + 0x60) + 0x10) == GetModuleHandleA(NULL), "the PEB's image base");
    check(tls_value == 1234, "thread-local storage");
    SetLastError(77);
    check(GetLastError() == 77 && *(DWORD *)(teb + 0x68) == 77, "the last error is in the TEB");

    if (argc > 1 && strcmp(argv[1], "crash") == 0) {
        fflush(stdout);
        seh_crash();
    }
    check(deep(21) == 42, "the stack grows, and the TEB's limit with it");

    int caught = 0;
    try {
        thrower(5);
    } catch (const std::logic_error &) {
        caught = 1;
    } catch (const std::exception &e) {
        caught = strcmp(e.what(), "thrown five frames down") == 0 ? 2 : 3;
    }
    check(caught == 2, "a C++ exception is caught by its type");
    check(Counter::live == 0, "the destructors on the way ran");
    int n = 0;
    try {
        try {
            throw 42;
        } catch (int v) {
            n = v;
            throw;
        }
    } catch (int v) {
        n += v;
    }
    check(n == 84, "a C++ exception is thrown again");

    int x = 5;
    check(seh_read(&x) == 5, "__try without an exception");
    check(seh_read(NULL) == -1, "an access violation is caught");
    check(seh_divide(7, 0) == -2, "a division by zero is caught");
    int steps = 0;
    check(seh_finally(&steps) == -3 && steps == 12, "__finally runs, then __except");
    check(seh_raise(0xE0001234) == (int)0xE0001234, "RaiseException is caught");
    check(seh_continue() == 99, "a filter changes a register and goes on");

    printf("hello64w done: %d failure(s)\n", failures);
    fflush(stdout);
    return failures ? 1 : 3;
}
