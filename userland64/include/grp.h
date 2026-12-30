/* grp.h: there is one group, 0, with the user in it. */
#ifndef _GRP_H
#define _GRP_H
#include <sys/types.h>
_RS2_BEGIN
struct group {
    char *gr_name, *gr_passwd;
    gid_t gr_gid;
    char **gr_mem;
};
struct group *getgrgid(gid_t);
struct group *getgrnam(const char *);
void setgrent(void);
void endgrent(void);
struct group *getgrent(void);
_RS2_END
#endif
