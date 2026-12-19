/* <sys/statvfs.h> with rs2libc's (glibc's x86-64) values and layouts. */
#ifndef _RS2STD_SYS_STATVFS_H
#define _RS2STD_SYS_STATVFS_H
#include <sys/types.h>
_RS2_BEGIN
struct statvfs {
    unsigned long f_bsize, f_frsize;
    fsblkcnt_t f_blocks, f_bfree, f_bavail;
    fsfilcnt_t f_files, f_ffree, f_favail;
    unsigned long f_fsid, f_flag, f_namemax;
    int __f_spare[6];
};
#define ST_RDONLY 1
int fstatvfs(int, struct statvfs *);
int statvfs(const char *__restrict, struct statvfs *__restrict);
_RS2_END
#endif
