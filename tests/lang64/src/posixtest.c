/* mmap's MAP_FIXED, mprotect, semaphores, /dev/null (../posix.sh). */
#include <errno.h>
#include <fcntl.h>
#include <pwd.h>
#include <stdlib.h>
#include <pthread.h>
#include <semaphore.h>
#include <setjmp.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static int failed;
#define CHECK(x) ((x) ? 0 : (failed++, printf("line %d: %s (errno %d)\n", __LINE__, #x, errno)))

static sigjmp_buf back;
static void fault(int sig) { signal(sig, fault); siglongjmp(back, 1); }
static int faults(volatile char *p) {
    if (sigsetjmp(back, 1))
        return 1;
    (void)*p;
    return 0;
}

static sem_t there, here;
static int n;
static void *poster(void *x) {
    for (int i = 0; i < 1000; i++) {
        sem_wait(&there);
        n++;
        sem_post(&here);
    }
    return x;
}

int main(void) {
    signal(SIGSEGV, fault);
    int rw = PROT_READ | PROT_WRITE, an = MAP_PRIVATE | MAP_ANONYMOUS;
    char *a = mmap(0, 1 << 16, rw, an, -1, 0), *b = a + (1 << 15);
    CHECK(a != MAP_FAILED);
    memset(a, 7, 1 << 16);
    CHECK(mmap(b, 1 << 15, rw, an | MAP_FIXED, -1, 0) == b && *b == 0 && a[100] == 7);
    *b = 3;
    CHECK(!mprotect(b, 1 << 15, PROT_NONE) && faults(b) && !faults(a));
    CHECK(!mprotect(b, 1 << 15, PROT_READ) && !faults(b) && *b == 3);
    CHECK(mmap(b, 4096, PROT_NONE, an | MAP_FIXED, -1, 0) == b && faults(b) && !faults(b + 4096));
    CHECK(!munmap(a, 1 << 16) && faults(a) && faults(b + 4096));
    CHECK(mmap(a, 8192, rw, an | MAP_FIXED, -1, 0) == a && !faults(a) && !munmap(a, 8192));
    CHECK(mmap(a + 1, 4096, rw, an | MAP_FIXED, -1, 0) == MAP_FAILED && errno == EINVAL);

    struct stat st;
    CHECK(!stat("/dev/null", &st) && S_ISCHR(st.st_mode) && !access("/dev/null", W_OK));
    int f = open("/dev/null", O_RDWR);
    CHECK(f >= 0 && write(f, "x", 1) == 1 && read(f, &st, 1) == 0 && !close(f));

    f = open("/dev/null", O_RDONLY | O_NONBLOCK);
    CHECK((fcntl(f, F_GETFL) & O_NONBLOCK) && !close(f));

    char dir[] = "/pxXXXXXX", name[40], long_[300];
    CHECK(mkdtemp(dir) == dir && !stat(dir, &st) && S_ISDIR(st.st_mode));
    snprintf(name, sizeof name, "%s/file", dir);
    CHECK((f = open(name, O_CREAT | O_WRONLY, 0600)) >= 0 && !close(f));
#define FAILS(x, e) CHECK((x) == -1 && errno == (e))
    FAILS(rmdir(dir), ENOTEMPTY);
    FAILS(rmdir(name), ENOTDIR);
    FAILS(rmdir("/"), EBUSY);
    FAILS(mkdir("/", 0), EEXIST);
    FAILS(mkdir(dir, 0), EEXIST);
    FAILS(chdir(name), ENOTDIR);
    FAILS(readlink(name, long_, 9), EINVAL);
    FAILS(readlink("/not there", long_, 9), ENOENT);
    FAILS(readlink("/not there/x", long_, 9), ENOENT);
    memset(long_, 'a', 299);
    long_[299] = 0;
    FAILS(stat(long_, &st), ENAMETOOLONG);
    strcat(name, "/x");
    FAILS(stat(name, &st), ENOTDIR);
    name[strlen(name) - 2] = 0;
    CHECK(!stat("/", &st) && S_ISDIR(st.st_mode) && !unlink(name) && !rmdir(dir));
    CHECK(getpwent() && !getpwent() && !getpwent() && (setpwent(), getpwent()));

    pthread_t t;
    int v;
    CHECK(!sem_init(&there, 0, 0) && !sem_init(&here, 0, 0) && !pthread_create(&t, 0, poster, 0));
    for (int i = 0; i < 1000; i++) {
        sem_post(&there);
        sem_wait(&here);
    }
    CHECK(!pthread_join(t, 0) && n == 1000 && !sem_getvalue(&here, &v) && v == 0);
    CHECK(sem_trywait(&here) == -1 && errno == EAGAIN);
    struct timespec until;
    clock_gettime(CLOCK_REALTIME, &until);
    until.tv_sec++;
    CHECK(sem_timedwait(&here, &until) == -1 && errno == ETIMEDOUT);
    printf("posixtest: %s\n", failed ? "FAILED" : "ok");
    return failed;
}
