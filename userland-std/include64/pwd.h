/* <pwd.h> with rs2libc's (glibc's x86-64) values and layouts. */
#ifndef _RS2STD_PWD_H
#define _RS2STD_PWD_H
#include <sys/types.h>
_RS2_BEGIN
struct passwd {
    char *pw_name, *pw_passwd;
    uid_t pw_uid;
    gid_t pw_gid;
    char *pw_gecos, *pw_dir, *pw_shell;
};
/* There are no users: not found. */
struct passwd *getpwuid(uid_t);
struct passwd *getpwnam(const char *);
int getpwuid_r(uid_t, struct passwd *, char *, size_t, struct passwd **);
_RS2_END
#endif
