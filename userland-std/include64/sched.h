/* <sched.h> with rs2libc's (glibc's x86-64) values and layouts. */
#ifndef _RS2STD_SCHED_H
#define _RS2STD_SCHED_H
#include <sys/types.h>
_RS2_BEGIN
typedef struct { unsigned long __bits[16]; } cpu_set_t;
struct sched_param { int sched_priority; };
#define SCHED_OTHER 0
#define SCHED_FIFO 1
#define SCHED_RR 2
#define CPU_SETSIZE 1024
#define CPU_ZERO(s) ((void)__builtin_memset((s), 0, sizeof(cpu_set_t)))
#define CPU_SET(c, s) ((void)((s)->__bits[(c) / 64] |= 1UL << ((c) % 64)))
#define CPU_CLR(c, s) ((void)((s)->__bits[(c) / 64] &= ~(1UL << ((c) % 64))))
#define CPU_ISSET(c, s) (((s)->__bits[(c) / 64] >> ((c) % 64)) & 1)
static __inline int __rs2_cpu_count(const cpu_set_t *s) {
    int n = 0;
    for (int i = 0; i < 16; i++)
        n += __builtin_popcountl(s->__bits[i]);
    return n;
}
#define CPU_COUNT(s) __rs2_cpu_count(s)
int sched_yield(void);
int sched_getaffinity(pid_t, size_t, cpu_set_t *);
_RS2_END
#endif
