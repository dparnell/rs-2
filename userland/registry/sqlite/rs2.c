/* SQLite on rs2 (REGISTRY.DLL): the C library functions SQLite calls that
 * the Rust side does not provide, and the VFS ("rs2"): files through the
 * OS/2 file calls, locks through DosSetFileLocks.
 *
 * OS/2's byte-range locks behave as Windows' LockFileEx ones do (a lock
 * belongs to one open of a file and its process; a new lock conflicts
 * with every overlapping lock, the caller's own included, unless both are
 * shared; reads and writes are checked against them), so the locking is
 * SQLite's os_win.c scheme: the pending byte, the reserved byte and the
 * shared range at 1 GB, past any data the registry will hold.
 *
 * Names: the boot volume may be FAT without long names, so a journal
 * ("X.DB-journal") is X.JNL. Temporary files are not used
 * (SQLITE_TEMP_STORE=3 keeps them in memory). */

#include <stddef.h>
#include <string.h>
#include "sqlite3.h"

/* ---- The C library ---- */

int strcmp(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return (unsigned char)*a - (unsigned char)*b;
}

int strncmp(const char *a, const char *b, size_t n) {
    for (; n; n--, a++, b++) {
        if (*a != *b) return (unsigned char)*a - (unsigned char)*b;
        if (!*a) return 0;
    }
    return 0;
}

char *strchr(const char *s, int c) {
    for (;; s++) {
        if (*s == (char)c) return (char *)s;
        if (!*s) return 0;
    }
}

char *strrchr(const char *s, int c) {
    const char *r = 0;
    for (;; s++) {
        if (*s == (char)c) r = s;
        if (!*s) return (char *)r;
    }
}

size_t strcspn(const char *s, const char *reject) {
    size_t n = 0;
    for (; s[n]; n++)
        if (strchr(reject, s[n])) break;
    return n;
}

size_t strspn(const char *s, const char *accept) {
    size_t n = 0;
    for (; s[n]; n++)
        if (!strchr(accept, s[n])) break;
    return n;
}

/* ---- OS/2 ---- */

typedef unsigned long ULONG;
typedef struct { long off, len; } FILELOCK;

ULONG DosOpen(const char *name, ULONG *hf, ULONG *action, ULONG size, ULONG attr, ULONG oflag, ULONG omode, void *eas) __asm__("DOSCALLS.273");
ULONG DosClose(ULONG hf) __asm__("DOSCALLS.257");
ULONG DosRead(ULONG hf, void *buf, ULONG cb, ULONG *actual) __asm__("DOSCALLS.281");
ULONG DosWrite(ULONG hf, const void *buf, ULONG cb, ULONG *actual) __asm__("DOSCALLS.282");
ULONG DosSetFilePtr(ULONG hf, long off, ULONG method, ULONG *pos) __asm__("DOSCALLS.256");
ULONG DosSetFileSize(ULONG hf, ULONG size) __asm__("DOSCALLS.272");
ULONG DosResetBuffer(ULONG hf) __asm__("DOSCALLS.254");
ULONG DosDelete(const char *name) __asm__("DOSCALLS.259");
ULONG DosQueryPathInfo(const char *name, ULONG level, void *buf, ULONG cb) __asm__("DOSCALLS.223");
ULONG DosSetFileLocks(ULONG hf, FILELOCK *unlock, FILELOCK *lock, ULONG timeout, ULONG flags) __asm__("DOSCALLS.428");
ULONG DosSleep(ULONG ms) __asm__("DOSCALLS.229");
ULONG DosQuerySysInfo(ULONG first, ULONG last, void *buf, ULONG cb) __asm__("DOSCALLS.348");
ULONG DosGetDateTime(void *dt) __asm__("DOSCALLS.230");

#define ERROR_FILE_NOT_FOUND 2
#define ERROR_PATH_NOT_FOUND 3
#define ERROR_ACCESS_DENIED 5
#define ERROR_SHARING_VIOLATION 32
#define ERROR_DISK_FULL 112

/* ---- Names ---- */

#define MAXNAME 260

/* The file name rs2 uses for the one SQLite gives. */
static int os2_name(const char *z, char *out) {
    size_t n = strlen(z);
    static const char suffix[] = "-journal";
    size_t sl = sizeof(suffix) - 1;
    if (n + 1 > MAXNAME) return 0;
    memcpy(out, z, n + 1);
    if (n > sl && strcmp(z + n - sl, suffix) == 0) {
        char *dot, *slash;
        n -= sl;
        out[n] = 0;
        dot = strrchr(out, '.');
        slash = strrchr(out, '\\');
        if (dot && (!slash || dot > slash)) n = dot - out;
        memcpy(out + n, ".JNL", 5);
    }
    return 1;
}

/* ---- Files ---- */

/* Lock bytes (os_win.c's, at SQLite's PENDING_BYTE). */
#define PENDING_BYTE 0x40000000
#define RESERVED_BYTE (PENDING_BYTE + 1)
#define SHARED_FIRST (PENDING_BYTE + 2)
#define SHARED_SIZE 510

typedef struct {
    sqlite3_file base;
    ULONG hf;
    int lock;        /* SQLITE_LOCK_* held */
    int del;         /* delete on close */
    char name[MAXNAME];
} Rs2File;

static int lock_range(Rs2File *f, long off, long len, int shared) {
    FILELOCK l = { off, len };
    return DosSetFileLocks(f->hf, 0, &l, 0, shared ? 1 : 0) == 0;
}

static int unlock_range(Rs2File *f, long off, long len) {
    FILELOCK l = { off, len };
    return DosSetFileLocks(f->hf, &l, 0, 0, 0) == 0;
}

static int x_close(sqlite3_file *p) {
    Rs2File *f = (Rs2File *)p;
    DosClose(f->hf);
    if (f->del) DosDelete(f->name);
    return SQLITE_OK;
}

static int seek(Rs2File *f, sqlite3_int64 off) {
    ULONG pos;
    return off >= 0 && off < 0x80000000LL && DosSetFilePtr(f->hf, (long)off, 0, &pos) == 0;
}

static int x_read(sqlite3_file *p, void *buf, int n, sqlite3_int64 off) {
    Rs2File *f = (Rs2File *)p;
    ULONG got = 0;
    if (!seek(f, off) || DosRead(f->hf, buf, (ULONG)n, &got) != 0) return SQLITE_IOERR_READ;
    if (got < (ULONG)n) {
        memset((char *)buf + got, 0, n - got);
        return SQLITE_IOERR_SHORT_READ;
    }
    return SQLITE_OK;
}

static int x_write(sqlite3_file *p, const void *buf, int n, sqlite3_int64 off) {
    Rs2File *f = (Rs2File *)p;
    ULONG put = 0, r;
    if (!seek(f, off)) return SQLITE_IOERR_WRITE;
    r = DosWrite(f->hf, buf, (ULONG)n, &put);
    if (r == ERROR_DISK_FULL || (r == 0 && put < (ULONG)n)) return SQLITE_FULL;
    return r ? SQLITE_IOERR_WRITE : SQLITE_OK;
}

static int x_truncate(sqlite3_file *p, sqlite3_int64 size) {
    Rs2File *f = (Rs2File *)p;
    return DosSetFileSize(f->hf, (ULONG)size) ? SQLITE_IOERR_TRUNCATE : SQLITE_OK;
}

static int x_sync(sqlite3_file *p, int flags) {
    Rs2File *f = (Rs2File *)p;
    (void)flags;
    return DosResetBuffer(f->hf) ? SQLITE_IOERR_FSYNC : SQLITE_OK;
}

static int x_file_size(sqlite3_file *p, sqlite3_int64 *size) {
    Rs2File *f = (Rs2File *)p;
    ULONG end;
    if (DosSetFilePtr(f->hf, 0, 2, &end)) return SQLITE_IOERR_FSTAT;
    *size = end;
    return SQLITE_OK;
}

/* A read lock: the shared range, shared (os_win.c's winGetReadLock on NT). */
static int get_read_lock(Rs2File *f) { return lock_range(f, SHARED_FIRST, SHARED_SIZE, 1); }
static int unlock_read_lock(Rs2File *f) { return unlock_range(f, SHARED_FIRST, SHARED_SIZE); }

/* os_win.c's winLock. */
static int x_lock(sqlite3_file *p, int want) {
    Rs2File *f = (Rs2File *)p;
    int got = f->lock, pending = 0, ok = 1;
    if (f->lock >= want) return SQLITE_OK;
    /* The pending lock first, when a shared lock is wanted from none or an
       exclusive one is: it keeps new readers out meanwhile. */
    if ((want == SQLITE_LOCK_SHARED && f->lock == SQLITE_LOCK_NONE) ||
        (want == SQLITE_LOCK_EXCLUSIVE && f->lock == SQLITE_LOCK_RESERVED)) {
        int tries = 3;
        while (tries-- > 0 && !(ok = lock_range(f, PENDING_BYTE, 1, 0)))
            if (tries) DosSleep(1);
        pending = ok;
    }
    if (want == SQLITE_LOCK_SHARED && ok) {
        ok = get_read_lock(f);
        if (ok) got = SQLITE_LOCK_SHARED;
    }
    if (want == SQLITE_LOCK_RESERVED && ok) {
        ok = lock_range(f, RESERVED_BYTE, 1, 0);
        if (ok) got = SQLITE_LOCK_RESERVED;
    }
    if (want == SQLITE_LOCK_EXCLUSIVE && ok) {
        got = SQLITE_LOCK_PENDING;
        pending = 0;
        unlock_read_lock(f);
        ok = lock_range(f, SHARED_FIRST, SHARED_SIZE, 0);
        if (ok) got = SQLITE_LOCK_EXCLUSIVE;
        else get_read_lock(f);
    }
    /* The pending lock goes once the shared one is had. */
    if (pending && want == SQLITE_LOCK_SHARED) unlock_range(f, PENDING_BYTE, 1);
    f->lock = got;
    return ok ? SQLITE_OK : SQLITE_BUSY;
}

/* os_win.c's winUnlock. */
static int x_unlock(sqlite3_file *p, int want) {
    Rs2File *f = (Rs2File *)p;
    int had = f->lock, rc = SQLITE_OK;
    if (had >= SQLITE_LOCK_EXCLUSIVE) {
        unlock_range(f, SHARED_FIRST, SHARED_SIZE);
        if (want == SQLITE_LOCK_SHARED && !get_read_lock(f)) rc = SQLITE_IOERR_UNLOCK;
    }
    if (had >= SQLITE_LOCK_RESERVED) unlock_range(f, RESERVED_BYTE, 1);
    if (want <= SQLITE_LOCK_NONE && had >= SQLITE_LOCK_SHARED && had < SQLITE_LOCK_EXCLUSIVE) unlock_read_lock(f);
    if (had >= SQLITE_LOCK_PENDING) unlock_range(f, PENDING_BYTE, 1);
    f->lock = want;
    return rc;
}

static int x_check_reserved(sqlite3_file *p, int *out) {
    Rs2File *f = (Rs2File *)p;
    if (f->lock >= SQLITE_LOCK_RESERVED) {
        *out = 1;
    } else if (lock_range(f, RESERVED_BYTE, 1, 0)) {
        unlock_range(f, RESERVED_BYTE, 1);
        *out = 0;
    } else {
        *out = 1;
    }
    return SQLITE_OK;
}

static int x_file_control(sqlite3_file *p, int op, void *arg) {
    (void)p, (void)op, (void)arg;
    return SQLITE_NOTFOUND;
}

static int x_sector_size(sqlite3_file *p) { (void)p; return 512; }
static int x_device_characteristics(sqlite3_file *p) { (void)p; return 0; }

static const sqlite3_io_methods io = {
    1, x_close, x_read, x_write, x_truncate, x_sync, x_file_size, x_lock, x_unlock,
    x_check_reserved, x_file_control, x_sector_size, x_device_characteristics,
};

/* ---- The VFS ---- */

static int x_open(sqlite3_vfs *vfs, sqlite3_filename zName, sqlite3_file *p, int flags, int *out_flags) {
    Rs2File *f = (Rs2File *)p;
    ULONG action, r, oflag, omode;
    int rw = (flags & SQLITE_OPEN_READWRITE) != 0;
    (void)vfs;
    p->pMethods = 0;
    if (!zName || !os2_name(zName, f->name)) return SQLITE_CANTOPEN;
    /* OPEN_ACTION_CREATE_IF_NEW | OPEN_ACTION_OPEN_IF_EXISTS, or fail if
       new; deny none, no inheritance, errors returned (no pop-up). */
    oflag = (flags & SQLITE_OPEN_CREATE) ? 0x11 : 0x01;
    omode = 0x40 | 0x80 | 0x2000 | (rw ? 2 : 0);
    r = DosOpen(f->name, &f->hf, &action, 0, 0, oflag, omode, 0);
    if (r == ERROR_ACCESS_DENIED && rw && !(flags & SQLITE_OPEN_CREATE)) {
        rw = 0;
        r = DosOpen(f->name, &f->hf, &action, 0, 0, oflag, omode & ~2UL, 0);
    }
    if (r) return SQLITE_CANTOPEN;
    f->lock = SQLITE_LOCK_NONE;
    f->del = (flags & SQLITE_OPEN_DELETEONCLOSE) != 0;
    if (out_flags) *out_flags = rw ? (flags & ~SQLITE_OPEN_READONLY) : ((flags & ~SQLITE_OPEN_READWRITE) | SQLITE_OPEN_READONLY);
    p->pMethods = &io;
    return SQLITE_OK;
}

/* A journal SQLite asks about before every transaction: kept open once
   found (journal_mode=TRUNCATE leaves it there, empty), so the question
   is its size, not a search of its directory. */
static char jnl_name[MAXNAME];
static ULONG jnl_hf;

static int x_delete(sqlite3_vfs *vfs, const char *z, int sync) {
    char name[MAXNAME];
    ULONG r, hf, action;
    (void)vfs, (void)sync;
    if (!os2_name(z, name)) return SQLITE_IOERR_DELETE;
    if (jnl_hf && strcmp(jnl_name, name) == 0) {
        DosClose(jnl_hf);
        jnl_hf = 0;
    }
    r = DosDelete(name);
    if (r == ERROR_FILE_NOT_FOUND || r == ERROR_PATH_NOT_FOUND) return SQLITE_IOERR_DELETE_NOENT;
    /* Other processes have the journal open (as this one had, x_access):
       empty it is as good as gone. */
    if (r && DosOpen(name, &hf, &action, 0, 0, 0x01, 0x40 | 0x80 | 0x2000 | 2, 0) == 0) {
        r = DosSetFileSize(hf, 0);
        DosClose(hf);
    }
    return r ? SQLITE_IOERR_DELETE : SQLITE_OK;
}

static int x_access(sqlite3_vfs *vfs, const char *z, int what, int *out) {
    char name[MAXNAME];
    /* FILESTATUS3: the size at 12. */
    unsigned char fs[24];
    size_t n;
    (void)vfs, (void)what;
    *out = 0;
    if (!os2_name(z, name)) return SQLITE_OK;
    n = strlen(name);
    if (what == SQLITE_ACCESS_EXISTS && n > 4 && strcmp(name + n - 4, ".JNL") == 0) {
        ULONG end, action;
        if (!jnl_hf || strcmp(jnl_name, name) != 0) {
            ULONG hf;
            /* Open if it exists, read only, deny none, no inheritance,
               errors returned. */
            if (DosOpen(name, &hf, &action, 0, 0, 0x01, 0x40 | 0x80 | 0x2000, 0)) return SQLITE_OK;
            if (jnl_hf) DosClose(jnl_hf);
            jnl_hf = hf;
            memcpy(jnl_name, name, n + 1);
        }
        if (DosSetFilePtr(jnl_hf, 0, 2, &end) == 0) {
            *out = end != 0;
            return SQLITE_OK;
        }
        DosClose(jnl_hf);
        jnl_hf = 0;
    }
    if (DosQueryPathInfo(name, 1, fs, sizeof fs) == 0)
        /* A file of no bytes counts as none (as os_unix.c's). */
        *out = what != SQLITE_ACCESS_EXISTS || (fs[12] | fs[13] | fs[14] | fs[15]) != 0;
    return SQLITE_OK;
}

static int x_full_pathname(sqlite3_vfs *vfs, const char *z, int n, char *out) {
    size_t len = strlen(z);
    (void)vfs;
    if ((int)len + 1 > n) return SQLITE_CANTOPEN;
    memcpy(out, z, len + 1);
    return SQLITE_OK;
}

static int x_randomness(sqlite3_vfs *vfs, int n, char *out) {
    ULONG ms = 0;
    int i;
    (void)vfs;
    DosQuerySysInfo(14, 14, &ms, 4);
    for (i = 0; i < n; i++) {
        ms = ms * 1103515245u + 12345u;
        out[i] = (char)(ms >> 16);
    }
    return n;
}

static int x_sleep(sqlite3_vfs *vfs, int us) {
    (void)vfs;
    DosSleep((ULONG)((us + 999) / 1000));
    return us;
}

/* The time as a Julian day number in milliseconds, from the local date
   and time (rs2 keeps no time zone apart). */
static int x_current_time_int64(sqlite3_vfs *vfs, sqlite3_int64 *out) {
    /* DATETIME: hours, minutes, seconds, hundredths, day, month, year
       (USHORT), time zone (SHORT), weekday. */
    unsigned char dt[12];
    int y, m, d;
    sqlite3_int64 days;
    (void)vfs;
    DosGetDateTime(dt);
    y = dt[6] | dt[7] << 8, m = dt[5], d = dt[4];
    /* Days since 2000-03-01 style civil-from-date, then to the Julian day. */
    y -= m <= 2;
    {
        int era = (y >= 0 ? y : y - 399) / 400;
        int yoe = y - era * 400;
        int doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
        int doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        days = (sqlite3_int64)era * 146097 + doe - 719468; /* since 1970-01-01 */
    }
    *out = (days + 2440588) * 86400000LL - 43200000LL + dt[0] * 3600000LL + dt[1] * 60000LL + dt[2] * 1000LL + dt[3] * 10LL;
    return SQLITE_OK;
}

static int x_current_time(sqlite3_vfs *vfs, double *out) {
    sqlite3_int64 t;
    x_current_time_int64(vfs, &t);
    *out = t / 86400000.0;
    return SQLITE_OK;
}

static int x_get_last_error(sqlite3_vfs *vfs, int n, char *buf) {
    (void)vfs, (void)n, (void)buf;
    return 0;
}

static sqlite3_vfs vfs = {
    2, sizeof(Rs2File), MAXNAME, 0, "rs2", 0,
    x_open, x_delete, x_access, x_full_pathname,
    0, 0, 0, 0,
    x_randomness, x_sleep, x_current_time, x_get_last_error,
    x_current_time_int64,
};

int sqlite3_os_init(void) { return sqlite3_vfs_register(&vfs, 1); }
int sqlite3_os_end(void) { return SQLITE_OK; }
