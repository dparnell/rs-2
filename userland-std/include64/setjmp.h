/* <setjmp.h>: LIBC64's, and the sig- functions (there are no masks). */
#ifndef _RS2STD_SETJMP_H
#define _RS2STD_SETJMP_H
#include_next <setjmp.h>
typedef jmp_buf sigjmp_buf;
#define sigsetjmp(buf, mask) ((void)(mask), setjmp(buf))
#define siglongjmp longjmp
#endif
