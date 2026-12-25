#ifndef _ARPA_INET_H
#define _ARPA_INET_H
#include <netinet/in.h>
_RS2_BEGIN
in_addr_t inet_addr(const char *);
int inet_aton(const char *, struct in_addr *);
char *inet_ntoa(struct in_addr);
/* AF_INET only (EAFNOSUPPORT). */
int inet_pton(int, const char *__restrict, void *__restrict);
const char *inet_ntop(int, const void *__restrict, char *__restrict, socklen_t);
_RS2_END
#endif
