#ifndef _SYS_SYSMACROS_H
#define _SYS_SYSMACROS_H
#include <sys/types.h>
/* Device numbers as Linux's glibc encodes them. */
#define major(d) ((unsigned int)((((unsigned long long)(d) >> 32) & 0xfffff000u) | (((unsigned long long)(d) >> 8) & 0x00000fffu)))
#define minor(d) ((unsigned int)((((unsigned long long)(d) >> 12) & 0xffffff00u) | ((unsigned long long)(d) & 0x000000ffu)))
#define makedev(ma, mi) \
    ((dev_t)((((unsigned long long)(ma) & 0x00000fffu) << 8) | (((unsigned long long)(ma) & 0xfffff000u) << 32) | \
             (((unsigned long long)(mi) & 0x000000ffu) << 0) | (((unsigned long long)(mi) & 0xffffff00u) << 12)))
#endif
