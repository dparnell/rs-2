#ifndef _SYS_SELECT_H
#define _SYS_SELECT_H
#include <sys/types.h>
#include <sys/time.h>
#include <time.h>
#include <signal.h>
_RS2_BEGIN
/* Room for sockets, whose descriptors start at 0x8000. */
#define FD_SETSIZE 0x9000
typedef struct {
    unsigned long fds_bits[FD_SETSIZE / 64];
} fd_set;
#define FD_SET(d, s) ((void)((s)->fds_bits[(unsigned)(d) / 64] |= 1UL << ((unsigned)(d) % 64)))
#define FD_CLR(d, s) ((void)((s)->fds_bits[(unsigned)(d) / 64] &= ~(1UL << ((unsigned)(d) % 64))))
#define FD_ISSET(d, s) ((int)((s)->fds_bits[(unsigned)(d) / 64] >> ((unsigned)(d) % 64) & 1))
#define FD_ZERO(s) ((void)__builtin_memset((s), 0, sizeof(fd_set)))
int select(int, fd_set *__restrict, fd_set *__restrict, fd_set *__restrict, struct timeval *__restrict);
int pselect(int, fd_set *__restrict, fd_set *__restrict, fd_set *__restrict, const struct timespec *__restrict, const sigset_t *__restrict);
_RS2_END
#endif
