/* <dlfcn.h>: rs2libc's. RTLD_DEFAULT and RTLD_NEXT find nothing of the C
 * library's; dladdr gives the program's name only. */
#ifndef _RS2STD_DLFCN_H
#define _RS2STD_DLFCN_H
#include <sys/types.h>
#define RTLD_LAZY 1
#define RTLD_NOW 2
#define RTLD_NOLOAD 4
#define RTLD_GLOBAL 0x100
#define RTLD_LOCAL 0
#define RTLD_DEFAULT ((void *)0)
#define RTLD_NEXT ((void *)-1l)
_RS2_BEGIN
typedef struct {
    const char *dli_fname;
    void *dli_fbase;
    const char *dli_sname;
    void *dli_saddr;
} Dl_info;
void *dlopen(const char *, int);
void *dlsym(void *__restrict, const char *__restrict);
int dlclose(void *);
char *dlerror(void);
int dladdr(const void *, Dl_info *);
_RS2_END
#endif
