/* Locale handles, clocks and the POSIX file calls libc++ uses. */
#include "libc.h"
#include <grp.h>
#include <langinfo.h>
#include <utime.h>
#include <sys/time.h>
#include <locale.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/time.h>
#include <sys/resource.h>
#include <sys/ioctl.h>
#include <poll.h>
#include <time.h>
#include <stdarg.h>
#include <pwd.h>
#include <limits.h>
#include <sys/uio.h>
#include <sys/utsname.h>
#include <dlfcn.h>

/* One locale, "C". */
struct _rs2_locale { int unused; };
static struct _rs2_locale c_locale;
locale_t newlocale(int mask, const char *name, locale_t base) {
    (void)mask;
    (void)base;
    if (name && (!*name || !strcmp(name, "C") || !strcmp(name, "POSIX")))
        return &c_locale;
    errno = ENOENT;
    return 0;
}
locale_t duplocale(locale_t l) { return l; }
void freelocale(locale_t l) { (void)l; }
locale_t uselocale(locale_t l) { (void)l; return &c_locale; }

int clock_gettime(clockid_t c, struct timespec *ts) {
    if (c == CLOCK_REALTIME)
        return timespec_get(ts, TIME_UTC) ? 0 : -1;
    if (c == CLOCK_PROCESS_CPUTIME_ID) {
        struct rusage r;
        if (getrusage(RUSAGE_SELF, &r))
            return -1;
        long us = r.ru_utime.tv_usec + r.ru_stime.tv_usec;
        ts->tv_sec = r.ru_utime.tv_sec + r.ru_stime.tv_sec + us / 1000000;
        ts->tv_nsec = us % 1000000 * 1000;
        return 0;
    }
    if (c != CLOCK_MONOTONIC) {
        errno = EINVAL;
        return -1;
    }
    static ULONG freq;
    ULONGLONG t;
    if (!freq && DosTmrQueryFreq(&freq))
        freq = 0;
    if (!freq || DosTmrQueryTime(&t)) {
        ULONG ms = 0;
        DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &ms, sizeof ms);
        ts->tv_sec = ms / 1000;
        ts->tv_nsec = ms % 1000 * 1000000L;
        return 0;
    }
    ts->tv_sec = (time_t)(t / freq);
    ts->tv_nsec = (long)(t % freq * 1000000000ULL / freq);
    return 0;
}
int clock_getres(clockid_t c, struct timespec *ts) {
    ts->tv_sec = 0;
    ts->tv_nsec = 1000;
    return 0;
}

/* Random bytes from the processor's generator. Without one (RDRAND),
 * from timers: not fit for keys. */
static int rdrand(unsigned long *v) {
    unsigned a = 1, b, c = 0, d;
    __asm__("cpuid" : "+a"(a), "=b"(b), "+c"(c), "=d"(d));
    if (!(c >> 30 & 1))
        return 0;
    for (int i = 0; i < 10; i++) {
        unsigned char ok;
        __asm__("rdrand %0; setc %1" : "=r"(*v), "=qm"(ok));
        if (ok)
            return 1;
    }
    return 0;
}
int getentropy(void *buf, size_t n) {
    if (n > 256) {
        errno = EIO;
        return -1;
    }
    static unsigned long pool;
    unsigned char *p = buf;
    while (n) {
        unsigned long v;
        if (!rdrand(&v)) {
            ULONGLONG t = 0;
            DosTmrQueryTime(&t);
            unsigned lo, hi;
            __asm__("rdtsc" : "=a"(lo), "=d"(hi));
            v = __atomic_add_fetch(&pool, t ^ (unsigned long)hi << 32 ^ lo ^ (uintptr_t)&v, __ATOMIC_RELAXED) +
                0x9e3779b97f4a7c15UL;
            v = (v ^ v >> 30) * 0xbf58476d1ce4e5b9UL;
            v = (v ^ v >> 27) * 0x94d049bb133111ebUL;
            v ^= v >> 31;
        }
        size_t k = n < sizeof v ? n : sizeof v;
        memcpy(p, &v, k);
        p += k;
        n -= k;
    }
    return 0;
}

int truncate(const char *path, off_t size) {
    int fd = open(path, O_RDWR);
    if (fd < 0)
        return -1;
    int r = ftruncate(fd, size);
    close(fd);
    return r;
}

/* The *at functions: `path` as the path that is meant. */
#define AT(fd, path) \
    char at_path[PATH_MAX + 4]; \
    if (!(path = _rs2_at(fd, path, at_path, sizeof at_path))) \
        return -1

static int none(int e) {
    errno = e;
    return -1;
}
int link(const char *a, const char *b) { (void)a; (void)b; return none(ENOSYS); }
int symlink(const char *a, const char *b) { (void)a; (void)b; return none(ENOSYS); }
ssize_t readlink(const char *__restrict p, char *__restrict b, size_t n) {
    (void)b; (void)n;
    return access(p, F_OK) ? -1 : none(EINVAL);   /* there are no links */
}

static APIRET set_readonly(FILESTATUS3 *st, mode_t mode) {
    st->attrFile = mode & S_IWUSR ? st->attrFile & ~FILE_READONLY : st->attrFile | FILE_READONLY;
    st->attrFile &= FILE_READONLY | FILE_HIDDEN | FILE_SYSTEM | FILE_ARCHIVED;
    return 0;
}
int fchmod(int fd, mode_t mode) {
    FILESTATUS3 st;
    APIRET rc = DosQueryFileInfo((HFILE)fd, FIL_STANDARD, &st, sizeof st);
    if (!rc) {
        set_readonly(&st, mode);
        rc = DosSetFileInfo((HFILE)fd, FIL_STANDARD, &st, sizeof st);
    }
    return rc ? _rs2_oserr(rc) : 0;
}

int utimes(const char *path, const struct timeval tv[2]) {
    FILESTATUS3 st;
    APIRET rc = DosQueryPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st);
    if (rc)
        return _rs2_oserr(rc);
    for (int i = 0; i < 2; i++) {
        struct tm tm;
        time_t t = tv ? tv[i].tv_sec : time(0);
        localtime_r(&t, &tm);
        if (tm.tm_year < 80 || tm.tm_year > 207)
            return none(EINVAL);
        FDATE d = {(USHORT)((tm.tm_year - 80) << 9 | (tm.tm_mon + 1) << 5 | tm.tm_mday)};
        FTIME m = {(USHORT)(tm.tm_hour << 11 | tm.tm_min << 5 | tm.tm_sec / 2)};
        if (i == 0)
            st.fdateLastAccess = d, st.ftimeLastAccess = m;
        else
            st.fdateLastWrite = d, st.ftimeLastWrite = m;
    }
    st.attrFile &= FILE_READONLY | FILE_HIDDEN | FILE_SYSTEM | FILE_ARCHIVED;
    rc = DosSetPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st, 0);
    return rc ? _rs2_oserr(rc) : 0;
}

static ssize_t at(int fd, off_t off, void *buf, size_t n, int wr) {
    /* The handle's pointer moves: one at a time. */
    static _rs2_lock_t lock;
    _rs2_lock(&lock);
    off_t old = lseek(fd, 0, SEEK_CUR);
    ssize_t r = -1;
    if (old >= 0 && lseek(fd, off, SEEK_SET) >= 0) {
        if (n > 1u << 30)
            n = 1u << 30;
        r = wr ? _rs2_rawwrite(fd, buf, n) : _rs2_rawread(fd, buf, n);
        lseek(fd, old, SEEK_SET);
    }
    _rs2_unlock(&lock);
    return r;
}
ssize_t pread(int fd, void *buf, size_t n, off_t off) { return at(fd, off, buf, n, 0); }
ssize_t pwrite(int fd, const void *buf, size_t n, off_t off) { return at(fd, off, (void *)buf, n, 1); }

static ssize_t vector_at(int fd, const struct iovec *v, int n, off_t off, int out) {
    ssize_t sum = 0;
    for (int i = 0; i < n; i++) {
        if (!v[i].iov_len)
            continue;
        ssize_t r = at(fd, off + sum, v[i].iov_base, v[i].iov_len, out);
        if (r < 0)
            return sum ? sum : -1;
        sum += r;
        if ((size_t)r < v[i].iov_len)
            break;
    }
    return sum;
}
ssize_t preadv(int fd, const struct iovec *v, int n, off_t off) { return vector_at(fd, v, n, off, 0); }
ssize_t pwritev(int fd, const struct iovec *v, int n, off_t off) { return vector_at(fd, v, n, off, 1); }

static int set_times(FILESTATUS3 *st, const struct timespec ts[2]) {
    for (int i = 0; i < 2; i++) {
        struct tm tm;
        if (ts && ts[i].tv_nsec == UTIME_OMIT)
            continue;
        time_t t = ts && ts[i].tv_nsec != UTIME_NOW ? ts[i].tv_sec : time(0);
        localtime_r(&t, &tm);
        if (tm.tm_year < 80 || tm.tm_year > 207)
            return none(EINVAL);
        FDATE d = {(USHORT)((tm.tm_year - 80) << 9 | (tm.tm_mon + 1) << 5 | tm.tm_mday)};
        FTIME m = {(USHORT)(tm.tm_hour << 11 | tm.tm_min << 5 | tm.tm_sec / 2)};
        if (i == 0)
            st->fdateLastAccess = d, st->ftimeLastAccess = m;
        else
            st->fdateLastWrite = d, st->ftimeLastWrite = m;
    }
    st->attrFile &= FILE_READONLY | FILE_HIDDEN | FILE_SYSTEM | FILE_ARCHIVED;
    return 0;
}
int futimens(int fd, const struct timespec ts[2]) {
    FILESTATUS3 st;
    APIRET rc = DosQueryFileInfo((HFILE)fd, FIL_STANDARD, &st, sizeof st);
    if (!rc) {
        if (set_times(&st, ts))
            return -1;
        rc = DosSetFileInfo((HFILE)fd, FIL_STANDARD, &st, sizeof st);
    }
    return rc ? _rs2_oserr(rc) : 0;
}
int utimensat(int dir, const char *path, const struct timespec ts[2], int flags) {
    (void)flags;
    AT(dir, path);
    FILESTATUS3 st;
    APIRET rc = DosQueryPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st);
    if (!rc) {
        if (set_times(&st, ts))
            return -1;
        rc = DosSetPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st, 0);
    }
    return rc ? _rs2_oserr(rc) : 0;
}

int fstatvfs(int fd, struct statvfs *s) {
    struct stat st;
    return fstat(fd, &st) ? -1 : statvfs(".", s);
}
int getpagesize(void) { return 4096; }
uid_t getuid(void) { return 0; }
uid_t geteuid(void) { return 0; }
gid_t getgid(void) { return 0; }
gid_t getegid(void) { return 0; }
int getgroups(int n, gid_t *g) {
    if (n)
        *g = 0;
    return 1;
}
unsigned alarm(unsigned s) { (void)s; return 0; }
pid_t setsid(void) { return none(EPERM); }
/* (Files have no owners.) */
int chown(const char *p, uid_t u, gid_t g) { (void)u; (void)g; return access(p, 0); }
int fchown(int fd, uid_t u, gid_t g) {
    struct stat st;
    (void)u;
    (void)g;
    return fstat(fd, &st);
}
int gethostname(char *b, size_t n) {
    const char *h = getenv("HOSTNAME");
    strlcpy(b, h ? h : "rs2", n);
    return 0;
}

int uname(struct utsname *u) {
    memset(u, 0, sizeof *u);
    strcpy(u->sysname, "OS/2");
    gethostname(u->nodename, sizeof u->nodename);
    strcpy(u->release, "4.52");
    strcpy(u->version, "rs2");
    strcpy(u->machine, "x86_64");
    return 0;
}

/* The one who is there: %USER% and %HOME%. */
struct passwd *getpwuid(uid_t u) {
    static struct passwd p;
    if (u) {
        errno = ENOENT;
        return 0;
    }
    p.pw_name = getenv("USER");
    p.pw_dir = getenv("HOME");
    if (!p.pw_name || !*p.pw_name)
        p.pw_name = "user";
    if (!p.pw_dir || !*p.pw_dir)
        p.pw_dir = "\\";
    p.pw_passwd = p.pw_gecos = "";
    p.pw_shell = getenv("COMSPEC");
    if (!p.pw_shell)
        p.pw_shell = "CMD.EXE";
    return &p;
}
struct passwd *getpwnam(const char *n) {
    struct passwd *p = getpwuid(0);
    if (!strcmp(p->pw_name, n))
        return p;
    errno = ENOENT;
    return 0;
}

/* The list of all of them, which is as short. */
static int pw_at, gr_at;
void setpwent(void) { pw_at = 0; }
void endpwent(void) { pw_at = 0; }
struct passwd *getpwent(void) { return pw_at++ ? (pw_at = 1, (struct passwd *)0) : getpwuid(0); }
void setgrent(void) { gr_at = 0; }
void endgrent(void) { gr_at = 0; }
struct group *getgrent(void) { return gr_at++ ? (gr_at = 1, (struct group *)0) : getgrgid(0); }

struct group *getgrgid(gid_t g) {
    static char name[] = "users", none_[] = "";
    static char *members[2];
    static struct group gr = {name, none_, 0, members};
    if (g) {
        errno = ENOENT;
        return 0;
    }
    members[0] = getpwuid(0)->pw_name;
    return &gr;
}
struct group *getgrnam(const char *n) {
    struct group *g = getgrgid(0);
    if (!strcmp(g->gr_name, n))
        return g;
    errno = ENOENT;
    return 0;
}

int getrlimit(int what, struct rlimit *r) {
    r->rlim_cur = r->rlim_max = what == RLIMIT_STACK ? 4 << 20 : what == RLIMIT_NOFILE ? 4096 : RLIM_INFINITY;
    if (what == RLIMIT_CORE)
        r->rlim_cur = 0;
    return 0;
}
int setrlimit(int what, const struct rlimit *r) { (void)what; (void)r; return 0; }
static int usage(struct rusage *r, size_t size) {
    memset(r, 0, size);
    ULONG ms = 0;
    DosQuerySysInfo(QSV_MS_COUNT, QSV_MS_COUNT, &ms, sizeof ms);
    ms -= _rs2_start_ms;
    r->ru_utime.tv_sec = ms / 1000;
    r->ru_utime.tv_usec = ms % 1000 * 1000;
    return 0;
}
int getrusage(int who, struct rusage *r) { (void)who; return usage(r, sizeof *r); }
int getrusage_short(int who, struct rusage *r) __asm__("getrusage");
int getrusage_short(int who, struct rusage *r) { (void)who; return usage(r, offsetof(struct rusage, ru_ixrss)); }
extern APIRET Rs2PeekPipe(ULONG hf, PVOID, ULONG cb, PULONG got, PULONG avail) __asm__("RS2API.439");
int ioctl(int fd, unsigned long req, ...) {
    va_list ap;
    va_start(ap, req);
    void *arg = va_arg(ap, void *);
    va_end(ap);
    if (_rs2_is_sock(fd))
        return _rs2_sock_ioctl(fd, req, arg);
    if (req == FIONBIO)
        return fcntl(fd, F_SETFL, *(int *)arg ? O_NONBLOCK : 0);
    if (req == TIOCGWINSZ && isatty(fd)) {
        _rs2_tty_size(arg);
        return 0;
    }
    if (req == FIONREAD) {
        /* The console's keys (while it is raw) and pipes. */
        ULONG got = 0, avail = 0;
        APIRET rc = Rs2PeekPipe((ULONG)_rs2_tty_fd(fd), 0, 0, &got, &avail);
        if (rc && rc != ERROR_BROKEN_PIPE)
            return none(ENOTTY);
        *(int *)arg = (int)avail;
        return 0;
    }
    return none(ENOTTY);
}

int ppoll(struct pollfd *fds, nfds_t n, const struct timespec *ts, const void *sigmask) {
    (void)sigmask;
    long long ms = -1;
    if (ts) {
        ms = (long long)ts->tv_sec * 1000 + (ts->tv_nsec + 999999) / 1000000;
        if (ms > 0x7fffffff)
            ms = 0x7fffffff;
    }
    return poll(fds, n, (int)ms);
}

int openat(int dirfd, const char *path, int flags, ...) {
    va_list ap;
    va_start(ap, flags);
    int mode = flags & O_CREAT ? va_arg(ap, int) : 0;
    va_end(ap);
    AT(dirfd, path);
    return open(path, flags, mode);
}

int fstatat(int dirfd, const char *__restrict path, struct stat *__restrict s, int flags) {
    if ((flags & AT_EMPTY_PATH) && path && !*path)
        return fstat(dirfd, s);
    AT(dirfd, path);
    return stat(path, s);
}
int faccessat(int dirfd, const char *path, int mode, int flags) {
    (void)flags;
    AT(dirfd, path);
    return access(path, mode);
}
int fchmodat(int dirfd, const char *path, mode_t mode, int flags) {
    (void)flags;
    AT(dirfd, path);
    return chmod(path, mode);
}
int fchownat(int dirfd, const char *path, uid_t u, gid_t g, int flags) {
    (void)flags;
    AT(dirfd, path);
    return chown(path, u, g);
}
int mkdirat(int dirfd, const char *path, mode_t mode) {
    AT(dirfd, path);
    return mkdir(path, mode);
}
int unlinkat(int dirfd, const char *path, int flags) {
    AT(dirfd, path);
    return flags & AT_REMOVEDIR ? rmdir(path) : unlink(path);
}
int renameat(int from, const char *a, int to, const char *b) {
    char bufb[PATH_MAX + 4];
    b = _rs2_at(to, b, bufb, sizeof bufb);
    if (!b)
        return -1;
    AT(from, a);
    return rename(a, b);
}
ssize_t readlinkat(int dirfd, const char *__restrict path, char *__restrict b, size_t n) {
    AT(dirfd, path);
    if (access(path, 0))
        return -1;
    return readlink(path, b, n);
}
int linkat(int from, const char *a, int to, const char *b, int flags) {
    (void)from; (void)to; (void)flags;
    return link(a, b);
}
int symlinkat(const char *a, int dirfd, const char *b) {
    (void)dirfd;
    return symlink(a, b);
}

int mkfifo(const char *path, mode_t mode) {
    (void)path;
    (void)mode;
    return none(ENOSYS);
}

int mkfifoat(int dirfd, const char *path, mode_t mode) {
    (void)dirfd;
    (void)path;
    (void)mode;
    return none(ENOSYS);
}

/* dlopen(NULL) is the program as a whole: dlsym with that handle, or with
 * RTLD_DEFAULT, looks in the program's module, then in the DLLs dlopen
 * loaded (most recent first), then in LIBC64 and LIBCXX64. (LLVM's JIT
 * finds the C library's functions that way.) */
#define DL_SELF ((void *)1)
#define DL_MAX 64
static HMODULE dl_loaded[DL_MAX];
static int dl_count;
static volatile int dl_lock;

static char dl_error[320];
static int dl_failed;

/* What dlerror says, once: what was not found, and why. */
static void *dl_fail(const char *what, const char *why) {
    snprintf(dl_error, sizeof dl_error, "%s: not found%s%s", what, why ? ": " : "", why ? why : "");
    dl_failed = 1;
    return 0;
}

void *dlopen(const char *name, int flags) {
    (void)flags;
    if (!name)
        return DL_SELF;
    char fail[260];
    HMODULE h;
    fail[0] = 0;
    if (DosLoadModule((PSZ)fail, sizeof fail, LOW(name), &h))
        return dl_fail(name, fail[0] && strcasecmp(fail, name) ? fail : 0);
    _rs2_spin_lock(&dl_lock);
    int known = 0;
    for (int i = 0; i < dl_count; i++)
        known |= dl_loaded[i] == h;
    if (!known && dl_count < DL_MAX)
        dl_loaded[dl_count++] = h;
    _rs2_spin_unlock(&dl_lock);
    return (void *)(unsigned long)h;
}

static void *dl_find(HMODULE h, const char *name) {
    PVOID p = 0;
    return h && !DosQueryProcAddr(h, 0, LOW(name), &p) ? p : 0;
}

void *dlsym(void *__restrict h, const char *__restrict name) {
    if (h && h != DL_SELF) {
        void *f = dl_find((HMODULE)(unsigned long)h, name);
        return f ? f : dl_fail(name, 0);
    }
    PTIB tib;
    PPIB pib;
    void *p = 0;
    if (!DosGetInfoBlocks(&tib, &pib))
        p = dl_find(pib->pib_hmte, name);
    _rs2_spin_lock(&dl_lock);
    for (int i = dl_count - 1; i >= 0 && !p; i--)
        p = dl_find(dl_loaded[i], name);
    _rs2_spin_unlock(&dl_lock);
    static const char *const libs[] = {"LIBC64", "LIBCXX64", "DOSCALLS"};
    for (int i = 0; i < 3 && !p; i++) {
        HMODULE m = 0;
        if (!DosQueryModuleHandle(libs[i], &m))
            p = dl_find(m, name);
    }
    return p ? p : dl_fail(name, 0);
}

int dlclose(void *h) {
    if (!h || h == DL_SELF)
        return 0;
    HMODULE m = (HMODULE)(unsigned long)h;
    _rs2_spin_lock(&dl_lock);
    for (int i = 0; i < dl_count; i++)
        if (dl_loaded[i] == m) {
            dl_loaded[i] = dl_loaded[--dl_count];
            break;
        }
    _rs2_spin_unlock(&dl_lock);
    return DosFreeModule(m) != 0;
}

char *dlerror(void) {
    if (!dl_failed)
        return 0;
    dl_failed = 0;
    return dl_error;
}

int statvfs(const char *__restrict path, struct statvfs *__restrict s) {
    ULONG drive = path[0] && path[1] == ':' ? (ULONG)((path[0] | 0x20) - 'a' + 1) : 0;
    FSALLOCATE a;
    APIRET rc = DosQueryFSInfo(drive, 1 /* FSIL_ALLOC */, &a, sizeof a);
    if (rc)
        return _rs2_oserr(rc);
    memset(s, 0, sizeof *s);
    s->f_bsize = s->f_frsize = (unsigned long)a.cbSector * a.cSectorUnit;
    s->f_blocks = a.cUnit;
    s->f_bfree = s->f_bavail = a.cUnitAvail;
    s->f_namemax = 255;
    return 0;
}

/* A full path: _fullpath does not need the file, realpath does. */
static char *full(const char *path, char *buf, size_t size) {
    char tmp[600], *out = tmp;
    if (strlen(path) > 259) {
        errno = ENAMETOOLONG;
        return 0;
    }
    int drive = path[0] && path[1] == ':';
    char d = drive ? (char)(path[0] & ~0x20) : 0;
    const char *rest = path + (drive ? 2 : 0);
    char cwd[300];
    if (!(rest[0] == '\\' || rest[0] == '/')) {
        extern char *_getdcwd(int, char *, size_t);
        if (!_getdcwd(drive ? d - 'A' + 1 : 0, cwd, sizeof cwd))
            return 0;
        out = stpcpy(tmp, cwd);
    } else {
        extern int _getdrive(void);
        *out++ = drive ? d : (char)('A' + _getdrive() - 1);
        *out++ = ':';
    }
    *out++ = '\\';
    strcpy(out, rest);
    /* Drop ".", "..", double and trailing separators. */
    char *w = tmp + 2, *r = tmp + 2;
    while (*r) {
        while (*r == '\\' || *r == '/')
            r++;
        size_t n = strcspn(r, "\\/");
        if (n == 2 && r[0] == '.' && r[1] == '.') {
            while (w > tmp + 2 && *--w != '\\')
                ;
        } else if (n && !(n == 1 && *r == '.')) {
            *w++ = '\\';
            memmove(w, r, n);
            w += n;
        }
        r += n;
    }
    if (w == tmp + 2)
        *w++ = '\\';
    *w = 0;
    size_t n = strlen(tmp) + 1;
    if (!buf)
        return strdup(tmp);
    if (n > size) {
        errno = ERANGE;
        return 0;
    }
    return memcpy(buf, tmp, n);
}
char *_fullpath(char *buf, const char *path, size_t size) { return full(path, buf, size); }
char *realpath(const char *__restrict path, char *__restrict buf) {
    if (access(path, F_OK))
        return 0;
    return full(path, buf, 261);
}

int utime(const char *p, const struct utimbuf *t) {
    if (!t)
        return utimes(p, 0);
    struct timeval tv[2] = {{t->actime, 0}, {t->modtime, 0}};
    return utimes(p, tv);
}

/* The C locale's items. */
char *nl_langinfo(nl_item i) {
    static const char *const s[] = {
        [CODESET] = "ANSI_X3.4-1968", [RADIXCHAR] = ".", [THOUSEP] = "", [CRNCYSTR] = "-",
        [D_T_FMT] = "%a %b %e %H:%M:%S %Y", [D_FMT] = "%m/%d/%y", [T_FMT] = "%H:%M:%S", [T_FMT_AMPM] = "%I:%M:%S %p",
        [AM_STR] = "AM", [PM_STR] = "PM", [YESEXPR] = "^[yY]", [NOEXPR] = "^[nN]",
        [DAY_1] = "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
        [ABDAY_1] = "Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat",
        [MON_1] = "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
        "November", "December",
        [ABMON_1] = "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    };
    return (char *)(i >= 0 && (size_t)i < sizeof s / sizeof *s && s[i] ? s[i] : "");
}
