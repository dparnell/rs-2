/* Internals of rs2's 64-bit C library (docs/LIBC64.md). */
#ifndef RS2_LIBC_INTERNAL_H
#define RS2_LIBC_INTERNAL_H

#include <os2.h>
#include <errno.h>
#include <stddef.h>
#include <stdint.h>
#include <time.h>

#define HIDDEN __attribute__((visibility("hidden")))

/* OS/2 error codes the library tells apart. */
#define ERROR_FILE_NOT_FOUND 2
#define ERROR_PATH_NOT_FOUND 3
#define ERROR_ACCESS_DENIED 5
#define ERROR_INVALID_HANDLE 6
#define ERROR_NOT_ENOUGH_MEMORY 8
#define ERROR_NO_MORE_FILES 18
#define ERROR_FILE_EXISTS 80
#define ERROR_OPEN_FAILED 110
#define ERROR_BROKEN_PIPE 109
#define ERROR_MORE_DATA 234

/* Each thread's own state, found through one dword of thread-local
 * memory (DosAllocThreadLocalMemory). */
#define _RS2_CACHE_BINS 63
#ifdef _RS2_STD
struct _rs2_thread {
    char *strtok_next;
    struct tm tm;
    char asctime[32];
    char tmpnam[32];
    char strerror[48];
};
int __rs2_wait(const volatile void *addr, unsigned long long expected, int size, long ms);
int __rs2_wake(const volatile void *addr, int n);
#else
struct _rs2_thread {
    int err;
    int sigdepth;
    char *strtok_next;
    struct tm tm;
    char asctime[32];
    char tmpnam[32];
    char strerror[48];
    /* The interrupted registers while a signal handler runs (signal.c). */
    unsigned long sigregs[20];
    /* pthread.c: the event __rs2_wait sleeps on, the pthread_t, keys,
     * thread_local destructors and variables. */
    HEV event;
    int waits;     /* how many are under way: more than one in a signal handler */
    void *pthread;
    void **specific;
    void *dtors;
    void **tls;
    size_t tls_count;
    /* malloc.c: a few free chunks of each small size. shared: the block is
     * not one thread's own, so it keeps none. */
    int shared;
    void *netdb;   /* net.c */
    void *cache[_RS2_CACHE_BINS];
    unsigned char cached[_RS2_CACHE_BINS];
    /* signal.c: the blocked signals (a mask), and whether a call that the
     * last signal ended is to be made again. */
    unsigned long sigmask;
    int restart;
};
#endif
#ifdef _RS2_STD
#define _rs2_restart(rc) 0
#else
/* A call ended with rc for a SIGCHLD whose handler has SA_RESTART. */
#define _rs2_restart(rc) ((rc) == 95 /* ERROR_INTERRUPT */ && _rs2_self()->restart)
#endif
HIDDEN void _rs2_cache_done(struct _rs2_thread *);
HIDDEN struct _rs2_thread *_rs2_self(void);
HIDDEN void _rs2_thread_done(void);
HIDDEN void _rs2_thread_dtors(void);
HIDDEN void _rs2_thread_exit(void);

/* Sets errno from an OS/2 error; returns -1. */
HIDDEN int _rs2_oserr(APIRET rc);
/* io.c: the path an *at function means, in buf if need be; 0: errno. */
HIDDEN const char *_rs2_at(int dirfd, const char *path, char *buf, size_t size);
HIDDEN int _rs2_errno_of(APIRET rc);

/* malloc may give memory above 4 GB, which most OS/2 calls do not take:
 * LOW is a string's copy on the stack if it is there, and _rs2_low_alloc
 * zeroed memory below 4 GB (free it with free). A path /C:/dir (as cargo
 * writes them: rs2libc's rooted_paths) is C:/dir. */
static inline const char *_rs2_unroot(const char *p) {
    return p[0] == '/' && p[1] && p[2] == ':' && ((p[1] | 0x20) >= 'a' && (p[1] | 0x20) <= 'z') ? p + 1 : p;
}
#define LOW(p) \
    ((PCSZ)((uintptr_t)(p) >> 32 ? __builtin_strcpy(__builtin_alloca(__builtin_strlen((const char *)(p)) + 1), _rs2_unroot((const char *)(p))) \
                                 : _rs2_unroot((const char *)(p))))
HIDDEN void *_rs2_low_alloc(size_t n);

/* A lock: spins, then yields. Recursive locks belong to one thread. */
typedef struct {
    volatile int locked;
    struct _rs2_thread *owner;
    int count;
} _rs2_lock_t;
HIDDEN void _rs2_lock(_rs2_lock_t *);
HIDDEN void _rs2_unlock(_rs2_lock_t *);
/* Starting a child with other standard handles changes this process's for a
 * moment: other threads' writes to them stay out of it (io.c). */
HIDDEN void _rs2_std_change(void);
HIDDEN void _rs2_std_changed(void);
HIDDEN void _rs2_spin_lock(volatile int *);
HIDDEN void _rs2_spin_unlock(volatile int *);

/* File descriptors (io.c). */
#define _RS2_FD_MAX 4096
#define _RS2_FD_TEXT 1
#define _RS2_FD_APPEND 2
#define _RS2_FD_EOF 4
#define _RS2_FD_PEEK 8
#define _RS2_FD_NOINHERIT 16
#define _RS2_FD_NONBLOCK 32
HIDDEN extern unsigned char _rs2_fdflags[_RS2_FD_MAX];
HIDDEN int _rs2_fdflag(int fd);
/* tty.c: the descriptor to read the console's keys from; TIOCGWINSZ. */
HIDDEN int _rs2_tty_fd(int fd);
struct winsize;
HIDDEN void _rs2_tty_size(struct winsize *);
HIDDEN long _rs2_rawread(int fd, void *buf, size_t n);
HIDDEN long _rs2_rawwrite(int fd, const void *buf, size_t n);

/* Socket descriptors (net.c). */
#define _RS2_SOCK_BASE 0x8000
#define _rs2_is_sock(fd) ((unsigned)(fd) - _RS2_SOCK_BASE < 4096)
HIDDEN extern unsigned char _rs2_nonblock[4096 / 8];
HIDDEN int _rs2_sock_close(int fd);
HIDDEN int _rs2_sock_dup(int fd);
HIDDEN int _rs2_sock_fcntl(int fd, int cmd, int arg);
HIDDEN int _rs2_sock_ioctl(int fd, unsigned long req, void *arg);
HIDDEN int _rs2_sock_valid(int fd);

/* A module's code and unwind tables (frames.c); link64.ld's symbols. */
struct _rs2_frames {
    const char *text, *text_end, *hdr, *hdr_end, *eh, *eh_end;
    struct _rs2_frames *next;
};
HIDDEN extern const char __text_start[], __text_end[], __eh_frame_hdr_start[], __eh_frame_hdr_end[], __eh_frame_start[],
    __eh_frame_end[];
#define RS2_FRAMES {__text_start, __text_end, __eh_frame_hdr_start, __eh_frame_hdr_end, __eh_frame_start, __eh_frame_end, 0}
void __rs2_add_frames(struct _rs2_frames *);
void __rs2_remove_frames(struct _rs2_frames *);
int __rs2_find_frames(const void *pc, struct _rs2_frames *out);

/* Start-up (start.c, crt1.c). */
struct _rs2_startup {
    ULONG hmod;
    PCSZ env, cmdline;
    int (*main)(int, char **, char **);
    void (**init_start)(void), (**init_end)(void);
    void (**fini_start)(void), (**fini_end)(void);
};
__attribute__((noreturn)) void __rs2_start(const struct _rs2_startup *);
HIDDEN extern ULONG _rs2_start_ms;
HIDDEN extern char **_rs2_argv;
HIDDEN extern int _rs2_environ_owned;
extern char **environ;
HIDDEN void _rs2_stdio_exit(void);
HIDDEN char *_rs2_env_block(void);
HIDDEN void _rs2_signal_init(void);

/* Formatting (printf.c, scanf.c). */
typedef void (*_rs2_out_fn)(void *ctx, const char *s, size_t n);
HIDDEN int _rs2_vformat(_rs2_out_fn out, void *ctx, const char *fmt, __builtin_va_list ap);
typedef struct {
    int (*get)(void *ctx);
    void (*unget)(int c, void *ctx);
    void *ctx;
} _rs2_in_t;
HIDDEN int _rs2_vscan(_rs2_in_t *in, const char *fmt, __builtin_va_list ap);

/* In 80-bit precision (math.c; complex.c uses them too). */
HIDDEN long double _rs2_exp2l(long double);
HIDDEN long double _rs2_sinl(long double);
HIDDEN long double _rs2_cosl(long double);

/* Time (time.c): seconds between local time and UTC (UTC = local + off). */
HIDDEN long _rs2_tz_offset(time_t utc, int *isdst);
HIDDEN long long _rs2_days_from_civil(long long y, unsigned m, unsigned d);

/* Programs: the argument string "prog\0args\0\0" for DosExecPgm (process.c). */
HIDDEN char *_rs2_build_args(const char *prog, char *const argv[]);

#endif
