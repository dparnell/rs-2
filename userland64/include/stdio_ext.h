/* stdio_ext.h: what gnulib and others ask of a stream's insides. */
#ifndef _STDIO_EXT_H
#define _STDIO_EXT_H
#include <stdio.h>
_RS2_BEGIN

size_t __fpending(FILE *);   /* bytes written and not flushed */
void __fseterr(FILE *);      /* sets what ferror returns */
int __freading(FILE *);
int __fwriting(FILE *);
void __fpurge(FILE *);

_RS2_END
#endif
