/* Runs the QEMU that UTM.app ships as a framework (qemu_init and
   qemu_main_loop, as UTM's QEMUHelper does). UTM's build has
   virglrenderer on ANGLE (Metal): virtio-gpu-gl-pci with spice gl=on.
   tools/qemu-utm/qemu-utm.sh builds and runs this. */
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>

typedef int (*init_fn)(int, char **);
typedef int (*loop_fn)(void);

int main(int argc, char **argv) {
    const char *fw = getenv("RS2_UTM_FRAMEWORKS");
    char path[1024];
    snprintf(path, sizeof path, "%s/qemu-x86_64-softmmu.framework/qemu-x86_64-softmmu",
             fw ? fw : "/Applications/UTM.app/Contents/Frameworks");
    void *h = dlopen(path, RTLD_NOW);
    if (!h) {
        fprintf(stderr, "qemu-utm: %s\n", dlerror());
        return 1;
    }
    init_fn qi = (init_fn)dlsym(h, "qemu_init");
    loop_fn ql = (loop_fn)dlsym(h, "qemu_main_loop");
    if (!qi || !ql) {
        fprintf(stderr, "qemu-utm: qemu_init or qemu_main_loop missing\n");
        return 1;
    }
    qi(argc, argv);
    return ql();
}
