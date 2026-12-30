/* BSD sockets on rs2's kernel sockets (RS2API 201-217,
 * kernel/src/api/sockets.rs), poll and select, names and addresses. The
 * constants of the headers are the kernel's; only errors are translated.
 * IPv4 only.
 *
 * A socket is not an OS/2 file handle: its descriptors start at
 * _RS2_SOCK_BASE, far above any file's, and are kept in a table here, so
 * that dup works too (the kernel has no duplicate sockets). io.c hands
 * read, write, close, dup, fcntl... of such a descriptor to _rs2_sock_*. */
#include "libc.h"
#include <arpa/inet.h>
#include <ctype.h>
#include <fcntl.h>
#include <net/if.h>
#include <netdb.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/select.h>
#include <sys/time.h>
#include <unistd.h>

extern ULONG sock_create(ULONG, ULONG, ULONG, PULONG) __asm__("RS2API.201");
extern ULONG sock_bind(ULONG, const void *, ULONG) __asm__("RS2API.202");
extern ULONG sock_listen(ULONG, ULONG) __asm__("RS2API.203");
extern ULONG sock_accept(ULONG, void *, PULONG) __asm__("RS2API.204");
extern ULONG sock_connect(ULONG, const void *, ULONG) __asm__("RS2API.205");
extern ULONG sock_send(ULONG, const void *, ULONG, ULONG, PULONG) __asm__("RS2API.206");
extern ULONG sock_recv(ULONG, void *, ULONG, ULONG, PULONG) __asm__("RS2API.207");
extern ULONG sock_sendto(ULONG, const void *, ULONG, ULONG, const void *, PULONG) __asm__("RS2API.208");
extern ULONG sock_recvfrom(ULONG, void *, ULONG, ULONG, void *, PULONG) __asm__("RS2API.209");
extern ULONG sock_shutdown(ULONG, ULONG) __asm__("RS2API.210");
extern ULONG sock_close(ULONG) __asm__("RS2API.211");
extern ULONG sock_ioctl(ULONG, ULONG, PULONG) __asm__("RS2API.213");
extern ULONG sock_setopt(ULONG, ULONG, ULONG, const void *, ULONG) __asm__("RS2API.214");
extern ULONG sock_getopt(ULONG, ULONG, ULONG, void *, PULONG) __asm__("RS2API.215");
extern ULONG sock_getname(ULONG, ULONG, void *) __asm__("RS2API.216");
extern ULONG net_resolve(const char *, void *, ULONG, PULONG) __asm__("RS2API.217");
struct poll_item {
    ULONG handle;
    UCHAR kind, want, got, zero;   /* kind: 0 a file handle, 1 a socket */
};
extern ULONG rs2_poll(struct poll_item *, ULONG, LONG, PULONG) __asm__("RS2API.720");
#define GOT_READ 1
#define GOT_WRITE 2
#define GOT_CLOSED 4
#define GOT_INVALID 8

/* What descriptor _RS2_SOCK_BASE + i names: a kernel socket + 1, or 0. */
#define SOCKS 4096
static ULONG table[SOCKS];
static volatile int table_lock;

static int bsd_errno(ULONG e) {
    static const unsigned char map[] = {
        EAGAIN, EINPROGRESS, EALREADY, ENOTSOCK, EDESTADDRREQ, EMSGSIZE, EPROTOTYPE, ENOPROTOOPT, EPROTONOSUPPORT,
        ESOCKTNOSUPPORT, EOPNOTSUPP, EPROTONOSUPPORT, EAFNOSUPPORT, EADDRINUSE, EADDRNOTAVAIL, ENETDOWN, ENETUNREACH,
        ENETRESET, ECONNABORTED, ECONNRESET, ENOBUFS, EISCONN, ENOTCONN, ESHUTDOWN, EIO, ETIMEDOUT, ECONNREFUSED,
        ELOOP, ENAMETOOLONG, EHOSTDOWN, EHOSTUNREACH};
    return e < 35 ? (int)e : e - 35 < sizeof map ? map[e - 35] : EIO;
}

/* A socket call, again after a SIGCHLD whose handler has SA_RESTART. */
#define AGAIN(call) ({ ULONG rc_; do rc_ = (call); while (_rs2_restart(rc_) || (rc_ == EINTR && _rs2_restart(95))); rc_; })

static int check(ULONG rc) {
    if (!rc)
        return 0;
    errno = bsd_errno(rc);
    return -1;
}

static int bad(int e) {
    errno = e;
    return -1;
}

/* The kernel socket of a descriptor, or -1 with errno. */
static long sock(int fd) {
    ULONG s = _rs2_is_sock(fd) ? table[fd - _RS2_SOCK_BASE] : 0;
    if (s)
        return s - 1;
    ULONG type, attr;
    errno = !_rs2_is_sock(fd) && fd >= 0 && !DosQueryHType((HFILE)fd, &type, &attr) ? ENOTSOCK : EBADF;
    return -1;
}

#define SOCK(s, fd) \
    long s = sock(fd); \
    if (s < 0) \
        return -1

static int enter(ULONG s) {
    int fd = -1;
    _rs2_spin_lock(&table_lock);
    for (int i = 0; i < SOCKS; i++)
        if (!table[i]) {
            table[i] = s + 1;
            fd = _RS2_SOCK_BASE + i;
            break;
        }
    _rs2_spin_unlock(&table_lock);
    if (fd < 0)
        errno = EMFILE;
    return fd;
}

static int new_sock(ULONG s, int flags) {
    int fd = enter(s);
    if (fd < 0) {
        sock_close(s);
        return -1;
    }
    /* (An accepted socket does not take over the listener's mode.) */
    ULONG on = (flags & SOCK_NONBLOCK) != 0;
    sock_ioctl(s, FIONBIO, &on);
    if (on)
        _rs2_nonblock[s / 8 % sizeof _rs2_nonblock] |= 1 << s % 8;
    else
        _rs2_nonblock[s / 8 % sizeof _rs2_nonblock] &= ~(1 << s % 8);
    return fd;
}

unsigned char _rs2_nonblock[SOCKS / 8];

int _rs2_sock_close(int fd) {
    SOCK(s, fd);
    int last = 1;
    _rs2_spin_lock(&table_lock);
    table[fd - _RS2_SOCK_BASE] = 0;
    for (int i = 0; i < SOCKS && last; i++)
        last = table[i] != (ULONG)s + 1;
    _rs2_spin_unlock(&table_lock);
    return last ? check(sock_close((ULONG)s)) : 0;
}

int _rs2_sock_dup(int fd) {
    SOCK(s, fd);
    return enter((ULONG)s);
}

int _rs2_sock_fcntl(int fd, int cmd, int arg) {
    SOCK(s, fd);
    ULONG on;
    switch (cmd) {
    case F_GETFD:
        return FD_CLOEXEC;   /* other processes never inherit them */
    case F_SETFD:
        return 0;
    case F_GETFL:
        return O_RDWR | O_BINARY | (_rs2_nonblock[s / 8] >> s % 8 & 1 ? O_NONBLOCK : 0);
    case F_SETFL:
        on = (arg & O_NONBLOCK) != 0;
        return _rs2_sock_ioctl(fd, FIONBIO, &on);
    }
    return bad(EINVAL);
}

int _rs2_sock_ioctl(int fd, unsigned long req, void *arg) {
    SOCK(s, fd);
    ULONG v = *(ULONG *)arg;
    if (req != FIONBIO && req != FIONREAD)
        return bad(ENOTTY);
    if (check(sock_ioctl((ULONG)s, (ULONG)req, &v)))
        return -1;
    if (req == FIONREAD)
        *(int *)arg = (int)v;
    else if (v)
        _rs2_nonblock[s / 8] |= 1 << s % 8;
    else
        _rs2_nonblock[s / 8] &= ~(1 << s % 8);
    return 0;
}

int _rs2_sock_valid(int fd) { return sock(fd) >= 0; }

/* ---- Sockets ---- */

static int get_addr(const struct sockaddr *a, socklen_t len, struct sockaddr_in *in) {
    if (!a || len < 8)
        return bad(EINVAL);
    if (a->sa_family != AF_INET)
        return bad(EAFNOSUPPORT);
    memset(in, 0, sizeof *in);
    memcpy(in, a, 8);
    return 0;
}

static void put_addr(struct sockaddr_in *in, struct sockaddr *a, socklen_t *len) {
    if (!a || !len)
        return;
    in->sin_family = AF_INET;
    memset(in->sin_zero, 0, sizeof in->sin_zero);
    memcpy(a, in, *len < sizeof *in ? *len : sizeof *in);
    *len = sizeof *in;
}

int socket(int domain, int type, int proto) {
    ULONG s;
    if (domain != AF_INET)
        return bad(EAFNOSUPPORT);
    if (check(sock_create(AF_INET, type & 0xf, (ULONG)proto, &s)))
        return -1;
    if (s >= SOCKS) {
        sock_close(s);
        return bad(EMFILE);
    }
    return new_sock(s, type);
}

int bind(int fd, const struct sockaddr *a, socklen_t len) {
    struct sockaddr_in in;
    SOCK(s, fd);
    return get_addr(a, len, &in) ? -1 : check(sock_bind((ULONG)s, &in, sizeof in));
}

int connect(int fd, const struct sockaddr *a, socklen_t len) {
    struct sockaddr_in in;
    SOCK(s, fd);
    return get_addr(a, len, &in) ? -1 : check(sock_connect((ULONG)s, &in, sizeof in));
}

int listen(int fd, int backlog) {
    SOCK(s, fd);
    return check(sock_listen((ULONG)s, backlog < 1 ? 1 : (ULONG)backlog));
}

int accept4(int fd, struct sockaddr *__restrict a, socklen_t *__restrict len, int flags) {
    struct sockaddr_in in = {0};
    ULONG n;
    SOCK(s, fd);
    if (check(AGAIN(sock_accept((ULONG)s, &in, &n))))
        return -1;
    put_addr(&in, a, len);
    return new_sock(n, flags);
}

int accept(int fd, struct sockaddr *__restrict a, socklen_t *__restrict len) { return accept4(fd, a, len, 0); }

#define CHUNK(n) ((n) > 0x40000000 ? 0x40000000 : (ULONG)(n))

ssize_t sendto(int fd, const void *buf, size_t n, int flags, const struct sockaddr *to, socklen_t len) {
    struct sockaddr_in in;
    ULONG done = 0;
    SOCK(s, fd);
    if (to && get_addr(to, len, &in))
        return -1;
    flags &= ~MSG_NOSIGNAL;
    ULONG rc = AGAIN(to ? sock_sendto((ULONG)s, buf, CHUNK(n), (ULONG)flags, &in, &done) : sock_send((ULONG)s, buf, CHUNK(n), (ULONG)flags, &done));
    return check(rc) ? -1 : (ssize_t)done;
}

ssize_t send(int fd, const void *buf, size_t n, int flags) { return sendto(fd, buf, n, flags, 0, 0); }

ssize_t recvfrom(int fd, void *__restrict buf, size_t n, int flags, struct sockaddr *__restrict from, socklen_t *__restrict len) {
    struct sockaddr_in in = {0};
    ULONG got = 0;
    SOCK(s, fd);
    flags &= ~MSG_NOSIGNAL;
    ULONG rc = AGAIN(from ? sock_recvfrom((ULONG)s, buf, CHUNK(n), (ULONG)flags, &in, &got) : sock_recv((ULONG)s, buf, CHUNK(n), (ULONG)flags, &got));
    if (check(rc))
        return -1;
    put_addr(&in, from, len);
    return got;
}

ssize_t recv(int fd, void *buf, size_t n, int flags) { return recvfrom(fd, buf, n, flags, 0, 0); }

static size_t iov_total(const struct iovec *v, int n) {
    size_t t = 0;
    for (int i = 0; i < n; i++)
        t += v[i].iov_len;
    return t;
}

/* The pieces in one buffer: one datagram is one call. */
static char *gather(const struct iovec *v, int n, size_t total) {
    char *b = malloc(total ? total : 1), *p = b;
    for (int i = 0; b && i < n; p += v[i++].iov_len)
        memcpy(p, v[i].iov_base, v[i].iov_len);
    return b;
}

static void scatter(const struct iovec *v, int n, const char *b, size_t got) {
    for (int i = 0; i < n && got; i++) {
        size_t k = v[i].iov_len < got ? v[i].iov_len : got;
        memcpy(v[i].iov_base, b, k);
        b += k;
        got -= k;
    }
}

ssize_t sendmsg(int fd, const struct msghdr *m, int flags) {
    if (m->msg_iovlen == 1)
        return sendto(fd, m->msg_iov->iov_base, m->msg_iov->iov_len, flags, m->msg_name, m->msg_namelen);
    size_t total = iov_total(m->msg_iov, (int)m->msg_iovlen);
    char *b = gather(m->msg_iov, (int)m->msg_iovlen, total);
    if (!b)
        return bad(ENOMEM);
    ssize_t r = sendto(fd, b, total, flags, m->msg_name, m->msg_namelen);
    free(b);
    return r;
}

ssize_t recvmsg(int fd, struct msghdr *m, int flags) {
    size_t total = iov_total(m->msg_iov, (int)m->msg_iovlen);
    char *b = m->msg_iovlen == 1 ? m->msg_iov->iov_base : malloc(total ? total : 1);
    if (!b)
        return bad(ENOMEM);
    ssize_t r = recvfrom(fd, b, total, flags, m->msg_name, &m->msg_namelen);
    if (m->msg_iovlen != 1) {
        if (r > 0)
            scatter(m->msg_iov, (int)m->msg_iovlen, b, (size_t)r);
        free(b);
    }
    m->msg_controllen = 0;
    m->msg_flags = 0;
    return r;
}

static ssize_t vector(int fd, const struct iovec *v, int n, int out) {
    if (n < 0 || n > UIO_MAXIOV)
        return bad(EINVAL);
    if (n == 1)
        return out ? write(fd, v->iov_base, v->iov_len) : read(fd, v->iov_base, v->iov_len);
    size_t total = iov_total(v, n);
    char *b = out ? gather(v, n, total) : malloc(total ? total : 1);
    if (!b)
        return bad(ENOMEM);
    ssize_t r = out ? write(fd, b, total) : read(fd, b, total);
    if (!out && r > 0)
        scatter(v, n, b, (size_t)r);
    free(b);
    return r;
}

ssize_t readv(int fd, const struct iovec *v, int n) { return vector(fd, v, n, 0); }
ssize_t writev(int fd, const struct iovec *v, int n) { return vector(fd, v, n, 1); }

int shutdown(int fd, int how) {
    SOCK(s, fd);
    return check(sock_shutdown((ULONG)s, (ULONG)how));
}

static int name(int fd, int peer, struct sockaddr *a, socklen_t *len) {
    struct sockaddr_in in = {0};
    SOCK(s, fd);
    if (check(sock_getname((ULONG)s, (ULONG)peer, &in)))
        return -1;
    put_addr(&in, a, len);
    return 0;
}
int getsockname(int fd, struct sockaddr *__restrict a, socklen_t *__restrict len) { return name(fd, 0, a, len); }
int getpeername(int fd, struct sockaddr *__restrict a, socklen_t *__restrict len) { return name(fd, 1, a, len); }

#define IS_TIMEO(level, opt) ((level) == SOL_SOCKET && ((opt) == SO_SNDTIMEO || (opt) == SO_RCVTIMEO))

int setsockopt(int fd, int level, int opt, const void *val, socklen_t len) {
    ULONG low[16];   /* the kernel takes the value below 4 GB, as stacks are */
    SOCK(s, fd);
    if (!val || len > sizeof low)
        return bad(EINVAL);
    memcpy(low, val, len);
    if (IS_TIMEO(level, opt) && len >= sizeof(struct timeval)) {
        const struct timeval *t = val;
        low[0] = (ULONG)t->tv_sec;
        low[1] = (ULONG)t->tv_usec;
        len = 8;
    }
    ULONG rc = sock_setopt((ULONG)s, (ULONG)level, (ULONG)opt, low, len);
    /* Options the stack does not keep are hints. */
    return rc == 42 && (level == SOL_SOCKET || level == IPPROTO_IP) ? 0 : check(rc);
}

int getsockopt(int fd, int level, int opt, void *__restrict val, socklen_t *__restrict len) {
    ULONG low[16] = {0}, n = sizeof low;
    SOCK(s, fd);
    if (IS_TIMEO(level, opt))
        n = 8;
    else if (*len < n)
        n = *len;
    if (check(sock_getopt((ULONG)s, (ULONG)level, (ULONG)opt, low, &n)))
        return -1;
    if (IS_TIMEO(level, opt) && *len >= sizeof(struct timeval)) {
        struct timeval t = {low[0], low[1]};
        memcpy(val, &t, *len = sizeof t);
        return 0;
    }
    if (level == SOL_SOCKET && opt == SO_ERROR)
        low[0] = (ULONG)bsd_errno(low[0]);
    if (n > *len)
        n = *len;
    memcpy(val, low, *len = n);
    return 0;
}

/* Two connected sockets through 127.0.0.1: there are no Unix sockets. */
int socketpair(int domain, int type, int proto, int sv[2]) {
    struct sockaddr_in a = {AF_INET, 0, {htonl(INADDR_LOOPBACK)}, {0}}, me = {0}, peer;
    socklen_t n = sizeof a;
    if (domain != AF_UNIX && domain != AF_INET)
        return bad(EAFNOSUPPORT);
    if ((type & 0xf) != SOCK_STREAM || proto)
        return bad(EPROTONOSUPPORT);
    int l = socket(AF_INET, SOCK_STREAM, 0), c = -1, d = -1;
    if (l < 0)
        return -1;
    if (bind(l, (void *)&a, sizeof a) || listen(l, 4) || getsockname(l, (void *)&a, &n) ||
        (c = socket(AF_INET, SOCK_STREAM, 0)) < 0 || connect(c, (void *)&a, sizeof a) || getsockname(c, (void *)&me, &n))
        goto failed;
    /* Others can connect to the port too: only our own will do. */
    while ((n = sizeof peer, d = accept(l, (void *)&peer, &n)) >= 0) {
        if (peer.sin_port == me.sin_port && peer.sin_addr.s_addr == me.sin_addr.s_addr)
            break;
        close(d);
    }
    if (d < 0)
        goto failed;
    close(l);
    ULONG on = 1;
    setsockopt(c, IPPROTO_TCP, TCP_NODELAY, &on, sizeof on);
    setsockopt(d, IPPROTO_TCP, TCP_NODELAY, &on, sizeof on);
    if (type & SOCK_NONBLOCK) {
        ioctl(c, FIONBIO, &on);
        ioctl(d, FIONBIO, &on);
    }
    sv[0] = c;
    sv[1] = d;
    return 0;
failed:;
    int e = errno;
    close(l);
    if (c >= 0)
        close(c);
    return bad(e);
}

/* ---- poll and select ---- */

/* Keys come through the raw console's pipe; output goes to the console. */
static int _rs2_tty_fd_for(int fd, int events) {
    return events & (POLLIN | POLLRDNORM) ? _rs2_tty_fd(fd) : fd;
}

int poll(struct pollfd *fds, nfds_t n, int timeout) {
    struct poll_item few[32], *items = few;
    ULONG count = 0, ready;
    int invalid = 0, result = 0;
    if (n > SOCKS)
        return bad(EINVAL);
    if (n > 32 && !(items = malloc(n * sizeof *items)))
        return bad(ENOMEM);
    for (nfds_t i = 0; i < n; i++) {
        struct pollfd *p = &fds[i];
        p->revents = 0;
        if (p->fd < 0)
            continue;
        ULONG s = 0;
        if (_rs2_is_sock(p->fd) && !(s = table[p->fd - _RS2_SOCK_BASE])) {
            p->revents = POLLNVAL;
            invalid++;
            continue;
        }
        struct poll_item it = {s ? s - 1 : (ULONG)_rs2_tty_fd_for(p->fd, p->events), s != 0, 0, 0, 0};
        if (p->events & (POLLIN | POLLRDNORM | POLLPRI | POLLRDBAND))
            it.want |= GOT_READ;
        if (p->events & (POLLOUT | POLLWRNORM | POLLWRBAND))
            it.want |= GOT_WRITE;
        items[count++] = it;
    }
    ULONG rc = rs2_poll(items, count, invalid ? 0 : timeout, &ready);
    struct poll_item *it = items;
    for (nfds_t i = 0; i < n && !rc; i++) {
        struct pollfd *p = &fds[i];
        if (p->fd >= 0 && !p->revents) {
            if (it->got & GOT_READ)
                p->revents |= p->events & (POLLIN | POLLRDNORM);
            if (it->got & GOT_WRITE)
                p->revents |= p->events & (POLLOUT | POLLWRNORM);
            if (it->got & GOT_CLOSED)
                p->revents |= it->want & GOT_WRITE ? POLLERR : POLLHUP;
            if (it->got & GOT_INVALID)
                p->revents |= POLLNVAL;
            it++;
        }
        result += p->revents != 0;
    }
    if (items != few)
        free(items);
    return check(rc) ? -1 : result;
}

int select(int n, fd_set *__restrict r, fd_set *__restrict w, fd_set *__restrict e, struct timeval *__restrict t) {
    /* The descriptors of the sets, whose bits are mostly 0. */
    if (n < 0 || n > FD_SETSIZE || (t && (t->tv_sec < 0 || t->tv_usec < 0 || t->tv_usec >= 1000000)))
        return bad(EINVAL);
    int words = (n + 63) / 64, count = 0;
    struct pollfd few[32], *v = few;
    for (int fill = 0; fill < 2; fill++) {
        int k = 0;
        for (int i = 0; i < words; i++) {
            unsigned long a = r ? r->fds_bits[i] : 0, b = w ? w->fds_bits[i] : 0, c = e ? e->fds_bits[i] : 0;
            for (unsigned long all = a | b | c; all; all &= all - 1) {
                int bit = __builtin_ctzl(all), fd = i * 64 + bit;
                if (fd >= n)
                    break;
                if (fill) {
                    v[k].fd = fd;
                    v[k].events = (short)((a >> bit & 1 ? POLLIN : 0) | (b >> bit & 1 ? POLLOUT : 0));
                }
                k++;
            }
        }
        count = k;
        if (!fill && count > 32 && !(v = malloc((size_t)count * sizeof *v)))
            return bad(ENOMEM);
    }
    long long ms = t ? (long long)t->tv_sec * 1000 + (t->tv_usec + 999) / 1000 : -1;
    int rc = poll(v, (nfds_t)count, ms > 0x7fffffff ? 0x7fffffff : (int)ms);
    for (int i = 0; i < count && rc >= 0; i++)
        if (v[i].revents & POLLNVAL)
            rc = bad(EBADF);
    if (rc >= 0) {
        rc = 0;
        for (int i = 0; i < count; i++) {
            int fd = v[i].fd, got = v[i].revents;
            if (r && FD_ISSET(fd, r)) {
                if (got & (POLLIN | POLLHUP | POLLERR))
                    rc++;
                else
                    FD_CLR(fd, r);
            }
            if (w && FD_ISSET(fd, w)) {
                if (got & (POLLOUT | POLLERR))
                    rc++;
                else
                    FD_CLR(fd, w);
            }
            if (e)
                FD_CLR(fd, e);   /* (out-of-band data is not reported) */
        }
    }
    if (v != few)
        free(v);
    return rc;
}

int pselect(int n, fd_set *__restrict r, fd_set *__restrict w, fd_set *__restrict e, const struct timespec *__restrict t,
            const sigset_t *__restrict mask) {
    (void)mask;
    struct timeval tv;
    if (t)
        tv = (struct timeval){t->tv_sec, (t->tv_nsec + 999) / 1000};
    if (t && tv.tv_usec == 1000000)
        tv = (struct timeval){t->tv_sec + 1, 0};
    return select(n, r, w, e, t ? &tv : 0);
}

/* ---- Addresses ---- */

uint16_t htons(uint16_t v) { return __builtin_bswap16(v); }
uint16_t ntohs(uint16_t v) { return __builtin_bswap16(v); }
uint32_t htonl(uint32_t v) { return __builtin_bswap32(v); }
uint32_t ntohl(uint32_t v) { return __builtin_bswap32(v); }

/* a, a.b, a.b.c or a.b.c.d, each decimal, octal or hexadecimal. */
int inet_aton(const char *s, struct in_addr *out) {
    unsigned long part[4];
    int n = 0;
    for (;;) {
        char *end;
        if (!isdigit((unsigned char)*s))
            return 0;
        part[n++] = strtoul(s, &end, 0);
        s = end;
        if (*s != '.')
            break;
        if (n == 4)
            return 0;
        s++;
    }
    if (*s && !isspace((unsigned char)*s))
        return 0;
    uint32_t v = 0;
    for (int i = 0; i < n - 1; i++) {
        if (part[i] > 255)
            return 0;
        v |= (uint32_t)part[i] << (24 - 8 * i);
    }
    if (part[n - 1] > 0xffffffffUL >> (8 * (n - 1)))
        return 0;
    if (out)
        out->s_addr = htonl(v | (uint32_t)part[n - 1]);
    return 1;
}

in_addr_t inet_addr(const char *s) {
    struct in_addr a;
    return inet_aton(s, &a) ? a.s_addr : INADDR_NONE;
}

const char *inet_ntop(int af, const void *__restrict src, char *__restrict dst, socklen_t n) {
    char b[INET_ADDRSTRLEN];
    const unsigned char *a = src;
    if (af != AF_INET) {
        errno = EAFNOSUPPORT;
        return 0;
    }
    snprintf(b, sizeof b, "%d.%d.%d.%d", a[0], a[1], a[2], a[3]);
    if (strlen(b) >= n) {
        errno = ENOSPC;
        return 0;
    }
    return strcpy(dst, b);
}

int inet_pton(int af, const char *__restrict s, void *__restrict dst) {
    unsigned char out[4];
    if (af != AF_INET)
        return bad(EAFNOSUPPORT);
    for (int i = 0; i < 4; i++) {
        int v = 0, digits = 0;
        for (; isdigit((unsigned char)*s); s++, digits++) {
            if (digits && !v)
                return 0;   /* 010: octal elsewhere */
            v = v * 10 + *s - '0';
            if (v > 255)
                return 0;
        }
        if (!digits || *s != (i < 3 ? '.' : 0))
            return 0;
        s++;
        out[i] = (unsigned char)v;
    }
    memcpy(dst, out, 4);
    return 1;
}

/* What the functions with static results return: each thread's own. */
struct netdb {
    int herr;
    char text[INET_ADDRSTRLEN];
    struct hostent host;
    char hostname[256];
    unsigned char addrs[8][4];
    char *list[9];
    struct servent serv;
    char line[256];
    char *aliases[8];
};

static struct netdb *own(void) {
    struct _rs2_thread *t = _rs2_self();
    static struct netdb spare;
    if (!t->netdb)
        t->netdb = calloc(1, sizeof(struct netdb));
    return t->netdb ? t->netdb : &spare;
}

char *inet_ntoa(struct in_addr a) {
    struct netdb *d = own();
    return (char *)inet_ntop(AF_INET, &a, d->text, sizeof d->text);
}

/* ---- Names ---- */

int *__h_errno(void) { return &own()->herr; }

const char *hstrerror(int e) {
    switch (e) {
    case 0: return "No error";
    case HOST_NOT_FOUND: return "Unknown host";
    case TRY_AGAIN: return "Host name lookup failure";
    case NO_RECOVERY: return "Unknown server error";
    case NO_DATA: return "No address associated with name";
    }
    return "Unknown resolver error";
}

/* Up to 8 addresses; 0 or an h_errno value. */
static int resolve(const char *host, unsigned char addrs[8][4], ULONG *count) {
    struct in_addr a;
    if (inet_aton(host, &a) || (!strcasecmp(host, "localhost") && (a.s_addr = htonl(INADDR_LOOPBACK), 1))) {
        memcpy(addrs[0], &a, 4);
        *count = 1;
        return 0;
    }
    if (!*host || strlen(host) > 255)
        return HOST_NOT_FOUND;
    ULONG low[8];
    ULONG rc = net_resolve((const char *)LOW(host), low, 8, count);
    if (rc)
        return (int)rc;
    if (*count > 8)
        *count = 8;
    memcpy(addrs, low, *count * 4);
    return *count ? 0 : NO_DATA;
}

struct hostent *gethostbyname(const char *host) {
    struct netdb *d = own();
    ULONG n = 0;
    d->herr = resolve(host, d->addrs, &n);
    if (d->herr)
        return 0;
    strlcpy(d->hostname, host, sizeof d->hostname);
    for (ULONG i = 0; i < n; i++)
        d->list[i] = (char *)d->addrs[i];
    d->list[n] = 0;
    d->aliases[0] = 0;
    d->host = (struct hostent){d->hostname, d->aliases, AF_INET, 4, d->list};
    return &d->host;
}

struct hostent *gethostbyaddr(const void *a, socklen_t len, int af) {
    struct netdb *d = own();
    static const unsigned char loop[4] = {127, 0, 0, 1};
    if (af != AF_INET || len < 4 || memcmp(a, loop, 4)) {
        d->herr = HOST_NOT_FOUND;
        return 0;
    }
    return gethostbyname("localhost");
}

/* %ETC%\SERVICES: "name port/protocol alias... # comment". */
static struct servent *service(const char *want, int port, const char *proto) {
    struct netdb *d = own();
    char path[300];
    const char *etc = getenv("ETC");
    snprintf(path, sizeof path, "%s\\SERVICES", etc ? etc : "\\MPTN\\ETC");
    FILE *f = fopen(path, "r");
    struct servent *found = 0;
    while (f && !found && fgets(d->line, sizeof d->line, f)) {
        char *next, *p = d->line;
        p[strcspn(p, "#\r\n")] = 0;
        char *nm = strtok_r(p, " \t", &next), *num = nm ? strtok_r(0, " \t", &next) : 0, *slash = num ? strchr(num, '/') : 0;
        if (!slash)
            continue;
        *slash++ = 0;
        int k = 0, match = want && !strcasecmp(want, nm);
        while (k < 7 && (d->aliases[k] = strtok_r(0, " \t", &next)))
            match |= want && !strcasecmp(want, d->aliases[k]), k++;
        d->aliases[k] = 0;
        if (proto && strcasecmp(proto, slash))
            continue;
        if (want ? match : atoi(num) == port) {
            d->serv = (struct servent){nm, d->aliases, htons((uint16_t)atoi(num)), slash};
            found = &d->serv;
        }
    }
    if (f)
        fclose(f);
    return found;
}

struct servent *getservbyname(const char *n, const char *proto) { return service(n, 0, proto); }
struct servent *getservbyport(int port, const char *proto) { return service(0, ntohs((uint16_t)port), proto); }

static char *no_aliases[1];
static struct protoent protos[] = {
    {"ip", no_aliases, IPPROTO_IP}, {"icmp", no_aliases, IPPROTO_ICMP}, {"tcp", no_aliases, IPPROTO_TCP}, {"udp", no_aliases, IPPROTO_UDP}};

struct protoent *getprotobyname(const char *n) {
    for (size_t i = 0; i < sizeof protos / sizeof protos[0]; i++)
        if (!strcasecmp(protos[i].p_name, n))
            return &protos[i];
    return 0;
}

struct protoent *getprotobynumber(int n) {
    for (size_t i = 0; i < sizeof protos / sizeof protos[0]; i++)
        if (protos[i].p_proto == n)
            return &protos[i];
    return 0;
}

struct info {
    struct addrinfo ai;   /* first: freeaddrinfo frees this */
    struct sockaddr_in in;
    char name[];
};

int getaddrinfo(const char *__restrict node, const char *__restrict serv, const struct addrinfo *__restrict hints, struct addrinfo **__restrict res) {
    static const struct addrinfo none;
    const struct addrinfo *h = hints ? hints : &none;
    unsigned char addrs[8][4] = {{127, 0, 0, 1}};
    ULONG n = 1;
    if (h->ai_family != AF_UNSPEC && h->ai_family != AF_INET)
        return EAI_FAMILY;
    if (h->ai_socktype < 0 || h->ai_socktype > SOCK_RAW)
        return EAI_SOCKTYPE;
    if (!node && !serv)
        return EAI_NONAME;
    int port = 0;
    if (serv && *serv) {
        char *end;
        unsigned long v = strtoul(serv, &end, 10);
        if (isdigit((unsigned char)*serv) && !*end) {
            if (v > 65535)
                return EAI_SERVICE;
            port = (int)v;
        } else {
            struct servent *s = 0;
            if (!(h->ai_flags & AI_NUMERICSERV))
                s = getservbyname(serv, h->ai_socktype == SOCK_DGRAM ? "udp" : h->ai_socktype == SOCK_STREAM ? "tcp" : 0);
            if (!s)
                return EAI_SERVICE;
            port = ntohs((uint16_t)s->s_port);
        }
    }
    if (!node) {
        if (h->ai_flags & AI_PASSIVE)
            memset(addrs[0], 0, 4);
    } else if (h->ai_flags & AI_NUMERICHOST) {
        if (!inet_aton(node, (struct in_addr *)addrs[0]))
            return EAI_NONAME;
    } else {
        int e = resolve(node, addrs, &n);
        if (e)
            return e == TRY_AGAIN ? EAI_AGAIN : e == NO_RECOVERY ? EAI_FAIL : EAI_NONAME;
    }
    struct addrinfo *head = 0, **tail = &head;
    for (ULONG i = 0; i < n; i++)
        for (int t = h->ai_socktype ? h->ai_socktype : SOCK_STREAM; t <= (h->ai_socktype ? h->ai_socktype : SOCK_DGRAM); t++) {
            int canon = !head && (h->ai_flags & AI_CANONNAME) && node;
            struct info *b = calloc(1, sizeof *b + (canon ? strlen(node) + 1 : 0));
            if (!b) {
                freeaddrinfo(head);
                return EAI_MEMORY;
            }
            b->in.sin_family = AF_INET;
            b->in.sin_port = htons((uint16_t)port);
            memcpy(&b->in.sin_addr, addrs[i], 4);
            b->ai.ai_family = AF_INET;
            b->ai.ai_socktype = t;
            b->ai.ai_protocol = h->ai_protocol ? h->ai_protocol : t == SOCK_STREAM ? IPPROTO_TCP : t == SOCK_DGRAM ? IPPROTO_UDP : 0;
            b->ai.ai_addrlen = sizeof b->in;
            b->ai.ai_addr = (struct sockaddr *)&b->in;
            if (canon)
                b->ai.ai_canonname = strcpy(b->name, node);
            *tail = &b->ai;
            tail = &b->ai.ai_next;
        }
    *res = head;
    return 0;
}

void freeaddrinfo(struct addrinfo *a) {
    while (a) {
        struct addrinfo *next = a->ai_next;
        free(a);
        a = next;
    }
}

const char *gai_strerror(int e) {
    switch (e) {
    case 0: return "No error";
    case EAI_BADFLAGS: return "Bad value for ai_flags";
    case EAI_NONAME: return "Name or service not known";
    case EAI_AGAIN: return "Temporary failure in name resolution";
    case EAI_FAIL: return "Failure in name resolution";
    case EAI_FAMILY: return "Address family not supported";
    case EAI_SOCKTYPE: return "Socket type not supported";
    case EAI_SERVICE: return "Service not known";
    case EAI_MEMORY: return "Not enough memory";
    case EAI_SYSTEM: return "System error";
    case EAI_OVERFLOW: return "Buffer too small";
    }
    return "Unknown error";
}

int getnameinfo(const struct sockaddr *__restrict a, socklen_t len, char *__restrict host, socklen_t hn, char *__restrict serv, socklen_t sn, int flags) {
    const struct sockaddr_in *in = (const struct sockaddr_in *)a;
    if (len < 8 || a->sa_family != AF_INET)
        return EAI_FAMILY;
    if (host && hn) {
        int local = !(flags & NI_NUMERICHOST) && in->sin_addr.s_addr == htonl(INADDR_LOOPBACK);
        if (!local && (flags & NI_NAMEREQD))
            return EAI_NONAME;
        if (local ? strlcpy(host, "localhost", hn) >= hn : !inet_ntop(AF_INET, &in->sin_addr, host, hn))
            return EAI_OVERFLOW;
    }
    if (serv && sn) {
        struct servent *s = flags & NI_NUMERICSERV ? 0 : getservbyport(in->sin_port, flags & NI_DGRAM ? "udp" : "tcp");
        if ((s ? (socklen_t)strlcpy(serv, s->s_name, sn) : (socklen_t)snprintf(serv, sn, "%d", ntohs(in->sin_port))) >= sn)
            return EAI_OVERFLOW;
    }
    return 0;
}

/* Interfaces have numbers for IPv6's scopes, which are not here: the loopback
 * interface is 1 and lan0, lan1... follow. */
unsigned if_nametoindex(const char *name) {
    if (!strcmp(name, "lo") || !strcmp(name, "lo0"))
        return 1;
    if (!strncmp(name, "lan", 3) && name[3] >= '0' && name[3] <= '9' && !name[4])
        return 2 + (name[3] - '0');
    errno = ENXIO;
    return 0;
}

char *if_indextoname(unsigned i, char *name) {
    if (i < 1 || i > 11) {
        errno = ENXIO;
        return 0;
    }
    strcpy(name, "lo");
    if (i > 1) {
        strcpy(name, "lan0");
        name[3] += i - 2;
    }
    return name;
}
