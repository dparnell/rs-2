// The 64-bit API by name: imports, DosQueryProcAddr and dlsym find the
// same entry as the headers' ordinals.
#include <dlfcn.h>
#include <os2.h>
#include <stdio.h>
#include <string.h>

extern APIRET sleep_by_name(ULONG) __asm__("DOSCALLS.DosSleep");
extern APIRET queue_by_name(PHQUEUE, ULONG, PCSZ) __asm__("DOSCALLS.DosCreateQueue");

static int failures;
static void check(const char *what, int ok) {
    if (!ok) failures++;
    printf("%s %s\n", ok ? "ok  " : "FAIL", what);
}

int main(void) {
    HMODULE h = 0;
    // (volatile: the compiler takes two names for two addresses.)
    void *volatile by_name[] = {(void *)sleep_by_name, (void *)queue_by_name}, *volatile by_ordinal[] = {(void *)DosSleep, (void *)DosCreateQueue};
    PVOID p = 0, q = 0;
    check("import by name", by_name[0] == by_ordinal[0] && !sleep_by_name(1));
    check("import by name, 16-bit alone in 32-bit OS/2", by_name[1] == by_ordinal[1]);
    check("module handle", !DosQueryModuleHandle("DOSCALLS", &h) && h);
    static const struct { const char *name; ULONG ord; void *f; } t[] = {
        {"DosBeep", 286, DosBeep}, {"DosOpen", 273, DosOpen}, {"DosWrite", 282, DosWrite},
        {"DosCreateQueue", 668, DosCreateQueue}, {"DosMapCase", 397, DosMapCase},
        {"DosAcknowledgeSignalException", 418, DosAcknowledgeSignalException}};
    for (unsigned i = 0; i < sizeof t / sizeof *t; i++) {
        p = q = 0;
        check(t[i].name, !DosQueryProcAddr(h, 0, t[i].name, &p) && !DosQueryProcAddr(h, t[i].ord, 0, &q)
                             && p == q && p == t[i].f && dlsym(0, t[i].name) == t[i].f);
    }
    check("no 16-bit entry", DosQueryProcAddr(h, 0, "DOSQFSATTACH", &p) == 127);
    check("no such call", DosQueryProcAddr(h, 0, "DosNoSuchCall", &p) == 127);
    void *d = dlopen("DOSCALLS", RTLD_NOW);
    check("dlopen", d && dlsym(d, "DosBeep") == (void *)DosBeep);
    check("a call through dlsym", !((APIRET (*)(ULONG))dlsym(0, "DosSleep"))(1));
    printf("nametest done: %d failures\n", failures);
    return failures;
}
