#ifndef _NET_IF_H
#define _NET_IF_H
#include <sys/types.h>
_RS2_BEGIN
#define IF_NAMESIZE 16
#define IFNAMSIZ IF_NAMESIZE
unsigned if_nametoindex(const char *);
char *if_indextoname(unsigned, char *);
_RS2_END
#endif
