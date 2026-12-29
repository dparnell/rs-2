/* termios for the console. While it is not in canonical mode a thread takes
 * the keys (KbdCharIn), translates them as xterm does and puts the bytes
 * into a pipe; read, poll and select of the console use the pipe's other
 * end (_rs2_tty_fd). In canonical mode the thread sleeps, and the kernel's
 * line editor has the keyboard, as programs that never come here have it. */
#include "libc.h"
#include <poll.h>
#include <process.h>
#include <signal.h>
#include <string.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <unistd.h>

struct key {
    UCHAR ch, scan, status, nls;
    USHORT shift;
    ULONG time;
} __attribute__((packed));
/* (16-bit calls: ordinals as the kernel's list for 64-bit code has them.) */
extern ULONG kbd_char_in(struct key *, ULONG wait, ULONG handle) __asm__("KBDCALLS.4");
extern ULONG kbd_flush(ULONG handle) __asm__("KBDCALLS.13");
extern ULONG vio_get_mode(void *, ULONG handle) __asm__("VIOCALLS.21");

static struct termios tty = {
    .c_iflag = ICRNL | IXON | BRKINT,
    .c_oflag = OPOST | ONLCR,
    .c_cflag = CS8 | CREAD | CLOCAL,
    .c_lflag = ISIG | ICANON | ECHO | ECHOE | ECHOK | IEXTEN,
    .c_cc = {[VINTR] = 3, [VQUIT] = 28, [VERASE] = 127, [VKILL] = 21, [VEOF] = 26, [VMIN] = 1, [VSTART] = 17, [VSTOP] = 19},
    .c_ispeed = B38400,
    .c_ospeed = B38400,
};
static int pipe_fd[2] = {-1, -1};
static volatile int raw, idle = 1;
static HEV go;
static int (*hook)(int);
static _rs2_lock_t lock;

int (*rs2_tty_hook(int (*f)(int)))(int) {
    int (*old)(int) = hook;
    hook = f;
    return old;
}

int _rs2_tty_fd(int fd) {
    ULONG type, attr;
    if (!raw || (unsigned)fd >= _RS2_SOCK_BASE || fd == pipe_fd[0] || DosQueryHType((HFILE)fd, &type, &attr))
        return fd;
    /* (KBD$ and CON: attribute 1; NUL is a device too.) */
    return (type & 0xff) == HANDTYPE_DEVICE && attr & 1 ? pipe_fd[0] : fd;
}

static int modifiers(const struct key *k) {
    return (k->shift & 3 ? 1 : 0) | (k->shift & 8 ? 2 : 0) | (k->shift & 4 ? 4 : 0);
}

/* The key's bytes; 0 for one that has none. */
static int translate(const struct key *k, char *out) {
    static const char plain[] = "\0\0" "1234567890-=\0\0qwertyuiop[]\0\0asdfghjkl;'`\0\\zxcvbnm,./";
    static const char shifted[] = "\0\0" "!@#$%^&*()_+\0\0QWERTYUIOP{}\0\0ASDFGHJKL:\"~\0|ZXCVBNM<>?";
    /* The extended codes of a key with Shift, Ctrl and Alt. */
    static const struct {
        unsigned char scan[4];
        char kind, code;
    } nav[] = {
        {{0x48, 0x48, 0x8d, 0x98}, 'c', 'A'}, {{0x50, 0x50, 0x91, 0xa0}, 'c', 'B'}, {{0x4d, 0x4d, 0x74, 0x9d}, 'c', 'C'},
        {{0x4b, 0x4b, 0x73, 0x9b}, 'c', 'D'}, {{0x47, 0x47, 0x77, 0x97}, 'c', 'H'}, {{0x4f, 0x4f, 0x75, 0x9f}, 'c', 'F'},
        {{0x52, 0x52, 0x92, 0xa2}, 't', 2},   {{0x53, 0x53, 0x93, 0xa3}, 't', 3},   {{0x49, 0x49, 0x84, 0x99}, 't', 5},
        {{0x51, 0x51, 0x76, 0xa1}, 't', 6},   {{0x3b, 0x54, 0x5e, 0x68}, 'c', 'P'}, {{0x3c, 0x55, 0x5f, 0x69}, 'c', 'Q'},
        {{0x3d, 0x56, 0x60, 0x6a}, 'c', 'R'}, {{0x3e, 0x57, 0x61, 0x6b}, 'c', 'S'}, {{0x3f, 0x58, 0x62, 0x6c}, 't', 15},
        {{0x40, 0x59, 0x63, 0x6d}, 't', 17},  {{0x41, 0x5a, 0x64, 0x6e}, 't', 18},  {{0x42, 0x5b, 0x65, 0x6f}, 't', 19},
        {{0x43, 0x5c, 0x66, 0x70}, 't', 20},  {{0x44, 0x5d, 0x67, 0x71}, 't', 21},  {{0x85, 0x87, 0x89, 0x8b}, 't', 23},
        {{0x86, 0x88, 0x8a, 0x8c}, 't', 24},
    };
    int m = modifiers(k), n = 0;
    if (k->ch == 0 || k->ch == 0xe0) {
        for (unsigned i = 0; i < sizeof nav / sizeof *nav; i++) {
            if (!memchr(nav[i].scan, k->scan, 4))
                continue;
            int fkey = nav[i].kind == 'c' && nav[i].code >= 'P';
            out[n++] = 27;
            out[n++] = fkey && !m ? 'O' : '[';
            if (nav[i].kind == 't') {
                if (nav[i].code >= 10)
                    out[n++] = (char)('0' + nav[i].code / 10);
                out[n++] = (char)('0' + nav[i].code % 10);
            } else if (m) {
                out[n++] = '1';
            }
            if (m) {
                out[n++] = ';';
                out[n++] = (char)('1' + m);
            }
            out[n++] = nav[i].kind == 't' ? '~' : nav[i].code;
            return n;
        }
    }
    if (k->ch == 0) {
        if (k->scan == 0x0f) {   /* Shift+Tab */
            memcpy(out, "\33[Z", 3);
            return 3;
        }
        if (k->scan == 3) {      /* Ctrl+@ */
            out[0] = 0;
            return 1;
        }
        int s = k->scan >= 0x78 && k->scan <= 0x83 ? k->scan - 0x76 : k->scan;   /* Alt+1... */
        char c = 0;
        if (s == 0x39)
            c = ' ';
        else if (s == 0x0e)
            c = 127;
        else if (s == 0x1c)
            c = 13;
        else if (s < (int)sizeof plain - 1)
            c = (m & 1 ? shifted : plain)[s];
        if (!c || !(m & 2))
            return 0;
        if (m & 4)
            c &= 0x1f;
        out[0] = 27;
        out[1] = c;
        return 2;
    }
    unsigned char c = k->ch;
    if (c == 8 && k->scan == 0x0e)
        c = 127;
    else if (c == 127 && k->scan == 0x0e)
        c = 8;
    else if (c == ' ' && m & 4)
        c = 0;
    else if (c == '\r' && tty.c_iflag & ICRNL)
        c = '\n';
    if (c == 10 && k->scan == 0x1c && !(tty.c_iflag & ICRNL))
        c = 13;
    /* Left Alt with a key that still has a character (AltGr's have both). */
    if (m & 2 && !(m & 4) && c < 128 && !(k->shift & 0x0800))
        out[n++] = 27;
    out[n++] = (char)c;
    return n;
}

static void reader(void *arg) {
    (void)arg;
    for (;;) {
        ULONG posts;
        if (!raw) {
            idle = 1;
            DosWaitEventSem(go, SEM_INDEFINITE_WAIT);
            DosResetEventSem(go, &posts);
            continue;
        }
        struct key k;
        memset(&k, 0, sizeof k);
        if (kbd_char_in(&k, 1, 0)) {
            DosSleep(100);
            continue;
        }
        if (!(k.status & 0x40)) {
            DosSleep(8);
            continue;
        }
        char b[16];
        int n = translate(&k, b), out = 0;
        for (int i = 0; i < n; i++) {
            unsigned char c = (unsigned char)b[i];
            int told = hook ? hook(c) : 0;
            if (told == 1)
                continue;
            if (!told && n == 1 && tty.c_lflag & ISIG && c && (c == tty.c_cc[VINTR] || c == tty.c_cc[VQUIT])) {
                raise(c == tty.c_cc[VINTR] ? SIGINT : SIGQUIT);
                continue;
            }
            b[out++] = b[i];
        }
        if (out) {
            ULONG put;
            DosWrite((HFILE)pipe_fd[1], b, (ULONG)out, &put);
        }
    }
}

static int start(void) {
    HFILE r, w;
    if (pipe_fd[0] >= 0)
        return 0;
    if (DosCreatePipe(&r, &w, 4096)) {
        errno = EMFILE;
        return -1;
    }
    DosSetFHState(r, OPEN_FLAGS_NOINHERIT);
    DosSetFHState(w, OPEN_FLAGS_NOINHERIT);
    pipe_fd[0] = (int)r;
    pipe_fd[1] = (int)w;
    if (DosCreateEventSem(0, &go, 0, 0) || _beginthread(reader, 0, 65536, 0) == -1) {
        errno = EAGAIN;
        return -1;
    }
    return 0;
}

static int check(int fd) { return isatty(fd) ? 0 : -1; }

int tcgetattr(int fd, struct termios *t) {
    if (check(fd))
        return -1;
    *t = tty;
    return 0;
}

int tcsetattr(int fd, int how, const struct termios *t) {
    if (check(fd))
        return -1;
    int on = !(t->c_lflag & ICANON);
    _rs2_lock(&lock);
    if (on && start()) {
        _rs2_unlock(&lock);
        return -1;
    }
    tty = *t;
    if (on != raw) {
        /* Binary input: Ctrl+C, Ctrl+S and Ctrl+P are characters. */
        UCHAR mode = on ? 0x80 : 0;
        ULONG cb = 1, none = 0;
        DosDevIOCtl(0, 4, 0x51, &mode, 1, &cb, 0, 0, &none);
        raw = on;
        if (on) {
            idle = 0;
            DosPostEventSem(go);
        } else {
            /* (The next key is not the thread's any more.) */
            for (int i = 0; i < 50 && !idle; i++)
                DosSleep(4);
        }
    }
    _rs2_unlock(&lock);
    if (how == TCSAFLUSH)
        tcflush(fd, TCIFLUSH);
    return 0;
}

int tcflush(int fd, int which) {
    if (check(fd))
        return -1;
    if (which != TCOFLUSH) {
        kbd_flush(0);
        char b[64];
        struct pollfd p = {pipe_fd[0], POLLIN, 0};
        while (raw && poll(&p, 1, 0) > 0)
            if (_rs2_rawread(pipe_fd[0], b, sizeof b) <= 0)
                break;
    }
    return 0;
}
int tcdrain(int fd) { return check(fd); }
int tcflow(int fd, int how) { (void)how; return check(fd); }
int tcsendbreak(int fd, int n) { (void)n; return check(fd); }

void cfmakeraw(struct termios *t) {
    t->c_iflag &= ~(tcflag_t)(IGNBRK | BRKINT | PARMRK | ISTRIP | INLCR | IGNCR | ICRNL | IXON);
    t->c_oflag &= ~(tcflag_t)OPOST;
    t->c_lflag &= ~(tcflag_t)(ECHO | ECHONL | ICANON | ISIG | IEXTEN);
    t->c_cc[VMIN] = 1;
    t->c_cc[VTIME] = 0;
}
speed_t cfgetispeed(const struct termios *t) { return t->c_ispeed; }
speed_t cfgetospeed(const struct termios *t) { return t->c_ospeed; }
int cfsetispeed(struct termios *t, speed_t s) { t->c_ispeed = s; return 0; }
int cfsetospeed(struct termios *t, speed_t s) { t->c_ospeed = s; return 0; }

/* TIOCGWINSZ: the session's text mode. */
void _rs2_tty_size(struct winsize *w) {
    struct {
        USHORT cb;
        UCHAR type, color;
        USHORT col, row, hres, vres;
    } m;
    memset(&m, 0, sizeof m);
    m.cb = sizeof m;
    memset(w, 0, sizeof *w);
    if (vio_get_mode(&m, 0) || !m.col || !m.row) {
        m.col = 80;
        m.row = 25;
    }
    w->ws_row = m.row;
    w->ws_col = m.col;
}
