/* <sys/prctl.h>: only PR_SET_NAME succeeds (and does nothing). */
#ifndef _RS2STD_SYS_PRCTL_H
#define _RS2STD_SYS_PRCTL_H
#include <sys/types.h>
#define PR_SET_NAME 15
#define PR_GET_NAME 16
_RS2_BEGIN
int prctl(int, ...);
_RS2_END
#endif
