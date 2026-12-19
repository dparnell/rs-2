/* <nl_types.h>: there are no message catalogues. */
#ifndef _RS2STD_NL_TYPES_H
#define _RS2STD_NL_TYPES_H
typedef void *nl_catd;
typedef int nl_item;
#define NL_SETD 1
#define NL_CAT_LOCALE 1
static __inline nl_catd catopen(const char *n, int f) { (void)n; (void)f; return (nl_catd)-1; }
static __inline char *catgets(nl_catd c, int s, int m, const char *d) { (void)c; (void)s; (void)m; return (char *)d; }
static __inline int catclose(nl_catd c) { (void)c; return 0; }
#endif
