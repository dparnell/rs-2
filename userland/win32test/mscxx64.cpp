// MSCXX64: C++ and structured exceptions as Visual C++ compiles them for
// x64 (docs/WIN64.md): built with clang for the MSVC target, so the
// tables are __CxxFrameHandler3's and the throws _CxxThrowException's.
// No headers and no C runtime but MSVCRT.DLL's exports.
extern "C" {
int printf(const char *, ...);
int fflush(void *);
[[noreturn]] void exit(int);
void *memcpy(void *, const void *, unsigned long long);
unsigned long _exception_code();
void __stdcall RaiseException(unsigned long, unsigned long, unsigned long, const unsigned long long *);
int _fltused = 0;
}
// type_info's vtable, which Visual C++'s static library has.
extern "C" const void *const ti_vftable[] __asm__("\"??_7type_info@@6B@\"");
extern "C" const void *const ti_vftable[2] = {nullptr, nullptr};

static int failures, checks;
static void check(bool ok, const char *what) {
    checks++;
    if (!ok) failures++;
    printf("%s: %s\n", ok ? "PASS" : "FAIL", what);
}

#define NOINLINE __declspec(noinline)

static int live, order[16], norder;
struct Obj {
    int id;
    NOINLINE Obj(int i) : id(i) { live++; }
    NOINLINE Obj(const Obj &o) : id(o.id + 100) { live++; }
    NOINLINE ~Obj() { live--; if (norder < 16) order[norder++] = id; }
};
struct Base { int b; virtual int who() { return 1; } };
struct Side { int s = 7; virtual int side() { return s; } };
struct Derived : Base, Side { int who() override { return 2; } };
struct Big { long long v[20]; };

static volatile int yes = 1;
NOINLINE static void throw_int(int v) { if (yes) throw v; }
NOINLINE static void throw_derived() { if (yes) { Derived d; d.b = 5; throw d; } }
NOINLINE static void throw_obj(int i) { if (yes) throw Obj(i); }
NOINLINE static void with_objects() {
    Obj a(1);
    {
        Obj b(2);
        { Obj c(3); }
        throw_int(42);
    }
}
NOINLINE static int depth(int n) {
    Obj o(n);
    if (n == 0) throw_int(77);
    return depth(n - 1) + o.id;
}
NOINLINE static void quiet() noexcept(false) { try { throw_int(1); } catch (long) { check(false, "int caught as long"); } }
NOINLINE static int returns_from_catch() {
    Obj o(9);
    for (int i = 0; i < 3; i++) {
        try { throw_int(i); } catch (int v) { if (v == 2) return 20 + v; }
    }
    return -1;
}
NOINLINE static void rethrow() { try { throw_int(6); } catch (int &v) { v++; throw; } }
NOINLINE static void nested() {
    try { throw_int(1); }
    catch (int a) {
        try { throw_obj(a + 1); }
        catch (const Obj &o) { check(a == 1 && o.id == 2, "an exception thrown and caught in a catch block"); }
        check(a == 1, "the outer exception's object after it");
    }
}
NOINLINE static void replace() { try { throw_int(1); } catch (int) { throw_obj(50); } }

NOINLINE static int seh(int *p) {
    int r = 0;
    __try {
        __try { throw_int(3); } __finally { r = 10; }
    } __except (_exception_code() == 0xE06D7363) { r += 1; }
    (void)p;
    return r;
}

// Locals changed before a throw, read in the catch block and after it.
NOINLINE static int locals(int n) {
    int sum = 0;
    double d = 1.5;
    for (int i = 0; i < n; i++) {
        try { sum += i; d *= 2; throw_int(i * 10); sum = -1000; }
        catch (int v) { sum += v; }
        catch (...) { sum = -2000; }
    }
    return sum + (int)d;
}

int main() {
    try { throw_int(5); check(false, "throw returns"); } catch (int v) { check(v == 5, "an int is caught by value"); }
    try { throw_int(5); } catch (char) { check(false, "wrong type"); } catch (...) { check(true, "catch (...)"); }
    norder = 0;
    try { with_objects(); } catch (int v) { check(v == 42, "through a function with objects"); }
    check(live == 0 && norder == 3 && order[0] == 3 && order[1] == 2 && order[2] == 1, "destructors ran, in order");
    try { throw_derived(); } catch (Base &b) { check(b.who() == 2 && b.b == 5, "a class caught by a reference to its base"); }
    try { throw_derived(); } catch (Side &s) { check(s.side() == 7, "and to its second base"); }
    try { throw_derived(); } catch (Side s) { check(s.side() == 7, "and by value"); }
    try { static Derived d; if (yes) throw &d; } catch (Base *b) { check(b->who() == 2, "a pointer caught as its base's"); }
    try { throw_obj(1); } catch (Obj o) { check(o.id >= 101, "a copy constructor makes the caught object"); }
    check(live == 0, "all copies are gone");
    norder = 0;
    try { depth(9); } catch (int v) { check(v == 77 && live == 0 && norder == 10 && order[0] == 0 && order[9] == 9, "ten frames unwound"); }
    try { quiet(); check(false, "not caught"); } catch (int v) { check(v == 1, "passes a handler of another type"); }
    check(returns_from_catch() == 22 && live == 0, "return from a catch block in a loop");
    try { rethrow(); } catch (int v) { check(v == 7, "throw; passes the same object on"); }
    nested();
    try { replace(); } catch (int) { check(false, "the old one"); } catch (Obj &o) { check(o.id % 100 == 50, "a catch block throws another"); }
    check(live == 0, "nothing is left");
    try { Big b{}; b.v[19] = 123; if (yes) throw b; } catch (const Big &b) { check(b.v[19] == 123, "a large object"); }
    check(seh(nullptr) == 11, "a C++ exception through __finally to __except");
    check(locals(4) == 6 + 60 + 24, "locals in and after catch blocks");
    int n = 0;
    for (int i = 0; i < 5000; i++) try { throw_int(i); } catch (int v) { n += v == i; }
    check(n == 5000, "5000 in a row");
    printf("mscxx64 done: %d failure(s) in %d checks\n", failures, checks);
    return failures;
}
extern "C" void start() { exit(main()); }
