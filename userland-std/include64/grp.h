/* grp.h: groups, of which rs2 has none: there is only the structure. */
#ifndef _GRP_H
#define _GRP_H

#include <sys/types.h>

struct group {
    char *gr_name;
    char *gr_passwd;
    gid_t gr_gid;
    char **gr_mem;
};

/* No group has a name. */
static __inline__ struct group *getgrgid(gid_t gid)
{
    (void)gid;
    return 0;
}

#endif
