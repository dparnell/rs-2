/* SQLite built into REGISTRY.DLL: malloc and friends are in src/sqlite.rs. */
#include <stddef.h>
void *malloc(size_t n);
void *realloc(void *p, size_t n);
void free(void *p);
