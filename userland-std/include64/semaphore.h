/* <semaphore.h> with rs2libc's (glibc's x86-64) values and layouts. */
#ifndef _RS2STD_SEMAPHORE_H
#define _RS2STD_SEMAPHORE_H
#include <sys/types.h>
#include <time.h>
_RS2_BEGIN
typedef union { char __size[32]; long __align; } sem_t;
#define SEM_VALUE_MAX 0x7fffffff
int sem_init(sem_t *, int, unsigned);
int sem_destroy(sem_t *);
int sem_post(sem_t *);
int sem_wait(sem_t *);
int sem_trywait(sem_t *);
int sem_timedwait(sem_t *__restrict, const struct timespec *__restrict);
int sem_getvalue(sem_t *__restrict, int *__restrict);
_RS2_END
#endif
