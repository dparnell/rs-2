#ifndef _SYS_TIMES_H
#define _SYS_TIMES_H
#include "../time.h"
_RS2_BEGIN
struct tms {
    clock_t tms_utime, tms_stime, tms_cutime, tms_cstime;
};
/* In CLOCKS_PER_SEC (sysconf(_SC_CLK_TCK)). As clock(), tms_utime is the
 * time since the program started; the others are 0. */
clock_t times(struct tms *);
_RS2_END
#endif
