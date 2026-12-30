/* mmap over DosAllocMem: memory above 4 GB (DosRead and DosWrite take it).
 * A file's contents are read in; a shared writable mapping is written back
 * when it is synchronised or unmapped. */
#include "libc.h"
#include <sys/mman.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* mmap's own calls (docs/API64.md), above 4 GB. */
extern APIRET Rs2VmMap(void **p, void *hint, size_t cb, ULONG prot, ULONG fixed) __asm__("RS2API.722");
extern APIRET Rs2VmUnmap(void *p, size_t cb) __asm__("RS2API.723");
extern APIRET Rs2VmProtect(void *p, size_t cb, ULONG prot) __asm__("RS2API.724");
#define HIGH(p) ((size_t)(p) >> 32)

static ULONG access_of(int prot) {
    return (prot & PROT_READ ? PAG_READ : 0) | (prot & PROT_WRITE ? PAG_WRITE : 0) | (prot & PROT_EXEC ? PAG_EXECUTE : 0);
}

/* The mappings, by address: munmap may free a part of one, or several. */
struct map {
    char *addr;
    size_t len;             /* whole pages */
    size_t size;            /* as asked for */
    int fd;                 /* to write back to, or -1 */
    off_t off;
};
static struct map *maps;
static size_t nmaps, room;
static volatile int lock;

/* The first mapping that ends after `addr` (with the lock). */
static size_t find(const char *addr) {
    size_t a = 0, b = nmaps;
    while (a < b) {
        size_t m = (a + b) / 2;
        if (maps[m].addr + maps[m].len <= addr)
            a = m + 1;
        else
            b = m;
    }
    return a;
}

static int add(struct map m) {
    _rs2_spin_lock(&lock);
    if (nmaps == room) {
        size_t n = room ? room * 2 : 64;
        struct map *t = realloc(maps, n * sizeof *t);
        if (!t) {
            _rs2_spin_unlock(&lock);
            return -1;
        }
        maps = t;
        room = n;
    }
    size_t i = find(m.addr);
    memmove(maps + i + 1, maps + i, (nmaps - i) * sizeof *maps);
    maps[i] = m;
    nmaps++;
    _rs2_spin_unlock(&lock);
    return 0;
}

/* MAP_FIXED: private memory in place of what is at `at`, above 4 GB. */
static void *map_fixed(char *at, size_t len, int prot, int flags, int fd, off_t off) {
    size_t cb = (len + 4095) & ~4095UL;
    if (!HIGH(at) || (size_t)at & 4095 || (flags & MAP_SHARED && prot & PROT_WRITE)) {
        errno = EINVAL;
        return MAP_FAILED;
    }
    _rs2_spin_lock(&lock);
    size_t i = find(at);
    int inside = i < nmaps && maps[i].addr <= at && at + cb <= maps[i].addr + maps[i].len;
    int apart = i == nmaps || at + cb <= maps[i].addr;
    _rs2_spin_unlock(&lock);
    if (!inside && !apart)
        munmap(at, cb);
    PVOID p = at;
    APIRET rc = Rs2VmMap(&p, at, cb, PAG_READ | PAG_WRITE, 1);
    if (rc) {
        _rs2_oserr(rc);
        return MAP_FAILED;
    }
    for (size_t n = 0; !(flags & MAP_ANONYMOUS) && n < len;) {
        ssize_t k = pread(fd, at + n, len - n, off + (off_t)n);
        if (k < 0)
            return MAP_FAILED;
        if (!k)
            break;
        n += (size_t)k;
    }
    if (!inside && add((struct map){at, cb, len, -1, 0})) {
        Rs2VmUnmap(at, cb);
        errno = ENOMEM;
        return MAP_FAILED;
    }
    Rs2VmProtect(at, cb, access_of(prot));
    return at;
}

void *mmap(void *hint, size_t len, int prot, int flags, int fd, off_t off) {
    if (!len || len > 0xfffff000UL) {
        errno = len ? ENOMEM : EINVAL;
        return MAP_FAILED;
    }
    if (flags & MAP_FIXED)
        return map_fixed(hint, len, prot, flags, fd, off);
    PVOID p = 0;
    ULONG cb = (ULONG)((len + 4095) & ~4095UL);
    ULONG fl = PAG_READ | PAG_WRITE | PAG_COMMIT | (prot & PROT_EXEC ? PAG_EXECUTE : 0);
    APIRET rc = DosAllocMem(&p, cb, fl | OBJ_ANY);
    if (rc)
        rc = DosAllocMem(&p, cb, fl);
    if (rc) {
        _rs2_oserr(rc);
        return MAP_FAILED;
    }
    int back = -1;
    if (!(flags & MAP_ANONYMOUS)) {
        char *d = p;
        size_t n = 0;
        while (n < len) {
            ssize_t k = pread(fd, d + n, len - n, off + (off_t)n);
            if (k < 0) {
                DosFreeMem(p);
                return MAP_FAILED;
            }
            if (!k)
                break;
            n += (size_t)k;
        }
        if (flags & MAP_SHARED && prot & PROT_WRITE)
            back = dup(fd);
        if (back < 0 && flags & MAP_SHARED && prot & PROT_WRITE) {
            DosFreeMem(p);
            return MAP_FAILED;
        }
    }
    if (add((struct map){p, cb, len, back, off})) {
        if (back >= 0)
            close(back);
        DosFreeMem(p);
        errno = ENOMEM;
        return MAP_FAILED;
    }
    return p;
}

/* The part [from, to) of a mapping, to its file. */
static int write_back(const struct map *m, size_t from, size_t to) {
    if (to > m->size)
        to = m->size;
    for (size_t n = from; m->fd >= 0 && n < to;) {
        size_t k = to - n > 1 << 20 ? 1 << 20 : to - n;
        if (pwrite(m->fd, m->addr + n, k, m->off + (off_t)n) != (ssize_t)k)
            return -1;
        n += k;
    }
    return 0;
}

int msync(void *addr, size_t len, int flags) {
    (void)flags;
    char *a = addr;
    struct map m = {0};
    _rs2_spin_lock(&lock);
    size_t i = find(a);
    if (i < nmaps && maps[i].addr <= a)
        m = maps[i];
    _rs2_spin_unlock(&lock);
    if (!m.addr)
        return 0;
    return write_back(&m, (size_t)(a - m.addr), (size_t)(a - m.addr) + len);
}

/* Is none of a mapping's memory committed any more? */
static int empty(const struct map *m) {
    for (size_t n = 0; n < m->len;) {
        ULONG cb = (ULONG)(m->len - n), fl = 0;
        if (DosQueryMem(m->addr + n, &cb, &fl) || !cb)
            return 0;
        if (fl & PAG_COMMIT)
            return 0;
        n += cb;
    }
    return 1;
}

int munmap(void *addr, size_t len) {
    char *a = addr, *end = a + ((len + 4095) & ~4095UL);
    int r = 0, any = 0;
    if ((size_t)a & 4095 || !len) {
        errno = EINVAL;
        return -1;
    }
    while (a < end) {
        _rs2_spin_lock(&lock);
        size_t i = find(a);
        if (i == nmaps || maps[i].addr >= end) {
            _rs2_spin_unlock(&lock);
            break;
        }
        any = 1;
        struct map m = maps[i];
        size_t from = a > m.addr ? (size_t)(a - m.addr) : 0;
        size_t to = end < m.addr + m.len ? (size_t)(end - m.addr) : m.len;
        int whole = !from && to == m.len, part = !whole;
        if (part) {
            /* Its address space goes when the last part does. */
            if (write_back(&m, from, to))
                r = -1;
            DosSetMem(m.addr + from, (ULONG)(to - from), PAG_DECOMMIT);
            whole = empty(&m);
        }
        if (whole) {
            nmaps--;
            memmove(maps + i, maps + i + 1, (nmaps - i) * sizeof *maps);
        }
        _rs2_spin_unlock(&lock);
        if (!part && write_back(&m, from, to))
            r = -1;
        if (whole) {
            if (m.fd >= 0)
                close(m.fd);
            APIRET rc = HIGH(m.addr) ? Rs2VmUnmap(m.addr, m.len) : DosFreeMem(m.addr);
            if (rc)
                r = _rs2_oserr(rc);
        }
        a = m.addr + to;
    }
    if (any)
        return r;
    /* (Memory of DosAllocMem.) */
    APIRET rc = DosFreeMem(addr);
    return rc ? _rs2_oserr(rc) : 0;
}

int mprotect(void *addr, size_t len, int prot) {
    /* (No access at all is not DosSetMem's.) */
    APIRET rc = HIGH(addr) || !prot ? Rs2VmProtect(addr, (len + 4095) & ~4095UL, access_of(prot))
                                    : DosSetMem(addr, (ULONG)len, access_of(prot) | PAG_READ);
    return rc ? _rs2_oserr(rc) : 0;
}
int madvise(void *a, size_t n, int v) { (void)a; (void)n; (void)v; return 0; }
int posix_madvise(void *a, size_t n, int v) { (void)a; (void)n; (void)v; return 0; }

int shm_open(const char *name, int flags, mode_t mode) {
    (void)name;
    (void)flags;
    (void)mode;
    errno = ENOSYS;
    return -1;
}

int shm_unlink(const char *name) {
    (void)name;
    errno = ENOSYS;
    return -1;
}
