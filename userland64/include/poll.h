#ifndef _POLL_H
#define _POLL_H
#include <sys/types.h>
_RS2_BEGIN
#define POLLIN 0x001
#define POLLPRI 0x002
#define POLLOUT 0x004
#define POLLERR 0x008
#define POLLHUP 0x010
#define POLLNVAL 0x020
#define POLLRDNORM 0x040
#define POLLRDBAND 0x080
#define POLLWRNORM 0x100
#define POLLWRBAND 0x200
typedef unsigned long nfds_t;
struct pollfd {
    int fd;
    short events, revents;
};
/* Files are always ready; pipes, sockets and named pipes are when a read
 * or a write would not wait. A descriptor that is not open gets POLLNVAL;
 * negative ones are skipped. */
int poll(struct pollfd *, nfds_t, int);
/* ppoll: poll with a timespec (NULL: wait forever); the signal mask is
 * ignored. */
struct timespec;
int ppoll(struct pollfd *, nfds_t, const struct timespec *, const void *);
_RS2_END
#endif
