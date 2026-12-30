/* Handle-level I/O. A file descriptor is the OS/2 file handle; handles
 * opened in text mode turn CR LF into LF when read (Ctrl+Z ends the
 * file) and LF into CR LF when written. */
#include "libc.h"
#include <fcntl.h>
#include <io.h>
#include <direct.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
#include <dirent.h>
#include <sys/stat.h>
#include <sys/socket.h>

extern APIRET Rs2PipeNowait(ULONG hf, ULONG on) __asm__("RS2API.721");

/* stdin, stdout and stderr start in text mode. */
unsigned char _rs2_fdflags[_RS2_FD_MAX] = {_RS2_FD_TEXT, _RS2_FD_TEXT, _RS2_FD_TEXT};
static unsigned char peek[_RS2_FD_MAX];

/* A file's identity (st_ino): its full path, without case. OS/2 does not
 * say which file a handle has: open remembers. */
static ino_t fdino[_RS2_FD_MAX];
static unsigned char fddev[_RS2_FD_MAX];

static int path_drive(const char *path) {
    return path[0] && path[1] == ':' ? (path[0] | 0x20) - 'a' : _getdrive() - 1;
}

extern char *_fullpath(char *, const char *, size_t);

static ino_t path_hash(ino_t h, const char *p) {
    for (; *p; p++)
        h = (h ^ (unsigned char)(*p >= 'a' && *p <= 'z' ? *p - 32 : *p)) * 0x100000001b3UL;
    return h;
}

static ino_t path_ino(const char *path) {
    char full[300];
    if (!_fullpath(full, path, sizeof full))
        return 0;
    return path_hash(0xcbf29ce484222325UL, full);
}

int _rs2_fdflag(int fd) {
    return fd >= 0 && fd < _RS2_FD_MAX ? _rs2_fdflags[fd] : 0;
}

static void setflags(int fd, int f) {
    if (fd >= 0 && fd < _RS2_FD_MAX)
        _rs2_fdflags[fd] = (unsigned char)f;
}

long _rs2_rawread(int fd, void *buf, size_t n) {
    ULONG got = 0;
    if (n > 0x7fffffff)
        n = 0x7fffffff;
    APIRET rc;
    do
        rc = DosRead((HFILE)fd, buf, (ULONG)n, &got);
    while (_rs2_restart(rc));
    if (rc == ERROR_BROKEN_PIPE || rc == ERROR_MORE_DATA)
        return got;
    if (rc)
        return _rs2_oserr(rc);
    return got;
}

static int std_writers, std_changes;
static struct _rs2_thread *volatile std_changer;
static _rs2_lock_t std_lock;

void _rs2_std_change(void) {
    _rs2_lock(&std_lock);
    std_changer = _rs2_self();
    __atomic_store_n(&std_changes, 1, __ATOMIC_SEQ_CST);
    /* A write that waits (for a pipe's reader, say) is not waited for. */
    for (int i = 0; i < 20 && __atomic_load_n(&std_writers, __ATOMIC_SEQ_CST); i++)
        DosSleep(1);
}

void _rs2_std_changed(void) {
    __atomic_store_n(&std_changes, 0, __ATOMIC_SEQ_CST);
    std_changer = 0;
    _rs2_unlock(&std_lock);
}

static long raw_write(int fd, const void *buf, size_t n);
long _rs2_rawwrite(int fd, const void *buf, size_t n) {
    if ((unsigned)fd > 2)
        return raw_write(fd, buf, n);
    for (;;) {
        __atomic_add_fetch(&std_writers, 1, __ATOMIC_SEQ_CST);
        if (!__atomic_load_n(&std_changes, __ATOMIC_SEQ_CST) || std_changer == _rs2_self())
            break;
        __atomic_sub_fetch(&std_writers, 1, __ATOMIC_SEQ_CST);
        DosSleep(1);
    }
    long r = raw_write(fd, buf, n);
    __atomic_sub_fetch(&std_writers, 1, __ATOMIC_SEQ_CST);
    return r;
}

static long raw_write(int fd, const void *buf, size_t n) {
    if (_rs2_fdflag(fd) & _RS2_FD_APPEND) {
        LONGLONG pos;
        DosSetFilePtrL((HFILE)fd, 0, FILE_END, &pos);
    }
    size_t done = 0;
    while (done < n) {
        ULONG chunk = n - done > 0x40000000 ? 0x40000000 : (ULONG)(n - done), put = 0;
        APIRET rc = DosWrite((HFILE)fd, (const char *)buf + done, chunk, &put);
        if (_rs2_restart(rc)) {
            done += put;
            continue;
        }
        if (rc) {
            if (done)
                return done;
            return _rs2_oserr(rc);
        }
        done += put;
        if (put < chunk) {
            if (!done) {
                errno = ENOSPC;
                return -1;
            }
            break;
        }
    }
    return done;
}

static int is_dirfd(int fd);

ssize_t read(int fd, void *buf, size_t n) {
    if (_rs2_is_sock(fd))
        return recv(fd, buf, n, 0);
    if (is_dirfd(fd)) {
        errno = EISDIR;
        return -1;
    }
    int keys = _rs2_tty_fd(fd);
    if (keys != fd)
        return _rs2_rawread(keys, buf, n);
    int fl = _rs2_fdflag(fd);
    if (!(fl & _RS2_FD_TEXT))
        return _rs2_rawread(fd, buf, n);
    if ((fl & _RS2_FD_EOF) || n == 0)
        return 0;
    unsigned char *b = buf;
    for (;;) {
        size_t got = 0;
        if (fl & _RS2_FD_PEEK) {
            b[0] = peek[fd];
            got = 1;
            fl &= ~_RS2_FD_PEEK;
            setflags(fd, fl);
        }
        if (got < n) {
            long r = _rs2_rawread(fd, b + got, n - got);
            if (r < 0)
                return got ? (ssize_t)got : -1;
            got += r;
        }
        if (got == 0)
            return 0;
        size_t out = 0;
        for (size_t i = 0; i < got; i++) {
            unsigned char c = b[i];
            if (c == 0x1a) {
                setflags(fd, _rs2_fdflag(fd) | _RS2_FD_EOF);
                break;
            }
            if (c == '\r') {
                if (i + 1 < got) {
                    if (b[i + 1] == '\n')
                        continue;
                } else {
                    unsigned char nx;
                    if (_rs2_rawread(fd, &nx, 1) == 1) {
                        if (nx == '\n') {
                            b[out++] = '\n';
                            break;
                        }
                        peek[fd] = nx;
                        setflags(fd, _rs2_fdflag(fd) | _RS2_FD_PEEK);
                    }
                }
            }
            b[out++] = c;
        }
        if (out || (_rs2_fdflag(fd) & _RS2_FD_EOF))
            return out;
        fl = _rs2_fdflag(fd);
    }
}

ssize_t write(int fd, const void *buf, size_t n) {
    if (_rs2_is_sock(fd))
        return send(fd, buf, n, 0);
    if (!(_rs2_fdflag(fd) & _RS2_FD_TEXT))
        return _rs2_rawwrite(fd, buf, n);
    const char *s = buf;
    char tmp[1024];
    size_t i = 0;
    while (i < n) {
        size_t t = 0, start = i;
        while (i < n && t < sizeof tmp - 1) {
            if (s[i] == '\n')
                tmp[t++] = '\r';
            tmp[t++] = s[i++];
        }
        long r = _rs2_rawwrite(fd, tmp, t);
        if (r < 0)
            return start ? (ssize_t)start : -1;
        if ((size_t)r < t)
            return start + r;
    }
    return n;
}

/* Directories. */
struct _rs2_dir {
    HDIR h;
    int first, done, held, fd;
    ino_t ino;              /* the hash of the path up to the names */
    char pattern[PATH_MAX + 4];
    FILEFINDBUF3 buf;
    struct dirent ent;
};

/* getdents's entries. */
struct dirent64_ {
    unsigned long d_ino;
    long d_off;
    unsigned short d_reclen;
    unsigned char d_type;
    char d_name[];
};

/* Descriptors of directories: OS/2 has none, so it is a handle of NUL and
 * the directory's path, for openat, fstat, fdopendir, getdents and such. */
static struct {
    char *path;
    DIR *dir;       /* where getdents is */
} dirs[_RS2_FD_MAX];

static int is_dirfd(int fd) { return fd >= 0 && fd < _RS2_FD_MAX && dirs[fd].path; }

static int open_dir(const char *path, int flags) {
    char full[PATH_MAX + 4];
    HFILE h = 0;
    ULONG act;
    if (!_fullpath(full, path, sizeof full)) {
        errno = ENOENT;
        return -1;
    }
    size_t n = strlen(full);
    while (n > 3 && (full[n - 1] == '\\' || full[n - 1] == '/'))
        full[--n] = 0;
    APIRET rc = DosOpenL(LOW("NUL"), &h, &act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS,
                         OPEN_SHARE_DENYNONE | (flags & O_NOINHERIT ? OPEN_FLAGS_NOINHERIT : 0), 0);
    if (rc)
        return _rs2_oserr(rc);
    char *p = h < _RS2_FD_MAX ? strdup(full) : 0;
    if (!p) {
        DosClose(h);
        errno = EMFILE;
        return -1;
    }
    setflags((int)h, 0);
    dirs[h].path = p;
    dirs[h].dir = 0;
    return (int)h;
}

static void drop_dir(int fd) {
    if (!is_dirfd(fd))
        return;
    if (dirs[fd].dir)
        closedir(dirs[fd].dir);
    free(dirs[fd].path);
    dirs[fd].path = 0;
    dirs[fd].dir = 0;
}

/* The path that an *at function means: `path` itself if it is absolute or
 * dirfd is AT_FDCWD, else in the directory (built in buf). */
const char *_rs2_at(int dirfd, const char *path, char *buf, size_t size) {
    if (!path) {
        errno = EFAULT;
        return 0;
    }
    if (dirfd == AT_FDCWD || path[0] == '/' || path[0] == '\\' || (path[0] && path[1] == ':'))
        return path;
    if (!is_dirfd(dirfd)) {
        ULONG t;
        errno = dirfd < 0 || DosQueryFHState((HFILE)dirfd, &t) ? EBADF : ENOTDIR;
        return 0;
    }
    if (!*path) {
        errno = ENOENT;
        return 0;
    }
    if (path[0] == '.' && !path[1])
        path = "";
    const char *d = dirs[dirfd].path;
    size_t n = strlen(d), m = strlen(path);
    if (n + m + 2 > size) {
        errno = ENAMETOOLONG;
        return 0;
    }
    memcpy(buf, d, n);
    if (m && buf[n - 1] != '\\')
        buf[n++] = '\\';
    memcpy(buf + n, path, m + 1);
    return buf;
}

int fchdir(int fd) {
    char b[PATH_MAX + 4];
    const char *p = _rs2_at(fd, ".", b, sizeof b);
    return p ? chdir(p) : -1;
}

DIR *fdopendir(int fd) {
    char b[PATH_MAX + 4];
    const char *p = _rs2_at(fd, ".", b, sizeof b);
    DIR *d = p ? opendir(p) : 0;
    if (d)
        d->fd = fd;
    return d;
}

int dirfd(DIR *d) {
    if (d->fd < 0) {
        char b[PATH_MAX + 4];
        size_t n = strlen(d->pattern);
        memcpy(b, d->pattern, n);
        b[n - 1] = 0;       /* (the *) */
        d->fd = open_dir(b, O_NOINHERIT);
    }
    return d->fd;
}

/* Entries of a directory, as many as fit; 0 at the end. lseek(fd, 0,
 * SEEK_SET) starts anew. */
ssize_t getdents(int fd, void *buf, size_t size) {
    if (!is_dirfd(fd)) {
        errno = ENOTDIR;
        return -1;
    }
    if (!dirs[fd].dir && !(dirs[fd].dir = opendir(dirs[fd].path)))
        return -1;
    DIR *d = dirs[fd].dir;
    size_t n = 0;
    for (;;) {
        struct dirent *e = d->held ? &d->ent : readdir(d);
        d->held = 0;
        if (!e)
            return n;
        size_t len = strlen(e->d_name), rec = (sizeof(struct dirent64_) + len + 1 + 7) & ~7UL;
        if (n + rec > size) {
            d->held = 1;
            if (!n)
                errno = EINVAL;
            return n ? (ssize_t)n : -1;
        }
        struct dirent64_ *o = (void *)((char *)buf + n);
        o->d_ino = e->d_ino;
        o->d_off = 0;
        o->d_reclen = (unsigned short)rec;
        o->d_type = e->d_type;
        memcpy(o->d_name, e->d_name, len + 1);
        n += rec;
    }
}

/* (With a drive too: programs add one to a path that has none.) */
static int is_dev_null(const char *path) {
    const char *dev = path[0] && path[1] == ':' ? path + 2 : path;
    return !strcmp(dev, "/dev/null") || !strcmp(dev, "\\dev\\null");
}

int open(const char *path, int flags, ...) {
    mode_t mode = 0666;
    if (flags & O_CREAT) {
        va_list ap;
        va_start(ap, flags);
        mode = va_arg(ap, int);
        va_end(ap);
    }
    if (is_dev_null(path))
        path = "NUL";
    if (flags & O_DIRECTORY) {
        struct stat st;
        if (stat(path, &st))
            return -1;
        if (!S_ISDIR(st.st_mode)) {
            errno = ENOTDIR;
            return -1;
        }
        return open_dir(path, flags);
    }
    ULONG act, oflag, omode;
    if (flags & O_CREAT) {
        if (flags & O_EXCL)
            oflag = OPEN_ACTION_FAIL_IF_EXISTS | OPEN_ACTION_CREATE_IF_NEW;
        else if (flags & O_TRUNC)
            oflag = OPEN_ACTION_REPLACE_IF_EXISTS | OPEN_ACTION_CREATE_IF_NEW;
        else
            oflag = OPEN_ACTION_OPEN_IF_EXISTS | OPEN_ACTION_CREATE_IF_NEW;
    } else {
        oflag = (flags & O_TRUNC ? OPEN_ACTION_REPLACE_IF_EXISTS : OPEN_ACTION_OPEN_IF_EXISTS) | OPEN_ACTION_FAIL_IF_NEW;
    }
    switch (flags & O_ACCMODE) {
    case O_WRONLY: omode = OPEN_ACCESS_WRITEONLY; break;
    case O_RDWR: omode = OPEN_ACCESS_READWRITE; break;
    default: omode = OPEN_ACCESS_READONLY; break;
    }
    omode |= OPEN_SHARE_DENYNONE | OPEN_FLAGS_FAIL_ON_ERROR;
    if (flags & O_NOINHERIT)
        omode |= OPEN_FLAGS_NOINHERIT;
    ULONG attr = (flags & O_CREAT) && !(mode & S_IWUSR) ? FILE_READONLY : FILE_NORMAL;
    HFILE h = 0;
    APIRET rc = DosOpenL(LOW(path), &h, &act, 0, attr, oflag, omode, 0);
    if (rc) {
        if (rc == ERROR_ACCESS_DENIED) {
            FILESTATUS3 st;
            if (DosQueryPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st) == 0 && (st.attrFile & FILE_DIRECTORY)) {
                if (!(flags & (O_CREAT | O_ACCMODE | O_TRUNC)))
                    return open_dir(path, flags);
                errno = (flags & (O_CREAT | O_EXCL)) == (O_CREAT | O_EXCL) ? EEXIST : EISDIR;
                return -1;
            }
        }
        if (rc == ERROR_FILE_EXISTS || (rc == ERROR_ACCESS_DENIED && (flags & O_EXCL) && access(path, F_OK) == 0)) {
            errno = EEXIST;
            return -1;
        }
        /* ERROR_OPEN_FAILED: the open action said to fail, because the
         * file exists (O_EXCL) or because it does not. */
        if (rc == ERROR_OPEN_FAILED) {
            errno = (flags & (O_CREAT | O_EXCL)) == (O_CREAT | O_EXCL) ? EEXIST : ENOENT;
            return -1;
        }
        return _rs2_oserr(rc);
    }
    int f = 0;
    if (flags & O_TEXT)
        f |= _RS2_FD_TEXT;
    if (flags & O_APPEND)
        f |= _RS2_FD_APPEND;
    if (flags & O_NOINHERIT)
        f |= _RS2_FD_NOINHERIT;
    if (flags & O_NONBLOCK)
        f |= _RS2_FD_NONBLOCK;
    setflags((int)h, f);
    if (h < _RS2_FD_MAX) {
        fdino[h] = path_ino(path);
        fddev[h] = (unsigned char)path_drive(path);
    }
    return (int)h;
}

int creat(const char *path, mode_t mode) {
    return open(path, O_WRONLY | O_CREAT | O_TRUNC, mode);
}

static void forget_locks(int fd);

int close(int fd) {
    if (_rs2_is_sock(fd))
        return _rs2_sock_close(fd);
    forget_locks(fd);
    drop_dir(fd);
    APIRET rc = DosClose((HFILE)fd);
    setflags(fd, 0);
    return rc ? _rs2_oserr(rc) : 0;
}

off_t lseek(int fd, off_t off, int whence) {
    if (_rs2_is_sock(fd) && _rs2_sock_valid(fd)) {
        errno = ESPIPE;
        return -1;
    }
    if (is_dirfd(fd)) {
        if (dirs[fd].dir)
            closedir(dirs[fd].dir);
        dirs[fd].dir = 0;
        return 0;
    }
    LONGLONG pos = 0;
    APIRET rc = DosSetFilePtrL((HFILE)fd, off, (ULONG)whence, &pos);
    if (rc)
        return _rs2_oserr(rc);
    setflags(fd, _rs2_fdflag(fd) & ~(_RS2_FD_EOF | _RS2_FD_PEEK));
    return pos;
}

off_t tell(int fd) {
    LONGLONG pos = 0;
    APIRET rc = DosSetFilePtrL((HFILE)fd, 0, FILE_CURRENT, &pos);
    return rc ? _rs2_oserr(rc) : pos;
}

off_t filelength(int fd) {
    LONGLONG cur, end;
    if (DosSetFilePtrL((HFILE)fd, 0, FILE_CURRENT, &cur))
        return -1;
    APIRET rc = DosSetFilePtrL((HFILE)fd, 0, FILE_END, &end);
    DosSetFilePtrL((HFILE)fd, cur, FILE_BEGIN, &cur);
    return rc ? _rs2_oserr(rc) : end;
}

int eof(int fd) {
    off_t len = filelength(fd);
    return len < 0 ? -1 : tell(fd) >= len;
}

int chsize(int fd, off_t size) {
    APIRET rc = DosSetFileSizeL((HFILE)fd, size);
    return rc ? _rs2_oserr(rc) : 0;
}

int ftruncate(int fd, off_t size) {
    return chsize(fd, size);
}

int fsync(int fd) {
    APIRET rc = DosResetBuffer((HFILE)fd);
    return rc ? _rs2_oserr(rc) : 0;
}

/* All of the process's files (DosResetBuffer with handle 0xFFFF). */
void sync(void) { DosResetBuffer((HFILE)0xFFFF); }

/* Locks a range for this open file, as DosSetFileLocks does. */
static int lock_handle(int fd, int cmd, const struct flock *l) {
    FILELOCK none = {0, 0};
    FILELOCK r = {(LONG)l->l_start, l->l_len ? (LONG)l->l_len : 0x7fffffff};
    if (l->l_type == F_UNLCK) {
        APIRET rc = DosSetFileLocks((HFILE)fd, &r, &none, 0, 0);
        return rc && rc != 33 ? _rs2_oserr(rc) : 0;
    }
    for (;;) {
        APIRET rc = DosSetFileLocks((HFILE)fd, &none, &r, cmd == F_SETLK ? 0 : 1000, l->l_type == F_RDLCK);
        if (!rc)
            return 0;
        if (rc != 33 && rc != 232 && rc != 640)
            return _rs2_oserr(rc);
        if (cmd == F_SETLK) {
            errno = EACCES;
            return -1;
        }
        DosSleep(10);
    }
}

/* fcntl's locks belong to the process: a range it has locked may change
 * its type, and may be unlocked in part, with any descriptor of the file.
 * OS/2's belong to the open file and are unlocked as they were made, so
 * this keeps the list of them. */
struct plock {
    struct plock *next;
    dev_t dev;
    ino_t ino;
    int fd, type;
    long start, end;        /* end is not in it */
};
static struct plock *plocks;
static _rs2_lock_t plock_lock;

static int plock_set(int fd, int cmd, int type, long start, long end) {
    struct flock l = {0, 0, 0, 0, 0};
    l.l_type = (short)type;
    l.l_start = start;
    l.l_len = end - start;
    return lock_handle(fd, cmd, &l);
}

static int plock_add(struct stat *st, int fd, int type, long start, long end) {
    struct plock *p = malloc(sizeof *p);
    if (!p) {
        errno = ENOLCK;
        return -1;
    }
    *p = (struct plock){plocks, st->st_dev, st->st_ino, fd, type, start, end};
    plocks = p;
    return 0;
}

static int lock_process(int fd, int cmd, struct flock *l) {
    struct stat st;
    if (fstat(fd, &st))
        return -1;
    long start = l->l_start;
    if (l->l_whence == SEEK_CUR)
        start += tell(fd);
    else if (l->l_whence == SEEK_END)
        start += st.st_size;
    long end = l->l_len ? start + l->l_len : 0x7fffffff;
    if (end < start) {
        long t = end;
        end = start;
        start = t;
    }
    if (start < 0 || end > 0x7fffffff) {
        errno = start < 0 ? EINVAL : EOVERFLOW;
        return -1;
    }
    int r = 0;
    _rs2_lock(&plock_lock);
    if (cmd == F_GETLK) {
        /* Whether another's lock is in the way: by trying. */
        struct plock *p = plocks;
        while (p && !(p->dev == st.st_dev && p->ino == st.st_ino && p->start < end && p->end > start))
            p = p->next;
        if (p || plock_set(fd, F_SETLK, l->l_type, start, end) == 0) {
            if (!p)
                plock_set(fd, F_SETLK, F_UNLCK, start, end);
            l->l_type = F_UNLCK;
        } else if (errno == EACCES) {
            l->l_type = F_WRLCK;
            l->l_whence = SEEK_SET;
            l->l_start = start;
            l->l_len = end - start;
            l->l_pid = -1;      /* OS/2 does not tell */
        } else {
            r = -1;
        }
        _rs2_unlock(&plock_lock);
        return r;
    }
    struct plock **pp = &plocks, *p;
    while ((p = *pp)) {
        if (p->dev != st.st_dev || p->ino != st.st_ino || p->start >= end || p->end <= start) {
            pp = &p->next;
            continue;
        }
        if (l->l_type != F_UNLCK && p->start == start && p->end == end) {
            /* The same range. (LOCK_ATOMIC would change it in place, but
             * without a look at others' shared locks of just this range.) */
            if (p->type != l->l_type) {
                int e;
                plock_set(p->fd, F_SETLK, F_UNLCK, start, end);
                while ((r = plock_set(p->fd, F_SETLK, l->l_type, start, end)) && errno == EACCES && cmd == F_SETLKW) {
                    plock_set(p->fd, F_SETLKW, p->type, start, end);
                    DosSleep(10);
                    plock_set(p->fd, F_SETLK, F_UNLCK, start, end);
                }
                e = errno;
                if (!r)
                    p->type = l->l_type;
                else if (plock_set(p->fd, F_SETLKW, p->type, start, end))
                    *pp = p->next, free(p);
                errno = e;
            }
            _rs2_unlock(&plock_lock);
            return r;
        }
        /* Unlocked; the parts outside the range are locked again. */
        struct plock o = *p;
        plock_set(o.fd, F_SETLK, F_UNLCK, o.start, o.end);
        *pp = p->next;
        free(p);
        if (o.start < start && !plock_set(o.fd, F_SETLK, o.type, o.start, start))
            r |= plock_add(&st, o.fd, o.type, o.start, start);
        if (o.end > end && !plock_set(o.fd, F_SETLK, o.type, end, o.end))
            r |= plock_add(&st, o.fd, o.type, end, o.end);
        pp = &plocks;
    }
    if (!r && l->l_type != F_UNLCK) {
        _rs2_unlock(&plock_lock);       /* (it may wait) */
        r = plock_set(fd, cmd, l->l_type, start, end);
        _rs2_lock(&plock_lock);
        if (!r)
            r = plock_add(&st, fd, l->l_type, start, end);
    }
    _rs2_unlock(&plock_lock);
    return r;
}

/* The locks made with a descriptor end when it is closed. */
static void forget_locks(int fd) {
    if (!plocks)
        return;
    _rs2_lock(&plock_lock);
    for (struct plock **pp = &plocks, *p; (p = *pp);) {
        if (p->fd == fd) {
            *pp = p->next;
            free(p);
        } else {
            pp = &p->next;
        }
    }
    _rs2_unlock(&plock_lock);
}

/* flock (<sys/file.h>): whole-file locks with DosSetFileLocks. */
int flock(int fd, int op) {
    struct flock l = {0, 0, 0, 0, 0};
    l.l_type = (op & 8) ? F_UNLCK : (op & 1) ? F_RDLCK : F_WRLCK;
    if (!(op & 8)) {    /* one it has already is replaced */
        struct flock u = {0, 0, 0, 0, 0};
        u.l_type = F_UNLCK;
        lock_handle(fd, F_SETLK, &u);
    }
    int r = lock_handle(fd, (op & 4) ? F_SETLK : F_SETLKW, &l);
    if (r && op & 4 && errno == EACCES)     /* (fcntl's code; flock has its own) */
        errno = EWOULDBLOCK;
    return r;
}

int setmode(int fd, int mode) {
    int old = _rs2_fdflag(fd) & _RS2_FD_TEXT ? O_TEXT : O_BINARY;
    int f = _rs2_fdflag(fd) & ~_RS2_FD_TEXT;
    if (mode & O_TEXT)
        f |= _RS2_FD_TEXT;
    setflags(fd, f);
    return old;
}

/* What is known of a handle, for its copy. */
static void copy_id(int fd, int to) {
    if (fd < 0 || fd >= _RS2_FD_MAX || to < 0 || to >= _RS2_FD_MAX)
        return;
    fdino[to] = fdino[fd];
    fddev[to] = fddev[fd];
    drop_dir(to);
    if (dirs[fd].path)
        dirs[to].path = strdup(dirs[fd].path);
}

int dup(int fd) {
    if (_rs2_is_sock(fd))
        return _rs2_sock_dup(fd);
    HFILE h = (HFILE)-1;
    APIRET rc = DosDupHandle((HFILE)fd, &h);
    if (rc)
        return _rs2_oserr(rc);
    setflags((int)h, _rs2_fdflag(fd) & (_RS2_FD_TEXT | _RS2_FD_APPEND));
    copy_id(fd, (int)h);
    return (int)h;
}

int dup2(int fd, int to) {
    if (fd == to)
        return to;
    if (_rs2_is_sock(fd) || _rs2_is_sock(to)) {
        /* A socket cannot take a file's place. */
        errno = EOPNOTSUPP;
        return -1;
    }
    if (fd < 0 || to < 0) {      /* (-1 asks DosDupHandle for a new handle) */
        errno = EBADF;
        return -1;
    }
    HFILE h = (HFILE)to;
    APIRET rc = DosDupHandle((HFILE)fd, &h);
    if (rc)
        return _rs2_oserr(rc);
    setflags(to, _rs2_fdflag(fd) & (_RS2_FD_TEXT | _RS2_FD_APPEND));
    copy_id(fd, to);
    return to;
}

int pipe(int fds[2]) {
    HFILE r, w;
    APIRET rc = DosCreatePipe(&r, &w, 65536);
    if (rc)
        return _rs2_oserr(rc);
    fds[0] = (int)r;
    fds[1] = (int)w;
    setflags(fds[0], 0);
    setflags(fds[1], 0);
    return 0;
}

int fcntl(int fd, int cmd, ...) {
    ULONG st;
    if (_rs2_is_sock(fd)) {
        va_list ap;
        va_start(ap, cmd);
        int arg = va_arg(ap, int);
        va_end(ap);
        return cmd == F_DUPFD || cmd == F_DUPFD_CLOEXEC ? _rs2_sock_dup(fd) : _rs2_sock_fcntl(fd, cmd, arg);
    }
    if (cmd == F_SETFL || cmd == F_GETFL)
        fd = _rs2_tty_fd(fd);
    switch (cmd) {
    case F_DUPFD:
    case F_DUPFD_CLOEXEC: {
        /* The lowest free handle from the argument on. */
        va_list ap;
        va_start(ap, cmd);
        int lo = va_arg(ap, int);
        va_end(ap);
        if (lo < 0)
            return _rs2_oserr(ERROR_INVALID_HANDLE);
        if (DosQueryFHState((HFILE)fd, &st))
            return _rs2_oserr(ERROR_INVALID_HANDLE);
        for (int h = lo; h < 32768; h++) {
            ULONG t;
            if (DosQueryFHState((HFILE)h, &t) == 0)
                continue;
            int r = dup2(fd, h);
            if (r >= 0 && cmd == F_DUPFD_CLOEXEC)
                fcntl(r, F_SETFD, FD_CLOEXEC);
            return r;
        }
        errno = EMFILE;
        return -1;
    }
    case F_GETPATH: {
        va_list ap;
        va_start(ap, cmd);
        char *to = va_arg(ap, char *);
        va_end(ap);
        if (!is_dirfd(fd)) {
            errno = ENOTDIR;
            return -1;
        }
        strlcpy(to, dirs[fd].path, PATH_MAX);
        return 0;
    }
    case F_GETFD:
        if (DosQueryFHState((HFILE)fd, &st))
            return _rs2_oserr(ERROR_INVALID_HANDLE);
        return st & OPEN_FLAGS_NOINHERIT ? FD_CLOEXEC : 0;
    case F_SETFD: {
        va_list ap;
        va_start(ap, cmd);
        int v = va_arg(ap, int);
        va_end(ap);
        APIRET rc = DosQueryFHState((HFILE)fd, &st);
        if (rc)
            return _rs2_oserr(rc);
        st &= 0x7080;   /* the bits DosSetFHState takes */
        st = v & FD_CLOEXEC ? st | OPEN_FLAGS_NOINHERIT : st & ~OPEN_FLAGS_NOINHERIT;
        rc = DosSetFHState((HFILE)fd, st);
        return rc ? _rs2_oserr(rc) : 0;
    }
    case F_GETFL: {
        APIRET rc = DosQueryFHState((HFILE)fd, &st);
        if (rc)
            return _rs2_oserr(rc);
        int f = st & 3;
        if (_rs2_fdflag(fd) & _RS2_FD_APPEND)
            f |= O_APPEND;
        if (_rs2_fdflag(fd) & _RS2_FD_NONBLOCK)
            f |= O_NONBLOCK;
        f |= _rs2_fdflag(fd) & _RS2_FD_TEXT ? O_TEXT : O_BINARY;
        return f;
    }
    case F_SETFL: {
        /* Pipes have a mode that does not wait; for files it means nothing. */
        va_list ap;
        va_start(ap, cmd);
        int on = (va_arg(ap, int) & O_NONBLOCK) != 0;
        va_end(ap);
        APIRET rc = Rs2PipeNowait((ULONG)fd, (ULONG)on);
        if (rc == ERROR_INVALID_HANDLE)
            return _rs2_oserr(rc);
        if (!rc)
            setflags(fd, on ? _rs2_fdflag(fd) | _RS2_FD_NONBLOCK : _rs2_fdflag(fd) & ~_RS2_FD_NONBLOCK);
        return 0;
    }
    case F_GETLK:
    case F_SETLK:
    case F_SETLKW: {
        va_list ap;
        va_start(ap, cmd);
        struct flock *l = va_arg(ap, struct flock *);
        va_end(ap);
        return lock_process(fd, cmd, l);
    }
    }
    errno = EINVAL;
    return -1;
}

int isatty(int fd) {
    if (_rs2_is_sock(fd) && _rs2_sock_valid(fd)) {
        errno = ENOTTY;
        return 0;
    }
    ULONG type, attr;
    if (DosQueryHType((HFILE)fd, &type, &attr)) {
        errno = EBADF;
        return 0;
    }
    if ((type & 0xff) == HANDTYPE_DEVICE)
        return 1;
    errno = ENOTTY;
    return 0;
}

/* The root of a drive (it has no directory entry) that there is. */
static int is_root(const char *path) {
    if ((path[0] == '/' || path[0] == '\\') && !path[1])
        return 1;
    ULONG cur, map = 0;
    int d = (path[0] | 0x20) - 'a';
    if (d < 0 || d > 25 || path[1] != ':' || (path[2] && ((path[2] != '\\' && path[2] != '/') || path[3])))
        return 0;
    DosQueryCurrentDisk(&cur, &map);
    return map >> d & 1;
}

/* The error of a call with a path: OS/2 has one for a directory that is not
 * there and one that is a file. */
static int patherr(APIRET rc, const char *path) {
    size_t n = strlen(path);
    char dir[PATH_MAX + 4];
    FILESTATUS3 st;
    if (rc == ERROR_PATH_NOT_FOUND && n < sizeof dir) {
        memcpy(dir, path, n + 1);
        while (n-- > 1) {
            if (dir[n] != '/' && dir[n] != '\\')
                continue;
            dir[n] = 0;
            if (DosQueryPathInfo(LOW(dir), FIL_STANDARD, &st, sizeof st) == 0) {
                if (st.attrFile & FILE_DIRECTORY)
                    break;
                errno = ENOTDIR;
                return -1;
            }
        }
    }
    size_t part = 0;
    for (; *path; path++) {
        part = *path == '/' || *path == '\\' ? 0 : part + 1;
        if (part > NAME_MAX)
            rc = 206;   /* ERROR_FILENAME_EXCED_RANGE */
    }
    return _rs2_oserr(rc);
}

int access(const char *path, int mode) {
    FILESTATUS3 st;
    APIRET rc = DosQueryPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st);
    if (rc) {
        /* The root of a drive has no directory entry. */
        if (is_root(path) || is_dev_null(path)) {
            return 0;
        }
        return patherr(rc, path);
    }
    if ((mode & W_OK) && (st.attrFile & FILE_READONLY)) {
        errno = EACCES;
        return -1;
    }
    return 0;
}

int unlink(const char *path) {
    APIRET rc = DosDelete(LOW(path));
    if (rc == ERROR_ACCESS_DENIED) {
        FILESTATUS3 st;
        if (DosQueryPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st) == 0 && (st.attrFile & FILE_DIRECTORY)) {
            errno = EISDIR;
            return -1;
        }
    }
    return rc ? _rs2_oserr(rc) : 0;
}

int remove(const char *path) {
    FILESTATUS3 st;
    if (DosQueryPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st) == 0 && (st.attrFile & FILE_DIRECTORY))
        return rmdir(path);
    return unlink(path);
}

int rename(const char *from, const char *to) {
    APIRET rc = DosMove(LOW(from), LOW(to));
    if (rc == ERROR_ACCESS_DENIED || rc == ERROR_FILE_EXISTS) {
        /* C lets rename replace a file; OS/2 does not. */
        FILESTATUS3 st;
        if (DosQueryPathInfo(LOW(to), FIL_STANDARD, &st, sizeof st) == 0 && !(st.attrFile & FILE_DIRECTORY) &&
            DosDelete(LOW(to)) == 0)
            rc = DosMove(LOW(from), LOW(to));
    }
    return rc ? _rs2_oserr(rc) : 0;
}

int mkdir(const char *path, mode_t mode) {
    (void)mode;
    APIRET rc = DosCreateDir(LOW(path), 0);
    if (rc && access(path, F_OK) == 0) {
        errno = EEXIST;
        return -1;
    }
    return rc ? _rs2_oserr(rc) : 0;
}

int rmdir(const char *path) {
    APIRET rc = DosDeleteDir(LOW(path));
    struct stat st;
    if (rc && is_root(path)) {
        errno = EBUSY;
        return -1;
    }
    if (rc && stat(path, &st) == 0 && !S_ISDIR(st.st_mode)) {
        errno = ENOTDIR;
        return -1;
    }
    DIR *d;
    if (rc == ERROR_ACCESS_DENIED && (d = opendir(path))) {   /* what is in it? */
        struct dirent *e;
        while ((e = readdir(d)) && (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")))
            ;
        closedir(d);
        if (e) {
            errno = ENOTEMPTY;
            return -1;
        }
    }
    return rc ? _rs2_oserr(rc) : 0;
}

int _getdrive(void) {
    ULONG d = 0, map;
    DosQueryCurrentDisk(&d, &map);
    return (int)d;
}

int _chdrive(int d) {
    APIRET rc = DosSetDefaultDisk((ULONG)d);
    return rc ? _rs2_oserr(rc) : 0;
}

int chdir(const char *path) {
    if (path[0] && path[1] == ':') {
        int d = (path[0] | 0x20) - 'a' + 1;
        if (_chdrive(d))
            return -1;
        if (!path[2])
            return 0;
    }
    APIRET rc = DosSetCurrentDir(LOW(path));
    struct stat st;
    if (rc && stat(path, &st) == 0 && !S_ISDIR(st.st_mode)) {
        errno = ENOTDIR;
        return -1;
    }
    return rc ? _rs2_oserr(rc) : 0;
}

char *_getdcwd(int drive, char *buf, size_t size) {
    char tmp[PATH_MAX + 4];
    if (drive == 0)
        drive = _getdrive();
    tmp[0] = (char)('A' + drive - 1);
    tmp[1] = ':';
    tmp[2] = '\\';
    ULONG len = sizeof tmp - 3;
    APIRET rc = DosQueryCurrentDir((ULONG)drive, (PBYTE)tmp + 3, &len);
    if (rc) {
        _rs2_oserr(rc);
        return 0;
    }
    size_t n = strlen(tmp) + 1;
    if (!buf) {
        if (size < n)
            size = n;
        buf = malloc(size);
        if (!buf)
            return 0;
    } else if (size < n) {
        errno = ERANGE;
        return 0;
    }
    memcpy(buf, tmp, n);
    return buf;
}

char *getcwd(char *buf, size_t size) {
    return _getdcwd(0, buf, size);
}

/* An FDATE and FTIME (local time) as a time_t. */
static time_t file_time(FDATE d, FTIME t) {
    if (!d.date)
        return 0;
    long long days = _rs2_days_from_civil(1980 + (d.date >> 9), (d.date >> 5) & 15, d.date & 31);
    time_t local = days * 86400 + (t.time >> 11) * 3600 + ((t.time >> 5) & 63) * 60 + (t.time & 31) * 2;
    int dst;
    return local + _rs2_tz_offset(local, &dst);
}

static void fill_stat(struct stat *s, const FILESTATUS3 *st, int drive) {
    memset(s, 0, sizeof *s);
    s->st_dev = s->st_rdev = drive;
    s->st_nlink = 1;
    s->st_attr = st->attrFile;
    s->st_mode = st->attrFile & FILE_DIRECTORY ? S_IFDIR | 0755 : S_IFREG | 0644;
    if (st->attrFile & FILE_READONLY)
        s->st_mode &= ~0222;
    s->st_size = st->cbFile;
    s->st_blksize = 4096;
    s->st_blocks = (st->cbFileAlloc + 511) / 512;
    s->st_mtime = file_time(st->fdateLastWrite, st->ftimeLastWrite);
    s->st_atime = st->fdateLastAccess.date ? file_time(st->fdateLastAccess, st->ftimeLastAccess) : s->st_mtime;
    s->st_ctime = st->fdateCreation.date ? file_time(st->fdateCreation, st->ftimeCreation) : s->st_mtime;
}

int stat(const char *path, struct stat *s) {
    FILESTATUS3 st;
    if (!path || !s) {
        errno = EFAULT;
        return -1;
    }
    int drive = path_drive(path);
    APIRET rc = DosQueryPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st);
    if (rc) {
        if (is_root(path)) {
            memset(s, 0, sizeof *s);
            s->st_mode = S_IFDIR | 0755;
            s->st_dev = drive;
            s->st_nlink = 1;
            s->st_attr = FILE_DIRECTORY;
            return 0;
        }
        if (is_dev_null(path)) {
            memset(s, 0, sizeof *s);
            s->st_mode = S_IFCHR | 0666;
            s->st_nlink = 1;
            return 0;
        }
        return patherr(rc, path);
    }
    fill_stat(s, &st, drive);
    s->st_ino = path_ino(path);
    return 0;
}

int lstat(const char *path, struct stat *s) {
    return stat(path, s);
}

int fstat(int fd, struct stat *s) {
    if (_rs2_is_sock(fd)) {
        if (!_rs2_sock_valid(fd))
            return -1;
        memset(s, 0, sizeof *s);
        s->st_mode = S_IFSOCK | 0666;
        s->st_nlink = 1;
        s->st_ino = (ino_t)fd;
        return 0;
    }
    if (is_dirfd(fd))
        return stat(dirs[fd].path, s);
    ULONG type, attr;
    APIRET rc = DosQueryHType((HFILE)fd, &type, &attr);
    if (rc)
        return _rs2_oserr(rc);
    if ((type & 0xff) != HANDTYPE_FILE) {
        memset(s, 0, sizeof *s);
        s->st_mode = (type & 0xff) == HANDTYPE_PIPE ? S_IFIFO | 0666 : S_IFCHR | 0666;
        s->st_nlink = 1;
        return 0;
    }
    FILESTATUS3 st;
    rc = DosQueryFileInfo((HFILE)fd, FIL_STANDARD, &st, sizeof st);
    if (rc)
        return _rs2_oserr(rc);
    fill_stat(s, &st, fd < _RS2_FD_MAX ? fddev[fd] : 0);
    if (fd < _RS2_FD_MAX)
        s->st_ino = fdino[fd];
    off_t len = filelength(fd);
    if (len >= 0)
        s->st_size = len;
    return 0;
}

int chmod(const char *path, mode_t mode) {
    FILESTATUS3 st;
    APIRET rc = DosQueryPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st);
    if (rc)
        return _rs2_oserr(rc);
    st.attrFile = mode & S_IWUSR ? st.attrFile & ~FILE_READONLY : st.attrFile | FILE_READONLY;
    st.attrFile &= FILE_READONLY | FILE_HIDDEN | FILE_SYSTEM | FILE_ARCHIVED;
    rc = DosSetPathInfo(LOW(path), FIL_STANDARD, &st, sizeof st, 0);
    return rc ? _rs2_oserr(rc) : 0;
}

mode_t umask(mode_t m) {
    static mode_t cur = 022;
    mode_t old = cur;
    cur = m & 0777;
    return old;
}

#define FIND_ALL (FILE_READONLY | FILE_HIDDEN | FILE_SYSTEM | FILE_DIRECTORY | FILE_ARCHIVED)

static int find_first(DIR *d) {
    ULONG n = 1;
    d->h = HDIR_CREATE;
    APIRET rc = DosFindFirst((PCSZ)d->pattern, &d->h, FIND_ALL, &d->buf, sizeof d->buf, &n, FIL_STANDARD);
    d->first = 1;
    d->done = 0;
    if (rc == ERROR_NO_MORE_FILES || (rc == 0 && n == 0)) {
        d->done = 1;
        d->h = 0;
        return 0;
    }
    return rc;
}

DIR *opendir(const char *path) {
    size_t n = strlen(path);
    if (n + 3 > PATH_MAX) {
        errno = ENAMETOOLONG;
        return 0;
    }
    struct stat st;
    if (stat(path, &st))
        return 0;
    if (!S_ISDIR(st.st_mode)) {
        errno = ENOTDIR;
        return 0;
    }
    DIR *d = _rs2_low_alloc(sizeof *d);   /* zeroed */
    if (!d)
        return 0;
    d->fd = -1;
    memcpy(d->pattern, path, n);
    if (n && path[n - 1] != '\\' && path[n - 1] != '/' && path[n - 1] != ':')
        d->pattern[n++] = '\\';
    d->pattern[n++] = '*';
    d->pattern[n] = 0;
    char full[PATH_MAX + 4];
    d->ino = path_hash(path_ino(path), _fullpath(full, path, sizeof full) && full[strlen(full) - 1] != '\\' ? "\\" : "");
    APIRET rc = find_first(d);
    if (rc) {
        free(d);
        _rs2_oserr(rc);
        return 0;
    }
    return d;
}

struct dirent *readdir(DIR *d) {
    if (d->done)
        return 0;
    if (!d->first) {
        ULONG n = 1;
        APIRET rc = DosFindNext(d->h, &d->buf, sizeof d->buf, &n);
        if (rc || n == 0) {
            d->done = 1;
            return 0;
        }
    }
    d->first = 0;
    struct dirent *e = &d->ent;
    memcpy(e->d_name, d->buf.achName, d->buf.cchName);
    e->d_name[d->buf.cchName] = 0;
    e->d_attr = d->buf.attrFile;
    e->d_type = d->buf.attrFile & FILE_DIRECTORY ? DT_DIR : DT_REG;
    e->d_size = d->buf.cbFile;
    if (e->d_name[0] == '.' && (!e->d_name[1] || (e->d_name[1] == '.' && !e->d_name[2]))) {
        char p[2 * PATH_MAX];
        memcpy(stpcpy(p, d->pattern) - 1, e->d_name, d->buf.cchName + 1);
        e->d_ino = path_ino(p);
    } else {
        e->d_ino = path_hash(d->ino, e->d_name);
    }
    return e;
}

void rewinddir(DIR *d) {
    if (d->h)
        DosFindClose(d->h);
    find_first(d);
    d->held = 0;
}

int closedir(DIR *d) {
    if (d->h && !d->done)
        DosFindClose(d->h);
    else if (d->h)
        DosFindClose(d->h);
    if (d->fd >= 0)
        close(d->fd);
    free(d);
    return 0;
}
