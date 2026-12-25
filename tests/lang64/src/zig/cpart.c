#include <stdio.h>
#include <pthread.h>
static __thread int t = 3;
int twice(int x) { t += x; printf("C: %d on OS/2? %d\n", t, __RS2__); return 2 * x; }
