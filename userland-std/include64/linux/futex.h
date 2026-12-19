/* <linux/futex.h>: the operations rs2libc's syscall(SYS_futex) knows. */
#ifndef _RS2STD_LINUX_FUTEX_H
#define _RS2STD_LINUX_FUTEX_H
#define FUTEX_WAIT 0
#define FUTEX_WAKE 1
#define FUTEX_WAIT_BITSET 9
#define FUTEX_WAKE_BITSET 10
#define FUTEX_PRIVATE_FLAG 128
#define FUTEX_BITSET_MATCH_ANY 0xffffffffu
#endif
