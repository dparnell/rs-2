/* The sizes and offsets the headers give (main.rs compares them with the
 * libc crate's), and C functions besides rs2libc's. */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <locale.h>
#include <malloc.h>
#include <netdb.h>
#include <poll.h>
#include <pthread.h>
#include <pwd.h>
#include <semaphore.h>
#include <setjmp.h>
#include <signal.h>
#include <spawn.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/time.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

struct entry {
    const char *name;
    long value;
};

#define S(t) {#t, sizeof(t)}
#define O(t, f) {#t "." #f, offsetof(t, f)}
#define C(c) {#c, (long)(c)}

const struct entry stdcxx_layout[] = {
    S(struct stat), O(struct stat, st_mode), O(struct stat, st_size), O(struct stat, st_blocks), O(struct stat, st_mtim),
    S(struct timespec), S(struct timeval), S(struct tm), O(struct tm, tm_gmtoff), O(struct tm, tm_zone),
    S(struct dirent), O(struct dirent, d_type), O(struct dirent, d_name),
    S(struct statvfs), O(struct statvfs, f_bavail), O(struct statvfs, f_namemax),
    S(struct rusage), O(struct rusage, ru_maxrss), O(struct rusage, ru_nivcsw), S(struct rlimit),
    S(struct utsname), O(struct utsname, machine), S(struct passwd), O(struct passwd, pw_dir),
    S(struct sigaction), O(struct sigaction, sa_flags), S(siginfo_t), S(ucontext_t), O(ucontext_t, uc_mcontext), O(ucontext_t, uc_sigmask), C(REG_RIP), C(REG_CR2), S(sigset_t), S(stack_t),
    S(struct pollfd), S(struct sockaddr_in), S(struct sockaddr_in6), S(struct sockaddr_storage), S(struct addrinfo),
    O(struct addrinfo, ai_addr), O(struct addrinfo, ai_next), S(struct msghdr), O(struct msghdr, msg_flags), S(struct flock), O(struct flock, l_pid),
    S(pthread_mutex_t), S(pthread_cond_t), S(pthread_rwlock_t), S(pthread_attr_t), S(pthread_once_t),
    S(pthread_mutexattr_t), S(pthread_condattr_t), S(pthread_barrier_t), S(sem_t),
    S(posix_spawnattr_t), S(posix_spawn_file_actions_t), S(off_t), S(dev_t), S(ino_t), S(mode_t), S(time_t), S(socklen_t), S(wchar_t),
    C(O_CREAT), C(O_EXCL), C(O_TRUNC), C(O_APPEND), C(O_NONBLOCK), C(O_CLOEXEC), C(O_DIRECTORY), C(F_SETFL), C(F_DUPFD_CLOEXEC),
    C(EAGAIN), C(ENOTEMPTY), C(ETIMEDOUT), C(EINPROGRESS), C(EOVERFLOW), C(EILSEQ),
    C(S_IFMT), C(S_IFDIR), C(S_IFREG), C(MAP_PRIVATE), C(MAP_ANONYMOUS), C(MAP_FIXED), C(MAP_NORESERVE), C(PROT_EXEC), C(MADV_DONTNEED),
    C(SIGSEGV), C(SIGCHLD), C(SIGTERM), C(SA_SIGINFO), C(CLOCK_MONOTONIC), C(CLOCKS_PER_SEC), C(_SC_PAGESIZE), C(_SC_NPROCESSORS_ONLN),
    C(LC_ALL), C(LC_CTYPE), C(POLLIN), C(POLLOUT), C(POLLHUP), C(SOL_SOCKET), C(SO_REUSEADDR), C(AF_INET6), C(EAI_NONAME),
    C(RLIMIT_NOFILE), C(RLIMIT_STACK), C(PTHREAD_MUTEX_RECURSIVE), C(BUFSIZ > 0), C(WNOHANG),
    {0, 0},
};

/* Each returns 0, or the line that is wrong. */
#define WANT(x) do { if (!(x)) return __LINE__; } while (0)

int stdcxx_stdio(void) {
    char b[128];
    int n = 0;
    double d = 0;
    WANT(snprintf(b, sizeof b, "%5d|%-4s|%08.3f|%zx|%lc", 42, "ab", 3.14159, (size_t)0xbeef, L'x') == 26);
    WANT(!strcmp(b, "   42|ab  |0003.142|beef|x"));
    WANT(sscanf("17 2.5 word", "%d %lf %s", &n, &d, b) == 3 && n == 17 && d == 2.5 && !strcmp(b, "word"));
    FILE *f = fopen("STDCXX.TMP", "w+");
    WANT(f);
    WANT(fprintf(f, "line %d\nline %d\n", 1, 2) == 14 && !fseek(f, 7, SEEK_SET));
    WANT(fgets(b, sizeof b, f) && !strcmp(b, "line 2\n") && ftell(f) == 14 && !fclose(f));
    struct stat st;
    WANT(!stat("STDCXX.TMP", &st) && S_ISREG(st.st_mode) && st.st_size == 14 && st.st_mtim.tv_sec > 1700000000);
    WANT(!truncate("STDCXX.TMP", 4) && !lstat("STDCXX.TMP", &st) && st.st_size == 4);
    WANT(stat("NOSUCH.FIL", &st) == -1 && errno == ENOENT);
    int fd = open("STDCXX.TMP", O_RDWR | O_CREAT | O_TRUNC, 0644);
    WANT(fd >= 0 && pwrite(fd, "abcdef", 6, 10) == 6 && pread(fd, b, 3, 12) == 3 && !memcmp(b, "cde", 3));
    WANT(!fstat(fd, &st) && st.st_size == 16 && !close(fd) && !unlink("STDCXX.TMP"));
    FILE *p = popen("echo piped", "r");
    WANT(p && fgets(b, sizeof b, p) && !strncmp(b, "piped", 5) && pclose(p) == 0);
    WANT(system("exit 3") >= 0);
    char *m = 0;
    size_t len = 0;
    f = open_memstream(&m, &len);
    fputs("memory", f);
    fclose(f);
    WANT(len == 6 && !strcmp(m, "memory"));
    free(m);
    return 0;
}

static int by_value(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }

int stdcxx_functions(void) {
    int v[] = {5, 3, 9, 1};
    qsort(v, 4, sizeof *v, by_value);
    WANT(v[0] == 1 && v[3] == 9);
    char *end;
    WANT(strtod("1.5e3x", &end) == 1500 && *end == 'x' && strtol("-0x1f", 0, 0) == -31);
    WANT(strtoull("18446744073709551615", 0, 10) == ~0ull && strtol("99999999999999999999", 0, 10) == 0x7fffffffffffffff && errno == ERANGE);
    char b[64] = "a,b;c", *save;
    WANT(!strcmp(strtok_r(b, ",;", &save), "a") && !strcmp(strtok_r(0, ",;", &save), "b") && strstr("haystack", "st") && strspn("aab", "a") == 2);
    struct tm tm = {.tm_year = 126, .tm_mon = 11, .tm_mday = 19, .tm_hour = 12, .tm_isdst = -1};
    time_t t = mktime(&tm);
    struct tm back;
    WANT(t > 0 && localtime_r(&t, &back) && back.tm_hour == 12 && back.tm_mday == 19 && back.tm_mon == 11 && tm.tm_wday == 6);
    WANT(strftime(b, sizeof b, "%Y-%m-%d %H:%M", &back) == 16 && !strcmp(b, "2026-12-19 12:00"));
    tm = (struct tm){.tm_year = 70, .tm_mday = 2};
    WANT(timegm(&tm) == 86400);
    void *p = malloc(100), *big = malloc(40 << 20);
    WANT(p && big && malloc_usable_size(p) >= 100 && malloc_usable_size(p) < 200 && malloc_usable_size(big) >= 40 << 20);
    memset(p, 1, malloc_usable_size(p));
    memset((char *)big + malloc_usable_size(big) - 64, 1, 64);
    free(p);
    free(big);
    struct rlimit rl;
    WANT(!getrlimit(RLIMIT_STACK, &rl) && rl.rlim_cur >= 65536 && rl.rlim_cur < 1ul << 30);
    struct statvfs vf;
    WANT(!statvfs("C:/", &vf) && vf.f_blocks * vf.f_frsize > 1000000);
    struct utsname u;
    WANT(!uname(&u) && !strcmp(u.machine, "x86_64") && !strcmp(setlocale(LC_ALL, "C"), "C"));
    return 0;
}

/* ---- locks ---- */

static pthread_mutex_t rec = PTHREAD_RECURSIVE_MUTEX_INITIALIZER_NP, plain = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static pthread_rwlock_t rw = PTHREAD_RWLOCK_INITIALIZER;
static pthread_barrier_t bar;
static pthread_once_t once = PTHREAD_ONCE_INIT;
static int turn, count, once_runs, serial, rec_count;
static void run_once(void) {
    usleep(20000);
    once_runs++;
}

static void *locker(void *arg) {
    int me = (int)(long)arg;
    pthread_once(&once, run_once);
    if (once_runs != 1)
        return (void *)1;
    for (int i = 0; i < 1000; i++) {
        pthread_mutex_lock(&rec);
        pthread_mutex_lock(&rec);
        rec_count++;
        pthread_mutex_unlock(&rec);
        pthread_mutex_unlock(&rec);
        if (i % 10) {
            pthread_rwlock_rdlock(&rw);
            if (count % 2)
                return (void *)2;
        } else {
            pthread_rwlock_wrlock(&rw);
            count++;
            count++;
        }
        pthread_rwlock_unlock(&rw);
    }
    /* Round and round. */
    for (int i = 0; i < 200; i++) {
        pthread_mutex_lock(&plain);
        while (turn % 4 != me)
            pthread_cond_wait(&cv, &plain);
        turn++;
        pthread_cond_broadcast(&cv);
        pthread_mutex_unlock(&plain);
    }
    for (int i = 0; i < 100; i++)
        if (pthread_barrier_wait(&bar) == PTHREAD_BARRIER_SERIAL_THREAD)
            __atomic_fetch_add(&serial, 1, __ATOMIC_RELAXED);
    return 0;
}

static void *try_it(void *m) { return (void *)(long)pthread_mutex_trylock(m); }

int stdcxx_locks(void) {
    pthread_t t[4];
    void *r;
    WANT(!pthread_barrier_init(&bar, 0, 4));
    for (long i = 0; i < 4; i++)
        WANT(!pthread_create(&t[i], 0, locker, (void *)i));
    for (int i = 0; i < 4; i++)
        WANT(!pthread_join(t[i], &r) && !r);
    WANT(!pthread_barrier_destroy(&bar));
    WANT(once_runs == 1 && rec_count == 4000 && count == 800 && turn == 800 && serial == 100);
    sem_t sem;
    struct timespec soon;
    int v = -1;
    WANT(!sem_init(&sem, 0, 1) && !sem_trywait(&sem) && sem_trywait(&sem) == -1 && errno == EAGAIN);
    clock_gettime(CLOCK_REALTIME, &soon);
    WANT(sem_timedwait(&sem, &soon) == -1 && errno == ETIMEDOUT && !sem_post(&sem) && !sem_getvalue(&sem, &v) && v == 1 && !sem_destroy(&sem));
    pthread_mutexattr_t ma;
    pthread_mutex_t m;
    pthread_mutexattr_init(&ma);
    pthread_mutexattr_settype(&ma, PTHREAD_MUTEX_ERRORCHECK);
    pthread_mutex_init(&m, &ma);
    WANT(!pthread_mutex_lock(&m) && pthread_mutex_lock(&m) == EDEADLK && pthread_mutex_trylock(&m) == EBUSY);
    WANT(!pthread_create(&t[0], 0, try_it, &m) && !pthread_join(t[0], &r) && r == (void *)EBUSY);
    WANT(!pthread_mutex_unlock(&m) && pthread_mutex_unlock(&m) == EPERM);
    /* Timed waits, by both clocks. */
    for (int i = 0; i < 2; i++) {
        int clk = i ? CLOCK_MONOTONIC : CLOCK_REALTIME;
        pthread_condattr_t ca;
        pthread_cond_t c;
        struct timespec ts, now;
        pthread_condattr_init(&ca);
        WANT(!pthread_condattr_setclock(&ca, clk));
        pthread_cond_init(&c, &ca);
        clock_gettime(clk, &ts);
        ts.tv_nsec += 100000000;
        if (ts.tv_nsec >= 1000000000)
            ts.tv_sec++, ts.tv_nsec -= 1000000000;
        pthread_mutex_lock(&plain);
        WANT(pthread_cond_timedwait(&c, &plain, &ts) == ETIMEDOUT);
        pthread_mutex_unlock(&plain);
        clock_gettime(clk, &now);
        long late = (now.tv_sec - ts.tv_sec) * 1000 + (now.tv_nsec - ts.tv_nsec) / 1000000;
        WANT(late >= 0 && late < 1000);
    }
    return 0;
}

void stdcxx_leave_in_buffer(void) { printf("buffered by C"); }

/* ---- Faults as signals (rs2libc's signal.rs) ---- */

static volatile int seen, seen_code;
static void *volatile seen_addr;

/* Goes on at the address in r11, with 1234 in rax. */
static void on_fault(int sig, siginfo_t *info, void *context) {
    ucontext_t *u = context;
    seen = sig;
    seen_code = info->si_code;
    seen_addr = info->si_addr;
    errno = EPERM;
    __asm__ volatile("pxor %%xmm7, %%xmm7; fninit" ::: "xmm7");
    if (u->uc_mcontext.fpregs->_xmm[7].element[0] != 77)
        seen = -1;
    u->uc_mcontext.fpregs->_xmm[7].element[1] = 88;
    u->uc_mcontext.gregs[REG_RAX] = 1234;
    u->uc_mcontext.gregs[REG_RIP] = u->uc_mcontext.gregs[REG_R11];
}

#define FAULT(instruction, p) ({ \
    long rax = 0, xmm = 77; \
    __asm__ volatile("lea 1f(%%rip), %%r11; movq %1, %%xmm7; " instruction "; 1: movq %%xmm7, %1" \
                     : "+a"(rax), "+r"(xmm) : "r"(p) : "r11", "rdx", "xmm7", "cc", "memory"); \
    rax == 1234 && xmm == (88L << 32 | 77); })

static void *faults_in_thread(void *unused) {
    (void)unused;
    for (int i = 0; i < 1000; i++) {
        seen = 0;
        if (!FAULT("mov (%2), %%rax", (void *)16) || seen != SIGSEGV)
            return (void *)1;
    }
    return 0;
}

static sigjmp_buf out;
static volatile int raised;
static void jump(int sig) { siglongjmp(out, sig); }
static void count_raise(int sig) { raised += sig; }

int stdcxx_signals(void) {
    struct sigaction act = {0}, old;
    act.sa_sigaction = on_fault;
    act.sa_flags = SA_SIGINFO | SA_NODEFER | SA_ONSTACK;
    sigemptyset(&act.sa_mask);
    int sigs[] = {SIGSEGV, SIGILL, SIGFPE, SIGTRAP};
    for (int i = 0; i < 4; i++)
        WANT(!sigaction(sigs[i], &act, i ? 0 : &old));
    errno = 0;
    WANT(FAULT("mov (%2), %%rax", (void *)0x123456789000) && seen == SIGSEGV && seen_addr == (void *)0x123456789000);
    WANT(FAULT("movl $1, (%2)", (void *)16) && seen == SIGSEGV && seen_addr == (void *)16);
    WANT(FAULT("ud2", 0) && seen == SIGILL);
    WANT(FAULT("xor %%edx, %%edx; div %%rdx", 0) && seen == SIGFPE);
    WANT(FAULT("int3", 0) && seen == SIGTRAP);
    WANT(errno == 0);
    void *r;
    pthread_t t;
    WANT(!pthread_create(&t, 0, faults_in_thread, 0) && !pthread_join(t, &r) && !r);
    WANT(!sigaction(SIGSEGV, 0, &act) && act.sa_sigaction == on_fault && act.sa_flags & SA_NODEFER);
    /* Out of the function instead of back. */
    signal(SIGSEGV, jump);
    for (volatile int i = 0; i < 100; i++)
        if (!sigsetjmp(out, 1)) {
            *(volatile int *)8 = 1;
            return __LINE__;
        }
    WANT(signal(SIGUSR1, count_raise) == SIG_DFL && !raise(SIGUSR1) && raised == SIGUSR1);
    WANT(!sigaction(SIGSEGV, &old, 0));
    for (int i = 1; i < 4; i++)
        signal(sigs[i], SIG_DFL);
    return 0;
}

/* Compiled with -fstack-protector-all (build.rs). */
__attribute__((noinline)) void stdcxx_smash(volatile char *s, int n) {
    char b[16];
    if (!s)
        s = b;
    for (int i = 0; i < n; i++)
        s[i] = 'x';
}
