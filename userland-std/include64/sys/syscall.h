/* <sys/syscall.h>: the system calls rs2libc's syscall() knows. */
#ifndef _RS2STD_SYS_SYSCALL_H
#define _RS2STD_SYS_SYSCALL_H
#include <unistd.h>
#define __NR_gettid 186
#define __NR_futex 202
#define __NR_getrandom 318
#define SYS_gettid __NR_gettid
#define SYS_futex __NR_futex
#define SYS_getrandom __NR_getrandom
#endif
