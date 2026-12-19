/* <sys/utsname.h> with rs2libc's (glibc's x86-64) values and layouts. */
#ifndef _RS2STD_SYS_UTSNAME_H
#define _RS2STD_SYS_UTSNAME_H
#include "_rs2libc.h"
_RS2_BEGIN
struct utsname {
    char sysname[65], nodename[65], release[65], version[65], machine[65], domainname[65];
};
int uname(struct utsname *);
_RS2_END
#endif
