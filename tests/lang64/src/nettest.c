/* The C library's sockets, poll and select (docs/LIBC64.md, "Sockets"),
 * against each other through 127.0.0.1. Prints what fails; "passed". */
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>

static int bad, count;
#define CHECK(e) (count++, (e) ? (void)0 : (void)(bad++, printf("line %d: %s (errno %d: %s)\n", __LINE__, #e, errno, strerror(errno))))

static long ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static void *late(void *fd) {
    usleep(200000);
    write(*(int *)fd, "late", 4);
    return 0;
}

#define BIG (8 << 20)
static void *pour(void *fd) {
    char *b = malloc(BIG);
    for (int i = 0; i < BIG; i++)
        b[i] = (char)(i * 7 >> 3);
    for (size_t n = 0; n < BIG;) {
        ssize_t r = send(*(int *)fd, b + n, BIG - n, 0);
        if (r <= 0)
            break;
        n += (size_t)r;
    }
    shutdown(*(int *)fd, SHUT_WR);
    free(b);
    return 0;
}

int main(void) {
    char b[256];
    struct sockaddr_in a = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)}, p;
    socklen_t n = sizeof a;
    int on = 1, v;

    int l = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(l >= 0x8000);
    CHECK(!setsockopt(l, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on));
    CHECK(!bind(l, (void *)&a, sizeof a) && !listen(l, 5) && !getsockname(l, (void *)&a, &n) && a.sin_port && n == sizeof a);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    struct pollfd pf[3] = {{l, POLLIN, 0}, {-1, POLLIN, 0}, {999, POLLIN, 0}};
    CHECK(poll(pf, 2, 0) == 0);
    CHECK(!connect(c, (void *)&a, sizeof a));
    CHECK(poll(pf, 3, 1000) == 2 && pf[0].revents == POLLIN && pf[1].revents == 0 && pf[2].revents == POLLNVAL);
    n = sizeof p;
    int s = accept(l, (void *)&p, &n);
    CHECK(s >= 0 && p.sin_addr.s_addr == htonl(INADDR_LOOPBACK) && p.sin_port);

    CHECK(write(c, "hello", 5) == 5 && read(s, b, sizeof b) == 5 && !memcmp(b, "hello", 5));
    struct iovec iov[3] = {{"ab", 2}, {"", 0}, {"cde", 3}}, in[2] = {{b, 3}, {b + 10, 50}};
    CHECK(writev(s, iov, 3) == 5 && readv(c, in, 2) == 5 && !memcmp(b, "abc", 3) && !memcmp(b + 10, "de", 2));
    CHECK(send(c, "x", 1, MSG_NOSIGNAL) == 1 && recv(s, b, 1, MSG_PEEK) == 1 && !ioctl(s, FIONREAD, &v) && v == 1 && recv(s, b, 9, 0) == 1);
    CHECK(recv(s, b, 1, MSG_DONTWAIT) == -1 && errno == EAGAIN);

    /* Modes, duplicates, what a socket is. */
    CHECK(!(fcntl(s, F_GETFL) & O_NONBLOCK) && !fcntl(s, F_SETFL, O_NONBLOCK) && (fcntl(s, F_GETFL) & O_NONBLOCK));
    CHECK(read(s, b, 1) == -1 && errno == EWOULDBLOCK);
    CHECK(!fcntl(s, F_SETFL, 0));
    struct stat st;
    CHECK(!fstat(s, &st) && S_ISSOCK(st.st_mode) && !isatty(s) && lseek(s, 0, SEEK_SET) == -1 && errno == ESPIPE);
    int d = dup(s);
    CHECK(d >= 0 && d != s && !close(s) && read(s, b, 1) == -1 && errno == EBADF);
    CHECK(write(c, "dup", 3) == 3 && read(d, b, 9) == 3);
    s = d;
    CHECK(recv(1, b, 1, 0) == -1 && errno == ENOTSOCK);

    /* Time limits. */
    struct timeval tv = {0, 100000}, tg = {0, 0};
    n = sizeof tg;
    CHECK(!setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv) && !getsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tg, &n) && tg.tv_sec == 0 && tg.tv_usec >= 90000);
    long t = ms();
    CHECK(read(s, b, 1) == -1 && errno == EAGAIN);
    CHECK(ms() - t >= 80 && ms() - t < 2000);
    n = sizeof v;
    CHECK(!getsockopt(s, SOL_SOCKET, SO_TYPE, &v, &n) && v == SOCK_STREAM && n == 4);
    CHECK(!setsockopt(s, IPPROTO_TCP, TCP_NODELAY, &on, sizeof on));

    /* select, with something that comes later. */
    pthread_t th;
    fd_set r, w;
    FD_ZERO(&r), FD_ZERO(&w);
    FD_SET(s, &r), FD_SET(l, &r), FD_SET(c, &w);
    tv = (struct timeval){5, 0};
    CHECK(select(c > l ? (c > s ? c : s) + 1 : (l > s ? l : s) + 1, &r, &w, 0, &tv) == 1 && FD_ISSET(c, &w) && !FD_ISSET(s, &r) && !FD_ISSET(l, &r));
    pthread_create(&th, 0, late, &c);
    FD_ZERO(&r), FD_SET(s, &r);
    t = ms();
    CHECK(select(s + 1, &r, 0, 0, &tv) == 1 && FD_ISSET(s, &r) && ms() - t < 3000);
    CHECK(read(s, b, 9) == 4);
    pthread_join(th, 0);
    FD_ZERO(&r), FD_SET(s, &r);
    tv = (struct timeval){0, 50000};
    CHECK(select(s + 1, &r, 0, 0, &tv) == 0 && !FD_ISSET(s, &r));

    /* Much data, and the end of it. */
    pthread_create(&th, 0, pour, &c);
    char *big = malloc(65536);
    size_t total = 0;
    int same = 1;
    for (ssize_t k; (k = read(s, big, 65536)) > 0; total += (size_t)k)
        for (ssize_t i = 0; i < k; i++)
            same &= big[i] == (char)((int)(total + (size_t)i) * 7 >> 3);
    pthread_join(th, 0);
    CHECK(total == BIG && same);
    CHECK(!close(s) && !close(c) && close(c) == -1 && errno == EBADF);

    /* Nobody listens; a connection that does not wait. */
    CHECK(!close(l));
    c = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(connect(c, (void *)&a, sizeof a) == -1 && errno == ECONNREFUSED);
    close(c);
    c = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    int rc = connect(c, (void *)&a, sizeof a);
    CHECK(rc == -1 && (errno == EINPROGRESS || errno == ECONNREFUSED));
    if (errno == EINPROGRESS) {
        struct pollfd q = {c, POLLOUT, 0};
        n = sizeof v;
        CHECK(poll(&q, 1, 5000) == 1 && !getsockopt(c, SOL_SOCKET, SO_ERROR, &v, &n) && v == ECONNREFUSED);
    }
    close(c);

    /* Datagrams. */
    int u1 = socket(AF_INET, SOCK_DGRAM, 0), u2 = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in ua = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)}, ub = ua;
    n = sizeof ua;
    CHECK(!bind(u1, (void *)&ua, n) && !getsockname(u1, (void *)&ua, &n) && !bind(u2, (void *)&ub, n) && !getsockname(u2, (void *)&ub, &n));
    CHECK(sendto(u2, "one", 3, 0, (void *)&ua, sizeof ua) == 3 && sendto(u2, "two", 3, 0, (void *)&ua, sizeof ua) == 3);
    struct msghdr m = {.msg_name = &p, .msg_namelen = sizeof p, .msg_iov = (struct iovec[]){{b, 1}, {b + 1, 9}}, .msg_iovlen = 2};
    CHECK(recvmsg(u1, &m, 0) == 3 && !memcmp(b, "one", 3) && p.sin_port == ub.sin_port);
    CHECK(recvfrom(u1, b, 9, 0, (void *)&p, &n) == 3 && !memcmp(b, "two", 3));
    close(u1), close(u2);

    /* Pairs, and pipes that do not wait. */
    int sv[2], pi[2];
    CHECK(!socketpair(AF_UNIX, SOCK_STREAM, 0, sv) && write(sv[0], "1", 1) == 1 && read(sv[1], b, 2) == 1);
    close(sv[0]);
    CHECK(read(sv[1], b, 1) == 0);
    close(sv[1]);
    CHECK(!pipe(pi));
    struct pollfd q[2] = {{pi[0], POLLIN, 0}, {pi[1], POLLOUT, 0}};
    CHECK(poll(q, 2, 0) == 1 && q[1].revents == POLLOUT);
    CHECK(!fcntl(pi[0], F_SETFL, O_NONBLOCK) && read(pi[0], b, 1) == -1 && errno == EAGAIN);
    CHECK(write(pi[1], "p", 1) == 1 && poll(q, 1, 1000) == 1 && read(pi[0], b, 1) == 1);
    close(pi[1]);
    CHECK(poll(q, 1, 1000) == 1 && (q[0].revents & (POLLHUP | POLLIN)) && read(pi[0], b, 1) == 0);
    close(pi[0]);

    /* Addresses and names. */
    struct in_addr ia;
    CHECK(inet_aton("10.1.2", &ia) && ia.s_addr == htonl(0x0a010002) && !inet_aton("1.2.3.4.5", &ia) && !inet_aton("256.1.1.1", &ia));
    CHECK(inet_pton(AF_INET, "192.168.1.20", &ia) == 1 && !strcmp(inet_ntoa(ia), "192.168.1.20") && inet_pton(AF_INET, "1.2.3", &ia) == 0);
    CHECK(inet_addr("255.255.255.255") == INADDR_NONE && ntohs(htons(80)) == 80);
    struct addrinfo *ai, h = {.ai_socktype = SOCK_STREAM};
    CHECK(!getaddrinfo("localhost", "ftp", &h, &ai) && ai && !ai->ai_next && ((struct sockaddr_in *)ai->ai_addr)->sin_port == htons(21));
    CHECK(!getnameinfo(ai->ai_addr, ai->ai_addrlen, b, sizeof b, b + 100, 32, 0) && !strcmp(b, "localhost") && !strcmp(b + 100, "ftp"));
    freeaddrinfo(ai);
    CHECK(getaddrinfo("no such host.invalid", "80", &h, &ai) != 0 && getaddrinfo("1.2.3.4", "nothing-like-it", &h, &ai) == EAI_SERVICE);
    CHECK(getservbyname("telnet", "tcp") && getservbyport(htons(25), "tcp") && !strcmp(getservbyport(htons(25), "tcp")->s_name, "smtp"));
    CHECK(gethostbyname("127.0.0.1") && getprotobyname("tcp")->p_proto == 6);

    printf(bad ? "nettest: %d of %d failed\n" : "nettest: %d of %d checks failed: passed\n", bad, count);
    return bad != 0;
}
