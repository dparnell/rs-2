/* <sys/select.h>: rs2libc has poll, not select (socket descriptors are above FD_SETSIZE). */
#ifndef _RS2STD_SYS_SELECT_H
#define _RS2STD_SYS_SELECT_H
#include <sys/time.h>
_RS2_BEGIN
#define FD_SETSIZE 1024
typedef struct { unsigned long __bits[16]; } fd_set;
#define FD_ZERO(s) ((void)__builtin_memset((s), 0, sizeof(fd_set)))
_RS2_END
#endif
