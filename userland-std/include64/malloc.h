/* <malloc.h>: LIBC64's, and memalign. */
#ifndef _RS2STD_MALLOC_H
#define _RS2STD_MALLOC_H
#include_next <malloc.h>
_RS2_BEGIN
void *memalign(size_t, size_t);
_RS2_END
#endif
