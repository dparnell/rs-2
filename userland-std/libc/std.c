/* What userland64/libc's files need below them when they serve a program
 * with Rust's std (docs/STD64.md, "C and C++"): rs2libc is the C library
 * there (descriptors, memory, threads, processes), and these files add
 * what it does not have: stdio, printf, the rest of the string and math
 * functions. */
#include "libc.h"
#include <locale.h>
#include <sched.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

struct _rs2_thread *_rs2_self(void) {
    static _Thread_local struct _rs2_thread self;
    return &self;
}

void _rs2_lock(_rs2_lock_t *l) {
    struct _rs2_thread *me = _rs2_self();
    if (__atomic_load_n(&l->owner, __ATOMIC_RELAXED) == me) {
        l->count++;
        return;
    }
    /* 0 free, 1 locked, 2 somebody waits. */
    int c = 0;
    if (!__atomic_compare_exchange_n(&l->locked, &c, 1, 0, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED))
        while (__atomic_exchange_n(&l->locked, 2, __ATOMIC_ACQUIRE))
            __rs2_wait(&l->locked, 2, 4, -1);
    __atomic_store_n(&l->owner, me, __ATOMIC_RELAXED);
    l->count = 1;
}

void _rs2_unlock(_rs2_lock_t *l) {
    if (--l->count)
        return;
    __atomic_store_n(&l->owner, 0, __ATOMIC_RELAXED);
    if (__atomic_exchange_n(&l->locked, 0, __ATOMIC_RELEASE) == 2)
        __rs2_wake(&l->locked, 1);
}

void __assert_fail(const char *expr, const char *file, unsigned line, const char *func) {
    fprintf(stderr, "Assertion failed: %s, file %s, line %u, function %s\n", expr, file, line, func);
    fflush(stderr);
    abort();
}

clock_t clock(void) {
    struct timespec t;
    static long long first;
    clock_gettime(CLOCK_MONOTONIC, &t);
    long long now = t.tv_sec * 1000000LL + t.tv_nsec / 1000;
    if (!first)
        first = now - 1;
    return (clock_t)(now - first);
}

void *reallocarray(void *p, size_t n, size_t size) {
    size_t total;
    if (__builtin_mul_overflow(n, size, &total)) {
        errno = ENOMEM;
        return 0;
    }
    return realloc(p, total);
}

static void (*quick_fns[32])(void);
static int quick_count;

int at_quick_exit(void (*fn)(void)) {
    if (quick_count == 32)
        return -1;
    quick_fns[quick_count++] = fn;
    return 0;
}

void quick_exit(int code) {
    while (quick_count > 0)
        quick_fns[--quick_count]();
    _exit(code);
}

void _Exit(int code) {
    _exit(code);
}

extern char **environ;

/* The shell, with a command as one string, as OS/2 programs run it. */
static int shell(pid_t *pid, const char *cmd, posix_spawn_file_actions_t *fa) {
    char *sh = getenv("COMSPEC");
    if (!sh)
        sh = "CMD.EXE";
    char *argv[] = {sh, "/c", (char *)cmd, 0};
    int e = posix_spawnp(pid, sh, fa, 0, argv, environ);
    if (e)
        errno = e;
    return e ? -1 : 0;
}

int system(const char *cmd) {
    if (!cmd)
        return 1;
    pid_t pid;
    int st;
    fflush(0);
    if (shell(&pid, cmd, 0) || waitpid(pid, &st, 0) < 0)
        return -1;
    return st;
}

/* popen's: the child gets `theirs` as its descriptor `target`. */
int _rs2_spawn_shell(const char *cmd, int theirs, int target) {
    posix_spawn_file_actions_t fa;
    pid_t pid = -1;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_adddup2(&fa, theirs, target);
    if (shell(&pid, cmd, &fa))
        pid = -1;
    posix_spawn_file_actions_destroy(&fa);
    return pid;
}

/* One locale, "C". */
struct _rs2_locale { int unused; };
static struct _rs2_locale c_locale;

locale_t newlocale(int mask, const char *name, locale_t base) {
    (void)mask, (void)base;
    if (name && (!*name || !strcmp(name, "C") || !strcmp(name, "POSIX")))
        return &c_locale;
    errno = ENOENT;
    return 0;
}
locale_t duplocale(locale_t l) { return l; }
void freelocale(locale_t l) { (void)l; }
locale_t uselocale(locale_t l) { (void)l; return &c_locale; }
