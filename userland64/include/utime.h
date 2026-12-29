/* utime.h: a file's times in seconds. */
#ifndef _UTIME_H
#define _UTIME_H
#include <_rs2libc.h>
#include <sys/types.h>
_RS2_BEGIN

struct utimbuf {
    time_t actime, modtime;
};
int utime(const char *, const struct utimbuf *);

_RS2_END
#endif
