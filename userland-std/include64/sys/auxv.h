/* <sys/auxv.h>: there is no auxiliary vector; getauxval always says 0. */
#ifndef _RS2STD_SYS_AUXV_H
#define _RS2STD_SYS_AUXV_H
#include <sys/types.h>
#define AT_PAGESZ 6
#define AT_HWCAP 16
#define AT_HWCAP2 26
_RS2_BEGIN
unsigned long getauxval(unsigned long);
_RS2_END
#endif
