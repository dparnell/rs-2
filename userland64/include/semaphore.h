#ifndef _SEMAPHORE_H
#define _SEMAPHORE_H
#include <time.h>
#ifdef __cplusplus
extern "C" {
#endif

/* Between the threads of a process; no named ones. */
typedef struct { volatile unsigned count; } sem_t;
#define SEM_VALUE_MAX 0x7fffffff

int sem_init(sem_t *, int, unsigned);
int sem_destroy(sem_t *);
int sem_wait(sem_t *);
int sem_trywait(sem_t *);
int sem_timedwait(sem_t *__restrict, const struct timespec *__restrict);
int sem_post(sem_t *);
int sem_getvalue(sem_t *__restrict, int *__restrict);

#ifdef __cplusplus
}
#endif
#endif
