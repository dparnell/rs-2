/* <sys/random.h> */
#ifndef _RS2STD_SYS_RANDOM_H
#define _RS2STD_SYS_RANDOM_H
#include <sys/types.h>
#define GRND_NONBLOCK 1
#define GRND_RANDOM 2
_RS2_BEGIN
ssize_t getrandom(void *, size_t, unsigned);
int getentropy(void *, size_t);
_RS2_END
#endif
