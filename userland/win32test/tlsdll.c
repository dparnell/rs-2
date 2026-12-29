/* TLS32.DLL and TLS64.DLL: a DLL with thread-local data (its .tls
 * section; mingw's __thread does not use one), loaded by KERN32's test
 * when it has another thread already. */
#include <windows.h>
#include <intrin.h>

extern ULONG _tls_index;
extern char *_tls_start;
__attribute__((section(".tls$MMM"))) int value = 1234;

/* The running thread's `value`, or NULL if it has no block. */
__declspec(dllexport) int *TlsValue(void)
{
#ifdef _WIN64
    char **blocks = (char **)__readgsqword(0x58);
#else
    char **blocks = (char **)__readfsdword(0x2c);
#endif
    char *b = blocks ? blocks[_tls_index] : 0;
    return b ? (int *)(b + ((char *)&value - (char *)&_tls_start)) : 0;
}
