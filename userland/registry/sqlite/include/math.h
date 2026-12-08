/* SQLite built into REGISTRY.DLL: the few math calls it makes are builtins. */
#define INFINITY __builtin_inf()
#define NAN __builtin_nan("")
#define fabs __builtin_fabs
#define isnan __builtin_isnan
#define isinf __builtin_isinf
