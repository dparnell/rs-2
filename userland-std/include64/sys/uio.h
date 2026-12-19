/* <sys/uio.h> with rs2libc's (glibc's x86-64) values and layouts. */
#ifndef _RS2STD_SYS_UIO_H
#define _RS2STD_SYS_UIO_H
#include <sys/types.h>
_RS2_BEGIN
struct iovec { void *iov_base; size_t iov_len; };
ssize_t readv(int, const struct iovec *, int);
ssize_t writev(int, const struct iovec *, int);
_RS2_END
#endif
