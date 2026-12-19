/* <unistd.h>: LIBC64's, and what rs2libc has besides. */
#ifndef _RS2STD_UNISTD_H
#define _RS2STD_UNISTD_H
#include_next <unistd.h>
#include <sys/types.h>
#define _SC_CLK_TCK 2
#define _SC_PAGE_SIZE _SC_PAGESIZE
_RS2_BEGIN
int pipe2(int[2], int);
int dup3(int, int, int);
int fdatasync(int);
int fchdir(int);
int unlinkat(int, const char *, int);
pid_t gettid(void);
long syscall(long, ...);
_RS2_END
#endif
