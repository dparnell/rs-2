// SIGCHLD in the C library.
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;
static int failures;
static volatile int signals, reaped, last, wrong;
static void check(const char *what, int ok) {
    if (!ok) failures++;
    printf("%s %s\n", ok ? "ok  " : "FAIL", what);
}
static void on_child(int sig) {
    int st;
    signals++;
    if (sig != SIGCHLD) wrong++;
    while (waitpid(-1, &st, WNOHANG) > 0) { reaped++; last = WEXITSTATUS(st); }
}
static void only_count(int sig) { (void)sig; signals++; }
static void with_info(int sig, siginfo_t *i, void *c) { (void)c; signals++; if (i->si_signo != sig) wrong++; }
static const char *self;
static pid_t child(const char *ms, const char *code) {
    char *args[] = {(char *)self, (char *)ms, (char *)code, 0};
    pid_t p = 0;
    return posix_spawnp(&p, self, 0, 0, args, environ) ? -1 : p;
}
static void handler(void (*f)(int), int flags) {
    struct sigaction a;
    memset(&a, 0, sizeof a);
    a.sa_handler = f;
    a.sa_flags = flags;
    sigaction(SIGCHLD, &a, 0);
    signals = reaped = 0;
}
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }

int main(int argc, char **argv) {
    if (argc == 3) { usleep(atoi(argv[1]) * 1000); return atoi(argv[2]); }
    setvbuf(stdout, 0, _IONBF, 0);
    self = argv[0];
    int st, p[2];
    char c;
    pid_t pid;

    raise(SIGCHLD);
    check("ignored without a handler", 1);
    pid = child("50", "4");
    check("no handler: waitpid as before", waitpid(pid, &st, 0) == pid && WEXITSTATUS(st) == 4);

    pid = child("400", "7");   // started before there is a handler
    handler(on_child, SA_RESTART);
    double t = now();
    struct timespec ten = {10, 0};
    int r = nanosleep(&ten, 0);
    check("nanosleep ends with EINTR", r == -1 && errno == EINTR && now() - t < 5);
    check("the handler collected the child", signals == 1 && reaped == 1 && last == 7 && !wrong);

    handler(on_child, SA_RESTART);
    for (int i = 0; i < 12; i++) child(i & 1 ? "0" : "30", "1");
    for (t = now(); reaped < 12 && now() - t < 10;) free(malloc(1000));
    check("12 children at once, in a busy loop", reaped == 12 && signals >= 1);

    pipe(p);
    handler(only_count, SA_RESTART);
    pid = child("300", "3");
    pid_t w = child("900", "5");   // holds the pipe open, then the read ends
    close(p[1]);
    t = now();
    r = (int)read(p[0], &c, 1);
    check("SA_RESTART: read goes on", r == 0 && signals >= 1 && now() - t > 0.6);
    check("waitpid goes on, both children", waitpid(w, &st, 0) == w && WEXITSTATUS(st) == 5 && waitpid(pid, &st, 0) == pid && WEXITSTATUS(st) == 3);
    close(p[0]);

    pipe(p);
    handler(only_count, 0);
    pid = child("300", "0");
    errno = 0;
    r = (int)read(p[0], &c, 1);
    check("no SA_RESTART: read ends with EINTR", r == -1 && errno == EINTR && signals == 1);
    waitpid(pid, 0, 0);
    handler(only_count, SA_RESTART);
    pid = child("300", "0");
    struct pollfd f = {p[0], POLLIN, 0};
    r = poll(&f, 1, 10000);
    check("poll ends with EINTR", r == -1 && errno == EINTR && signals == 1);
    waitpid(pid, 0, 0);

    sigset_t s, old, pend;
    sigemptyset(&s);
    sigaddset(&s, SIGCHLD);
    handler(on_child, SA_RESTART);
    sigprocmask(SIG_BLOCK, &s, &old);
    child("0", "9");
    usleep(700000);
    sigpending(&pend);
    check("blocked: pending", signals == 0 && sigismember(&pend, SIGCHLD));
    sigprocmask(SIG_SETMASK, &old, 0);
    check("unblocked: delivered", signals == 1 && reaped == 1 && last == 9);
    sigprocmask(SIG_BLOCK, &s, &old);
    child("300", "2");
    r = sigsuspend(&old);
    check("sigsuspend", r == -1 && errno == EINTR && reaped == 2 && last == 2);
    sigprocmask(SIG_SETMASK, &old, 0);

    handler(on_child, SA_RESTART);
    child("100", "6");
    char cmd[300];
    snprintf(cmd, sizeof cmd, "%s 600 8", self);
    check("system is not cut short", system(cmd) == 8);
    check("and the other child was collected", reaped == 1 && last == 6);

    struct sigaction a;
    memset(&a, 0, sizeof a);
    a.sa_sigaction = with_info;
    a.sa_flags = SA_SIGINFO;
    sigaction(SIGCHLD, &a, 0);
    signals = 0;
    pid = child("0", "0");
    nanosleep(&ten, 0);
    check("SA_SIGINFO", signals == 1 && !wrong);
    waitpid(pid, 0, 0);
    signal(SIGCHLD, SIG_DFL);
    pid = child("100", "0");
    t = now();
    usleep(600000);
    check("SIG_DFL again: no signal, sleep whole", signals == 1 && now() - t > 0.55 && waitpid(pid, 0, 0) == pid);
    printf("chldtest done: %d failures\n", failures);
    return failures;
}
